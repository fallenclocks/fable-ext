# FableExt example mods (`examples/`)

Small, complete mods in Lua, Rust, C++ and plain patches. Every one is listed in
[`gallery.toml`](./gallery.toml), and CI builds each one and runs it in the mock game:

```bash
python3 scripts/onboarding/check_examples.py          # build + run every example and scaffold
fablex run examples/first-lua-mod                      # run one yourself
```

The `first-*-mod` folders are the finished code of the [tutorials](https://fablex.dev/tutorials/),
and the docs [gallery page](https://fablex.dev/examples/gallery/) is generated from
`gallery.toml`. To add an example, make a mod folder, add an `[[example]]` entry with the log
lines that prove it works, and run `check_examples.py --write-docs`.

## The original starter mods

| Starter mod | Tier | Summary |
| :--- | :--- | :--- |
| [`bxml-economy-rebalance`](./bxml-economy-rebalance/) | **Tier 1** (data and patches) | A hand-made binary `Media/Data/Economy.bxml` and a `.patch.json` that changes it with `multiply`, `add`, `set` and `upsert`. |
| [`lua-npc-inspector`](./lua-npc-inspector/) | **Tier 2** (Lua 5.4) | Subscribes to `fablex.events`, waits for `world_ready`, and checks that `fablex.domains.npc_social` and `fablex.domains.ui` are available before using them. |
| [`hero-morph-unlocker`](./hero-morph-unlocker/) | **Tier 3** (native Rust) | A Rust `cdylib` that implements `FablexPlugin`, uses `export_fablex_plugin!`, and has unit tests for the Character domain with `MockEngineBridge`. |

## Commands to try

Check every example at once (manifests, `.patch.json` schemas, Lua 5.4 syntax and game file headers):

```bash
cargo run -p fablex-cli -- check examples
```

See what the Tier 1 patch changes in the bundled `Economy.bxml`, and which mod changed it:

```bash
cargo run -p fablex-cli -- inspect examples/bxml-economy-rebalance/assets/Media/Data/Economy.bxml \
  --trace \
  --patches examples \
  --diff
```

Package a starter mod for Nexus and MO2 (FOMOD):

```bash
cargo run -p fablex-cli -- pack examples/bxml-economy-rebalance --fomod --out bxml-economy-rebalance.zip
cargo run -p fablex-cli -- pack examples/lua-npc-inspector --fomod --out lua-npc-inspector.zip
cargo run -p fablex-cli -- pack examples/hero-morph-unlocker --fomod --out hero-morph-unlocker.zip
```

Run the Rust plugin's unit tests:

```bash
cargo test --manifest-path examples/hero-morph-unlocker/Cargo.toml
```
