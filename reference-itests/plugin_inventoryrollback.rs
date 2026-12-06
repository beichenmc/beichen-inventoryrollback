//! Integration tests for the `inventoryrollback` guest (`plugins/inventoryrollback`): backups
//! on death, join, quit and `/ir forcebackup`, the `max-saves` cap, the permission gate, and a full
//! restore through the `/ir restore` menus (with the pre-restore backup and the repeat guard).
//!
//! The guest is staged from `BEICHEN_PLUGIN_WASM_DIR` (a Cargo target dir: the guest lives at
//! `<dir>/wasm32-wasip2/{release,debug}/inventoryrollback.wasm`). The tests skip when it is not
//! built; `BEICHEN_REQUIRE_PLUGIN_WASM=1` makes that a failure.

use std::path::{Path, PathBuf};

use beichen_net::offline_uuid;
use beichen_player::PermSnapshot;
use beichen_testkit::{FakeClient, TestServer};
use mc_protocol::item::{ItemStack, Slot};

const VIEW: &str = "inventoryrollbackplus.viewbackups";
const RESTORE: &str = "inventoryrollbackplus.restore";

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/profiles")
}

fn guest_built() -> bool {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let built = ["release", "debug"]
        .into_iter()
        .any(|p| beichen_testkit::plugin_wasm_dir(&root).join(p).join("inventoryrollback.wasm").is_file());
    if !built {
        assert!(
            std::env::var("BEICHEN_REQUIRE_PLUGIN_WASM").is_err(),
            "the inventoryrollback guest is not built and BEICHEN_REQUIRE_PLUGIN_WASM is set: \
             (cd plugins && cargo build -p inventoryrollback)"
        );
        eprintln!("skipping: inventoryrollback.wasm absent");
        return false;
    }
    true
}

fn boot() -> Option<TestServer> {
    if !guest_built() {
        return None;
    }
    let mut srv =
        TestServer::with_profile_dir("test-inventoryrollback", fixtures_dir()).expect("boot the inventoryrollback fixture");
    beichen_server::plugins::install(&mut srv.server);
    srv.setup_platform();
    Some(srv)
}

fn grant(srv: &mut TestServer, name: &str, nodes: &[(&str, bool)]) {
    srv.server.set_player_perms(offline_uuid(name), Some(PermSnapshot::from_nodes(nodes.iter().copied())));
    srv.tick();
}

fn stack(item: &str, count: i32) -> ItemStack {
    ItemStack { item: mc_data::item::Item::from_name(item).unwrap(), count, patch: Default::default() }
}

/// Seed one container-0 flat slot (5 = head, 36..=44 = hotbar).
fn set_flat(srv: &mut TestServer, name: &str, flat: usize, s: ItemStack) {
    let p = srv.player_mut(name);
    p.inventory.slots[flat] = Slot(Some(s));
    p.inventory.dirty.insert(flat);
}

fn slot_name(s: &Slot) -> Option<&str> {
    s.0.as_ref().map(|i| i.item.name())
}

fn plugin_dir(srv: &TestServer) -> PathBuf {
    srv.server.core.config.plugins_dir.clone().expect("the staged plugins dir").join("inventoryrollback")
}

/// `backups/<uuid>/<kind>.jsonl` as JSON values, oldest first. Writes go through the async storage
/// writer: drain it first.
fn backups(srv: &TestServer, name: &str, kind: &str) -> Vec<serde_json::Value> {
    beichen_world::fswriter::drain();
    let path = plugin_dir(srv).join("backups").join(offline_uuid(name).to_string()).join(format!("{kind}.jsonl"));
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("a backup line is JSON"))
        .collect()
}

fn filled_slots(b: &serde_json::Value, field: &str) -> usize {
    b[field].as_array().expect("slot array").iter().filter(|s| s.as_str() != Some("")).count()
}

