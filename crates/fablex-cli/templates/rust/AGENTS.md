# __NAME__: notes for coding assistants

This is a FableExt native plugin in Rust (mod id `__MOD_ID__`) for the PC game Fable. Read this
file before changing anything. People: this file is for AI coding assistants such as Claude
Code, Codex or Cursor; it is safe to keep or delete.

## Files

- `manifest.json`: the mod's id, version and plugin file. Keep `"id"` as `__MOD_ID__`.
- `src/lib.rs`: the plugin. It implements `fablex_sdk::FablexPlugin` and ends with
  `export_fablex_plugin!(...)`.
- `Cargo.toml`: a `cdylib` crate depending on `fablex-sdk`.
- `config.defaults.toml` (optional): default settings, read with `host.config::<T>()`.
  Players override them in `FableExtMods/_config/__MOD_ID__.toml`.

## The API

Read the `fablex-sdk` docs before using a function: `cargo doc -p fablex-sdk --open`, or the
source in your cargo git checkout. The main pieces:

- `FablexPlugin` callbacks: `on_register(&HostApi)`, `on_world_pre_init`, `on_world_ready`,
  `on_tick(dt_seconds)`, `on_unload`. Return `Err` to report a failure; never panic.
- `HostApi` is only valid during `on_register`. Call `host.keep()?` there and store the
  `KeptHost` to log, send events or use co-saves from later callbacks.
- `host.log`, `host.config::<T>()`, `host.cosave()`, `host.emit_event` and
  `host.subscribe_event` are the everyday calls.
- RPG domains (`host.domains()`, `try_query_*`) return `None` on game builds where they are not
  mapped, including the mock game. Handle `None`.

## Check every change

Run these from this folder after each edit, and fix what they report before saying you are done:

1. `cargo build` and `cargo test`.
2. `fablex run . --expect "<text your change should log>"` loads the plugin from
   `target/debug` into a headless mock game (no game needed) and exits non-zero if it fails to
   load or the text never appears. Add `--json` for a machine-readable report.
3. `fablex check ..` validates the manifest and load order.
4. Errors start with a code such as `FX-E406`. Run `fablex explain <code>` for what it means.

## Rules

- No `unsafe` in mod code: the SDK wraps the C ABI. Never block or sleep in a callback; keep
  `on_tick` short.
- Never copy game files, game code or other mods' files into this folder.
- The mock game is not the real game: it proves the plugin loads and runs, not that the game
  reacts the same way. Say so when you report results.

## Ship it

`cargo build --release`, copy `target/release/__CRATE__.dll` to `plugins/`, then
`fablex pack . --fomod`.

Docs: https://fable-ext-docs.pages.dev/tutorials/first-rust-mod/ . The whole docs site as one
text file for assistants: https://fable-ext-docs.pages.dev/llms-full.txt
