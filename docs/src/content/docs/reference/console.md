---
title: Console commands
description: Commands of the FableExt console core (help, mods, ids, clear, lua, run) and how plain input runs Lua in a sandboxed VM.
---

The console core (`crates/fablex-script/src/console.rs`) is the UI-agnostic engine behind the future in-game console. It keeps a bounded log buffer that merges `fablex.log.*` output with structured `FX-E*` diagnostics, filters by level and text, remembers command history, and runs commands and Lua.

:::note[Status]
The core is implemented and tested. The in-game console window (the DX12 overlay wiring) is not done yet; it is coming. Until then the console is available to host code and tests only.
:::

## Commands

| Input | Effect |
| :--- | :--- |
| `help` | List commands. |
| `mods` | List loaded mods with `active` or `quarantined` status, then a `quarantined:` summary line. |
| `perf` | Each Lua mod's per-frame cost, slowest first: average, last and peak milliseconds, runs, runs postponed by the shared budget (`late`), per-tick overruns (`over`), throttle interval (`every`), and pending timers and tasks. The first line shows `[lua]` settings. |
| `ids [filter]` | List IDs from the address-library layer: name, `resolved` or `unresolved`, and address. The filter is a case-insensitive substring. Prints `no ID source available` when none is configured. |
| `clear` | Clear the visible buffer. |
| `lua <code>` | Run Lua in the console VM. |
| `run <mod_id> <code>` | Run Lua inside that mod's own VM. Usage error if either argument is missing. |
| anything else | Run as Lua in the console VM, exactly like `lua`. |

Blank input is ignored, and input longer than 4096 bytes is rejected.

## Lua in the console

Plain input runs in a sandboxed VM named `fablex-console`. It is an ordinary mod VM, so the same sandbox, memory limit and instruction quota apply as for any Tier 2 mod. Results are pretty-printed with caps (depth 4, 32 items per table, 200 characters per string, 200 lines per result).

- A failing console line quarantines the console VM, and the console boots a fresh one on the next line. Variables you defined are lost.
- `run <mod_id> <code>` has the host's normal semantics: an error or quota trip there **quarantines that mod** just as if its own callback had failed. Use it deliberately.

```text
> mods
friendly_hero  active
quarantined: none
> return 1 + 1
2
> run friendly_hero fablex.config.get_all()
```

## Filters, history and log lines

- Minimum level (`trace`, `debug`, `info`, `warn`, `error`) hides lower-level log and diagnostic lines. Echoed input and command results are never level-filtered.
- A text filter matches case-insensitively against the rendered line, including its `[source]` prefix (a mod ID or an error code).
- History keeps the last 100 commands; the buffer keeps the last 2000 lines.

See also [Write a cheat mod](/cookbook/write-a-cheat-mod/) for a console test session.