/// Join, a forced backup (console) and quit each write one backup, and the quit backup still holds
/// the inventory the player left with.
#[test]
fn join_force_and_quit_backups_are_written() {
    let Some(mut srv) = boot() else { return };
    let mut ana = FakeClient::connect(&mut srv, "Ana");
    assert!(ana.joined, "join failed");
    srv.tick_n(2);
    assert_eq!(backups(&srv, "Ana", "join").len(), 1, "one join backup");

    set_flat(&mut srv, "Ana", 36, stack("minecraft:diamond", 3));
    srv.tick_n(2);
    srv.cmd("ir forcebackup Ana");
    let forced = backups(&srv, "Ana", "force");
    assert_eq!(forced.len(), 1, "one forced backup");
    assert_eq!(forced[0]["cause"], "Forced by CONSOLE");
    assert_eq!(filled_slots(&forced[0], "inventory"), 1, "the diamond is in it");
    assert_eq!(forced[0]["inventory"].as_array().unwrap().len(), 41);
    assert_eq!(forced[0]["ender"].as_array().unwrap().len(), 27);

    ana.quit(&mut srv);
    srv.tick_n(2);
    let quits = backups(&srv, "Ana", "quit");
    assert_eq!(quits.len(), 1, "one quit backup");
    assert_eq!(filled_slots(&quits[0], "inventory"), 1, "the quit backup holds the inventory the player left with");
}

/// `max-saves` from config.yml (after `/ir reload`) keeps only the newest backups of a type.
#[test]
fn max_saves_keeps_the_newest_backups() {
    let Some(mut srv) = boot() else { return };
    let ana = FakeClient::connect(&mut srv, "Ana");
    assert!(ana.joined, "join failed");
    std::fs::create_dir_all(plugin_dir(&srv)).unwrap();
    std::fs::write(plugin_dir(&srv).join("config.yml"), "max-saves:\n  force: 2\n").unwrap();
    srv.cmd("ir reload");
    for _ in 0..3 {
        srv.cmd("ir forcebackup Ana");
        srv.tick();
    }
    let forced = backups(&srv, "Ana", "force");
    assert_eq!(forced.len(), 2, "capped at max-saves.force");
    let ids: Vec<i64> = forced.iter().map(|b| b["id"].as_i64().unwrap()).collect();
    assert!(ids[0] < ids[1], "oldest first, distinct ids: {ids:?}");
}

/// `/ir disable` stops the automatic backups until `/ir enable`; forced backups still work.
#[test]
fn disable_stops_automatic_backups() {
    let Some(mut srv) = boot() else { return };
    srv.cmd("ir disable");
    let mut ana = FakeClient::connect(&mut srv, "Ana");
    assert!(ana.joined, "join failed");
    srv.tick_n(2);
    assert!(backups(&srv, "Ana", "join").is_empty(), "no join backup while disabled");
    srv.cmd("ir forcebackup Ana");
    assert_eq!(backups(&srv, "Ana", "force").len(), 1, "a forced backup is a staff action and still runs");
    srv.cmd("ir enable");
    ana.quit(&mut srv);
    srv.tick_n(2);
    assert_eq!(backups(&srv, "Ana", "quit").len(), 1, "saving resumes after enable");
}

/// Without `inventoryrollbackplus.viewbackups` the menus do not open.
#[test]
fn restore_menu_needs_the_view_node() {
    let Some(mut srv) = boot() else { return };
    let mut bob = FakeClient::connect(&mut srv, "Bob");
    assert!(bob.joined, "join failed");
    grant(&mut srv, "Bob", &[(VIEW, false)]);
    bob.sync(&mut srv, 3);
    bob.command(&mut srv, "ir restore");
    bob.sync(&mut srv, 5);
    assert_eq!(bob.open_id, 0, "no menu opens without the node");
}

