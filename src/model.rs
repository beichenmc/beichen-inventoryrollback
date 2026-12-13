//! Backups as data: the record, its JSONL file format, the wire <-> view slot mapping and the
//! per-type cap. No host calls here, so everything in this module is unit-tested natively.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use serde::{Deserialize, Serialize};

/// Slots of the stored inventory, in `inventory.offline-storage` order: 0..=35 container (hotbar
/// first), 36..=39 armour feet -> head, 40 offhand.
pub const INV_LEN: usize = 41;
/// Ender chest slots.
pub const ENDER_LEN: usize = 27;
/// `inventory.get-contents` length (container 0: result, 2x2 grid, armour, main, hotbar, offhand).
pub const WIRE_LEN: usize = 46;

/// Why a backup was taken. The file name and the `max-saves` key are [`Kind::key`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Death,
    Join,
    Quit,
    WorldChange,
    Force,
}

impl Kind {
    pub const ALL: [Kind; 5] = [Kind::Death, Kind::Join, Kind::Quit, Kind::WorldChange, Kind::Force];

    /// `config.yml` `max-saves.<key>`, `backups/<uuid>/<key>.jsonl`.
    pub fn key(self) -> &'static str {
        match self {
            Kind::Death => "death",
            Kind::Join => "join",
            Kind::Quit => "quit",
            Kind::WorldChange => "world-change",
            Kind::Force => "force",
        }
    }

    #[cfg(test)]
    pub fn from_key(key: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.key() == key)
    }

    /// The menu label.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Death => "Deaths",
            Kind::Join => "Joins",
            Kind::Quit => "Quits",
            Kind::WorldChange => "World changes",
            Kind::Force => "Forced backups",
        }
    }

    /// The menu icon.
    pub fn icon(self) -> &'static str {
        match self {
            Kind::Death => "minecraft:skeleton_skull",
            Kind::Join => "minecraft:emerald",
            Kind::Quit => "minecraft:redstone",
            Kind::WorldChange => "minecraft:ender_pearl",
            Kind::Force => "minecraft:diamond",
        }
    }

    /// Per-player opt-out node; an explicit `false` skips the automatic save.
    pub fn save_node(self) -> Option<&'static str> {
        Some(match self {
            Kind::Death => "inventoryrollbackplus.deathsave",
            Kind::Join => "inventoryrollbackplus.joinsave",
            Kind::Quit => "inventoryrollbackplus.leavesave",
            Kind::WorldChange => "inventoryrollbackplus.worldchangesave",
            Kind::Force => return None,
        })
    }

    /// Default `max-saves` per backup kind.
    pub fn default_max(self) -> usize {
        match self {
            Kind::Death => 50,
            _ => 10,
        }
    }
}

/// One restore applied from a backup, kept on the backup so the menu can show it and a second
/// full restore asks for a shift-click.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RestoreMark {
    /// Staff name, or `CONSOLE`.
    pub by: String,
    /// Epoch millis.
    pub at: i64,
    /// `inventory`, `ender`, `health`, `food`, `xp`.
    pub what: String,
}

/// One backup. `inventory`/`ender` hold base64 of the host's `item-stack` bytes, `""` for an empty
/// slot. Those bytes are the network encoding of the server version that wrote them, which is why
/// every backup carries `data_version` and a restore across versions is refused.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Backup {
    /// Unique per player and type (epoch millis, bumped on a collision).
    pub id: i64,
    /// Epoch millis.
    pub ts: i64,
    pub data_version: i32,
    pub name: String,
    pub world: String,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    #[serde(default)]
    pub yaw: f32,
    #[serde(default)]
    pub pitch: f32,
    pub health: f32,
    #[serde(default)]
    pub max_health: f32,
    pub food: i32,
    pub xp_level: i32,
    /// Human-readable reason: the death message, `Joined`, `Forced by Staff`, ...
    pub cause: String,
    #[serde(default)]
    pub killer: Option<String>,
    pub inventory: Vec<String>,
    pub ender: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub restored: Vec<RestoreMark>,
}

impl Backup {
    pub fn inventory_stacks(&self) -> Vec<Vec<u8>> {
        decode_slots(&self.inventory, INV_LEN)
    }

    pub fn ender_stacks(&self) -> Vec<Vec<u8>> {
        decode_slots(&self.ender, ENDER_LEN)
    }

    /// Non-empty stacks in the inventory and ender chest.
    pub fn item_count(&self) -> (usize, usize) {
        let n = |v: &[String]| v.iter().filter(|s| !s.is_empty()).count();
        (n(&self.inventory), n(&self.ender))
    }

    pub fn restored(&self, what: &str) -> Option<&RestoreMark> {
        self.restored.iter().rev().find(|m| m.what == what)
    }
}

pub fn encode_slots(stacks: &[Vec<u8>], len: usize) -> Vec<String> {
    (0..len)
        .map(|i| stacks.get(i).filter(|s| !s.is_empty()).map(|s| B64.encode(s)).unwrap_or_default())
        .collect()
}

