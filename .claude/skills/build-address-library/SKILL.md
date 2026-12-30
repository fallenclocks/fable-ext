---
name: build-address-library
description: Build FableExt's address library data from an install folder of Fable. Use when someone gives the path of a Fable install and asks for the address library, the ID table, offsets or the data behind them, or when a game update needs a new table.
---

# Build the address library from the install folder

You get a folder, such as `D:\SteamLibrary\steamapps\common\Fable`. You deliver a candidate ID table, a report that says how far each entry can be trusted, and a list of what is missing. Work through this page on the PC that has the game, in PowerShell.

One command does the searching: `sledgehammer-discover library`. You run it again and again. Each time it does all it can and says what comes next. Your part is to do that, to decide what the values mean, and to be honest about what is not proven.

## Rules

- **Single player only.** If a step names an anti-cheat, or the game's code is packed or encrypted and a tool refuses to read it, stop there and say so. Never look for a way around a refusal.
- **Nothing from the game leaves the PC.** No names from `candidates.md`, no strings, no screenshots and no work files in a commit, an issue or a chat outside of this session. ID names, offsets, short signatures and `report.md` are fine.
- **Being asked to build the library is the go-ahead to start the game in single player and load a save.** It is none for overwriting a save, going online, changing settings or pushing anything.
- **Never fill a gap with a guess.** A wrong offset in a table makes mods write into the wrong place. `none` with a reason is a good answer.
- **Never merge into `data/addrlib/fablex-ids.json` directly**, and never merge a test game's IDs. Work on a copy under `local\` until the person has seen the report.

## 1. Get ready

1. Find a Sledgehammer checkout, usually `..\sledgehammer`. If there is none, clone `https://github.com/fallenclocks/sledgehammer` there. Build both tools in release mode:

   ```powershell
   cargo build --release -p fablex-cli
   cargo build --release -p sledgehammer-discover --manifest-path ..\sledgehammer\Cargo.toml
   ```

2. Set the names that the rest of this page uses:

   ```powershell
   $game  = "<the folder you were given>"
   $tool  = "..\sledgehammer\target\release\sledgehammer-discover.exe"
   $fablex = ".\target\release\fablex.exe"
   $work  = "local\library"
   ```

   Everything goes into `$work`, which git ignores. Another version of the game needs another folder, for example `local\library-2`. `$game`, `$tool` and the others are lost between separate shells, so set them again where needed.

## 2. Read the files

```powershell
& $tool library $game --want data\wanted-ids.json --pack engine-packs\forzatech.json --work $work
```

This starts nothing. The last lines say what comes next. If it cannot tell which program is the game, pass `--exe`. Read `$work\report.md` when you want to know how things stand.

## 3. Start the game and load a save

1. Check that it is not running yet. Ask where the saves are if you cannot find them, and **copy the save folder** to a place outside the game first.
2. Start it the way a player does. For the Steam version: `Start-Process "steam://rungameid/2769570"`.
3. Run the command from step 2 again when the main menu shows. It reads the game's own list of names there.
4. Load a save **in a town or another place with many people**, and leave the game in front so that time runs. If you can see and control the screen, do it yourself. If you cannot, ask the person for this one thing: "Please load a save in a town, don't pause, and tell me when you can walk around."
5. Run it with `--loaded`. The map of the world takes some minutes in a large game.

If Fable pauses when it loses focus, the values that should change stand still. Ask the person to click into the game after the command has started.

## 4. Decide what is what

Read `$work\candidates.md`. For each wanted entry it lists what it could be, best first, and why. The order is a guess. Judge by the class, the name, the type and what the value did. Then write `$work\answers.json`:

- `things`: which kind of the map it is, by its number: `"player": { "kind": 13, "why": "…" }`
- `values`: `class` and `field` by the game's names, or `kind`, `offset` and `type` when there are no names
- `functions`: `"game.save_game": { "rva": "0x1a2b30", "why": "…" }`
- `none`: what the game does not have or you could not find, with the reason

Every answer needs a `why`. To look closer at a kind: `& $tool living-world show $work\world-1.json --kind 13`.

**When a value has no name or two could be right, ask the screen.** Read the number yourself or ask for it, and pass it while the game shows it:

```powershell
& $tool library $game --want data\wanted-ids.json --pack engine-packs\forzatech.json --work $work --loaded --shown player.gold=417
```

Then let the number change by playing, such as by buying something, and pass the new one. When one place is left, the command prints the answer to copy. This also tells which thing is the player.

**Look at what nobody asked for.** The command also names the systems of the game, such as relationships, crime or skills, in `$work\systems.md`. Read all of it, the part "Found, and not identified" too.

1. For a system that is sure or likely, check that its classes and values mean what the name says. Then take its values into the table with `--accept <system>`. They stay leads until the screen shows the same number.
2. For a hint, look at the kinds it names with `living-world show` before you take anything.
3. When the screen shows a number that no list has, pass it by its label: `--shown skill_points=3`.
4. `report.md` says which systems this framework expects and the command did not find. Name those in your report.

