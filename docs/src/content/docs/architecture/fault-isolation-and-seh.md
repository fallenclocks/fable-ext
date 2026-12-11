---
title: Fault Isolation & SEH Crash Bundles
description: How FableExt quarantines Tier 2 Lua errors, attributes Tier 3 native SEH hardware faults, rolls back boot failures, and writes out-of-process crash zips.
---

FableExt separates recoverable scripting faults from non-recoverable native hardware faults so players get actionable attribution instead of silent crashes or corrupted saves.

## 1. Tier 2 Lua 5.4 Quarantine (`FX-E401`, `FX-E402`)

- Each Tier 2 mod executes inside its own `mlua::Lua` 5.4 VM with `io`, `os`, `debug`, `package.loadlib`, `dofile`, and `loadfile` stripped.
- `Lua::set_memory_limit` and `HookTriggers::every_nth_instruction` enforce deterministic RAM and CPU step budgets.
- The instruction hook cannot interrupt C functions, so `string.find`, `string.match`, `string.gmatch` and `string.gsub` run on a budgeted port of the Lua 5.4 pattern matcher that charges every matcher step to the same per-call instruction quota. A pathological pattern ends in `FX-E402` instead of freezing the game thread. Results are identical to stock Lua 5.4 (checked by a differential test over several thousand cases).
- `package.searchpath`, `package.loadlib`, `io`, `os`, `debug`, `dofile` and `loadfile` are removed; `require` only resolves modules inside the mod's own `scripts/` folder.
- Any runtime error (`FX-E401`) or quota violation (`FX-E402`) quarantines **only the offending mod's callback** while other mods and Fable continue uninterrupted.

## 2. Static `ArcSwap` Hook Multiplexers & Rollback (`FX-E407`)

Inline `minhook` engine detours are installed **once** at startup and dispatch through lock-free `arc-swap::ArcSwap` callback chains. Hot-reload, quarantine, and transactional boot rollback (`FX-E407`) atomically swap the dispatch slice—never unpatching live machine code or calling `FreeLibrary` on active threads.

## 3. Tier 3 C SEH Attribution & Out-of-Process Crash Bundles (`FX-E405`)

Every FFI call from `fablex-stage` into a Tier 3 DLL executes through a compact C `__try` / `__except` shim:

- Logical errors (`FablexStatus::Err*`) are logged cleanly (`FX-E406`) without crashing the game.
- Hardware exceptions (`STATUS_ACCESS_VIOLATION`, etc.) record the active `mod_id` and callback site into thread-local storage with **zero heap allocations**, signal `fablex-crashwatch.exe`, and return `EXCEPTION_CONTINUE_SEARCH` so corrupted process state fails fast instead of corrupting saves.
- `fablex-crashwatch.exe` reads a pre-allocated lock-free 250-event shared-memory log ring buffer, captures a minidump via `MiniDumpWriteDump` (`ClientPointers = TRUE`), and packs `FableExtMods/_runtime/crash_reports/crash_report_<timestamp>.zip` containing:
  - `crash.dmp`
  - `attribution.json` (naming the attributed `mod_id` and `FX-E405`)
  - `load_order.json`, `mod_graph.json`, `domains.json`, `environment.json`
  - `recent_logs.jsonl` (last 250 structured log events)

  `crash.dmp` holds parts of the game's memory. See [What is in a crash report?](/getting-started/faq/#what-is-in-a-crash-report) for what players should know before sharing it.
