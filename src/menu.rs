//! The `/ir restore` GUI: online players -> one player's backup types -> the backups of a type ->
//! one backup (inventory, armour, offhand, action buttons) -> its ender chest. All menus are
//! `gui.open` chests: every click is cancelled and handled here, so nothing can be moved into or
//! out of them by the click engine.

use std::collections::HashMap;
use std::sync::LazyLock;

use beichen_plugin_bindings::bindings::beichenmc::plugin::events::{
    self, EventKind, GuiClickEvent, GuiClickResult, GuiKind, MenuCloseEvent,
};
use beichen_plugin_bindings::bindings::beichenmc::plugin::types::GuiItem;
use beichen_plugin_bindings::bindings::beichenmc::plugin::{gui, inventory, player};
use beichen_plugin_bindings::bindings::gui_context;
use mc_data::DATA_VERSION;
use beichen_plugin_fmt::legacy_to_json;
use parking_lot::Mutex;

use crate::actions::{self, Actor, Target};
use crate::model::{Backup, Kind, format_time};
use crate::{chat, nodes, settings, store};

/// Raw click type id of a shift-click (`ClickType.QUICK_MOVE`).
const QUICK_MOVE: i32 = 1;
const PAGE: usize = 45;

#[derive(Clone, Debug)]
struct OpenMenu {
    instance: u64,
    screen: Screen,
}

#[derive(Clone, Debug)]
enum Screen {
    Players { page: usize, has_next: bool },
    Player { target: Target },
    List { target: Target, kind: Kind, page: usize, has_next: bool },
    Backup { target: Target, kind: Kind, id: i64 },
    Ender { target: Target, kind: Kind, id: i64 },
}

/// The screen each viewer has open. Replaced on every open; dropped on close or quit.
static SCREENS: LazyLock<Mutex<HashMap<String, OpenMenu>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Mute or unmute GUI listeners so they only run while at least one rollback menu is open.
pub fn set_listening(on: bool) {
    events::set_listening(EventKind::GuiClick, on);
    events::set_listening(EventKind::MenuClose, on);
}

pub fn forget(viewer: &str) {
    let empty = {
        let mut screens = SCREENS.lock();
        screens.remove(viewer);
        screens.is_empty()
    };
    if empty {
        set_listening(false);
    }
}

pub fn on_close(e: &MenuCloseEvent) {
    if !matches!(e.kind, GuiKind::Simple) {
        return;
    }
    let Some(instance) = gui_context::event_instance() else { return };
    let empty = {
        let mut screens = SCREENS.lock();
        if screens.get(&e.player).is_some_and(|m| m.instance == instance) {
            screens.remove(&e.player);
        }
        screens.is_empty()
    };
    if empty {
        set_listening(false);
    }
}

/// JSON text for a menu label: `&` codes, not italic (item names are italic by default).
fn label(legacy: &str) -> String {
    format!("{{\"text\":\"\",\"italic\":false,\"extra\":[{}]}}", legacy_to_json(legacy))
}

fn icon(item: &str, name: &str, lore: &[String]) -> Vec<u8> {
    let stack = inventory::make_item(item, 1).unwrap_or_default();
    let stack = inventory::set_item_name(&stack, &label(name));
    if lore.is_empty() {
        return stack;
    }
    let lines: Vec<String> = lore.iter().map(|l| label(l)).collect();
    inventory::set_item_lore(&stack, &lines)
}

fn item(slot: usize, stack: Vec<u8>) -> GuiItem {
    GuiItem { slot: slot as i32, stack }
}

/// Window titles render at most 32 characters.
fn title(s: &str) -> String {
    let short: String = s.chars().take(32).collect();
    legacy_to_json(&short)
}

fn show(viewer: &str, screen: Screen, title_text: &str, rows: i32, items: Vec<GuiItem>) {
    gui::open(viewer, &title(title_text), rows, &items);
    let Some(instance) = gui_context::current_instance(viewer) else {
        forget(viewer);
        return;
    };
    SCREENS.lock().insert(viewer.to_string(), OpenMenu { instance, screen });
    set_listening(true);
}

fn has_next_page(page: usize, total: usize) -> bool {
    page.saturating_add(1).saturating_mul(PAGE) < total
}

fn nav(items: &mut Vec<GuiItem>, page: usize, total: usize, back: bool) {
    if page > 0 {
        items.push(item(45, icon("minecraft:arrow", "&ePrevious page", &[])));
    }
    if back {
        items.push(item(49, icon("minecraft:barrier", "&cBack", &[])));
    }
    if has_next_page(page, total) {
        items.push(item(53, icon("minecraft:arrow", "&eNext page", &[])));
    }
}

