---
title: Release-day runbook
description: The Fable Early Access day step by step, from the unlock to a published ID table, and the Cyberpunk 2077 drill that rehearses it.
---

Fable's Early Access unlocks on **Feb 18, 2027**. Most of the steps on this page are scripted and rehearsed, which leaves the first hours for the decisions a person has to make, such as which function is the save function and whether the results look right.

**Follow this page from top to bottom.** The other pages hold details, and the steps below link to them when you need one.

| Page | What it is for |
| :-- | :-- |
| [Fable day-one checklist](/architecture/fable-day-one/) | The setup before the day, the profile values to fill in, and tick boxes for the steps on this page |
| [Day-1 recon triage playbook](/architecture/day1-recon-playbook/) | How to read the recon results, and what to do when a file or DLL does not load |
| [In-game self-test](/architecture/in-game-self-test/) and [Gameplay tests](/architecture/gameplay-tests/) | What each check means |
| [Address library & hooks](/reference/address-library/) | The ID table, and the evidence a release needs |
| [Nexus page kit](https://github.com/fallenclocks/fable-ext/blob/main/release/nexus/README.md) | Texts and files for the Nexus page |
| [Patch-day runbook](/architecture/patch-day-runbook/) | Every game update after launch |

The tracking issue is [#238](https://github.com/fallenclocks/fable-ext/issues/238).

Nothing from the game goes into the repository, an issue or CI output, apart from ID names, offsets, short signatures and the summary the recon script marks as safe to paste.

## The tools

| Tool | What it does | Runs the game? |
| :-- | :-- | :-- |
| `Run-Recon-Fable.cmd` (`recon.ps1`) | All recon steps in one go, with a timer on each, and writes `recon-summary.md` | Only in its last step, the self-test. `-SkipSelfTest` leaves it out |
| `fablex recon <exe>` | EXE import table: which proxy DLL loads, DirectStorage, Streamline | No |
| `fablex recon <install> --assets` | Install survey: archives, compression and encryption, a parsed sample of `.modelbin` meshes, middleware DLLs, anti-cheat files | No |
| `fablex addrlib find` | Finds candidate functions by string, RVA or RTTI class, and the globals they use, and proposes signatures that are checked to resolve back to them | No |
| `fablex addrlib validate --exe` | Checks recorded offsets against the EXE. Rejects mid-function addresses but allows functions without unwind entries | No |
| `fablex addrlib readiness` | Checks all three lifecycle functions against this exact build and optionally verifies its canary | No |
| `fablex addrlib regen` | Records each ID's offset for this build and reports broken IDs | No |
| `fablex run tests/canary-mod --canary-out` | Rehearses the canary in the mock game only | No |
| `Run-SelfTest-Fable.cmd` | The in-game self-test: does FableExt work in this game? It always uses its own stand-in ID table, never the real one | Yes |
| `Run-OverlayCheck-Fable.cmd` | The overlay and console, with questions for you | Yes |
| `Run-GameplayTests-Fable.cmd` | Is the ID table right? Takes the table with `-IdTable` and writes the canary report that a release needs | Yes |

All of them are in the self-test bundle: `fable-ext-selftest-win64.zip` from the [selftest-latest](https://github.com/fallenclocks/fable-ext/releases/tag/selftest-latest) pre-release, which is rebuilt on every push to `main`. The exception is the mock game rehearsal, which needs the SDK zip or a checkout.

## Before the day

- Everything under *Before Feb 18* in the [Day-one checklist](/architecture/fable-day-one/), including the self-hosted runner.
- **Run the drill** (below) at least once on the newest bundle, and once more in the week before release. Note the times.
- Preload Fable. The evening before, download the newest bundle and the newest release candidate's `win64-runtime.zip`, and extract the bundle.
- After the last release candidate, merge nothing into `main` that is not for the launch. The final tag has to be on `main`, so whatever is merged ships.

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

On Feb 18 the final tag `v0.1.0` goes on `main`, which then holds the last candidate plus only the day-one changes: the ID table with its canary report and evidence, the confirmed profile values, the launch texts, the Nexus game ID in the MO2 plugin if Nexus has given one (#36), and, only if the overlay check on Fable fails, the overlay turned off by default. The `[core] runtime` default (`sledgehammer`) is confirmed or turned back before this, at the Sledgehammer go or no-go (#237, Jan 25), so it is already in the candidates.

`fablex-abi`, `fablex-sdk`, and `fablex-bridge-api` ship via the GitHub release tag (used by `fablex new --lang rust`) and the standalone SDK archives (`--sdk-path`), not on crates.io (#282), so release day has no publish step for them.

## On the day

| Step | What you do | Done when |
| --: | :-- | :-- |
| [1](#step-1-t0-install-and-play-once) | Install Fable and play once without mods | You have a save, and notes on how the game starts |
| [2](#step-2-t20-min-inspect-the-game-without-starting-it) | Inspect the game without starting it | No anti-cheat or packed EXE was found |
| [3](#step-3-run-the-self-test) | Run the self-test | It passes, and you have read the `integrity.*` results |
| [4](#step-4-install-by-hand-and-look-at-the-files-the-game-opens) | Install FableExt by hand, in recon mode | You know which files the game opens. `SaveDir` and `BenchFile` (or `BenchArchive`) are filled in |
| [5](#step-5-t1-h-pick-the-lifecycle-functions) | Pick the load, save and world-loaded functions | `readiness` exits 0 |
| [6](#step-6-pick-the-update-function) | Pick the update function (optional) | `readiness` no longer warns about it |
| [7](#step-7-map-health-and-gold) | Map health and gold | The table has both, and `validate` and `readiness` exit 0 |
| [8](#step-8-try-the-table-by-hand) | Try the table by hand | A save and a load are seen, and mod data follows the save |
| [9](#step-9-change-one-of-the-games-data-files) | Change one of the game's data files with a mod | The changed value shows up in the game |
| [10](#step-10-overlay-check-and-gameplay-tests) | Overlay check and gameplay tests | `canary-report.json` says `live` and `passed` |
| [11](#step-11-merge-the-id-table) | Merge the ID table | The `ids-v<n>` release appears |
| [12](#step-12-tag-and-publish) | Tag the release and upload it to Nexus | Players can download it |
| [13](#step-13-after-publishing) | Update the site and prepare for the first patch | The launch build's EXE is saved locally |

Times are counted from the moment the game unlocks. Steps 2 and 3 are timed by the drill, and their target is 45 minutes together. The other times are guesses, and steps 7 to 12 have none because nobody has rehearsed them. How long steps 5 to 7 take depends on the game.

**Keep the two kinds of install apart.** The `Run-*.cmd` files install a temporary copy and remove it again. They refuse to start while `version.dll` or `FableExtMods` from an install by hand is in the game folder. Move both out first, and back in for steps 4, 8 and 9.

### Step 1 (T+0): install and play once

About 20 minutes.

1. Let Steam finish the update. Start the game normally, play to the first save, quit.
2. Note: a launcher or sign-in, intro videos, how long to the main menu, where saves go. They go into the [Fable profile](/architecture/fable-day-one/#fill-in-the-fable-profile).

### Step 2 (T+20 min): inspect the game without starting it

1. Open PowerShell in the bundle folder and run:

   ```powershell
   .\Run-Recon-Fable.cmd -SkipSelfTest
   ```

   If it cannot pick the EXE, add `-ExeRel "<exe>"` as it suggests. It takes a few minutes and times each step:

| Step | What it finds out | If it fails |
| :-- | :-- | :-- |
| `find` | Install folder, EXE, Steam build ID, file version, short hash | Pass `-GameDir`; check the Steam app ID |
| `pe` | Whether `version.dll` loads the runtime | Decision Tree A in the [Triage Playbook](/architecture/day1-recon-playbook/): `winhttp.dll` fallback |
| `assets` | Archive formats, encrypted entries, `.modelbin` parse rate, DirectStorage/Streamline, anti-cheat | File an asset-loading issue with the survey section of the summary |
| `tools` | The ID tools work on this EXE: 20 sample functions each get a signature that resolves back (at least 16 of them a byte pattern), and one sample ID goes through `emit` and `regen` | No exception directory means a packed or protected EXE: stop and look before running anything injected |
| `ids` | Candidate functions for `game.world_loaded`, `game.save_game`, `game.load_game` (in `candidates.md`, local only) | No candidates: add search terms to `Recon.Grep` in `games/fable.psd1` and run the same command again |

   A step can also say `check`: it ran, but its result needs a look. If the main EXE has only a few hundred functions, it just starts the game and the code is in a DLL. The `tools` and `ids` results then say nothing about the game. Find the DLL with the code (usually the largest one next to the EXE) and give it as `--exe` in the `addrlib` commands of step 5: they write [IDs in a DLL](/reference/address-library/#ids-in-a-dll).

   With a checkout of [Sledgehammer](https://github.com/fallenclocks/sledgehammer), also run its first look. It takes about a minute, says whether the game has a database, a list of its own types, names for functions, scripts or a readable save, and lists what to try first. Steps 5 to 7 go much faster when the game names its own types:

   ```powershell
   cargo run --release -p sledgehammer-discover -- first-look "<game>" --out .sledgehammer-local\first-look.json
   ```

2. **Read the findings before anything is loaded into the game.** If they name an anti-cheat, or the EXE has no exception directory, stop here and look into it first (#114). A double-click on `Run-Recon-Fable.cmd` goes straight on to the self-test, so use the command above on this day.
3. Paste `recon-summary.md` into the tracking issue (#238). It is on the clipboard and holds no strings or bytes from the game and no absolute paths. It names some files in the install folder, such as DLLs and archives.

### Step 3: run the self-test

1. Steam offline, no other mods, HDR, frame generation and dynamic resolution off.
2. Double-click **`Run-SelfTest-Fable.cmd`**. It covers boot, the frame hook, Lua and native mods, and crash capture. If it cannot pick the EXE, run `.\Run-SelfTest-Fable.cmd -ExeRel "<exe>"`.
3. **Read the `integrity.*` results first.** If either says `reads seen from`, or the game closes during one, Fable checks its own code. Then prefer data changes over hooks, and if the game closes, tell players to set `[safety] block_game_hooks = true`.
4. Paste the copied comment into the tracking issue.

`world.hook` and `domains.contract` are always `SKIP` here, because the self-test makes its own stand-in ID table. The real table is checked in steps 8 and 10. For anything else, see the [In-game self-test](/architecture/in-game-self-test/) page.

**Do not go on to publishing unless boot, hooks, Lua, native mods and crash capture pass.**

### Step 4: install by hand, and look at the files the game opens

1. Install the newest release candidate's `win64-runtime.zip` by hand, as a player would: [Install FableExt](/getting-started/install-for-players/).
2. Create `FableExtMods\_config\fablex.toml` with [recon mode](/architecture/day1-recon-playbook/#step-1-enable-recon-mode--launch-windows--steam-deck--proton) on:

   ```toml
   [fablex]
   recon = true
   ```

3. Start the game, load a save, save once, and quit from the game's menu. Then run `.\bin\fablex.exe recon "<game>\FableExtMods"` from the bundle folder.
4. If a "Not redirected" line has an `in_game_folder` count that is not zero, and the paths below it are game assets, file an asset-loading issue to add the redirect for that call. Until then, a replaced file may not load or may be cut short.
5. Fill in the [Fable profile](/architecture/fable-day-one/#fill-in-the-fable-profile) in the bundle's `games\fable.psd1`. Step 10 needs `SaveDir` and `BenchFile`. For `BenchFile`, look for a small file in the `CreateFileW open` lines of `FableExtMods\_runtime\logs\recon.log`.

   **If the game opens no loose files**, leave `BenchFile` as `TODO` and set `BenchArchive` to the smallest archive that it opens after its first frame. The gameplay tests then give the game an identical copy of that archive. A pass proves that FableExt can hand the game a replaced file, which the release check asks for. It does not prove that a mod can replace a single file inside an archive, so say that in the tracking issue and in the *Changing bodies, quests and the world* row on the [Status](/status/) page. Pick a small archive, because FableExt reads the replaced file once in full while the game starts.

### The short way: from the folder to a candidate table

Steps 5 to 7 can start from one request to an AI assistant. Open [Claude Code](https://code.claude.com/docs) in a checkout of FableExt on the PC with the game, and write:

> `D:\SteamLibrary\steamapps\common\Fable` is the Fable install, build the address library data.

It follows [`build-address-library`](https://github.com/fallenclocks/fable-ext/blob/main/.claude/skills/build-address-library/SKILL.md), a page of instructions in this repository. A person or another assistant can follow the same page. It runs Sledgehammer's `library` command, which finds the player, health, gold, the clock, residents and settlements, and puts them into a candidate table under `local\`.

**What it needs from you:** to start the game and load a save in a town when the assistant cannot do that itself, twice in all, and to read health and gold from the screen, twice each.

**What it leaves to you:**

- **The three lifecycle functions**, unless the game names its functions. Continue with step 5 for those.
- **Second signatures for gold** and other fields that mods write, where the game's code did not give two. Step 7 says how.
- **Step 8 and everything after it.** The table is a candidate until it was tried in the game.

This way was rehearsed on a small made-up game only, and never on a commercial one. If it leads nowhere within an hour, go on by hand.

### Step 5 (T+1 h): pick the lifecycle functions

30 to 90 minutes, by hand.

FableExt hooks three game functions itself and turns them into events every mod gets:

| ID | The function that... | Event |
| :-- | :-- | :-- |
| `game.world_loaded` | finishes loading a world (new game or save) | `on_world_ready` |
| `game.save_game` | writes a save file | co-save written, `on_save` |
| `game.load_game` | reads a save file | co-save loaded, `on_load` |

**With Sledgehammer Desktop**, open `sledgehammer.toml` in the checkout. Confirm the provisional EXE name, review the lifecycle functions and use [sync-preview](/reference/address-library/#sync-from-sledgehammer-desktop-package-sync-v1) to write a separate candidate. Check its Steam build ID and save metadata, then go to item 6 below. Keep the baseline unchanged during review.

**With the CLI**, start with the empty `fablex-ids.candidates.json` beside `candidates.md`. The tools step writes `recon.sample_function` to `fablex-ids.sample.json` for the drill only. Repeat items 1 through 3 for each function.

1. Open `local\recon\<run>\candidates.md`. Functions that reference several matching strings are listed first.
2. Look closer at a candidate:

   ```powershell
   .\bin\fablex.exe addrlib find --exe "<exe>" --grep "save"                 # strings and the functions using them
   .\bin\fablex.exe addrlib find --exe "<exe>" --rva 0x1A2B30 --anchor "<string>"
   ```

   `--rva` proposes signatures for the function that contains the address: a `string_ref` for each anchor string used once inside it, then the shortest unique byte pattern. Every proposal is resolved before it is printed. If it says that another function is almost identical, prefer an anchor string or another function, because an update can swap the two.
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

A lifecycle function must take only integer or pointer arguments and return nothing or an integer: the hook forwards eight integer arguments and an integer return. A function with `float` arguments needs a different candidate.

### Step 6: pick the update function

`game.update` is the function that updates the game world once per frame. With it in the table, mods tick on the thread that changes the game's state. Without it they tick on the drawing thread, while the game may be changing the same objects.

1. Find a function that the game calls exactly once per frame while you play. Good starting points are the strings and type names around "Update", "Tick" and "Simulate", and the callers of functions you already know.
2. Add it as `game.update` with `addrlib find --emit-id`, as above, and run `regen`, `validate` and `readiness` again. `readiness` warns when it is missing.

Step 8 shows whether it is the right one. If no function passes, publish the table without `game.update`. Mods then tick from `Present`, and the ID can follow in a later table.

IDs that Lua mods will hook (`fablex.addr.hook`) also need a `prototype` (argument and return types), or the hook is refused; see [Address library & hooks](/reference/address-library/).

### Step 7: map health and gold

**The table cannot be published without these.** `fablex addrlib verify-release` refuses a table that lists a game build unless four checks passed in the game: every ID resolves, health can be read, one gold can be added and taken back, and the game opened a replaced file. The release workflow runs the same check, so a tag fails too.

The smallest set that can pass:

1. A way to the player object: a `data` ID that holds its pointer, for example `world.player_singleton`. Find a function that works on the player and list its globals with `addrlib find --globals <function>`. Write one that loads a pointer with `addrlib find --data <global> --emit-id world.player_singleton --into $table`, then run `inspect world.player_singleton` in the game's [console](/reference/console/). If the object isn't the player, run `--data` again with the next global. See [Globals](/reference/address-library/#globals-data-ids).
2. A `field_offset` ID for health, for example `character.health`, and one for gold, for example `player.gold`. [Fields](/reference/address-library/#fields-field_offset-ids) shows what they look like and how to propose signatures. **Gold needs two**, from two instructions that read it (`--also`), because mods can write it. So does health once `player.set_health` is in the table. The [explorer](/reference/explorer/#release-day-survey) (F9) helps to find the player object.
3. The `gameplay` block that uses them:

   ```json nocheck
   "gameplay": {
     "functions": {
       "player.get_health": { "kind": "field", "object": ["world.player_singleton"], "field": "character.health" }
     },
     "items": {
       "fable:gold": { "kind": "field", "object": ["world.player_singleton"], "field": "player.gold" }
     }
   }
   ```

   If the game keeps health or gold behind functions, use `call` recipes instead. See [Gameplay recipes](/reference/address-library/#gameplay-recipes).

   With this smallest set, only the gold buttons of the [Cheat Menu](https://github.com/fallenclocks/fable-ext/tree/main/examples/cheat-menu#what-turns-each-cheat-on) work. Its page lists what each other cheat needs. Full heal is the next one, with `player.set_health` and `player.get_max_health`.
4. Run `regen`, `validate` and `readiness` from step 5 again.

If health or gold cannot be found, or the game opens neither a loose file nor an archive through FableExt, the table stays unpublished. A release with an empty table still builds, but it supports no game build and says so in its `INSTALL.txt`. Never edit a report to get past the check.

### Step 8: try the table by hand

1. Copy the candidate table to `FableExtMods\_bin\fablex-ids.json` in the install from step 4 and start the game.
2. Add a mod that stores data, such as [`lua-timers-and-saves`](/examples/gallery/). Load a save, save once, then load an older save while a newer one exists.
3. Look in `FableExtMods\_runtime\logs\fablex.jsonl`. `FX-I060` lines name each hooked function, `World ready` appears once a save is loaded and not before, and there is no `FX-W060`. An `FX-I060` line only says that the hook is in place, not that it is the right function.
4. After the save, there is a co-save in `FableExtMods\_saves`, and no FableExt file in the game's own save folder.
5. If the table has `game.update`, the log must say `Tick source: game.update`. If it also says that the game has not called `game.update` for a second **while you play**, the ID names the wrong function: remove it.
6. With `game.update`, run the console's `perf` command while you play. Each mod's runs must go up by about your frame rate per second. If they go up faster, the function runs more than once per frame: remove it and look further up its callers.

If you change the table, run `regen`, `validate` and `readiness` again.

### Step 9: change one of the game's data files

FableExt can apply a mod's patch to the game's own `.bxml`, `.xml` and `.str` files. No automatic test covers this in a real game, so check it once by hand before publishing.

1. **Pick a file and a value you can see in the game**, such as a shop price. The install survey in `recon-summary.md` lists the archives. Look inside one, then at one file:

   ```powershell
   .\bin\fablex.exe inspect "<game>\<path>\<archive>.zip"
   .\bin\fablex.exe inspect "<game>\<path>\<archive>.zip" --entry "<path in the archive>"
   ```

   Prefer a loose file. A file in a plain `.zip` works only if the game looks for a loose copy first. Encrypted files cannot be patched.
2. **Make a mod** in the install from step 4. `FableExtMods\patch_check\manifest.json`:

   ```json
   {
     "schema_version": 1,
     "mod_id": "patch_check",
     "name": "Patch check",
     "version": "0.1.0",
     "author": "FableExt",
     "description": "Changes one value in one of the game's own files.",
     "license": "MIT",
     "tiers": { "patches": ["patches/check.patch.json"] }
   }
   ```

   `FableExtMods\patch_check\patches\check.patch.json`, with the target, path and value of your file:

   ```json
   {
     "schema_version": 1,
     "target": "Media/Data/Economy.bxml",
     "operations": [
       {
         "op": "set",
         "path": "Economy/Shop[@id='bowerstone_blacksmith']/Item[@id='sword_iron']/@base_price",
         "value": 7,
         "value_type": "i32"
       }
     ]
   }
   ```

3. **Preview it.** The diff must show exactly your change. For a file in an archive, add `--entry` as above.

   ```powershell
   .\bin\fablex.exe inspect "<file>" --trace --patches "<game>\FableExtMods" --diff
   ```

4. **Start the game** with recon mode still on, and look at the value.

| What you see | What it means |
| :-- | :-- |
| The new value is in the game | It works. |
| `FX-W217` in `fablex.jsonl` | FableExt found no usable original. The line says why: wrong path, encrypted, or several different copies. |
| `FX-W218` | The patch does not fit the file. Compare the selector and the value type with the preview. |
| Neither code, and no `redirect` line for the file in `recon.log` | The game never opened the loose path. It reads the archive directly, so files in archives cannot be patched yet. |
| A `redirect` line, but the old value | The game read the patched copy and takes the value from somewhere else. Try another value. |

Remove `patch_check` afterwards; its files name a game file, so they stay on this PC. Write the result into the tracking issue. If it does not work with any file, publish anyway, but correct the *Data patches* row on the [Status](/status/) page and file an asset-loading issue.

### Step 10: overlay check and gameplay tests

Move the install by hand out of the game folder first.

1. Double-click **`Run-OverlayCheck-Fable.cmd`** and answer the questions, with frame generation off and then on. If it fails, turn the overlay off by default for the release and change the two lines that the [Nexus page kit](https://github.com/fallenclocks/fable-ext/blob/main/release/nexus/README.md) names.
2. Turn Steam Cloud off for the game and run the [gameplay tests](/architecture/gameplay-tests/) with the final table. Load a save you don't mind losing.

   ```powershell
   .\Run-GameplayTests-Fable.cmd -ThrowawaySave -IdTable "<candidate table>"
   ```

3. Open `canary-report.json` in the run folder under `local\selftest`. It must say `"origin": "live"` and `"passed": true`. If `vfs.override_served` failed with `BenchArchive`, the game may open that archive only before FableExt is ready, or `fablex.jsonl` may say why it was refused (`FX-W431`). Try another archive.

The report belongs to the exact bytes of the table. After any change to the table, run the gameplay tests again.

### Step 11: merge the ID table

Do this in a checkout, in one pull request. **Don't run the *Address library regeneration* workflow for the first table.** It reads the table on `main`, which has no IDs yet, and would open a pull request that lists the build without any address. It is for later game updates.

1. Copy the tested table to `data/addrlib/fablex-ids.json` without changing it. It must not hold `recon.sample_function`.
2. Copy `canary-report.json` to `data/addrlib/canary/<EXE SHA-256>.json`, and record the evidence with `record-evidence`, as in [Review every supported build](/reference/address-library/#review-every-supported-build).
3. Run `fablex addrlib verify-release --table data/addrlib/fablex-ids.json --canaries data/addrlib/canary --evidence data/addrlib/evidence`. It must exit 0.
4. Add the confirmed values in `scripts/selftest/games/fable.psd1`, including the `Recon.Grep` terms that worked. Push everything before the next item.
5. The **In-game test** check asks for a report from this pull request's own bundle. Download it from the *Self-test bundle* comment, run `Run-SelfTest-Fable.cmd` from it without editing any file in it, and post the report. A bundle with edited files is refused.
6. Review and merge. The *Address library publish* workflow then creates the `ids-v<n>` release.

### Step 12: tag and publish

1. Merge the launch texts: set `NEXUS_URL` in `docs/src/lib/github.ts` once the Nexus page has an address, and replace the "Built before launch" and "not out yet" notes in `README.md` and, under `docs/src/content/docs/`, `index.mdx`, `releases.mdx`, `status.mdx`, `getting-started/what-is-fableext.md`, `getting-started/can-you-mod-fable.md`, `reference/address-library.md` and `reference/explorer.md`.
2. **Tag `v0.1.0` on `main` only after the ID table is merged.** The runtime zip bundles the table from the tagged commit as `_bin/fablex-ids.bundled.json`, so players need only that one download.

   ```bash
   git switch main && git pull
   git tag v0.1.0 && git push origin v0.1.0
   ```

3. Download the release and run `verify_release.py` on it, as in the [dry run](#release-dry-run-by-feb-10). It must report a bundled table with at least one game build.
4. Repeat the VirusTotal step for the final files, and send any Microsoft Defender detection to Microsoft the same day.
5. Take the screenshots, then fill in and publish the Nexus page from the [Nexus page kit](https://github.com/fallenclocks/fable-ext/blob/main/release/nexus/README.md) (#66, #68). Remove every feature from the page that did not work today.
6. Install the file from Nexus once, on a clean game folder, and start the game.

The standalone `fablex-ids-<build>.zip` from the `ids-v<n>` release is optional on launch day; it matters after the first patch.

### Step 13: after publishing

1. In an up-to-date checkout, run `scripts\patchday\Run-PatchDay.cmd` once. It finds the build already in the table and saves its EXE locally as the baseline for the first patch.
2. Finish [Commit what was learned](/architecture/fable-day-one/#commit-what-was-learned) and tick off the tracking issue.
3. Find out where Fable keeps its item, stat, quest and character names with [`fablex names --find`](/reference/cli/#fablex-names), and fill in the rules in `data/game-names.json`. The rules say where to look and may be committed. The names themselves may not. Then check that a suggested item ID is the same as the one in the ID table.
4. After each game update, follow the [Patch-day runbook](/architecture/patch-day-runbook/). The public release on Feb 23 may bring one. If the update looks large, run `Run-Recon-Fable.cmd -SkipSelfTest` first, to see whether the build changed shape.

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
