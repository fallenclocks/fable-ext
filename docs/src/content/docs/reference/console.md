---
title: Console commands
description: The FableExt in-game console - opening it, its commands (help, mods, ids, types, type, inspect, perf, actor, reload, clear, lua, run), and how plain input runs Lua in a sandboxed VM.
---

The in-game console is a window in the FableExt overlay. It shows `fablex.log.*` output merged with structured `FX-*` diagnostics, filters by level and text, remembers command history, and runs commands and Lua while you play.

## Opening the console

1. Turn the overlay on in `FableExtMods/_config/fablex.toml` (it is off by default):

   ```toml
   [ui]
   overlay_enabled = true
   console_hotkey = "Grave"   # the default: the key left of 1 (` or ~ on US keyboards)
   ```

2. In game, press the toggle key. The runtime log says which key it is (`FX-I050`).
3. Type a command or Lua and press Enter. Up and Down recall earlier lines.
4. Press the toggle key again, or Escape, to close it.

While the console is open the game does not see your keyboard, mouse or controller: typing `w` does not move your character, and the camera stays still while you move the mouse. Keys you were holding when you opened it are released for the game, so nothing stays stuck. Closing the console gives the game its input back.

`console_hotkey` takes a key name with optional modifiers: `"F1"`, `"Insert"`, `"Ctrl+Shift+K"`, `"~"`. `Grave` matches the key left of `1` on any keyboard layout. An invalid name logs `FX-W050` and the default is used. Escape cannot be the toggle key, because it closes windows. Set `console_enabled = false` under `[ui]` to remove the console while keeping the overlay.

The console window appears as soon as the game draws its first frame, even before mods have loaded. Until scripts are running it says so and does not take input.

:::note
Lines you type run on the next frame, inside the same per-frame Lua budget as mods. A command that takes a long time delays that frame, the same as a slow mod would.
:::

## Commands

| Input | Effect |
| :--- | :--- |
| `help` | List commands. |
| `mods` | List loaded mods with `active`, `suspended` or `quarantined` status, then a `quarantined:` summary line. See [Strikes, suspension and quarantine](/cookbook/tier2-lua-scripting/#strikes-suspension-and-quarantine). |
| `perf` | Each Lua mod's per-frame cost, slowest first: average, last and peak milliseconds, runs, runs postponed by the shared budget (`late`), per-tick overruns (`over`), throttle interval (`every`), and pending timers and tasks. The first line shows `[lua]` settings. |
| `ids [filter]` | List address library IDs: name, kind (`function`, `data`, `vtable`, `field` with its type), `resolved` or `unresolved`, the address or field offset, and where it came from (`table`, `cache`, `scan`) or why it failed. The filter is a case-insensitive substring. |
| `types [filter]` | List the game's classes found through RTTI, with vtable slot and field counts. See [Game Object Explorer](/reference/explorer/). |
| `type <name>` | One class: bases, vtable slots (labelled with the IDs that point at them), known fields, IDs and live instances. |
| `inspect <0xaddr or data ID>` | Read-only view of a live object: its type, known field values and first words. |
| `actor list` | List loaded actors (up to 200): handle, template and persistent ID. |
| `actor explain player` or `actor explain <handle>` | Why the actor looks the way it does: facts, tags, equipment, the body that won with its mod, rule and reason, any code, and every rule that lost, plus any [leases](/reference/leases/) on the actor (holder, kind, slot, tag). See [Character data](/reference/character-data/#why-does-this-actor-look-like-this). |
| `trace <seam> [count\|off]` | Turn on tracing for a [value pipeline](/reference/lua/pipeline/) seam (such as `economy.price`) and show its last evaluations (10 by default): each mod's step and the result. `off` stops it. With no seam, lists the known seams and how many handlers each has. |
| `mark [list\|status\|press\|stop\|<action>]` | Developer sessions only: label what you are about to do in the game for Sledgehammer's discovery tools. `mark <action>` starts a labelled action from `run-directions/fable.json`, `press` marks the moment of the key press, `stop` ends it, `list` shows the actions. Not switched on in the game yet: until it is, it answers that action marks are not enabled. |
| `reload <mod_id>` | Reload a Lua mod from disk with a fresh VM, the same as hot reload does after a save. It also brings back a quarantined mod once you have fixed it. If a script has a syntax error the old version keeps running and the error is shown. |
| `clear` | Clear the visible buffer. |
| `lua <code>` | Run Lua in the console VM. |
| `run <mod_id> <code>` | Run Lua inside that mod's own VM. Usage error if either argument is missing. |
| anything else | Run as Lua in the console VM, exactly like `lua`. |

Blank input is ignored, and input longer than 4096 bytes is rejected.

## Lua in the console

Plain input runs in a sandboxed VM named `fablex-console`. It is an ordinary mod VM, so the same sandbox, memory limit and instruction quota apply as for any Tier 2 mod. Results are pretty-printed with caps (depth 4, 32 items per table, 200 characters per string, 200 lines per result).

- A failing console line quarantines the console VM, and the console boots a fresh one on the next line. Variables you defined are lost.
- `run <mod_id> <code>` has the host's normal semantics: an error there counts as a strike against that mod, and a memory or instruction limit trip **quarantines it**, just as if its own callback had failed. Use it deliberately.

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

## For host and tool authors

The console core is `crates/fablex-script/src/console.rs` (UI-agnostic, unit-tested), and the window is `crates/fablex-stage/src/console_window.rs`. The window draws through the overlay's `WidgetUi` surface and registers with `OverlayUiRegistry::register_window`, the same way any interactive overlay window (such as a settings menu) does. See [Overlay windows](/reference/overlay-windows/).

See also [Write a cheat mod](/cookbook/write-a-cheat-mod/) for a console test session.
