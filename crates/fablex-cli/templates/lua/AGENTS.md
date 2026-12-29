# __NAME__: notes for coding assistants

This is a FableExt Lua mod (mod id `__MOD_ID__`) for the PC game Fable. Read this file before
changing anything. People: this file is for AI coding assistants such as Claude Code, Codex or
Cursor; it is safe to keep or delete.

## Files

- `manifest.json`: the mod's id, version and scripts. Keep `"mod_id"` as `__MOD_ID__`.
- `scripts/init.lua`: the entry script. More scripts can be loaded with `require("name")`
  from `scripts/`.
- `config.defaults.toml`: default settings, read with `fablex.config.get("key", default)`.
  Players override them in `FableExtMods/_config/__MOD_ID__.toml`.
- `.fablex/types/fablex_api.lua`: the API as LuaLS type stubs, and `.fablex/types/fablex_api.json`,
  the same API as JSON. Both are generated: read them, never edit them.

## Look up the API before using it

Do not guess function names. Every function is under the `fablex` global.

- `fablex api <name>` prints a function's signature, parameters and description
  (`fablex api set_health`, `fablex api fablex.config.get`, `fablex api on_tick`).
- `fablex api` lists everything; `fablex api --json` prints it as JSON.
- Lifecycle callbacks are globals you define: `on_init`, `on_world_pre_init`,
  `on_world_ready`, `on_tick(dt_seconds)`, `on_save`, `on_load`, `on_reload`, `on_shutdown`.

## Check every change

Run these from this folder after each edit, and fix what they report before saying you are done:

1. `fablex test .` runs offline Lua unit tests under `tests/*.test.lua` (add `--json` for
   machine-readable output).
2. `fablex run . --expect "<text your change should log>"` runs the mod in a headless mock
   game (a quick check, not the real game) and exits non-zero if a script fails or the text never appears.
   Add `--json` for a machine-readable report (`passed`, `problems` with file, line, call
   stack and local variables, `warnings`, `logs`). Add `--save-reload` if the mod uses `fablex.cosave`: it saves and
   loads once, so `on_save` and `on_load` run.
3. `fablex check .` validates the manifest, load order and Lua syntax.
4. Errors start with a code such as `FX-E401`. Run `fablex explain FX-E401` for what it
   means and how to fix it. Run `fablex sync-sdk .` after updating `fablex` to refresh `.fablex/`.

Log what your change does with `fablex.log.info(...)` so step 2 can see it. It takes any values
and writes tables out.

## Rules

- The sandbox has no `io`, `os`, `debug`, `dofile` or `loadfile`. `require` only loads
  files from this mod's `scripts/` folder. There is no network or file access.
- Scripts share a per-frame time budget. Never loop waiting for something: use
  `fablex.after`, `fablex.every` or `fablex.task` (with `fablex.yield`/`fablex.wait`).
  A script error or a budget overrun is a strike against the mod: repeated strikes suspend
  it for a while (`FX-W430`), and after that it is quarantined for the session.
- Game systems may be missing on a given game build. Check `fablex.player.is_available()`
  before other `fablex.player` calls, and check a `fablex.domains.*` table for `nil` before
  using it (the RPG domains are parked and `nil` on every build today). Handle the "not
  available" case instead of erroring.
- Do not build on functions that `fablex api` or the type stubs mark as Experimental, such as
  `fablex.bodies`, `fablex.morphs` and `fablex.content`. They work in the mock game and do
  nothing in Fable yet: https://fablex.dev/reference/experimental/
- Item and stat IDs from `known_items()` and `known_stats()` are placeholders until the game
  is mapped. Keep them in config so they can change without code edits.
- Save data goes through `fablex.cosave`, not files. Read it in `on_world_ready` or `on_load`:
  the script itself starts before the player's save is loaded. Talk to other mods through
  `fablex.events`.
- Never copy game files, game code or other mods' files into this folder.
- The mock game is not the real game: it proves the script loads and runs, not that the game
  reacts the same way. Say so when you report results.

## Ship it

`fablex pack . --fomod` builds the zip for Nexus (it leaves out `.fablex/`, `.vscode/`,
`AGENTS.md` and `CLAUDE.md`).

Docs: https://fablex.dev/tutorials/first-lua-mod/ . The whole docs site as one
text file for assistants: https://fablex.dev/llms-full.txt
