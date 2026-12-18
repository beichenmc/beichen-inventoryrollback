# Changelog

## 0.1.4 - 2026-12-18

### Fixed
- Declare Brigadier `[[command]]` subcommand trees (`restore [player]`, `forcebackup <player|all>`, `enable`, `disable`, `reload`, `help`) with typed `{ type = "player" }` arguments and per-subcommand `[command-permissions]` in `plugin.toml` for `/irp`, `/ir`, `/inventoryrollback`, and `/inventoryrollbackplus` so Minecraft clients get full native tab-completion.
- Handle empty argument slices in `on_tab_complete` and add unit tests covering subcommand/permission filtering and manifest Brigadier declarations.

## 0.1.2 - 2026-12-12

### Fixed
- Track GUI menu instance IDs (`gui_context::current_instance` / `event_instance`) and handle `MenuClose` so closing `/ir restore` cannot leave stale state that intercepts clicks in other plugins' menus.
- Mute `GuiClick` and `MenuClose` listeners while no rollback menu is open.
- Guard next-page, empty-slot copy, teleport (when world is empty), and version-mismatched full-restore clicks in the GUI to avoid spurious permission denials or empty page reloads.
- Reject non-ASCII and negative-component timezone offsets in `parse_offset` without panicking, and use saturating arithmetic in `Config::min_ts`.
