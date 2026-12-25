---
title: Vortex Diagnostics Extension
description: A standalone Vortex extension that runs fablex check on your deployed mods and shows conflicts inside Vortex. Post-launch status.
---

:::note[Status: post-launch]
The Vortex extension is a companion tool that lives in `vortex-extension/` in the repository. It is not part of the launch download and is not a Vortex game-support extension. Treat it as a post-launch add-on.
:::

The extension runs `fablex check <FableExtMods> --json` on your deployed mod set and shows conflicts, schema errors, missing domains and dependency cycles inside Vortex. It mirrors the MO2 diagnostics plugin: same CLI invocation, same defaults (errors and warnings shown, info hidden). It activates only when the active game id is `fable`.

## What it does

- A health check when Fable becomes the active game.
- After every deploy, it re-runs the check and raises a notification (error or warning) with a **Details** button that opens a per-mod report.
- When FableExt will switch a mod off, the notification names it, and the report says why and which mod stays on. Without the `fablex` CLI, the extension shows the mods that were off at the last game start.
- A **Check FableExt conflicts** button on the Mods page runs it on demand.
- A second health check runs `fablex doctor --json --mod-manager vortex` on the game folder and shows install problems (proxy DLL, runtime files, game version, mod folders, files Vortex deployed that are gone, the last start's log, crash reports) on the Dashboard.
- A **Run FableExt doctor** button on the Mods page shows the full doctor report. See [Troubleshooting](/getting-started/troubleshooting/).
- Update checks: a mod installed from a file gets its Nexus ID from its manifest's `nexus_mod_id`, so Vortex's own update check covers it. Mods installed from Nexus keep the ID Vortex already has. See [Update alerts](/getting-started/mo2-and-nexus/#update-alerts-set-nexus_mod_id).

## Install

1. In `vortex-extension/`, run `npm run package` to create `dist/fablex-vortex-diagnostics-<version>.zip`.
2. In Vortex open Extensions, choose **Install From File**, and pick the zip. Alternatively copy the files into `%APPDATA%\Vortex\plugins\fablex-diagnostics\` so `info.json` and `index.js` sit directly in that folder, and restart Vortex.

## Locating the fablex CLI

Searched in order: `cliPath` in the settings file, the `FABLEX_BIN` environment variable, then `PATH`. Mod folders and the game folder are never searched, so a downloaded mod can't get its own `fablex.exe` run after each deploy. If none is found, a warning lists where it looked.

Settings live in `%APPDATA%\Vortex\fablex-diagnostics.json` (there is no settings UI yet):

```json
{ "cliPath": "C:\\tools\\fablex.exe", "timeoutSeconds": 15, "includeWarnings": true, "includeInfo": false }
```

See also [Publish your mod on Nexus](/getting-started/mo2-and-nexus/) and the [error code catalog](/reference/error-codes/). The full source README is `vortex-extension/README.md`.
