---
title: In-game self-test
description: How FableExt checks every capability inside a real DX12 game with one double-click, and how to read the report.
---

The self-test checks FableExt inside a real game: boot, the per-frame tick from `Present`, mod isolation, the address library and hooks, co-saves, hot reload, native plugins and crash dumps. Until Fable's Early Access build is out, it runs in **Cyberpunk 2077** (DX12, single player, no anti-cheat) as a stand-in. Nothing from the game leaves the PC.

## Pieces

| Piece | Where | What it does |
| :--- | :--- | :--- |
| Runner | `fablex-stage/src/selftest.rs` | Runs inside the shipped `fablex_core.dll`, driven by the runtime tick. Turned on only by `[selftest] enabled = true` in `_config/fablex.toml`. |
| Test mods | `tests/selftest/mods/` | A Lua mod, a native Tier 3 plugin, a mod that requires a missing address-library ID, and a deliberately broken mod. They report on the `fablex.selftest.result` event topic. |
| Stand-in ID table | `fablex addrlib standin-table` | Made on the tester's PC from the game EXE: the entry point as one stored-offset ID and one signature-only ID, plus a function that only returns 1 for the Lua call check. When the EXE loads a DLL of the game at start-up, the same two IDs for that DLL's entry point. Never committed. |
| Orchestrator | `scripts/selftest/selftest.ps1` | Checks the PC, installs a scratch copy next to the game EXE, launches, watches, closes, retries once after a crash, removes everything and writes the report. |
| Game profiles | `scripts/selftest/games/<game>.psd1` | Everything game-specific: EXE path, Steam app ID, launch arguments, other mod tools to refuse, the Game Pass package, crash reporter behavior and watchdog timeouts. `cyberpunk` is confirmed; `fable` holds `TODO` values for day one (see the [Fable day-one checklist](/architecture/fable-day-one/)); `rdr2` and `fh6` are the other Sledgehammer gate games, with `TODO` values for their first run. `tests/selftest/profiles.ps1` checks them in CI. |
| Screen check | `scripts/selftest/screen-check.cs` | Looks for the overlay in a picture of the game window. The picture stays in memory and is never saved. |
| Input | `scripts/selftest/input-driver.cs` | Presses keys, moves the mouse and resizes the game window for the overlay check. |
| Bundle | `Self-test bundle` workflow | Builds the binaries and test mods into a downloadable zip after running the same self-test in the WARP dummy DX12 host. Runs on every push to `main`, on manual runs, and on pull requests that change an in-game test path (`.github/ingame-test/required-paths.txt`) or the bundle's own scripts and test mods; other pull requests skip it. |

## Results format

The runner appends JSON lines to `FableExtMods/_runtime/selftest/results.jsonl` and flushes each one. Every line carries a random ID for the run (the nonce), and lines from an older run are ignored.

```json nocheck
{"type":"run_start","nonce":"…","scenario":"full","cases":["boot.stage0","…"]}
{"type":"case","nonce":"…","id":"boot.stage0","status":"started","frame":0}
{"type":"case","nonce":"…","id":"boot.stage0","status":"PASS","detail":"exe=Cyberpunk2077.exe, proxy boot path=iat","frame":0}
{"type":"heartbeat","nonce":"…","frame":120,"presented":121,"t_ms":2041}
{"type":"done","nonce":"…","frame":2400,"counts":{"PASS":30,"SKIP":2,"FAIL":3}}
```

