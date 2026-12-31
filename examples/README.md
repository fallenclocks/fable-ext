# FableExt example mods (`examples/`)

Small, complete mods in Lua, Rust, C++ and plain patches. Every one is listed in
[`gallery.toml`](./gallery.toml), and CI builds each one and runs it in the mock game:

```bash
python3 scripts/onboarding/check_examples.py          # build + run every example and scaffold
fablex run examples/first-lua-mod                      # run one yourself
```

The `first-*-mod` folders are the finished code of the [tutorials](https://fablex.dev/tutorials/),
and the docs [gallery page](https://fablex.dev/examples/gallery/) is generated from
`gallery.toml`. To add an example, make a mod folder with a `README.md`, add an `[[example]]` entry
with the log lines that prove it works, and run `check_examples.py --write-docs`.

## Get the tools

The commands use `fablex`, which comes in the SDK zip on the
[releases page](https://fablex.dev/releases/). To build it from a checkout of this repository:

```bash
cargo build -p fablex-cli
cargo build -p fablex-stage --features mockgame --bin fablex-mock
```

Both programs land in `target/debug/`. Add that folder to your `PATH`, or type
`target/debug/fablex` where the READMEs say `fablex`.

The mock game is a quick check. Test your mod in the real game with `fablex dev` before you release
it.

## The examples

| Example | Made with | What it does |
| :--- | :--- | :--- |
| [`first-lua-mod`](./first-lua-mod/) | Lua | God mode, more damage and a few potions, set from config. Start here. |
| [`first-rust-mod`](./first-rust-mod/) | Rust | Counts play time and keeps the total with the save. |
| [`first-cpp-mod`](./first-cpp-mod/) | C++ | Announces each second of play to other mods. |
| [`lua-timers-and-saves`](./lua-timers-and-saves/) | Lua | Timers, work spread over frames, and a value kept with the save. |
| [`lua-npc-inspector`](./lua-npc-inspector/) | Lua | Checks that a part of the game is available before using it. |
| [`lua-muscle-morph`](./lua-muscle-morph/) | Lua | The hero gets more muscular as strength goes up. |
| [`hero-morph-unlocker`](./hero-morph-unlocker/) | Rust | Changes the hero's body and wardrobe, with unit tests. |
| [`bxml-economy-rebalance`](./bxml-economy-rebalance/) | Patch | Changes shop prices without replacing the game file. |
| [`new-item`](./new-item/) | JSON and Lua | Adds a new sword next to the originals. |
| [`guild-hud-toolkit`](./guild-hud-toolkit/) | Lua | An overlay window with settings, a keybind, tests and an installer. |
| [`cheat-menu`](./cheat-menu/) | Lua | A finished cheat mod for players. Cheats the game build does not have are greyed out. |
| [`bounty-board`](./bounty-board/) | Lua | A library that other mods call. |
| [`bounty-hunter`](./bounty-hunter/) | Lua | Uses the Bounty Board library. |
| [`market-day`](./market-day/) | Patch, Lua and Rust | All three in one mod, with slow work on its own thread. |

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
