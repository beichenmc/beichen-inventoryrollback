//! inventoryrollback — Independent Rust/WASM inventory backup and restore plugin.
//!
//! Backups are taken on death, join, quit and world change, and on demand (`/ir forcebackup`),
//! each type capped by `max-saves` (defaults: 50 deaths, 10 of each other
//! type). A backup holds the inventory, armour, offhand and ender chest, plus health, hunger,
//! level, position and the cause. `/ir restore [player]` opens the menus to inspect a backup,
//! copy items out of it, overwrite the player's inventory or ender chest with it (online, or
//! offline through their playerdata), restore health/hunger/level, or teleport to it.
//!
//! Design notes:
//! - every full restore first saves the player's current state as a forced backup, and is
//!   recorded on the backup (a repeat needs a shift-click) and in `restores.log`;
//! - items are stored as the server's own item bytes tagged with the data version, and a backup
//!   from another Minecraft version can be viewed but not restored;
//! - experience is restored as a level (the host exposes no progress within a level);
//! - storage is files only (no MySQL), `backups/<uuid>/<type>.jsonl`.
//!
//! Commands: `/inventoryrollbackplus` (aliases `/inventoryrollback`, `/ir`, `/irp`) with
//! `restore [player]`, `forcebackup <player|all>`, `enable`, `disable`, `reload`, `help`.

mod actions;
mod capture;
mod config;
mod menu;
mod model;
mod settings;
mod store;

use beichen_plugin_bindings::Guest;
use beichen_plugin_bindings::bindings;
use beichen_plugin_bindings::bindings::beichenmc::plugin::commands::{CommandSender, SenderKind};
use beichen_plugin_bindings::bindings::beichenmc::plugin::events::{self, Event, EventKind};
use beichen_plugin_bindings::bindings::beichenmc::plugin::types::Priority;
use beichen_plugin_bindings::bindings::beichenmc::plugin::{log, player, server};

use crate::actions::{Actor, Target};
use crate::capture::Reason;
use crate::model::Kind;

/// Permission nodes for inventory backup commands and actions.
pub(crate) mod nodes {
    pub const VIEW: &str = "inventoryrollbackplus.viewbackups";
    pub const RESTORE: &str = "inventoryrollbackplus.restore";
    pub const TELEPORT: &str = "inventoryrollbackplus.restore.teleport";
    pub const FORCE: &str = "inventoryrollbackplus.forcebackup";
    pub const ENABLE: &str = "inventoryrollbackplus.enable";
    pub const DISABLE: &str = "inventoryrollbackplus.disable";
    pub const RELOAD: &str = "inventoryrollbackplus.reload";
}

pub(crate) mod chat {
    use beichen_plugin_bindings::bindings::beichenmc::plugin::server;
    use beichen_plugin_bindings::bindings::beichenmc::plugin::types::ChatTarget;
    use beichen_plugin_fmt::legacy_to_json;

    fn send(target: ChatTarget, legacy: &str) {
        for line in legacy.split('\n') {
            server::send_chat(&target, &legacy_to_json(line));
        }
    }

    pub fn to_player(uuid: &str, legacy: &str) {
        send(ChatTarget::Player(uuid.to_string()), legacy);
    }

    pub fn to_console(legacy: &str) {
        send(ChatTarget::Console, legacy);
    }
}

const SUBCOMMANDS: [(&str, &str); 6] = [
    ("restore", nodes::VIEW),
    ("forcebackup", nodes::FORCE),
    ("enable", nodes::ENABLE),
    ("disable", nodes::DISABLE),
    ("reload", nodes::RELOAD),
    ("help", nodes::VIEW),
];

fn actor_of(sender: &CommandSender) -> Actor {
    match sender.kind {
        SenderKind::Player => Actor { uuid: sender.player.clone(), name: sender.name.clone() },
        SenderKind::Console => Actor { uuid: None, name: "CONSOLE".into() },
    }
}

/// Console may do everything; a player needs the node (ops have every node unless denied).
fn may(actor: &Actor, node: &str) -> bool {
    actor.uuid.as_deref().is_none_or(|u| player::has_permission(u, node))
}

fn reply(actor: &Actor, legacy: &str) {
    match &actor.uuid {
        Some(u) => chat::to_player(u, legacy),
        None => chat::to_console(legacy),
    }
}