pub fn open_players(viewer: &str, page: usize) {
    let mut online: Vec<(String, String)> =
        player::online_players().into_iter().map(|p| (p.player, p.name)).collect();
    online.sort_by_key(|(_, name)| name.to_lowercase());
    let pages = online.len().div_ceil(PAGE).max(1);
    let page = page.min(pages - 1);
    let has_next = has_next_page(page, online.len());
    let mut items: Vec<GuiItem> = online
        .iter()
        .skip(page * PAGE)
        .take(PAGE)
        .enumerate()
        .map(|(i, (_, name))| {
            let head = icon("minecraft:player_head", &format!("&b{name}"), &["&7Click to see the backups".into()]);
            item(i, inventory::set_item_skull_owner(&head, name))
        })
        .collect();
    nav(&mut items, page, online.len(), false);
    show(viewer, Screen::Players { page, has_next }, "Inventory Rollback", 6, items);
}

pub fn open_player(viewer: &str, target: Target) {
    let counts = store::counts(&target.uuid);
    let mut items: Vec<GuiItem> = counts
        .iter()
        .enumerate()
        .map(|(i, (kind, n))| {
            item(11 + i, icon(kind.icon(), &format!("&b{}", kind.label()), &[format!("&7Backups: &f{n}")]))
        })
        .collect();
    items.push(item(22, icon("minecraft:barrier", "&cBack", &[])));
    let t = format!("{}'s backups", target.name);
    show(viewer, Screen::Player { target }, &t, 3, items);
}

fn backup_lore(b: &Backup, offset: i32) -> Vec<String> {
    let mut lore = vec![format!("&7{}", b.cause)];
    if let Some(k) = &b.killer {
        lore.push(format!("&7Killed by &f{k}"));
    }
    if !b.world.is_empty() {
        lore.push(format!("&7{} &f{:.0}, {:.0}, {:.0}", b.world.trim_start_matches("minecraft:"), b.x, b.y, b.z));
    }
    let (inv, ender) = b.item_count();
    lore.push(format!("&7Items: &f{inv} &7inventory, &f{ender} &7ender chest"));
    for m in &b.restored {
        lore.push(format!("&eRestored {} by {} ({})", m.what, m.by, format_time(m.at, offset)));
    }
    if b.data_version != DATA_VERSION {
        lore.push(format!("&cOther Minecraft version ({}): view only", b.data_version));
    }
    lore
}

pub fn open_list(viewer: &str, target: Target, kind: Kind, page: usize) {
    let mut list = store::load(&target.uuid, kind);
    list.reverse();
    let pages = list.len().div_ceil(PAGE).max(1);
    let page = page.min(pages - 1);
    let has_next = has_next_page(page, list.len());
    let offset = settings::config().utc_offset_min;
    let mut items: Vec<GuiItem> = list
        .iter()
        .skip(page * PAGE)
        .take(PAGE)
        .enumerate()
        .map(|(i, b)| item(i, icon("minecraft:chest", &format!("&f{}", format_time(b.ts, offset)), &backup_lore(b, offset))))
        .collect();
    nav(&mut items, page, list.len(), true);
    let t = format!("{} - {}", target.name, kind.label());
    show(viewer, Screen::List { target, kind, page, has_next }, &t, 6, items);
}

/// Backup view slot -> stored inventory slot: the main rows on top, the hotbar under them, then
/// helmet, chestplate, leggings, boots, offhand.
fn view_of_gui(slot: usize) -> Option<usize> {
    match slot {
        0..=26 => Some(slot + 9),
        27..=35 => Some(slot - 27),
        36..=39 => Some(75 - slot),
        40 => Some(40),
        _ => None,
    }
}

