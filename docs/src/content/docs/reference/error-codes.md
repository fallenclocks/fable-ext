---
title: Error code catalog (FX-E*)
description: The technical details of every FX code that fablex check, the runtime and the Mod Organizer 2 plugin can report.
---

If you are a player, use [Troubleshooting](/getting-started/troubleshooting/) or `fablex explain <code>` instead. They explain the same codes without the technical detail. A test checks that both lists have the same codes.

Every problem that FableExt reports (`fablex check --json`, the runtime's JSONL logs, and `mo2-plugin/fablex_diagnose.py`) has the same six fields:

- `code`: Identifier matching `^FX-[EWI][0-9]{3}$`. Codes checked before or outside the game (`FX-E1xx` to `FX-E5xx`) always use the `E` form, with `severity` saying whether it is an error or a warning; runtime log codes use `FX-W` (warnings) and `FX-I` (info), and the character registry codes `FX-?6xx` carry their default severity in the letter
- `severity`: `"error"`, `"warning"`, or `"info"`
- `what`: a short summary of the problem
- `mods`: the `mod_id` of each mod involved
- `why`: the technical cause
- `how_to_fix`: what to do about it (plus an optional `location`)

## `FX-E1xx`: manifest, schema & load order

| Code | Severity | Meaning | How to Fix |
| :--- | :--- | :--- | :--- |
| `FX-E101` | `error` | Invalid `manifest.json` against [`manifest.schema.json`](/schemas/manifest.schema.json) or invalid `mod_id` / directory mismatch. As a `warning`: the mod is installed in more than one folder. The highest version is used (of equal versions, the folder named after the mod). | Ensure `schema_version` is `1`, `mod_id` matches `^[a-z0-9][a-z0-9_-]{1,63}$` and the folder name, and required fields exist. |
| `FX-E102` | `error` | Missing or SemVer-incompatible dependency declared in `dependencies` (or incompatible `optional_dependencies`). | Install the missing dependency or update the SemVer constraint in `manifest.json`. |
| `FX-E103` | `error` | Active Fable Steam build does not satisfy `game_build_range`. | Update the mod for the active game build or adjust `game_build_range` if verified compatible. |
| `FX-E104` | `error` | Dependency or `load_after` cycle detected in the mod graph. | Break the cycle between the listed `mods` by removing or relaxing a circular `dependencies` / `load_after` edge. |
| `FX-E108` | `error` | Unsupported or missing `abi_version` on a mod that ships native plugins (`tiers.plugins`): the target ABI falls outside the host's supported range (`FABLEX_ABI_MIN_MAJOR.FABLEX_ABI_MIN_MINOR`..=`FABLEX_ABI_MAJOR.FABLEX_ABI_MINOR`). Lua and data mods are not checked. | Follow the diagnostic's advice: update the mod if its ABI is below the host's supported range, or update FableExt if the mod targets a newer ABI. |
| `FX-E109` | `error` | One or more `required_domains` (`character`, `ui`, `economy`, `npc_social`, `combat`, `world`) are unavailable or degraded. | Wait for an updated `forzatech-bridge` adapter or make the domain optional at runtime via `query_domain`. |
| `FX-E110` | `error` | A `requires_interfaces` entry is not met: no active mod provides that interface (the providing mod is missing or disabled, or its manifest does not list the name under `provides`), or the provided version does not satisfy the requirement. | Install or enable the providing mod, or update it to a version whose `provides` entry matches the requirement. |
| `FX-E111` | `error` | A `required_capabilities` entry is not offered by the running engine bridge (for example `actors.identity` before the actor layer exists). | Update FableExt, or drop the capability from `required_capabilities` and check `fablex.has(name)` at runtime instead. |
| `FX-E112` | `error` | Invalid `fablex_load_order.json` against [`load_order.schema.json`](/schemas/load_order.schema.json). | Regenerate `fablex_load_order.json` via MO2 (`fablex_mo2_sync.py`) or `fablex check`, or remove it to use standalone fallback. |
| `FX-E113` | `error` | Invalid `config.ui.toml` settings description: TOML syntax error, violation of [`config_ui.schema.json`](/schemas/config_ui.schema.json), or internal inconsistency (duplicate ids or keys, `min` above `max`). | Fix `config.ui.toml` to match the schema; see [Settings description schema](/reference/settings-schema/). |
| `FX-E114` | `error` | A `config.ui.toml` setting disagrees with `config.defaults.toml` (key missing, wrong type, default outside bounds or not a declared option), or `config.defaults.toml` cannot be read. One diagnostic per offending setting. | Align the setting's key, type, bounds or options with `config.defaults.toml`, or add the missing default. |
| `FX-E115` | `warning` | Two enabled mods bind the same key chord by default, or a mod's default uses a key FableExt keeps for itself (`Grave` for the console, `F10` for the settings menu, `F9` for the object explorer). Checks manifest `keybinds` and `keybind` settings in `config.ui.toml` (their defaults). Key names are compared after parsing, so `ctrl+f8` and `Ctrl+F8` match. | Change one default, or give players a `keybind` setting so they can rebind it in the settings menu. |
| `FX-E116` | `error` | Mod's `requires_fablex` SemVer range is not satisfied by the running FableExt version (checked in a lenient first pass before strict schema parsing). | Update FableExt to a release matching `requires_fablex`; the mod is skipped for the session and is not broken. |
| `FX-E117` | `error` | At runtime, `manifest.json` contains a field this FableExt version does not recognize ("this mod may need a newer FableExt"). `fablex check` continues to report unknown fields strictly as `FX-E101`. | Update FableExt to the latest release; the mod stays disabled until then so unrecognized fields are never silently ignored. |

## `FX-E2xx`: VFS & patch conflicts

| Code | Severity | Meaning | How to Fix |
| :--- | :--- | :--- | :--- |
| `FX-E201` | `error` | Invalid `.patch.json` against [`patch.schema.json`](/schemas/patch.schema.json) or forbidden positional `[N]` selector. | Replace positional `[N]` indexing with attribute-keyed predicates such as `Items/Weapon[@id='sword_iron']`. |
| `FX-E202` | `error` | Typed binary coercion failure when applying a patch operation (`i32`, `f32`, `bool`, `vec3`, `string`, `hash`). | Match the target ForzaTech attribute's underlying type or fix `value_type` and `value`. |
| `FX-E203` | `error` | Invalid or corrupt ForzaTech asset header detected in `assets/` (`.modelbin`, `.swatchbin`, `.bxml`, `.str`, `.zip`/`.minizip`, `.slt`). | Re-export the asset or verify it with `fablex inspect`. |
| `FX-E205` | `info` | Two mods both `set` the same value. The later one wins. | Nothing to fix. Reorder the mods to change which one wins, or use `add`/`multiply`, which combine. |
| `FX-E209` | `error` | Two enabled mods cannot be used together: one lists the other under `conflicts`, or they collide on an `exclusive_paths` claim or `exclusive: true` patch target. The game keeps the one that loads first and switches the later one off. | Switch one of the two off, or relax the `exclusive` claim if a composable merge is acceptable. |
| `FX-E210` | `warning` | Later mod's whole-file `assets/` override discards earlier `.patch.json` modifications on the same target. | Move the whole-file override *above* the patch mod in load order, or convert the override into a `.patch.json`. |
| `FX-E214` | `error` / `warning` | Selector matched zero nodes (`expect_matches` defaulted to `1` and `on_missing` was not `"skip"`). | Fix the keyed selector path, or set `"on_missing": "skip"` / `"expect_matches": 0` for optional compatibility patches. |
| `FX-E215` | `error` | Selector matched multiple nodes without `"allow_multi_match": true`. | Narrow the predicate (e.g. `[@id='...' and @tier='2']`) or explicitly set `"allow_multi_match": true`. |
| `FX-E216` | `warning` | Patch targets something that an earlier mod's `remove` operation removed. The patch operation is skipped. | Reorder mods, add a `"when": { "mod_not_loaded": "..." }` guard, or patch before removal. |
| `FX-W217` | `warning` | A patch does nothing, because FableExt can't find or read the file it changes. Reported in the runtime log and by `fablex check --game`. The line names the file and the reason: no such file, a file type that can't be patched, encrypted, or different versions in the game's archives. | Check the `target` path against the game's files. Only `.bxml`, binary `.xml` and `.str` files that are loose or in a plain `.zip` can be patched, and `.slt` databases with [`[database] live_patches`](/architecture/runtime-asset-serving/#patching-a-database-the-game-has-open). |
| `FX-W218` | `warning` | A patch file does not fit the game's own file, for example after a game update, and was skipped as a whole. The rest of the mod keeps running. Reported in the runtime log and by `fablex check --game`. The line names the operation that failed (`FX-E202`, `FX-E214` or `FX-E215`). | Compare the selector and value with the game's current file, or set `"on_missing": "skip"` for optional operations. |
| `FX-W219` | `warning` | A file in `assets/` replaces nothing, because the game has no file with this path. Reported by `fablex check --game`. | Compare the path after `assets/` with the game's files. Put a file that is new on purpose in [`new_assets/`](/reference/new-content/). |

### `FX-E22x`–`FX-E23x`: mesh lint

Reported by `fablex check` and `fablex mesh check` (see [Mesh tools](/reference/mesh-tools/)). Rules `FX-E220` to `FX-E232` run on decoded meshes and on glTF files, so on a game `.modelbin` they only fire once a decoder exists for the file's version; `FX-E233` runs on paths and always fires. `FX-E234` and `FX-E235` come from `fablex mesh check` and `fablex mesh build` on glTF files, and `FX-E236` from `fablex check` on shipped meshes.

| Code | Severity | Meaning | How to Fix |
| :--- | :--- | :--- | :--- |
| `FX-E220` | `error` | A vertex is skinned to a bone index past the end of the skeleton, or to a bone the target skeleton lacks. | Remove or rename the extra vertex groups, or rig the mesh to the target skeleton before export. |
| `FX-E221` | `error` | A vertex of a skinned mesh has no bone influence. | Weight every vertex to at least one bone. |
| `FX-E222` | `error` | A vertex has more non-zero bone influences than the format allows (8 when the decoder does not say). | Limit influences per vertex (Blender: Weights > Limit Total) and normalize. |
| `FX-E223` | `warning` | A vertex's bone weights do not sum to one (tolerance 0.001). | Normalize all weights before export. |
| `FX-E224` | `error` / `warning` | No mesh is drawn at LOD 0 (`error`), or the LOD chain has a gap (`warning`). | Mark full-detail meshes as LOD 0 and provide every LOD in between. |
| `FX-E225` | `warning` | A lower LOD uses different materials than the first LOD, or skins to bones it does not use. | Use the same materials on every LOD and a subset of the same bones. |
| `FX-E226` | `error` | A mesh's vertex layout does not match what its material's shader expects, or the mesh points at a material that does not exist. | Export with the material's layout, or bind a material made for this layout. |
| `FX-E227` | `warning` | A mesh has no UV set. | Unwrap the mesh or transfer UVs from the original. |
| `FX-E228` | `warning` | A mesh with normals and UVs has no tangents, so normal maps light it wrongly. | Export tangents. |
| `FX-E229` | `error` | A body mesh does not fit its body family: wrong declared family, missing family bones, or seam vertices moved. | Start from the family's reference body; keep its bones and seam vertices. |
| `FX-E230` | `warning` | A mesh has zero-area triangles or triangles that repeat a vertex. | Merge by distance and delete degenerate geometry. |
| `FX-E231` | `error` | A mesh has NaN or infinite values, negative weights, indices past the last vertex, or buffers of mismatched length. | Re-export; apply transforms and clean up the mesh. |
| `FX-E232` | `error` | A mesh's bounding box is inverted, non-finite, or does not contain all its vertices. | Recompute bounds on export. |
| `FX-E233` | `warning` | Two shipped asset paths (or a shipped path and the game's) differ only by letter case. Windows treats them as one file. | Spell the path exactly like the game's own file. |
| `FX-E234` | `error` / `warning` | A bone the target skeleton lacks cannot be declared as an extra bone: it has no parent in the skeleton, differs from a skeleton bone only by case, has characters a bone id cannot have, or belongs to a mod that does not declare it. `error` when a vertex is weighted to it, `warning` otherwise. | Parent the bone to a skeleton bone, use plain names; `fablex mesh build --mod` writes the declaration. |
| `FX-E235` | `error` / `warning` | A glTF file breaks the [mesh conventions](/architecture/gltf-conventions/): non-triangle primitives, LOD above 7, a mesh bound to an armature without weights, no meshes (`error`); a part without material, a moved armature (`warning`). | Follow the conventions page; the Blender add-on's export settings already do. |
| `FX-E236` | `error` | A shipped `.modelbin` is in the `synthetic-v1` test layout, which the game cannot load. | Rebuild with a game layout. |

## `FX-?24x`: new items and new files

`fablex check` reports `FX-E240` to `FX-W244`, and the runtime log has `FX-W245` to `FX-I247`. The letter is the default severity. A content problem only skips the record or file at fault and never disables the whole mod. See [New items and files](/reference/new-content/).

| Code | Severity | Meaning | How to Fix |
| :--- | :--- | :--- | :--- |
| `FX-E240` | `error` | A `content/*.json` file cannot be parsed, has an unknown field or schema version, or a record has a bad name, role or `ext` key. | Match `schemas/content.schema.json`. |
| `FX-E241` | `error` | A record ID outside the mod's own namespace, a duplicate ID, or an `assets/` file under `fablex_content/<mod>/` that no mod ships as a new file. | Write bare names; put new files in your own `new_assets/`. |
| `FX-E242` | `error` | A template, asset reference or `extend` target that does not resolve, a template cycle, or a reference to another mod that is not a dependency. | Fix the reference or add the dependency. |
| `FX-W243` | `warning` | Two mods set the same `ext` key on the same record. The later mod in load order wins. | Reorder, or agree on key ownership. |
| `FX-W244` | `warning` | An `assets/` file replaces another mod's new file (or the mod's own). The later mod in load order wins. | Depend on the original mod so the replacement loads after it. |
| `FX-W245` | `warning` | A loaded save holds a content ID row that disagrees with `_runtime/content_ids.json`, or the ledger could not be written. | Keep the ledger with the saves; copy it with saves moved between PCs. |
| `FX-E246` | `error` | The engine refused a new item, its template is missing on this build, or the ledger could not be read or is full. The item and its copies are skipped. | Read the log line's reason; check the template exists. |
| `FX-I247` | `info` | The game's item table is not mapped on this build, so declared items wait (capability `content.items` is off). | None. |
| `FX-W248` | `warning` | The engine bridge's content ID range or scheme changed; FableExt reallocated `_runtime/content_ids.json` under the new scheme. | None (expected when migrating from placeholder ranges to a live game build's range). |

## `FX-?25x`: value pipelines

Reported by `fablex check` and the runtime value pipeline registry ([`fablex.pipeline`](/reference/lua/pipeline/)).

| Code | Severity | Meaning | How to Fix |
| :--- | :--- | :--- | :--- |
| `FX-W250` | `warning` | Two or more mods declare an override on the same value pipeline seam; equal-priority ties fall back to load order unless pinned. | Pin a winner under `[pipelines.winners]` in `_config/fablex.toml`, or use `add`/`multiply` instead of `override`. |
| `FX-I251` | `info` | One mod's pipeline override shadows another via higher priority or a `[pipelines.winners]` pin. | None; adjust `[pipelines.winners]` if you want a different mod to win. |
| `FX-E252` | `error` | A mod attempted to register a strong override on a seam not declared in its manifest's `pipeline_overrides`. | Declare the seam in `manifest.json` `pipeline_overrides`, or use `add`/`multiply` or a weak override. |

## `FX-E3xx`: engine bridge & DX12 overlay

| Code | Severity | Meaning | How to Fix |
| :--- | :--- | :--- | :--- |
| `FX-E302` | `warning` / `error` | Byte-pattern signature failed to resolve on the current Steam build, or the ID table does not list this build. Features that need the missing code report unavailable. | Install the ID table for this game build. ID table maintainers: see the [Patch-day runbook](/architecture/patch-day-runbook/). |
| `FX-E303` | `warning` | A byte-pattern signature matched more than once, so FableExt refused to guess an address. The report lists the first matching RVAs. | Lengthen the pattern, add a `string_ref` or `vtable_slot` signature for the ID, or wait for an updated ID table. |
| `FX-E304` | `warning` | A mod was disabled because an address-library ID listed in its `requires_ids` did not resolve on this game build. Other mods keep loading. | Install the ID table for this game build (`fablex-ids.json`), or wait for the mod author to support it. |
| `FX-E305` | `warning` | `fablex check`: a mod with native plugins uses IDs in an area (for example `character.*`) where the ID table has `field_offset` IDs, but declares none. It most likely reads struct fields at fixed offsets, which break on game patches. | Read fields with `resolve_field` and list the field IDs in `requires_ids`. |
| `FX-E310` | `warning` / `info` | DX12 ImGui overlay turned off: safe mode, `ui.overlay_enabled = false`, or three starts of the game in a row that did not finish. | Expected in safe mode; remove `overlay_enabled = false` from `_config/fablex.toml` to turn the overlay on. |
| `FX-E312` | `error` | DX12 device removed or reset (`DXGI_ERROR_DEVICE_REMOVED` / `DXGI_ERROR_DEVICE_RESET`). | Check GPU driver stability, disable conflicting third-party overlays, or enable safe mode (`FX-E310`). |

## `FX-E4xx`: runtime sandbox, SEH & rollback

| Code | Severity | Meaning | How to Fix |
| :--- | :--- | :--- | :--- |
| `FX-E401` | `error` | Tier 2 Lua 5.4 syntax or runtime error, with file/line traceback. The failing call is dropped and counts as a strike: three strikes within 600 frames suspend the mod (`FX-W430`), and after two suspensions the next three quarantine it (all its callbacks detached). Host and healthy mods stay alive. See [Strikes, suspension and quarantine](/cookbook/tier2-lua-scripting/#strikes-suspension-and-quarantine). | Fix the Lua error shown in the traceback inside `scripts/*.lua`; hot reload starts the mod again with a clean record. |
| `FX-E402` | `error` | Tier 2 Lua mod exceeded `max_memory_bytes` or `max_instructions_per_call` (quarantined at once), or kept going over `max_instructions_per_tick` after being suspended twice (`FX-W430`), and was quarantined. | Optimize allocations/loops, spread per-frame work with `fablex.task`, or raise `lua_limits` in `manifest.json` if justified. |
| `FX-E403` | `error` | The co-save could not be read or written. FableExt tries to preserve corrupt data as `.fablex.corrupt` and unread data as `.fablex.unread`. Further ones get a number, such as `hero.sav.2.fablex.corrupt`. A failed backup blocks writes to that slot. | Check disk space and write access. The kept files can be moved or deleted. |
| `FX-E404` | `warning` | A Lua mod names a deprecated `fablex.*` function. `fablex check` reports each script and line that names one; the runtime logs one warning per mod per session the first time the mod calls it. The function still works. | Switch to the replacement named in the message. See the [stability policy](/reference/stability/) for how long deprecated functions keep working. |
| `FX-E405` | `error` | Tier 3 native plugin triggered an SEH hardware fault (e.g. `STATUS_ACCESS_VIOLATION`), attributed at the FFI boundary before fail-fast + crash zip capture. | Read `SUMMARY.txt` or `attribution.json` in `FableExtMods/_runtime/crash_reports/crash_report_*.zip` (it also holds `crash.dmp` if the optional crash watcher is installed) and disable or fix the attributed DLL. |
| `FX-E406` | `error` / `warning` | Tier 3 native plugin returned a logical `FablexStatus::Err*` error code, or (`fablex check`, `fablex doctor`) a plugin DLL imports a DLL that is not installed. | Check structured logs for the `FablexStatus` code and plugin `mod_id`; for a missing DLL, ship it in `plugins/` beside the plugin or link it statically. |
| `FX-E407` | `warning` / `error` | Either a transactional boot rollback (preflight or `on_world_pre_init` failure), or a single mod disabled at boot. Disabled-mod entries carry `"disabled": true` and `cause_codes` (for example `FX-E102`, `FX-E209`). Only the culprit and the mods that depend on it are disabled; the rest boot normally. | Fix the cause code listed for the disabled mod. For `FX-E209` the mod latest in load order is the one disabled; reorder or remove one side of the conflict. |
| `FX-E408` | `error` | On the Sledgehammer runtime (the default): a panic inside one of FableExt's boot stages or its per-frame tick was caught by Sledgehammer's staged boot. FableExt stops for the session (no mods run) and the game keeps going. The log line's `callback` names the stage (`stage0`, `stage1`, `tick`, `disarm`). | Restart the game. If it keeps happening, set `runtime = "fablex"` under `[core]` to use FableExt's own runtime, and report the log. |
| `FX-E409` | `error` | A loaded save holds co-save data from a newer `cosave.schema` version of a mod than the version currently installed. That mod is disabled for this save and its data stays parked untouched. | Update the mod to the version that wrote the save, or load an older save. |
| `FX-E501` | `error` | Kill switch engaged (`FABLEX_DISABLE=1`, `FableExtMods/_config/DISABLE_FABLEX`, or `[safety] kill_switch = true`). fable-ext stays disabled for this launch. | Remove the kill switch. |
| `FX-E502` | `error` | Microsoft Store / Game Pass (GDK) build detected (package identity, `WindowsApps`/`XboxGames` install path, or `MicrosoftGame.Config` next to the EXE). Refuses to arm; passive recon only if `[fablex] recon = true`. | Use the Steam build. |
| `FX-E503` | `error` | Anti-cheat module loaded in the game process (EasyAntiCheat, BattlEye, ...), or Windows did not list the loaded modules, so anti-cheat cannot be ruled out. fable-ext disables itself completely, recon included. | Launch the game offline without anti-cheat; fable-ext is single-player only. |
| `FX-W503` | `warning` | Anti-cheat files ship next to the game EXE but no anti-cheat module is loaded. fable-ext arms and re-checks on the first frame. | Nothing to do. |
| `FX-E504` | `error` | The game was started with an online launch option (such as `-online`), so FableExt refuses to arm until the game restarts offline. It can't detect online sessions started inside the game yet. FableExt's own runtime (`[core] runtime = "fablex"`) does not check launch options. | Play offline; FableExt is single-player only. |

## `FX-?6xx`: character registries

Tags, the shared condition engine, body packages, explicit assignments and the user's exclusion list ([Character data](/reference/character-data/)). `fablex check` reports the static ones; the runtime reports the rest once per actor (or once per pair of rules) in the log and the console, and `actor explain` shows the code next to the decision it affected.

| Code | Severity | Meaning | How to Fix |
| :--- | :--- | :--- | :--- |
| `FX-E601` | `error` | A `character/tags.json`, `character/bodies.json` or `_user/character_exclusions.json` does not parse or breaks a rule of its schema (unknown key, an ID outside the mod's own namespace, the reserved `core:` namespace, a duplicate ID, an empty `pick`). The whole file is ignored. | Validate against `schemas/character_tags.schema.json`, `schemas/character_bodies.schema.json` or `schemas/character_exclusions.schema.json`. Declare tags, families, packages and rules as `<your mod_id>:<name>`. |
| `FX-E602` | `error` / `warning` | A reference does not resolve: a package's family, a file a package or `fits` entry lists, a picked package, a tagged package, or a custom condition whose mod is not installed. The thing that refers to it is left out. As a warning: a tag attached but never defined, or a rule that names a tag nothing carries, so it can never match. | Ship the files, fix the IDs, or depend on the mod that declares them. |
| `FX-E603` | `error` | A body package's mesh is skinned to a bone its family does not declare. Switched on once the mesh format's skeleton data is mapped. | Skin only to the family's bones, or use a family that declares them. |
| `FX-W604` | `warning` | An outfit declares the families it `fits`, and the body chosen for an actor wearing it is not one of them. At runtime the actor keeps the game's body; `fablex check` reports a rule that pairs such an outfit (by `wearing_tag`) with such a package. | Pick a package of a family the outfit fits, or add the family to the outfit's `fits` entry if it really fits. |
| `FX-W610` | `warning` | Two mods' rule sets match the same actors. Static when both name the same template or tag (or one matches every actor); otherwise raised the first time it happens at runtime, once per pair of rules. Names the winner and why (priority, specificity, load order). Never disables a mod. | Nothing, if the winner is right. Otherwise reorder, narrow a rule, or raise its `priority`. |
| `FX-E611` | `error` | Two exclusive claims collide: an `exclusive` rule overlaps another mod's rule, or `fablex.bodies.assign(..., { exclusive = true })` is held by one mod and another mod tries to assign the same actor (refused). | Use one of the mods, or exclude the shared actors from one of them. |
| `FX-W612` | `warning` | A stored explicit assignment names a package that is not installed. The actor gets the game's body; the assignment stays in the co-save and works again when the package returns. | Reinstall the package's mod, or clear the assignment with `fablex.bodies.clear`. |
| `FX-I613` | `info` | The actor is excluded by the user's exclusion list (actor, template or tag). Every registry leaves it alone; `fablex.bodies.assign` refuses it. | Nothing; edit `FableExtMods/_user/character_exclusions.json` to change it. |

## Runtime status codes (`FX-I*` / `FX-W*`)

These appear in `FableExtMods/_runtime/logs/` as JSONL lines. Most of them tell you how far FableExt got while starting. The `FX-W` ones are warnings.

| Code | Level | Meaning |
| :--- | :--- | :--- |
| `FX-I001` | `info` | Stage 0 boot: the proxy loaded `fablex_core.dll`, config was read, mods were checked and the VFS was materialized. |
| `FX-I002` | `info` | Game build identified (file version, SHA-256 and Steam build id where available). |
| `FX-I003` | `info` | Stage 1 boot on the first DX12 Present (or the fallback timer): co-saves, native plugins and Lua VMs are live. |
| `FX-I004` | `info` | World ready: `on_world_ready` fired for Lua and native mods. |
| `FX-I005` | `info` | A native plugin failed in Stage 1, so data patches and VFS files were remounted without the disabled mods. |
| `FX-I006` | `info` | The game called `ExitProcess`: its exit code and the boot stage reached. Logged before the runtime shuts down. |
| `FX-I007` | `info` | The game replaced FableExt's crash filter with its own. FableExt put its filter back on top; it writes the crash bundle first and then hands the crash to the game's handler. |
| `FX-I010` | `info` | Loading a mod's native plugin DLL (Stage 1). |
| `FX-I020` | `info` | A Lua mod was hot-reloaded. |
| `FX-I030` | `info` | Co-save written for a game save. |
| `FX-I031` | `info` | Co-save loaded (or the save had none and an empty one was started). |
| `FX-I040` | `info` | The in-game self-test is on (`[selftest] enabled = true`): case count and run nonce, or why its plan could not be read. |
| `FX-I050` | `info` | The in-game console is registered; the message names the key that opens it. |
| `FX-I032` | `info` | Before a co-save was written, per-actor data for actors that no longer exist in the world was dropped (counts of entries and actors). |
| `FX-I033` | `info` | Co-save data of a mod that has been uninstalled for more than `cosave.orphan_keep_saves` saves was dropped. |
| `FX-I034` | `info` | A renamed, copied, or rotated save was matched to another co-save in the same folder by SHA-256 content hash (`pairing = "repaired"`). |
| `FX-I035` | `info` | A `.fablex.pending` file left behind by an interrupted save was adopted and bound to the loaded save (`pairing = "adopted"`). |
| `FX-W036` | `warn` | The slot's `.fablex` co-save did not match the loaded save's SHA-256 hash; loaded as stale (`pairing = "stale"`) or skipped (`on_unpaired = "start_empty"`). |
| `FX-W037` | `warn` | Parked co-save data of uninstalled mods exceeded `[cosave] parked_bytes_max` (default 16 MiB); least-recently-seen parked mod data was evicted. |
| `FX-W001` | `warn` | This executable is not in `boot.allowed_exes` (or is a known crash reporter/launcher); FableExt stays passive. |
| `FX-W002` | `warn` | No file version in the game executable; `game_build_range` checks are skipped (any hash or Steam build id is still logged). |
| `FX-W003` | `warn` | No DX12 Present was seen within `boot.stage1_fallback_seconds`; Stage 1 ran without a frame hook and scripts will not tick. |
| `FX-W004` | `warn` | `[core] runtime` has a value other than `fablex` or `sledgehammer`; FableExt runs on the default (`sledgehammer`). |
| `FX-W005` | `warn` | `_config/fablex.toml` is not valid TOML or not UTF-8. The message names the line; FableExt runs on its default settings (a `kill_switch = true` line still counts). Also reported for a section or setting FableExt does not know, with the likely name if it looks misspelled; the other settings count. |
| `FX-I051` | `info` | The object explorer window is registered; the message names the key that opens it. |
| `FX-I060` | `info` | A lifecycle hook is installed: the game function named by `game.world_loaded`, `game.save_game` or `game.load_game` now drives `on_world_ready`, co-save writes or co-save loads, or `game.update` drives ticks. |
| `FX-W060` | `warn` | A lifecycle hook failed, the path was unknown (set `path_arg` on the ID, or `save_folder` in the ID table), the game read more than one save during a load, or a load arrived before a Level 0 write or after-only save could be captured. FableExt skips ambiguous captures. An unknown or unreadable game save pauses new co-save writes until another load identifies a readable file. Recovery marker failures and pending files that may predate recovery also trigger this warning. So does the co-save of an interrupted save that fits no game save: FableExt keeps it as `.fablex.pending.unread` and goes on, and you can delete that file. A failed inventory operation pauses new saves until a successful reload. An incomplete mod scan only defers cleanup of inactive owners. Repair the mod folder layout, permissions or links and restart to resume cleanup. [Protect saves during recovery](/getting-started/troubleshooting/#protect-saves-during-recovery). |
| `FX-W050` | `warn` | The in-game console could not use its settings: `ui.console_hotkey` is not a valid key name (the default `Grave` is used), or the window could not be registered (for example the key is already taken by another overlay window). |
| `FX-W051` | `warn` | The object explorer could not use its settings: `ui.explorer_hotkey` is not a valid key name (the default `F9` is used), or the window could not be registered. |
| `FX-W070` | `warn` | The game build is not in the ID table (a game update FableExt has not caught up with). Says how many game functions were found by signature and how many mods were switched off, and links to [Game updates](/getting-started/game-updates/). |
| `FX-W080` | `warn` | Automatic boot-loop guard active: after two consecutive starts that never completed their first frame, FableExt skipped native (DLL) plugins for this launch. After a third one it skips all mods and leaves the overlay off. One clean start clears the guard. |
| `FX-W081` | `warn` | Boot safe mode active (`[boot] safe_mode` or `Start-FableExt-SafeMode.cmd`, `#277`): FableExt skipped all mods (`no_mods`) or native plugins (`no_native`) for this session. In `no_mods`, FableExt leaves co-saves untouched. [Use a separate slot](/getting-started/troubleshooting/#protect-saves-during-recovery). |
| `FX-W090` | `warn` | The bounded log history or background writer queue filled up during a logging burst (`#268`); reports the count of dropped lines. At most 8 MiB may wait to be written, and one log message is cut after 16 KiB. |
| `FX-W091` | `warn` | The session log `fablex.jsonl` or `fablex.log` is full; further lines are left out until the next launch. Lines that mods write stop at three quarters of the size, so FableExt can still log its own. |
| `FX-W110` | `warn` | A mod called `fablex.interop.provide` (or the native `provide_interface`) for a name its manifest does not list under `provides`. The interface works, but mods cannot declare a dependency on it. Add the name and version to the manifest's `provides`. |
| `FX-W111` | `warn` | An interface handler raised an error. The caller gets the error back; the provider keeps running. Logged against the providing mod. |
| `FX-W405` | `warn` | Crash log only: a guarded native plugin call faulted, but the fault was handled outside the mod (the game recovered), so the recorded attribution was cleared and a later, unrelated crash is not blamed on that plugin. |
| `FX-W406` | `warn` | Native plugin dynamically imports the Visual C++ runtime (`VCRUNTIME140*.dll` / `MSVCP140*.dll`); link CRT statically (`/MT` or `+crt-static`). |
| `FX-W410` | `warn` | A Lua mod's work in one frame (`on_tick`, timers, `tick` hooks) went over `lua_limits.max_instructions_per_tick` and was stopped for that frame. A `fablex.task` pauses instead, unless Lua cannot pause it at that point. The mod keeps running; three overruns within 600 frames suspend it (`FX-W430`), and after two suspensions it is quarantined (`FX-E402`). Also shown in the console. |
| `FX-W411` | `warn` | A Lua mod's work averages more than `lua.slow_mod_ms` per frame. With `lua.throttle_slow_mods` on, it now runs every 2nd, 4th or 8th frame (`interval`). Also shown in the console. |
| `FX-I411` | `info` | A throttled Lua mod is fast again and runs more often (`interval` 1 = every frame). |
| `FX-W412` | `warn` | Lua work went over the shared `lua.frame_budget_ms`, so some mods ran a frame late. Logged at most once every 600 frames with counts. |
| `FX-W413` | `warn` | A mod's native plugin used more than `lua.slow_mod_ms` per frame for 120 frames in a row. Only reported, never slowed down. Logged once per mod and session. |
| `FX-I414` | `info` | The game called a function that a Lua mod hooked (`fablex.addr.hook`) from another thread than the frame thread. The callback runs there. Logged once per function. The console's `hooks` command has the counts. |
| `FX-W414` | `warn` | Calls of a hooked function ran without the Lua mod's callback, or a mod's callback was skipped, because another thread kept Lua busy. Logged for the 1st, 10th, 100th skipped call and so on. |
| `FX-W415` | `warn` | A function in a Lua mod looks like a callback but is never called: its name differs (`OnTick`, `on_update`) or it is `local`. Reported by `fablex check`, `fablex pack` and `fablex run`, not in the game. |
| `FX-W420` | `warn` | A co-save write would exceed `cosave.actor_limit_kib` for one actor, `cosave.mod_actor_limit_mib` across actors, or `cosave.mod_total_limit_mib` across global and actor records. Direct Lua writes raise an error. |
| `FX-W430` | `warn` | The supervisor temporarily suspended a mod (skipping callbacks/timers/pipelines and releasing leases) after repeated faults within the strike window. |
| `FX-I430` | `info` | A suspended mod's cooldown ended and the supervisor resumed running it. |
| `FX-W431` | `warn` | The asset breaker refused a mismatched asset at mount time (`AssetRefused`) or disabled a single suspected file after three consecutive crashes (`_runtime/asset_strikes.json`). |
| `FX-W432` | `warn` | A mod was left out at this start because its native plugin crashed the game in an earlier session (`_runtime/plugin_crashes.json`). It loads again when the mod, FableExt or the game changes, or when the player switches it on. |
