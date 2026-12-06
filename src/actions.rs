//! What a staff member can do with a backup: overwrite the inventory or ender chest (online or
//! offline), restore health/hunger/level, teleport to where it was taken, copy one item out.
//!
//! Every full restore first saves the player's current state as a forced backup, so a restore is
//! itself undoable, and is recorded on the backup and in `restores.log`.

use beichen_plugin_bindings::bindings::beichenmc::plugin::types::{ChatTarget, Location, Vec3};
use beichen_plugin_bindings::bindings::beichenmc::plugin::{clock, inventory, player, server};
use mc_data::DATA_VERSION;

use crate::capture::{self, Reason};
use crate::model::{Backup, ENDER_LEN, INV_LEN, Kind, RestoreMark, format_time, wire_from_view};
use crate::{chat, settings, store};

/// Who acts: a player (uuid + name) or the console.
#[derive(Clone)]
pub struct Actor {
    pub uuid: Option<String>,
    pub name: String,
}

/// The player a backup belongs to.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub uuid: String,
    pub name: String,
}

impl Target {
    pub fn online(&self) -> bool {
        server::get_player_info(&self.uuid).is_some()
    }
}

fn tell(actor: &Actor, text: &str) {
    match &actor.uuid {
        Some(u) => chat::to_player(u, text),
        None => chat::to_console(text),
    }
}

fn sound(actor: &Actor, key: &str) {
    let Some(uuid) = &actor.uuid else { return };
    if let Some(Some(s)) = settings::config().sounds.get(key) {
        server::play_sound(&ChatTarget::Player(uuid.clone()), &s.id, s.volume, 1.0);
    }
}

/// A backup of another server version cannot be decoded safely: refuse it.
fn same_version(actor: &Actor, b: &Backup) -> bool {
    if b.data_version == DATA_VERSION {
        return true;
    }
    tell(actor, &settings::msg("version-mismatch", &[("%VERSION%", &b.data_version.to_string())]));
    false
}

/// A full restore that was already applied asks for a shift-click.
fn confirm_repeat(actor: &Actor, b: &Backup, what: &str, shift: bool) -> bool {
    let Some(mark) = b.restored(what) else { return true };
    if shift {
        return true;
    }
    let time = format_time(mark.at, settings::config().utc_offset_min);
    tell(actor, &settings::msg("already-restored", &[("%NAME%", &mark.by), ("%TIME%", &time)]));
    false
}

fn record(actor: &Actor, target: &Target, kind: Kind, b: &Backup, what: &str) {
    let now = clock::now_millis();
    store::mark_restored(&target.uuid, kind, b.id, RestoreMark { by: actor.name.clone(), at: now, what: what.to_string() });
    store::audit(&format!(
        "{} {} restored {what} of {} ({}) from {} backup {} taken {}",
        format_time(now, 0),
        actor.name,
        target.name,
        target.uuid,
        kind.key(),
        b.id,
        format_time(b.ts, 0),
    ));
}

fn pre_restore_backup(actor: &Actor, target: &Target, online: bool) -> Result<(), String> {
    let cause = format!("Before a restore by {}", actor.name);
    if online {
        capture::capture(&target.uuid, Kind::Force, Reason::plain(cause)).map(|_| ())
    } else {
        capture::capture_offline(&target.uuid, &target.name, cause).map(|_| ())
    }
}

/// Overwrite the target's inventory (container, armour, offhand) with the backup's.
pub fn restore_inventory(actor: &Actor, target: &Target, kind: Kind, b: &Backup, shift: bool) -> bool {
    if !same_version(actor, b) || !confirm_repeat(actor, b, "inventory", shift) {
        return false;
    }
    let online = target.online();
    if let Err(e) = pre_restore_backup(actor, target, online) {
        tell(actor, &settings::msg("restore-failed", &[("%ERROR%", &e)]));
        return false;
    }
    let view = b.inventory_stacks();
    if online {
        let current = inventory::get_contents(&target.uuid);
        inventory::set_contents(&target.uuid, &wire_from_view(&view, &current));
        chat::to_player(&target.uuid, &settings::msg("inventory-restored-player", &[("%NAME%", &actor.name)]));
    } else if !inventory::set_offline_storage(&target.uuid, false, &view[..INV_LEN]) {
        tell(actor, &settings::msg("restore-failed", &[("%ERROR%", "the player's data could not be written")]));
        return false;
    }
    record(actor, target, kind, b, "inventory");
    sound(actor, "inventory");
    tell(actor, &settings::msg("inventory-restored", &[("%NAME%", &target.name)]));
    true
}

