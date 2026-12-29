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

## Images

The images are in [`images/`](images). They're all original art in the logo's colors, with no pictures from the game.

| Image | Size | Where it goes |
| :--- | :--- | :--- |
| `page-header.png` | 1300 × 372 | The page's header image. It has no words on purpose: Nexus prints the mod's name over the lower left and fades the bottom to black. |
| `gallery-main.png` | 1920 × 1080 | The first image in the gallery, set as the main one. Nexus shows it in search results and mod lists. |
| `header-*.png` (seven) | 2540 × 200 | The section headings in the description. Nexus shrinks them to fit the text, so they stay sharp on high-resolution screens. |

`description.bbcode` has plain text headings, so the page works without the images. To add them:

1. Paste the text and save the page as a draft.
2. In the normal editor view (not `[BBCode]`), click at the start of a heading, drop in the image with the same name, then delete the text heading. Do this for all seven.
3. Preview the page, then publish.

Drop the files into Nexus's own editor instead of linking to GitHub or an image host. Vortex is being changed to show only description images stored on Nexus, and Imgur blocks visitors from the UK. If the editor won't take a dropped image, add it to the page's gallery and use its address in an `[img]` tag.

Leave the install guide's headings as text. It's a list of steps, and people search it for the option they need.

## Files on the page

Don't put `.exe` or `.cmd` files on the Nexus Mods **Files** tab. Nexus quarantines executables automatically and can hold an upload for 2–4 weeks, which would delay runtime updates and patch-day hotfixes. All player and mod-manager files are on this one `FableExt` Nexus page. Bundles with an `.exe` are on GitHub Releases and linked from the Description tab.

| Nexus file name | Category | Release asset |
| :--- | :--- | :--- |
| FableExt runtime | Main | `fable-ext-v<version>-win64-runtime.zip` (DLLs, config and data; no `.exe` or `.cmd` files). Includes the ID table as `FableExtMods/_bin/fablex-ids.bundled.json` and crash reporting inside `fablex_core.dll`, so it is the **only** file players need. |
| Address Library update (game build `<build>`) | Optional (Update after a game patch) | `fablex-ids-<build>.zip` from the `ids-v<n>` release (#35). JSON only. Installs `_bin/fablex-ids.json`, which overrides the bundled table without a file conflict. Each table includes the older builds, so keep one Optional File slot and replace/archive old versions on each patch. |
| MO2 plugin (needed for Mod Organizer 2) | Optional | `fable-ext-v<version>-mo2-plugin.zip` (Python only). MO2 can't create a Fable instance without it. |
| Blender add-on (mod authors) | Optional / Misc | `fablex_mesh_tools-<add-on version>.zip` (Python only, GPL-3.0-or-later, versioned with Blender). Re-upload only when its version changes. |

**On GitHub Releases (linked from the Description, because of the `.exe` files):**
- **Optional Diagnostics & Crash Watcher** (`fable-ext-v<version>-win64-diagnostics.zip`): `fablex-crashwatch.exe` (writes `crash.dmp` minidumps from outside the game), the smaller player `fablex.exe`, and `Run-FableExt-Doctor.cmd` / `Start-FableExt-SafeMode.cmd` / `Create-Support-Bundle.cmd`. It shares no files with the runtime zip.
- **SDK and CLI** (`fable-ext-v<version>-win64-sdk-cli.zip`, `linux-x64-cli.tar.gz`): full developer `fablex.exe`, `fablex-mock.exe`, headers/Lua stubs, examples, and Rust SDK crates.

Paste the `SHA256SUMS.txt` lines for each uploaded file into its Nexus file description. When updating an existing Nexus file, use **Add a new file -> Replace existing file (archive old version)** so MO2 and Vortex notify players of updates.

## Before publishing

- `install-guide.bbcode` recommends Fable Mod Manager and calls it an early test build. If a stable version is out by then, change that text here and on fablex.dev (search `docs/src/content/docs` for "test build" and "pre-alpha").
- Remove any feature from the "For mod authors" list that doesn't work on the release build, especially mesh and texture replacement (#21, #23).
- The console and the settings menu need the overlay, which is on by default. If the overlay check on Fable fails and the default is turned off for the release, change those two lines to say they are opt-in.
- Add real screenshots on release day, after `gallery-main.png`: the console, the settings menu, the MO2 check and a starter mod working.
- Keep personal names out of the page. It is published from the FallenClocks account and signed "The FableExt maintainers".
