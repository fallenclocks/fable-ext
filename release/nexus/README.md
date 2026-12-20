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

| Nexus file name | Category | Release asset |
| :--- | :--- | :--- |
| FableExt runtime | Main | `fable-ext-v<version>-win64-runtime.zip`. Bundles the ID table as `FableExtMods/_bin/fablex-ids.bundled.json` and the slim player `FableExtMods/_bin/fablex.exe` (`check`, `doctor`, `explain` only), so it is the only file players need. |
| ID table for game build `<build>` | Optional (Update after a game patch) | `fablex-ids-<build>.zip` from the `ids-v<n>` release (#35). Installs `_bin/fablex-ids.json`, which overrides the bundled table when its revision is the same or newer. Upload it after a game patch; until the first patch, the runtime's bundled table is enough. |
| SDK and CLI | Optional | `fable-ext-v<version>-win64-sdk-cli.zip` (full developer `fablex.exe` CLI, `fablex-mock.exe`, headers/Lua stubs, examples, and Rust SDK crates). |
| MO2 plugin | Optional | `fable-ext-v<version>-mo2-plugin.zip` |
| Blender add-on (mod authors) | Optional | `fablex_mesh_tools-<add-on version>.zip`. GPL-3.0-or-later and versioned on its own (it follows Blender, not the runtime), so it is never bundled into the runtime or SDK zips. Re-upload it only when its version changes. |

Paste the `SHA256SUMS.txt` lines for each file into its Nexus file description.

## Before publishing

- Remove any feature from the "For mod authors" list that doesn't work on the release build, especially mesh and texture replacement (#21, #23).
- The console and the settings menu need the overlay. If `[ui] overlay_enabled` still ships `false` (the overlay check on Fable didn't pass), change those two lines to say they are opt-in.
- Screenshots: a banner at launch; real shots on release day (console, settings menu, MO2 check, a starter mod working).
- Keep personal names out of the page. It is published from the FallenClocks account and signed "The FableExt maintainers".
