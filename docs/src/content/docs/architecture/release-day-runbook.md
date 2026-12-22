---
title: Release-Day Runbook
description: The Fable Early Access day as a sequence of timed steps, from the unlock to a published ID table, and the Cyberpunk 2077 drill that rehearses it.
---

Fable's Early Access unlocks on **Feb 18, 2027**. This page turns that day into steps that are already scripted and rehearsed, so the first hours go to the few decisions only a person can make: which function is the save function, and whether the results look right.

It builds on the [Fable Day-One Checklist](/architecture/fable-day-one/) (what to prepare and which profile values to fill in) and the [Day-1 Recon Triage Playbook](/architecture/day1-recon-playbook/) (how to read the recon results). This page is the order to do things in, and how long each should take.

Nothing from the game goes into the repository, an issue or CI output, apart from ID names, offsets, short signatures and the summary the recon script marks as safe to paste.

## The tools

| Tool | What it does | Runs the game? |
| :-- | :-- | :-- |
| `Run-Recon-Fable.cmd` (`recon.ps1`) | Steps 1 to 6 below in one go, with a timer on each, and writes `recon-summary.md` | Only in its last step (the self-test) |
| `fablex recon <exe>` | EXE import table: which proxy DLL loads, DirectStorage, Streamline | No |
| `fablex recon <install> --assets` | Install survey: archives, compression and encryption, a parsed sample of `.modelbin` meshes, middleware DLLs, anti-cheat files | No |
| `fablex addrlib find` | Finds candidate functions by string, RVA or RTTI class, and proposes signatures that are checked to resolve back to them | No |
| `fablex addrlib validate --exe` | Checks recorded offsets against the EXE. Rejects mid-function addresses but allows functions without unwind entries | No |
| `fablex addrlib readiness` | Checks all three lifecycle functions against this exact build and optionally verifies its canary | No |
| `fablex addrlib regen` | Records each ID's offset for this build and reports broken IDs | No |
| `fablex run tests/canary-mod --canary-out` | Rehearses the canary in the mock game only | No |
| `Run-SelfTest-Fable.cmd` | The in-game self-test, including the `world.hook` case | Yes |

All of them are in the self-test bundle (`fable-ext-selftest-win64`, from the latest *Self-test bundle* run on `main`).

## Before the day

- Everything under *Before Feb 18* in the [Day-One Checklist](/architecture/fable-day-one/), including the self-hosted runner.
- **Run the drill** (below) at least once on the newest bundle, and once more in the week before release. Note the times.
- Preload Fable. Download the newest bundle the evening before and extract it.

## Release dry run (by Feb 10)

The release workflow is rehearsed end to end before the day, so Feb 18 only adds the ID table and the tag. Issue #67 tracks it.

