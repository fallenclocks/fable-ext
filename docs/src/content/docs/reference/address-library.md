---
title: Address library & hooks
description: How mods name game functions by ID, how FableExt finds them in each game version, how hooks work, and what happens after a game patch.
---

Mods never contain raw addresses, and they don't need their own signature scanner or hook library. They name a **stable ID** such as `player.apply_damage`, and FableExt turns it into an address in whatever game build is running. When a patch moves code, we update the ID table and mods keep working.

:::caution[Pre-release]
Fable is not out yet. The resolver, hook registry and regeneration pipeline are tested against made-up game files, a small DirectX 12 test program and Cyberpunk 2077. The real ID table is built after the game ships.
:::

The scanning, resolution, discovery and patch-day repair come from [Sledgehammer](https://github.com/fallenclocks/sledgehammer) (`sledgehammer-scan` and `sledgehammer-discover`), which you can already try on any game. The ID table, its format and the FX codes below belong to FableExt.

## Using IDs from a mod

Declare every ID your mod needs in `manifest.json`:

```json
{
  "mod_id": "god_mode",
  "requires_ids": ["player.get_health", "player.apply_damage"]
}
```

If a listed ID can't be found on the running build, FableExt disables **your mod** and any mod that depends on it, and logs an `FX-E304` warning with the ID and the build. All other mods still load.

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

-- Halve incoming damage: pass a replacement 2nd argument (`f32` per the ID's prototype),
-- return nil to pass the original's result through.
fablex.addr.hook("player.apply_damage", function(args, original)
  original(nil, args[2] * 0.5)
end)

fablex.addr.unhook(handle)
```

To hook a function from a script, its ID needs a `prototype` in `fablex-ids.json` (up to 8 arguments from `ptr`, `int`, `f32`, `f64`, `bool`, and a return type from that set or `void`). `fablex.addr.hook` refuses an ID without a `prototype` or with more than 8 arguments, because the hook could corrupt registers. For those, or for custom calling conventions, write a native plugin.

On Windows x64, each script hook gets a small piece of generated code (a W^X stub from a pool with no fixed limit) that preserves registers and the stack. It carries integer registers, the floating-point registers `xmm0`–`xmm3`, stack arguments 5–8, and integer or float return values according to `prototype`. Several Lua mods may hook the same function. Their callbacks run in load order, and one overlap warning names the mods. Callback time always counts toward each mod's frame cost, and the callback runs on whichever game thread called the function. Only one thread runs Lua at a time, so a call that would have to wait too long goes on without the callback (`FX-W414`). If a callback raises errors, the mod is suspended or quarantined (`FX-E401`), its hooks are removed, and the game's original function runs.

#### Call a game function

`fablex.addr.call(id, ...)` runs the function behind an ID. It needs the same things as a hook: the ID in `requires_ids`, and a `prototype` with at most 8 arguments.

```lua
local player = fablex.addr.deref("world.player_singleton")
if player and player ~= 0 then
  local ok, result = fablex.addr.call("player.apply_damage", player, 10.0)
  if not ok then fablex.log.warn(result) end
end
```

It returns `true` and the function's result (`nil` for `void`), or `false` and the reason when the call was not made. The number and types of the arguments must match the prototype exactly: `2.5` for an `int` is refused, not rounded. A `ptr` takes an address or `nil`. Hooks on the function run, your own included, and at most 16 calls can run inside each other. An `int` result is the whole 64-bit register, so a function that returns a 32-bit `-1` gives `4294967295`.

:::caution[FableExt can't check what a call means]
FableExt checks the types of the arguments, but it can't know whether the call makes sense. A stale address, or a call at a moment the game does not expect, crashes the game. Read addresses again each time instead of keeping them, check them for `0`, and call from a tick or an event. The functions behind the [lifecycle IDs](#lifecycle-ids) cannot be called.
:::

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

Function IDs keep hooks working across patches, but a plugin still breaks when a struct layout changes. A **field ID** names one field of one type, such as `character.health`, and gives you its byte offset in the running build. Always read and write through field IDs. Raw offsets are unsupported, because a plugin that uses them can load without errors after a patch and then corrupt memory.

Declare field IDs in `requires_ids` like any other ID. If one can't be found on a build, only your mod is disabled (`FX-E304`).

```lua
-- requires_ids: ["world.player_singleton", "character.health", "player.gold"]
local player = assert(fablex.addr.deref("world.player_singleton"))  -- pointer stored at a data ID
local hp = fablex.addr.read_field(player, "character.health")       -- number (f32)
fablex.addr.write_field(player, "player.gold", 9999)
local offset, value_type = fablex.addr.field("character.health")    -- 0x130, "f32" (for display)
```

If the object pointer is bad, `read_field` and `write_field` return `nil, error` and the game doesn't crash. FableExt checks memory before it reads, and only writes to writable data pages, never to code or read-only data. A value that does not fit the field's type (`1.5` into an `i32`, `300` into a `u8`) is refused.

Native plugins call `resolve_field` (appended after `cosave_actor_delete`; check `struct_size`), which returns the offset and a `FABLEX_VALUE_*` type code. With the Rust SDK:

```rust
let health = host.resolve_field("character.health")?;      // resolve once, keep it
let hp: f32 = unsafe { health.read(player_ptr)? };          // checks the type matches
unsafe { health.write(player_ptr, hp.max(50.0))? };
```

`fablex check` warns (`FX-E305`) when a mod with native plugins uses IDs in an area where the table has field IDs (for example `character.apply_damage` while `character.health` exists) but declares no field IDs. Such a plugin most likely reads fields at fixed offsets.

### Conflicts and chaining

Only one native plugin can hook a given function. A second native hook on it (or a script hook that collides with a native hook or one of FableExt's own pipeline hooks) fails with `ErrConflict`, which names the owning mod. Several Lua mods **may** hook the same function through `fablex.addr.hook`. Their callbacks run in load order, each one gets the arguments passed on by the previous mod, and FableExt logs one overlap warning that names the mods. When one mod removes its hook, the others stay.

### Hook as little code as you can

A hook on a game function changes the first bytes of that function. A game that checks its own code can notice this, and a function that changed in a game update can break the hook. So use the first of these that does the job:

1. An event or function FableExt already has (`on_world_ready`, `fablex.events`, the gameplay functions).
2. A data change: a file replacement, a `.bxml` patch, or a [field ID](#fields-field_offset-ids).
3. A swapped vtable entry, in a native plugin that finds the table with a `vtable` ID. It changes data and no code. You have to put the old value back yourself.
4. A hook on the function (`fablex.addr.hook`, `hook_install`). Every hook these install is of this kind.

The log has one line for each hook on a game function, with the mod, `kind` (`inline`) and the place in the EXE or [DLL](#ids-in-a-dll). FableExt's own hooks change import tables, Windows files and DirectX files, never a game function, apart from `game.update` and the [lifecycle functions](#lifecycle-ids).

If the game closes itself because its code changed, a player can set `block_game_hooks = true` under `[safety]` in [`fablex.toml`](/reference/runtime-config/). FableExt then refuses every hook on a game function with a message that names the setting, and mods that don't need one keep working. A refused hook raises an error in Lua, so call `fablex.addr.hook` through `pcall` if your mod can do the rest of its work without it. The self-test cases `integrity.inline_hook` and `integrity.vtable_hook` show whether a game [reads its own code](/architecture/in-game-self-test/).

## The ID table (`fablex-ids.json`)

The table is a separate, versioned data file in `FableExtMods/_bin/`. It holds only ID names, RVAs and short signatures, never game code.

### Bundled and standalone copies

Players only need one download, and a game patch still doesn't need a new FableExt build. That is why there are two files:

| File | Comes from | Purpose |
| :-- | :-- | :-- |
| `_bin/fablex-ids.bundled.json` | The FableExt runtime zip (`release.yml` copies `data/addrlib/fablex-ids.json` at the tagged commit) | A fresh install works with one download. |
| `_bin/fablex-ids.json` | The standalone ID table (`fablex-ids-<build>.zip`, released as `ids-v<n>` by `addrlib-publish.yml`) | Published after a game patch, before the next FableExt release. |

At startup FableExt uses the **readable table with the highest `table_version`**. If both have the same version, the standalone `fablex-ids.json` wins. A damaged copy is skipped and logged, so a bad download can't hide a good table. Every regeneration keeps earlier builds and raises the version, so the newer table always knows every build the older one does. The two files have different names, so Mod Organizer 2 and Vortex never report a file conflict and install order doesn't matter. The log's first address-library line names the table in use. `fablex doctor` shows it too, points out an older standalone table that is being ignored, and says when neither table knows the running game build. `fablex check` reads the same table. The code is `crates/fablex-addrlib/src/installed.rs`.

```json
{
  "format": 1,
  "game": "fable",
  "table_version": 3,
  "ids": {
    "player.apply_damage": {
      "kind": "function",
      "prototype": { "args": ["ptr", "f32"], "return": "void" },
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

### IDs in a DLL

Some games have their code in DLLs, and an EXE that only starts them. An ID of such a game says which DLL it is in:

```json nocheck
{
  "min_reader": 3,
  "ids": {
    "player.apply_damage": {
      "kind": "function",
      "module": "game-core.dll",
      "signatures": [{ "kind": "pattern", "pattern": "48 89 5C 24 ?? 57 48 83 EC 20 8B FA" }]
    }
  },
  "builds": { "<sha256 of the game EXE>": { "exe_version": "1.0.0.0", "offsets": {} } },
  "module_builds": {
    "game-core.dll": {
      "<sha256 of the DLL>": { "exe_version": "1.0.0.0", "offsets": { "player.apply_damage": "0x1A2B30" } }
    }
  }
}
```

- **`module`** is the file name of the DLL in lower case, without a folder. An ID without it is in the EXE.
- **`module_builds`** is what `builds` is for the EXE. Each DLL goes by its own hash, because a patch can change a DLL and not the EXE.
- **The commands take the DLL as `--exe`.** `addrlib find`, `scan`, `regen`, `patch` and `validate`, and `explore`, then look only at the IDs in that DLL, and `find --emit-id` writes `module` for you. After a patch, run `regen` for the EXE and for each DLL, so that every file has its build in the table.
- **In the game**, FableExt looks for the DLL by name among those the game has loaded when FableExt starts, in any folder but Windows' own and `FableExtMods`. It never loads one itself. If the DLL is not there yet, or its code cannot be read, only the IDs in it fail (`FX-E302`). Mods use such an ID like any other.
- **An older FableExt refuses the table.** A table with `module` or `module_builds` is written with `"min_reader": 3`, because a version before that would look for the ID in the EXE. It then uses its bundled table. Tables without either are written as before.
- **Not covered yet:** `addrlib readiness` and the [release evidence](#review-every-supported-build) check lifecycle IDs in the EXE only. One in a DLL is reported as `in_dll` and does not pass.

### How an ID is found

At startup, FableExt looks for each ID in this order (policy `VerifiedOnce`):

1. **Checked on an earlier start:** once every ID has been verified for this exact `(exe_sha256, table_fingerprint)` pair, the RVAs and the first bytes of each function are saved in `_runtime/addrlib/<sha256>.verified.json`. Later starts **don't scan the code at all**. Each ID only gets a quick check of its target kind (including `.pdata` function-start validation) and, for functions, a check that the first bytes still match. Vtables and data are not compared, because their bytes change with the load address or while the game runs. A function whose bytes changed is searched for again, and is used only if a signature still finds it. A new game build, a new table fingerprint, or `ignore_cache` (used by `fablex doctor` and the self-test) starts the full verification again.
2. **Known build (EXE hash listed):** FableExt checks that the stored RVA fits the kind of ID. A `function` ID must be in an executable section and at a function start listed in `.pdata`, so an address in the middle of a function is refused. Leaf functions without an unwind entry are accepted. On the first launch for that `(exe_sha256, table_fingerprint)`, the RVA is also compared with all signatures in one pass. If a listed build omits an offset for a newly added ID (or its stored offset fails validation), FableExt falls back to scanning its signatures once and caches the result.
3. **Cached build (seen before on this machine):** `_runtime/addrlib/<sha256>.json` stores the RVAs of an earlier scan. IDs that failed are listed there for reports, and every start searches for them again in one shared pass. A start that found nothing, or could not read the code, saves nothing. Cached addresses still go through the target-kind and `.pdata` function-start check, so a stale mid-function address written by an older version is refused.
4. **Batched scan (unknown build or unverified first launch):** All needed patterns, C-strings, RIP-relative `lea` references, and RTTI vtables are searched for in **one pass per section**, with a fast byte search (`memchr`) on a limited number of threads. Every signature must match **exactly once** and point to a valid target start. A pattern that matches twice is rejected (`FX-E303`). Startup logs one summary line with resolve time (`ms`), full passes, and table/cache/scan counts.

Before any of this, FableExt checks a sample of function starts to see whether the game's code can be read. A protected game may decrypt it while it starts. If the code does not look like x64 code, FableExt looks again up to five times, 100 ms apart. If that does not help, it logs `FX-E302`, leaves every ID unresolved for this start and hooks nothing.

`fablex addrlib validate <table.json> --exe <game.exe>` requires a matching build with recorded offsets and checks listed function starts against `.pdata`. Plain `validate` still accepts an empty bootstrap table.

### Check the first build

Before release, run `fablex addrlib readiness --table data/addrlib/fablex-ids.json` to see missing lifecycle IDs. This read-only inventory exits 2 without an executable. After release, work on a local candidate using either route.

- For [Sledgehammer Desktop](#sync-from-sledgehammer-desktop-package-sync-v1), use the file written by `sync-preview --out-candidate`. Check the Steam build ID before publication.
- For [manual discovery](/architecture/release-day-runbook/), emit the three reviewed functions into a clean candidate. Run `addrlib scan` and then `addrlib regen --write` on that file to record offsets.

```bash
fablex addrlib validate candidate.json --exe "<game>/Fable.exe"
fablex addrlib readiness --table candidate.json --exe "<game>/Fable.exe" --json
```

The three required lifecycle functions must have distinct recorded offsets and matching `.pdata` function starts. A leaf function with no unwind entry can pass `validate --exe`, but `readiness` still reports it as `unconfirmed_start`. Review such an ID by hand.

`readiness` compares every signature that resolves on this executable with the recorded offset:

- If even one signature disagrees, the result is `signature_mismatch`, also when another signature
  matches. A signature with several matches gives `signature_ambiguous`, and one that points outside
  the file gives `signature_invalid`. Each of these blocks a required ID.
- An old signature that finds nothing is harmless, as long as another signature confirms the
  recorded start and none conflict or fail.
- If no signature matches, the ID is `structural_only`. For a required ID, `readiness` then fails
  with exit 2, even when `validate --exe` accepts the recorded start. Find a unique matching
  signature for this exact build.

Matching signatures still don't tell you what the function does. Confirm that by hand before you hook it.

For example, after a patch, `sync-preview` updates the recorded offsets of known IDs but keeps their existing signatures. If `game.save_game` becomes `structural_only`, review the new function in Sledgehammer and use `fablex addrlib find --exe <exe> --rva <hex> --json` to propose a signature. Check that it finds only the function you reviewed. Append it to the ID in a copy of the candidate, keep the older signatures, and rerun readiness on both builds. Then make a new canary report for the changed table and rerun readiness with that report, because the previous report covers only the original table digest.

Resolve any blockers before the in-game self-test. Review save success and path warnings even on success. Add `--report canary.json` to verify the mock canary against the exact executable hash and table. Without that option, a successful check covers the lifecycle addresses alone.

### Review every supported build

`readiness` and `verify-canary` are offline diagnostics. A v1 report without provenance can still pass those checks. `fablex run --canary-out` writes `"origin":"mock"` and is useful for rehearsal only.

For release, use the final table bytes and repeat the following on **each** listed executable. A table change invalidates evidence even for builds whose offsets stayed the same.

1. Independently verify the purpose and calling contract of each required lifecycle binding. Run the in-game self-test and follow the existing in-game report and maintainer review process. Keep executables, traces and local paths private.
2. Supply a reviewed `fablex.canary-report/1` from actual live checks with top-level `"origin":"live"`, `exe_sha256`, `table_digest` (`sha256:<hex>`), `passed: true` and unique passing `checks` entries with `id` and `passed`. The required IDs are `ids.resolve_all`, `hero.health.read`, `gold.adjust_round_trip` and `vfs.override_served`. The [gameplay tests](/architecture/gameplay-tests/) write this report as `canary-report.json` when they run in Fable with this table and a throwaway save. In a game without loose files, `vfs.override_served` can pass on a replaced whole archive, and its `detail` then says so. This CLI cannot perform or certify a live run. If a live check is unavailable, leave the build unapproved. Never relabel a mock.
3. Record independent trial outcomes in a local JSON file. Count each trial once, including failures. A confirmed trial is a correct binding checked against independent evidence. A held trial was withheld, an ambiguous trial has competing matches, a miss has no result, and a false acceptance is a wrong binding treated as correct. Reviewers must confirm all three required bindings and reject any false acceptance. Other unsuccessful trials stay visible. This example illustrates the arithmetic only.

```json
{"total":6,"confirmed":3,"held":1,"ambiguous":1,"missed":1,"false_acceptances":0}
```

Create the two review directories first. Use the lowercase executable hash as the filename in each. From the repository root, with `$exe` set to the exact local executable, run these offline checks.

```powershell
$table = "data/addrlib/fablex-ids.json"
$sha = (Get-FileHash -Algorithm SHA256 $exe).Hash.ToLowerInvariant()
fablex addrlib record-evidence --table $table --exe $exe --report "data/addrlib/canary/$sha.json" --trials trials.json --reviewed-semantics --out "data/addrlib/evidence/$sha.json"
fablex addrlib verify-release --table $table --canaries data/addrlib/canary --evidence data/addrlib/evidence
```

`record-evidence` reruns readiness against the local EXE and creates a new `fablex.address-evidence/1` record. It refuses to overwrite a file. Review and archive superseded files outside these directories. The record contains hashes, the verified lifecycle IDs, the review declaration and counts. It contains no executable bytes or paths.

`verify-release` checks the exact table and report bytes against each record. It rejects missing, extra or duplicate records. Both standalone publication and runtime packaging check staged tables. A tagged release with supported builds must come from a commit on main so its verifier and records went through the normal merge process. An empty bootstrap table remains preview only.

These checks show that the files belong together. They can't prove where a report came from, that the trials were independent, or what a function does at runtime. The maintainer who reviews the pull request must compare the evidence with the actual in-game results before approving it.

Signature kinds:

| Kind | Finds | Survives |
| :-- | :-- | :-- |
| `pattern` | A unique IDA-style byte pattern in code, optional `offset` and RIP-relative `rip: { disp_at, insn_len }` follow | Small code changes. `addrlib find` leaves out every byte that holds a distance, because those change in every build |
| `string_ref` | The single `lea reg, [rip+X]` that references a unique string | Recompiles that keep the string. If the code between the function start and the `lea` changed a little, the start is taken from the EXE's exception directory. If it changed a lot, the ID counts as broken |
| `vtable_slot` | Slot `N` of an MSVC RTTI type's primary vtable (`.?AVPlayer@@`) | Anything that keeps the virtual method order |
| `registered_name` | The function the game itself registers under `name` in one of its own lists (script functions, console commands). `beside` holds 2 to 8 other names of that list, which prove it is the right one, and `via` says how the list is laid out. `addrlib find --name` writes it | Any change to the function itself. It is refused when most of the names in `beside` are gone, or when the name leads to more than one function. It cannot see a list that the game builds in memory from other data |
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

**A field that mods can write needs two different signatures.** With one, nothing notices when an update makes it match an instruction that reads another field, and a mod then writes to the wrong place. With two, the ID counts as broken when they disagree. Without more help, the command above looks for a second instruction in the same function and tells you which one it took. A second signature from another function is a better check, so add `--also <RVA>` with an instruction from one when you can (repeat it for more). Don't use two copies of the same small function: an update changes them together.

`readiness`, `record-evidence` and `verify-release` refuse a table where a [gameplay recipe](#gameplay-recipes) can change the game through a field with one signature. That covers the fields of setters, `items` and `stats`, the `field` of a [value recipe](#prices-damage-and-other-values), and every pointer field on the way to the object. Fields that recipes only read, and fields that only `fablex.addr.write_field` uses, are not checked. Give those two signatures as well when you can.

**A field without a signature.** A field may have an empty `signatures` list when a build in the table has an offset for it. It then works on exactly those builds. On any other one the ID is missing (`FX-E304`), as an old offset is never tried on a new build. `regen` and `patch` keep the stored offsets and report the ID as broken on a new build, until `addrlib merge` brings its offset. Mods can't use such a field in the first hours after a game update, so give it signatures when you can find some.

**Many fields at once.** Sledgehammer's [`living-world`](https://github.com/fallenclocks/sledgehammer/blob/main/docs/LIVING-WORLD.md) maps the people and things in a running game's memory. Its `ids` command turns the values that you gave names to into a table of `field_offset` IDs, with signatures from up to three functions each, or with none where no function surely uses the value. Add them with `fablex addrlib merge --table fablex-ids.json --from ids.json --exe <game.exe>`, look at the result, and run it again with `--write`. After an update, Sledgehammer moves the names to the new version by what the things look like, and `patch` finds the fields by the code. When the two disagree about an ID, `merge` leaves it as it was and exits with 2.

**The whole table from the install folder.** Sledgehammer's [`library`](https://github.com/fallenclocks/sledgehammer/blob/main/docs/LIBRARY.md) goes from the folder of the game to such a table: `sledgehammer-discover library "<game folder>" --want data/wanted-ids.json`. [`data/wanted-ids.json`](https://github.com/fallenclocks/fable-ext/blob/main/data/wanted-ids.json) lists what FableExt wants, such as the player, health, gold, residents and settlements. The result holds IDs and the [recipes](#gameplay-recipes) that use them, and `merge` takes both. A recipe that the table already has in another form is refused and stays as it was. The [release-day runbook](/architecture/release-day-runbook/#the-short-way-from-the-folder-to-a-candidate-table) says when to use it.

### Globals (`data` IDs)

A `data` ID is a global, such as the pointer to the player object. If you know a function that uses it, list that function's globals and pass the right one to `--data`:

```powershell
fablex addrlib find --exe <game.exe> --globals <function RVA>
fablex addrlib find --exe <game.exe> --data <global RVA> --emit-id world.player_singleton --into candidates.json
```

`--data` takes signatures from two different functions when it can, and the ID counts as broken when they disagree after an update. If it finds only one, it says so, and nothing would notice a wrong match. `readiness` doesn't check globals for a second signature, so look at those IDs yourself after every update. The tool also can't tell you what a global holds. Check that in the running game with the [explorer](/reference/explorer/).

You can still write a signature by hand. In a disassembler, find an instruction that reads the global, such as `mov rbx, [rip+X]`. Copy its bytes and enough of the following ones to be unique, and put `??` for the four bytes of the distance:

```json nocheck
"world.player_singleton": {
  "kind": "data",
  "description": "Pointer to the player object",
  "signatures": [
    { "kind": "pattern", "pattern": "48 8B 1D ?? ?? ?? ?? 48 3B 0B 74 66", "rip": { "disp_at": 3, "insn_len": 7 } }
  ]
}
```

`disp_at` is where the distance starts in the instruction and `insn_len` is the instruction's length: 3 and 7 for this form. Also put `??` for the distance of every later `call`, jump or `[rip+X]` in the pattern. Then run `regen` and check that the offset it reports is the address of the global in the disassembler. The tools cannot check that for you.

Like a field, a global may have an empty `signatures` list when a build in the table has an offset for it, and then works on exactly those builds. A `function` ID always needs a signature, because a hook in the wrong place crashes the game.

## Gameplay recipes

`fablex.player`, `fablex.inventory`, `fablex.stats` and the game clock get their game side from the ID table. The optional `gameplay` block says how each function uses the mapped IDs, so a new table can turn them on without a new FableExt build.

```json nocheck
"gameplay": {
  "functions": {
    "player.get_health": { "kind": "field", "object": ["world.player_singleton"], "field": "character.health" },
    "inventory.get_count": {
      "kind": "call",
      "function": "inventory.count_item",
      "args": [{ "object": ["world.player_singleton", "player.inventory"] }, "item"]
    }
  },
  "items": {
    "fable:gold": { "kind": "field", "object": ["world.player_singleton"], "field": "player.gold" },
    "fable:health_potion": { "kind": "id", "raw": 4102 }
  }
}
```

`functions` is keyed by the Lua name without `fablex.`: `player.get_health`, `player.set_health`, `player.get_max_health`, `player.set_max_health`, `player.get_damage_multiplier`, `player.set_damage_multiplier`, `player.get_god_mode`, `player.set_god_mode`, `inventory.get_count`, `inventory.add_item`, `inventory.remove_item`, `stats.get`, `stats.set` and `world.game_time_hours`. A recipe is one of three kinds:

| Kind | Does | Keys |
| :-- | :-- | :-- |
| `field` | Reads or writes one field | `object`, `field`, and `divide` when the game stores another unit (`3600` for a clock kept in seconds) |
| `global` | Reads a number that stands in the program's own data and not in an object | `parts`: what to add up, each with a `data` ID, its `type`, and `divide` |
| `call` | Calls one function | `function`, and `args`, one per argument of its `prototype` |

- **`object`** is the way to the object. It starts at a `data` ID that holds a pointer, or at a `function` ID that takes nothing and returns one. Each further ID is a `ptr` field to follow. The path is walked again on every call.
- **`parts`** has one entry for most values. A clock that keeps the hour and the minute apart has two: `[{ "data": "world.time_of_day", "type": "i32" }, { "data": "world.time_of_day_minute", "type": "i32", "divide": 60 }]`. Such a value can only be read.
- **`args`** entries are `"value"`, `"item"`, `"stat"`, `"count"`, `{ "object": [...] }`, `{ "int": 0 }` or `{ "bool": true }`.
- **`items` and `stats`** name what mods can use. `id` gives the game's own number, passed as `"item"` or `"stat"` to the `call` recipes. `field` is for a single amount kept in a field, such as gold, and needs no function.

Some functions need another one: `player.set_health` needs `player.get_max_health`, `player.set_max_health` needs `player.get_health` and `player.set_health`, and `inventory.add_item` and `inventory.remove_item` need `inventory.get_count`.

Each recipe is on or off by itself. The tools refuse a table with a recipe that breaks a rule. The game leaves that recipe out, along with any whose IDs did not resolve on the running build, and the log says why. Mods ask with `fablex.player.is_available("set_health")`.

The same recipes turn on three [game actions](/reference/contracts/#actuators-fablexact), for scripts, native plugins and quest graphs. `fablex.act.spawn_item` needs `inventory.add_item`, `fablex.act.modify_stat` needs `stats.set`, and `fablex.act.adjust_gold` needs `fable:gold` in `items` and a way to add and remove it. A single `field` entry for gold is enough for that.

**Time skips come from the clock.** With `world.game_time_hours`, `fablex.world.on_time_skipped` works too. FableExt watches the clock while a mod listens. When it moves on by a quarter of an hour or more, faster than 600 times real time, that is a skip. The event comes once, about half a second after the clock is back at its normal speed, so a night that passes as a quick time lapse is one skip. The clock does not say why it jumped, so the `reason` is `other`. A clock that goes back means another save.

What these recipes cannot do yet: need more than one call. To change a value while the game works it out, such as damage or a price, use a [value recipe](#prices-damage-and-other-values). A setting such as god mode is written once, so a game that builds a new player object after a load may forget it.

:::caution[Nothing checks what a recipe means]
A recipe with the right types and the wrong function passes every check here. Try each one in the game before it ships, as you would a [prototype](#lua-fablexaddr).
:::

## Prices, damage and other values

Mods change prices, damage, rent and job pay with [`fablex.pipeline`](/reference/lua/pipeline/). The optional `pipelines` block says which game functions work those values out. FableExt then hooks them itself, and mods need no ID of their own.

```json nocheck
"pipelines": {
  "economy.price": [
    {
      "function": "shop.price_of",
      "value": "return",
      "context": {
        "shop_id": { "arg": 0, "read": { "field": "shop.id", "as": "id" } },
        "item_id": { "arg": 1, "as": "item" },
        "is_buying": { "arg": 2 }
      }
    }
  ],
  "combat.damage": [
    {
      "function": "character.apply_damage",
      "value": { "arg": 1 },
      "context": {
        "defender": { "arg": 0 },
        "defender_is_player": { "arg": 0, "is": ["world.player_singleton"] }
      }
    }
  ]
}
```

The IDs above are made up. The block is keyed by value. Each has a list of recipes, because the game may have one function for buying and another for selling:

| Value | Context keys | Can be refused |
| :-- | :-- | :-- |
| `economy.price` | `shop_id`, `item_id`, `is_buying`, `reputation_modifier` | Yes |
| `economy.property_income` | `property_id`, `settlement_id`, `is_wage` | No |
| `economy.job_reward` | `job_id`, `quality_tier` | No |
| `combat.damage` | `attacker`, `attacker_is_player`, `defender`, `defender_is_player`, `damage_kind`, `is_critical` | Yes |

The value before any change (`base_price`, `base_damage` and so on) is always there and needs no entry.

- **`function`** is a `function` ID with a `prototype`. It can have one recipe.
- **`value`** says where the number is: `"return"`, or `{ "arg": 1 }` for an argument, counted from 0. When the argument points to an object that holds the number, add its `field`, and `path` with the `ptr` fields to follow first. The changed number is in the object only during the call. Add `"after": true` when the function fills the object in, so that the number is there only afterwards.
- **`type`** is the integer type of an `int` argument or return value, `i32` if left out. `divide` works as in a gameplay recipe, for a game that counts in hundredths.
- **`veto`** is the number that makes the game call the action off, for when a mod refuses it with `validate`. Damage is then `0` if you leave it out. A price stays as it was, and the log says so at the start.
- **`context`** is what mods can know about the call. Leave out what you have not found: mods then see `nil`.

| A context entry | Gives |
| :-- | :-- |
| `{ "arg": 2 }` | The argument itself. An `int` can have a `type`, and `names` to give words to numbers. A `ptr` gives the address, for `fablex.addr.read_field` |
| `{ "arg": 1, "as": "item" }` | The item's ID from `gameplay.items`, or the game's number as text. Also `flag` for a boolean and `id` for the ID of a record |
| `{ "arg": 0, "read": { ... } }` | A field of the object the argument points to, written as in [`records`](#residents-and-settlements). For an item, use `"as": "id"` inside `read` and `"as": "item"` beside it |
| `{ "arg": 0, "is": ["world.player_singleton"] }` | Whether the argument points to that object. The path starts at a `data` ID |
| `{ "value": true }` | The same value every time, for a function that only sells |

What happens in the game:

- **A function is hooked when the first mod wants its value**, and not before. Without such a mod, the game's code stays as it is. `[safety] block_game_hooks` keeps all of this off.
- **A value is changed once.** When a price function calls another one from the same list to work out its answer, only the outer result is changed. A hit that sets off another hit counts as two.
- **Impossible numbers are left alone**, such as a price of `-1` for "not for sale".
- **The game does not wait long.** It can work a value out on any thread. When other Lua code is running for more than about two milliseconds, that one value stays as the game made it, and the log counts it (`FX-W414`).

`fablex.has("pipeline.economy.price")` tells a mod whether the value comes from the game on this build. The console command `trace economy.price` shows each value and every mod's step, also when no mod changes it. Use it to try a new recipe.

Choose a function that works out the final number for one action. If the game also uses it to draw a price list, mods change what the list shows as well, which is right for prices. If it runs for every object in every frame, look for one closer to the action.

## Residents and settlements

[`fablex.residents`](/reference/lua/residents/) and [`fablex.settlements`](/reference/lua/settlements/) read the people and the towns of the game. The optional `records` block says where the game keeps each list and which mapped fields hold which value. It only reads: nothing here can change the game.

```json nocheck
"records": {
  "residents": {
    "list": { "kind": "array", "object": ["world.population"], "items": "population.residents", "count": "population.resident_count" },
    "id": "resident.id",
    "fields": {
      "name": { "field": "resident.name", "as": "std_string" },
      "job": { "field": "resident.job", "names": { "3": "blacksmith" } },
      "settlement": { "path": ["resident.home"], "field": "house.settlement_id", "as": "id" },
      "opinion": { "field": "resident.opinion" },
      "alive": { "field": "resident.alive" }
    }
  },
  "settlements": {
    "list": { "kind": "linked", "object": ["world.map"], "first": "map.first_town", "next": "town.next" },
    "id": "town.id",
    "fields": {
      "name": { "field": "town.name", "as": "utf16" },
      "reputation.generous": { "field": "town.rep_generous" },
      "reputation.feared": { "field": "town.rep_feared" }
    }
  }
}
```

The IDs above are made up. **`list`** is one of two kinds. `object` is a path as in a gameplay recipe.

| Kind | For | Keys |
| :-- | :-- | :-- |
| `array` | One block of memory with an entry per record | `object`, `items` (a `ptr` field to the first entry), and either `count` (a whole number) or `end` (a `ptr` field just past the last entry). Entries are pointers to the records. Give `stride`, the size of one record in bytes, when the records themselves are in the block. For a pool, also give `flags` and `free` |
| `linked` | Records that point to the next one | `object`, `first` (a `ptr` field of the object) and `next` (a `ptr` field of the record) |

- **A pool** is a block with a fixed number of places, and some are free. `count` is then the number of places. `flags` is a `ptr` field to a row of bytes, one for each place, and `free` is the bit that the byte of a free place has, for example `128`. A pool needs `stride` and `count`.
- **`id`** is a whole-number field with the game's own ID. It must stay the same for the whole playthrough. `empty_id` is the ID of an unused entry, if the game has those.
- **`fields`** are the values mods see. You choose the names. Use `name`, `job`, `trait`, `home`, `settlement`, `opinion` and `alive` for residents where they fit, so mods can rely on them. A name can have one dot: `reputation.generous` is `settlement.reputation.generous` in Lua.
- **`path`** lists `ptr` fields to follow from the record first. `divide` works as in a gameplay recipe. `names` gives words to numbers.
- **`as`** says what the bytes mean:

| `as` | The field's type | Mods see |
| :-- | :-- | :-- |
| left out | Any but `ptr` | A number, or a boolean for a `bool` field |
| `flag` | A whole number | A boolean |
| `id` | A whole number | The ID of another record, as text |
| `utf8`, `utf16` | `u8` or `u16` for text inside the record, `ptr` for text elsewhere | Text, up to 256 characters |
| `std_string`, `std_wstring` | `u8` or `u16` where the C++ string starts | Text, up to 256 characters |

A bad list or `id` turns the whole kind off, and a bad field only itself. The log says why. While the game runs, a value that cannot be read is missing from that record. A list of more than 20,000 records, or one with the same ID twice, raises an error, because it means the recipe is wrong.

## Lifecycle IDs

Three reserved IDs connect FableExt's own events to the game. When the ID table defines them for the running build, the runtime hooks those functions itself (`FX-I060`):

| ID | Names the game function that... | After it returns, FableExt fires |
| :-- | :-- | :-- |
| `game.world_loaded` | finishes loading a world (new game or save) | `on_world_ready` (Lua, native, `world_ready` hook point) |
| `game.save_game` | writes a save file | `on_save` and `fablex.game.saving`, then writes the co-save |
| `game.load_game` | reads a save file | loads the co-save, then `on_load` and `fablex.game.loaded` |

The hooks only queue the event. It runs at the start of the next frame, on the frame thread, like all other mod code. Mods should subscribe to the events instead of hooking these functions. A mod that hooks one of them gets a conflict naming `fablex.lifecycle`.

Save and load need the save file's path. `path_arg` on the ID says which argument holds it:

```json nocheck
"game.save_game": {
  "kind": "function",
  "description": "Writes a save file",
  "signatures": [ { "kind": "string_ref", "string": "SaveGame: writing %s", "offset": -96 } ],
  "path_arg": { "index": 1, "encoding": "utf16" },
  "success_return": "non_zero"
}
```

`index` counts integer arguments from 0 (`rcx`, `rdx`, `r8`, `r9`, then stack arguments up to 7); `encoding` is `utf8` or `utf16`. If a function takes a slot number or an object instead of a path, leave `path_arg` out and give the table a [save folder](#save-folder).

Optional `success_return` on `game.save_game` (`"non_zero"`, `"zero"`, or `"bool_true"`) tells FableExt how to tell whether the game's save succeeded from its return value. When absent, every return counts as success. When present and the save returns failure, FableExt closes the save boundary (`sledgehammer_io::save` on the Sledgehammer runtime) with `succeeded = false`, logs a warning, skips `on_save`, and leaves any previous co-save untouched.

A fourth reserved ID, `game.update`, names the game function that updates the world once per frame. When the ID table has it, mods tick from there instead of from DXGI `Present`, so `on_tick` runs on the thread that changes the game's state. Without it, or while the game does not call it for a second, `Present` ticks mods. Players can turn it off with [`[boot] tick_source = "present"`](/reference/runtime-config/#keys).

### Save folder

`save_folder` is a top-level key of the table. It tells FableExt where the game keeps its saves, for save and load functions without a `path_arg`:

```json nocheck
"save_folder": { "path": "%LOCALAPPDATA%\\Fable\\Saves", "files": "*.sav" }
```

- `path` is the folder. `%VAR%` is expanded. Saves can be in subfolders, up to four levels down.
- `files` is optional. It says which file names are saves, with `*` for any run of characters and `?` for one. Set it when the folder also holds other files, such as the index of a managed save folder.

After a save, FableExt takes the newest matching file. For a load, it takes the one matching file that the game reads between the call of `game.load_game` and `game.world_loaded`. If the game reads two or more, FableExt cannot know which one it loaded, so it pauses new co-save writes until a load it can identify (`FX-W060`). Then narrow `files`, or choose a function that reads only the save it loads.

A player can replace the path with [`[lifecycle] save_dir`](/reference/runtime-config/#keys). Older FableExt builds ignore the key.

A lifecycle function must take only integer or pointer arguments (at most eight) and return nothing or an integer: the hook forwards exactly that. The IDs are found on release day with [`fablex addrlib find`](/reference/cli/#fablex-addrlib), as described in the [Release-day runbook](/architecture/release-day-runbook/).

## Regenerating after a game patch

`fablex addrlib` validates, scans and regenerates tables:

```sh
fablex addrlib validate data/addrlib/fablex-ids.json
fablex addrlib scan  --table fablex-ids.json --exe "<game>/Fable.exe"
fablex addrlib regen --table fablex-ids.json --exe "<game>/Fable.exe" \
  --steam-build-id 12345678 --write --report-md report.md
```

`regen` rescans every ID, diffs against the last known build and reports each ID as unchanged, moved, added or **broken** (exit code 2 when any ID is broken). The `Address library regeneration` workflow runs this only on a self-hosted runner that has the game installed. It reads the local Steam app manifest (no Steam credentials), reads the EXE in place, and opens a pull request that changes only the ID table (or updates the one already open for that build). Set the `ADDRLIB_PR_TOKEN` secret to a token with contents and pull-request write access so CI runs on those pull requests; with the default token GitHub does not start other workflows. A GitHub-hosted dry run exercises the same pipeline on a synthetic sample game.

On the self-hosted runner, the workflow runs `scripts/patchday/patch-day.ps1`, which uses `fablex addrlib patch`: `regen` plus checks and repairs. It marks IDs whose signatures still match but now land somewhere suspicious, re-finds broken IDs by comparing the new build with the previous one, and applies the repairs it is sure about. Publishing also requires [review evidence for every supported build](#review-every-supported-build). The whole flow, from the Steam update to a released table, is in the [Patch-day runbook](/architecture/patch-day-runbook/).

## One build of your plugin, many game builds

A native plugin that reaches the game only through IDs (`resolve_id`, `resolve_field`, hooks by ID) does not need a rebuild when the game updates. After a patch, FableExt ships a new ID table, and your same DLL gets the new addresses and offsets for the same IDs. (A FableExt release that no longer supports your plugin's ABI version is different. The host refuses the plugin with `FX-E108`, and you rebuild against the new SDK. Each host accepts `FABLEX_ABI_MIN_*` up to its own version, currently `0.3..=0.3`.) Two tests in `crates/fablex-stage/src/addressing.rs` check this in CI. One loads one plugin against two game builds (code moved, a struct grew) with two table versions and checks that it finds the right function and field on each. The other drops an ID from the newer table and checks that only the mods requiring it are disabled (`FX-E304`).

Hard-coded addresses or offsets, your own byte patterns, and struct layouts copied into your code all break this. Use IDs and `field_offset` IDs instead, and list every ID you need in `requires_ids`. FableExt then disables your mod when one is missing, and it never runs with a missing piece.

### Era breaks

An **era break** is a game update that changes the engine or the compiler so much that many IDs can't be found again. Functions get inlined or split, structs are reorganized, and signatures stop matching. Skyrim's 1.6 (Anniversary Edition) update was one. Nearly every address moved, the community Address Library needed a new ID database, and native plugins split into separate SE and AE builds until a shared library let one build cover both.

If that happens to Fable:

- **FableExt moves on to the new game version.** We start a new ID table for it. Mods keep using ID names, so most of them only need IDs that still exist.
- **IDs that no longer make sense are retired.** We never reuse a retired name for something else. The release notes list retired IDs and their replacements.
- **Authors** check the release notes for IDs they use, switch to the replacements, and publish an update. A mod whose `requires_ids` are all still there needs nothing. A plugin that relied on a struct layout through `field_offset` IDs keeps working as long as those fields still exist.
- **We don't support both eras side by side.** Players on an old game version keep the old FableExt release. See [Stability](/reference/stability/#when-the-game-updates).

## Stand-in tables for testing

`fablex addrlib standin-table --exe <game.exe> --out <FableExtMods>/_bin/fablex-ids.json` writes a table for any x64 game with two IDs at its entry point: `selftest.entry_by_offset` (stored offset for this exact EXE) and `selftest.entry_by_signature` (signature scan only). If the EXE has a function that does nothing but return 1, the table also has it as `selftest.returns_one`, which the self-test calls from Lua. `--dll <game.dll>` (repeatable) adds the entry point of a DLL the game loads as `selftest.dll_entry_by_offset` and `selftest.dll_entry_by_signature`; the first DLL that works is used. The in-game self-test uses it on the pre-release stand-in game to exercise both resolution paths and a real hook install and removal. The table contains short byte patterns copied from that EXE, so it is generated on the tester's PC and must never be committed or uploaded.

## Preview an offline review

The developer command `fablex addrlib preview-review --table baseline.json --exe sample.exe --bundle bundle.json --selection selection.json --review review.json` prints a candidate table to standard output. Keep all five files local and redirect output only to a new scratch file. Run `addrlib validate`, `addrlib scan` and a dry run of `addrlib patch --apply none` before considering a separate release review. The command has no installation or write option.

Use the original selection and decision files byte for byte. The command checks the EXE hash, both input hashes, the project revision, each approval and every signature. It requires a complete review covering all baseline IDs and checks prior offsets against one historical build. It preserves the old build records and increments the table revision once. The signatures are shared by all builds, so retest old builds too. A withheld ID, missing decision, unsupported shape, repeated build or disagreement stops the entire preview.

Only the main EXE is supported. Keep aliases, evidence, contracts, dispatch selectors and content keys in the local review files. The function previews are limited to the synthetic instance getter with an explicit float output and the unsigned 32-bit setter used as a comparison. Neither is installed or callable through this command. The reserved world-load, save and load IDs require independent lifecycle and path evidence outside this format. They remain unavailable.

The hashes only show that the files you provided belong together. They can't tell you who the reviewer was, repeat the original audit, or prove that a function is safe to call. Use local exports you trust, and keep candidate tables out of the runtime and release directories.

## Sync from Sledgehammer Desktop (`package-sync-v1`)

`sledgehammer.toml` at the repository root declares the `fable` Desktop profile and a data-only `[profiles.sync]` block targeting `data/addrlib/fablex-ids.json` under the `fablex.core` library namespace.

To enable two-stage sync from Sledgehammer Desktop, place this profile directory under `profiles/fable-ext/` and copy the built `fablex` binary to `checkers/fable-ext.exe` beside `sledgehammer-desktop.exe`. Desktop runs `fablex sync-preview --json` during Stage 1:

```sh
fablex sync-preview --json \
  --exe "<game>/Fable.exe" \
  --baseline data/addrlib/fablex-ids.json \
  --package "<staged>/dist/package" \
  --library fablex.core \
  --manifest-sha256 <64-hex-sha256> \
  --out-candidate "<staged>/candidate.json"
```

When running the checker directly, add `--steam-build-id <positive-integer>` or `--exe-version "<version>"` if you have verified them for this exact executable. You can supply both. The checker preserves existing metadata for this executable and never copies values from an older build. It rejects zero build IDs, blank versions and conflicts before writing. The candidate digest includes these values, so generate the canary report after setting them.

`sync-preview` verifies the pinned manifest digest, executable hash, `.shrt` payload, optional `--parent-manifest` release chain, and optional `--requirements` contract, writes the validated candidate table strictly to `--out-candidate` (leaving `--baseline` untouched), and prints a `sledgehammer.sync-preview/1` diff summary. For brand-new `function`, `data`, or `vtable` IDs, it synthesizes and verifies fallback signatures directly against `--exe` and holds newly added IDs on historical builds (`min_reader: 2`) so older builds cannot silently fall back to unreviewed signatures. New `field_offset` IDs must be declared in `fablex-ids.json` first with `field.owner`, `field.type`, and a `field_disp` signature. Stage 2 in Sledgehammer Desktop commits only `data/addrlib/fablex-ids.json` to a new local branch (`sledgehammer/r<release>-<manifest8>`) and never pushes or edits `main`.

