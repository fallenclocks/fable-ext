# Market Day (`market-day`)

One mod that uses a patch, a Lua script and a Rust plugin together:

- The **patch** makes small health potions 25% cheaper.
- The **Lua script** runs the mod. It asks for a route and logs the answer.
- The **Rust plugin** tries every order of the stops to find the shortest trip. That's slow, so it
  works on its own thread and the game keeps running.

[Combine patches, Lua and Rust](https://fablex.dev/cookbook/combine-patches-lua-and-rust/) walks
through the code.

## Quick check in the mock game

Run the commands from the folder that contains `examples/`. [How to get `fablex`](../README.md#get-the-tools).

```bash
cargo build --manifest-path examples/market-day/Cargo.toml
fablex run examples/market-day --frames 20000
```

```text
Potions cost 75% of the normal price
In the listed order the trip is 6351 m
Asked the plugin for a route
Shortest trip (3699 m): Bowerstone, Orchard Farm, Barrow Fields, ...
```

The mock game doesn't wait for the plugin's thread. With the usual 120 frames it can end before the
answer arrives, so this uses 20000.

It doesn't apply patches to game files either. To see the potion price go from 40 to 30, use the
sample file from another example:

```bash
fablex inspect examples/bxml-economy-rebalance/assets/Media/Data/Economy.bxml \
  --trace --patches examples/market-day
```

The route code has unit tests:

```bash
cargo test --manifest-path examples/market-day/Cargo.toml
```

## Try it in the game

The game needs a Windows DLL, so build this on Windows:

```bash
cargo build --release --manifest-path examples/market-day/Cargo.toml
```

Copy `market_day.dll` from `examples/market-day/target/release/` into `examples/market-day/plugins/`, then:

```bash
fablex dev examples/market-day --game "C:/Program Files (x86)/Steam/steamapps/common/Fable"
```

`fablex dev` copies the mod into the game and keeps the copy up to date. A plugin loads when the
game starts, so restart the game after each build.

The places, the shop and the item names are stand-ins, so the patch needs the real names before it
changes a price in the game.

## Settings

All three parts read the same `config.defaults.toml`.

| Setting | Default | What it does |
| :--- | :--- | :--- |
| `prices.potion_multiplier` | `0.75` | Multiplies the price of small health potions. |
| `route.return_to_start` | `true` | Ends the trip where it started. |

## Files

- [`patches/potion_prices.patch.json`](./patches/potion_prices.patch.json)
- [`scripts/init.lua`](./scripts/init.lua)
- [`src/lib.rs`](./src/lib.rs)