/// Hyphenated lowercase uuid for a 32-hex or correctly hyphenated spelling, else `None`.
fn normalize_uuid(arg: &str) -> Option<String> {
    let hex: String = match arg.len() {
        36 => {
            let bytes = arg.as_bytes();
            if [8, 13, 18, 23].iter().any(|&i| bytes[i] != b'-') {
                return None;
            }
            arg.chars().filter(|c| *c != '-').collect()
        }
        32 => arg.to_string(),
        _ => return None,
    };
    if hex.len() != 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let h = hex.to_ascii_lowercase();
    Some(format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]))
}

/// A player by online name/uuid, else a remembered offline account (seen while
/// this guest was loaded; the registry survives restarts and tracks renames),
/// else one who has played here before per the host, else a bare uuid — named
/// from the registry when known, so menus and the audit never attribute a
/// backup to a fabricated offline identity.
fn resolve(arg: &str) -> Option<Target> {
    if let Some(info) = server::get_player_info(arg) {
        return Some(Target { uuid: info.uuid, name: info.name });
    }
    if let Some((uuid, name)) = store::known_by_name(arg) {
        return Some(Target { uuid, name });
    }
    if let Some((uuid, name)) = player::offline_player(arg) {
        store::note_player(&uuid, &name);
        return Some(Target { uuid, name });
    }
    let uuid = normalize_uuid(arg)?;
    let name = store::known_name(&uuid).unwrap_or_else(|| uuid.clone());
    Some(Target { name, uuid })
}

fn force_one(actor: &Actor, target: &Target) {
    let cause = format!("Forced by {}", actor.name);
    match capture::capture(&target.uuid, Kind::Force, Reason::plain(cause)) {
        Ok(_) => reply(actor, &settings::msg("force-saved-player", &[("%NAME%", &target.name)])),
        Err(e) => reply(actor, &settings::msg("force-save-failed", &[("%NAME%", &target.name), ("%ERROR%", &e)])),
    }
}

fn command(sender: &CommandSender, args: &[String]) {
    let actor = actor_of(sender);
    let sub = args.first().map(|s| s.to_ascii_lowercase()).unwrap_or_else(|| "help".into());
    let Some((_, node)) = SUBCOMMANDS.iter().find(|(name, _)| *name == sub) else {
        // An unknown subcommand is still an action: a denied sender gets the
        // refusal, not the help text.
        if !may(&actor, nodes::VIEW) {
            return reply(&actor, &settings::msg("no-permission", &[]));
        }
        return reply(&actor, &settings::msg("help", &[]));
    };
    if !may(&actor, node) {
        return reply(&actor, &settings::msg("no-permission", &[]));
    }
    match sub.as_str() {
        "restore" => {
            let Some(viewer) = actor.uuid.clone() else {
                return reply(&actor, &settings::msg("player-only", &[]));
            };
            match args.get(1) {
                None => menu::open_players(&viewer, 0),
                Some(arg) => match resolve(arg) {
                    Some(target) => menu::open_player(&viewer, target),
                    None => reply(&actor, &settings::msg("not-found", &[("%NAME%", arg)])),
                },
            }
        }
        "forcebackup" => match args.get(1).map(String::as_str) {
            None => reply(&actor, &settings::msg("help", &[])),
            Some(all) if all.eq_ignore_ascii_case("all") => {
                for p in player::online_players() {
                    let target = Target { uuid: p.player, name: p.name };
                    if let Err(e) = capture::capture(&target.uuid, Kind::Force, Reason::plain(format!("Forced by {}", actor.name))) {
                        reply(&actor, &settings::msg("force-save-failed", &[("%NAME%", &target.name), ("%ERROR%", &e)]));
                    }
                }
                reply(&actor, &settings::msg("force-saved-all", &[]));
            }
            Some(arg) => match resolve(arg) {
                Some(target) if target.online() => force_one(&actor, &target),
                // Offline but played here before: back up their saved playerdata
                // (inventory/ender only — no live stats exist offline). A bare
                // uuid that never played is not an account: no empty backup.
                Some(target) if player::has_played_before(&target.uuid) => {
                    let cause = format!("Forced by {}", actor.name);
                    match capture::capture_offline(&target.uuid, &target.name, cause) {
                        Ok(_) => reply(&actor, &settings::msg("force-saved-player", &[("%NAME%", &target.name)])),
                        Err(e) => {
                            reply(&actor, &settings::msg("force-save-failed", &[("%NAME%", &target.name), ("%ERROR%", &e)]))
                        }
                    }
                }
                _ => reply(&actor, &settings::msg("not-found", &[("%NAME%", arg)])),
            },
        },
        "enable" => {
            settings::set_enabled(true);
            reply(&actor, &settings::msg("plugin-enabled", &[]));
        }
        "disable" => {
            settings::set_enabled(false);
            reply(&actor, &settings::msg("plugin-disabled", &[]));
        }
        "reload" => {
            settings::load();
            reply(&actor, &settings::msg("plugin-reloaded", &[]));
        }
        _ => reply(&actor, &settings::msg("help", &[])),
    }
}