/// Overwrite the target's ender chest with the backup's.
pub fn restore_ender(actor: &Actor, target: &Target, kind: Kind, b: &Backup, shift: bool) -> bool {
    if !same_version(actor, b) || !confirm_repeat(actor, b, "ender", shift) {
        return false;
    }
    let online = target.online();
    if let Err(e) = pre_restore_backup(actor, target, online) {
        tell(actor, &settings::msg("restore-failed", &[("%ERROR%", &e)]));
        return false;
    }
    let ender = b.ender_stacks();
    if online {
        inventory::set_ender_chest(&target.uuid, &ender[..ENDER_LEN]);
        chat::to_player(&target.uuid, &settings::msg("ender-restored-player", &[("%NAME%", &actor.name)]));
    } else if !inventory::set_offline_storage(&target.uuid, true, &ender[..ENDER_LEN]) {
        tell(actor, &settings::msg("restore-failed", &[("%ERROR%", "the player's data could not be written")]));
        return false;
    }
    record(actor, target, kind, b, "ender");
    sound(actor, "inventory");
    tell(actor, &settings::msg("ender-restored", &[("%NAME%", &target.name)]));
    true
}

/// Health, hunger or experience level. These need the player online.
pub fn restore_stat(actor: &Actor, target: &Target, kind: Kind, b: &Backup, what: &str) -> bool {
    if !target.online() {
        tell(actor, &settings::msg("needs-online", &[("%NAME%", &target.name)]));
        return false;
    }
    let (sound_key, done, done_player) = match what {
        "health" => {
            let max = player::online_players()
                .into_iter()
                .find(|p| p.player == target.uuid)
                .map_or(20.0, |p| p.max_health);
            let hp = b.health.clamp(0.5, max.max(0.5));
            player::set_health(&target.uuid, f64::from(hp));
            ("hunger", "health-restored", "health-restored-player")
        }
        "food" => {
            let food = b.food.clamp(0, 20);
            player::set_food(&target.uuid, food, 5.0_f32.min(food as f32));
            ("food", "food-restored", "food-restored-player")
        }
        _ => {
            let now = player::xp_level(&target.uuid);
            player::give_exp_levels(&target.uuid, b.xp_level - now);
            ("experience", "xp-restored", "xp-restored-player")
        }
    };
    record(actor, target, kind, b, what);
    sound(actor, sound_key);
    chat::to_player(&target.uuid, &settings::msg(done_player, &[("%NAME%", &actor.name)]));
    tell(actor, &settings::msg(done, &[("%NAME%", &target.name)]));
    true
}

/// Teleport the staff member to where the backup was taken.
pub fn teleport(actor: &Actor, b: &Backup) -> bool {
    let Some(uuid) = &actor.uuid else { return false };
    let to = Location { world: b.world.clone(), pos: Vec3 { x: b.x, y: b.y, z: b.z }, yaw: b.yaw, pitch: b.pitch };
    if b.world.is_empty() || !player::teleport_in(uuid, &to) {
        tell(actor, &settings::msg("teleport-failed", &[]));
        return false;
    }
    sound(actor, "teleport");
    tell(actor, &settings::msg("teleported", &[]));
    true
}

/// Copy one stack of the backup into the staff member's inventory (what does not fit drops).
pub fn give_copy(actor: &Actor, target: &Target, b: &Backup, stack: &[u8]) -> bool {
    let Some(uuid) = &actor.uuid else { return false };
    if stack.is_empty() || !same_version(actor, b) {
        return false;
    }
    inventory::add_item(uuid, stack);
    store::audit(&format!(
        "{} {} copied {} x{} from {}'s backup {}",
        format_time(clock::now_millis(), 0),
        actor.name,
        inventory::item_id(stack),
        inventory::item_count(stack),
        target.name,
        b.id,
    ));
    tell(actor, &settings::msg("item-given", &[]));
    true
}
