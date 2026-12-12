//! `config.yml` and `messages.yml` (both optional, in the plugin's data directory). Keys follow
//! a compatible backup-plugin schema; unknown keys are ignored so existing
//! config files can be dropped in as they are. Parsing is pure (`from_yaml`), so it is tested
//! natively; `load` reads the files through the host.

use std::collections::HashMap;

use serde_yaml::{self, Value};

use crate::model::{Kind, parse_offset};

/// A feedback sound: a sound event id (`minecraft:entity.enderman.teleport`) and its volume.
#[derive(Clone, Debug, PartialEq)]
pub struct Sound {
    pub id: String,
    pub volume: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// `enabled` — the starting value; `/ir enable|disable` overrides it at runtime (kept in storage).
    pub enabled: bool,
    /// `max-saves.<type>`.
    pub max_saves: HashMap<Kind, usize>,
    /// `max-age-days`: backups older than this are dropped on the next save of the
    /// same type. 0 = keep until `max-saves` pushes them out.
    pub max_age_days: u32,
    /// `time-zone`, as minutes east of UTC.
    pub utc_offset_min: i32,
    /// `restore-to-player-button`: show the "overwrite the player's inventory" button.
    pub restore_button: bool,
    /// `sounds.<teleport|inventory|food|hunger|experience>`; `None` = disabled.
    pub sounds: HashMap<&'static str, Option<Sound>>,
    /// Warnings collected while parsing, logged by `load`.
    pub warnings: Vec<String>,
}

pub const SOUND_KEYS: [&str; 5] = ["teleport", "inventory", "food", "hunger", "experience"];

fn default_sound(key: &str) -> Sound {
    let id = match key {
        "teleport" => "minecraft:entity.enderman.teleport",
        "inventory" => "minecraft:entity.player.levelup",
        "food" => "minecraft:entity.generic.eat",
        "hunger" => "minecraft:entity.horse.saddle",
        _ => "minecraft:entity.experience_orb.pickup",
    };
    Sound { id: id.to_string(), volume: 1.0 }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            enabled: true,
            max_saves: Kind::ALL.into_iter().map(|k| (k, k.default_max())).collect(),
            max_age_days: 0,
            utc_offset_min: 0,
            restore_button: true,
            sounds: SOUND_KEYS.into_iter().map(|k| (k, Some(default_sound(k)))).collect(),
            warnings: Vec::new(),
        }
    }
}

/// Legacy Bukkit `Sound` enum names mapped to sound event ids.
/// Anything else must be given as an id (`minecraft:...` or `entity.x.y`).
fn bukkit_sound(name: &str) -> Option<&'static str> {
    Some(match name {
        "ENTITY_ENDERMAN_TELEPORT" => "minecraft:entity.enderman.teleport",
        "ENTITY_PLAYER_LEVELUP" => "minecraft:entity.player.levelup",
        "ENTITY_GENERIC_EAT" => "minecraft:entity.generic.eat",
        "ENTITY_HORSE_SADDLE" => "minecraft:entity.horse.saddle",
        "ENTITY_EXPERIENCE_ORB_PICKUP" => "minecraft:entity.experience_orb.pickup",
        "BLOCK_NOTE_BLOCK_PLING" => "minecraft:block.note_block.pling",
        "ENTITY_ITEM_PICKUP" => "minecraft:entity.item.pickup",
        _ => return None,
    })
}

fn sound_id(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.contains(':') {
        Some(raw.to_string())
    } else if raw.contains('.') {
        Some(format!("minecraft:{raw}"))
    } else {
        bukkit_sound(&raw.to_ascii_uppercase()).map(str::to_string)
    }
}

fn get<'a>(v: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(v, |cur, key| cur.get(*key))
}

