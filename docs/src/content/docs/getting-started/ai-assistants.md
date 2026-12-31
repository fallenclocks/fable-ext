---
title: Using AI coding assistants
description: Which files, commands and error codes help Claude Code, Codex, Cursor and other coding assistants write a working Fable mod.
---

If you write code with an AI assistant, point it at the same things you would use yourself: the API
reference, a fast way to run the mod, and the error codes. With those it has no need to guess
function names, and it can check its own work.

## What a new mod already has

`fablex new` writes two extra files into every Lua, Rust and C++ mod:

- **`AGENTS.md`** tells an assistant what the mod's files are, how to look up the API, which
  commands check a change, and the rules (the Lua sandbox, the frame budget, missing game
  systems, no game files). Codex, Cursor, Copilot, Gemini CLI and most other assistants read
  `AGENTS.md` on their own.
- **`CLAUDE.md`** points Claude Code at `AGENTS.md`.

`fablex pack` leaves both files out of the zip, so players never see them. Edit them however you
like, or delete them if you don't use an assistant.

If your mod is older than these files, run `fablex new` to make a throwaway mod in the same
language, copy its `AGENTS.md` and `CLAUDE.md` across, and change the mod id.

## The loop an assistant should follow

1. **Look up before calling.** `fablex api <name>` prints a Lua function's signature,
   parameters and description; `fablex api` lists everything.

   ```text
   $ fablex api set_health
   fablex.player.set_health(health)

   Sets current health (0 to 1e9), clamped to max health.

   Parameters:
     health: number

   Returns:
     number applied_health
   ```

2. **Run the mod after every change.** `fablex run . --expect "God mode on"` plays a short
   session in the [mock game](/tutorials/) and fails unless a log line contains the text. With
   `--json` it prints one JSON report on stdout instead:

   ```json
   {
     "schema": "fablex-run-report/1",
     "passed": false,
     "errors": ["FX-E401 [hero_boost] Lua syntax error in mod 'hero_boost': ..."],
     "problems": [{
       "mod_id": "hero_boost", "code": "FX-E401", "message": "Lua syntax error in mod 'hero_boost'",
       "file": "scripts/init.lua", "line": 12, "traceback": [], "locals": [], "frame": 0
     }],
     "warnings": [],
     "missing_expectations": [],
     "lost_log_lines": 0,
     "loaded": ["hero_boost"],
     "plugins": [],
     "frames": 120,
     "logs": [{ "frame": 0, "mod_id": "hero_boost", "level": "info", "message": "..." }]
   }
   ```

   `problems` gives the file, line and call stack of each script error. If a function failed while
   it was running, `locals` lists its variables, such as `scripts/init.lua:5: target = { hp = 80 },
   amount = nil`. `warnings` lists likely mistakes, such as a callback with the wrong name. Add
   `--save-reload` if the mod stores save data.

3. **Explain the error.** Every error starts with a code. `fablex explain FX-E401` (or
   `--json`) says what it means and how to fix it. The full list is on the
   [error code page](/reference/error-codes/).

4. **Validate before release.** `fablex check .` checks the manifest, load order and scripts.

Passing in the mock game means that the mod loads and runs. The real game may still react
differently, so test there before you publish.

## Connecting through MCP

Assistants that speak the Model Context Protocol can call these tools directly. Register
`fablex mcp` as a stdio server; in Claude Code:

```bash
claude mcp add fablex -- fablex mcp
```

Through MCP, an assistant can check, unit test and run a mod in the mock game, look up the API and
explain codes. It can't change files, reach the real game or load a mod's native plugins.

### Letting an assistant see the running game

With `--live`, an assistant can also run Lua in the game you are playing, use its console, reload a
mod and read what the mod logs:

```bash
claude mcp add fablex -- fablex mcp --live --game "C:/Games/Fable"
```

The game listens only while [`fablex dev`](/reference/cli/#fablex-dev) has set it up, or when you set
`live_link = true` under `[dev]` in `fablex.toml` yourself. The assistant can do anything a Lua mod can, so
it can change your running game. Work on a copy of your save.

## Machine-readable references

| What | Where |
| --- | --- |
| The Lua API as JSON | `.fablex/types/fablex_api.json` in a Lua mod, `fablex api --json`, or [/api/fablex_api.json](/api/fablex_api.json) |
| The Lua API as LuaLS stubs | `.fablex/types/fablex_api.lua`, or [/api/fablex_api.lua](/api/fablex_api.lua) |
| The C API and C++ wrapper | `include/fablex_sdk.h` and `include/fablex.hpp` in a C++ mod |
| Error codes | `fablex explain --all --json` |
| These docs as one text file | [/llms-full.txt](/llms-full.txt) (index: [/llms.txt](/llms.txt)) |
| One page as Markdown | Add `.md` to the page address, for example `https://fablex.dev/reference/cli.md` |

These are all generated from the code, and CI fails if they get out of step, so they match the
FableExt version they came with.

The API JSON (`"schema": "fablex-lua-api/1"`) has four lists: `functions` (with `path`,
`signature`, `description`, `params` and `returns`), `callbacks` (globals your mod defines, such
as `on_tick`), `classes` (table shapes such as `FablexHookContext`, with their `:` methods) and `aliases` (named types
such as the list of hook points).

## Giving an assistant the docs

If your assistant can fetch web pages, give it `https://fablex.dev/llms-full.txt`, which has every
page of these docs with the tutorial code included. If it can't, paste in the page you are working
from.
