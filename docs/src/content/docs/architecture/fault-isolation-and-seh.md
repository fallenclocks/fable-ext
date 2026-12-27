---
title: Fault isolation & SEH crash bundles
description: What FableExt does when a Lua mod fails, a native plugin crashes or a start-up step goes wrong, and what is in a crash report.
---

A Lua error can be contained, so FableExt drops the call or stops the mod and the game goes on. A crash in native code can't, so FableExt writes a report that names the mod it was running and lets the game close.

## 1. Lua mods: strikes, suspension and quarantine (`FX-E401`, `FX-E402`, `FX-W430`)

- Each Lua mod runs in its own `mlua::Lua` 5.4 VM. `io`, `os`, `debug`, `dofile`, `loadfile`, `package.loadlib` and `package.searchpath` are removed, and `require` only finds modules inside the mod's own `scripts/` folder.
- `Lua::set_memory_limit` and `HookTriggers::every_nth_instruction` enforce the memory and instruction limits.
- The instruction hook can't interrupt C functions. For that reason `string.find`, `string.match`, `string.gmatch` and `string.gsub` run on our own port of the Lua 5.4 pattern matcher, which counts every matcher step against the same per-call instruction limit. A pattern that would run almost forever ends in `FX-E402` and the game doesn't freeze. Results are the same as in stock Lua 5.4, and a test compares several thousand cases.
- Each mod has its own supervisor (`fablex-script/src/frame.rs`). A runtime error (`FX-E401`), a per-frame overrun (`FX-W410`), a refused host call or a run over `lua_limits.max_run_ms` is a strike: the call is dropped and the mod keeps running. Three strikes in the rolling window suspend the mod (`FX-W430`, then `FX-I430` when it resumes), for longer each time. After `max_suspensions` it is quarantined. Going over the memory limit or the per-call instruction limit (`FX-E402`) quarantines it at once. Native plugins are supervised the same way, but their DLL stays loaded (no `FreeLibrary`). The thresholds are in `[supervisor]` in [`fablex.toml`](/reference/runtime-config/). Mod authors can read [Strikes, suspension and quarantine](/cookbook/tier2-lua-scripting/#strikes-suspension-and-quarantine).
- Quarantine removes everything the mod registered (callbacks, timers, pipeline handlers, contracts, hooks, leases). The game and the other mods keep running, and tests check that no registry keeps a trace of the mod. Its co-save data is kept.

## 2. Hooks and boot rollback (`FX-E407`)

Hooks on game functions (`sledgehammer-hook` by default, MinHook directly with `[core] runtime = "fablex"`) are installed **once** at start-up. Each one calls a list of callbacks held in an `arc-swap::ArcSwap`, which can be read without a lock. Hot reload, quarantine and boot rollback (`FX-E407`) swap that list in one step. They don't change the game's code again, and they don't call `FreeLibrary` while threads may be running in the DLL.

## 3. Native plugins: SEH attribution and crash bundles (`FX-E405`)

Every call from `fablex-stage` into a native plugin goes through a small C `__try` / `__except` wrapper:

- Errors that the plugin returns (`FablexStatus::Err*`) are logged (`FX-E406`), and the game goes on.
- A hardware exception (`STATUS_ACCESS_VIOLATION` and similar) writes the active `mod_id` and callback to shared memory **without allocating on the heap**, starts the crash capture and returns `EXCEPTION_CONTINUE_SEARCH`. The game then closes right away, so a damaged process can't go on to damage a save.
- Both runtimes also write per-thread **breadcrumbs** to a lock-free area of shared memory: every step between the game, FableExt and a mod (pipelines, file overrides, gameplay writes, Lua and native calls, actuators).
- **Built-in crash handler (always part of `fablex_core.dll`):** when the optional `fablex-crashwatch.exe` is not installed, `fablex_core.dll` writes `FableExtMods/_runtime/crash_reports/crash_report_<timestamp>.zip` itself, from the exception filter. It uses buffers allocated in advance and plain Win32 file calls, with no heap allocations and no locks. The zip contains `SUMMARY.txt` (blamed mod, faulting `module+0xOFFSET`, stack trace, recent logs), `attribution.json` (`capture_mode: "in_process"`), `load_order.json`, `mod_graph.json`, `domains.json`, `environment.json`, and `recent_logs.jsonl`. It has no `crash.dmp`, so it holds none of the game's memory.
- **Optional crash watcher (`fablex-crashwatch.exe` from `win64-diagnostics.zip`):** when it is next to `fablex_core.dll`, both runtimes let it capture the crash from outside the game. `fablex-crashwatch.exe` reads the last 250 log events and the breadcrumbs from shared memory, takes a minidump with `MiniDumpWriteDump` (`ClientPointers = TRUE`), and writes `FableExtMods/_runtime/crash_reports/crash_report_<timestamp>.zip` with:
  - `crash.dmp`
  - `attribution.json` (naming the attributed `mod_id` and `FX-E405`)
  - `causal.json` (`fablex.causal-summary/1`: the exception, the faulting module, and suspect mods ranked by how closely their breadcrumbs lead to the crash, with a plain note when no mod was near it)
  - `last_boot.json` and `proxy_boot.txt` (how the last start went; see [Troubleshooting](/getting-started/troubleshooting/))
  - `load_order.json`, `mod_graph.json`, `domains.json`, `environment.json`
  - `recent_logs.jsonl` (last 250 structured log events)

  On the default runtime, Sledgehammer's crash watcher packs the bundle and calls FableExt's hook first (or uses the same built-in handler when `fablex-crashwatch.exe` is missing). The MO2 plugin's diagnose view, `fablex doctor` and the web log reader can read every kind of `crash_report_*.zip`.

  A `crash.dmp` (crash watcher only) holds parts of the game's memory. See [What is in a crash report?](/getting-started/faq/#what-is-in-a-crash-report) for what players should know before sharing it.
