---
title: Publish your mod on Nexus
description: What the zip of a Fable mod must look like, how players get update alerts, and how FableExt works with Mod Organizer 2 and Vortex.
---

Three steps take your mod from your folder to Nexus Mods:

1. Test it in the game, and put your name in `author` in `manifest.json`.
2. Run `fablex pack . --fomod` in the mod's folder. It checks the mod and makes the `.zip`.
3. Upload that `.zip`, and list FableExt as a requirement on your Nexus page.

After the first upload, [set `nexus_mod_id`](#update-alerts-set-nexus_mod_id) so players hear about your updates.

## What the zip looks like

Every mod has its own folder inside the game's `FableExtMods/`, so a mod can't overwrite the game's files or another mod's. `fablex pack` makes the first layout below. If you make the zip yourself, either one works:

```text
# Option A (recommended, and what fablex pack makes)
my_mod-1.0.0.zip
└── my_mod/
    ├── manifest.json
    ├── config.defaults.toml
    ├── assets/
    ├── patches/
    ├── scripts/
    └── plugins/

# Option B: inside FableExtMods/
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

Players hear about your updates through their mod manager, which checks Nexus. FableExt has no list of compatible mods, and the part that runs in the game never goes online.

- **Mod Organizer 2:** mods installed from Nexus already carry their Nexus ID. For a mod installed from a file, the FableExt plugin copies `nexus_mod_id` (and `version`) into MO2's mod info, so MO2's **Check for updates** covers it. Setting: `fill_nexus_ids` (on by default).
- **Vortex:** the FableExt Vortex extension does the same. It gives the mod Vortex's Nexus source and ID, and Vortex's update check covers it from then on.

Neither one replaces a Nexus ID that the manager already has. Keep `version` in `manifest.json` the same as the version on your Nexus file, or players will see updates that aren't there.

## How the Mod Organizer 2 plugin works

You don't need the rest of this page to publish a mod. It is for people who work on FableExt or are looking into a problem with Mod Organizer 2 (MO2). USVFS is the part of MO2 that shows mods to the game without copying them into its folder.

The plugin has three parts, in `mo2-plugin/`:

1. **`game_fable.py` (`BasicGame`):**
   - Finds Steam installations through the registry and `libraryfolders.vdf`.
   - Sets `dataDirectory` to `FableExtMods`, handles `nxm://` links (`fable` / `fable2027`), and configures `FableModDataChecker`.
   - Keeps the game's own saves separate for each MO2 profile. Co-saves are in `FableExtMods/_saves` (MO2 puts them in its Overwrite folder) and are matched to a save by its contents, so profiles don't mix them up. Do not clear `_saves` from Overwrite.
   - Stops `SteamAPI_RestartAppIfNecessary` from restarting the game outside MO2, where it would not see any mods.
2. **`fablex_mo2_sync.py` (`IPlugin`):**
   - On `onAboutToRun`, writes the order of MO2's left pane to `fablex_load_order.json` (see [`load_order.schema.json`](/schemas/load_order.schema.json)) in MO2's **Overwrite** folder. The real `<SteamGameRoot>` stays unchanged.
   - Records each mod's real path on disk (`real_path`), so that `fablex-stage` can watch it and hot-reload Lua scripts and configs through USVFS.
   - Gives mods installed from a file their Nexus ID from `nexus_mod_id`, when MO2 starts and when a mod is installed, so MO2's update check covers them (see above).
3. **`fablex_diagnose.py` (`IPluginDiagnose`):**
   - Runs `fablex check --json` before launch and lists what it finds under MO2's warning icon: `.bxml` patch conflicts, missing `required_domains`, dependency cycles and recent `crash_report_*.zip` files.
   - Lists the mods that will be off when the game starts, with the reason and, for two mods that cannot be used together, the one that stays on. Without the `fablex` CLI, it lists the mods that were off at the last game start.
   - Runs `fablex doctor --json --mod-manager mo2` and shows install problems (proxy DLL placement, missing runtime files, game version vs the ID table, kill switch, the last start's log) as "FableExt install: ..." entries that say how to fix them. Turn it off with the `run_install_doctor` plugin setting. See [Troubleshooting](/getting-started/troubleshooting/).

## Where players' settings go

A mod must never change its own `config.defaults.toml` while the game runs, because the next update of the mod would undo it. FableExt saves the player's changes in `FableExtMods/_config/<mod_id>.toml` instead. With MO2, that file is in the `Overwrite/_config/` folder.

## Load order without Mod Organizer 2

With Vortex or a manual install there is no `fablex_load_order.json`. FableExt then works out the order from `dependencies`, `optional_dependencies` and `load_after` in each manifest. Mods without such a rule load in alphabetical order of their ID.