pub fn open_backup(viewer: &str, target: Target, kind: Kind, id: i64) {
    let Some(b) = store::find(&target.uuid, kind, id) else {
        return open_list(viewer, target, kind, 0);
    };
    let cfg = settings::config();
    let stacks = b.inventory_stacks();
    let mut items: Vec<GuiItem> = (0..=40)
        .filter_map(|g| view_of_gui(g).map(|v| (g, v)))
        .filter(|(_, v)| !stacks[*v].is_empty())
        .map(|(g, v)| item(g, stacks[v].clone()))
        .collect();
    let ok = b.data_version == DATA_VERSION;
    let shift_hint = |what: &str| if b.restored(what).is_some() { "&eAlready restored: shift-click to do it again" } else { "&7Click to restore" };
    items.push(item(45, icon("minecraft:barrier", "&cBack", &[])));
    items.push(item(46, icon("minecraft:ender_chest", "&dEnder chest", &["&7Click to view".into()])));
    if cfg.restore_button && ok {
        items.push(item(
            47,
            icon(
                "minecraft:nether_star",
                "&aRestore the whole inventory",
                &["&7Overwrites the player's inventory,".into(), "&7armour and offhand".into(), shift_hint("inventory").into()],
            ),
        ));
    }
    if !b.world.is_empty() {
        items.push(item(48, icon("minecraft:ender_pearl", "&bTeleport", &["&7To where the backup was taken".into()])));
    }
    items.push(item(49, icon("minecraft:paper", &format!("&f{}", format_time(b.ts, cfg.utc_offset_min)), &backup_lore(&b, cfg.utc_offset_min))));
    if b.max_health > 0.0 {
        items.push(item(50, icon("minecraft:glistering_melon_slice", &format!("&cHealth: &f{:.1}", b.health), &["&7Click to restore".into()])));
        items.push(item(51, icon("minecraft:cooked_beef", &format!("&6Hunger: &f{}", b.food), &["&7Click to restore".into()])));
        items.push(item(52, icon("minecraft:experience_bottle", &format!("&aLevel: &f{}", b.xp_level), &["&7Click to restore".into()])));
    }
    let t = format!("{} {}", target.name, format_time(b.ts, cfg.utc_offset_min));
    show(viewer, Screen::Backup { target, kind, id }, &t, 6, items);
}

pub fn open_ender(viewer: &str, target: Target, kind: Kind, id: i64) {
    let Some(b) = store::find(&target.uuid, kind, id) else {
        return open_list(viewer, target, kind, 0);
    };
    let ender = b.ender_stacks();
    let mut items: Vec<GuiItem> =
        ender.iter().enumerate().filter(|(_, s)| !s.is_empty()).map(|(i, s)| item(i, s.clone())).collect();
    items.push(item(27, icon("minecraft:barrier", "&cBack", &[])));
    if b.data_version == DATA_VERSION {
        let hint = if b.restored("ender").is_some() { "&eAlready restored: shift-click to do it again" } else { "&7Click to restore" };
        items.push(item(31, icon("minecraft:nether_star", "&aRestore the whole ender chest", &[hint.into()])));
    }
    let t = format!("{} ender chest", target.name);
    show(viewer, Screen::Ender { target, kind, id }, &t, 4, items);
}

fn allowed(viewer: &str, node: &str) -> bool {
    if player::has_permission(viewer, node) {
        return true;
    }
    chat::to_player(viewer, &settings::msg("no-permission", &[]));
    false
}