- **Begin with the gold and the clock**, if the screen shows them. They change easily.
- **Pass them as the screen shows them:** `--shown player.gold=41.25`, `--shown world.time_of_day=12:16`. The tool also looks for money in cents and for a clock of 12 hours. Time has to run while you pass a time, because the tool watches which places run on like a clock.
- **The number has to change.** The same one again tells nothing new.
- **A wrong number** that fits nowhere is not counted. If an earlier one was wrong, use `--forget <id>` and begin again.
- **A value in the program's own data**, often the clock, has `"global": "0x…"` in its answer in place of a kind. Copy it as printed. FableExt can read such a number with a `global` recipe, which the command writes.
- **A way with `steps`** leads through objects from a global. The tool offers it only after a restart, because some ways hold by chance. Copy it as printed.
- **Some places always agree.** Those are copies of one value, and the command offers the first.

**When no candidate is clearly the player, move the player.** In a large game the player is one of many people, and only moving tells them apart. Find open ground first. Each command looks for some seconds, and the player has to do the same thing the whole time, without a turn, a jump or a stop:

1. Walking straight ahead: the command from above with `--loaded --walks player` in place of `--shown`.
2. Standing still: with `--stands player`.
3. Walking again: with `--walks player`.

If you cannot control the game, ask the person for each step: "Please walk straight ahead and don't stop until I say so." The command then prints how many ways lead to the player. After a restart, walk and stand once more. It prints the answer: `"player": { "global": "0x…", "steps": […], "why": "…" }`.

## 5. Prove it

Follow what the command says until it says that everything is in `ids.json`:

- **Health and gold: two different numbers each from the screen.** Without them the table cannot be published.
- **One restart.** End the game the normal way, start it again, load a save, run with `--loaded`. If the player or a number was found by a way with `steps`, also walk, stand and pass the number again. A way that held by chance does not survive this.

If it says that a number is not there, the answer was wrong. Take the next candidate. Do not explain it away.

## 6. Find the three functions

`game.world_loaded`, `game.save_game` and `game.load_game` are needed, and the command only finds them when the game names its functions. Look in this order, and stop at the first that works:

1. The function candidates in `candidates.md`.
2. The strings and the functions that use them: `& $fablex addrlib find --exe <exe> --grep "save"`, then `--rva` on a candidate. [Step 5 of the release-day runbook](../../../docs/src/content/docs/architecture/release-day-runbook.md) has the details, and `Run-Recon-Fable.cmd -SkipSelfTest` makes a list of candidates.
3. Sledgehammer's own skill (`..\sledgehammer\skills\sledgehammer\SKILL.md`): add the three as goals and work through its offline loop.

Put each address with its reason into `answers.json` and run the command again. If one stays unknown, put it under `none` and name it in your report as the main gap. A string that says "save" in a function is a lead and no proof. The proof is a save and a load in the running game, step 8 of the runbook.

## 7. Make the candidate table

```powershell
$exe   = "<the game's program file>"
$table = "$work\fablex-ids.candidate.json"
Copy-Item data\addrlib\fablex-ids.json $table
& $fablex addrlib merge --table $table --from $work\ids.json --exe $exe           # look first
& $fablex addrlib merge --table $table --from $work\ids.json --exe $exe --write
& $fablex addrlib validate $table --exe $exe
& $fablex addrlib readiness --table $table --exe $exe
```

`merge` exits with 2 when it refuses an entry, and says why. `readiness` says what is missing for a release. It asks for two signatures on every field that mods can write, such as gold. Where a field has fewer, find another instruction that reads it with `addrlib find --rva … --field … --also …`.

## 8. Report

Tell the person, in this order:

1. How many IDs the candidate table has, and whether `validate` passed.
2. Which are **proven**, which stand **at a proven place** and which are only **leads**. Take the words and numbers from `report.md`. Do not call a lead found.
3. What is missing, first of all the three functions, health and gold.
4. Which systems of the game were found, how sure each is, and which are missing.
5. What `readiness` still blocks.
6. The next step: [step 8 of the runbook](../../../docs/src/content/docs/architecture/release-day-runbook.md), trying the table in the game.

Copy the table to `data/addrlib/fablex-ids.json` and open a pull request only when the person says so.

## When a step finds nothing

| What you see | What to do |
| :-- | :-- |
| No types in the files | Go on. The running game often has the list |
| No list of names at the menu | Go on. Use `--walks` and `--stands` for the player, `--shown` for the player's values, and tell people and towns apart by their numbers, texts and ties |
| The world map has no people | Load a save in a town, wait a minute, then `--again world` |
| A step failed | Read its log in `$work`. Free memory is the usual reason: close other programs, then `--again <step>` |
| Windows cannot copy the game's memory | The world is then read while the game runs. Keep it running and in front until the command ends |
| The gate refuses | Stop the live part. Report what the files gave |
| The same step fails three times | Stop and say what you tried. Do not go around in circles |

After a game update, start at step 2 with a new work folder. The old `answers.json` tells you which names meant what. For IDs with signatures, use the patch-day runbook first.
