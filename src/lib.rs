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

/// A player by online name/uuid, else one who has played here before, else a bare uuid.
fn resolve(arg: &str) -> Option<Target> {
    if let Some(info) = server::get_player_info(arg) {
        return Some(Target { uuid: info.uuid, name: info.name });
    }
    if let Some((uuid, name)) = player::offline_player(arg) {
        return Some(Target { uuid, name });
    }
    let hex: String = arg.chars().filter(|c| *c != '-').collect();
    if hex.len() == 32 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        let h = hex.to_ascii_lowercase();
        let uuid = format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]);
        return Some(Target { name: uuid.clone(), uuid });
    }
    None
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
            Some(arg) => match server::get_player_info(arg) {
                Some(info) => force_one(&actor, &Target { uuid: info.uuid, name: info.name }),
                None => reply(&actor, &settings::msg("not-online", &[("%NAME%", arg)])),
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

fn tab_complete(sender: &CommandSender, args: &[String]) -> Vec<String> {
    let actor = actor_of(sender);
    let prefix = |s: &str, p: &str| s.to_lowercase().starts_with(&p.to_lowercase());
    match args {
        [first] => SUBCOMMANDS
            .iter()
            .filter(|(name, node)| prefix(name, first) && may(&actor, node))
            .map(|(name, _)| name.to_string())
            .collect(),
        [sub, name] if matches!(sub.as_str(), "restore" | "forcebackup") => {
            let mut out: Vec<String> =
                player::online_players().into_iter().map(|p| p.name).filter(|n| prefix(n, name)).collect();
            if sub == "forcebackup" && prefix("all", name) {
                out.push("all".into());
            }
            out.sort();
            out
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
        menu::set_listening(false);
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