/// Route a click in one of this plugin's menus. Always cancelled when the event belongs to our menu.
pub fn on_click(e: &mut GuiClickEvent) {
    if !matches!(e.kind, GuiKind::Simple) {
        return;
    }
    let Some(event_instance) = gui_context::event_instance() else { return };
    let viewer = e.player.clone();
    let Some(menu) = SCREENS.lock().get(&viewer).cloned() else { return };
    if menu.instance != event_instance || gui_context::current_instance(&viewer) != Some(event_instance) {
        return;
    }
    let screen = menu.screen;
    e.result = GuiClickResult::Cancel;
    let Ok(slot) = usize::try_from(e.slot) else { return };
    let shift = e.input == QUICK_MOVE;
    if !player::has_permission(&viewer, nodes::VIEW) {
        forget(&viewer);
        gui::close(&viewer);
        return;
    }
    let actor = Actor { uuid: Some(viewer.clone()), name: player_name(&viewer) };
    match screen {
        Screen::Players { page, has_next } => match slot {
            45 if page > 0 => open_players(&viewer, page - 1),
            53 if has_next => open_players(&viewer, page + 1),
            s if s < PAGE => {
                let mut online: Vec<(String, String)> =
                    player::online_players().into_iter().map(|p| (p.player, p.name)).collect();
                online.sort_by_key(|(_, name)| name.to_lowercase());
                if let Some((uuid, name)) = online.into_iter().nth(page * PAGE + s) {
                    open_player(&viewer, Target { uuid, name });
                }
            }
            _ => {}
        },
        Screen::Player { target } => match slot {
            22 => open_players(&viewer, 0),
            11..=15 => open_list(&viewer, target, Kind::ALL[slot - 11], 0),
            _ => {}
        },
        Screen::List { target, kind, page, has_next } => match slot {
            45 if page > 0 => open_list(&viewer, target, kind, page - 1),
            49 => open_player(&viewer, target),
            53 if has_next => open_list(&viewer, target, kind, page + 1),
            s if s < PAGE => {
                let mut list = store::load(&target.uuid, kind);
                list.reverse();
                if let Some(b) = list.get(page * PAGE + s) {
                    open_backup(&viewer, target, kind, b.id);
                }
            }
            _ => {}
        },
        Screen::Backup { target, kind, id } => {
            let Some(b) = store::find(&target.uuid, kind, id) else {
                return open_list(&viewer, target, kind, 0);
            };
            let changed = match slot {
                45 => return open_list(&viewer, target, kind, 0),
                46 => return open_ender(&viewer, target, kind, id),
                47 if settings::config().restore_button
                    && b.data_version == DATA_VERSION
                    && allowed(&viewer, nodes::RESTORE) =>
                {
                    actions::restore_inventory(&actor, &target, kind, &b, shift)
                }
                48 if !b.world.is_empty() && allowed(&viewer, nodes::TELEPORT) => {
                    actions::teleport(&actor, &b);
                    false
                }
                50 if b.max_health > 0.0 && allowed(&viewer, nodes::RESTORE) => {
                    actions::restore_stat(&actor, &target, kind, &b, "health")
                }
                51 if b.max_health > 0.0 && allowed(&viewer, nodes::RESTORE) => {
                    actions::restore_stat(&actor, &target, kind, &b, "food")
                }
                52 if b.max_health > 0.0 && allowed(&viewer, nodes::RESTORE) => {
                    actions::restore_stat(&actor, &target, kind, &b, "xp")
                }
                s => {
                    if let Some(v) = view_of_gui(s) {
                        let stack = b.inventory_stacks().swap_remove(v);
                        if !stack.is_empty() && allowed(&viewer, nodes::RESTORE) {
                            actions::give_copy(&actor, &target, &b, &stack);
                        }
                    }
                    false
                }
            };
            if changed {
                open_backup(&viewer, target, kind, id);
            }
        }
        Screen::Ender { target, kind, id } => {
            let Some(b) = store::find(&target.uuid, kind, id) else {
                return open_list(&viewer, target, kind, 0);
            };
            match slot {
                27 => open_backup(&viewer, target, kind, id),
                31 if b.data_version == DATA_VERSION && allowed(&viewer, nodes::RESTORE) => {
                    if actions::restore_ender(&actor, &target, kind, &b, shift) {
                        open_ender(&viewer, target, kind, id);
                    }
                }
                s if s < 27 => {
                    let stack = b.ender_stacks().swap_remove(s);
                    if !stack.is_empty() && allowed(&viewer, nodes::RESTORE) {
                        actions::give_copy(&actor, &target, &b, &stack);
                    }
                }
                _ => {}
            }
        }
    }
}

fn player_name(uuid: &str) -> String {
    player::online_players()
        .into_iter()
        .find(|p| p.player == uuid)
        .map(|p| p.name)
        .unwrap_or_else(|| uuid.to_string())
}

#[cfg(test)]
mod tests {
    use super::{PAGE, has_next_page, view_of_gui};
    use std::collections::HashSet;

    #[test]
    fn backup_view_shows_every_stored_slot_once() {
        let shown: Vec<usize> = (0..54).filter_map(view_of_gui).collect();
        assert_eq!(shown.len(), 41);
        assert_eq!(shown.iter().copied().collect::<HashSet<_>>().len(), 41);
        assert_eq!(view_of_gui(0), Some(9), "top-left = first main row slot");
        assert_eq!(view_of_gui(27), Some(0), "hotbar under the main rows");
        assert_eq!(view_of_gui(36), Some(39), "helmet");
        assert_eq!(view_of_gui(39), Some(36), "boots");
        assert_eq!(view_of_gui(40), Some(40), "offhand");
        assert_eq!(view_of_gui(45), None, "button row");
    }

    #[test]
    fn pagination_next_page_bounds() {
        assert!(!has_next_page(0, 0));
        assert!(!has_next_page(0, PAGE));
        assert!(has_next_page(0, PAGE + 1));
        assert!(!has_next_page(1, PAGE + 1));
        assert!(!has_next_page(usize::MAX, 10));
    }
}
