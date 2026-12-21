# __NAME__: notes for coding assistants

This is a FableExt Tier 1 data/asset mod (mod id `__MOD_ID__`) for the PC game Fable. Read this
file before changing anything.

## Files

- `manifest.json`: the mod's id, version, dependencies, conflicts, and patch list. Keep `"mod_id"`
  as `__MOD_ID__`.
- `patches/*.patch.json`: composable data patches (`add`, `multiply`, `set`, `upsert`, `remove`).
  Prefer `add` and `multiply` over `set` so patches stack cleanly with other mods. Use
  `value_from_config` or `when.config` to bind patch values to `config.defaults.toml`.
- `assets/`: clean-room or hand-authored replacement files matching the game's virtual paths.
- `config.defaults.toml`: default settings players override in `FableExtMods/_config/__MOD_ID__.toml`.
- `.fablex/schemas/`: bundled Draft 2020-12 JSON Schemas for offline validation. Refresh them with
  `fablex sync-sdk .` after updating FableExt.

## Check every change

1. `fablex check ..` validates `manifest.json`, load order, patches, and assets.
2. `fablex inspect assets/Media/Data/Sample.bxml --trace --patches patches/` verifies how patches
   apply to a `.bxml` target.
3. `fablex conflicts ..` checks for VFS, patch, and keybind overlaps against other mods.
4. `fablex explain <FX-CODE>` explains any diagnostic code.

## Rules

- Never copy game files, game code, or other mods' files into this folder.
- Prefer composable patches (`patches/*.patch.json`) over whole-file replacements in `assets/`.
- Ship with `fablex pack . --fomod` (excludes `.fablex/`, `.vscode/`, `AGENTS.md`, and `CLAUDE.md`).

Docs: https://fablex.dev/tutorials/first-data-mod/
