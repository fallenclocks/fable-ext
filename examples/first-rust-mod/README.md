# Playtime Tracker (`first-rust-mod`)

Counts how long you've played, keeps the total with your save, and tells other mods each time you
reach a milestone. It's the finished mod from the
[first Rust mod tutorial](https://fablex.dev/tutorials/first-rust-mod/).

## Quick check in the mock game

Run the commands from the folder that contains `examples/`. [How to get `fablex`](../README.md#get-the-tools).

```bash
cargo build --manifest-path examples/first-rust-mod/Cargo.toml
fablex run examples/first-rust-mod
```

```text
Playtime Tracker ready (0 s played so far)
Milestone: 1 s played
```

The milestone logic has a unit test, which doesn't need the mock game:

```bash
cargo test --manifest-path examples/first-rust-mod/Cargo.toml
```

## Try it in the game

The game needs a Windows DLL, so build this on Windows:

```bash
cargo build --release --manifest-path examples/first-rust-mod/Cargo.toml
```

Copy `first_rust_mod.dll` from `examples/first-rust-mod/target/release/` into `examples/first-rust-mod/plugins/`, then:

```bash
fablex dev examples/first-rust-mod --game "C:/Program Files (x86)/Steam/steamapps/common/Fable"
```

`fablex dev` copies the mod into the game and keeps the copy up to date. A plugin loads when the
game starts, so restart the game after each build.

## Settings

`milestone_seconds` in `config.defaults.toml` is the number of seconds between milestones. It's 1 so
that the mock game reaches one quickly. Try 600 in a real game.

## Listen from another mod

```lua
fablex.events.on("first-rust-mod.milestone", function(milestone)
  fablex.log.info("Played for " .. milestone.total_seconds .. " seconds")
end)
```

All the code is in [`src/lib.rs`](./src/lib.rs).