impl Config {
    pub fn from_yaml(text: &str) -> Config {
        let mut c = Config::default();
        let v: Value = match serde_yaml::from_str(text) {
            Ok(v) => v,
            Err(e) => {
                c.warnings.push(format!("config.yml does not parse, using defaults: {e}"));
                return c;
            }
        };
        if let Some(b) = get(&v, &["enabled"]).and_then(Value::as_bool) {
            c.enabled = b;
        }
        for k in Kind::ALL {
            if let Some(n) = get(&v, &["max-saves", k.key()]).and_then(Value::as_u64) {
                c.max_saves.insert(k, (n as usize).max(1));
            }
        }
        if let Some(n) = get(&v, &["max-age-days"]).and_then(Value::as_u64) {
            c.max_age_days = n.min(u64::from(u32::MAX)) as u32;
        }
        if let Some(tz) = get(&v, &["time-zone"]).and_then(Value::as_str) {
            match parse_offset(tz) {
                Some(off) => c.utc_offset_min = off,
                None => c.warnings.push(format!(
                    "time-zone {tz:?} is not a fixed offset (use e.g. \"+01:00\"); times are shown in UTC"
                )),
            }
        }
        if let Some(b) = get(&v, &["restore-to-player-button"]).and_then(Value::as_bool) {
            c.restore_button = b;
        }
        for key in SOUND_KEYS {
            let Some(s) = get(&v, &["sounds", key]) else { continue };
            if get(s, &["enabled"]).and_then(Value::as_bool) == Some(false) {
                c.sounds.insert(key, None);
                continue;
            }
            let mut sound = default_sound(key);
            if let Some(raw) = get(s, &["sound"]).and_then(Value::as_str) {
                match sound_id(raw) {
                    Some(id) => sound.id = id,
                    None => c.warnings.push(format!(
                        "sounds.{key}.sound {raw:?} is unknown; give a sound id like \"minecraft:entity.player.levelup\""
                    )),
                }
            }
            if let Some(vol) = get(s, &["volume"]).and_then(Value::as_f64) {
                sound.volume = vol as f32;
            }
            c.sounds.insert(key, Some(sound));
        }
        c
    }

    pub fn max(&self, k: Kind) -> usize {
        self.max_saves.get(&k).copied().unwrap_or(k.default_max())
    }

    /// The oldest timestamp a save of `now` keeps, or `None` without an age limit.
    pub fn min_ts(&self, now: i64) -> Option<i64> {
        (self.max_age_days > 0).then(|| now.saturating_sub(i64::from(self.max_age_days).saturating_mul(86_400_000)))
    }
}

/// Every message with its default. `%NAME%`, `%TYPE%`, `%TIME%`, `%VERSION%` are filled in where
/// they apply. `&` colour codes.
pub const DEFAULT_MESSAGES: &[(&str, &str)] = &[
    ("prefix", "&f[&bInventoryRollback&f]&r "),
    ("no-permission", "&cYou do not have permission!"),
    ("player-only", "&cThis command can only be run by a player."),
    ("plugin-enabled", "&2InventoryRollback is now enabled."),
    ("plugin-disabled", "&2InventoryRollback is now disabled; no backups are taken."),
    ("plugin-reloaded", "&2The configuration has been reloaded."),
    ("not-online", "&c%NAME% is not online."),
    ("not-found", "&c%NAME% has never played on this server."),
    ("no-backups", "&c%NAME% has no backups."),
    ("force-saved-player", "&2Backup saved for %NAME%."),
    ("force-saved-all", "&2Backups saved for every online player."),
    ("force-save-failed", "&cThe backup for %NAME% could not be saved: %ERROR%"),
    ("inventory-restored", "&2%NAME%'s inventory has been restored."),
    ("inventory-restored-player", "&2Your inventory has been restored by %NAME%."),
    ("ender-restored", "&2%NAME%'s ender chest has been restored."),
    ("ender-restored-player", "&2Your ender chest has been restored by %NAME%."),
    ("health-restored", "&2%NAME%'s health has been restored."),
    ("health-restored-player", "&2Your health has been restored by %NAME%."),
    ("food-restored", "&2%NAME%'s hunger has been restored."),
    ("food-restored-player", "&2Your hunger has been restored by %NAME%."),
    ("xp-restored", "&2%NAME%'s experience level has been restored."),
    ("xp-restored-player", "&2Your experience level has been restored by %NAME%."),
    ("needs-online", "&c%NAME% must be online for this."),
    ("already-restored", "&eThis backup was already restored by %NAME% (%TIME%). Shift-click to restore it again."),
    ("version-mismatch", "&cThis backup was taken on another Minecraft version (data version %VERSION%) and cannot be restored."),
    ("restore-failed", "&cThe restore failed: %ERROR%"),
    ("teleported", "&2Teleported to the backup location."),
    ("teleport-failed", "&cThat location is not loaded on this server."),
    ("item-given", "&2Item copied to your inventory."),
    ("help", "&b/ir restore [player] &7- open the backups\n&b/ir forcebackup <player|all> &7- save a backup now\n&b/ir enable|disable &7- turn saving on or off\n&b/ir reload &7- reload config.yml and messages.yml"),
];

#[derive(Clone, Debug, Default)]
pub struct Messages {
    over: HashMap<String, String>,
}

impl Messages {
    /// Flat `key: value` overrides. Nested keys under sections are
    /// flattened with `.` and the last segment is tried as well, so `commands.no-permission`
    /// overrides `no-permission`.
    pub fn from_yaml(text: &str) -> Messages {
        let mut over = HashMap::new();
        if let Ok(v) = serde_yaml::from_str::<Value>(text) {
            flatten("", &v, &mut over);
        }
        Messages { over }
    }

