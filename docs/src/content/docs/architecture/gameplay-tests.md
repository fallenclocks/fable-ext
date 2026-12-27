---
title: Gameplay tests
description: Test mods that check what FableExt knows about the game, before release and again after every game patch.
---

The [in-game self-test](/architecture/in-game-self-test/) checks that FableExt works inside a game. The gameplay tests check that what FableExt knows *about* the game is right: that the health it reads is the hero's health, that adding one gold adds one gold, that the game opens a replaced file. Run them when new functions are found, and again after every game patch.

They are for maintainers and testers. Players never get them: `scripts/release/verify_release.py` fails a release that holds one.

## Run them

Double-click `Run-GameplayTests-Fable.cmd` in the self-test bundle (`Run-GameplayTests.cmd` is Cyberpunk 2077, `Run-GameplayTests-FH6.cmd` is Forza Horizon 6). When the game is at its menu, load a save. The checks start by themselves and the game closes when they are done.

| Option | What it does |
| :--- | :--- |
| `-ThrowawaySave` | Also runs the checks that change the save, such as adding gold. The script first copies the whole save folder into the run folder (`save-backup`). It refuses to start if the profile has no `SaveDir` or the copy is incomplete. Load a save you don't mind losing. |
| `-IdTable <file>` | Tests this ID table instead of the bundle's, for example the candidate from a patch-day pull request. |

If the ID table does not list the installed build, a local stand-in table is used and checks on the hero, items and other game systems report `NOT_MAPPED`. That is the expected result in Cyberpunk 2077 and Forza Horizon 6. The `hooks.*` checks still run there, without a loaded save: they call and hook a function of the game that only returns 1.

## Results

| Result | Meaning | Counts as a pass |
| :--- | :--- | :--- |
| `PASS` | Passed every time it ran (three times by default). | Yes |
| `FAIL` | Failed every time, stopped the game, or never answered. | No, the run fails |
| `UNSTABLE` | Passed only sometimes. | No, the run fails |
| `NOT_MAPPED` | FableExt does not know a function, ID or item the check needs. The detail names it. | No |
| `MANUAL` | A person has to look. | No |
| `SKIP` | Did not run, for example because no throwaway save was given. | No |

A game is never in exactly the same state twice. The checks therefore compare against what they read first, trigger things themselves instead of waiting for them, and put every value back before they judge.

Each check also has a level, which says what a pass proves: `read` (the value makes sense), `round_trip` (a write reads back), `effect` (the game acts on it), `lasting` (it survives a reload) or `together` (two mods work side by side).

The run folder gets two reports. They hold check names, results, counts and FableExt's own IDs, and no game data.

- `bench-report.json` has every check. The script compares it with the last good run in the same game, kept in `%LOCALAPPDATA%\FableExt\bench`, and reports what stopped working (`bench.compare`). A run replaces the last good one only if nothing failed and nothing was left unchecked, so a regression stays visible until it is fixed. See [`fablex bench`](/reference/cli/#fablex-bench).
- `canary-report.json` has the four checks that [release evidence](/reference/address-library/#review-every-supported-build) needs. Its `origin` is `live` only inside the Steam copy of Fable, with a Fable ID table that lists that exact EXE. Everywhere else it is `stand_in`, and `fablex addrlib verify-release` refuses it.

## What is covered

| Test mod | Checks |
| :--- | :--- |
| `bench_files` | The game opens a replaced file: a loose file, or a whole archive in a game that has no loose files. |
| `bench_hooks` | Calling and hooking a function: wrong arguments, unhooking, two mods on one function, an error inside a hook. |
| `bench_vitals` | Health, max health, god mode and the damage multiplier. |
| `bench_items` | Gold and items: exact amounts, spending more than owned, unknown items. |
| `bench_stats` | Every known stat, one at a time. |
| `bench_clock` | The clock only moves forward. |
| `bench_saves` | After a load, mod data is the data of that save. FableExt cannot make the game save or load yet, so save and load a few times when this check starts. It is `SKIP` if nobody does. |

FableExt itself checks two more things: that every ID resolves, and what it costs per frame. For the cost it waits until the other checks are done, then measures 600 quiet frames with all test mods loaded. `frame_cost` in the report holds the median and 99th percentile for:

- `fablex`: all of FableExt's work in its tick. The check fails if the median is above 2 ms, the default [`frame_budget_ms`](/reference/runtime-config/). Drawing the overlay is not included.
- `lua`: the part spent in the mods. The difference between the two is what FableExt costs without mods.
- `frame`: from one frame to the next. It depends on the scene, the PC and the frame limit, so it is never judged.

Changing the resolution, minimising, HDR, upscaling and frame generation with a window open are part of the [overlay check](/architecture/in-game-self-test/).

## Systems FableExt cannot reach yet

FableExt has no function yet for combat events, magic, people, reputation, crime, family, property, shops, jobs and quests. Their test mods are written already, against a small made-up world in `crates/fablex-stage/tests/mock_world/`. A mod reaches it as it would reach the game, with [`fablex.addr.call` and `fablex.addr.hook`](/reference/lua/addr/), under IDs that start with `bench.`.

| Test mods | Checks |
| :--- | :--- |
| `bench_strength`, `bench_skill`, `bench_will`, `bench_enemies`, `bench_progress` | Hits, arrows, spells, enemies and experience: each thing happens once, and names the right target. |
| `bench_people`, `bench_reputation`, `bench_crime`, `bench_family` | People keep their ID, and opinions, bounties and marriages change once and survive a reload. |
| `bench_property`, `bench_business`, `bench_shops`, `bench_jobs` | Every payment is made once, with the right amount. |
| `bench_story`, `bench_looks`, `bench_companion` | Quest stages, looks and control over the companion last as long as they should, and no longer. |
| `bench_scenarios` | Cases where several systems meet, such as the death of a tenant who is also an employee and a parent. Two of them need a restart of the game, so a person does them. |

Nothing in that world comes from Fable. Its names, numbers and rules are guesses, so a pass there only shows that the test mod works. In a real game the `bench.` IDs do not exist: FableExt turns these mods off (`FX-E304`) and their checks report `NOT_MAPPED`. The world is test code and is not part of a release.

To use a check in the real game, find the functions in its `needs_ids`, add them to the ID table under their own names, and use those names in the test mod, its manifest and the catalogue. Where the game's rules differ from the made-up ones, record what the game does without mods first, and change the check to match.

## Add a check

1. Add the check to a test mod in `tests/bench-mods/`, or make a new mod whose ID starts with `bench_`. Copy `scripts/bench.lua` from another test mod unchanged.

   ```lua nocheck
   bench.check("health.read", function()
     local health = fablex.player.get_health()
     bench.expect(health > 0, "health is not above zero")
   end)
   ```

2. List it in `tests/bench-mods/catalogue.toml`. `needs` names the gameplay functions it calls. Set `changes_save = true` if it writes anything, even if it puts it back, and `needs_world = false` if it also works at the main menu. `with_mods` names other test mods it works with.
3. Name at least one broken mock game that must fail it in `caught_by`, so we know the check can fail. The broken games are in `crates/fablex-stage/tests/bench_mods.rs`, and the broken versions of the made-up world in `crates/fablex-stage/tests/mock_world/broken.rs`.
4. Run `cargo test -p fablex-stage --test bench_mods`.

Use only the public Lua API. Put no game values in failure messages, because reports are shared.

In CI the tests also run inside a small Windows program with a made-up hero. Every check that needs neither a person nor a saved game nor a `bench.` ID must pass there, and the release check must still refuse the report because the program is not the real game.
