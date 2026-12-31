---
title: Example gallery
description: Small, complete FableExt mods in Lua, Rust and C++ that CI builds and runs on every change.
---

<!-- Generated from examples/gallery.toml by scripts/onboarding/check_examples.py --write-docs. Do not edit. -->

Every mod here is complete and MIT licensed: copy any of them as a starting point.
CI builds each one and runs it in the [mock game](/reference/cli/#fablex-run) on every
change, so the code always works with the current FableExt.

Run one yourself from a FableExt checkout:

```bash
fablex run examples/first-lua-mod
```

## Lua

### Hero Boost

**Start here** · [`examples/first-lua-mod`](https://github.com/fallenclocks/fable-ext/tree/main/examples/first-lua-mod) · [Tutorial](/tutorials/first-lua-mod/)

God mode, a damage boost and a few potions, all set from config. The finished mod from the Lua tutorial.

Shows: `config`, `on_world_ready`, `fablex.player`, `fablex.inventory`, `fablex.every`.

### Timers and Saves

**Beginner** · [`examples/lua-timers-and-saves`](https://github.com/fallenclocks/fable-ext/tree/main/examples/lua-timers-and-saves)

One-shot and repeating timers, a frame task that spreads work over frames, and a counter kept in the save's co-save.

Shows: `fablex.after`, `fablex.every`, `fablex.task`, `fablex.cosave`, `on_save`.

### Guild HUD Toolkit

**Intermediate** · [`examples/guild-hud-toolkit`](https://github.com/fallenclocks/fable-ext/tree/main/examples/guild-hud-toolkit)

A settings-driven overlay window: a data patch players can tune, a settings page with a color picker, tabs and text boxes, a keybind, unit tests and an installer with optional parts.

Shows: `config-driven patches`, `config.ui.toml color & visible_when`, `fablex.ui`, `fablex.input`, `fablex test`, `fomod.toml`.

### Cheat Menu

**Intermediate** · [`examples/cheat-menu`](https://github.com/fallenclocks/fable-ext/tree/main/examples/cheat-menu) · [Tutorial](/cookbook/write-a-cheat-mod/)

A finished cheat mod for players: god mode, healing, more health and damage, items, gold and stats in one window. Cheats that the game build doesn't have are greyed out.

Shows: `is_available for each function`, `fablex.ui tabs`, `searching a long list`, `a value kept with the save`, `fablex.task`, `require`, `fablex test`.

### Bounty Board

**Intermediate** · [`examples/bounty-board`](https://github.com/fallenclocks/fable-ext/tree/main/examples/bounty-board)

A library mod: other mods post and read bounties through a versioned interface. It keeps the list in the co-save and announces changes as events.

Shows: `provides`, `fablex.interop.provide`, `fablex.cosave`, `fablex.events.emit`.

### Bounty Hunter

**Intermediate** · [`examples/bounty-hunter`](https://github.com/fallenclocks/fable-ext/tree/main/examples/bounty-hunter)

Uses the Bounty Board library: declares what it needs in the manifest, calls the interface, and handles a refused call.

Shows: `dependencies`, `requires_interfaces`, `fablex.interop.get`, `fablex.events.on`.

```bash
fablex run examples/bounty-board examples/bounty-hunter
```

## Rust

### Playtime Tracker

**Start here** · [`examples/first-rust-mod`](https://github.com/fallenclocks/fable-ext/tree/main/examples/first-rust-mod) · [Tutorial](/tutorials/first-rust-mod/)

Counts play time across sessions in the co-save and announces milestones to other mods. The finished mod from the Rust tutorial.

Shows: `FablexPlugin`, `KeptHost`, `typed config`, `co-save`, `events`, `unit tests`.

```bash
cargo build --manifest-path examples/first-rust-mod/Cargo.toml
fablex run examples/first-rust-mod
```

## C++

### Milestone Herald

**Start here** · [`examples/first-cpp-mod`](https://github.com/fallenclocks/fable-ext/tree/main/examples/first-cpp-mod) · [Tutorial](/tutorials/first-cpp-mod/)

Counts frames and announces each second of play as an event. The finished mod from the C++ tutorial.

Shows: `fablex.hpp wrapper`, `FABLEX_PLUGIN`, `settings`, `logging`, `events`, `CMake`.

```bash
cmake -S examples/first-cpp-mod -B examples/first-cpp-mod/build
cmake --build examples/first-cpp-mod/build
fablex run examples/first-cpp-mod
```

## Patches and assets (no code)

### Economy Rebalance

**Beginner** · [`examples/bxml-economy-rebalance`](https://github.com/fallenclocks/fable-ext/tree/main/examples/bxml-economy-rebalance)

Changes shop prices with a composable patch instead of replacing the game file, so it stacks with other mods. Check it with `fablex inspect --trace`.

Shows: `patches`, `multiply / add / set / upsert`, `provenance tracing`.

## Patches, Lua and Rust in one mod

### Market Day

**Intermediate** · [`examples/market-day`](https://github.com/fallenclocks/fable-ext/tree/main/examples/market-day) · [Tutorial](/cookbook/combine-patches-lua-and-rust/)

All three tiers in one mod: a patch makes potions cheaper, a Lua script runs the mod, and a Rust plugin works out the shortest trip on its own thread while the game keeps running.

Shows: `patches + scripts + plugins`, `calling Rust from Lua`, `events between Lua and Rust`, `a worker thread`, `run_on_frame_thread`, `one config for all parts`.

```bash
cargo build --manifest-path examples/market-day/Cargo.toml
fablex run examples/market-day --frames 20000
```

## Experimental (not in Fable yet)

These mods run in the mock game, but the features they show do nothing in Fable yet.
See [Experimental features](/reference/experimental/) before you copy one.

### NPC Inspector

**Intermediate** · [`examples/lua-npc-inspector`](https://github.com/fallenclocks/fable-ext/tree/main/examples/lua-npc-inspector)

Reads NPC relationship and settlement state and reacts to menu events, checking each RPG domain before using it.

Shows: `checking a domain before use`, `fablex.events`, `world_ready hook`.

### Muscle Morph

**Intermediate** · [`examples/lua-muscle-morph`](https://github.com/fallenclocks/fable-ext/tree/main/examples/lua-muscle-morph) · [Tutorial](/cookbook/smooth-body-morphing/)

The hero grows more muscular as strength rises, changing smoothly over time like the classic Fable games. Declares a morph channel and keeps the value with the save.

Shows: `character/morphs.json`, `fablex.morphs`, `fablex.actors.player`, `fablex.stats`.

### Hero Morph Unlocker

**Intermediate** · [`examples/hero-morph-unlocker`](https://github.com/fallenclocks/fable-ext/tree/main/examples/hero-morph-unlocker)

Sets hero morph weights and registers a wardrobe item through the Character domain, and keeps working when the game build does not offer that domain (RPG domains are parked for launch).

Shows: `domain queries`, `graceful fallback`, `MockEngineBridge tests`.

```bash
cargo build --manifest-path examples/hero-morph-unlocker/Cargo.toml
fablex run examples/hero-morph-unlocker
```

### Flame Sword

**Beginner** · [`examples/new-item`](https://github.com/fallenclocks/fable-ext/tree/main/examples/new-item) · [Tutorial](/cookbook/add-a-new-item/)

Adds a brand-new sword next to the originals (content/*.json and new_assets/) and gives one to the player.

Shows: `content/*.json`, `new_assets/`, `fablex.content`, `ext keys`.

## Add your example

Make a mod folder under `examples/`, add an `[[example]]` entry to
`examples/gallery.toml` with the log lines that prove it works (`expect`), then run
`python3 scripts/onboarding/check_examples.py --write-docs` to refresh this page.