* A case is marked `started` only when the runner begins work on it, so if the game dies the last started case without a result names what was running.
* World-dependent cases wait for `on_world_ready`, otherwise they `SKIP` with "world not loaded". The stand-in has no real world hook yet, so `dev.world_ready_after_frames` fires it.
* `world.hook` checks where world-ready came from. It is `PASS` when the `game.world_loaded` lifecycle hook fired it, `FAIL` when the hook is installed but the frame-count fallback fired first, and `SKIP` when the ID table has no `game.world_loaded` for this build. The self-test always makes its own stand-in table without that ID, so this case is `SKIP` in every game. The [gameplay tests](/architecture/gameplay-tests/) use the real table and start only when the hook fires.
* `explorer.index` builds the Game Object Explorer's type index from the game's own RTTI in the background: `PASS` with the type and ID counts once it is done and a read of the game's image header through checked memory works, `SKIP` when the game has no MSVC RTTI, `FAIL` on an indexing or memory error. Nothing is written to game memory.
* `integrity.inline_hook` patches one function of the EXE with a hook that only calls the original, then watches the patched bytes for 300 frames. `integrity.vtable_hook` does the same with one vtable entry and changes no code. Both `PASS` when the game keeps running, and the detail answers the question they exist for: `no reads seen`, or `reads seen from` the place that read the code. A game that reads its own code may react to hooks later than the test runs. The watch uses a hardware breakpoint in each thread, so it can't see reads from the Windows kernel or another process. If the game closes, the case that was running is the last one marked `started`. `integrity.vtable_hook` skips when the EXE has no MSVC RTTI, `integrity.inline_hook` when `[safety] block_game_hooks` is on.
* `frame.cost` runs last. It measures FableExt's own time per frame for 180 frames with the test mods and 180 frames with all mods paused, and fails when the median with mods is above 2 ms. The time between frames is in the detail for comparison only.
* Each layer (runtime, Lua, native) has a **canary** that must `FAIL`. The report shows a failed canary as "OK (canary)". If a canary passes, the test harness itself is broken.
* A planned case with no result for the run's nonce counts as `FAIL`. The game's exit code is ignored.
* `addr.dll_offset` and `addr.dll_signature` look up two IDs in a DLL of the game. The script picks a DLL that the EXE imports and that is in the game folder. They `SKIP` when there is none.
* With `-Save`, the `full` scenario also checks that the game's own log says the save is loaded (`save.loaded`) and that the game then goes on for 20 seconds with all test mods (`save.keeps_running`). The profile names the log and the text (`SaveLoadedLog`, `SaveLoadedPattern`); without them both checks are left out with a `SKIP`. The cases inside the game do not wait for the save.
* `save.files_unchanged` compares the save folder with the copy made before the run. `MANUAL` means that the game changed or removed files, for example with an autosave.
* `domains.contract` reports `SKIP` while the gameplay domains are mock-backed, so an in-game run never passes against mock state.

## Scenarios

| Scenario | What changes | Passes when |
| :--- | :--- | :--- |
| `full` | Everything automated. While the game runs, the script also talks to it with [`fablex live`](/reference/cli/): status, Lua, a watched value and a reload (`live.*`). `[dev] live_link` is on in this scenario and in `crash` only. | Every case passes, canaries fail. |
| `late-boot` | `FABLEX_PROXY_FORCE_FALLBACK=1` or the file `FableExtMods/_selftest/force_fallback` (used because the game is started through Steam): the proxy skips its import hooks and boots from its fallback thread, after the game may already have made its swapchain. | Same as `full`, and Stage 0 reports `proxy boot path=fallback-thread`. |
| `crash` | The native test plugin raises an access violation on its 30th tick (`fault_on_tick = true` in its config). | The game dies (or, in an engine that catches the crash and exits with its own code, such as Unreal, closes itself after a crash report that blames the test plugin), a `crash_report_*.zip` with all seven files and a non-empty `crash.dmp` is written, and it blames `fablex_selftest_native`. The script then starts the game once more with the same files. FableExt must leave the test plugin out (`crash.plugin_left_out`, `FX-W432`) and the game must reach frame 300 (`crash.restart_runs`). |
| `overlay` | Overlay on; the runner shows a small panel with a frame counter. The automated launch also runs the console cases: `console.window` (window registered, game window hooked), `console.lua` (`return 6*7` typed into the console prints `42`) and `console.capture` (the runner opens the console, checks keyboard and mouse are captured while it draws, closes it and checks input is released), and `native.input` (the native test plugin keeps the keyboard from the game for a moment and gives it back). While the game is still running, the script looks for the test panel in a picture of the game window (`overlay.on_screen`), takes 40 more in a row (`overlay.steady`), and minimises and restores the game (`overlay.after_minimise`). These `SKIP` when Windows gives no picture, which exclusive fullscreen can cause. After that the script uses the overlay like a player. It opens the F10 menu and the console, types, scrolls, changes the size of the window, and lets go of the right mouse button outside it. FableExt writes what arrived to `_runtime/selftest/overlay.json` about ten times a second, including how much input the game could see. In a game whose profile names its settings file (`SettingsFile` and `SwitchedSettings`, so far only Cyberpunk 2077) the script then starts the game three more times, with frame generation, upscaling and HDR on, and looks at the overlay and the console again. The tester's own settings wait in `%LOCALAPPDATA%\FableExt\selftest-settings` and are put back at the end, or at the start of the next run when one was cut off. Last, the script asks about whatever no check settled (not with `-NoQuestions`). | The automatic checks pass and the tester answers yes. In the other scenarios the overlay is off and the console cases and `native.input` `SKIP`. |
| `gamepass` | Runs alone. Finds the Microsoft Store / Game Pass install from the profile's package pattern or `<drive>:\XboxGames\<folder>\Content` (or `-GameDir`), and starts it through the Xbox app when the package is known. | `FX-E502` is logged and the runtime stays off. |
| `gameplay` | Loads the [gameplay test mods](/architecture/gameplay-tests/) instead of the self-test mods. Run on its own with `Run-GameplayTests*.cmd`. | Nothing fails or is unstable, and nothing stopped working since the last good run in that game. |

