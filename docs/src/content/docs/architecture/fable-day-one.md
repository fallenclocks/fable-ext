---
title: Fable day-one checklist
description: What to prepare before Fable's Early Access (Feb 18, 2027), the profile values to fill in, and tick boxes for the day.
---

Fable's Early Access starts **Feb 18, 2027** (public release Feb 23). The self-test, the address library pipeline and the recon tools are built and have been run on Cyberpunk 2077, our stand-in. On day one we point them at Fable: confirm a few values, run the scripts, and commit what we learned.

**On the day, follow the [Release-day runbook](/architecture/release-day-runbook/) from top to bottom.** This page has the setup before the day, tick boxes with the same step numbers, and the details that the runbook links to. Rehearse with [the drill](/architecture/release-day-runbook/#the-drill) first.

Nothing from the game goes into the repository or into CI output: no EXE, no game files, no dumps, no logs with paths. Only ID names, offsets, short signatures and the profile values below.

## Before Feb 18

- [ ] **Preload** the game on the test PC (Steam).
- [ ] **Register the self-hosted runner** for address library regeneration on that PC: repository Settings > Actions > Runners > New self-hosted runner (Windows x64), with the labels `self-hosted`, `windows` and `fable-game`. The runner needs PowerShell 7 and a Rust toolchain (`cargo build --release -p fablex-cli` runs on it). Run it as a normal user, not as a service account with access to other data.
- [ ] Set the **runner's environment** (on the PC, never in the repository): `FABLE_GAME_DIR` = the install folder, for example `D:\SteamLibrary\steamapps\common\Fable`; `FABLE_EXE_NAME` is set on day one.
- [ ] Set the **repository variable** `FABLE_STEAM_APP_ID` = `2769570` (Settings > Secrets and variables > Actions > Variables).
- [ ] Set the **`ADDRLIB_PR_TOKEN` secret** (fine-grained token with contents and pull-request write on this repository), so CI runs on the regeneration pull requests.
- [ ] **Confirm the runtime** at the Sledgehammer go or no-go (#237, Jan 25). `[core] runtime` defaults to `sledgehammer`; on no-go, set the default back to `fablex` and ship `fablex-proxy`. The day-one self-test runs on the default; the `*-OwnRuntime.cmd` files (`-Runtime fablex`) run it on FableExt's own.
- [ ] Do the [release dry run](/architecture/release-day-runbook/#release-dry-run-by-feb-10) (#67) and the [drill](/architecture/release-day-runbook/#the-drill) (#140) by Feb 10, and the drill again in the week before release.
- [ ] Run the clean-room ForzaTech Day-1 + Day-2 rehearsal suite: `cargo test --locked -p fablex-cli --test day1_rehearsal`. It checks `sledgehammer.toml`, `engine-packs/forzatech.json`, `run-directions/fable.json`, `fablex recon`, empty-baseline `fablex sync-preview --field-specs`, and Build v1 -> v2 patch holds (`min_reader = 2`).
- [ ] Download the newest **self-test bundle** (`fable-ext-selftest-win64.zip` from [selftest-latest](https://github.com/fallenclocks/fable-ext/releases/tag/selftest-latest)) and extract it, as in `README.txt`. Download the newest release candidate's `win64-runtime.zip` too.

## On Feb 18

The numbers are the runbook's step numbers. Each link opens the full instructions.

- [ ] **1.** [Install and play once](/architecture/release-day-runbook/#step-1-t0-install-and-play-once), unmodded, until the first save exists. Note a separate launcher, intro videos, an Xbox or Microsoft sign-in and a shader compile screen, the time to the main menu on the first and second launch, where the saves are, and whether the game has its own crash reporter.
- [ ] **2.** [Inspect the game without starting it](/architecture/release-day-runbook/#step-2-t20-min-inspect-the-game-without-starting-it). Look for an anti-cheat and a packed EXE before anything is loaded into the game.
- [ ] **3.** [Run the self-test](/architecture/release-day-runbook/#step-3-run-the-self-test). Read the `integrity.*` results first.
- [ ] **4.** [Install by hand and look at the files the game opens](/architecture/release-day-runbook/#step-4-install-by-hand-and-look-at-the-files-the-game-opens). Then [fill in the profile](#fill-in-the-fable-profile).
- [ ] **Try the short way first:** [one request to an AI assistant](/architecture/release-day-runbook/#the-short-way-from-the-folder-to-a-candidate-table) can bring most of steps 5 to 7. Have a checkout of Sledgehammer next to this one, with both built.
- [ ] **5.** [Pick the lifecycle functions](/architecture/release-day-runbook/#step-5-t1-h-pick-the-lifecycle-functions): `game.world_loaded`, `game.save_game`, `game.load_game`. Set `success_return` if the save function's return value says whether the save worked.
- [ ] **6.** [Pick the update function](/architecture/release-day-runbook/#step-6-pick-the-update-function), `game.update` (optional).
- [ ] **7.** [Map health and gold](/architecture/release-day-runbook/#step-7-map-health-and-gold). The table cannot be published without them.
- [ ] **8.** [Try the table by hand](/architecture/release-day-runbook/#step-8-try-the-table-by-hand): save, load, `FX-I060` for each function and no `FX-W060`.
- [ ] **9.** [Change one of the game's data files](/architecture/release-day-runbook/#step-9-change-one-of-the-games-data-files) with a mod, and see the new value in the game.
- [ ] **10.** [Overlay check and gameplay tests](/architecture/release-day-runbook/#step-10-overlay-check-and-gameplay-tests). The canary report says `live` and `passed`.
- [ ] **11.** [Merge the ID table](/architecture/release-day-runbook/#step-11-merge-the-id-table) with its canary report, evidence and profile values.
- [ ] **12.** [Tag and publish](/architecture/release-day-runbook/#step-12-tag-and-publish).
- [ ] **13.** [After publishing](/architecture/release-day-runbook/#step-13-after-publishing): save the baseline EXE and [commit what was learned](#commit-what-was-learned).

## Fill in the Fable profile

Edit `games\fable.psd1` in the extracted bundle for today's runs, and `scripts/selftest/games/fable.psd1` in the repository for the pull request in runbook step 11. Every value marked `TODO` is one of these:

| Key | What to put there | How to find it |
| :--- | :--- | :--- |
| `ExeRel` | Path of the game EXE inside the install folder, for example `Fable.exe` | The install folder. The script also guesses it and prints what it used. |
| `Args` | Arguments that skip a launcher, intro videos or a splash screen | Runbook step 1; community launch options once they exist. Leave `@()` if none. |
| `SaveArg` | A launch argument that loads a save, with `{0}` for the name | Leave `''` if there is none; `-Save` is then refused. |
| `SaveHint` | Where saves live | Runbook step 1. |
| `SaveDir` | The same folder as a full path (`{Documents}`, `{LocalAppData}` and `%VARS%` expand) | Runbook step 1. The [gameplay tests](/architecture/gameplay-tests/) copy it before a check may change a save. |
| `BenchFile` | A small loose file the game opens after its first frame, relative to the install folder | The `CreateFileW open` lines of `recon.log`, runbook step 4. If the game has none, leave it `TODO` and fill in `BenchArchive`. |
| `BenchArchive` | Only without a loose file: the smallest archive the game opens after its first frame, relative to the install folder | The archive names in the `open` and `OpenFile` lines of `recon.log`, runbook step 4. It is used only while `BenchFile` is `TODO` or empty. |
| `OtherModFiles`, `OtherModFilesNextToExe` | Files other Fable mod tools drop into the game | Add them as the first mods appear. The generic proxy DLLs and ReShade are already listed. |
| `StorePackagePattern`, `StoreExeRel` | The Game Pass package and its EXE | `Get-AppxPackage \| Where-Object Name -like '*Fable*'` on a PC with the Game Pass copy. Only needed for the `gamepass` scenario. |
| `CrashMayHang` | `$true` if the game's crash reporter freezes the process after a crash | The `crash` scenario of the self-test shows it: `crash.game_died` reports `outcome: hang`. |
| `Timeouts` | Watchdog limits | Set from the timings in runbook step 1 with a wide margin. The first-launch shader compile is the long one. |
| `FrameGenSetting` | Where frame generation is switched | The graphics settings menu. |

Remove each line from `Todo` once its value is confirmed. The self-test lists what is left every time it starts, so nobody mistakes a guess for a confirmed value.

The Steam app ID (`2769570`) is already confirmed from the store page.

## Game Pass copy (optional)

Only with access to the PC Game Pass / Microsoft Store copy. FableExt must refuse to run there.

- [ ] `.\Run-SelfTest-Fable.cmd -Scenario gamepass` finds the copy under `<drive>:\XboxGames\Fable\Content` (or pass `-GameDir`). It passes when `FX-E502` is logged and the runtime stays off.
- [ ] Note the package name for `StorePackagePattern`, so later runs start it through the Xbox app.

## Commit what was learned

- [ ] The confirmed `games/fable.psd1` values, with an emptier `Todo` list, went in with the ID table.
- [ ] Update the test game in `CONTRIBUTING.md` and the [In-game self-test](/architecture/in-game-self-test/) page once Fable replaces Cyberpunk 2077, and make `fable` the default `-Game` in `Run-SelfTest.cmd`.
- [ ] File issues for anything that failed, with the redacted `summary.txt`. Attach the newest `local\selftest` folder only if it is needed, and only for people you trust.
- [ ] Write the screens and keys seen today into `run-directions/fable.json` (its README lists the steps), so an AI model can run the discovery sessions with Sledgehammer's session tools.
- [ ] Set `FABLE_EXE_NAME` on the runner to the confirmed `ExeRel`, and restart the runner. From the first game update on, the **Address library regeneration** workflow (Actions > Address library regeneration > Run workflow on `main`) then opens the pull request for the new build. IDs it reports as **broken** need a new signature; until then, mods that need them are disabled with `FX-E304`, which is the designed behavior.

## Never commit

- The game EXE, any game file, or anything extracted from one beyond ID names, offsets and short signatures.
- Crash dumps, `local/selftest/` folders, runtime logs, the stand-in ID table.
- Paths or account names from the test PC.

The *Dependency Licenses & Repo Content Guard* CI job and the self-test bundle guard fail if game files or self-test output are committed.
