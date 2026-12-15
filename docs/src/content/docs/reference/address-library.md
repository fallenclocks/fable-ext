---
title: Address Library & Hooks
description: Stable named IDs instead of raw addresses, the versioned ID table, host-owned hooks, and how mods fail narrowly after a game patch.
---

Mods never ship raw addresses or their own signature scanner or hook library. They name a **stable ID** such as `player.apply_damage`, and FableExt turns it into an address on whatever game build is running. When a patch moves code, only the ID table changes; mods keep working.

:::caution[Pre-release]
Fable is not out yet. The resolver, hook registry and regeneration pipeline are tested against synthetic PE images and the dummy DX12 host. The real ID table is built after the game ships.
:::

The scanning, resolution, discovery and patch-day repair underneath come from [Sledgehammer](https://github.com/fallenclocks/sledgehammer) (`sledgehammer-scan` and `sledgehammer-discover`), which can be tried on any game today. The ID table, its format and the FX codes below are FableExt's.

## Using IDs from a mod

Declare every ID your mod needs in `manifest.json`:

```json
{
  "mod_id": "god_mode",
  "requires_ids": ["player.get_health", "player.apply_damage"]
}
```

If any listed ID fails to resolve on the running build, **only your mod** (and mods that hard-depend on it) is disabled, with an `FX-E304` warning naming the ID and the build. Every other mod keeps loading.

### Lua (`fablex.addr`)

Scripts may only use IDs listed in their own `requires_ids`.

```lua
local addr, err = fablex.addr.resolve_id("player.get_health")
local info = fablex.addr.build_info()   -- steam_build_id, exe_version, table_version, ...

-- Always report at least 999 health.
local handle = fablex.addr.hook("player.get_health", function(args, original)
  local real = original()          -- run the game's code (same arguments)
  return math.max(real, 999)
end)

-- Halve incoming damage: pass a replacement 2nd argument, return nil to pass
-- the original's result through.
fablex.addr.hook("player.apply_damage", function(args, original)
  original(nil, args[2] // 2)
end)

fablex.addr.unhook(handle)
```

Script hooks see the first four integer or pointer arguments and return an integer. Floating-point arguments are not preserved; use a native plugin for those. If a hook callback errors, the mod is quarantined (`FX-E401`), its hooks are removed, and the game's original function runs.

### Native plugins (C ABI / Rust SDK)

`FablexHostApi` exposes `resolve_id`, `get_build_info`, `hook_install` and `hook_remove` (appended after `query_domain`; check `struct_size`). With the Rust SDK:

```rust
use std::ffi::c_void;

// Same signature and calling convention as the target (the real one comes from its ID's entry).
extern "C" fn my_detour(actor: *mut c_void, amount: f32) {
    // Call the original (kept from hook_install) here, or skip it to block the call.
}

let target = host.resolve_id("player.apply_damage")?;
let (original, handle) = unsafe { host.hook_install(target, my_detour as *const c_void)? };
```

In C, `hook_install` takes the mod ID, the target and the detour, and returns the trampoline and a handle:

```c nocheck
const void* original = NULL;
uint64_t handle = 0;
FablexStatus st = host->hook_install(host->host_ctx, mod_id, target, (const void*)my_detour,
                                     &original, &handle);
/* later: host->hook_remove(host->host_ctx, mod_id, handle); */
```

Your detour must have exactly the target's signature. Call `original` (cast to that signature) to run the game's code. Hooks are removed automatically before your DLL unloads.

### Fields (`field_offset` IDs)

Function IDs keep hooks alive across patches, but a plugin still breaks when a struct layout changes. A **field ID** names one field of one type, such as `character.health`, and resolves to its byte offset on the running build. Read and write through it; never hard-code an offset. Raw offsets are unsupported: they are the classic way a plugin "loads fine" after a patch and then corrupts memory.

Declare field IDs in `requires_ids` like any other ID, so a build where one does not resolve disables only your mod (`FX-E304`).

```lua
-- requires_ids: ["world.player_singleton", "character.health", "player.gold"]
local player = assert(fablex.addr.deref("world.player_singleton"))  -- pointer stored at a data ID
local hp = fablex.addr.read_field(player, "character.health")       -- number (f32)
fablex.addr.write_field(player, "player.gold", 9999)
local offset, value_type = fablex.addr.field("character.health")    -- 0x130, "f32" (for display)
```

`read_field` and `write_field` return `nil, error` instead of crashing when the object pointer is bad: memory is read through a checked reader, and writes go only to writable data pages, never to code or read-only data. A value that does not fit the field's type (`1.5` into an `i32`, `300` into a `u8`) is refused.

Native plugins call `resolve_field` (appended after `cosave_actor_delete`; check `struct_size`), which returns the offset and a `FABLEX_VALUE_*` type code. With the Rust SDK:

```rust
let health = host.resolve_field("character.health")?;      // resolve once, keep it
let hp: f32 = unsafe { health.read(player_ptr)? };          // checks the type matches
unsafe { health.write(player_ptr, hp.max(50.0))? };
```

`fablex check` warns (`FX-E305`) when a mod with native plugins uses IDs in an area where the table has field IDs (for example `character.apply_damage` while `character.health` exists) but declares no field IDs: that plugin most likely reads fields at fixed offsets.

### Conflicts

One mod owns a given target at a time. A second mod that hooks the same function gets `ErrConflict` (Lua: an error naming the owning mod), and the conflict is logged so mod managers can surface it.

## The ID table (`fablex-ids.json`)

The table is a separate, versioned data file in `FableExtMods/_bin/`. It holds only ID names, RVAs and short signatures, never game code.

### Bundled and standalone copies

Players need one download, and a game patch still needs no new FableExt build:

| File | Comes from | Purpose |
| :-- | :-- | :-- |
| `_bin/fablex-ids.bundled.json` | The FableExt runtime zip (`release.yml` copies `data/addrlib/fablex-ids.json` at the tagged commit) | A fresh install works with one download. |
| `_bin/fablex-ids.json` | The standalone ID table (`fablex-ids-<build>.zip`, released as `ids-v<n>` by `addrlib-publish.yml`) | Published after a game patch, before the next FableExt release. |

At startup FableExt uses the **readable table with the highest `table_version`**; on a tie, the standalone `fablex-ids.json` wins. A damaged copy is skipped and logged, so a bad download never hides a good table. Every regeneration keeps earlier builds and bumps the version, so the newer table always knows every build the older one does. The two files have different names, so Mod Organizer 2 and Vortex never report a file conflict and install order doesn't matter. The log's first address-library line names the table in use, and `fablex doctor` shows it, flags an older standalone table that is being ignored, and says when neither table knows the running game build. `fablex check` reads the same table. The code is `crates/fablex-addrlib/src/installed.rs`.

```json
{
  "format": 1,
  "game": "fable",
  "table_version": 3,
  "ids": {
    "player.apply_damage": {
      "kind": "function",
      "signatures": [
        { "kind": "string_ref", "string": "ApplyDamage", "offset": -32 },
        { "kind": "pattern", "pattern": "48 89 5C 24 ?? 57 48 83 EC 20 8B FA" }
      ]
    }
  },
  "builds": {
    "<sha256 of the game EXE>": {
      "exe_version": "1.0.0.0",
      "steam_build_id": 12345678,
      "offsets": { "player.apply_damage": "0x1A2B30" }
    }
  }
}
```

Resolution order at startup, per ID:

1. **Known build** (EXE hash listed): the stored RVA, after a bounds check.
2. **Seen before on this machine**: `_runtime/addrlib/<sha256>.json` from an earlier scan, including IDs that failed, so a broken ID is not rescanned on every launch.
3. **Scan** (an unknown build the table has not caught up with, or an ID the known build has no valid offset for): each signature is tried in order. The first one that matches **exactly once** wins. A pattern that matches twice is rejected (`FX-E303`), never guessed.

Signature kinds:

| Kind | Finds | Survives |
| :-- | :-- | :-- |
| `pattern` | A unique IDA-style byte pattern in code, optional `offset` and RIP-relative `rip: { disp_at, insn_len }` follow | Small code changes |
| `string_ref` | The single `lea reg, [rip+X]` that references a unique string | Recompiles that keep the string |
| `vtable_slot` | Slot `N` of an MSVC RTTI type's primary vtable (`.?AVPlayer@@`) | Anything that keeps the virtual method order |
| `field_disp` | `field_offset` IDs only: the displacement of one instruction that reads the field (`mov eax, [rcx+130h]`), found by a `pattern` (displacement wildcarded) or a `string` anchor, then `offset` bytes away; `disp_at` is where the displacement sits in the instruction and `size` is `1` or `4` | Field moves, as long as the reading code keeps its shape |

A field ID looks like this. Its stored per-build value is the offset, not an RVA, and must be at most `0x100000`:

```json nocheck
"character.health": {
  "kind": "field_offset",
  "description": "Current health of any character",
  "field": { "owner": ".?AVCharacter@game@@", "type": "f32" },
  "signatures": [
    { "kind": "field_disp", "pattern": "48 83 EC 28 F3 0F 10 81 ?? ?? ?? ??", "offset": 4, "disp_at": 4, "size": 4 }
  ]
}
```

`owner` is a decorated RTTI name or a readable one for types without RTTI. `type` is one of `i8`, `u8`, `i16`, `u16`, `i32`, `u32`, `i64`, `u64`, `f32`, `f64`, `bool`, `ptr`. To propose the signature, find an instruction that reads the field in a disassembler or the [explorer](/reference/explorer/), then run `fablex addrlib find --exe <game.exe> --rva <instruction RVA> --field <offset> --emit-id character.health --owner game::Character --type f32 --into candidates.json`. The regeneration job re-finds the offset on every new build like any other ID.

## Lifecycle IDs

Three reserved IDs connect FableExt's own events to the game. When the ID table defines them for the running build, the runtime hooks those functions itself (`FX-I060`):

| ID | Names the game function that... | After it returns, FableExt fires |
| :-- | :-- | :-- |
| `game.world_loaded` | finishes loading a world (new game or save) | `on_world_ready` (Lua, native, `world_ready` hook point) |
| `game.save_game` | writes a save file | `on_save` and `fablex.game.saving`, then writes the co-save |
| `game.load_game` | reads a save file | loads the co-save, then `on_load` and `fablex.game.loaded` |

The hooks only queue the event; it runs at the start of the next frame, on the frame thread, like all other mod code. Mods subscribe to the events rather than hooking these functions: a mod that hooks one of them gets a conflict naming `fablex.lifecycle`.

Save and load need the save file's path. `path_arg` on the ID says which argument holds it:

```json nocheck
"game.save_game": {
  "kind": "function",
  "description": "Writes a save file",
  "signatures": [ { "kind": "string_ref", "string": "SaveGame: writing %s", "offset": -96 } ],
  "path_arg": { "index": 1, "encoding": "utf16" }
}
```

`index` counts integer arguments from 0 (`rcx`, `rdx`, `r8`, `r9`, then stack arguments up to 7); `encoding` is `utf8` or `utf16`. Without `path_arg`, `[lifecycle] save_dir` in `fablex.toml` names the save folder and the newest file there is used; with neither, the co-save is skipped with `FX-W060`.

A lifecycle function must take only integer or pointer arguments (at most eight) and return nothing or an integer: the hook forwards exactly that. The IDs are found on release day with [`fablex addrlib find`](/reference/cli/#fablex-addrlib), as described in the [Release-Day Runbook](/architecture/release-day-runbook/).

## Regenerating after a game patch

`fablex addrlib` validates, scans and regenerates tables:

```sh
fablex addrlib validate data/addrlib/fablex-ids.json
fablex addrlib scan  --table fablex-ids.json --exe "<game>/Fable.exe"
fablex addrlib regen --table fablex-ids.json --exe "<game>/Fable.exe" \
  --steam-build-id 12345678 --write --report-md report.md
```

`regen` rescans every ID, diffs against the last known build and reports each ID as unchanged, moved, added or **broken** (exit code 2 when any ID is broken). The `Address library regeneration` workflow runs this only on a self-hosted runner that has the game installed. It reads the local Steam app manifest (no Steam credentials), reads the EXE in place, and opens a pull request that changes only the ID table (or updates the one already open for that build). Set the `ADDRLIB_PR_TOKEN` secret to a token with contents and pull-request write access so CI runs on those pull requests; with the default token GitHub does not start other workflows. A GitHub-hosted dry run exercises the same pipeline on a synthetic sample game.

On the runner, the workflow now runs `scripts/patchday/patch-day.ps1`, which uses `fablex addrlib patch`: `regen` plus checks and repairs. It marks IDs whose signatures still match but now land somewhere suspicious, re-finds broken IDs by comparing the new build with the previous one, and applies the repairs it is sure about. The whole flow, from the Steam update to a released table, is in the [Patch-Day Runbook](/architecture/patch-day-runbook/).

## One build of your plugin, many game builds

A native plugin that reaches the game only through IDs (`resolve_id`, `resolve_field`, hooks by ID) does not need a rebuild when the game updates. (A FableExt release that bumps the ABI minor version is different: while the ABI is `0.x` the host refuses a plugin built for another minor with `FX-E108`, so you rebuild against the new SDK.) After a patch, FableExt ships a new ID table; your same DLL resolves the same IDs to the new addresses and offsets. Two tests in `crates/fablex-stage/src/addressing.rs` hold this in CI: one loads one plugin against two game builds (code moved, a struct grew) with two table versions and checks it finds the right function and field on each; the other drops an ID from the newer table and checks that only the mods requiring it are disabled (`FX-E304`).

What breaks this: hard-coded addresses or offsets, byte patterns you scan for yourself, and struct layouts you copy into your code. Use IDs and `field_offset` IDs instead, and list every ID you need in `requires_ids` so FableExt disables your mod cleanly instead of letting it run with a missing piece.

### Era breaks

An **era break** is a game update that changes the engine or the compiler so much that many IDs cannot be found again on the new build: functions get inlined or split, structs are reorganized, signatures stop matching. Skyrim's 1.6 (Anniversary Edition) update was one: nearly every address moved, the community Address Library needed a new ID database, and native plugins split into separate SE and AE builds until a shared library let one build cover both.

FableExt's plan for one:

- **FableExt moves forward with the new game version.** The ID table for the new era starts fresh; mods keep using ID names, so most of them only need IDs that still exist.
- **IDs that no longer make sense are retired, not reused.** A retired ID's name never points at something different later. The release notes list retired IDs and their replacements.
- **What authors do:** check the release notes for IDs you use, switch to replacements, and publish an update. A mod whose `requires_ids` are all still there needs nothing. A plugin that relied on a struct layout through `field_offset` IDs keeps working as long as those fields still exist.
- **What FableExt does not do:** keep the old era working side by side. Players on an old game version keep the old FableExt release; see [Stability](/reference/stability/#when-the-game-updates).

## Stand-in tables for testing

`fablex addrlib standin-table --exe <game.exe> --out <FableExtMods>/_bin/fablex-ids.json` writes a table for any x64 game with two IDs at its entry point: `selftest.entry_by_offset` (stored offset for this exact EXE) and `selftest.entry_by_signature` (signature scan only). The in-game self-test uses it on the pre-release stand-in game to exercise both resolution paths and a real hook install and removal. The table contains a short byte pattern copied from that EXE, so it is generated on the tester's PC and must never be committed or uploaded.

## Preview an offline review

The developer command `fablex addrlib preview-review --table baseline.json --exe sample.exe --bundle bundle.json --selection selection.json --review review.json` prints a candidate table to standard output. Keep all five files local and redirect output only to a new scratch file. Run `addrlib validate`, `addrlib scan` and a dry run of `addrlib patch --apply none` before considering a separate release review. The command has no installation or write option.

Use the original selection and decision files byte for byte. The command checks the EXE hash, both input hashes, the project revision, each approval and every signature. It requires a complete review covering all baseline IDs and checks prior offsets against one historical build. It preserves the old build records and increments the table revision once. The signatures are shared by all builds, so retest old builds too. A withheld ID, missing decision, unsupported shape, repeated build or disagreement stops the entire preview.

Only the main EXE is supported. Keep aliases, evidence, contracts, dispatch selectors and content keys in the local review files. The function previews are limited to the synthetic instance getter with an explicit float output and the unsigned 32-bit setter used as a comparison. Neither is installed or callable through this command. The reserved world-load, save and load IDs require independent lifecycle and path evidence outside this format. They remain unavailable.

Hashes check consistency within the provided files. They cannot authenticate a reviewer, reproduce the original project audit or prove a function safe to call. Use trusted local exports and keep candidate tables out of the runtime and release directories.

## Cross-check a reviewed address package

Use the same baseline and original review files as `preview-review`. The package preview repeats the review in memory for every available ID. An explicit withheld result for a previously known ID may lack a decision only when the package also holds or retires it. The preview keeps the baseline declaration without accepting a new location. Standalone `preview-review` requires every approval and rejects a listed build.

For a replacement release on the same executable, `preview-package` requires the exact immediate parent manifest and the prior candidate as baseline. Known identities and dispositions must match the parent. Reopened IDs require complete independent approvals, matching contracts and fresh locator checks. For a held ID becoming available on any build, the approving decision in both the private review and export bundle must include `reopens_parent_sha256` equal to the lowercase SHA-256 of the immediate parent manifest. Omit it for all other decisions and standalone previews. Explicit `null` is invalid. This acknowledgement binds approval to the hold without proving review time or reviewer identity. Retired IDs cannot reopen. Identical candidate locations and holds are refused. The prior build metadata and all other builds are retained.

Independently verify the publisher with Sledgehammer's `check-package --publisher-key ... --signature ...` using a trusted public key and the intended library and module. Use the verified report's `trust.manifest_sha256` as the lowercase pin. A digest computed from an untrusted download alone cannot authenticate it. The synthetic drill may use locally generated pins.

```text
fablex addrlib preview-package --table baseline.json --exe sample.exe --bundle bundle.json --selection selection.json --review review.json --package package --library demo.health --manifest-sha256 <verified-sha256>
```

Append `--summary` to print a `sledgehammer.framework-preview/1` advisory report instead of the candidate table. The same checks run. The report identifies the library, build, release and pinned manifest, lists only Fable keys, kinds and current availability, and includes the table revision and minimum reader level. Its `candidate_sha256` covers the exact normal UTF-8 output including the final LF. It contains no locations, signatures or reviewer data. A report grants no authority to install or enable a feature.

For a package preview, a complete prior selection can describe one older build. If a prior location is missing, the remaining prior locations must match the exact immediate parent build. Only IDs held or retired in both that manifest and its Fable projection may omit a prior location. A continuing hold needs no new selection or offset when the new package also explicitly withholds it. Reopening still requires a selected, approved identity. A new build may introduce separately reviewed available IDs.

For release two and later append `--parent-manifest ../A/package/manifest.json` with the immediately preceding release's manifest. Its exact digest must match the pinned child, its release must precede the child by one and its build must be in the reviewed table. This checks one link. Keep the trusted release history separately to detect rollback.

The command prints one candidate JSON table to stdout. It checks the exact module, manifest, SHRT payload, domain, kind, reviewed values and field owner and width. For each available key it compares the approved revision and hash of the kind, owner, scalar and reviewed contract. Use a complete selection for the selected library. Partial packages fail when they omit a Fable ID. An available package key absent from the table also fails the preview, even when a client treats it as optional. Unowned retired reservations and never-bound holds stay outside Fable. A never-bound hold can first become available on a new build with a complete approval and the exact parent acknowledgement. The new ID is held on all historical builds. A held ID with a prior contract must already be present in the baseline. Known held or retired IDs lose their offsets on this build and enter its held list, which blocks cache and signature fallback. A new hold increments the table revision. Both previews and subsequent table saves emit `min_reader: 2` whenever any build has a hold, so older readers must reject the table. The only supported table format is 1. Held and retired IDs retain their prior definitions and signatures. Available IDs can receive newly reviewed signatures shared across builds, so retest historical fallback resolution. Package previews hold newly introduced IDs on all older builds to prevent fallback resolution without approval. These historical holds require `min_reader: 2` even when the newest build has no holds. Existing historical offsets and holds are preserved.

The resulting Fable table carries no public numeric IDs, domains or ABI revisions. Check these against the intended client requirements during publisher verification. The adapter checks the approval bytes against the local bundle and reruns validation. The public package cannot prove review time, reviewer identity, ABI compatibility or publisher identity. It never enables a feature, installs a table or authorizes a release. Keep candidate outputs local for separate review.

To rehearse with Sledgehammer's synthetic `patch_review` outputs, set `SLEDGEHAMMER_PATCH_FIXTURES` to the directory containing A, B and C and run `cargo test -p fablex-cli --test package_cli -- --ignored`. The drill reads the fixtures and writes candidate tables only in a temporary directory.

For a cross-project test only, set `SLEDGEHAMMER_FRAMEWORK_REPORTS` to an existing dedicated scratch directory before running the ignored drill. It creates `A.json`, `B.json`, `C.json` and, when the same-build recovery fixture is present, `D.json`. Existing files are never overwritten. The CLI never reads this variable.

### Review a larger library

For `preview-package` replace all three single-review flags (`--selection`, `--review`, `--bundle`) with `--review-set index.json`. Use the original private `sledgehammer.review-set/1` index passed to Sledgehammer's `compile-package`. Each batch names its adjacent selection and review files and pins their exact bytes in `selection_sha256` and `review_sha256`. Save each matching `export-review` output alongside the index with `.bundle.json` appended to its selection filename, for example `fields.json.bundle.json`. The index pins the inputs. The adapter validates the exports against those inputs and the executable. Keep the index and exports private.

Use 2 to 64 batches of 1 to 256 IDs each for one build and project revision. Every selected ID needs a decision in its own batch. Select each ID once. Repeated prior records must agree, and a prior ID unselected in one batch must be covered elsewhere. The combined review must account for the full baseline. Use unique plain filenames. The index limit is 256 KiB, individual files 16 MiB, combined selection and review inputs 64 MiB and combined bundles 64 MiB. Batch order has no effect on output. Standalone `preview-review` still takes one review only.