/// Case-insensitive prefix match that never slices on a byte boundary.
fn prefix_matches(name: &str, prefix: &str) -> bool {
    name.to_ascii_lowercase().starts_with(&prefix.to_ascii_lowercase())
}

/// The permission node of a subcommand, matched case-insensitively (`RESTORE`
/// completes and runs exactly like `restore`).
fn sub_node(sub: &str) -> Option<&'static str> {
    SUBCOMMANDS
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(sub))
        .map(|(_, node)| *node)
}

fn push_candidate(out: &mut Vec<String>, name: &str, prefix: &str) {
    if prefix_matches(name, prefix) && !out.iter().any(|n| n.eq_ignore_ascii_case(name)) {
        out.push(name.to_string());
    }
}

/// Target suggestions for `restore`/`forcebackup <target>`: online names,
/// remembered offline names and one name the host resolves for the typed text,
/// plus `all` for forcebackup — prefix-matched case-insensitively,
/// de-duplicated case-insensitively (online casing wins), sorted.
fn target_candidates(
    online: &[String],
    offline: &[String],
    resolved: Option<String>,
    prefix: &str,
    include_all: bool,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in online {
        push_candidate(&mut out, name, prefix);
    }
    for name in offline {
        push_candidate(&mut out, name, prefix);
    }
    if let Some(name) = &resolved {
        push_candidate(&mut out, name, prefix);
    }
    if include_all {
        push_candidate(&mut out, "all", prefix);
    }
    out.sort_by_key(|n| n.to_ascii_lowercase());
    out
}

fn tab_complete(sender: &CommandSender, args: &[String]) -> Vec<String> {
    let actor = actor_of(sender);
    match args {
        [first] => SUBCOMMANDS
            .iter()
            .filter(|(name, node)| prefix_matches(name, first) && may(&actor, node))
            .map(|(name, _)| name.to_string())
            .collect(),
        [sub, name] => {
            let Some(node) = sub_node(sub) else {
                return Vec::new();
            };
            // Suggestions are an action too: a sender denied the subcommand's
            // node gets no target names — online, remembered-offline or resolved.
            if !may(&actor, node) {
                return Vec::new();
            }
            let sub_lower = sub.to_ascii_lowercase();
            if sub_lower != "restore" && sub_lower != "forcebackup" {
                return Vec::new();
            }
            let online: Vec<String> = player::online_players().into_iter().map(|p| p.name).collect();
            let offline: Vec<String> = store::known_names_matching(name);
            // A full name the registry has not seen yet (post-restart, uncached
            // here) but the host can resolve still completes to itself.
            let resolved = (!name.is_empty())
                .then(|| player::offline_player(name))
                .flatten()
                .map(|(_, n)| n);
            target_candidates(&online, &offline, resolved, name, sub_lower == "forcebackup")
        }
        _ => Vec::new(),
    }
}

fn save(uuid: &str, kind: Kind, reason: Reason) {
    if let Err(e) = capture::capture(uuid, kind, reason) {
        log::log(log::Level::Warn, &format!("inventoryrollback: {} backup of {uuid} failed: {e}", kind.key()));
    }
}

struct InventoryRollback;

impl Guest for InventoryRollback {
    fn on_enable() {
        settings::load();
        // Lowest: the death backup is taken before any other plugin moves the drops.
        events::register(EventKind::PlayerDeath, Priority::Lowest, false);
        events::register(EventKind::PlayerJoin, Priority::Monitor, false);
        events::register(EventKind::PlayerQuit, Priority::Lowest, false);
        events::register(EventKind::DimensionChange, Priority::Monitor, false);
        events::register(EventKind::InventoryChanged, Priority::Monitor, false);
        events::register(EventKind::EnderChestChanged, Priority::Monitor, false);
        events::register(EventKind::GuiClick, Priority::Normal, false);
        events::register(EventKind::MenuClose, Priority::Normal, false);
        for p in player::online_players() {
            capture::track(&p.player, &p.name);
        }
    }

