//! Backup files through the host's plugin storage: `backups/<uuid>/<type>.jsonl`, one backup per
//! line, oldest first. Each save rewrites the player's file for that type whole; the host's
//! `write-file` replaces it atomically and a `read-file` sees writes still queued, so two saves in
//! the same tick both land.
//!
//! The known-players registry (`known-players.txt`, `<uuid> <name>` per line) remembers every
//! player seen since the plugin loaded — across reconnects and restarts — so tab-completion and
//! `/ir restore` can resolve and offer recently-offline accounts by their current name. The host
//! exposes no list-offline-players call, so the guest keeps its own map; a rename updates the
//! stored name for that uuid.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use beichen_plugin_bindings::bindings::beichenmc::plugin::{clock, log, storage};
use parking_lot::Mutex;

use crate::model::{Backup, Kind, RestoreMark, decode_lines, encode_lines, push_capped};

/// The restore audit (one line per restore).
pub const AUDIT_FILE: &str = "restores.log";
/// The `/ir enable|disable` switch, so it survives a restart.
const ENABLED_KEY: &str = "enabled";
/// Every player this guest has seen (`<uuid> <name>` lines), for offline completion/resolution.
const KNOWN_FILE: &str = "known-players.txt";

fn path(uuid: &str, kind: Kind) -> String {
    format!("backups/{uuid}/{}.jsonl", kind.key())
}

/// A uuid as it may appear in a file name: hex and hyphens only.
pub fn safe_uuid(uuid: &str) -> bool {
    !uuid.is_empty() && uuid.len() <= 36 && uuid.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// Backups of one player and type, oldest first. Backups past `max-age-days` are expired here,
/// so every reader (menus, counts, find, the next append) agrees they are gone even when no new
/// backup of that type has been taken since they aged out.
pub fn load(uuid: &str, kind: Kind) -> Vec<Backup> {
    if !safe_uuid(uuid) {
        return Vec::new();
    }
    let Some(bytes) = storage::read_file(&path(uuid, kind)) else {
        return Vec::new();
    };
    let (mut list, bad) = decode_lines(&String::from_utf8_lossy(&bytes));
    if bad > 0 {
        log::log(log::Level::Warn, &format!("inventoryrollback: skipped {bad} unreadable line(s) in {}", path(uuid, kind)));
    }
    if let Some(min_ts) = crate::settings::config().min_ts(clock::now_millis()) {
        list.retain(|b| b.ts >= min_ts);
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

// --- known players -----------------------------------------------------------

#[derive(Default)]
struct KnownPlayers {
    loaded: bool,
    by_uuid: BTreeMap<String, String>,
}

static KNOWN: LazyLock<Mutex<KnownPlayers>> = LazyLock::new(|| Mutex::new(KnownPlayers::default()));

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 16
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Insert `(uuid, name)` into `map`, evicting any other UUID currently holding `name`
/// (case-insensitive) so a username swap never leaves two UUIDs mapped to the same name.
/// Returns `true` if the map changed.
pub fn insert_known_player(map: &mut BTreeMap<String, String>, uuid: &str, name: &str) -> bool {
    if !safe_uuid(uuid) || !valid_name(name) {
        return false;
    }
    let uuid = uuid.to_ascii_lowercase();
    let mut changed = false;
    map.retain(|existing_uuid, existing_name| {
        if existing_uuid != &uuid && existing_name.eq_ignore_ascii_case(name) {
            changed = true;
            false
        } else {
            true
        }
    });
    if map.get(&uuid).map(String::as_str) != Some(name) {
        map.insert(uuid, name.to_string());
        changed = true;
    }
    changed
}

/// Parse `known-players.txt`: `<uuid> <name>` lines, the last line for a uuid or reused name wins
/// (a rename or name swap), malformed lines are skipped.
pub fn parse_known_players(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(uuid), Some(name)) = (parts.next(), parts.next()) {
            insert_known_player(&mut out, uuid, name);
        }
    }
    out
}

pub fn encode_known_players(map: &BTreeMap<String, String>) -> String {
    let mut s = String::new();
    for (uuid, name) in map {
        s.push_str(&format!("{uuid} {name}\n"));
    }
    s
}

/// The known player whose current name matches `name` (case-insensitive).
pub fn find_known_by_name<'a>(map: &'a BTreeMap<String, String>, name: &str) -> Option<(&'a str, &'a str)> {
    map.iter()
        .find(|(_, n)| n.eq_ignore_ascii_case(name))
        .map(|(uuid, n)| (uuid.as_str(), n.as_str()))
}

fn ensure_loaded(known: &mut KnownPlayers) {
    if known.loaded {
        return;
    }
    known.loaded = true;
    if let Some(bytes) = storage::read_file(KNOWN_FILE) {
        known.by_uuid = parse_known_players(&String::from_utf8_lossy(&bytes));
    }
}

