---
title: CLI reference (fablex)
description: Every fablex command, with its options and examples. Covers making, checking and packaging mods, managing installed mods, save files, and the maintainer tools.
---

The `fablex` executable (`crates/fablex-cli`) is the command-line tool for FableExt, on Windows and Linux. The [optional diagnostics download](/getting-started/installation/#pre-built-release-archives) for players has a smaller version with only `check`, `conflicts`, `doctor`, `explain`, `bisect`, `save`, `lock`, `install`, `uninstall`, `update` and `mods`. Run `fablex <command> --help` for every option.

## `fablex new`

Make a new mod that builds and runs right away:

```bash
fablex new <mod_id> --lang <lua|rust|cpp> [--dir <path>] [--sdk-path <checkout>]
fablex new <mod_id> --tier asset [--dir <path>]
```

- `<mod_id>`: must match `^[a-z0-9][a-z0-9_-]{1,63}$`.
- `--lang lua`: Lua script mod (`scripts/init.lua`, `config.defaults.toml`) with editor autocomplete: the API types are copied to `.fablex/types/fablex_api.lua` and wired up in `.luarc.json`, and `.vscode/extensions.json` recommends the Lua extension. With `fablex` on `PATH`, open the generated folder in VS Code and choose **Terminal > Run Task** to run the mock game, watch for changes or build a FOMOD zip. The tasks in `.vscode/tasks.json` run only on request and stay out of release archives.
- `--lang rust`: native plugin crate (`Cargo.toml`, `src/lib.rs`) depending on `fablex-sdk` from the FableExt git repository. `--sdk-path` can point to a local checkout or the extracted Windows SDK.
- `--lang cpp`: native plugin with `CMakeLists.txt`, `src/plugin.cpp` and copies of `include/fablex_sdk.h` and the C++ wrapper `include/fablex.hpp`.
- `--tier asset`: patches and asset overrides only (`patches/sample.patch.json`, `assets/`). `--tier script` and `--tier native` still work and mean `--lang lua` and `--lang rust`.
- `--dir`: optional parent directory (defaults to the current working directory).
- Lua, Rust and C++ mods also get `AGENTS.md` and `CLAUDE.md`: notes for [AI coding assistants](/getting-started/ai-assistants/). Lua mods get the API as JSON too (`.fablex/types/fablex_api.json`).

Native mods list `plugins/<name>.dll` in `manifest.json`. While you develop, `fablex run` also finds the library in `target/debug`, `target/release` and `build/`.

## `fablex run`

Check mods quickly in a mock game without a window. It runs on any OS and needs no game files. It can't replace the real game, so test there with [`fablex dev`](#fablex-dev) before you release.

```bash
fablex run [<mod_or_mods_dir>...] [--watch] [--frames <n>] [--world-ready-frame <n>]
           [--expect <text>]... [--config-dir <dir>] [--id-table <path>]
           [--seed <u64>] [--repro <file>] [--record-repro <file>] [--permute <n>]
           [--canary-out <file> [--exe-sha256 <hex>]] [--no-gameplay] [--save-reload]
           [--save-file <file>] [--no-plugins] [--verbose] [--json]
```

- Each input is a mod folder (with `manifest.json`) or a mods folder holding several; the default is the current folder. Several mods run together, so cross-mod events work.
- The mock engine has every RPG domain and the gameplay functions (`fablex.player`, `fablex.inventory`, `fablex.stats`) enabled, backed by in-memory state, and a few made-up residents and settlements. Native plugins see no RPG domains yet, as in the game.
- `--no-gameplay` leaves all of that out, as on a game build that FableExt has not mapped yet. `is_available()` returns `false` and gameplay calls fail, so you can check what your mod does then. It does not go with `--repro`, `--record-repro` or `--canary-out`.
- The mock clock starts at 08:00 on day 1 and runs one in-game minute per real second. Thirty frames after `on_world_ready` the mock player sleeps 8 hours, so `fablex.world.on_time_skipped` handlers run in every session. Five frames later the player hits a bandit for 10 damage, a bandit hits the player for 8, and the player buys a health potion for 100 gold. When a mod uses [`fablex.pipeline`](/reference/lua/pipeline/) for `combat.damage` or `economy.price`, the `mock` lines show what it made of them. Lua windows (`fablex.ui.create_window`) are registered and listed with their hotkeys, but not drawn.
- A session runs `on_init`, `on_world_pre_init`, then `--frames` frames (default 120 at 60 FPS) with `on_world_ready` on frame `--world-ready-frame` (default 1), then the event `fablex.game.closing` and `on_shutdown`. Every `fablex.log` line and native log line is printed with its frame number.
- `--watch` keeps running at about 60 FPS and hot-reloads a mod when you save a `.lua` file under `scripts/`, its `config.defaults.toml`, or its file in `_config/`. If an entry script has a syntax error, its line is reported and the previous version keeps running. If the new version loads but then stops on an error, none of the mod's scripts run until you save a fix. The `reload` line says which of the two happened. A watch session runs until you stop it, so it only prints: nothing is kept, and it does not go with `--expect`, `--json`, `--repro`, `--record-repro`, `--permute` or `--canary-out`. To check for a line, run the mod once more without `--watch`:

  ```bash
  fablex run . --watch                    # while you edit
  fablex run . --expect "God mode on"     # when you want a verdict
  ```

- `--save-reload` tests your save data. One second after `on_world_ready` the mock player saves and then loads that save: `on_save`, `on_load` and `on_world_ready` run, and `fablex.cosave` has what a real save file would have kept. Your script is not started again, so its variables keep their values, as in the game. It does not go with `--repro` or `--record-repro`.
- `--save-file <file>` keeps save data between runs. The file is loaded before `on_world_ready`, if it exists, and written at the end. Run your mod twice with it to see what a player gets the next day, or keep a file from an old version of your mod to test its [`cosave.migrations`](/reference/schemas/#1-mod-manifest-manifestschemajson). It does not go with `--watch`, `--permute`, `--repro` or `--record-repro`.
- A function that looks like a callback but is never called, such as `OnWorldReady`, `on_update` or a `local function on_tick`, is reported with `FX-W415`. `fablex check` reports it too.
- `--expect` fails the run (exit `1`) unless some log line contains the text. Repeat it for several lines. A script error in any callback also fails the run, and so does a plugin that fails to load, returns an error or crashes. You can use this as a CI test for your mod. Lines your mod logs with `fablex.log.error` do not fail it. With `--permute`, the line must appear in every load order.
- The mock game reads new log lines once per frame and keeps up to 4,096 lines or 4 MiB in between. If a mod logs more than that at once, the oldest lines are lost and the output says how many. A watch session goes on. Any other run fails, because part of the log is missing. It then writes no `--record-repro` archive, and a `--canary-out` report says `"passed": false`.
- `--json` prints one JSON report on stdout when the session ends (`passed`, `errors`, `problems`, `warnings`, `missing_expectations`, `lost_log_lines`, `loaded`, `plugins`, `frames` and every log line) and sends the progress lines to stderr. `problems` has the errors that a mod's code raised, split into `mod_id`, `code`, `message`, `file`, `line`, `traceback`, `locals` (the local variables of the failing calls) and `frame`. It does not go with `--watch`.
- `fablex run` starts `fablex-mock`, which ships next to `fablex` in the SDK download. From a source checkout, build it with `cargo build -p fablex-stage --features mockgame --bin fablex-mock` (or set `FABLEX_MOCK` to its path).
- `--no-plugins` leaves out native plugins and runs only Lua and data.
- `--profile` prints each mod's time per frame and memory use at the end. `--enforce-budget` applies the real frame limits and fails the run if a mod goes over them.

## `fablex dev`

Work on a mod in the real game.

```bash
fablex dev [<mod_dir>] --game <game_dir> [--once] [--replace] [--interval-ms <ms>]
fablex dev [<mod_dir>] --game <game_dir> --stop
```

- Checks the mod together with everything else in `<game_dir>/FableExtMods/`, compares patches with the game's own files (like `fablex check --game`), copies it to `FableExtMods/<mod_id>/`, and sets `hot_reload = true` and `live_link = true` under `[dev]` in `FableExtMods/_config/fablex.toml` (the rest of that file is kept).
- Then it watches `<mod_dir>` (default: the current folder). It copies every file you save, removes files you delete, and runs the check again. The game hot-reloads Lua and config changes. Native plugins (`.dll`) and `manifest.json` only take effect at the next game start, and `fablex dev` tells you when that applies.
- It copies the same files `fablex pack` ships (no `target/`, `.vscode/`, `AGENTS.md` and so on), and marks the copy with `.fablex-dev`. It refuses to overwrite a `FableExtMods/<mod_id>/` it did not make, such as an installed release of the same mod, unless you pass `--replace`.
- `--once` sets everything up and exits (exit `1` when the check finds errors). `--stop` removes the copy and turns hot reload and the live link off.
- While the game runs, it prints what your mod logs, with its errors. See [`fablex live`](#fablex-live) for more you can do with the running game.
- `--game` defaults to the `FABLEX_GAME_DIR` environment variable.
- In the game, the console command `reload <mod_id>` reloads a Lua mod by hand.

## `fablex check`

Check manifests, load order, patches (paths and value types), Lua syntax, the headers of game asset files, and what happens when several mods patch the same `.bxml` file:

```bash
fablex check <mods_dir> [--json] [--load-order <path>] [--game-build <ver>] [--game <game_dir>] [--strict] [--capabilities <list>] [--permute <n> [--seed <u64>]]
```

`--game` names the folder of your installed game. Patches and the files in `assets/` are then compared with the game's own files, so you find a misspelled item ID or file name before you start the game:

- `FX-W217` means that the game has no usable file at the patch's `target`. The message says why.
- `FX-W218` means that the file is there, but the patch does not fit it. The message names the operation that failed.
- `FX-W219` means that a file in `assets/` replaces nothing, because the game has no file with that path. If the game has a file with the same name in another folder, the message says where. Files in `new_assets/` are new on purpose and are not reported.
- All three are warnings. Add `--strict` if they should fail the check.
- The report lists the patched files it compared and counts the files that `assets/` replaces. With `--json` these are `game_files.found` and `game_files.replaced`.
- `game_files.not_checked` lists what could not be compared, each with a `why`. This happens with `.slt` databases, whose patches are only compared in the running game. It also happens with replacement files when a `.zip` of the game can't be read, or when the check sees no file of that type in the game.
- `.minizip` archives hold no file names, so the check can't look into them. The `FX-W219` message says so if the game has any.
- The check finds files [the way the game does at start-up](/architecture/runtime-asset-serving/#where-a-patch-gets-its-original), but its search may take up to two minutes. It reads the game's folder and writes nothing to it. Encrypted files are not read, but their names count.
- For replacement files only the path is compared, not what is in them.

`--capabilities` takes a comma-separated list of capability flags to treat as present, so each mod's `required_capabilities` can be checked as if the game offered them (`FX-E111` otherwise; the core's own capabilities are always included).

Default key bindings are compared across mods, from manifest `keybinds` and `keybind` settings in `config.ui.toml`. Two actions on the same chord, or a mod default on a key FableExt uses itself (`Grave`, `F9`, `F10`), give an `FX-E115` warning.

Character data in `character/tags.json`, `character/bodies.json` and the player's exclusion list is checked too (`FX-?6xx`). To ask which body rule would win for one actor template, with no game running:

```bash
fablex check <mods_dir> --explain-template <template> [--explain-fact name=value]... [--explain-wear slot=item]... [--explain-actor-id <id>] [--explain-seed <seed>] [--json]
```

See [Character data](/reference/character-data/#why-does-this-actor-look-like-this).

- Exits `0` when there are no `error`-severity diagnostics, or `1` when there is one (or a warning, with `--strict`).
- `--json` prints the JSON format that `mo2-plugin/fablex_diagnose.py` and CI read:

```json
{
  "schema_version": 1,
  "ok": true,
  "load_order": ["mod_a", "mod_b"],
  "diagnostics": [],
  "summary": { "errors": 0, "warnings": 0, "info": 0 }
}
```

- When a mod will not load at the next game start, the JSON also has `switched_off`, which says why in words. See [For mod manager authors](/reference/mod-managers/).

## `fablex inspect`

Look inside the game's binary files, including files in a `.zip` archive, and see what patches do to a `.bxml` or `.xml` file:

```bash
fablex inspect <file_or_archive> [--entry <ARCHIVE_PATH>] [--trace] [--patches <mods_dir>] [--diff] [--write-preview <OUT>] [--game-build <VER>] [--json]
```

Supported flags:

- `--entry <ARCHIVE_PATH>`: inspect (or `--trace`) one file inside a `.zip` archive, in memory. Store, Deflate and Forza LZX (method `21`, `XMemCompress` framing) entries are decoded. For encrypted entries (method `22`, TransformIT in Forza Horizon 5) you get a message that says so. FableExt ships no keys and only reads those files at runtime, after the game has decrypted them.
- `--trace`: show which mod changed each value in a `.bxml` or `.xml` file or archive entry, step by step (`base -> mod_a(*1.2) -> mod_b(+10)`).
- `--patches <MODS_DIR>`: the folder to load `<mod_id>/patches/*.patch.json` from during `--trace`.
- `--diff`: show what changed between the original and the patched file (requires `--trace`).
- `--write-preview <OUT>`: save the patched file and read it back to check it. Nothing is written if the trace has errors (requires `--trace`).
- `--game-build <VER>`: apply `when.build_gte` and `game_build_range` conditions as if on this Steam build or version (requires `--trace`).
- `--json`: print JSON on stdout.

Examples:

```bash
# Inspect an entry directly inside a .zip package
fablex inspect Media/Packages/Data.zip --entry data/economy.bxml

# Trace patches against an archived .bxml, show semantic diff, and write a verified preview
fablex inspect Media/Packages/Data.zip \
  --entry data/economy.bxml \
  --trace \
  --patches ./FableExtMods \
  --diff \
  --game-build 1.2.5 \
  --write-preview ./previews/economy_patched.bxml \
  --json
```

Supported `fablex-formats` containers and tables:

- `.modelbin` (`Grub` bundle & chunk walker: `Modl`, `Skel`, `Mrph`, `Skin`, `Mesh`, `VLay`, `VerB`, `IndB`, `MatI`)
- `.swatchbin` / `.pb` (`TXCB` / `TXCH` DXGI texture metadata)
- `.materialbin` / `.shaderbin` (`Grub`, `MATL`/`MATI`, `DXBC`, `SHDR`/`DXIL`)
- `.bxml` (ForzaTech binary XML, shown as the typed patch view; see [Binary XML format](/reference/bxml-format/); `--trace` / `--diff` / `--write-preview`)
- `.xml` (binary XML or plain text, with the same options as `.bxml`; see [XML files in plain text](/cookbook/tier1-patches-and-assets/#xml-files-in-plain-text))
- `.str` (`FSTR` / `LSBL` / `LSB2` localization tables, and the tables of Forza Horizon 6)
- `.zip` / `.minizip` (ZIP64, Forza LZX method `21` decoding, encrypted method `22` detection, `PGZP` streams)
- `.slt` / SQLite 3 (schema inspector with clean TFIT-encryption detection)

For a `.modelbin`, `fablex inspect` prints the blob table and points at `fablex mesh info`, which shows more.

### Offline SQLite row patches in Rust

For a synthetic in-memory SQLite database, use `fablex_bxml::patch_plan_to_slt_plan` on a plan built for the final mod selection. Call `fablex_formats::compile_slt_plan`, review its `warnings`, then pass the complete statement slice to `execute_slt_statements` on the same connection. Keep compiled batches local because they include original cell values. The CLI inspector remains read-only.

A selector such as `Prices[@id='item']/@cost` must match one row by default. Set `expect_matches` to an exact count or use `0` to allow any positive count. Missing rows fail unless `on_missing` is `warn` or `skip`. Structural edits, explicit `value_type`, and guards requiring target data or build evidence are unsupported. Integral edits use checked signed 64-bit arithmetic. Floating-point edits require values within the safe integer range of binary64.

For numeric keys on `INTEGER` and `NUMERIC` columns (including `DECIMAL`), write a signed 64-bit integer such as `-7`. Decimal points and exponents are rejected to prevent rounding to a different row. Nonnumeric IDs remain usable. Keys on `TEXT` columns stay literal.

Use ordinary main-schema rowid tables without a shadowing `rowid` column. The transaction checks the selected rows and original cells again. Conflicts, unexpected row changes, and extra writes from triggers or cascades roll back the batch. Use only trusted source plans and databases. Recompile older batches. Rust callers matching `SltOp` must handle `Matched`, and direct result or statement literals now need `warnings` or `bindings` respectively.

## `fablex mesh`

Inspect, survey, lint and compile meshes. Full guide: [Mesh tools](/reference/mesh-tools/).

```bash
fablex mesh info <file> [--entry <ARCHIVE_PATH>] [--json]
fablex mesh survey <dir> [--json] [--out <file>] [--paths] [--all-grub] [--no-archives] [--label <text>]
fablex mesh survey-diff <a.json> <b.json> [--json]
fablex mesh check <file|mod_dir|mods_dir> [--json] [--reference <ref.json>] [--family <id>] [--strict]
fablex mesh check <file.glb|file.gltf> [--sidecar <file>] [--skeleton <file>] [--mod <mod_dir>] [--json] [--strict]
fablex mesh build <file.glb|file.gltf> [--out <file> | --mod <mod_dir>] [--sidecar <file>] [--skeleton <file>] [--layout <id>] [--strict] [--json]
fablex mesh export <file> [--entry <ARCHIVE_PATH>] --out <file.glb|file.gltf> [--skeleton-only]
fablex mesh layouts [--json]
fablex mesh sample <dir>
```

- `info`: bundle version, blob table (tags, versions, sizes, metadata tags, `Name` metadata) and, once a decoder exists for the bundle's version, meshes, skeleton and morph targets. `--json` follows [`mesh_info.schema.json`](/schemas/mesh_info.schema.json). Fields that are not decoded yet are reported as `not_decoded`, never guessed.
- `survey`: statistics across a folder and the `.zip` archives in it: blob tags and versions, metadata tags, bundle versions, parse failures by error code. The report holds counts only, no file contents or names, and paths only with `--paths`, so it is safe to share. `--json` follows [`mesh_survey.schema.json`](/schemas/mesh_survey.schema.json).
- `survey-diff`: compares two survey reports, for example two games or the same game before and after a patch, and lists every counter that changed.
- `check`: runs the mesh lint rules ([`FX-E220` to `FX-E236`](/reference/error-codes/)) on a `.modelbin`, a glTF file (with its sidecar) or mods. `fablex check` runs the same rules on every mod. Exits `1` on errors (and on warnings with `--strict`).
- `build`: compiles glTF and its sidecar into a `.modelbin`, after every check passes; decodes the result again and compares it by value. With `--mod`, writes into `assets/<target>` and declares extra bones in `character/extra_bones.json`.
- `export`: writes a decodable `.modelbin` as glTF, or only its skeleton with `--skeleton-only`. Output stays on your machine.
- `layouts`: lists the byte layouts `build` can write. Only the `synthetic-v1` test layout exists until the game's format is mapped.
- `sample`: writes a made-up practice character to try the pipeline with no game files.

## `fablex texture`

Convert textures between `.dds` and ForzaTech's `.swatchbin` / `.pb`, and check them:

```bash
fablex texture info   <file> [--entry <path in zip>] [--json]
fablex texture pack   <input.dds> [-o <out>] [--srgb | --linear] [--container <layout>] [--guid <uuid>] [--strict] [--json]
fablex texture unpack <input.swatchbin> [-o <out.dds>] [--entry <path in zip>] [--json]
fablex texture check  <file, mod or mods folder> [--strict] [--json]
```

- `pack` takes `.dds` files only. Save a `.png` as `.dds` first; see [Your first texture swap](/tutorials/first-texture-swap/).
- `pack` writes `<input>.swatchbin` by default. Use `--linear` for normal and mask maps, and `--srgb` for color textures whose `.dds` does not say so.
- `--container` is `grub-pc` (default), `grub-durango` or `direct-txcb`. Which one Fable uses is not known yet.
- `check` looks for sizes DirectX 12 refuses, incomplete mip chains and normal maps saved as sRGB. `--strict` makes warnings fail too.

## `fablex patch-gen`

Edit a copy of a game table and let `fablex` write the [patch](/cookbook/tier1-patches-and-assets/) for you:

```bash
fablex patch-gen <base.bxml> <edited.bxml> --target Media/Data/Items.bxml -o patches/items.patch.json
```

- Both files can be `.bxml`, `.xml`, `.str` or a JSON data document. Without `-o` the patch is printed.
- `--numeric set|add|multiply` chooses how changed numbers are written (default `set`). `add` and `multiply` combine with other mods' changes; `set` overrides them.
- `--weak` writes `set_if_default`, `--prefer-upsert` writes `upsert` for new entries, and `--exclusive` marks the patch as exclusive.
- It refuses edits that only change the order of entries.

## `fablex pack`

Check a mod and make the `.zip` that you upload to Nexus:

```bash
fablex pack <mod_dir> [--out <zip_path>] [--fomod] [--json]
```

Both ZIP formats and `fablex dev` omit `Cargo.toml`, `Cargo.lock` and the entire `.cargo/` directory at the mod root, ignoring ASCII case. This keeps local `--sdk-path` dependencies out of the package. Files with those names under runtime data directories still ship, as do source files and licenses. Copy your release DLL into `plugins/` before packing.

Both `check` and `pack` validate settings, including `config.defaults.toml` without a settings menu. A development run can find a plugin under `target/` or `build/`. Packaging requires each `tiers.plugins`, `tiers.scripts` and `tiers.patches` entry at its exact path in the filtered archive. Each settings file has the same 4 MiB limit as in the runtime. Paths must be valid on Windows and distinct even when case is ignored. If preflight fails, the previous archive stays in place.

For a Windows native starter, build with `cargo build --release` or `cmake --build build --config Release` after configuring CMake. Copy the DLL from `target/release/` or the CMake release output to the path in `tiers.plugins`. Pack both formats, extract each into a fresh folder, then run `fablex run <extracted-mod-folder> --frames 10` and check the greeting. CI repeats this for Lua, Rust and C++ with `python scripts/onboarding/check_examples.py --scaffolds`. Unix CI stages a host library for the mock only. Build the Windows DLL for players.

`pack` refuses a plugin that the game could not load, such as a 32-bit DLL or a file that is no DLL at all. It warns, and still packs, when:

- a plugin is older than the one in your build folder;
- the sample files or the placeholder author from `fablex new` are still there;
- `assets/` or `new_assets/` holds files for editing tools, such as `.png`, `.fbx` or `.glb`, which the game cannot load;
- a callback has the wrong name (`FX-W415`).

`--fomod` adds the `fomod/info.xml` and `fomod/ModuleConfig.xml` files that Mod Organizer 2 and Vortex use.

### An installer with choices (`fomod.toml`)

Put a `fomod.toml` in your mod folder to let players pick optional parts. `fablex pack` turns it into the FOMOD files, so you don't write XML and don't need `--fomod`:

```toml nocheck
[info]
name = "Guild HUD"                # also: author, version, website, description, image

[[required_files]]                # always installed
source = "manifest.json"
[[required_files]]
source = "scripts"

[[steps]]
name = "Optional modules"

[[steps.groups]]
name = "Bounty rewards"
type = "SelectExactlyOne"

[[steps.groups.options]]
name = "Higher rewards"
description = "Raises guild bounty rewards."
type = "Recommended"
files = [{ source = "patches/guild_bounties.patch.json" }]
flags = { bounty_patch = "on" }

[[steps.groups.options]]
name = "Leave rewards alone"
```

- A file entry has `source` (relative to the mod folder), and optionally `destination` (relative to `FableExtMods/`, default `<mod_id>/<source>`), `priority` and `is_folder`.
- `[[conditional_files]]` installs `files` only `when` the flags match, and `visible_when` on a step hides the step until they do.
- List every file the mod needs under `required_files`, including `manifest.json`.

`examples/guild-hud-toolkit/fomod.toml` is a complete one.

## `fablex codegen`

Write the editor and compiler files under `sdk-types/`, or check that they are up to date:

```bash
fablex codegen [--out-dir <sdk-types>] [--id-table <fablex-ids.json>] [--check]
```

- Regenerates `sdk-types/fablex_sdk.h` (C11/C++17 header via `cbindgen`), `sdk-types/fablex_api.lua` (LuaLS / LuaCATS stubs from `fablex-script`) and `sdk-types/fablex_api.json` (the same Lua API as JSON, parsed from the stubs).
- Also writes the ID catalogues `sdk-types/fablex_ids.lua`, `fablex_ids.h` and `fablex_ids.rs`: every published address-library ID as a constant, so editors can complete and check ID names. They are built from `data/addrlib/fablex-ids.json`, or the table given with `--id-table`.
- With `--check`, exits non-zero if the committed `sdk-types/` files are out of date.

## `fablex recon`

Read a report from recon mode, or examine a Windows EXE or DLL without starting it:

```bash
fablex recon <REPORT_OR_EXE> [--json]
```

`<REPORT_OR_EXE>` can be any of these. `fablex` works out which one it is:

1. **A `recon_report.json`** (`schema_version: 1`), which `forzatech-bridge` writes to `FableExtMods/_runtime/logs/recon_report.json`.
2. **A folder:** pass `FableExtMods/` or `_runtime/logs/`, and it finds `_runtime/logs/recon_report.json` (or `recon_report.json` / `recon.log`).
3. **An `.exe` or `.dll`** (PE32+). It reads the import table, looks for `version.dll`, `winhttp.dll`, `dstorage.dll`, `dstoragecore.dll`, `sl.interposer.dll`, `steam_api64.dll`, `d3d12.dll` and `dxgi.dll`, and gives a full day-1 recommendation without launching the game.
4. **A `recon.log`**, if there is no report. It turns the `[timestamp] [category] detail` lines into a `ReconReport` (`schema_version: 1`) and works out the same recommendations.

For a report from a running game, the output also has a "Not redirected" line for each file function that [FableExt counts but does not redirect](/architecture/day1-recon-playbook/#decision-tree-b-vfs-hook-strategy-recommended_vfs_strategy), with the first paths. `recon.log` has only the first call for each of these paths, so the counts from it are too low.

Examples:

```bash
# Offline Day-1 triage on the game executable before launching
fablex recon /path/to/Fable.exe

# Summarize live Recon Mode telemetry from a staging directory as JSON
fablex recon ./FableExtMods --json

# Parse a standalone recon_report.json or recon.log fallback
fablex recon ./FableExtMods/_runtime/logs/recon_report.json
fablex recon ./FableExtMods/_runtime/logs/recon.log --json
```

### Install survey (`--assets`)

```bash
fablex recon <install folder> --assets [--json] [--modelbin-samples 50] [--report-md survey.md]
```

Read-only survey of a game install for release day: file types with their four-byte magics, `.zip` and `.minizip` archives with entry counts, compression methods (0 store, 8 deflate, 21 Forza LZX, 22 encrypted, 31 LZ4) and encrypted entries, a parsed sample of `.modelbin` meshes, `.slt` databases, middleware DLLs (DirectStorage, Streamline, upscalers, Steam) and anything that looks like anti-cheat. Archives are read through their central directory only. The JSON report names every archive by its path in the install folder, so keep it to yourself. The Markdown summary only counts archives and can go into an issue. Neither holds file contents or absolute paths.

## `fablex bench`

Compare a report of the [gameplay tests](/architecture/gameplay-tests/) with the last good run in the same game.

```bash
fablex bench compare <bench-report.json> --history <dir> [--json]
```

- Lists checks that passed in the last good run and no longer do, checks that pass now and did not before, and checks that were not run this time.
- `--history` holds one last good run per game. Runs in the real game and in stand-in programs are kept apart. The new run replaces the old one only if nothing failed, was unstable, stopped working or was left unchecked.
- Exits with `2` when something stopped working, `1` when the report cannot be read, and `0` otherwise. The report's own failures are listed but don't change the exit code.

## `fablex observations`

Developer tool for Sledgehammer's offline discovery. It never launches or changes the game.

```bash
fablex observations export <game folder> --exe <game.exe> --out <exchange.json> [--rules <rules.json>] [--json]
fablex observations check <exchange.json> [--json]
```

- `export` reads `.bxml`, `.str` (`FSTR`, `LSBL`, `LSB2`, Forza Horizon 6), unencrypted `.slt` schemas and the members of `.zip` packages, identified by structure rather than file name, and writes a `sledgehammer.observations/1` (or `/1.1` when archive members are present) exchange for `sledgehammer-discover index --observations`. The output must be outside the game folder. It holds game keys and text, so keep it private.
- `--rules` names which BXML tags and attributes carry keys (`{"domain": "quest", "bxml": [{"tag": "Choice", "key": "id", "facts": [{"attr": "action", "predicate": "requests"}]}], "languages": [{"prefix": "loc/en/", "language": "en"}]}`). `"domains": [{"prefix": "ui/", "domain": "ui"}]` gives files under a path their own domain (longest prefix wins; others use `domain`). Rules cannot report native bindings (`routes_to`, `calls`, `reads`, `writes`). `requests` and `content_only` always use the file's domain. `uses_selector` needs a `registry.width` scope such as `quest_vm.u16`; values are written as padded `0x` hex, and a value that is not a number fitting the width is left out and counted as `bad_selector`.
- Unsupported input is counted by reason code, never named: `unsupported_format`, `encrypted`, `nested_archive`, `unsupported_compression`, `path_escape`, `too_large`, `byte_budget`, `fact_limit`, `depth_limit`, `field_too_long`, `malformed`. Encrypted members are never decrypted and nested archives are never expanded.
- The export stays within what `sledgehammer-discover` accepts (65,536 sources plus records, 16 MiB). If the facts would not fit, or a byte or fact budget runs out, nothing is written and the command fails with `fact_limit`, `byte_budget` or `exchange_too_large`.
- The terminal shows counts only, never paths, keys or text.
- `check` validates an exchange against the pinned schema and the importer's rules. Another major version is refused with `unsupported_major`, a newer minor with `unsupported_minor`, a selector that is not `0x` hex within its width with `bad_selector`, a request scope that is not its source's domain with `scope_not_domain`, and an oversized document with `exchange_too_large`.

## `fablex addrlib`

```bash
fablex addrlib validate <table> [--exe <game.exe>]
fablex addrlib verify-sig --table <table> [--sig <file>] [--pubkey <hex>] [--json]
fablex addrlib readiness --table <table> [--exe <game.exe> [--report <canary.json>]] [--json]
fablex addrlib scan  --table <table> --exe <game.exe> [--json]
fablex addrlib regen --table <table> --exe <game.exe> --steam-build-id <id> [--exe-version <v>] [--write] [--report-md <file>] [--report-json <file>]
fablex addrlib merge --table <table> --from <ids.json> --exe <game.exe> [--write]
fablex addrlib find  --exe <game.exe> (--grep <text> | --string <text> | --name <name> | --rva <hex> [--field <offset> [--also <hex>]...] | --data <hex> | --globals <hex> | --rtti <class> | --self-check [N]) [--json]
fablex addrlib standin-table --exe <game.exe> --out <table> [--dll <game.dll>]...
fablex addrlib sample --out <dir> [--variant 0|1|2]
fablex addrlib patch --table <table> --exe <new.exe> [--old-exe <old.exe>] [--apply high|none] [--accept ID=#N|ID=0xRVA] [--write] [--report-json <file>] [--report-md <file>]
fablex addrlib drill --old-exe <old.exe> --new-exe <new.exe> [--samples N] [--json] [--table-out <file>]
fablex addrlib manifest --table <table> --out supported-builds.json
fablex addrlib record-evidence --table <table> --exe <exe> --report <live.json> --trials <counts.json> --reviewed-semantics --out <new.json>
fablex addrlib verify-release --table <table> --canaries <dir> --evidence <dir>
fablex addrlib verify-canary --table <table> --report <canary.json> [--exe-sha256 <hex>] [--json]
fablex addrlib sample --pair --out <dir>
fablex addrlib preview-review --table <table> --exe <game.exe> --bundle <file> --selection <file> --review <file>
```

`merge` adds what Sledgehammer's `library` or `living-world ids` found on one build: the IDs, and the recipes that use them. It shows what would change, and `--write` changes the table. An entry that the table has in another form stays as it was, and the exit code is then 2. See [the whole table from the install folder](/reference/address-library/#fields-field_offset-ids).

`preview-review` prints a candidate table from a local offline review; see [Preview an offline review](/reference/address-library/#preview-an-offline-review).

[Release evidence](/reference/address-library/#review-every-supported-build) is separate from offline verification. `record-evidence` reruns readiness and binds a manual review to the exact EXE, table and live report. `verify-release` checks all listed builds without a local executable. Mock and legacy reports remain usable with `verify-canary` only as offline diagnostics.

`readiness` audits a [first-build candidate](/reference/address-library/#check-the-first-build) from `sync-preview` or manual regeneration. JSON uses `fablex.addrlib-readiness/1`.

- **Exit 0** means every check passed. Without `--report`, the canary was not checked.
- **Exit 2** means the verification is incomplete: a table-only inventory, a missing or invalid required lifecycle address, a leftover `recon.sample_function`, a field that a gameplay recipe can write with fewer than two signatures, or a failed supplied canary. `game.update` is optional.
- `validate --exe` accepts leaf functions without unwind records, but `readiness` needs a `.pdata` record for each required function start. Without one you get `unconfirmed_start`.
- A signature that disagrees with the recorded offset (`signature_mismatch`), matches more than once (`signature_ambiguous`) or points outside the file (`signature_invalid`) blocks a required ID.
- If no signature matches, the ID is `structural_only`. For a required ID this means `passed: false` and exit 2, even when `validate --exe` succeeds. An old signature that no longer matches is fine if another one matches only at the recorded start.

`validate --exe` requires an exact executable hash with at least one recorded offset. It checks each recorded offset against its ID kind. A function offset inside a known unwind range must match its start. A leaf function outside those ranges can still pass. Plain `validate` checks the table structure without requiring a build. `validate`, `scan` and `regen` are described in [Address library & hooks](/reference/address-library/#regenerating-after-a-game-patch).

`find`, `scan`, `regen`, `patch` and `validate` also take one of the game's DLLs as `--exe`. They then work on the [IDs in that DLL](/reference/address-library/#ids-in-a-dll).

`find` is for writing new IDs. It reads the EXE on disk and never runs it:

| Query | Shows |
| :-- | :-- |
| `--grep <text>` | Strings in the EXE's data sections that contain `text` (case-insensitive), each `lea` that references them and the function it is in (from the exception directory). `--limit` caps the list. |
| `--string <text>` | The same for one exact string. When exactly one function uses it, proposes signatures for that function. |
| `--name <name>` | The function the game itself registers under this name in one of its own lists, such as a script function or console command (a hash as `0x...`), and signatures for it. If the name leads to more than one function, lists them (exit 2). |
| `--rva <hex>` | Proposes signatures for the function containing that address. Add `--anchor <string>` (repeatable) for strings used inside it. |
| `--rva <hex> --field <offset>` | For a field ID: `--rva` is an instruction that reads the field and `--field` its offset (both hex). Proposes a `field_disp` signature with the displacement wildcarded, checked to resolve back to the offset. `--also <hex>` (repeatable) adds the signature of another instruction that reads the same field, which [fields that mods can write](/reference/address-library/#fields-field_offset-ids) need. Without `--also`, `find` looks for a second one in the same function. With `--emit-id`, also give `--owner <type>` and `--type <f32, i32, ptr, ...>`. |
| `--globals <hex>` | The writable globals that the function containing that address uses, with the instruction for each and whether it loads 8 bytes, as code does for a pointer. |
| `--data <hex>` | Proposes signatures for the global at that address, from two functions that use it when possible. `--emit-id` writes a [`data` ID](/reference/address-library/#globals-data-ids). Exit 2 if no signature works. |
| `--rtti <class>` | The primary vtable of an MSVC RTTI class (`Player`, `ns::Player` or `.?AVPlayer@@`) and its slots (`--slots`). |
| `--self-check [N]` | Tests the finder on this EXE: each of N sample functions must get at least one signature that resolves back to it, and at least 80% must get a byte pattern (a few functions have bytes that repeat elsewhere, such as identical template copies). Exit 2 if not. |

Proposals are a [`registered_name`](/reference/address-library/) when a list in the EXE names the function, a `string_ref` for each anchor string that is unique and used once, then the shortest unique byte pattern (12 to 128 bytes, with call, jump and RIP-relative operands wildcarded), at the function start or, when the start is a duplicate, inside the body with an offset back. Each proposal is resolved against the EXE before it is printed. `--emit-id <id> --into <table>` writes them into a local ID table (created if missing; `--description` sets the text), ready for `regen`.

The output holds RVAs, the game's own strings and short byte patterns. Keep it on your PC, and put only reviewed signatures into the ID table pull request.

## `fablex explore`

```bash
fablex explore --mock types [filter]
fablex explore --mock type <name>
fablex explore --mock ids [filter]
fablex explore --mock inspect <0xaddr | data id>
fablex explore --exe <game.exe> [--table <fablex-ids.json>] types | type <name> | ids [filter]
```

The [Game object explorer](/reference/explorer/) from the command line, with `--json` for scripts. `--mock` uses the built-in mock game, including live objects. `--exe` reads RTTI types from the EXE on disk (never runs it) and resolves the table's IDs against it; addresses are shown at the EXE's preferred base, and `inspect` needs a running game. Like `addrlib find`, the output holds the game's own names: keep it on your PC.

## `fablex doctor`

Checks a FableExt install and explains how to fix problems. By default, the CLI creates `_config/fablex.toml` if it is missing and keeps existing settings. Use `fablex doctor --read-only` to leave files untouched. The read-only option conflicts with `--reset-asset-strikes`, which clears recorded asset crashes.

```bash
fablex doctor [--game-dir <path>] [--mods-dir <path>] [--exe <name>] [--mod-manager <auto|mo2|vortex|none>] [--no-hash] [--read-only | --reset-asset-strikes] [--json]
```

- Finds the game folder on its own when run from `FableExtMods/_bin/` (as `Run-FableExt-Doctor.cmd` does), from the game folder, or from `FableExtMods`. `--game-dir` may also point at `FableExtMods`.
- Checks: the game `.exe` and `FableExtMods` location, Store / Game Pass installs (`FX-E502`), the proxy DLL (missing, misplaced, another mod's `version.dll`, both proxies at once, emptied by an antivirus), `_bin/` runtime files and `SHA256SUMS.txt`, `_config/fablex.toml` (syntax, kill switch, `allowed_exes`, test settings), the game build against `_bin/fablex-ids.json`, anti-cheat files and other DLL wrappers, mod folder layout (one folder too deep, files loose in `FableExtMods`, mods in the game folder), Vortex deployment manifests and MO2 load orders, `fablex check` on the mods, the last start in `_runtime/logs/fablex.jsonl`, and crash reports.
- Hashing the game `.exe` reuses the runtime's cache (`_runtime/cache/build_identity.json`) when it is still valid; `--no-hash` skips the game version check instead.
- `--mod-manager mo2` skips the mod checks (MO2's virtual folder only exists while MO2 runs the game; the MO2 plugin checks mods itself).
- Exits `0` when no check failed, `1` when one did, `2` if the report could not be printed.
- `--json` prints the envelope the Vortex extension and MO2 plugin read:

```json
{
  "schema_version": 1,
  "ok": false,
  "game_dir": "C:/Games/Fable",
  "mods_dir": "C:/Games/Fable/FableExtMods",
  "game_exe": "C:/Games/Fable/Fable.exe",
  "game_version": "1.0.0.0",
  "install": { "exe": "verified", "platform": "steam", "build": "listed" },
  "summary": { "fail": 1, "warn": 0, "info": 1, "ok": 11 },
  "checks": [
    {
      "id": "proxy",
      "status": "fail",
      "title": "FableExt's version.dll is not next to Fable.exe",
      "details": ["Found it here instead: C:/Games/Fable/FableExtMods/version.dll"],
      "fix": ["Move it into C:/Games/Fable (the folder with Fable.exe)."],
      "codes": []
    }
  ]
}
```

`install` says what the doctor knows about the game itself, apart from the counts:

- `exe`: `verified` (the ID table lists this exact file), `likely` (picked by name, or named with `--exe` or `boot.allowed_exes`), `unconfirmed` (a guess; `other_candidates` lists the rest), `not_a_program` or `missing`
- `platform`: `steam`, `store` or `unknown`
- `build`: `listed`, `unlisted` or `not_checked`

`status` is `ok`, `info`, `warn` or `fail`. `details`, `fix` and `codes` are left out when empty. Check `id`s are stable: `game_dir`, `store_build`, `proxy`, `core_files`, `release_hashes`, `config`, `id_table`, `anti_cheat`, `other_wrappers`, `mod_layout`, `mod_manager`, `mods`, `logs`, `crash_reports`, `proton`.

## `fablex explain`

Help for any `FX-*` code: what it means for the player's game, what they can do, and what the mod's author should do.

```bash
fablex explain FX-E304          # case does not matter
fablex explain FX-E304 --json
fablex explain --all            # one line per code
fablex explain --all --markdown # the list on the Troubleshooting page
```

The text lives in `crates/fablex-cli/src/codes.rs`. Tests fail if it and the [error code catalog](/reference/error-codes/) list different codes, or if the [Troubleshooting](/getting-started/troubleshooting/) page is out of date; regenerate that page's block with `cargo run -p fablex-cli -- explain --all --markdown`.

## `fablex api`

Look up a Lua function's signature, parameters, return values and description without opening the
docs.

```bash
fablex api                       # every function and callback, one per line
fablex api set_health            # one function (a part of a name lists every match)
fablex api fablex.config.get     # full names work too
fablex api on_tick               # callbacks your mod defines
fablex api FablexHookPoint       # table shapes and named types
fablex api --json                # the whole API as JSON (same as sdk-types/fablex_api.json)
fablex api config --json         # matches as JSON
```

It exits `1` when nothing matches. The data comes from the same source as the editor
autocomplete, and a test checks it against the functions that really exist at runtime.

## `fablex save`

Look inside the `.fablex` co-save files that FableExt keeps in `FableExtMods/_saves`, one for each game save. `show`, `diff`, `verify` and `park --list` only read. The others write files.

```bash
fablex save show   <save>.fablex [--json]                  # header, pairing and what each mod stores
fablex save diff   <older>.fablex <newer>.fablex [--journal] [--json]
fablex save verify <save>.fablex [--save <save>] [--json]
fablex save park   <save>.fablex [--list | --drop <mod_id>] [--json]
fablex save migrate <save>.fablex --mods <mods_dir> [--dry-run] [--json]
fablex save backup  <save>.fablex [-o <path>] [--include-save] [--json]
fablex save restore <backup> [--to <path>] [--force] [--json]
fablex save recover FableExtMods/_saves [--apply] [--json]
```

- `show` prints the format version, the save it is paired with, and each mod's keys and sizes.
- `diff` lists the keys each mod changed between two co-saves. With `--journal`, or when the older file is missing, it shows the change journal stored in the newer file instead.
- `verify` checks the co-save's checksums and, with `--save`, that it belongs to that game save (the SHA-256 pairing). It exits `1` if either check fails.
- `park` lists data kept for mods that are no longer installed (see [Co-saves](/reference/runtime-config/#co-saves)). `--drop <mod_id>` deletes that mod's parked data and rewrites the file, so copy the file first if you may want it back.
- `migrate` runs the [`cosave.migrations`](/reference/schemas/#1-mod-manifest-manifestschemajson) steps of the installed mods on the file. `--dry-run` shows the result without writing.
- `backup` checks the co-save and copies it to `<save>.fablex.bak.<time>`. `--include-save` copies the game save too.
- `restore` puts a backup back and keeps the file it replaces. It refuses a backup made for a different game save unless you pass `--force`.
- `migrate` and `backup` also take a game save instead of its co-save. `backup` then needs to run in the game folder.
- `recover` looks through the co-save folder for damaged co-saves and leftover files. It only reports, unless you pass `--apply`: then it sets damaged files aside, restores the newest good backup and removes leftover temporary files.

## `fablex test`

Run offline Lua unit tests (`tests/**/*.test.lua`) for a single mod folder or across every mod in a `FableExtMods/` directory:

```bash
fablex test [<path>] [--filter <substring>] [--config-dir <dir>] [--allow-empty] [--json]
```

Each test file runs in an isolated mock `ScriptHost` with the mod's lifecycle booted (`on_init`, `on_world_pre_init`, `on_world_ready`). Test scripts use `test(name, fn)`, `assert_eq`, `assert_ne`, `assert_true`, `assert_false`, `assert_near`, `assert_contains`, `assert_throws`, and `fablex_test` helpers (`tick`, `emit`, `trigger_keybind`, `set_config`, `click`, `edit`, `value`, `save`, `load`, `logs`). A failed `assert_eq` on two tables shows both and names the first field that differs. `--json` emits `fablex.test/1`.

`fablex_test.click(window, widget)` presses a button, checkbox or selectable row of one of the mod's [windows](/reference/lua/ui/), and `fablex_test.edit(window, widget, value)` changes a slider, combo, checkbox or text box. `window` is the window's `id`; `widget` is the widget's `id` or its label. Both call the mod's `on_click` or `on_change` right away, and fail for a widget that is missing or disabled.

`fablex_test.value(name, base, fields)` asks the mod's [`fablex.pipeline`](/reference/lua/pipeline/) handlers what they make of a value:

```lua nocheck
test("hits hurt less on easy", function()
  fablex_test.set_config("difficulty.preset", "easy")
  assert_near(fablex_test.value("combat.damage", 20, { defender_is_player = true }), 10)
end)

test("the first gold button gives 100 gold", function()
  fablex_test.click("menu", "+100")
  assert_eq(fablex.inventory.get_count("fable:gold"), 100)
end)
```

`fablex_test.save()` saves as the game does and runs `on_save`. `fablex_test.load()` goes back to that save and runs `on_load` and `on_world_ready`:

```lua
test("the counter survives a load", function()
  fablex.cosave.set("visits", 3)
  fablex_test.save()
  fablex.cosave.set("visits", 99)
  fablex_test.load()
  assert_eq(fablex.cosave.get("visits"), 3)
end)
```

## `fablex conflicts`

List everything in a `FableExtMods/` folder that more than one mod touches: declared `manifest.conflicts`, replaced files, exclusive paths, patches to the same file (and whether they combine), `pipeline_overrides` and default keybinds:

```bash
fablex conflicts [<mods_dir>] [--load-order <path>] [--mod <mod_id>] [--fail-on-conflict] [--json]
```

The player version of `fablex` has this command too. `--json` emits `fablex.conflicts/1`.

## `fablex install` and `fablex uninstall`

Add or remove a mod without a mod manager:

```bash
fablex install <mod.zip, folder or ID table zip> [--mods-dir <dir>] [--force] [--dry-run] [--json]
fablex uninstall <mod_id> [--mods-dir <dir>] [--purge-config] [--force] [--json]
```

- `install` checks the mod first and lists problems it would have with your other mods, such as a missing dependency. `--force` replaces a copy that is already installed, and `--dry-run` only shows the plan.
- `install` also takes an ID table download (`fablex-ids-<game build>.zip`) and puts the table in `_bin/`.
- Unpack `.7z` and `.rar` downloads first and install the folder. A mod with an installer that asks you to choose options needs Mod Organizer 2.
- Close the game first. On Windows, `install` and `uninstall` refuse while it runs.
- `uninstall` refuses if another enabled mod needs this one, unless you pass `--force`. Your settings for the mod stay in `_config/` unless you pass `--purge-config`.
- `--mods-dir` is `FableExtMods/` or the game folder. The default is the current folder. If you use Mod Organizer 2 or Vortex, install and remove mods there instead.

## `fablex mods`

List mods, turn them on or off, and change their order:

```bash
fablex mods list [--mods-dir <dir>] [--json]
fablex mods enable <mod_id>
fablex mods disable <mod_id>
fablex mods order [--set <id1,id2,...> | --move <mod_id> (--before | --after) <mod_id> | --reset]
```

`list` shows whether each mod will load and, if not, why: you turned it off, your mod manager did, it is missing from the load order, or something it needs is missing.

`disable` writes to `_config/disabled_mods.toml`, the same list as the F10 menu, and takes effect at the next game start. `order` edits `fablex_load_order.json`; `--reset` deletes it, which returns to the automatic order.

## `fablex update`

List the versions of your installed mods and ID table:

```bash
fablex update [--mods-dir <dir>] [--catalog <file.json>] [--json]
```

It never goes online and downloads nothing. With `--catalog`, it compares them with a local file of newest versions: `{ "id_table_version": 12, "mods": { "my_mod": { "version": "1.2.0" } } }`.

## `fablex bisect`

Find the mod that causes a crash or bug by testing half of the mods at a time. It keeps mods together with the mods they need.

```bash
fablex bisect start [<mods_dir>]     # then start the game and test
fablex bisect good                   # the problem did not happen
fablex bisect bad                    # the problem happened
fablex bisect status
fablex bisect reset [--disable-culprit]
```

The first test runs with every mod on, to confirm the problem is there. After each answer, `fablex` switches mods off through `_config/disabled_mods.toml` for the next test. `reset` puts your mods back as they were; `--disable-culprit` leaves the mod it found switched off.

To let a script do the testing:

```bash
fablex bisect run <mods_dir> --cmd "<command>" [--from-telemetry] [--max-steps 32] [--keep-state] [--json]
```

The command's exit code is the answer: `0` is good, `125` stops, anything else is bad. It can read `FABLEX_MODS_DIR` and `FABLEX_BISECT_ACTIVE_MODS`. `--from-telemetry` also counts a failed start, a new crash report or a fatal log line as bad.

## `fablex lock`

Record which mods and files a setup has, to share a mod list or check that two PCs match:

```bash
fablex lock export <mods_dir> [-o <file>] [--game-build <version>] [--include-files] [--json]
fablex lock verify <mods_dir> [--lock <file>] [--json]
fablex lock diff <a> <b> [--json]
```

`export` writes `fablex.lock.json` with a hash for each mod. `verify` exits `1` if anything differs. `diff` compares two lockfiles or mods folders.

## `fablex sync-sdk`

Update the JSON schemas (`.fablex/schemas/`), Lua API stubs (`.fablex/types/fablex_api.lua` and `fablex_api.json`) and optional C/C++ headers (`include/fablex_sdk.h`, `include/fablex.hpp`) in an existing mod folder to match the `fablex` you have installed:

```bash
fablex sync-sdk [<mod_dir>] [--lua] [--native] [--json]
```

## `fablex names`

Let your editor suggest the game's own item, stat, quest and character names while you write a Lua mod. The names come from your copy of the game and stay on your PC.

```bash
fablex names [<mod_dir>] --game <game_dir> [--rules <rules.json>] [--json]
fablex names --game <game_dir> --find <text> [--json]
```

Nobody can know where Fable keeps its names before it is out, so for now you have to pass `--rules`. Once we know, `fablex` will have the list built in.

- It writes `.fablex/types/local/game_names.lua` in your mod folder and refreshes the API types next to it. After that, typing `fablex.inventory.add_item("` in VS Code lists the items. Run it again after a game update.
- The names belong to the game, so don't publish that file. Git ignores its folder and `fablex pack` leaves it out.
- Items and stats are suggested as FableExt IDs. `HealthPotion` in the game's files becomes `fable:health_potion`, and the suggestion also shows the game's own spelling. Quests and character templates keep the game's spelling. IDs of other mods don't get a warning.
- A suggested name exists in the game's files, but that doesn't mean FableExt can already use it. `fablex.inventory.known_items()` lists the items that work.
- It reads `.bxml`, `.xml` and `.str` files and unencrypted `.slt` databases, also inside `.zip` archives. It never decrypts anything and never writes to the game folder.
- It exits with `1` and keeps the old file if it finds no names.

A rules file says where to look:

```json
{
  "schema_version": 1,
  "names": [
    { "kind": "item", "file": "data/items.bxml", "tag": "Item", "attribute": "name", "prefix": "OBJECT_" },
    { "kind": "stat", "file": "*.slt", "table": "Stats", "column": "Name" },
    { "kind": "quest", "file": "en/quests.str", "prefix": "Q_" }
  ]
}
```

- `kind` is `item`, `stat`, `quest` or `template` (the kind of character, as in `ev.template`).
- `file` is the end of the path, and `*` stands for any text. A `.zip` archive counts as a folder with the same name.
- `tag` and `attribute` are for `.bxml` and `.xml` files, and the attribute `_text` is the text between two tags. Use `table` and `column` for `.slt` databases. Leave them all out for the keys of a `.str` file.
- `prefix` keeps only the names that start with it. Item and stat IDs leave it out.

To write a rule, look for a name you know with `--find "health potion"`. It shows each file, tag and attribute (or table and column) that holds the text.

## `fablex mcp`

Start a read-only Model Context Protocol (MCP) server over stdio (JSON-RPC 2.0) for AI coding assistants. It offers `fablex_check` (with an optional `game` folder), `fablex_explain`, `fablex_api`, `fablex_doctor`, `fablex_inspect`, `fablex_conflicts`, `fablex_mods_list`, `fablex_test`, and `fablex_run`. `fablex_run` plays a mod in the mock game and returns the same report as `fablex run --json`. It runs only sandboxed Lua and data and never loads native plugins:

```bash
fablex mcp
fablex mcp --live --game <game_dir>
```

`--live` adds tools that act on the running game, through the same connection as [`fablex live`](#fablex-live): `fablex_live_status`, `fablex_live_lua`, `fablex_live_console`, `fablex_live_wait` and `fablex_live_reload`. Each answer also has the lines that your mods logged since the last call. Without `--live` the server can't reach the game.

## `fablex live`

Talk to the running game while you work on a mod. The game listens only when `live_link = true` is set under `[dev]` in [`fablex.toml`](/reference/runtime-config/), which `fablex dev` does for you:

```bash
fablex live status
fablex live lua "fablex.player.get_health()"
fablex live lua --mod my_mod "my_table"
fablex live lua - < script.lua
fablex live console perf
fablex live log [--mod my_mod] [--level warn] [--history]
fablex live watch --mod my_mod "state.phase" [--every-ms 100] [--changes <n>]
fablex live wait --mod my_mod "state.ready" [--timeout 30]
fablex live reload my_mod
```

- `--game <game_dir>` names the game folder. The default is the `FABLEX_GAME_DIR` environment variable, then the current folder.
- `lua` runs an expression, or several lines that end with `return`, and prints the value as JSON. With `--mod` the code runs inside that mod and sees its globals. A mistake in your code gives you an error message and never switches the mod off.
- `log` prints what the mods log and the errors they cause, as it happens. `--history` starts with what they logged since the game started.
- `watch` prints the value of some code now and whenever it changes. `--every-ms 0` looks at every frame.
- `wait` returns when the code gives something other than `false` or `nil`, which is useful in scripts.
- `--json` prints each result or event as one line of JSON.
- Several of these commands can run at the same time, next to `fablex dev` and an AI assistant.

Lua runs between two frames, for at most 2 ms per frame unless a single request takes longer. If the game draws no frame for 10 seconds, for example because it is minimized, waiting requests end with an error.

### Writing your own tool

The game writes the name of its Windows pipe to `FableExtMods/_runtime/live.json`. Open the pipe and send one JSON object per line. Each request needs an `op` and an `id` of your choice, and its answer has the same `id`. You don't have to wait for an answer before you send the next request.

```json
{"id": 1, "op": "lua", "code": "1 + 1"}
```

```json
{"id": 1, "ok": true, "result": 2}
```

| `op` | Fields | Result |
| :--- | :--- | :--- |
| `lua` | `code`, `mod` | The value of the code |
| `console` | `line` | The lines that the console prints |
| `reload` | `mod` | `null` |
| `mods` | | The loaded Lua mods, their state and time per frame |
| `stats` | | The frame number and what the connection costs |
| `subscribe` | `mod`, `level`, `history` | `null`, then a `log` or `problem` event for each line |
| `watch` | `code`, `mod`, `every_ms` | `null`, then a `value` event for each change, with the `id` of the request |
| `unwatch` | `watch`: the `id` of the watch | `null` |
| `wait` | `code`, `mod`, `timeout_ms` | The first value that is not `false` or `nil` |

A failed request answers with `"ok": false` and an `error` text. Events have an `event` field in place of `ok`. The first line you receive is a `hello` event with the protocol name, `fablex.live/1`. This protocol is experimental and may change.

## `fablex sync-preview`

The checker that Sledgehammer Desktop runs during its `package-sync-v1` table sync. It reads a verified Sledgehammer address package, projects it onto the current ID table and writes a candidate table, without touching the baseline. Developers only; see [Sync from Sledgehammer Desktop](/reference/address-library/#sync-from-sledgehammer-desktop-package-sync-v1) for the full command and what it checks.

```bash
fablex sync-preview --json --exe <game.exe> --baseline data/addrlib/fablex-ids.json \
  --package <dir> --library <name> --manifest-sha256 <hex> --out-candidate <file> \
  [--parent-manifest <file>] [--requirements <file>] [--field-specs <file> --field-specs-sha256 <hex>] \
  [--steam-build-id <positive-integer>] [--exe-version <version>]
```

Supply either metadata flag only when you know the value for this exact executable. Missing flags preserve existing values. Zero build IDs, blank versions and conflicts with recorded values stop the preview before it writes the candidate.
