---
title: Using AI coding assistants
description: How FableExt helps Claude Code, Codex, Cursor and other coding assistants write mods that work, and how to point yours at the right files.
---

Many mod authors write code with an AI coding assistant. FableExt gives the assistant the same
things it gives you: the real API, a fast way to run the mod, and error codes it can look up. An
assistant that uses them stops guessing function names and checks its own work.

## What a new mod already has

`fablex new` writes two extra files into every Lua, Rust and C++ mod:

- **`AGENTS.md`** tells an assistant what the mod's files are, how to look up the API, which
  commands check a change, and the rules (the Lua sandbox, the frame budget, missing game
  systems, no game files). Codex, Cursor, Copilot, Gemini CLI and most other assistants read
  `AGENTS.md` on their own.
- **`CLAUDE.md`** points Claude Code at `AGENTS.md`.

`fablex pack` leaves both out of the zip, so players never see them. Edit them freely: add your
own conventions, or delete them if you don't use an assistant.

For a mod made before these files existed, run `fablex new` for a throwaway mod of the same
language and copy its `AGENTS.md` and `CLAUDE.md` across, changing the mod id.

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

   `problems` names the file, line and call stack of each script error. When a running function
   fails, `locals` has its variables, such as `scripts/init.lua:5: target = { hp = 80 }, amount = nil`. `warnings` holds likely
   mistakes, such as a callback with the wrong name. Add `--save-reload` when the mod stores
   save data.

3. **Explain the error.** Every error starts with a code. `fablex explain FX-E401` (or
   `--json`) says what it means and how to fix it. The full list is on the
   [error code page](/reference/error-codes/).

4. **Validate before release.** `fablex check ..` checks the manifest, load order and scripts.

The mock game proves a mod loads and runs. It is not the real game, so a passing run does not
show that the game reacts the same way; test in game before you publish.

## Connecting through MCP

Assistants that speak the Model Context Protocol can call these tools directly. Register
`fablex mcp` as a stdio server; in Claude Code:

```bash
claude mcp add fablex -- fablex mcp
```

It can check, unit test and run a mod in the mock game, look up the API and explain codes. It
cannot change files, reach the real game or load a mod's native plugins.

## Machine-readable references

| What | Where |
| --- | --- |
| The Lua API as JSON | `.fablex/types/fablex_api.json` in a Lua mod, `fablex api --json`, or [/api/fablex_api.json](/api/fablex_api.json) |
| The Lua API as LuaLS stubs | `.fablex/types/fablex_api.lua`, or [/api/fablex_api.lua](/api/fablex_api.lua) |
| The C API and C++ wrapper | `include/fablex_sdk.h` and `include/fablex.hpp` in a C++ mod |
| Error codes | `fablex explain --all --json` |
| These docs as one text file | [/llms-full.txt](/llms-full.txt) (index: [/llms.txt](/llms.txt)) |
| One page as Markdown | Add `.md` to the page address, for example `https://fablex.dev/reference/cli.md` |

All of them are generated from the code, and CI fails if they drift, so they always match the
FableExt version they came with.

The API JSON (`"schema": "fablex-lua-api/1"`) has four lists: `functions` (with `path`,
`signature`, `description`, `params` and `returns`), `callbacks` (globals your mod defines, such
as `on_tick`), `classes` (table shapes such as `FablexHookContext`, with their `:` methods) and `aliases` (named types
such as the list of hook points).

## Giving an assistant the docs

If your assistant can fetch web pages, give it `https://fablex.dev/llms-full.txt`.
It holds every page of these docs, with the tutorial code inlined. Otherwise, paste the page
you are working from.