1. **Build without publishing**, as often as needed: run the **FableExt Release** workflow by hand (Actions, *Run workflow*) with a label such as `v0.1.0-dryrun.1`. It builds every archive and `SHA256SUMS.txt`, then runs `scripts/release/verify_release.py` on them, but creates no GitHub release.
2. **Tag the release candidate** once `main` is what you mean to ship: `git tag v0.1.0-rc.1 && git push origin v0.1.0-rc.1`. The same workflow publishes a GitHub *pre-release* (never marked latest). Its run link and `SHA256SUMS.txt` go into the Nexus email (#36).
3. **Check the assets as a player gets them:**

   ```bash
   gh release download v0.1.0-rc.1 -D rc1
   python3 scripts/release/verify_release.py rc1 --tag v0.1.0-rc.1
   ```

   It checks the outer and inner `SHA256SUMS.txt` (and `SHA256SUMS-diagnostics.txt`), that the runtime zip extracts into the game root with `version.dll` at the top and contains no `.exe` or `.cmd` files, that the optional `win64-diagnostics.zip` sits cleanly under `FableExtMods/` with zero file overlap against the runtime zip, that every DLL and EXE is x64 and links the Visual C++ runtime statically, that no game file type or `.pdb` slipped in, that `fablex.toml` is not shipped (only `fablex.example.toml`), and that the separate `win64-symbols.zip` holds PDBs matching every shipped DLL and EXE. It also fails if `fablex.example.toml` sets `overlay_enabled`, because an active line there would keep players from getting a later default.
4. **VirusTotal:** upload each DLL and EXE from the runtime, diagnostics, and SDK zips (not the zips). Uploads are public, which is fine for open-source builds. Note any detections, with the engine names, in the Nexus email thread.
   **If Microsoft Defender flags a file**, send that file to [Microsoft's file submission page](https://www.microsoft.com/wdsi/filesubmission): pick **Software developer**, sign in (so the result can be followed), choose *Incorrectly detected as malware*, and give the detection name and the security intelligence version. Microsoft doesn't take files that aren't detected yet, so repeat this for each release that gets flagged. Wait for the final result. If it is still flagged, use the contact form from [Microsoft's developer FAQ](https://learn.microsoft.com/en-us/defender-xdr/developer-faq). For another antivirus, use that vendor's false positive form.
5. **Rehearse from the zip** on Cyberpunk 2077 (#39): install the release runtime, not a dev build, and run the full self-test.
6. **Test a fresh download on a PC with Smart App Control on** (Windows 11, *Windows Security > App & browser control*). Download the runtime zip with a browser, so Windows marks it as downloaded, install it and start the game. Write down what Windows shows and whether `_runtime/logs/proxy_boot.txt` names error 4551, and correct [Verifying downloads](/getting-started/verifying-downloads/#smart-app-control-windows-11) if it says something else.
7. **Upload the candidate to Nexus Mods before launch**, on an unpublished page, as soon as Nexus has a Fable page or agrees on another place for it (#36). Nexus scans every upload and can hold a new DLL for a manual review. That should happen now, not on Feb 18. Note how long the scan took.
8. Fix anything found on `main` and tag `rc.2`. Candidates are never deleted, so links in the Nexus thread keep working.

On Feb 18 the final tag `v0.1.0` goes on the last candidate's commit plus only the day-one changes: the Steam AppID (#38) and, only if the overlay check on Fable fails, turning the overlay off by default. The `[core] runtime` default (`sledgehammer`) is confirmed or turned back before this, at the Sledgehammer go or no-go (#237, Jan 25), so it is already in the candidates.

`fablex-abi`, `fablex-sdk`, and `fablex-bridge-api` ship via the GitHub release tag (used by `fablex new --lang rust`) and the standalone SDK archives (`--sdk-path`), not on crates.io (#282), so release day has no publish step for them.

## On the day

Times are from the moment the game unlocks. They are targets taken from the drill, with a margin for a bigger game.

### T+0: install and play once (about 20 min)

1. Let Steam finish the update. Start the game normally, play to the first save, quit.
2. Note: a launcher or sign-in, intro videos, how long to the main menu, where saves go. These fill in the profile values in step 3 of the [Day-One Checklist](/architecture/fable-day-one/).

### T+20 min: run the recon (target under 45 min, self-test included)

1. Steam offline, no other mods, HDR, frame generation and dynamic resolution off.
2. Double-click **`Run-Recon-Fable.cmd`**. If it cannot pick the EXE, run it from PowerShell with `-ExeRel "<exe>"` as it suggests.
3. It runs, timing each step:

| Step | What it finds out | If it fails |
| :-- | :-- | :-- |
| `find` | Install folder, EXE, Steam build ID, file version, short hash | Pass `-GameDir`; check the Steam app ID |
| `pe` | Whether `version.dll` loads the runtime | Decision Tree A in the [Triage Playbook](/architecture/day1-recon-playbook/): `winhttp.dll` fallback |
| `assets` | Archive formats, encrypted entries, `.modelbin` parse rate, DirectStorage/Streamline, anti-cheat | File an asset-loading issue with the survey section of the summary |
| `tools` | The ID tools work on this EXE: 20 sample functions each get a signature that resolves back (at least 16 of them a byte pattern), and one sample ID goes through `emit` and `regen` | No exception directory means a packed or protected EXE: stop and look before running anything injected |
| `ids` | Candidate functions for `game.world_loaded`, `game.save_game`, `game.load_game` (in `candidates.md`, local only) | No candidates: add search terms to `Recon.Grep` in `games/fable.psd1` and run again with `-SkipSelfTest` |
| `test` | The in-game self-test: boot, frame hook, Lua and native mods, crash capture | See the [In-Game Self-Test](/architecture/in-game-self-test/) page |

4. Paste `recon-summary.md` into the release-day tracking issue. It is on the clipboard and holds no strings, bytes or paths from the game.
5. Do one start with [recon mode](/architecture/day1-recon-playbook/#step-1-enable-recon-mode--launch-windows--steam-deck--proton) on, load a save, quit from the game's menu, and run `fablex recon <game>\FableExtMods`. If a "Not redirected" line has an `in_game_folder` count that is not zero, and the paths below it are game assets, file an asset-loading issue to add the redirect for that call. Until then, a replaced file may not load or may be cut short.

Expected on the first run: `world.hook` SKIPs (no lifecycle IDs yet) and `domains.contract` SKIPs.

### T+1 h: pick the lifecycle functions (30 to 90 min, the one manual step)

FableExt hooks three game functions itself and turns them into events every mod gets:

| ID | The function that... | Event |
| :-- | :-- | :-- |
| `game.world_loaded` | finishes loading a world (new game or save) | `on_world_ready` |
| `game.save_game` | writes a save file | co-save written, `on_save` |
| `game.load_game` | reads a save file | co-save loaded, `on_load` |

**With Sledgehammer Desktop**, open `sledgehammer.toml` in the checkout. Confirm the provisional EXE name, review the lifecycle functions and use [sync-preview](/reference/address-library/#sync-from-sledgehammer-desktop-package-sync-v1) to write a separate candidate. Check its Steam build ID and save metadata, then go to step 6 below. Keep the baseline unchanged during review.

**With the CLI**, start with the empty `fablex-ids.candidates.json` beside `candidates.md`. The tools step writes `recon.sample_function` to `fablex-ids.sample.json` for the drill only. Repeat steps 1 through 3 for each function.

1. Open `local\recon\<run>\candidates.md`. Functions that reference several matching strings are listed first.
2. Look closer at a candidate:

   ```powershell
   .\bin\fablex.exe addrlib find --exe "<exe>" --grep "save"                 # strings and the functions using them
   .\bin\fablex.exe addrlib find --exe "<exe>" --rva 0x1A2B30 --anchor "<string>"
   ```

   `--rva` proposes signatures for the function that contains the address: a `string_ref` for each anchor string used once inside it, then the shortest unique byte pattern. Every proposal is resolved before it is printed.
3. Write it into the local candidate table:

   ```powershell
   .\bin\fablex.exe addrlib find --exe "<exe>" --rva 0x1A2B30 --anchor "<string>" `
     --emit-id game.save_game --description "Writes a save file" `
     --into local\recon\<run>\fablex-ids.candidates.json
   ```

4. For `game.save_game`, add `"success_return"` (`"non_zero"`, `"zero"` or `"bool_true"`) if the function's return value says whether the save worked: a failed save then leaves the previous co-save untouched. Without it every save counts as a success. See [Lifecycle IDs](/reference/address-library/#lifecycle-ids).
5. Save and load need the save file's path. If the function takes it as an argument, add `"path_arg": { "index": 1, "encoding": "utf16" }` to the ID (0 = first argument). If either function takes a slot number or an object, leave `path_arg` out and add [`save_folder`](/reference/address-library/#save-folder) to the table with the path that the recon report shows for save files. Set `files` if the folder also holds an index or settings. For the load, prefer a function that reads the save before it returns, and not one that also fills the list of saves. Test loading an older slot while another file is newer, and check the log for `FX-W060`: a load that FableExt cannot identify pauses new co-save writes.
6. Set `$table` to the candidate path and `$exe` to the local EXE. For a manual table, run the first two commands to turn signatures into recorded offsets. For a sync preview with recorded offsets, start at `validate`. Always run `readiness` too. Validation allows missing unwind entries. Readiness requires both a confirmed `.pdata` start and a unique matching signature for each required lifecycle function. If every signature misses, `structural_only` on a required ID means exit 2. Obtain a matching signature for this exact build and rerun readiness. Historical misses alongside a confirmed match are allowed. Stop on any nonzero exit.

   ```powershell
   .\bin\fablex.exe addrlib scan --table $table --exe $exe
   .\bin\fablex.exe addrlib regen --table $table --exe $exe --steam-build-id <build> --write
   .\bin\fablex.exe addrlib validate $table --exe $exe
   .\bin\fablex.exe addrlib readiness --table $table --exe $exe
   ```

   Validation checks recorded function starts. Readiness also catches missing lifecycle entries. Neither proves what a function does.
7. Copy the candidate table to `FableExtMods\_bin\fablex-ids.json` in the bundle's test install, run `Run-SelfTest-Fable.cmd` again, load a save in game, save once. `world.hook` must PASS, and `FX-I060` lines in the log name each bound hook.

A lifecycle function must take only integer or pointer arguments and return nothing or an integer: the hook forwards eight integer arguments and an integer return. A function with `float` arguments needs a different candidate.

### T+1.5 h: pick the update function

`game.update` is the function that updates the game world once per frame. With it in the table, mods tick on the thread that changes the game's state. Without it they tick on the drawing thread, while the game may be changing the same objects.

1. Find a function that the game calls exactly once per frame while you play. Good starting points are the strings and type names around "Update", "Tick" and "Simulate" in `candidates.md`, and the callers of functions you already know.
2. Add it as `game.update` with `addrlib find --emit-id`, as above, and run `regen`, `validate` and `readiness` again. `readiness` warns when it is missing.
3. Start the game with the table. The log must say `Tick source: game.update`. If it also says that the game has not called `game.update` for a second **while you play**, the ID names the wrong function: remove it.
4. Run the console's `perf` command while you play. Each mod's runs must go up by about your frame rate per second. If they go up faster, the function runs more than once per frame: remove it and look further up its callers.

If no function passes, publish the table without `game.update`. Mods then tick from `Present`, and the ID can follow in a later table.

IDs that Lua mods will hook (`fablex.addr.hook`) also need a `prototype` (argument and return types), or the hook is refused; see [Address Library & Hooks](/reference/address-library/).

### T+2 h: publish the ID table

1. Set `FABLE_EXE_NAME` on the runner and run the **Address library regeneration** workflow, as in step 4 of the [Day-One Checklist](/architecture/fable-day-one/).
2. Put the confirmed `game.*` entries (signatures only, no `recon.sample_function`) into `data/addrlib/fablex-ids.json` in a pull request. The regeneration run records their offsets for this build.
3. Add [live canaries and reviewed evidence for every supported build](/reference/address-library/#review-every-supported-build) to the same pull request. Rerun `addrlib verify-release` on the final table. A passing mock rehearsal alone cannot authorize publication.
4. Commit the confirmed profile values (`games/fable.psd1`, including the `Recon.Grep` terms that worked) in the same or a second pull request, with the in-game report as a comment.

### Before publishing

Repeat the VirusTotal step for the final files, and send any Microsoft Defender detection to Microsoft the same day.

### Then

Tag the FableExt release **after** the launch table is merged: the runtime zip bundles `data/addrlib/fablex-ids.json` from the tagged commit as `_bin/fablex-ids.bundled.json`, so players need only that one download. Check that `verify_release.py` reports a bundled table revision with at least one game build. The standalone `fablex-ids-<build>.zip` from the `ids-v<n>` release is optional on launch day; it matters after the first patch.

Upload to Nexus once the self-test passes. Then run `scripts\patchday\Run-PatchDay.cmd` once so the launch build's EXE is saved locally as the baseline for the first patch. After each game update, follow the [Patch-Day Runbook](/architecture/patch-day-runbook/) (run `Run-Recon-Fable.cmd -SkipSelfTest` first if the update looks large, to see whether the build changed shape).

## The drill

The drill is the release day on a game we already have: Cyberpunk 2077 (Steam, DX12). It times the whole recon on the current bundle so problems in the scripts show up now, not on Feb 18.

1. Same setup as the self-test: Steam offline, no mods, HDR and frame generation off.
2. Double-click **`Run-ReconDrill.cmd`**. It runs every step against Cyberpunk and says whether the total fits the 45-minute target.
3. Post `recon-summary.md` on the drill issue. The lines that matter:
   - every step `ok` except `ids`, which may find nothing useful (the search terms are Fable guesses; the drill times the pipeline, not Cyberpunk's functions),
   - `tools`: `string_ref 20/20`, `pattern` 16/20 or better (one or two misses are normal), and the sample ID regenerated,
   - `test`: the self-test verdict, with `world.hook` SKIP,
   - the total time, and any step that took much longer than the others.
4. To rehearse the manual step too, pick any function from `candidates.md`, emit it as `drill.example` into the candidate table and run `fablex addrlib scan --table <table> --exe <exe>`: it must resolve.

Run it with `-SkipSelfTest` for a two-minute check after script changes.
