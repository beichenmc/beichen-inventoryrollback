//! Taking backups. The live inventory is read through the host; a per-player copy kept current from
//! `inventory-changed` / `ender-chest-changed` covers the two moments the live read can come back
//! empty: a death the host delivers after the scatter (a death caused inside another guest's call
//! is "parked" and its event arrives once that call returns), and a quit after the player left.

use std::collections::HashMap;
use std::sync::LazyLock;

use beichen_plugin_bindings::bindings::beichenmc::plugin::events::{EnderChestChangedEvent, InventoryChangedEvent};
use beichen_plugin_bindings::bindings::beichenmc::plugin::{clock, inventory, player, server};
use mc_data::DATA_VERSION;
use parking_lot::Mutex;

use crate::model::{Backup, ENDER_LEN, Kind, WIRE_LEN, encode_slots, view_from_wire};
use crate::{settings, store};

#[derive(Clone, Default)]
struct Seen {
    name: String,
    /// 46 wire slots.
    wire: Vec<Vec<u8>>,
    /// 27 slots.
    ender: Vec<Vec<u8>>,
}

static SEEN: LazyLock<Mutex<HashMap<String, Seen>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn all_empty(slots: &[Vec<u8>]) -> bool {
    slots.iter().all(Vec::is_empty)
}

/// Start (or restart) tracking `uuid` from its live inventory.
pub fn track(uuid: &str, name: &str) {
    // Remember the account for offline completion/resolution after they leave
    // and across restarts (a rename rewrites the stored name for this uuid).
    store::note_player(uuid, name);
    let wire = inventory::get_contents(uuid);
    let ender = inventory::ender_chest(uuid);
    SEEN.lock().insert(uuid.to_string(), Seen { name: name.to_string(), wire, ender });
}

pub fn untrack(uuid: &str) {
    SEEN.lock().remove(uuid);
}

pub fn on_inventory_changed(e: &InventoryChangedEvent) {
    let mut seen = SEEN.lock();
    let Some(s) = seen.get_mut(&e.player) else { return };
    s.wire.resize(WIRE_LEN, Vec::new());
    for c in &e.changes {
        if let Some(slot) = usize::try_from(c.slot).ok().and_then(|i| s.wire.get_mut(i)) {
            *slot = c.after.clone();
        }
    }
}

pub fn on_ender_chest_changed(e: &EnderChestChangedEvent) {
    let mut seen = SEEN.lock();
    let Some(s) = seen.get_mut(&e.player) else { return };
    s.ender.resize(ENDER_LEN, Vec::new());
    for c in &e.changes {
        if let Some(slot) = usize::try_from(c.slot).ok().and_then(|i| s.ender.get_mut(i)) {
            *slot = c.after.clone();
        }
    }
}

/// What a backup records about where and why.
pub struct Reason {
    pub cause: String,
    pub killer: Option<String>,
    /// Overrides the live position (the death position).
    pub pos: Option<(f64, f64, f64)>,
}

impl Reason {
    pub fn plain(cause: impl Into<String>) -> Reason {
        Reason { cause: cause.into(), killer: None, pos: None }
    }
}

/// Save a backup of an online (or just-left) player. `Ok(None)` when saving is off or the player
/// opted out of this type; `Err` when the write failed.
pub fn capture(uuid: &str, kind: Kind, reason: Reason) -> Result<Option<i64>, String> {
    let cfg = settings::config();
    if kind != Kind::Force {
        if !settings::enabled() {
            return Ok(None);
        }
        if let Some(node) = kind.save_node()
            && player::explicit_permission(uuid, node) == Some(false)
        {
            return Ok(None);
        }
    }
    let seen = SEEN.lock().get(uuid).cloned().unwrap_or_default();

    let mut wire = inventory::get_contents(uuid);
    if all_empty(&wire) && !all_empty(&seen.wire) {
        wire = seen.wire.clone();
    }
    let mut ender = inventory::ender_chest(uuid);
    if all_empty(&ender) && !all_empty(&seen.ender) {
        ender = seen.ender.clone();
    }

    let snap = player::online_players().into_iter().find(|p| p.player == uuid);
    let name = snap
        .as_ref()
        .map(|p| p.name.clone())
        .or_else(|| server::get_player_info(uuid).map(|i| i.name))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| if seen.name.is_empty() { uuid.to_string() } else { seen.name.clone() });
    let loc = player::position(uuid);
    let (world, mut x, mut y, mut z, yaw, pitch) = match &loc {
        Some(l) => (l.world.clone(), l.pos.x, l.pos.y, l.pos.z, l.yaw, l.pitch),
        None => (player::world_of(uuid).unwrap_or_default(), 0.0, 0.0, 0.0, 0.0, 0.0),
    };
    if let Some((px, py, pz)) = reason.pos {
        (x, y, z) = (px, py, pz);
    }
    let now = clock::now_millis();
    let backup = Backup {
        id: 0,
        ts: now,
        data_version: DATA_VERSION,
        name,
        world,
        x,
        y,
        z,
        yaw,
        pitch,
        health: snap.as_ref().map_or(20.0, |p| p.health),
        max_health: snap.as_ref().map_or(20.0, |p| p.max_health),
        food: snap.as_ref().map_or(20, |p| p.food_level),
        xp_level: player::xp_level(uuid),
        cause: reason.cause,
        killer: reason.killer,
        inventory: encode_slots(&view_from_wire(&wire), crate::model::INV_LEN),
        ender: encode_slots(&ender, ENDER_LEN),
        restored: Vec::new(),
    };
    store::append(uuid, kind, backup, cfg.max(kind), cfg.min_ts(now)).map(Some)
}

/// A forced backup of an offline player from their saved playerdata (used before an offline
/// restore overwrites it). Health, hunger and position are not known offline.
pub fn capture_offline(uuid: &str, name: &str, cause: String) -> Result<i64, String> {
    let cfg = settings::config();
    let now = clock::now_millis();
    let backup = Backup {
        id: 0,
        ts: now,
        data_version: DATA_VERSION,
        name: name.to_string(),
        world: String::new(),
        x: 0.0,
        y: 0.0,
        z: 0.0,
        yaw: 0.0,
        pitch: 0.0,
        health: 0.0,
        max_health: 0.0,
        food: 0,
        xp_level: 0,
        cause,
        killer: None,
        inventory: encode_slots(&inventory::offline_storage(uuid, false), crate::model::INV_LEN),
        ender: encode_slots(&inventory::offline_storage(uuid, true), ENDER_LEN),
        restored: Vec::new(),
    };
    store::append(uuid, Kind::Force, backup, cfg.max(Kind::Force), cfg.min_ts(now))
}