/// A slot that does not decode comes back empty rather than failing the whole backup.
pub fn decode_slots(slots: &[String], len: usize) -> Vec<Vec<u8>> {
    (0..len)
        .map(|i| slots.get(i).filter(|s| !s.is_empty()).and_then(|s| B64.decode(s).ok()).unwrap_or_default())
        .collect()
}

/// `get-contents` (wire) index of stored inventory slot `view`.
pub fn wire_of_view(view: usize) -> usize {
    match view {
        0..=8 => 36 + view,
        9..=35 => view,
        36..=39 => 44 - view,
        _ => 45,
    }
}

/// The 46 wire slots as the 41 stored ones. The 2x2 crafting grid and its result are not backed up
/// (vanilla `Inventory` does not hold them either).
pub fn view_from_wire(wire: &[Vec<u8>]) -> Vec<Vec<u8>> {
    (0..INV_LEN).map(|v| wire.get(wire_of_view(v)).cloned().unwrap_or_default()).collect()
}

/// The stored inventory written over `current` (46 wire slots): every backed-up slot is replaced,
/// the crafting grid keeps what the player has in it now so a restore never deletes those items.
pub fn wire_from_view(view: &[Vec<u8>], current: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let mut wire: Vec<Vec<u8>> = (0..WIRE_LEN).map(|i| current.get(i).cloned().unwrap_or_default()).collect();
    for v in 0..INV_LEN {
        wire[wire_of_view(v)] = view.get(v).cloned().unwrap_or_default();
    }
    wire
}

/// Parse a backup file. Lines that do not parse are skipped and counted, never fatal.
pub fn decode_lines(text: &str) -> (Vec<Backup>, usize) {
    let mut out = Vec::new();
    let mut bad = 0;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        match serde_json::from_str::<Backup>(line) {
            Ok(b) => out.push(b),
            Err(_) => bad += 1,
        }
    }
    (out, bad)
}

pub fn encode_lines(backups: &[Backup]) -> String {
    let mut s = String::new();
    for b in backups {
        if let Ok(line) = serde_json::to_string(b) {
            s.push_str(&line);
            s.push('\n');
        }
    }
    s
}

/// Append `backup` (oldest first in `list`), giving it an id unique in the list, then drop backups
/// older than `min_ts` and the oldest ones over `max`. Returns the id given.
pub fn push_capped(list: &mut Vec<Backup>, mut backup: Backup, max: usize, min_ts: Option<i64>) -> i64 {
    let mut id = backup.ts;
    while list.iter().any(|b| b.id == id) {
        id += 1;
    }
    backup.id = id;
    list.push(backup);
    if let Some(min) = min_ts {
        list.retain(|b| b.ts >= min || b.id == id);
    }
    let max = max.max(1);
    if list.len() > max {
        let drop = list.len() - max;
        list.drain(..drop);
    }
    id
}

