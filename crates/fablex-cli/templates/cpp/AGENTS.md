# __NAME__: notes for coding assistants

This is a FableExt native plugin in C++ (mod id `__MOD_ID__`) for the PC game Fable. Read this
file before changing anything. People: this file is for AI coding assistants such as Claude
Code, Codex or Cursor; it is safe to keep or delete.

## Files

- `manifest.json`: the mod's id, version and plugin file. Keep `"id"` as `__MOD_ID__`.
- `src/plugin.cpp`: the plugin. FableExt calls the exported `fablex_plugin_entry`, which fills
  a `FablexPluginVTable` with callbacks.
- `include/fablex_sdk.h`: the C API, generated. Read it, never edit it. Every function and
  struct is documented there.
- `CMakeLists.txt`: builds `__CRATE__` as a shared library.

## The API

Look up a function in `include/fablex_sdk.h` before using it; do not guess names.

- Callbacks: `on_register(ctx, host)`, `on_world_pre_init`, `on_world_ready`,
  `on_tick(ctx, dt_seconds)`, `on_unload`. Return `FablexStatus_Ok` or an error status.
- The `FablexHostApi*` from `on_register` stays valid until `on_unload` returns. Every host
  function takes `host->host_ctx` and your mod id as a `FablexStr` (pointer plus length, not
  NUL-terminated).
- Check `host->struct_size` and that a function pointer is not null before calling it: older
  hosts may not have newer functions.
- RPG domain queries return null on builds where they are not mapped, including the mock game.

## Check every change

Run these from this folder after each edit, and fix what they report before saying you are done:

1. `cmake -S . -B build` (once), then `cmake --build build`. Warnings are errors.
2. `fablex run . --expect "<text your change should log>"` loads the plugin from `build/` into
   a headless mock game (no game needed) and exits non-zero if it fails to load or the text
   never appears. Add `--json` for a machine-readable report.
3. `fablex check ..` validates the manifest and load order.
4. Errors start with a code such as `FX-E406`. Run `fablex explain <code>` for what it means.

## Rules

- Never let a C++ exception cross back into FableExt: catch everything in each callback and
  return an error status. Never block or sleep in a callback; keep `on_tick` short.
- Never copy game files, game code or other mods' files into this folder.
- The mock game is not the real game: it proves the plugin loads and runs, not that the game
  reacts the same way. Say so when you report results.

## Ship it

`cmake --build build --config Release`, copy `__CRATE__.dll` to `plugins/`, then
`fablex pack . --fomod`.

Docs: https://fable-ext-docs.pages.dev/tutorials/first-cpp-mod/ . The whole docs site as one
text file for assistants: https://fable-ext-docs.pages.dev/llms-full.txt
