---
title: MO2 & Nexus Packaging
description: Mod Organizer 2 integration, standardized staging layout, FOMOD unwrapping, co-save isolation, and Vortex/standalone fallback.
---

FableExt treats **Mod Organizer 2 (MO2)** and **Nexus Mods** archives as first-class targets while preserving a deterministic standalone fallback for Vortex and manual installs.

## Standardized Staging Layout

`mo2-plugin/game_fable.py` sets MO2's `dataDirectory` strictly to `<SteamGameRoot>\FableExtMods\`. Because mods live inside `FableExtMods/<mod_id>/`, no mod archive can overwrite root game DLLs, and multiple mods patching the same `.bxml` remain simultaneously visible to `fablex-scene` instead of being silently hidden by USVFS.

### Nexus Archive Rules

Package your Nexus `.zip` using either of these two layouts (`FableModDataChecker` normalizes both automatically, including FOMOD installers):

```text
# Option A (Recommended): mod_id at archive root
my_mod-1.0.0.zip
└── my_mod/
    ├── manifest.json
    ├── config.defaults.toml
    ├── assets/
    ├── patches/
    ├── scripts/
    └── plugins/

# Option B: nested under FableExtMods/
my_mod-1.0.0.zip
└── FableExtMods/
    └── my_mod/
        └── manifest.json
```

### Update alerts: set `nexus_mod_id`

Put your mod's Nexus Mods ID (the number in its page URL, `nexusmods.com/fable2027/mods/<id>`) in `manifest.json`:

```json
{
  "schema_version": 1,
  "mod_id": "my_mod",
  "name": "My Mod",
  "version": "1.0.0",
  "nexus_mod_id": 1234
}
```

This is how players hear about your updates. FableExt does not keep a compatibility list and the game-side runtime never goes online; the mod managers' own update checks do the work:

- **Mod Organizer 2:** mods installed from Nexus already carry their Nexus ID. For a mod installed from a file, the FableExt plugin copies `nexus_mod_id` (and `version`) into MO2's mod info, so MO2's **Check for updates** covers it. Setting: `fill_nexus_ids` (on by default).
- **Vortex:** the same, through the FableExt Vortex extension: it gives the mod Vortex's Nexus source and ID, and Vortex's update check does the rest.

Neither ever replaces a Nexus ID the manager already has. Keep `version` in `manifest.json` equal to the version on your Nexus file, so "update available" means what it says.

## MO2 Companion Plugin Suite (`mo2-plugin/`)

1. **`game_fable.py` (`BasicGame`):**
   - Discovers Steam installations via registry and `libraryfolders.vdf`.
   - Sets `dataDirectory` to `FableExtMods`, handles `nxm://` links (`fable` / `fable2027`), and configures `FableModDataChecker`.
   - Enables **per-profile save isolation** for the native Fable saves. Co-saves are in `FableExtMods/_saves` (MO2 puts them in its Overwrite folder) and are matched to a save by its contents, so profiles do not mix them up. Do not clear `_saves` from Overwrite.
   - Applies the USVFS Steam relaunch guard so `SteamAPI_RestartAppIfNecessary` does not escape MO2's virtualized process tree.
2. **`fablex_mo2_sync.py` (`IPlugin`):**
   - On `onAboutToRun`, exports MO2's active left-pane priority order into `fablex_load_order.json` (conforming to [`load_order.schema.json`](/schemas/load_order.schema.json)) inside MO2's active **Overwrite** directory—never dirtying the real `<SteamGameRoot>`.
   - Records each mod's real disk path (`real_path`) so `fablex-stage`'s polling watcher can hot-reload Lua scripts and configs reliably through USVFS.
   - Gives mods installed from a file their Nexus ID from `nexus_mod_id`, when MO2 starts and when a mod is installed, so MO2's update check covers them (see above).
3. **`fablex_diagnose.py` (`IPluginDiagnose`):**
   - Invokes `fablex check --json` before launch to surface `.bxml` patch conflicts, missing `required_domains`, dependency cycles, and recent `crash_report_*.zip` bundles directly inside MO2's diagnostic warning icon.
   - Lists the mods that will be off when the game starts, with the reason and, for two mods that cannot be used together, the one that stays on. Without the `fablex` CLI, it lists the mods that were off at the last game start.
   - Invokes `fablex doctor --json --mod-manager mo2` to surface install problems (proxy DLL placement, missing runtime files, game version vs the ID table, kill switch, the last start's log) as "FableExt install: ..." entries with plain-language fixes. Turn it off with the `run_install_doctor` plugin setting. See [Troubleshooting](/getting-started/troubleshooting/).

## Config Layering & MO2 Overwrite

Never edit `<mod_id>/config.defaults.toml` at runtime—under USVFS, mutating an existing file inside a mod folder dirties that mod's staging folder and gets wiped on mod updates. Instead, `fablex-sdk` writes user overrides to a newly created `FableExtMods/_config/<mod_id>.toml`, which USVFS routes cleanly into MO2's `Overwrite/_config/` folder.

## Standalone & Vortex Fallback

When `FableExtMods/fablex_load_order.json` is absent (for Vortex or manual installations), `fablex-scene` deterministically solves load order from each mod's `manifest.json` constraints (`dependencies`, `optional_dependencies`, `load_after`) with lexicographical `mod_id` tie-breaking.