/// The death backup holds the inventory at the moment of death; staff restore it through the
/// menus (player -> deaths -> backup -> restore): the inventory comes back, the state it replaced
/// is saved as a forced backup, the restore is audited, and a second restore needs a shift-click.
#[test]
fn death_backup_restores_through_the_menu() {
    let Some(mut srv) = boot() else { return };
    let mut staff = FakeClient::connect(&mut srv, "Staff");
    let ana = FakeClient::connect(&mut srv, "Ana");
    assert!(staff.joined && ana.joined, "join failed");
    grant(&mut srv, "Staff", &[(VIEW, true), (RESTORE, true)]);
    srv.cmd("gamerule immediate_respawn true");
    // The death has to scatter the inventory for the restore to mean anything.
    srv.cmd("gamerule keep_inventory false");
    set_flat(&mut srv, "Ana", 36, stack("minecraft:diamond", 3));
    set_flat(&mut srv, "Ana", 5, stack("minecraft:iron_helmet", 1));
    srv.tick_n(2);

    srv.cmd("kill Ana");
    staff.until_server(&mut srv, "Ana respawns", 400, |s| {
        s.players.players.values().any(|p| p.identity.name == "Ana" && !p.dead)
    });
    srv.tick_n(2);
    assert!(srv.player("Ana").inventory.slots[36].0.is_none(), "the death scattered the hotbar");
    let deaths = backups(&srv, "Ana", "death");
    assert_eq!(deaths.len(), 1, "one death backup");
    assert_eq!(filled_slots(&deaths[0], "inventory"), 2, "diamond + helmet captured before the scatter");

    staff.sync(&mut srv, 3);
    staff.command(&mut srv, "ir restore Ana");
    staff.until(&mut srv, "player menu", 3000, |c| c.open_slot_name(11) == Some("minecraft:skeleton_skull"));
    staff.click_open(&mut srv, 11);
    staff.until(&mut srv, "death list", 3000, |c| c.open_slot_name(0) == Some("minecraft:chest"));
    staff.click_open(&mut srv, 0);
    staff.until(&mut srv, "backup view", 3000, |c| {
        c.open_slot_name(27) == Some("minecraft:diamond") && c.open_slot_name(36) == Some("minecraft:iron_helmet")
    });

    staff.click_open(&mut srv, 47);
    staff.until_server(&mut srv, "inventory restored", 3000, |s| {
        s.players.players.values().any(|p| {
            p.identity.name == "Ana"
                && slot_name(&p.inventory.slots[36]) == Some("minecraft:diamond")
                && slot_name(&p.inventory.slots[5]) == Some("minecraft:iron_helmet")
        })
    });
    assert_eq!(srv.player("Ana").inventory.slots[36].0.as_ref().unwrap().count, 3);
    let forced = backups(&srv, "Ana", "force");
    assert_eq!(forced.len(), 1, "the replaced inventory was saved first");
    assert_eq!(forced[0]["cause"], "Before a restore by Staff");
    let deaths = backups(&srv, "Ana", "death");
    assert_eq!(deaths[0]["restored"][0]["what"], "inventory");
    assert_eq!(deaths[0]["restored"][0]["by"], "Staff");
    let log = std::fs::read_to_string(plugin_dir(&srv).join("restores.log")).unwrap_or_default();
    assert!(log.contains("Staff restored inventory of Ana"), "audited: {log:?}");

    // A plain click on an already-restored backup does nothing; a shift-click restores again.
    staff.until(&mut srv, "backup view reopened", 3000, |c| c.open_slot_name(47) == Some("minecraft:nether_star"));
    staff.click_open(&mut srv, 47);
    staff.sync(&mut srv, 3);
    assert_eq!(backups(&srv, "Ana", "force").len(), 1, "no second restore without shift");
    staff.shift_click_open(&mut srv, 47);
    staff.sync(&mut srv, 3);
    assert_eq!(backups(&srv, "Ana", "force").len(), 2, "shift-click restores again");
    assert_eq!(staff.carried_name(), None, "nothing was picked up from the menu");
}
