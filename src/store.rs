//! Backup files through the host's plugin storage: `backups/<uuid>/<type>.jsonl`, one backup per
//! line, oldest first. Each save rewrites the player's file for that type whole; the host's
//! `write-file` replaces it atomically and a `read-file` sees writes still queued, so two saves in
//! the same tick both land.

use beichen_plugin_bindings::bindings::beichenmc::plugin::{log, storage};

use crate::model::{Backup, Kind, RestoreMark, decode_lines, encode_lines, push_capped};

/// The restore audit (one line per restore).
pub const AUDIT_FILE: &str = "restores.log";
/// The `/ir enable|disable` switch, so it survives a restart.
const ENABLED_KEY: &str = "enabled";

fn path(uuid: &str, kind: Kind) -> String {
    format!("backups/{uuid}/{}.jsonl", kind.key())
}

/// A uuid as it may appear in a file name: hex and hyphens only.
pub fn safe_uuid(uuid: &str) -> bool {
    !uuid.is_empty() && uuid.len() <= 36 && uuid.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// Backups of one player and type, oldest first.
pub fn load(uuid: &str, kind: Kind) -> Vec<Backup> {
    if !safe_uuid(uuid) {
        return Vec::new();
    }
    let Some(bytes) = storage::read_file(&path(uuid, kind)) else {
        return Vec::new();
    };
    let (list, bad) = decode_lines(&String::from_utf8_lossy(&bytes));
    if bad > 0 {
        log::log(log::Level::Warn, &format!("inventoryrollback: skipped {bad} unreadable line(s) in {}", path(uuid, kind)));
    }
    list
}

fn save(uuid: &str, kind: Kind, list: &[Backup]) -> Result<(), String> {
    if !safe_uuid(uuid) {
        return Err(format!("bad uuid {uuid:?}"));
    }
    storage::write_file(&path(uuid, kind), encode_lines(list).as_bytes())
}

/// Store `backup` under its player, dropping what `max`/`min_ts` no longer keep. Returns its id.
pub fn append(uuid: &str, kind: Kind, backup: Backup, max: usize, min_ts: Option<i64>) -> Result<i64, String> {
    let mut list = load(uuid, kind);
    let id = push_capped(&mut list, backup, max, min_ts);
    save(uuid, kind, &list)?;
    Ok(id)
}

pub fn find(uuid: &str, kind: Kind, id: i64) -> Option<Backup> {
    load(uuid, kind).into_iter().find(|b| b.id == id)
}

/// Record a restore on the backup.
pub fn mark_restored(uuid: &str, kind: Kind, id: i64, mark: RestoreMark) {
    let mut list = load(uuid, kind);
    let Some(b) = list.iter_mut().find(|b| b.id == id) else { return };
    b.restored.push(mark);
    if let Err(e) = save(uuid, kind, &list) {
        log::log(log::Level::Warn, &format!("inventoryrollback: cannot mark backup {id} restored: {e}"));
    }
}

/// How many backups of each type a player has.
pub fn counts(uuid: &str) -> Vec<(Kind, usize)> {
    Kind::ALL.into_iter().map(|k| (k, load(uuid, k).len())).collect()
}

pub fn audit(line: &str) {
    if let Err(e) = storage::append_file(AUDIT_FILE, format!("{line}\n").as_bytes()) {
        log::log(log::Level::Warn, &format!("inventoryrollback: cannot write {AUDIT_FILE}: {e}"));
    }
}

/// The stored `/ir enable|disable` choice, if any.
pub fn enabled_override() -> Option<bool> {
    storage::get(ENABLED_KEY).map(|v| v.first() == Some(&1))
}

pub fn set_enabled(on: bool) {
    storage::set(ENABLED_KEY, &[u8::from(on)]);
}