/// `dd/MM/yyyy HH:mm:ss` of epoch millis shifted by `offset_min` minutes.
pub fn format_time(ms: i64, offset_min: i32) -> String {
    let secs = ms.div_euclid(1000) + i64::from(offset_min) * 60;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!("{d:02}/{m:02}/{y:04} {:02}:{:02}:{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// Howard Hinnant's `civil_from_days`: days since 1970-01-01 -> (year, month, day).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// `time-zone` from config.yml: `UTC`, `GMT`, `Z`, `+01:00`, `-0530`, `UTC+2`, `GMT-3`.
/// Region names (`Europe/Madrid`) need a tz database the guest does not carry: `None`.
pub fn parse_offset(tz: &str) -> Option<i32> {
    let t = tz.trim();
    let rest = t
        .strip_prefix("UTC")
        .or_else(|| t.strip_prefix("GMT"))
        .unwrap_or(t);
    if rest.is_empty() || rest == "Z" {
        return Some(0);
    }
    let (sign, digits) = match rest.as_bytes()[0] {
        b'+' => (1, &rest[1..]),
        b'-' => (-1, &rest[1..]),
        _ => return None,
    };
    if !digits.is_ascii() {
        return None;
    }
    let (h, m) = match digits.split_once(':') {
        Some((h, m)) => (h, m),
        None if digits.len() == 4 => (&digits[..2], &digits[2..]),
        None => (digits, "0"),
    };
    if h.is_empty() || m.is_empty() || !h.bytes().all(|b| b.is_ascii_digit()) || !m.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let h: i32 = h.parse().ok()?;
    let m: i32 = m.parse().ok()?;
    (h <= 14 && m < 60).then_some(sign * (h * 60 + m))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backup(ts: i64) -> Backup {
        Backup {
            id: 0,
            ts,
            data_version: 1,
            name: "Ana".into(),
            world: "minecraft:overworld".into(),
            x: 1.0,
            y: 64.0,
            z: -3.5,
            yaw: 0.0,
            pitch: 0.0,
            health: 20.0,
            max_health: 20.0,
            food: 20,
            xp_level: 3,
            cause: "Joined".into(),
            killer: None,
            inventory: encode_slots(&[vec![1, 2, 3]], INV_LEN),
            ender: encode_slots(&[], ENDER_LEN),
            restored: Vec::new(),
        }
    }

    #[test]
    fn wire_view_round_trip_keeps_every_backed_up_slot() {
        let wire: Vec<Vec<u8>> = (0..WIRE_LEN).map(|i| vec![i as u8 + 1]).collect();
        let view = view_from_wire(&wire);
        assert_eq!(view.len(), INV_LEN);
        assert_eq!(view[0], vec![37], "view 0 = hotbar 0 = wire 36");
        assert_eq!(view[9], vec![10], "view 9 = main row = wire 9");
        assert_eq!(view[36], vec![9], "view 36 = feet = wire 8");
        assert_eq!(view[39], vec![6], "view 39 = head = wire 5");
        assert_eq!(view[40], vec![46], "view 40 = offhand = wire 45");
        let back = wire_from_view(&view, &wire);
        assert_eq!(back, wire);
    }

    #[test]
    fn restore_keeps_the_crafting_grid_and_clears_other_slots() {
        let current: Vec<Vec<u8>> = (0..WIRE_LEN).map(|i| vec![100 + i as u8]).collect();
        let view = vec![Vec::new(); INV_LEN];
        let wire = wire_from_view(&view, &current);
        for (i, slot) in wire.iter().enumerate().take(5) {
            assert_eq!(*slot, current[i], "craft slot {i} untouched");
        }
        assert!(wire[5..].iter().all(Vec::is_empty), "every backed-up slot takes the backup's (empty) value");
    }

    #[test]
    fn slots_round_trip_through_base64_and_bad_slots_read_empty() {
        let stacks = vec![vec![], vec![0, 255, 7], vec![42]];
        let enc = encode_slots(&stacks, 4);
        assert_eq!(enc[0], "");
        assert_eq!(enc[3], "", "padded to len");
        let dec = decode_slots(&enc, 4);
        assert_eq!(dec, vec![vec![], vec![0, 255, 7], vec![42], vec![]]);
        let bad = decode_slots(&["!!not base64".to_string()], 1);
        assert_eq!(bad, vec![Vec::<u8>::new()]);
    }

    #[test]
    fn lines_round_trip_and_a_torn_line_is_skipped() {
        let mut list = Vec::new();
        push_capped(&mut list, backup(1000), 10, None);
        push_capped(&mut list, backup(2000), 10, None);
        let mut text = encode_lines(&list);
        text.push_str("{\"id\": 3, \"trunc");
        let (back, bad) = decode_lines(&text);
        assert_eq!(back, list);
        assert_eq!(bad, 1);
    }

    #[test]
    fn push_caps_to_the_newest_and_ids_stay_unique() {
        let mut list = Vec::new();
        let a = push_capped(&mut list, backup(5000), 3, None);
        let b = push_capped(&mut list, backup(5000), 3, None);
        assert_ne!(a, b, "same-millisecond backups get distinct ids");
        push_capped(&mut list, backup(6000), 3, None);
        push_capped(&mut list, backup(7000), 3, None);
        assert_eq!(list.len(), 3);
        assert_eq!(list.iter().map(|b| b.ts).collect::<Vec<_>>(), vec![5000, 6000, 7000]);
        assert_eq!(list[0].id, b, "the oldest of the two same-ms backups went first");
    }

    #[test]
    fn push_drops_backups_older_than_the_age_limit_but_never_the_new_one() {
        let mut list = Vec::new();
        push_capped(&mut list, backup(1000), 10, None);
        push_capped(&mut list, backup(9000), 10, None);
        push_capped(&mut list, backup(500), 10, Some(5000));
        assert_eq!(list.iter().map(|b| b.ts).collect::<Vec<_>>(), vec![9000, 500]);
    }

    #[test]
    fn time_formats_in_utc_and_with_an_offset() {
        assert_eq!(format_time(0, 0), "01/01/1970 00:00:00");
        // 2026-11-30T14:31:02Z
        assert_eq!(format_time(1_796_049_062_000, 0), "30/11/2026 14:31:02");
        assert_eq!(format_time(1_796_049_062_000, 60), "30/11/2026 15:31:02");
        assert_eq!(format_time(1_796_049_062_000, -15 * 60), "29/11/2026 23:31:02");
        // Leap day.
        assert_eq!(format_time(1_709_164_800_000, 0), "29/02/2024 00:00:00");
    }

    #[test]
    fn offsets_parse_and_region_names_do_not() {
        assert_eq!(parse_offset("UTC"), Some(0));
        assert_eq!(parse_offset("+01:00"), Some(60));
        assert_eq!(parse_offset("-0530"), Some(-330));
        assert_eq!(parse_offset("UTC+2"), Some(120));
        assert_eq!(parse_offset("GMT-3"), Some(-180));
        assert_eq!(parse_offset("Europe/Madrid"), None);
        assert_eq!(parse_offset("+-1:00"), None);
        assert_eq!(parse_offset("+01:-30"), None);
        assert_eq!(parse_offset("+éé"), None);
    }

    #[test]
    fn kinds_round_trip_their_keys() {
        for k in Kind::ALL {
            assert_eq!(Kind::from_key(k.key()), Some(k));
        }
    }
}
