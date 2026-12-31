---
title: Vortex diagnostics extension
description: A standalone Vortex extension that runs fablex check on your deployed mods and shows conflicts inside Vortex. Post-launch status.
---

:::note[Status: post-launch]
This is an optional companion tool, a separate download on [GitHub releases](https://github.com/fallenclocks/fable-ext/releases). The FableExt runtime doesn't include it, and it doesn't add Fable support to Vortex. Treat it as something for after launch.
:::

The extension runs `fablex check <FableExtMods> --json` on your deployed mods and shows conflicts, schema errors, missing domains and dependency cycles inside Vortex. It works like the MO2 diagnostics plugin, with the same command and the same defaults (errors and warnings shown, info hidden). It is only active when the active game id is `fable`.

## What it does

- It runs a health check when Fable becomes the active game.
- After every deploy, it runs the check again and shows a notification (error or warning) with a **Details** button that opens a report for each mod.
- When FableExt will switch a mod off, the notification names it, and the report says why and which mod stays on. Without the `fablex` CLI, the extension shows the mods that were off at the last game start.
- A **Check FableExt conflicts** button on the Mods page runs it on demand.
- A second health check runs `fablex doctor --json --mod-manager vortex` on the game folder and shows install problems (proxy DLL, runtime files, game version, mod folders, files Vortex deployed that are gone, the last start's log, crash reports) on the Dashboard.
- A **Run FableExt doctor** button on the Mods page shows the full doctor report. See [Troubleshooting](/getting-started/troubleshooting/).
- A mod installed from a file gets its Nexus ID from its manifest's `nexus_mod_id`, so Vortex's own update check covers it. Mods installed from Nexus keep the ID Vortex already has. See [Update alerts](/getting-started/mo2-and-nexus/#update-alerts-set-nexus_mod_id).

## Install

1. Download `fable-ext-<version>-vortex-extension.zip` from [GitHub releases](https://github.com/fallenclocks/fable-ext/releases). To build it from the source code instead, run `npm run package` in `vortex-extension/`, which creates `dist/fablex-vortex-diagnostics-<version>.zip`.
2. In Vortex open Extensions, choose **Install From File**, and pick the zip. Alternatively copy the files into `%APPDATA%\Vortex\plugins\fablex-diagnostics\` so `info.json` and `index.js` sit directly in that folder, and restart Vortex.

## Locating the fablex CLI

The extension looks in this order: `cliPath` in the settings file, the `FABLEX_BIN` environment variable, then `PATH`. It never looks in mod folders or the game folder, because then a downloaded mod could have its own `fablex.exe` run after each deploy. If it finds none, a warning lists where it looked.

Settings live in `%APPDATA%\Vortex\fablex-diagnostics.json` (there is no settings UI yet):

```json
{ "cliPath": "C:\\tools\\fablex.exe", "timeoutSeconds": 15, "includeWarnings": true, "includeInfo": false }
```

See also [Publish your mod on Nexus](/getting-started/mo2-and-nexus/) and the [error code catalog](/reference/error-codes/). The full source README is `vortex-extension/README.md`.
