---
title: Troubleshooting (for players)
description: Run fablex doctor to find out why FableExt or a mod is not working, and look up what an FX code means.
---

If something isn't working, run the **doctor** first. It checks your install and tells you what is wrong and how to fix it. It never starts the game or sends data anywhere. If `FableExtMods/_config/fablex.toml` is missing, the doctor creates it, and it leaves your own edits alone. To check without writing any files, run `fablex doctor --read-only`.

## Run the doctor

- **No extra download (browser):** drop `FableExtMods/_runtime/logs/fablex.jsonl` or a `crash_report_*.zip` onto [Read a log](/getting-started/read-a-log/) to see the same findings in your browser.
- **Double-click (optional Diagnostics add-on):** install `fable-ext-<tag>-win64-diagnostics.zip` from [GitHub Releases](https://github.com/fallenclocks/fable-ext/releases), open `FableExtMods`, and double-click **`Run-FableExt-Doctor.cmd`**. A window opens with the report. With Mod Organizer 2 the `FableExtMods` folder is inside the FableExt Diagnostics mod's folder in MO2 (right-click the mod, **Open in Explorer**).
- **Fable Mod Manager:** open **Fix a problem** and choose **Check my setup**. **Last time you played** says [why a mod didn't load](/mod-manager/fix-a-problem/#a-mod-didnt-load).
- **Vortex:** double-click the `.cmd` file as above. The optional [Vortex diagnostics extension](/getting-started/vortex/) (not part of the launch download) adds a **Run FableExt doctor** button to the Mods toolbar.
- **Mod Organizer 2:** problems appear in MO2's **Problems** list (the warning triangle). MO2 runs the doctor for you.
- **Command line:** `fablex doctor`, from the game folder or with `--game-dir "<game folder>"`.

Each line starts with `[ OK ]`, `[INFO]`, `[WARN]` or `[FAIL]`. Fix the `[FAIL]` lines first, from the top, then run it again.

### What it checks

| Check | What it looks for |
| :--- | :--- |
| Game folder | The game's `.exe` and the `FableExtMods` folder are where they should be, including FableExt extracted into its own subfolder by mistake. |
| Store build | Microsoft Store / Game Pass installs, which FableExt does not support (`FX-E502`). |
| Proxy DLL | FableExt's `version.dll` (or the `winhttp.dll` fallback) sits next to the game's `.exe`; another mod's `version.dll` in its place; both proxies installed at once; an empty file left by an antivirus. |
| Runtime files | `FableExtMods/_bin/fablex_core.dll` exists and matches `SHA256SUMS.txt` from the same release (and, if the optional Diagnostics add-on is installed, `fablex-crashwatch.exe` and `fablex.exe` match `SHA256SUMS-diagnostics.txt`). |
| Write access | FableExt can create files in its own folder. If it can't, it doesn't start and can't write a log. |
| Settings | `_config/fablex.toml` parses (`FX-W005`) and isn't called `fablex.toml.txt`, the kill switch is off (`FX-E501`), `boot.allowed_exes` includes the game, test settings are off. |
| Game version | Your game `.exe` is listed in FableExt's game-code table: the newer of `_bin/fablex-ids.bundled.json` (comes with FableExt) and `_bin/fablex-ids.json` (the separate ID table download). It says which one is in use, and names an older separate table that is being ignored. If your game is not listed, install the ID table for your game version or update FableExt (`FX-E302`, `FX-E304`). |
| Other wrappers | ReShade, `dxgi.dll`, `dinput8.dll`, `.asi` loaders and anti-cheat files. These are usually fine, but they can be the reason when the game crashes on start. |
| Mod folders | Mods unpacked one folder too deep, mods that are still a zip, two folders for the same mod, mod files dropped straight into `FableExtMods`, or mods put in the game folder instead of `FableExtMods`. |
| Mod manager | Files Vortex says it deployed that are now gone, and Mod Organizer 2 mods that only exist when the game is started from MO2. |
| Load order | Installed mods that `fablex_load_order.json` doesn't list: the game skips them. |
| Mods | The same checks as `fablex check`, without the mods you switched off: missing requirements, conflicts and wrong game version, with help for each code. |
| Native mods | Lists the installed mods that ship DLLs and checks their PE64 import tables for missing helper DLLs or Visual C++ redistributable dependencies (`FX-E406`). Native mods run with full access to your PC, unlike Lua mods (see the [Player FAQ](/getting-started/faq/#are-native-mods-as-safe-as-lua-mods)). |
| Co-saves | Saves that changed without their co-save, usually because Steam Cloud brought them from another PC (see the [Player FAQ](/getting-started/faq/#does-steam-cloud-sync-my-mod-data)). |
| Boot status | Reads `_runtime/logs/proxy_boot.txt` and `_runtime/logs/last_boot.json`. It can tell when `version.dll` ran but `fablex_core.dll` failed to start (and explains Windows errors 126, 5, 225 and 4551), and when the automatic boot-loop guard skipped native plugins (`FX-W080`). |
| Last game start | Reads `_runtime/logs/fablex.jsonl`: how far FableExt got and which problems it logged. No log at all usually means FableExt never loaded. |
| Crash reports | Recent `crash_report_*.zip` files and which mod each one blames. |

### Safe modes and the boot-loop guard

FableExt has two safe modes, one for problems with mods and one for problems with the overlay:

- **Start without mods (`[boot] safe_mode` / `safe_mode_once`):** create an empty file named `safe_mode_once` in `FableExtMods/_config/` (or double-click **`FableExtMods\Start-FableExt-SafeMode.cmd`** if you installed the optional Diagnostics add-on). The **next** start then loads no mods (`FX-W081`), and the one after that loads them again. To stay in safe mode, set `safe_mode = "no_mods"` (no mods at all) or `safe_mode = "no_native"` (Lua and data mods only, no native DLL plugins) under `[boot]` in `FableExtMods/_config/fablex.toml`.
- **Automatic boot-loop guard (`FX-W080`):** if the game crashes or exits twice in a row before the first frame finishes with mods loaded, the third start skips native DLL plugins (`no_native`), so you can reach the game and run `fablex doctor`. If that start does not finish either, the fourth runs without mods and without the in-game overlay, and a Windows message tells you so. One healthy start clears the guard.
- **A plugin that crashed the game (`FX-W432`):** when a crash report blames the native plugin of a mod, the next start leaves that mod out, together with the mods that need it. It loads again when the mod, FableExt or the game is updated. To try it as it is, switch it on under **Mod Status** in the F10 menu or run `fablex mods enable <mod_id>`.
- **Overlay safe mode (`FABLEX_SAFE_MODE=1` or `--mode safe-mode`):** turns off only the DX12 ImGui overlay (`FX-E310`). Mods still load and run normally.

### Asking for help

If you can't run the doctor, or you are helping someone else, drop the `fablex.jsonl`, `proxy_boot.txt` or crash report on [Read a log](/getting-started/read-a-log/). It shows the same findings in your browser.

Attach `FableExtMods/_runtime/logs/fablex.jsonl`, plus the newest `crash_report_*.zip` if there is one ([what is in it](/getting-started/faq/#what-is-in-a-crash-report)), to your bug report on the mod's Nexus page. If the zip has a `crash.dmp`, delete it from the zip before you post it anywhere public.

With the optional diagnostics add-on, double-click `FableExtMods/Create-Support-Bundle.cmd` instead. It puts the doctor's report, the logs and the last crash report in one zip in `FableExtMods/_runtime/`, without `crash.dmp` and with your Windows user name removed.

## Protect saves during recovery

**Use a separate slot in `no_mods` recovery.** FableExt leaves mod data alone, but the game can still save. Overwriting a slot can leave its mod data stale (`FX-W036`). After a normal restart, the default `warn` policy loads that data. The `start_empty` policy starts fresh. For `hero.sav`, if this world did not load the pre-recovery `hero.sav.fablex`, either policy backs it up as `hero.sav.recovery-<checksums>.fablex.unread` before a new write. If that backup fails, use another slot.

If `FX-W060` reports a pending co-save from before recovery, exit the game. Back up the game save and the folder `FableExtMods/_saves` together. Move the pending file out of `_saves` for inspection before saving to the slot again. Do not rename it over the active co-save. Keep `_runtime/recovery_boundary.json` in place.

If `FX-W060` reports that the recovery marker cannot be verified, use a separate slot. Exit every running instance. Back up all saves and co-saves, then move all pending snapshots out of the save folder. Check `_runtime` permissions. After making those backups, move damaged `recovery_boundary.json` and any `recovery_boundary.lock`, `recovery_boundary.unsafe` and `recovery_boundary.next` files aside. Launch once in `no_mods` to record a new boundary without saving. Check that the warning is gone before restarting normally.

## What the codes mean

Every FableExt message has a code such as `FX-E304`. `fablex explain FX-E304` prints the same text as below. If you make mods, the [error code catalog](/reference/error-codes/) has the technical details.

<!-- BEGIN GENERATED: fablex explain --all --markdown -->

### `FX-E101`: A mod is not installed correctly, or its manifest.json is broken

FableExt could not read one mod's manifest.json, the folder name does not match the mod's id, or the mod is installed more than once. A mod with a broken manifest is not loaded. Of several copies, the newest is loaded.

1. Make sure the mod is installed as FableExtMods/<mod_id>/manifest.json, not one folder deeper (a common unzip mistake), and that there is only one folder for it. If the message says the mod is installed more than once, delete the folder it says is ignored.
2. Reinstall the mod with your mod manager instead of copying files by hand.
3. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Validate with `fablex check`; keep `mod_id` equal to the folder name and `schema_version` at 1.

### `FX-E102`: A mod needs another mod that is missing or the wrong version

A mod lists a requirement that is not installed, is turned off, or is too old or too new. That mod (and anything that needs it) is turned off.

1. Open the mod's Nexus page, check its Requirements tab, and install or update what it lists.
2. Make sure the required mod is enabled in your mod manager.
3. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Loosen or fix the SemVer range in `dependencies` if your mod really works with the installed version.

### `FX-E103`: A mod was made for a different game version

The mod says which Fable versions it supports, and yours is not one of them. It is turned off so it cannot break your game.

1. Check the mod's Nexus page for an update for your game version.
2. If you just updated the game, wait for the mod author to update it.
3. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Test on the new build and widen `game_build_range`, or publish an update.

### `FX-E104`: Two or more mods each say they must load after the other

The listed mods have a circular "load after" or dependency rule, so FableExt cannot order them. They are turned off.

1. Disable one of the mods named in the message.
2. Check those mods' Nexus pages for compatibility notes or patches.
3. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Remove the circular `dependencies` / `load_after` edge between the listed mods.

### `FX-E108`: A native plugin mod was built for a different FableExt ABI

The native plugin's C ABI version falls outside the range this FableExt build supports. Lua and data mods are unaffected. The mod is turned off.

1. If the message says to update FableExt, install the latest FableExt release.
2. If the message says to update the mod, check the mod's Nexus page for a rebuild.
3. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Only native plugin mods need `abi_version`; rebuild against a supported SDK ABI within the host's supported range.

### `FX-E109`: A mod needs a part of the game FableExt cannot reach on this game version

The mod needs game features (such as characters or the UI) that FableExt has not been able to find on this game version yet. Usually this happens right after a game update.

1. Install the newest ID table for your game version (a separate download on FableExt's Nexus page), or update FableExt.
2. Until then, disable the mod named in the message.
3. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Mark domains you can live without as optional and check them at runtime with `query_domain`.

### `FX-E110`: A mod needs another mod's API, and it is missing or too old

The mod uses an API published by another mod (a framework), and no enabled mod provides that API at a version it can use. The mod is not loaded.

1. Install or enable the framework mod named in the message.
2. If it is installed, update it from its Nexus page; the message says which version is needed.
3. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* List the interface in `requires_interfaces` only when the mod cannot work without it; otherwise check `fablex.interop.version` at runtime.

### `FX-E111`: A mod needs a game feature FableExt does not offer yet

The mod needs a FableExt feature (a capability) that is not available on this game version or this FableExt release. The mod is not loaded.

1. Update FableExt; new features arrive through updates.
2. Until then, disable the mod named in the message.
3. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Move optional capabilities out of `required_capabilities` and test them with `fablex.has` at runtime.

### `FX-E112`: The load order file is damaged, or lists a mod that is not installed

FableExtMods/fablex_load_order.json does not fit the installed mods. If it lists a mod that is gone, only that entry is skipped. If the file cannot be read, no mod loads.

1. Let your mod manager write it again: in MO2, change any mod's priority and back; in Vortex, deploy again.
2. Or delete fablex_load_order.json; FableExt will order mods by their own rules.
3. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

### `FX-E113`: A mod's settings menu description is broken

The mod's config.ui.toml has a mistake, so its settings do not show in the settings menu. The mod itself may still run.

1. Check the mod's Nexus page for an update.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Fix `config.ui.toml` to match the settings schema; `fablex check` points at the line.

### `FX-E114`: A mod's settings do not match its defaults

A setting in the mod's settings menu does not match its default values, so that setting is skipped.

1. Check the mod's Nexus page for an update.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Align each setting's key, type, bounds or options with `config.defaults.toml`.

### `FX-E115`: Two mods use the same key

Two mods (or a mod and FableExt itself) start with the same key binding, so one key press triggers both.

1. Open the mod settings menu (F10) and give one of the two actions a different key.
2. If a mod has no setting for its key, ask its author to add one.

*For the mod's author:* Pick a less common default key, or add a `keybind` setting in config.ui.toml so players can change it.

### `FX-E116`: A mod needs a newer version of FableExt

The mod's manifest declares `requires_fablex` for a newer FableExt release than the one installed. The mod is skipped for this session and is not broken.

1. Update FableExt to the latest release.
2. Until you update, keep the mod disabled if other mods depend on it.

*For the mod's author:* Set `requires_fablex` to the oldest FableExt release that provides the features your mod calls.

### `FX-E117`: A mod manifest uses a field this FableExt version does not know yet

The mod's manifest.json contains a field added in a newer FableExt release. The mod stays disabled for this session because the runtime does not know what that field requires.

1. Update FableExt to the latest release.
2. If FableExt is already up to date, report the unknown field name to the mod author.

*For the mod's author:* Run `fablex check` before publishing to catch typos in manifest.json and declare `requires_fablex` when adopting new manifest fields.

### `FX-E201`: A mod's data patch file is broken

One of the mod's .patch.json files is invalid, so FableExt skipped the mod's patches.

1. Check the mod's Nexus page for an update.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Validate against `patch.schema.json`; use keyed selectors such as `[@id='...']`, never positions like `[3]`.

### `FX-E202`: A mod tried to write the wrong kind of value into game data

A mod's patch put, for example, text where the game expects a number. That change was skipped.

1. Check the mod's Nexus page for an update; this often happens after a game update.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Match `value_type` and `value` to the attribute's real type; `fablex inspect --trace` shows it.

### `FX-E203`: A mod ships a damaged game file

A file in the mod's assets folder is damaged or not a real game file. It is not used.

1. Download and reinstall the mod; the download may have been cut short.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Re-export the asset and verify it with `fablex inspect`.

### `FX-E205`: Two mods change the same value; the later one wins

Both mods set the same value. The one lower in your load order (loaded later) wins. This is normal.

1. Nothing to do. To let the other mod win, move it lower in your mod manager's load order.

*For the mod's author:* Prefer `add` / `multiply` operations when you want changes to stack with other mods.

### `FX-E209`: Two mods cannot be used together

One of the two mods says it does not work with the other, or both must be the only one changing the same file or value. The one that loads first stays on, and the later one is turned off.

1. Choose one of the two mods and switch the other off, with your mod manager or in game under F10 > Mod Status. If you keep the later one, switch off the earlier one.
2. Look on both mods' Nexus pages for a compatibility patch.
3. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Only list a mod under `conflicts`, or mark a path `exclusive`, when the two truly cannot work together.

### `FX-E210`: A mod replaces a whole file and wipes out another mod's changes

A mod later in your load order replaces a whole game file, so an earlier mod's smaller changes to that file are lost.

1. Move the mod that replaces the whole file above (earlier than) the other mod in your load order.
2. Or keep only one of them.
3. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Ship a `.patch.json` instead of a whole-file override when you only change part of a file.

### `FX-E214`: A mod's patch did not find what it wanted to change

A mod tried to change something that is not there, often because the game was updated or another mod removed it. That change was skipped.

1. Check the mod's Nexus page for an update.
2. Try moving the mod in your load order.
3. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Fix the selector, or set `"on_missing": "skip"` for optional compatibility patches.

### `FX-E215`: A mod's patch matched more than it meant to

A mod's change would have hit several entries instead of one, so FableExt skipped it to be safe.

1. Check the mod's Nexus page for an update.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Narrow the selector or set `"allow_multi_match": true` if that is intended.

### `FX-E216`: A mod's change was skipped because another mod removed that part

An earlier mod removed something this mod wanted to change. Nothing broke; the change was skipped.

1. If you want both mods' changes, move this mod above the one that removes things.
2. Check both mods' pages for compatibility notes.

*For the mod's author:* Add a `when.mod_not_loaded` guard or document the load order your mod needs.

### `FX-W217`: A mod's patch has nothing to change

A mod wants to change a game file that FableExt cannot find or read, so that change does nothing. The rest of the mod still works.

1. Check the mod's Nexus page for an update, above all after a game update.
2. If the page says the mod needs another mod, install that one too.
3. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* The log line names the file and the reason. Check the target path against the game's files. FableExt can change `.bxml`, `.xml` and `.str` files that are loose or in a plain `.zip`; it cannot read encrypted files. For `.slt` databases, see `[database] live_patches`.

### `FX-W218`: A mod's patch no longer fits the game's file

The game's file does not look the way this patch expects, often because the game was updated. FableExt skipped that patch. The rest of the mod still works.

1. Check the mod's Nexus page for an update.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* The log line names the first operation that failed. Compare the selector and value with the game's current file, or set `"on_missing": "skip"` for optional operations.

### `FX-W219`: A mod's file replaces nothing in the game

The mod ships a file for a path that the game does not have, so the game never uses it. The rest of the mod still works.

1. Check the mod's Nexus page for an update.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Compare the path after `assets/` with the game's files. The path must match to the end, but letter case does not matter. A file that is new on purpose belongs in `new_assets/`.

### `FX-E220`: A mod's mesh is rigged to bones the character does not have

Parts of that mesh would follow the wrong bone or none, so it can stretch or stay behind when the character moves.

1. Check the mod's Nexus page for an update, or disable the mod if the mesh looks wrong.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Rig to the target skeleton and remove extra vertex groups before export.

### `FX-E221`: A mod's mesh has parts that follow no bone

Some vertices of a rigged mesh have no bone weight, so they stay in place or stretch when the character moves.

1. If the mesh looks wrong in game, check the mod's Nexus page for an update or disable the mod.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Weight every vertex to at least one bone.

### `FX-E222`: A mod's mesh uses too many bones per vertex

The game drops the extra bone influences, which bends parts of the mesh the wrong way.

1. If the mesh looks wrong in game, check the mod's Nexus page for an update or disable the mod.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Limit influences per vertex and normalize the weights before export.

### `FX-E223`: A mod's mesh has bone weights that do not add up

Parts of the mesh may shrink or swell slightly when the character moves.

1. If the mesh looks wrong in game, check the mod's Nexus page for an update or disable the mod.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Normalize all weights before export.

### `FX-E224`: A mod's model is missing a detail level

The model has no full-detail version, or skips a detail level, so it may vanish at some distances.

1. If the mesh looks wrong in game, check the mod's Nexus page for an update or disable the mod.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Provide LOD 0 and every LOD in between.

### `FX-E225`: A mod's model looks different at different distances

Its detail levels use different materials or bones, so it can pop or change look as you move away.

1. If the mesh looks wrong in game, check the mod's Nexus page for an update or disable the mod.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Use the same materials and bones on every LOD.

### `FX-E226`: A mod's mesh does not fit its material

The material's shader cannot read the mesh's vertex data, which shows as black or exploded geometry.

1. If the mesh looks wrong in game, check the mod's Nexus page for an update or disable the mod.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Export with the layout the material expects, or bind a matching material.

### `FX-E227`: A mod's mesh has no texture coordinates

Textures on that mesh will look like one flat color.

1. If the mesh looks wrong in game, check the mod's Nexus page for an update or disable the mod.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Unwrap the mesh or transfer UVs from the original before export.

### `FX-E228`: A mod's mesh has no tangents

Surface detail (normal maps) on that mesh will be lit wrongly.

1. If the mesh looks wrong in game, check the mod's Nexus page for an update or disable the mod.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Export tangents.

### `FX-E229`: A body mod does not match the body type it says it is for

Outfits or parts made for that body type may show gaps or not follow the body.

1. If the mesh looks wrong in game, check the mod's Nexus page for an update or disable the mod.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Start from the family's reference body and keep its bones and seam vertices.

### `FX-E230`: A mod's mesh has broken triangles

Some triangles have no area. Usually harmless, but they can cause lighting glitches.

1. If the mesh looks wrong in game, check the mod's Nexus page for an update or disable the mod.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Merge by distance and delete degenerate geometry.

### `FX-E231`: A mod's mesh has invalid data

The mesh contains invalid numbers or indices; the game can crash or draw spikes across the screen.

1. If the mesh looks wrong in game, check the mod's Nexus page for an update or disable the mod.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Re-export the mesh; apply transforms and clean it up.

### `FX-E232`: A mod's mesh has a wrong bounding box

The game may hide the mesh when it is still on screen.

1. If the mesh looks wrong in game, check the mod's Nexus page for an update or disable the mod.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Recompute bounds on export.

### `FX-E233`: Two mods spell the same file differently

Two file paths differ only in capital letters. Windows treats them as one file, so which one wins is unpredictable.

1. If something looks wrong, disable one of the two mods named in the message.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Spell the path exactly like the game's own file.

### `FX-E234`: A mod's mesh uses a bone nobody adds to the character

The mesh is rigged to an extra bone that cannot be added to the skeleton, so parts of it would not move.

1. If the mesh looks wrong in game, check the mod's Nexus page for an update or disable the mod.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Parent every extra bone to a bone of the target skeleton and use plain names; fablex declares it on build.

### `FX-E235`: A mesh file does not follow the export conventions

The glTF file has something the mesh compiler cannot turn into a game mesh as it is.

1. This only appears while building a mod. Ask the mod's author if you see it.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Follow the glTF conventions page (triangles, _LOD names, applied transforms, materials, shape keys named after morph channels).

### `FX-E236`: A mod ships a test mesh the game cannot load

The mesh was built in FableExt's synthetic test layout, which exists only for testing the tools.

1. Disable the mod and check its Nexus page for a fixed version.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Rebuild the mesh with a game layout (fablex mesh build without --layout synthetic-v1).

### `FX-E240`: A mod's new-item file cannot be read

One of the mod's content/*.json files is broken or does not match the format. The items in it are skipped; the rest of the mod still loads.

1. Check the mod's Nexus page for a fixed version.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Fix the file so it matches schemas/content.schema.json; `fablex check` shows the file and the problem.

### `FX-E241`: A mod declares an item or file under another mod's name

New items must be named `<mod_id>:<name>` with the mod's own ID, and new files can only go in its own new_assets/ folder. The item or file at fault is skipped.

1. Check the mod's Nexus page for a fixed version.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Write just the item name (core adds your mod_id), keep each name unique, and put new files in your own new_assets/. Use `extend` to add data to another mod's item.

### `FX-E242`: A new item needs something that is missing

A new item copies another item, uses a file, or extends an item that is not there: usually a mod it builds on is missing or disabled. That item is skipped.

1. Install and enable the mods listed on the item mod's Nexus page as requirements.
2. Run `fablex check` to see which item and which reference.
3. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* List every mod whose items or files you use under dependencies, and check template IDs and asset paths.

### `FX-W243`: Two mods change the same detail of an item

Both mods set the same value on one new item. The mod later in the load order wins; the item still works.

1. Nothing to do if the result is what you want.
2. Otherwise move the mod whose value you want lower (later) in your mod manager's load order.

*For the mod's author:* If your mod should not override the other, use a different ext key or ask the other author which one owns it.

### `FX-W244`: A mod replaces another mod's new file

A mod ships its own copy of a file another mod added, such as a retexture of a new sword. The copy from the mod later in the load order is used.

1. Nothing to do if this is a retexture or patch you installed on purpose.
2. If the replacement is not used, place the replacing mod after the original in your load order.

*For the mod's author:* Add the original mod to your dependencies so your replacement always loads after it.

### `FX-W245`: A save knows a new item by a different number

This save was made on another PC, or before FableExt's list of new items was reset, and one item number does not match. That item may be missing or show as something else in this save.

1. Do not delete FableExtMods/_runtime/content_ids.json; it keeps new items stable between saves.
2. If you moved saves from another PC, copy that PC's content_ids.json too.
3. If that does not help, report the problem to FableExt with FableExtMods/_runtime/logs/fablex.jsonl: https://fablex.dev/getting-started/help/

### `FX-E246`: A new item could not be created in the game

The game refused a new item, or the item it copies does not exist in this game version. That item (and items that copy it) are missing; the rest of the mod works.

1. Update the mod and FableExt; the game may have changed.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Check that the template is a base item `fablex.inventory.known_items()` lists, and read the reason in the log line.

### `FX-I247`: New items will appear once this game version is supported

Mods declare new items, but FableExt cannot create items on this game version yet. Mods can still read them with fablex.content.

### `FX-W248`: Mod content IDs were reallocated for a new engine ID range

The engine bridge's content ID range or scheme changed since the last run, so FableExt assigned fresh engine numbers in _runtime/content_ids.json. Co-saves store full namespaced IDs and remain valid.

### `FX-W250`: Two mods both override the same game formula

More than one active mod replaces the base value on the same pipeline seam (for example shop prices). By default the mod later in load order wins.

1. Nothing to do if the later mod's formula is the one you want.
2. Otherwise pin the winner under `[pipelines.winners]` in FableExtMods/_config/fablex.toml, or disable one of the mods.

*For the mod's author:* Prefer `add` and `multiply` over `override` so mods compose without conflicting.

### `FX-I251`: One mod's pipeline override takes precedence over another

More than one mod declares an override on the same pipeline seam, and either priority or `[pipelines.winners]` picks the winner.

### `FX-E252`: A mod tried to override a pipeline seam it did not declare

A mod attempted to register a strong override on a value pipeline without listing that seam in manifest.json `pipeline_overrides`. That registration was refused.

1. Check the mod's Nexus page for an update.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Add the seam name to `pipeline_overrides` in manifest.json, or switch to `add`, `multiply`, or a weak override.

### `FX-E302`: FableExt could not find part of the game on this version

The game was probably updated and some game code moved. Mods that use that code are switched off; the rest keep working.

1. Install the newest ID table for your game version (a separate download on FableExt's Nexus page), or update FableExt.
2. If you just updated the game, a new ID table may not be out yet. See https://fablex.dev/getting-started/game-updates/
3. If that does not help, report the problem to FableExt with FableExtMods/_runtime/logs/fablex.jsonl: https://fablex.dev/getting-started/help/

*For the mod's author:* Nothing to do in your mod; the address library is updated centrally.

### `FX-E303`: FableExt found more than one possible match for a piece of game code

FableExt refuses to guess, so it did not use that piece of game code. Mods that need it may be switched off.

1. Update FableExt to the latest release.
2. If that does not help, report the problem to FableExt with FableExtMods/_runtime/logs/fablex.jsonl: https://fablex.dev/getting-started/help/

### `FX-E304`: A mod was switched off because your game version is not supported yet

The mod needs a piece of game code that FableExt has not found on your game version yet. Only that mod is off; the others keep loading.

1. Install the newest ID table for your game version (a separate download on FableExt's Nexus page).
2. Check the mod's Nexus page for an update.
3. `fablex doctor` tells you whether your game version is in FableExt's table.

*For the mod's author:* List only the IDs you really need in `requires_ids`.

### `FX-E305`: A native plugin probably reads game data at fixed offsets

The plugin uses address IDs in an area where FableExt has field IDs, but declares none. Fixed offsets break when a game patch moves a field, even though the plugin still loads.

1. Read fields with resolve_field (Rust: HostApi::resolve_field) and list the field IDs in requires_ids.
2. See the address library reference: field offsets.

### `FX-E310`: The in-game overlay is off on purpose

The overlay (settings menu, console and warnings) is off because of safe mode or `ui.overlay_enabled = false`, or because the last three starts of the game did not finish. Mods still work. A warning about mod save data that the game could not show appears in a Windows message at the next start.

1. To turn the overlay on again, remove the line `overlay_enabled = false` under `[ui]` in FableExtMods/_config/fablex.toml.

### `FX-E312`: The graphics driver reset while the game was running

Windows reported that the GPU was removed or reset. This is usually a driver, overclock or overlay problem rather than a mod.

1. Update your graphics driver and undo any GPU overclock.
2. Turn off other overlays (ReShade, RivaTuner, Discord, frame generation tools) and try again.
3. Turn off the FableExt overlay: `overlay_enabled = false` under `[ui]` in FableExtMods/_config/fablex.toml.
4. If that does not help, report the problem to FableExt with FableExtMods/_runtime/logs/fablex.jsonl: https://fablex.dev/getting-started/help/

### `FX-E401`: A Lua mod hit an error

A script mod hit an error, so FableExt skipped that one call. The game and other mods keep running. If the errors keep coming, FableExt pauses the mod for a while, and then turns it off until the game restarts.

1. Check the mod's Nexus page for an update.
2. Disable the mod if it keeps happening.
3. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Fix the error at the file and line in the traceback; `local variables` shows the values there. Three errors within 600 frames suspend the mod (FX-W430); repeated suspensions quarantine it. Hot reload starts it again with a clean record.

### `FX-E402`: A Lua mod used too much memory or time and was turned off

A script mod was using too much memory or slowing your game down too much, so FableExt turned it off until the game restarts to protect your game.

1. Check the mod's Nexus page for an update.
2. Disable the mod if it keeps happening.
3. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Spread work across frames with `fablex.task`, or raise `lua_limits` if the cost is justified.

### `FX-E403`: FableExt could not save or load its extra save data

Mods keep their own data in one `.fablex` file for each game save, in the folder FableExtMods/_saves. A failed read can start mods with empty data. A failed backup or write can leave the previous co-save in place.

1. Check that your disk has free space and that the FableExtMods folder is not read-only or blocked by antivirus or cloud sync.
2. Damaged files are kept next to the co-save as `.fablex.corrupt` or `.fablex.unread`, with a number when there are several. You can move or delete them. If FableExt cannot make such a copy, it does not write to that slot.
3. If that does not help, report the problem to FableExt with FableExtMods/_runtime/logs/fablex.jsonl: https://fablex.dev/getting-started/help/

### `FX-E404`: A Lua mod uses an old FableExt function

The mod calls a function that has a newer replacement. It still works; this is a note for the mod's author.

1. Nothing to do. The mod keeps working.
2. If you want the note gone, check the mod's Nexus page for an update.

*For the mod's author:* Switch to the replacement named in the message. Deprecated functions keep working for at least six months; see the stability policy.

### `FX-E405`: A mod's DLL crashed the game

A native (DLL) mod crashed. FableExt wrote a crash report that names the mod.

1. Disable the mod named in the crash report.
2. Send the crash_report_*.zip from FableExtMods/_runtime/crash_reports/ to that mod's author.
3. Check the mod's Nexus page for an update.

*For the mod's author:* Read `SUMMARY.txt` and `attribution.json` in the crash report: they name the callback that faulted. With the optional crash watcher installed, the report also has a `crash.dmp` to open in a debugger.

### `FX-E406`: A mod's DLL reported an error, or a DLL it needs is missing

A native (DLL) mod reported that something went wrong, and the game keeps running. `fablex check` and `fablex doctor` use the same code when a mod's DLL needs another DLL that is not installed: that mod's DLL then fails to load.

1. Check the mod's Nexus page for an update, or for another file it says to install.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Look up the `FablexStatus` code in the log next to your `mod_id`. For a missing DLL, ship it in `plugins/` beside your plugin, or link it statically.

### `FX-E407`: A mod was switched off while the game started

FableExt turned off one mod (and mods that need it) because of another problem. The message lists the reason code; the other mods loaded normally.

1. Look up each code listed in the message on https://fablex.dev/getting-started/troubleshooting/ and follow its steps.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Fix the cause code listed with the disabled mod.

### `FX-E408`: FableExt stopped after an internal error

Something inside FableExt itself failed while the game started or ran, so FableExt switched off for this session. No mods run until you restart the game.

1. Restart the game.
2. If it keeps happening, set `runtime = "fablex"` under `[core]` in FableExtMods/_config/fablex.toml to use FableExt's own runtime instead.
3. If that does not help, report the problem to FableExt with FableExtMods/_runtime/logs/fablex.jsonl: https://fablex.dev/getting-started/help/

### `FX-E409`: A save holds newer mod data than the installed version of that mod

This save was written by a newer version of the named mod (`cosave.schema` is higher than the version currently installed). FableExt disabled that mod for this save and kept its saved data parked and untouched.

1. Update the named mod to the version that wrote this save.
2. Or load an older save made before you upgraded that mod.

*For the mod's author:* Increment `cosave.schema` in `manifest.json` whenever your co-save layout changes in a way older versions of your mod cannot read.

### `FX-E501`: FableExt is switched off by its kill switch

Someone (maybe you, maybe a troubleshooting guide) turned FableExt off. No mods load.

1. Delete FableExtMods/_config/DISABLE_FABLEX if it exists.
2. Set `kill_switch = false` under `[safety]` in FableExtMods/_config/fablex.toml.
3. Remove the FABLEX_DISABLE environment variable if you set one.

### `FX-E502`: This is the Microsoft Store / Game Pass version of the game

FableExt only supports the Steam version of Fable. Store and Game Pass installs are protected and FableExt stays off there.

1. Use the Steam version of the game.

### `FX-E503`: Anti-cheat is running, so FableExt switched itself off

FableExt is single-player only and never runs next to anti-cheat.

1. Start the game in offline / single-player mode without anti-cheat.
2. If that does not help, report the problem to FableExt with FableExtMods/_runtime/logs/fablex.jsonl: https://fablex.dev/getting-started/help/

### `FX-W503`: Anti-cheat files are installed but not running

The game ships anti-cheat files, but they were not loaded this session, so FableExt runs normally and keeps checking.

### `FX-E504`: The game is online, so FableExt switched itself off

FableExt is single-player only. It switches itself off when the game was started with an online option (such as `-online`). It cannot detect an online session started from inside the game yet, so do not use FableExt online.

1. Restart the game and play offline.

### `FX-E601`: A mod's character data file is broken

One of the mod's character files (character/tags.json, character/bodies.json or character/morphs.json), or your character exclusion list, has a mistake. That whole file is ignored, so the bodies or tags it adds do not appear.

1. Check the mod's Nexus page for an update.
2. If the message names FableExtMods/_user/character_exclusions.json, fix or delete that file; nothing is excluded until it reads cleanly.
3. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Validate the file against `schemas/character_tags.schema.json`, `schemas/character_bodies.schema.json` or `schemas/character_morphs.schema.json`; IDs you declare must be `<your mod_id>:<name>`.

### `FX-E602`: A mod refers to a body, family, tag, morph channel or file that is not there

A mod's character data names something no installed mod provides, or a file it does not ship. The part that refers to it is left out; the rest of the mod works.

1. If the message names another mod's family or package, install that mod (it is usually listed as a requirement on the Nexus page).
2. Otherwise reinstall the mod; a file may be missing from the download.
3. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Ship every file a package lists, spell IDs exactly, and list the framework that declares your family in `dependencies`.

### `FX-E603`: A body mesh uses bones its body family does not have

A body package is skinned to bones its family does not declare, so outfits made for that family would not follow it. The package is left out.

1. Check the mod's Nexus page for an update.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Skin the mesh only to the family's bones, or ask the family's author to add the bone; `fablex mesh check --family` shows which bones.

### `FX-W604`: An outfit does not fit the body a mod picked

An actor wears an outfit made for a different body family than the body a mod chose, so FableExt keeps the game's own body for that actor instead of showing a broken outfit.

1. Nothing breaks. To get the modded body on that actor, use an outfit made for its body family, or a conversion from the outfit's Nexus page.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Declare the families your outfit really fits in `fits`, or pick packages of a family the outfit fits.

### `FX-W610`: Two mods want to choose the body of the same characters; one wins

Two body distribution mods have rules for the same characters. The winner is named in the message (higher priority, then the more specific rule, then the mod later in your load order). Neither mod is turned off.

1. Nothing to do if the result is what you want.
2. To let the other mod win, move it lower in your mod manager's load order.
3. `actor explain` in the in-game console shows which mod and rule chose a character's body.

*For the mod's author:* Target templates or tags as narrowly as you can, and use `priority` only for deliberate overrides.

### `FX-E611`: Two mods both claim the same characters exclusively

Two mods each say they must be the only one choosing these characters' bodies. One claim is refused; the message names both mods.

1. Choose one of the two mods and disable the other, or exclude the shared characters from one of them.
2. Look on both mods' Nexus pages for a compatibility note.
3. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Claim actors exclusively only when your mod cannot work alongside another; check `fablex.bodies.get` before assigning.

### `FX-W612`: A saved body choice names a body that is no longer installed

Your save remembers a body chosen for a character, but the mod that provided that body is not installed. The character shows the game's own body. Nothing is lost: reinstall the mod and the choice comes back.

1. Reinstall the body mod named in the message, or choose a new body for that character in the framework mod's menu.

### `FX-I613`: A character is on your exclusion list

FableExt keeps every body, tag rule and character mod away from this character because your exclusion list (FableExtMods/_user/character_exclusions.json) names it, its template or one of its tags.

### `FX-I001`: FableExt started (stage 0)

The proxy DLL loaded FableExt, read its config and checked your mods. If you see this line, the install is working.

### `FX-I002`: Game version identified

FableExt recorded which game version you have.

### `FX-I003`: FableExt is fully running (stage 1)

Scripts and DLL mods are loaded.

### `FX-I004`: The game world is ready

Mods received their "world ready" event.

### `FX-I005`: Mods were reloaded without a broken DLL mod

A DLL mod failed to load, so FableExt rebuilt the mod set without it. See the FX-E407 line for which mod.

### `FX-I006`: The game exited

FableExt logged the game's exit code and how far it got.

### `FX-I007`: The game replaced the crash handler; FableExt put its own back on top

Normal. FableExt writes its crash report first and then lets the game's own handler run.

### `FX-I010`: Loading a mod's DLL

Normal.

### `FX-I020`: A script mod was reloaded

Normal while a mod author is working on a mod.

### `FX-I030`: Mod save data written

Normal; it happens each time the game saves.

### `FX-I031`: Mod save data loaded

Normal; it happens each time a save is loaded.

### `FX-I032`: Saved data for characters that are gone was cleaned up

Normal. Mods' notes about characters that no longer exist in your world were removed when the game saved.

### `FX-I033`: Saved data of an uninstalled mod was removed

Normal. A mod you removed some time ago left data in your saves; after enough saves without it, that data was cleaned up.

### `FX-I034`: Mod save data re-paired by save content

The save file was renamed, copied, or rotated, so FableExt matched it to the co-save in the same folder written for those exact save bytes.

### `FX-I035`: Interrupted mod save data adopted on load

A previous save was interrupted after writing its pending co-save. FableExt verified the timestamps and bound that pending co-save to this save on load.

### `FX-W036`: Mod save data does not match this save's bytes

The slot's .fablex co-save was written for different save bytes (for example, the save was replaced or copied without its matching co-save). FableExt followed `[cosave] on_unpaired` and notified mods via `fablex.cosave.pairing()`.

1. When backing up saves or moving them to another PC, copy the folder FableExtMods/_saves too.
2. Set `on_unpaired = "start_empty"` under `[cosave]` in FableExtMods/_config/fablex.toml if you prefer fresh mod state instead of loading stale data.

*For the mod's author:* Check `fablex.cosave.pairing()` or the `pairing` field of `fablex.game.loaded` to handle `"stale"` co-saves safely.

### `FX-W037`: Old parked mod save data was evicted to stay under the size limit

Uninstalled mods' parked co-save data grew past `[cosave] parked_bytes_max` (16 MiB by default), so FableExt evicted the least-recently-seen uninstalled mod's parked data.

1. If you plan to reinstall removed mods later and want a larger buffer, raise `parked_bytes_max` under `[cosave]` in FableExtMods/_config/fablex.toml.

*For the mod's author:* Keep co-save payloads compact so parked data stays well within the shared 16 MiB budget.

### `FX-I040`: The in-game self-test is on

A test setting is on. Players should not see this.

1. Set `enabled = false` under `[selftest]` in FableExtMods/_config/fablex.toml.

### `FX-I050`: The in-game console is ready

The message names the key that opens it.

### `FX-I051`: The object explorer is ready

The message names the key that opens it.

### `FX-I060`: FableExt hooked a game save, load, world-loaded or update function

Normal. Mod save data and world-ready events now come straight from the game.

### `FX-W001`: FableExt is staying off inside this program

The program that loaded FableExt is not the game (for example a launcher or crash reporter), or it is not in `boot.allowed_exes`. That is normal for helper programs.

1. If this names the game's own .exe, fix or remove `allowed_exes` under `[boot]` in FableExtMods/_config/fablex.toml.

### `FX-W002`: The game's .exe has no version number

Mods that only support certain game versions cannot be checked, so they all load.

### `FX-W003`: FableExt never saw the game draw a frame

Scripts will not run. This usually means another overlay or graphics wrapper got in the way, or the game is not using DirectX 12.

1. Turn off other overlays and graphics wrappers (ReShade, dxgi.dll / d3d12.dll mods) and try again.
2. If that does not help, report the problem to FableExt with FableExtMods/_runtime/logs/fablex.jsonl: https://fablex.dev/getting-started/help/

### `FX-W004`: The runtime setting was not used

`[core] runtime` in FableExtMods/_config/fablex.toml has a value that isn't "fablex" or "sledgehammer". FableExt runs on the default ("sledgehammer"), and mods work as usual.

1. Remove `runtime` under `[core]` in FableExtMods/_config/fablex.toml, or set it to "sledgehammer".

### `FX-W005`: The settings file has a mistake

FableExt could not read FableExtMods/_config/fablex.toml, so it runs with its default settings, or the file has a setting that FableExt does not know, which does nothing. The message says which. Mods work as usual.

1. Open FableExtMods/_config/fablex.toml in Notepad and fix the line named in the message. If it suggests a name, use that one. Text needs "quotes"; true, false and numbers don't.
2. Not sure what is wrong? Rename the file; FableExt makes a new one with the default settings at the next start.

### `FX-W050`: The console hotkey setting is invalid

The key in `ui.console_hotkey` is not valid or is already used, so the default key (Grave / `~`) is used.

1. Fix `console_hotkey` under `[ui]` in FableExtMods/_config/fablex.toml, for example "F1".

### `FX-W051`: The object explorer hotkey setting is invalid

The key in `ui.explorer_hotkey` is not valid or is already used, so the default key (F9) is used.

1. Fix `explorer_hotkey` under `[ui]` in FableExtMods/_config/fablex.toml, for example "F8".

### `FX-W060`: FableExt could not safely handle mod save data

FableExt could not verify a recovery marker or pending co-save, hook a save or load function, identify the save file, or capture mod data before another world loaded. An unknown load path pauses new mod saves until a load identifies the file. A failed inventory operation pauses new saves until a successful reload. An incomplete mod scan only defers cleanup of inactive owners. Repair the mod folder layout, permissions or links and restart to resume cleanup.

1. For recovery or pending file warnings, use another slot and follow https://fablex.dev/getting-started/troubleshooting/#protect-saves-during-recovery
2. If that does not help, report the problem to FableExt with FableExtMods/_runtime/logs/fablex.jsonl: https://fablex.dev/getting-started/help/

### `FX-W070`: The game was updated and FableExt's ID table has not caught up

Fable updated itself to a version this FableExt release does not list yet. FableExt searched for the game code it needs; mods that need code it could not find are switched off, and the rest keep working.

1. Check the supported game versions and the new ID table at https://fablex.dev/getting-started/game-updates/.
2. Install the new ID table (or FableExt update) when it is out; you do not need to reinstall your mods.
3. To avoid this next time, set Steam to update Fable only when you launch it, and launch through Steam offline mode until FableExt supports the update.

### `FX-W080`: FableExt skipped native mods because the last starts did not finish

The last two game starts crashed or closed before the first frame finished with mods loaded, so FableExt's boot-loop guard automatically skipped native (DLL) plugins on this launch to get you back into the game. If that start does not finish either, the next one runs without any mods and without the in-game overlay. One healthy start clears the guard.

1. Run `fablex doctor` to see if a crash report blames a specific native mod.
2. Disable or update recently installed native (DLL) mods, then start the game once to clear the guard automatically.

### `FX-W081`: Boot safe mode is active (mods or native plugins skipped)

FableExt started with `[boot] safe_mode` or `Start-FableExt-SafeMode.cmd` active, so all mods (`no_mods`) or native plugins (`no_native`) were skipped for this session.

1. In `no_mods`, use a separate save slot. Before restarting, check for FX-W060 and follow https://fablex.dev/getting-started/troubleshooting/#protect-saves-during-recovery
2. The safe mode launcher applies once. For persistent safe mode, set `safe_mode = "off"` under `[boot]` in FableExtMods/_config/fablex.toml.

### `FX-W090`: Some log lines were dropped during a logging burst

The background log writer queue filled up while mods or the runtime logged heavily, so excess lines were dropped instead of stalling the game's render thread.

1. Nothing to do unless you are debugging a chatty mod.

*For the mod's author:* Avoid logging every frame inside `on_tick`; log state transitions or gate debug logging behind a config flag.

### `FX-W091`: The session log reached its size cap

FableExtMods/_runtime/logs/fablex.jsonl reached its per-session byte limit, so further log lines are suppressed until the next launch.

1. Check earlier lines in fablex.jsonl to see which mod is logging repeatedly.

*For the mod's author:* Avoid logging every frame inside `on_tick`.

### `FX-W110`: A mod published an API it did not declare

The API works, but other mods cannot list it as a requirement. Nothing changes for your game.

1. Nothing to do as a player.

*For the mod's author:* Add the interface name and version to `provides` in manifest.json.

### `FX-W111`: A mod's API call failed

One mod asked another for something and the answering mod hit an error. Both keep running; the feature that asked may not work.

1. If a feature stops working, update both mods named in the message.
2. If that does not help, send FableExtMods/_runtime/logs/fablex.jsonl (and the newest crash_report_*.zip, if the game crashed) to the mod's author on its Nexus page.

*For the mod's author:* Check the error in the log; validate arguments in your handlers and return clear errors.

### `FX-W405`: A native plugin's error was handled, so it is not blamed

A native plugin hit an error, but the game or FableExt handled it and kept running. FableExt no longer blames that plugin, so a later, unrelated crash is not pinned on it.

*For the mod's author:* If you see this often, the plugin is faulting inside a guarded call: check `recent_logs.jsonl` for what ran just before.

### `FX-W406`: A native plugin links the Visual C++ runtime dynamically

The native plugin imports `VCRUNTIME140*.dll` or `MSVCP140*.dll`. Players without the matching Visual C++ Redistributable installed will fail to load it with Windows error 126.

1. If this mod fails to load, install the Microsoft Visual C++ 2015-2022 Redistributable (x64), or ask the mod author to rebuild with static CRT.

*For the mod's author:* Link the CRT statically: use `/MT` (`CMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded`) for C++ plugins or `-C target-feature=+crt-static` for Rust plugins.

### `FX-W410`: A Lua mod took too long in one frame

That frame's work for the mod was cut short. The mod keeps running; three of these close together pause it for a while (FX-W430), and if it keeps happening it is turned off (FX-E402).

1. If your game stutters, try disabling the mod named in the message.

*For the mod's author:* Move the long loop into `fablex.task`. A task is paused at the limit and continues in the next frame.

### `FX-W411`: A Lua mod is slow, so it runs less often

To keep your frame rate up, FableExt now runs this mod every 2nd, 4th or 8th frame.

1. Nothing to do unless the mod misbehaves; then disable it or report it.

*For the mod's author:* Profile your `on_tick` and move heavy work into tasks.

### `FX-I411`: A slowed-down Lua mod is fast again

Normal.

### `FX-W412`: Lua mods used the whole frame budget

Some script mods ran a frame late. Normal with many script mods; only a problem if you notice stutter.

1. If the game stutters, try disabling script mods one at a time.

### `FX-W413`: A native plugin is slow

The named mod's native plugin has used more time per frame than `lua.slow_mod_ms` (1 ms by default) for 120 frames in a row. FableExt only reports this: it cannot run a native plugin less often. Shown once per session.

1. If your game stutters, try disabling the mod named in the message.

*For the mod's author:* Run `perf` in the console: it shows your average, last and peak time per frame and which call was slowest. Time inside your own hooks is not included.

### `FX-I414`: The game calls a hooked function from several threads

Normal. A Lua mod changes a game function that the game calls from more than one of its threads.

### `FX-W414`: A Lua mod missed some game calls

The named mod changes a game function, but other Lua code was running when the game called it. Those calls went on without the mod's change.

1. Nothing to do unless the mod misbehaves; then report the log to its author.

*For the mod's author:* Run `hooks` in the console to see how many calls were skipped. Keep callbacks short, move heavy work into tasks, and don't hook functions that the game calls thousands of times per frame.

### `FX-W415`: A Lua function looks like a callback but is never called

FableExt calls a mod's callbacks by their exact global name. The named function has a different name, or is `local`, so its code never runs.

1. Nothing to do. Report it to the mod's author if a feature of the mod seems to be missing.

*For the mod's author:* Use the exact name from the message, such as `on_world_ready` or `on_tick`, without `local` in front. If it is your own function, call it somewhere or give it a name that does not look like a callback.

### `FX-W420`: A mod exceeded a co-save data limit

The mod's save data per character, or in total, hit FableExt's limit, so that write was refused. Your saves are fine.

1. If a mod misbehaves, report it. Advanced: limits are `actor_limit_kib`, `mod_actor_limit_mib` and `mod_total_limit_mib` under `[cosave]` in FableExtMods/_config/fablex.toml.

*For the mod's author:* Use the perf console command to inspect actor and combined usage. Remove obsolete keys or shrink stored values.

### `FX-W430`: A mod was temporarily suspended after repeated errors

The supervisor paused the named mod for a short window after repeated faults so the rest of the game keeps running. Its registrations and co-save data are kept and it will resume automatically.

1. Keep playing; if the mod keeps causing trouble, update or disable it and report the log to its author.

*For the mod's author:* Check the preceding fault entries in `_runtime/logs/fablex.jsonl` and fix the recurring error, invalid call, or slow run.

### `FX-I430`: A suspended mod resumed running

The mod's temporary suspension window ended and the supervisor resumed its callbacks and pipeline handlers.

### `FX-W431`: A mod asset file was refused or disabled as suspected

FableExt skipped mounting one asset file because its content did not match its file extension or because it was served right before three consecutive crashes. The rest of the mod keeps running and the game reads its own copy of that file.

1. Update the mod, or run `fablex doctor --reset-asset-strikes` to try the file again.

*For the mod's author:* Re-export the named asset in the expected ForzaTech format and verify it with `fablex check`.

### `FX-W432`: A mod is off because its plugin crashed the game

The native plugin (DLL) of the named mod crashed the game in an earlier session, so FableExt left the mod out, together with the mods that need it. It loads again on its own when the mod, FableExt or the game is updated.

1. Update the mod, or send its author the crash report from FableExtMods/_runtime/crash_reports.
2. To try it as it is, switch it on in the Mod Status page of the F10 menu, or run `fablex mods enable <mod_id>`, and restart the game.
3. To stop FableExt from doing this, set `skip_crashed_plugins = false` under `[safety]` in FableExtMods/_config/fablex.toml.

*For the mod's author:* Open `crash.dmp` from the report named in the log and fix the fault. A rebuilt DLL loads again at once.
<!-- END GENERATED -->
