//! The loaded config/messages and the runtime on/off switch.

use std::sync::LazyLock;

use beichen_plugin_bindings::bindings::beichenmc::plugin::{log, storage};
use parking_lot::Mutex;

use crate::config::{Config, Messages};
use crate::store;

struct Settings {
    config: Config,
    messages: Messages,
    enabled: bool,
}

static SETTINGS: LazyLock<Mutex<Settings>> = LazyLock::new(|| {
    Mutex::new(Settings { config: Config::default(), messages: Messages::default(), enabled: true })
});

/// (Re)read `config.yml` and `messages.yml`. The stored `/ir enable|disable` choice wins over
/// `enabled:` in the file.
pub fn load() {
    let config = storage::read_config("config.yml").map(|t| Config::from_yaml(&t)).unwrap_or_default();
    for w in &config.warnings {
        log::log(log::Level::Warn, &format!("inventoryrollback: {w}"));
    }
    let messages = storage::read_config("messages.yml").map(|t| Messages::from_yaml(&t)).unwrap_or_default();
    let enabled = store::enabled_override().unwrap_or(config.enabled);
    *SETTINGS.lock() = Settings { config, messages, enabled };
}

pub fn config() -> Config {
    SETTINGS.lock().config.clone()
}

pub fn enabled() -> bool {
    SETTINGS.lock().enabled
}

pub fn set_enabled(on: bool) {
    SETTINGS.lock().enabled = on;
    store::set_enabled(on);
}

/// A prefixed message, `&`-coded.
pub fn msg(key: &str, vars: &[(&str, &str)]) -> String {
    SETTINGS.lock().messages.get(key, vars)
}