    fn on_event(_handler: u32, event: Event) -> Event {
        match event {
            Event::PlayerDeath(e) => {
                let killer = e.killer.as_deref().and_then(server::get_player_info).map(|i| i.name);
                let cause = e.death_message.clone().unwrap_or_else(|| format!("Died ({})", e.cause));
                save(&e.player, Kind::Death, Reason { cause, killer, pos: Some((e.pos.x, e.pos.y, e.pos.z)) });
                Event::PlayerDeath(e)
            }
            Event::PlayerJoin(e) => {
                let name = server::get_player_info(&e.player).map(|i| i.name).unwrap_or_default();
                capture::track(&e.player, &name);
                save(&e.player, Kind::Join, Reason::plain("Joined"));
                Event::PlayerJoin(e)
            }
            Event::PlayerQuit(e) => {
                save(&e.player, Kind::Quit, Reason::plain("Left"));
                capture::untrack(&e.player);
                menu::forget(&e.player);
                Event::PlayerQuit(e)
            }
            Event::DimensionChange(e) => {
                let short = |w: &str| w.trim_start_matches("minecraft:").to_string();
                save(&e.player, Kind::WorldChange, Reason::plain(format!("{} -> {}", short(&e.from), short(&e.to))));
                Event::DimensionChange(e)
            }
            Event::InventoryChanged(e) => {
                capture::on_inventory_changed(&e);
                Event::InventoryChanged(e)
            }
            Event::EnderChestChanged(e) => {
                capture::on_ender_chest_changed(&e);
                Event::EnderChestChanged(e)
            }
            Event::GuiClick(mut e) => {
                menu::on_click(&mut e);
                Event::GuiClick(e)
            }
            Event::MenuClose(e) => {
                menu::on_close(&e);
                Event::MenuClose(e)
            }
            other => other,
        }
    }

    fn on_command(sender: CommandSender, _label: String, args: Vec<String>) -> bool {
        command(&sender, &args);
        true
    }

    fn on_tab_complete(sender: CommandSender, _label: String, args: Vec<String>) -> Vec<String> {
        tab_complete(&sender, &args)
    }

    fn on_task(_task: u32) {}

    fn on_disable() {}
}

bindings::export!(InventoryRollback with_types_in bindings);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_spellings_normalize_and_garbage_does_not() {
        let want = "00000000-0000-0000-0000-00000000000a";
        assert_eq!(normalize_uuid(want).as_deref(), Some(want));
        assert_eq!(normalize_uuid("0000000000000000000000000000000A").as_deref(), Some(want));
        assert_eq!(normalize_uuid("00000000-0000-0000-0000-00000000000A").as_deref(), Some(want));
        // Dashes in the wrong places, short/long and non-hex input are not uuids.
        assert_eq!(normalize_uuid("000000000-000-0000-0000-00000000000a"), None);
        assert_eq!(normalize_uuid("00000000-0000-0000-0000-0000000000a"), None);
        assert_eq!(normalize_uuid("zzzzzzzz-zzzz-zzzz-zzzz-zzzzzzzzzzzz"), None);
        assert_eq!(normalize_uuid("Ana"), None);
        assert_eq!(normalize_uuid(""), None);
    }

    #[test]
    fn subcommand_nodes_match_case_insensitively() {
        assert_eq!(sub_node("restore"), Some(nodes::VIEW));
        assert_eq!(sub_node("RESTORE"), Some(nodes::VIEW));
        assert_eq!(sub_node("ForceBackup"), Some(nodes::FORCE));
        assert_eq!(sub_node("forcebackup "), None, "trailing space is a different (unknown) subcommand");
        assert_eq!(sub_node("bogus"), None);
    }

    #[test]
    fn target_candidates_dedup_prefix_and_all() {
        let online = vec!["Bob".to_string(), "ana".to_string()];
        let offline = vec!["Ana".to_string(), "Carlos".to_string(), "bob".to_string()];
        // Prefix "an": Ana (offline dup of online ana) collapses to the online casing.
        assert_eq!(
            target_candidates(&online, &offline, Some("Anabel".into()), "an", false),
            vec!["ana".to_string(), "Anabel".to_string()]
        );
        // Empty prefix offers everyone once; forcebackup adds `all`.
        assert_eq!(
            target_candidates(&online, &offline, None, "", true),
            vec!["all".to_string(), "ana".to_string(), "Bob".to_string(), "Carlos".to_string()]
        );
        // A resolved name that does not match the prefix is not offered.
        assert_eq!(target_candidates(&online, &offline, Some("Zoe".into()), "an", false), vec!["ana".to_string()]);
        // Non-ASCII typed text must not panic on a byte boundary.
        assert!(target_candidates(&online, &offline, None, "é", false).is_empty());
    }
}
