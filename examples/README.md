# FableExt Reference Starter Mods (`examples/`)

This directory contains three self-contained starter mods—one for each FableExt authoring tier—ready to validate, inspect, and package for Mod Organizer 2 and Nexus Mods.

| Starter Mod | Authoring Tier | Summary |
| :--- | :--- | :--- |
| [`bxml-economy-rebalance`](./bxml-economy-rebalance/) | **Tier 1** (Assets & Composable Patches) | Ships a canonical binary `Media/Data/Economy.bxml` sample plus a composable `.patch.json` (`multiply`, `add`, `set`, `upsert`) with provenance comments. |
| [`lua-npc-inspector`](./lua-npc-inspector/) | **Tier 2** (Sandboxed Lua 5.4) | Subscribes to `fablex.events`, hooks `world_ready`, and safely gates `fablex.domains.npc_social` and `fablex.domains.ui` availability. |
| [`hero-morph-unlocker`](./hero-morph-unlocker/) | **Tier 3** (Native Rust C ABI) | Standalone Rust `cdylib` implementing `FablexPlugin` + `export_fablex_plugin!` with `MockEngineBridge` Character domain unit tests. |

## Quick Verification Commands

Validate all three starter mods together (manifests, `.patch.json` schemas, Lua 5.4 syntax, and ForzaTech binary asset headers):

```bash
cargo run -p fablex-cli -- check examples
```

Preview and diff the Tier 1 `.bxml` patch provenance chain against the bundled `Economy.bxml`:

```bash
cargo run -p fablex-cli -- inspect examples/bxml-economy-rebalance/assets/Media/Data/Economy.bxml \
  --trace \
  --patches examples \
  --diff
```

Package any starter mod as a Nexus/MO2-ready FOMOD archive:

```bash
cargo run -p fablex-cli -- pack examples/bxml-economy-rebalance --fomod --out bxml-economy-rebalance.zip
cargo run -p fablex-cli -- pack examples/lua-npc-inspector --fomod --out lua-npc-inspector.zip
cargo run -p fablex-cli -- pack examples/hero-morph-unlocker --fomod --out hero-morph-unlocker.zip
```

Run the standalone Tier 3 Rust plugin unit tests against `MockEngineBridge`:

```bash
cargo test --manifest-path examples/hero-morph-unlocker/Cargo.toml
```
