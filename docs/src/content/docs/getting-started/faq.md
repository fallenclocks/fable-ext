---
title: Player FAQ
description: Steam Cloud and co-saves, achievements, what native mods can do, and what a crash report contains.
---

We can't answer everything until the game is out. Answers marked **To confirm in Early Access** depend on how the game behaves, and we'll update them once we have checked.

## Does Steam Cloud sync my mod data?

No. Mods keep their save data in a **co-save**, which is one file for each game save, in `FableExtMods/_saves`. Steam Cloud only syncs the files the game tells it to, and that folder isn't one of them. (FableExt never writes in the game's own save folder either.)

If you play on two PCs:

- The game save moves to the other PC, but the mod data stays behind. Over there, mods either start with no data for that save or use whatever was left from the last time you played it on that PC.
- Your game save is not damaged. All you lose is mod data, such as a mod's counters or settings for that save.
- To keep the two PCs in step, copy the folder `FableExtMods/_saves` across. FableExt matches the files to your saves by their contents, so the folder names don't matter.

If a save has changed and no co-save belongs to it, `fablex doctor` warns you about it (check `cosave_sync`). That warning is usually the first sign.

## Do achievements still work with FableExt?

We expect so, but we can't promise it yet. FableExt doesn't touch Steam or the game's achievement code. It loads through a proxy DLL (`version.dll`) and only adds the hooks that mods ask for. Some games turn achievements off when they detect changed files, and we don't know whether Fable does. **To confirm in Early Access.**

A cheat mod can of course make some achievements trivial. That part is up to you.

## Are native mods as safe as Lua mods?

No, and you should know the difference before you install a mod. `fablex doctor`, `fablex check` and the MO2 plugin all sort mods into three levels:

- **Sandboxed** (data mods, and Lua mods without `requires_ids`): data mods contain no code, and sandboxed Lua mods only see FableExt's high-level API. They can't open files outside their own folder, run programs, load DLLs, use the network or touch raw game memory.
- **Game memory access** (Lua mods that list IDs in `requires_ids`): these can hook game functions and read or write game memory through `fablex.addr`. They still can't open outside files, run programs, load DLLs or use the network. A bug in one can crash the game or corrupt a save in memory.
- **Native** (DLLs in a mod's `plugins/` folder): these run with the same access as the game, so they can do anything your Windows account can do. FableExt can catch their crashes and tell you which mod was to blame, but it can't limit what they do.

Only install native mods, and mods with game memory access, from authors you trust, and look at the virus scan on the mod's Nexus page. `fablex doctor` lists every mod of either kind that you have installed (check `native_mods`). To report a security problem in FableExt itself, see [`SECURITY.md`](https://github.com/fallenclocks/fable-ext/blob/main/SECURITY.md).

## What is in a crash report?

When the game crashes, FableExt writes `FableExtMods/_runtime/crash_reports/crash_report_<time>.zip`. It stays on your PC. Nothing is uploaded unless you share it yourself.

Normally `fablex_core.dll` writes this report from inside the game, as text and JSON files without a memory dump. If you install the optional **Diagnostics & Crash Watcher** add-on (`fablex-crashwatch.exe`), the report also gets a `crash.dmp` and more detail about the last start and the likely cause.

| File | What it holds |
| :--- | :--- |
| `SUMMARY.txt` | A readable summary: the mod that was blamed, the reason, where the fault happened (`module+0xOFFSET`), a stack trace (or, with the Crash Watcher, a ranked list of suspects), and recent log lines. |
| `crash.dmp` *(optional Crash Watcher only)* | A Windows minidump: the call stacks and registers of the game's threads, the list of loaded DLLs with their full paths, and the memory of those stacks. |
| `attribution.json` | Which mod was running when the game crashed, the error code, and whether capture was `in_process` or out-of-process. |
| `causal.json` *(optional Crash Watcher only)* | The error, the DLL it happened in, and which mods (if any) had just been called, most likely first. |
| `last_boot.json`, `proxy_boot.txt` *(optional Crash Watcher only)* | How the last game start went: FableExt version, game build, which mods loaded or were turned off, and whether `version.dll` could load FableExt. |
| `load_order.json`, `mod_graph.json` | Your installed mods, their versions and dependencies. |
| `domains.json` | Which game features were available. |
| `environment.json` | Game build, FableExt version and commit, ABI version, whether the overlay and recon were on, and the path of your `FableExtMods` folder. |
| `recent_logs.jsonl` | The last FableExt log lines before the crash. |

Before you share one:

- **Paths can show your Windows user name**, for example `C:\Users\<name>\...` in the mods folder path (`environment.json`) or in log lines. Stack traces in the built-in reports only show file names.
- **`crash.dmp`, if you have one, contains pieces of the game's memory.** That can be anything the game was holding at the time, such as your character's name or text on screen.
- Reports without a `crash.dmp` can be shared as they are. If yours has one, delete it from the zip before you post the zip publicly. The other files still say which mod crashed, and that is enough for most reports.

Send crash reports to the mod's author, or attach them to a FableExt issue.
