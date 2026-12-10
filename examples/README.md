# FableExt Example Mods (`examples/`)

Small, complete mods in Lua, Rust, C++ and plain patches. Every one is listed in
[`gallery.toml`](./gallery.toml), and CI builds each one and runs it in the mock game:

```bash
python3 scripts/onboarding/check_examples.py          # build + run every example and scaffold
fablex run examples/first-lua-mod                      # run one yourself
```

The `first-*-mod` folders are the finished code of the [tutorials](https://fable-ext-docs.pages.dev/tutorials/),
and the docs [gallery page](https://fable-ext-docs.pages.dev/examples/gallery/) is generated from
`gallery.toml`. To add an example, make a mod folder, add an `[[example]]` entry with the log
lines that prove it works, and run `check_examples.py --write-docs`.

## The original starter mods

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