## Safety rules the orchestrator enforces

* Profiles with `RequireFirewallBlock` (Forza Horizon 6) are offline only. The run stops unless Windows Firewall is on for every active network profile and an enabled outbound `Block` rule covers the game EXE (and each `FirewallBlockAlso` path) for all protocols, addresses and interfaces on those profiles. A firewall it cannot read counts as no rule. There is no override, and `-KeepInstalled` is refused for these games so the proxy never stays behind for an online launch. FH6's anti-cheat is not one the runtime's safety gate recognises, so the firewall rule is the gate there.
* `SettingsChecks` in a profile stop the run when a game setting the test depends on is wrong (RDR2: the Graphics API must be DirectX 12, read from `system.xml`). A missing settings file is a warning.
* `RefuseScenarios` in a profile stops a scenario that does not apply (`gamepass` on RDR2, which has no Store copy on PC, and on FH6, where it is not worth the account risk).
* Steam must be running (override: `-SkipOfflineCheck`). Offline mode is read from `loginusers.vdf`; that file can lag behind the client, so an unconfirmed offline state is a warning, not a stop.
* No other mod framework may be installed in the game folder (Cyber Engine Tweaks, RED4ext, ReShade, redscript, archive mods): they hook DX12 or the loader and make results meaningless (override: `-AllowOtherMods`).
* It never overwrites a `version.dll` or `FableExtMods` folder it did not create, and removes its own files when the run ends (`-KeepInstalled` keeps them).
* It closes the game with `WM_CLOSE` and kills only the process it launched.
* Results, logs, crash dumps and the stand-in table stay under `local/selftest/` on the PC. `summary.txt` holds only case IDs, statuses, counts and short reasons, with paths removed, so it is safe to paste into an issue.

## Checks per game

The self-test and the overlay check run in Cyberpunk 2077 before release, then in Fable from Early Access. Red Dead Redemption 2 and Forza Horizon 6 have profiles too, but the release does not wait for them. Every case runs in every game, but the expected results differ. "Expected PASS" for RDR2 and FH6 is what the case should do there. Nobody has seen that result yet.