/// Remember a player (join, plugin enable with them online, or a successful resolve). A changed
/// name for a known uuid (or a username reused by a different uuid) rewrites the registry file
/// whole, so a failed write is retried by the next new/renamed player instead of losing the entry
/// silently within this process.
pub fn note_player(uuid: &str, name: &str) {
    if !safe_uuid(uuid) || !valid_name(name) {
        return;
    }
    let encoded = {
        let mut known = KNOWN.lock();
        ensure_loaded(&mut known);
        insert_known_player(&mut known.by_uuid, uuid, name)
            .then(|| encode_known_players(&known.by_uuid))
    };
    if let Some(text) = encoded {
        if let Err(e) = storage::write_file(KNOWN_FILE, text.as_bytes()) {
            log::log(log::Level::Warn, &format!("inventoryrollback: cannot write {KNOWN_FILE}: {e}"));
        }
    }
}

/// Every remembered player as `(uuid, name)`, sorted by uuid.
pub fn known_players() -> Vec<(String, String)> {
    let mut known = KNOWN.lock();
    ensure_loaded(&mut known);
    known.by_uuid.iter().map(|(u, n)| (u.clone(), n.clone())).collect()
}

/// Remembered player names matching `prefix` (case-insensitive), without cloning the full map.
pub fn known_names_matching(prefix: &str) -> Vec<String> {
    let prefix_lower = prefix.to_ascii_lowercase();
    let mut known = KNOWN.lock();
    ensure_loaded(&mut known);
    known
        .by_uuid
        .values()
        .filter(|name| name.to_ascii_lowercase().starts_with(&prefix_lower))
        .cloned()
        .collect()
}

/// The remembered player currently called `name`, if any.
pub fn known_by_name(name: &str) -> Option<(String, String)> {
    let mut known = KNOWN.lock();
    ensure_loaded(&mut known);
    find_known_by_name(&known.by_uuid, name).map(|(u, n)| (u.to_string(), n.to_string()))
}

/// The remembered current name of `uuid`, if any.
pub fn known_name(uuid: &str) -> Option<String> {
    let mut known = KNOWN.lock();
    ensure_loaded(&mut known);
    known.by_uuid.get(&uuid.to_ascii_lowercase()).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "00000000-0000-0000-0000-00000000000a";
    const B: &str = "00000000-0000-0000-0000-00000000000b";

    #[test]
    fn known_players_parse_rename_and_skip_garbage() {
        let text = format!("{A} Ana\nnot a player line\n{B} Bob\n{A} AnaRenamed\n../../etc Evil\n{C} Bad-Name\n", C = "zzzz");
        let map = parse_known_players(&text);
        assert_eq!(map.len(), 2, "only the two well-formed uuids survive: {map:?}");
        assert_eq!(map.get(A).map(String::as_str), Some("AnaRenamed"), "the last line wins (rename)");
        assert_eq!(find_known_by_name(&map, "anarenamed"), Some((A, "AnaRenamed")), "case-insensitive");
        assert_eq!(find_known_by_name(&map, "Ana"), None, "the pre-rename name no longer resolves here");
        assert_eq!(find_known_by_name(&map, "Nobody"), None);
    }

    #[test]
    fn known_players_round_trip_through_the_file_format() {
        let mut map = BTreeMap::new();
        map.insert(A.to_string(), "Ana".to_string());
        map.insert(B.to_string(), "Bob".to_string());
        let text = encode_known_players(&map);
        assert_eq!(parse_known_players(&text), map);
        assert!(text.lines().all(|l| l.split_whitespace().count() == 2));
    }

    #[test]
    fn username_reuse_across_uuids_evicts_older_uuid() {
        let mut map = BTreeMap::new();
        assert!(insert_known_player(&mut map, A, "Hero"));
        // Same uuid + same exact name is a no-op.
        assert!(!insert_known_player(&mut map, A, "Hero"));
        // Account B claims "hero" (case-insensitive match against A's "Hero"): A is evicted so
        // lookups resolve exclusively to B, never back to A.
        assert!(insert_known_player(&mut map, B, "hero"));
        assert_eq!(map.len(), 1);
        assert_eq!(map.get(A), None);
        assert_eq!(map.get(B).map(String::as_str), Some("hero"));
        assert_eq!(find_known_by_name(&map, "Hero"), Some((B, "hero")));

        // Parsing a persisted file with duplicate names also keeps only the latest owner.
        let parsed = parse_known_players(&format!("{A} Hero\n{B} hero\n"));
        assert_eq!(parsed.len(), 1);
        assert_eq!(find_known_by_name(&parsed, "HERO"), Some((B, "hero")));
    }
}
