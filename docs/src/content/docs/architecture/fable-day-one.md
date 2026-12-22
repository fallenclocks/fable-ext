---
title: Fable Day-One Checklist
description: What to prepare before Fable's Early Access (Feb 18, 2027), and what to fill in and run on the day, in order.
---

Fable's Early Access starts **Feb 18, 2027** (public release Feb 23). The self-test, the address library pipeline and the recon tools are already built and proven on the Cyberpunk 2077 stand-in. Day one is about pointing them at Fable: confirm a handful of values, run the scripts, and commit what was learned.

For the order and timing of the day, and the one-command recon script that runs most of these steps, see the [Release-Day Runbook](/architecture/release-day-runbook/). Rehearse it first with the drill described there.

Nothing from the game goes into the repository or into CI output: no EXE, no game files, no dumps, no logs with paths. Only ID names, offsets, short signatures and the profile values below.

## Before Feb 18

- [ ] **Preload** the game on the test PC (Steam).
- [ ] **Register the self-hosted runner** for address library regeneration on that PC: repository Settings > Actions > Runners > New self-hosted runner (Windows x64), with the labels `self-hosted`, `windows` and `fable-game`. The runner needs PowerShell 7 and a Rust toolchain (`cargo build --release -p fablex-cli` runs on it). Run it as a normal user, not as a service account with access to other data.
- [ ] Set the **runner's environment** (on the PC, never in the repository): `FABLE_GAME_DIR` = the install folder, for example `D:\SteamLibrary\steamapps\common\Fable`; `FABLE_EXE_NAME` is set on day one.
- [ ] Set the **repository variable** `FABLE_STEAM_APP_ID` = `2769570` (Settings > Secrets and variables > Actions > Variables).
- [ ] Set the **`ADDRLIB_PR_TOKEN` secret** (fine-grained token with contents and pull-request write on this repository), so CI runs on the regeneration pull requests.
- [ ] **Confirm the runtime** at the Sledgehammer go or no-go (#237, Jan 25). `[core] runtime` defaults to `sledgehammer`; on no-go, set the default back to `fablex` and ship `fablex-proxy`. The day-one self-test runs on the default; the `*-OwnRuntime.cmd` files (`-Runtime fablex`) run it on FableExt's own.
- [ ] Download the newest **self-test bundle** (`fable-ext-selftest-win64` from the latest *Self-test bundle* run on `main`) and extract it, as in `README.txt`.

## On Feb 18, in order

### 1. Play it once, unmodded

- [ ] Install or update, start the game normally through Steam and play until the first save exists.
- [ ] Note what happens on launch: a separate launcher, intro videos, an Xbox or Microsoft sign-in, a shader compile screen. Time how long it takes to reach the main menu, the first time and the second time.
- [ ] Note where the saves are, and whether the game shows its own crash reporter (you may only see this later).

### 2. Offline recon (reads the EXE on disk, runs nothing)

```powershell
.\bin\fablex.exe recon "<install folder>\<game exe>" --json
```

- [ ] `pe_imports` lists `version.dll`: the default proxy loads. If not, follow Decision Tree A in the [Day-1 Recon Triage Playbook](/architecture/day1-recon-playbook/) and use the `winhttp.dll` fallback.
- [ ] Note `dstorage.dll`, `sl.interposer.dll` (Streamline) and `steam_api64.dll` for the asset-loading and overlay follow-ups.

### 3. Fill in the Fable profile

Edit `scripts/selftest/games/fable.psd1` (in the extracted bundle for today's runs, and in the repository for the pull request in step 8). Every value marked `TODO` is one of these:

| Key | What to put there | How to find it |
| :--- | :--- | :--- |
| `ExeRel` | Path of the game EXE inside the install folder, for example `Fable.exe` | The folder in step 1. The script also guesses it and prints what it used. |
| `Args` | Arguments that skip a launcher, intro videos or a splash screen | Step 1; community launch options once they exist. Leave `@()` if none. |
| `SaveArg` | A launch argument that loads a save, with `{0}` for the name | Leave `''` if there is none; `-Save` is then refused. |
| `SaveHint` | Where saves live | Step 1. |
| `SaveDir` | The same folder as a full path (`{Documents}`, `{LocalAppData}` and `%VARS%` expand) | Step 1. The [gameplay tests](/architecture/gameplay-tests/) copy it before a check may change a save. |
| `BenchFile` | A small loose file the game opens after its first frame, relative to the install folder | The recon log's `CreateFileW open` lines. Leave `''` if the game has no loose files. |
| `OtherModFiles`, `OtherModFilesNextToExe` | Files other Fable mod tools drop into the game | Add them as the first mods appear. The generic proxy DLLs and ReShade are already listed. |
| `StorePackagePattern`, `StoreExeRel` | The Game Pass package and its EXE | `Get-AppxPackage \| Where-Object Name -like '*Fable*'` on a PC with the Game Pass copy. Only needed for the `gamepass` scenario. |
| `CrashMayHang` | `$true` if the game's crash reporter freezes the process after a crash | The `crash` scenario in step 5 shows it: `crash.game_died` reports `outcome: hang`. |
| `Timeouts` | Watchdog limits | Set from the timings in step 1 with a wide margin. The first-launch shader compile is the long one. |
| `FrameGenSetting` | Where frame generation is switched | The graphics settings menu. |

Remove each line from `Todo` once its value is confirmed. The self-test lists what is left every time it starts, so a guess is never mistaken for a confirmed value.

The Steam app ID (`2769570`) is already confirmed from the store page.

### 4. Address library IDs

- [ ] Pick the three lifecycle functions (`game.world_loaded`, `game.save_game`, `game.load_game`) from the recon's `candidates.md` and write them into a candidate table with `fablex addrlib find --emit-id`, as in the [Release-Day Runbook](/architecture/release-day-runbook/#t1-h-pick-the-lifecycle-functions-30-to-90-min-the-one-manual-step), or run Sledgehammer's two-stage `package-sync-v1` flow (`sledgehammer-discover goals sync-preview` -> `goals sync-apply`, which validates `data/addrlib/fablex-ids.json` through `fablex sync-preview --field-specs` and commits onto a fresh local branch without touching `main`). Confirm them in game (`world.hook` passes), then merge into `data/addrlib/fablex-ids.json` in a pull request.
- [ ] Before launch day, verify the clean-room ForzaTech Day-1 + Day-2 rehearsal fixture suite passes locally (`cargo test --locked -p fablex-cli --test day1_rehearsal`): it checks `sledgehammer.toml`, `engine-packs/forzatech.json`, `run-directions/fable.json`, `fablex recon`, empty-baseline `fablex sync-preview --field-specs`, and Build v1 -> v2 patch holds (`min_reader = 2`).
- [ ] For `game.save_game`, set `success_return` if its return value says whether the save worked, so a failed save never overwrites a good co-save. Find `game.update` too, so mods tick on the thread that updates the game.
- [ ] Run `fablex addrlib validate <candidate table> --exe "<game exe>"` before using the table: it refuses a function ID that lands inside a function.
- [ ] Set `FABLE_EXE_NAME` on the runner to the `ExeRel` from step 3, and restart the runner so it picks it up.
- [ ] Run the **Address library regeneration** workflow (Actions > Address library regeneration > Run workflow on `main`). The `regen` job runs on the PC, reads the Steam build ID from `appmanifest_2769570.acf` and the EXE in place, and opens a pull request that changes only `data/addrlib/fablex-ids.json`.
- [ ] Run the [gameplay tests](/architecture/gameplay-tests/) with the table (`Run-GameplayTests-Fable.cmd -ThrowawaySave -IdTable <table>`). They write the live canary.
- [ ] Add [reviewed evidence and a live canary for each supported build](/reference/address-library/#review-every-supported-build) to the pull request.
- [ ] Review that pull request. IDs reported as **broken** need a new signature before anything that uses them works; until then, mods that need them are disabled with `FX-E304`, which is the designed behavior.
- [ ] After every game update: run the workflow again (or enable its schedule once the runner is stable).

The self-test itself does not need this table: it makes a stand-in table from the EXE on the PC, which never leaves it.

### 5. Self-test in Fable

- [ ] Steam offline, no other mods, HDR, frame generation and dynamic resolution off (as in `README.txt`).
- [ ] Double-click **`Run-SelfTest-Fable.cmd`**. It runs `full`, `late-boot` and `crash`, closes the game itself and opens the report.
- [ ] If it could not pick the game EXE, run `.\selftest.ps1 -Game fable -ExeRel "<exe>"` from PowerShell in the bundle folder.
- [ ] Paste the copied pull request comment (summary and `ingame-report.json`) into the tracking issue, or on the pull request from step 8. Attach the newest `local\selftest` folder only if something failed, and only to people you trust.

**Read the `integrity.*` results first.** If either says `reads seen from`, or the game closes during one, Fable checks its own code. Then prefer data changes over hooks, and if the game closes, ship the hotfix with `[safety] block_game_hooks = true` in the instructions.

Expected on day one: `domains.contract` skips (the gameplay domains are still mock-backed). Until the lifecycle IDs from step 4 are in the table, `world.hook` skips and world-dependent cases rely on `dev.world_ready_after_frames`; once they are, `world.hook` must pass.

### 6. Overlay check (needs you watching)

- [ ] Double-click **`Run-OverlayCheck-Fable.cmd`** and answer the questions, with frame generation off and then on.

### 7. Game Pass copy (optional)

Only with access to the PC Game Pass / Microsoft Store copy. FableExt must refuse to run there.

- [ ] `.\selftest.ps1 -Game fable -Scenario gamepass` finds the copy under `<drive>:\XboxGames\Fable\Content` (or pass `-GameDir`). It passes when `FX-E502` is logged and the runtime stays off.
- [ ] Note the package name for `StorePackagePattern`, so later runs start it through the Xbox app.

### 8. Commit what was learned

- [ ] One pull request with the confirmed `games/fable.psd1` values (and an emptier `Todo` list), plus the in-game report from step 5 as a comment.
- [ ] Update the test game in `CONTRIBUTING.md` and the [In-Game Self-Test](/architecture/in-game-self-test/) page once Fable replaces Cyberpunk 2077, and make `fable` the default `-Game` in `Run-SelfTest.cmd`.
- [ ] File issues for anything that failed, with the redacted `summary.txt`.
- [ ] Write the screens and keys seen in step 1 into `run-directions/fable.json` (its README lists the steps), so an AI model can run the discovery sessions with Sledgehammer's session tools.

## Never commit

- The game EXE, any game file, or anything extracted from one beyond ID names, offsets and short signatures.
- Crash dumps, `local/selftest/` folders, runtime logs, the stand-in ID table.
- Paths or account names from the test PC.

The *Dependency Licenses & Repo Content Guard* CI job and the self-test bundle guard fail if game files or self-test output are committed.