| Checks | Cyberpunk 2077 | RDR2 | FH6 | Fable |
| :--- | :--- | :--- | :--- | :--- |
| `setup.recon_imports_version_dll` | PASS | PASS or SKIP (backlot's `version.dll` proxy loads in RDR2) | PASS or SKIP | PASS or SKIP |
| `boot.stage0`, `boot.build_identity`, `boot.broken_mod_isolated` | PASS | Expected PASS | Expected PASS | Expected PASS |
| `boot.safety_armed` | PASS | Expected PASS (Story Mode; the gate does not know Rockstar's online anti-cheat, so the run stays offline) | Arms, because the gate does not recognise Playground's anti-cheat. The firewall rule is the real gate | Expected PASS |
| `addr.dll_*` | PASS, or SKIP if the EXE imports no DLL from the game folder | Same | Same | Same |
| Other `addr.*`, `lua.addr`, `native.resolve_unknown`, `native.resolve_id` | PASS | Expected PASS (stand-in table made from the EXE) | Expected PASS (stand-in table) | Expected PASS (stand-in table) |
| `lua.addr_call`, `lua.hook_threads` | PASS, or SKIP if the EXE has no function that only returns 1 | Same | Same | Same |
| `native.hook_roundtrip`, `native.hook_outside_exe_refused` | PASS | Expected PASS. Risk: RDR2's code protection may notice a hook on its entry point | Expected PASS. Risk: FH6's anti-tamper may notice it | Expected PASS |
| `frame.*` | PASS | Expected PASS on DirectX 12 only (the profile refuses Vulkan) | Expected PASS | Expected PASS |
| `integrity.*` | PASS (vtable case: or SKIP without RTTI) | Expected PASS. The detail shows whether the game reads its own code | Same as RDR2 | The first thing to read on release day |
| `mods.*`, `hotreload.lua`, `lua.*` (but `lua.addr`), `native.handshake`, `native.build_info`, `native.tick`, `native.own_lua`, canaries | PASS (canaries FAIL) | Expected PASS | Expected PASS | Expected PASS |
| `console.*`, `native.input` | SKIP outside the overlay scenario, PASS in it | Same | Same | Same |
| `explorer.index` | PASS | PASS, or SKIP if the EXE has no MSVC RTTI | Expected PASS (ForzaTech has RTTI) | Expected PASS |
| `world.ready`, `lua.world_ready`, `cosave.disk_roundtrip` | PASS (frame-count stand-in) | Expected PASS (frame-count stand-in) | Expected PASS (frame-count stand-in) | Expected PASS (frame-count stand-in) |
| `world.hook` | SKIP (no `game.world_loaded` ID) | SKIP | SKIP | SKIP (stand-in table) |
| `domains.contract` | SKIP (mock-backed domains) | SKIP | SKIP | SKIP until the Fable bridge is real |
| `late_boot.fallback_thread` | PASS | Expected PASS (the switch is a file, so the Rockstar launcher does not drop it) | Expected PASS | Expected PASS |
| `live.*`, `crash.plugin_left_out`, `crash.restart_runs` | Expected PASS | Expected PASS | Expected PASS | Expected PASS |
| `crash.*` | PASS (`CrashMayHang`) | Expected PASS (`CrashMayHang` until confirmed) | Expected PASS (`CrashMayHang` until confirmed) | Expected PASS |
| `overlay.*` with frame generation on, `console.fg_on` | Automatic | SKIP: RDR2 has no frame generation | Asked | Asked |
| `display.hdr`, `display.upscaling` | Automatic. HDR is asked when the script can't judge the picture | Asked | Asked | Asked |
| `overlay.on_screen`, `overlay.steady`, `overlay.after_minimise` | Expected PASS | Expected PASS | Expected PASS | Expected PASS |
| `close.event` | PASS, also in the overlay check, or SKIP if the game does not close by itself when asked | Same | Same | Same |
| `notice.mods_off`, `menu.f10`, `input.button_outside` | Asked. The last one needs a second monitor | Same | Same | Same |
| `overlay.visible_fg_off`, `overlay.no_flicker_fg_off`, `display.minimise`, `display.resize`, `notice.mods_off`, `menu.f10`, `input.button_outside`, `console.opens`, `console.typing`, `console.history`, `console.mouse`, `console.closes` | Asked only when the automatic check did not pass | Same | Same | Same |
| `gamepass.*` | Run on its own when owned on Game Pass | Refused (no Store copy) | Refused (account risk) | Run on its own |

A run passes when every case is PASS, a canary FAILs, or the case is SKIP for a reason listed above.

## Running it

In short: download the `fable-ext-selftest-win64` artifact from the **Self-test bundle** workflow run, unblock and extract the zip, switch Steam to offline mode, make sure the game folder has no other mods, and double-click `Run-SelfTest.cmd`. `README.txt` in the bundle has the details.

Pick the game with `-Game`, or use its own file: `Run-SelfTest.cmd` is Cyberpunk 2077, `Run-SelfTest-RDR2.cmd` is RDR2, `Run-SelfTest-FH6.cmd` is Forza Horizon 6 and `Run-SelfTest-Fable.cmd` is Fable. A profile that still has `TODO` values lists them before the run starts. If its `ExeRel` is unknown, the script tries the profile's candidates, then the only game-like EXE in the install folder, and otherwise asks for `-ExeRel`.
