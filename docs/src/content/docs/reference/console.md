---
title: Console commands
description: The FableExt in-game console - opening it, its commands (help, mods, ids, types, type, inspect, perf, actor, reload, clear, lua, run), and how plain input runs Lua in a sandboxed VM.
---

The in-game console is a window in the FableExt overlay. It shows `fablex.log.*` output merged with structured `FX-*` diagnostics, filters by level and text, remembers command history, and runs commands and Lua while you play.

## Opening the console

1. In game, press the toggle key: the key left of 1 (`` ` `` or `~` on US keyboards). The runtime log says which key it is (`FX-I050`).
2. Type a command or Lua and press Enter. Up and Down recall earlier lines.
3. Press the toggle key again, or Escape, to close it.

To use another key, set it in `FableExtMods/_config/fablex.toml`:

```toml
[ui]
console_hotkey = "F1"   # the default is "Grave"
```

The console is part of the overlay, so it is not there with `overlay_enabled = false`.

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
| `perf` | Each Lua mod's per-frame cost, slowest first: average, last and peak milliseconds, runs, runs postponed by the shared budget (`late`), per-tick overruns (`over`), throttle interval (`every`), pending timers and tasks, and frames in which a long `fablex.task` was paused (`pauses`). The first line shows `[lua]` settings. Below that, each mod's native plugins with average, last and peak milliseconds per frame, and the slowest single call. Time inside a plugin's own hooks is not included, because the game calls those directly. |
| `hooks` | For each game function that a Lua mod hooked with `fablex.addr.hook`: calls so far, calls from outside the frame thread, the number of threads, and calls that ran without the mod's change because other Lua code was running (`FX-W414`). |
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

## Reading tick delivery in perf

`perf` reports each mod's ordinary `on_tick` calls separately from shared `fablex.hooks.on("tick", ...)` calls. The shared handlers run first. A mod can receive a shared tick even when the default 2 ms budget postpones its ordinary tick. Both counts include calls that return Lua errors, with errors shown separately. Disabled, suspended, detached or missing callbacks do not count. Reloading a mod starts fresh counters.

- **Delivered** sums the simulated seconds passed to `on_tick`, including catch-up time.
- **Deferred** counts ordinary ticks postponed by the shared budget. **Throttled** counts those skipped by the slow-mod policy. A timer-only mod can have late work without missing any ordinary ticks.
- **Max wait** shows the highest number of consecutive missed ordinary ticks and the highest simulated time spent waiting. These maxima can come from different waits. The delivery frame is excluded. A disabled or idle frame ends the streak. A world transition clears pending time and starts a new wait while preserving both maxima.
- **Hooks** in the main table counts address-hook calls and their elapsed time. The **runs** column measures charged work and can include event or timer work.

### Reproduce callback delivery locally

Run the same opt-in test as Linux CI from the repository root. It uses a mock host, the default 2 ms shared budget and fixed 60 Hz simulation steps.

```sh
cargo test --locked --release -p fablex-script --test delivery_workload -- --ignored --nocapture
```

Each JSON line describes one fresh host. The first three warm 220 pulse listeners, 60 staggered one-second timers and 20 ordinary ticks for 120 frames. The control and the additional 5,000-iteration shared tick run for 1,200 measured frames. The extra 150,000-iteration hook instead exercises suspension, resumption and quarantine over 1,980 frames. Counters include warmup. Timer counts are compared with an ideal schedule because delayed timers may skip beats. Ordinary misses count deferred or throttled callbacks. Pending frames measure simulated time still owed at the end.

The final three rows cover bursts of 0, 50 and 500 synthetic actors after 60 warmup frames. Timing starts after spawning and covers the first frame, queue drain and one recovery frame. Event totals include more than model-ready callbacks. The test checks model-ready IDs in order.

The timings are host wall time in milliseconds, including synchronous pulse emission where applicable. Percentiles use nearest rank. No rendering or real-time pacing is involved. Compare measurements on the same machine and build profile. CI checks delivery and accounting, with no wall-clock pass threshold.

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
