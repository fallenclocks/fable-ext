---
title: Fault Isolation & SEH Crash Bundles
description: How FableExt suspends and quarantines faulty Tier 2 Lua mods, attributes Tier 3 native SEH hardware faults, rolls back boot failures, and writes out-of-process crash zips.
---

FableExt separates recoverable scripting faults from non-recoverable native hardware faults so players get actionable attribution instead of silent crashes or corrupted saves.

## 1. Tier 2 Lua 5.4 Supervision and Quarantine (`FX-E401`, `FX-E402`, `FX-W430`)

- Each Tier 2 mod executes inside its own `mlua::Lua` 5.4 VM with `io`, `os`, `debug`, `package.loadlib`, `dofile`, and `loadfile` stripped.
- `Lua::set_memory_limit` and `HookTriggers::every_nth_instruction` enforce deterministic RAM and CPU step budgets.
- The instruction hook cannot interrupt C functions, so `string.find`, `string.match`, `string.gmatch` and `string.gsub` run on a budgeted port of the Lua 5.4 pattern matcher that charges every matcher step to the same per-call instruction quota. A pathological pattern ends in `FX-E402` instead of freezing the game thread. Results are identical to stock Lua 5.4 (checked by a differential test over several thousand cases).
- `package.searchpath`, `package.loadlib`, `io`, `os`, `debug`, `dofile` and `loadfile` are removed; `require` only resolves modules inside the mod's own `scripts/` folder.
- Each mod has its own supervisor (`fablex-script/src/frame.rs`). A runtime error (`FX-E401`), a per-frame overrun (`FX-W410`), a refused host call or a run over `lua_limits.max_run_ms` is a strike: the call is dropped and the mod keeps running. Three strikes in the rolling window suspend the mod with exponential backoff (`FX-W430`, then `FX-I430` on resume); after `max_suspensions` it is quarantined. A memory or per-call instruction limit trip (`FX-E402`) quarantines at once. Native plugins get the same supervision, suspended or quarantined without `FreeLibrary`. The thresholds are `[supervisor]` in [`fablex.toml`](/reference/runtime-config/); the mod-author view is [Strikes, suspension and quarantine](/cookbook/tier2-lua-scripting/#strikes-suspension-and-quarantine).
- Quarantine detaches everything the mod registered (callbacks, timers, pipeline handlers, contracts, hooks, leases) while other mods and Fable continue uninterrupted; tests check that no registry keeps a trace of it. Co-save data is kept.

## 2. Static `ArcSwap` Hook Multiplexers & Rollback (`FX-E407`)

Inline engine detours (MinHook on the `fablex` runtime, `sledgehammer-hook` with `[core] runtime = "sledgehammer"`) are installed **once** at startup and dispatch through lock-free `arc-swap::ArcSwap` callback chains. Hot-reload, quarantine, and transactional boot rollback (`FX-E407`) atomically swap the dispatch slice—never unpatching live machine code or calling `FreeLibrary` on active threads.

## 3. Tier 3 C SEH Attribution & Out-of-Process Crash Bundles (`FX-E405`)

Every FFI call from `fablex-stage` into a Tier 3 DLL executes through a compact C `__try` / `__except` shim:

- Logical errors (`FablexStatus::Err*`) are logged cleanly (`FX-E406`) without crashing the game.
- Hardware exceptions (`STATUS_ACCESS_VIOLATION`, etc.) record the active `mod_id` and callback site into thread-local storage with **zero heap allocations**, signal `fablex-crashwatch.exe`, and return `EXCEPTION_CONTINUE_SEARCH` so corrupted process state fails fast instead of corrupting saves.
- Both runtimes also write per-thread **breadcrumbs** (every crossing between the game, the core and a mod: pipelines, file overrides, gameplay writes, Lua and native calls, actuators) into a lock-free shared-memory arena.
- `fablex-crashwatch.exe` reads a pre-allocated lock-free 250-event shared-memory log ring buffer and the breadcrumb arena, captures a minidump via `MiniDumpWriteDump` (`ClientPointers = TRUE`), and packs `FableExtMods/_runtime/crash_reports/crash_report_<timestamp>.zip` containing:
  - `crash.dmp`
  - `attribution.json` (naming the attributed `mod_id` and `FX-E405`)
  - `causal.json` (`fablex.causal-summary/1`: the exception, the faulting module, and suspect mods ranked by how closely their breadcrumbs lead to the crash, with a plain note when no mod was near it)
  - `last_boot.json` and `proxy_boot.txt` (how the last start went; see [Troubleshooting](/getting-started/troubleshooting/))
  - `load_order.json`, `mod_graph.json`, `domains.json`, `environment.json`
  - `recent_logs.jsonl` (last 250 structured log events)

  With `[core] runtime = "sledgehammer"`, Sledgehammer's crash watcher packs the bundle and calls FableExt's hook first, so the zip holds the same `causal.json`. The MO2 plugin's diagnose view reads both runtimes' `attribution.json` formats.

  `crash.dmp` holds parts of the game's memory. See [What is in a crash report?](/getting-started/faq/#what-is-in-a-crash-report) for what players should know before sharing it.
