# Nexus Mods page kit

Text to paste into FableExt's Nexus Mods page on release day (issue #66, epic #42). Nexus's description editor takes BBCode, so the long texts are `.bbcode` files: open the editor's source view (the `[BBCode]` toggle) and paste them in.

| Nexus field | Source |
| :--- | :--- |
| Name | `FableExt` |
| Summary (short description) | `The modding framework, script extender and address library for Fable (2027). Lua and native plugins, game hooks, runtime asset replacement and crash reports. Required by many mods.` |
| Category | Modders Resources and Tutorials (or Utilities, whichever the Fable page offers) |
| Adult content | No. Body replacement is described neutrally; adult body mods live on their own pages. |
| Description tab | [`description.bbcode`](description.bbcode) |
| Install guide (an Article, linked from the description) | [`install-guide.bbcode`](install-guide.bbcode). Same text as https://fablex.dev/getting-started/install-for-players/ |
| Requirements | None. |
| Permissions | Source available (link the repo). Asset use: "You may list FableExt as a requirement without asking"; no re-uploads of the runtime. |
| Version | The release tag without the `v`, for example `0.1.0`. |

## Files on the page

Keep the Nexus Mods **Files** tab free of `.exe` and `.cmd` files so Nexus's automated executable quarantine (which can hold uploads for 2–4 weeks) never delays runtime updates or patch-day hotfixes. All player and mod-manager files live on this single `FableExt` Nexus page; `.exe` bundles ship on GitHub Releases and are linked from the Description tab.

| Nexus file name | Category | Release asset |
| :--- | :--- | :--- |
| FableExt runtime | Main | `fable-ext-v<version>-win64-runtime.zip` (DLLs + config/data only — no `.exe` or `.cmd` files). Bundles the ID table as `FableExtMods/_bin/fablex-ids.bundled.json` and built-in in-process crash reporting inside `fablex_core.dll`, so it is the **only** file players need. |
| Address Library update (game build `<build>`) | Optional (Update after a game patch) | `fablex-ids-<build>.zip` from the `ids-v<n>` release (#35). JSON-only (zero binaries). Installs `_bin/fablex-ids.json`, overriding the bundled table with zero conflicts. Tables are cumulative, so keep one Optional File slot and replace/archive old versions on each patch. |
| MO2 plugin (needed for Mod Organizer 2) | Optional | `fable-ext-v<version>-mo2-plugin.zip` (Python only). MO2 can't create a Fable instance without it. |
| Blender add-on (mod authors) | Optional / Misc | `fablex_mesh_tools-<add-on version>.zip` (Python only, GPL-3.0-or-later, versioned with Blender). Re-upload only when its version changes. |

**Hosted on GitHub Releases (linked from Description, not uploaded to Nexus to avoid `.exe` quarantine):**
- **Optional Diagnostics & Crash Watcher** (`fable-ext-v<version>-win64-diagnostics.zip`): `fablex-crashwatch.exe` (out-of-process `crash.dmp` minidumps), slim player `fablex.exe`, and `Run-FableExt-Doctor.cmd` / `Start-FableExt-SafeMode.cmd` / `Create-Support-Bundle.cmd`. Zero file overlap with the runtime zip.
- **SDK and CLI** (`fable-ext-v<version>-win64-sdk-cli.zip`, `linux-x64-cli.tar.gz`): full developer `fablex.exe`, `fablex-mock.exe`, headers/Lua stubs, examples, and Rust SDK crates.

Paste the `SHA256SUMS.txt` lines for each uploaded file into its Nexus file description. When updating an existing Nexus file, use **Add a new file -> Replace existing file (archive old version)** so MO2 and Vortex notify players of updates.

## Before publishing

- `install-guide.bbcode` recommends Fable Mod Manager and says that it isn't released yet. If it has been released by then, replace those two lines with the download link, here and on fablex.dev (search `docs/src/content/docs` for "released").
- Remove any feature from the "For mod authors" list that doesn't work on the release build, especially mesh and texture replacement (#21, #23).
- The console and the settings menu need the overlay, which is on by default. If the overlay check on Fable fails and the default is turned off for the release, change those two lines to say they are opt-in.
- Screenshots: a banner at launch; real shots on release day (console, settings menu, MO2 check, a starter mod working).
- Keep personal names out of the page. It is published from the FallenClocks account and signed "The FableExt maintainers".
