# beichen-inventoryrollback

Independent Rust/WASM inventory backup plugin for BeichenMC with `/ir`-compatible commands, config, and permissions (snapshots on death, join, quit, world change, and on demand).

Target runtime: **BeichenMC `v0.4.1` (MC 26.4)** (`beichenmc:plugin@0.14.0` WIT / `wasm32-wasip2`).

## Build

```bash
rustup target add wasm32-wasip2
cargo build --release --target wasm32-wasip2
```

Output component: `target/wasm32-wasip2/release/inventoryrollback.wasm`

## Interoperability Notice

This is an independent Rust implementation built for BeichenMC. No upstream source code is copied or bundled. It is not affiliated with or endorsed by upstream inventory rollback plugin projects or their authors.

## License

MIT License (see `LICENSE`).