    /// The raw `&`-coded text of `key`, with `vars` filled in, without the prefix.
    pub fn raw(&self, key: &str, vars: &[(&str, &str)]) -> String {
        let base = self
            .over
            .get(key)
            .cloned()
            .or_else(|| DEFAULT_MESSAGES.iter().find(|(k, _)| *k == key).map(|(_, v)| v.to_string()))
            .unwrap_or_else(|| key.to_string());
        vars.iter().fold(base, |s, (k, v)| s.replace(k, v))
    }

    /// [`raw`](Self::raw) with the prefix.
    pub fn get(&self, key: &str, vars: &[(&str, &str)]) -> String {
        format!("{}{}", self.raw("prefix", &[]), self.raw(key, vars))
    }
}

fn flatten(prefix: &str, v: &Value, out: &mut HashMap<String, String>) {
    match v {
        Value::Mapping(m) => {
            for (k, child) in m {
                let Some(k) = k.as_str() else { continue };
                let path = if prefix.is_empty() { k.to_string() } else { format!("{prefix}.{k}") };
                flatten(&path, child, out);
            }
        }
        Value::String(s) => {
            out.insert(prefix.to_string(), s.clone());
            if let Some((_, last)) = prefix.rsplit_once('.') {
                out.entry(last.to_string()).or_insert_with(|| s.clone());
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_backup_limits() {
        let c = Config::default();
        assert!(c.enabled);
        assert_eq!(c.max(Kind::Death), 50);
        for k in [Kind::Join, Kind::Quit, Kind::WorldChange, Kind::Force] {
            assert_eq!(c.max(k), 10);
        }
        assert!(c.restore_button);
        assert!(SOUND_KEYS.iter().all(|k| c.sounds[k].is_some()));
    }

    #[test]
    fn config_reads_the_known_keys_and_ignores_the_rest() {
        let c = Config::from_yaml(
            "enabled: false\nmysql:\n  enabled: false\nmax-saves:\n  death: 20\n  force: 3\n\
             max-age-days: 14\ntime-zone: \"+01:00\"\nrestore-to-player-button: false\n\
             sounds:\n  teleport:\n    enabled: false\n  inventory:\n    sound: BLOCK_NOTE_BLOCK_PLING\n    volume: 0.5\n\
             \x20 food:\n    sound: entity.player.burp\n",
        );
        assert!(!c.enabled);
        assert_eq!(c.max(Kind::Death), 20);
        assert_eq!(c.max(Kind::Force), 3);
        assert_eq!(c.max(Kind::Join), 10, "missing keys keep the default");
        assert_eq!(c.max_age_days, 14);
        assert_eq!(c.utc_offset_min, 60);
        assert!(!c.restore_button);
        assert_eq!(c.sounds["teleport"], None);
        assert_eq!(c.sounds["inventory"], Some(Sound { id: "minecraft:block.note_block.pling".into(), volume: 0.5 }));
        assert_eq!(c.sounds["food"].as_ref().unwrap().id, "minecraft:entity.player.burp");
        assert!(c.warnings.is_empty(), "{:?}", c.warnings);
    }

    #[test]
    fn bad_config_falls_back_with_a_warning() {
        let c = Config::from_yaml("max-saves: [oops\n");
        assert_eq!(c.max(Kind::Death), 50);
        assert_eq!(c.warnings.len(), 1);
        let c = Config::from_yaml("time-zone: Europe/Madrid\nsounds:\n  food:\n    sound: NOT_A_SOUND\n");
        assert_eq!(c.utc_offset_min, 0);
        assert_eq!(c.warnings.len(), 2);
    }

    #[test]
    fn age_limit() {
        let mut c = Config::default();
        assert_eq!(c.min_ts(1_000_000_000), None);
        c.max_age_days = 1;
        assert_eq!(c.min_ts(1_000_000_000), Some(1_000_000_000 - 86_400_000));
        c.max_age_days = u32::MAX;
        assert!(c.min_ts(1_000_000_000).is_some());
    }

    #[test]
    fn messages_override_fill_and_prefix() {
        let m = Messages::from_yaml("prefix: \"[IR] \"\ncommands:\n  no-permission: \"&cNope\"\nnot-online: \"%NAME% offline\"\n");
        assert_eq!(m.get("no-permission", &[]), "[IR] &cNope");
        assert_eq!(m.raw("not-online", &[("%NAME%", "Ana")]), "Ana offline");
        assert_eq!(m.raw("teleported", &[]), "&2Teleported to the backup location.", "defaults remain");
        assert_eq!(Messages::default().raw("unknown-key", &[]), "unknown-key");
    }
}
