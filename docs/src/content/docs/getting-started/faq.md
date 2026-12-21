---
title: Player FAQ
description: Steam Cloud and co-saves, achievements, what native mods can do, and what a crash report contains.
---

Answers marked **To confirm in Early Access** depend on how the game itself behaves, which we can only check once it is out. This page will be updated then.

## Does Steam Cloud sync my mod data?

Mods keep their save data in a **co-save**: a file named `<save>.fablex` next to each game save. FableExt never writes to the game's own save files.

Steam Cloud syncs the files the game tells it to. Whether that includes `.fablex` files depends on the game's cloud rules. **To confirm in Early Access.**

If the co-save does not sync and you play on two PCs:

- The game save moves to the other PC, but the mod data stays behind. On the other PC, mods either start with no data for that save or keep the data from the last time you played there.
- Nothing breaks and the game save is never damaged. The only loss is mod data, such as a mod's counters or settings for that save.
- To keep both in step, copy the `.fablex` files along with the saves.

`fablex doctor` warns when a save is newer than its co-save (check `cosave_sync`), which is how this usually shows up. The check needs the game's save folder: set `save_dir` under `[lifecycle]` in `FableExtMods/_config/fablex.toml` (see [Runtime config](/reference/runtime-config/)).

## Do achievements still work with FableExt?

FableExt does not touch Steam or the game's achievement code. It loads through a proxy DLL (`version.dll`) and only adds hooks that mods ask for. Some games turn achievements off by themselves when they detect changed files. **To confirm in Early Access.**

A mod can still make an achievement trivial (for example a cheat mod that gives you gold), but that is up to you.

## Are native mods as safe as Lua mods?

No, and this is the most important thing to know before you install a mod. FableExt uses three trust levels everywhere (`fablex doctor`, `fablex check`, and the MO2 plugin):

- **Sandboxed** (data mods, and Lua mods without `requires_ids`): data mods contain no code; sandboxed Lua mods only see FableExt's high-level API. They can't open files outside their own folder, run programs, load DLLs, use the network, or touch raw game memory.
- **Game memory access** (Lua mods that list IDs in `requires_ids`): files, programs, DLL loading and the network stay closed to them, just like sandboxed Lua mods, but they can hook game functions and read or write game memory through `fablex.addr`. A bug in one can crash the game or corrupt a save in memory.
- **Native** (DLLs in a mod's `plugins/` folder): runs with the same access as the game, which means anything your Windows account can do. FableExt can catch their crashes and blame the right mod, but it can't limit what they do.

Only install native mods (and mods with game memory access) from authors you trust, and check the virus scan on the mod's Nexus page. `fablex doctor` lists every installed native mod and every Lua mod with game memory access (check `native_mods`), so you can see what runs with extra access. To report a security problem in FableExt itself, see [`SECURITY.md`](https://github.com/fallenclocks/fable-ext/blob/main/SECURITY.md).

## What is in a crash report?

When the game crashes, FableExt writes `FableExtMods/_runtime/crash_reports/crash_report_<time>.zip`. Nothing is uploaded: the file stays on your PC until you choose to share it.

By default, the DLL-only player runtime uses `fablex_core.dll`'s **built-in in-process crash reporter**, which writes the text and JSON diagnostics below **without** a `crash.dmp` memory dump. If you install the optional **Diagnostics & Crash Watcher** add-on (`fablex-crashwatch.exe`), crash reports automatically upgrade to include `crash.dmp` and causal/boot snapshots.

| File | What it holds |
| :--- | :--- |
| `SUMMARY.txt` | Plain-English summary: blamed mod, fault reason, faulting `module+0xOFFSET` and stack trace (in-process) or ranked causal suspects (out-of-process), and recent log lines. |
| `crash.dmp` *(optional Crash Watcher only)* | A Windows minidump: the call stacks and registers of the game's threads, the list of loaded DLLs with their full paths, and the memory of those stacks. |
| `attribution.json` | Which mod was running when the game crashed, the error code, and whether capture was `in_process` or out-of-process. |
| `causal.json` *(optional Crash Watcher only)* | The error, the DLL it happened in, and which mods (if any) had just been called, most likely first. |
| `last_boot.json`, `proxy_boot.txt` *(optional Crash Watcher only)* | How the last game start went: FableExt version, game build, which mods loaded or were turned off, and whether `version.dll` could load FableExt. |
| `load_order.json`, `mod_graph.json` | Your installed mods, their versions and dependencies. |
| `domains.json` | Which game features were available. |
| `environment.json` | Game build, FableExt version and commit, ABI version, whether the overlay and recon were on, and the path of your `FableExtMods` folder. |
| `recent_logs.jsonl` | The last FableExt log lines before the crash. |

Things to know before you share one:

- **Paths can show your Windows user name**, for example `C:\Users\<name>\...` in the mods folder path (`environment.json`) or log lines (built-in in-process stack traces strip DLL paths to basenames only).
- **If `crash.dmp` is present (optional Crash Watcher), it contains bits of the game's memory.** It can include whatever the game had in memory, such as your character's name or text on screen.
- Built-in in-process crash zips have no `crash.dmp` and can be shared directly. If your zip includes `crash.dmp`, delete `crash.dmp` before posting it publicly — the other files still say which mod crashed, which is enough for most reports.

Share crash reports with the mod's author or in a FableExt issue. Don't post `crash.dmp` publicly unless you are fine with the above.
