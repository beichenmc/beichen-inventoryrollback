# Beichen InventoryRollback

Native Blood inventory backup plugin for BeichenMC capturing death, join, quit, and manual snapshots with restore support.

**v1.0.0-alpha.1 · BeichenMC v1.0.0-alpha.1 · Linux x86_64 · MIT**

Automatically snapshots player inventories on death, join, and quit (plus manual backups), preserving snapshots in plugin state for browsing and targeted restoration with optional teleport.

Commands: `/ir` with `list <player> [death|join|quit|force]`, `restore <player> [death|join|quit|force] [index|id] [tp]`, `forcebackup [player|all]`, `enable`, `disable`, `reload`, and `help`.

Native package: `xb_invrollback` (live-reloadable, `caps: []`).

## Install

Download `xb_invrollback.so` and `SHA256SUMS` from the [alpha release](https://github.com/beichenmc/beichen-inventoryrollback/releases/tag/v1.0.0-alpha.1). Run `sha256sum -c SHA256SUMS` in the download directory. With the server stopped, copy the verified libraries into `plugins/` and start BeichenMC with `--plugin-dir ./plugins`. Replace files with the same names rather than loading duplicate copies.

Native plugins run in the server process. Only load trusted code. Back up your data and test in a separate server directory before migrating; this alpha does not guarantee feature or data compatibility with [Rust/WASM v0.5](https://github.com/beichenmc/beichen-inventoryrollback/tree/rust-v0.5).

## Build and test

Install [Blood 0.0.23](https://github.com/anomalyco/blood/releases/tag/v0.0.23), Clang 16+ and GNU binutils. From the repository root:

```sh
./build.sh
```

This checks and tests the workspace, then writes the native libraries and checksums to `dist/`. The [BeichenMC SDK snapshot](https://github.com/beichenmc/beichenmc/tree/e2c9d90a37ef1d018fd225722fb59e318aa90fee/pkg/xb_api) is included in `vendor/` with `xb_math`. No engine checkout or Rust toolchain is required.

## Interoperability Notice

This is an independent Blood implementation for BeichenMC. No third-party plugin source is bundled. Command and protocol names identify compatibility only; no affiliation or endorsement is implied.
