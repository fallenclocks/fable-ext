# FableExt Diagnostics for Vortex

A standalone Vortex extension that runs `fablex check <FableExtMods> --json` on the
deployed mod set and shows conflicts, schema errors, missing domains and dependency
cycles inside Vortex. It mirrors the MO2 plugin in `mo2-plugin/fablex_diagnose.py`
(same CLI invocation, same severity defaults: errors and warnings shown, info hidden).

It activates when the active game id is `fable` (the constant `FABLE_GAME_ID` in
`lib/check.js`; aligned with the Fable game-support extension's id once published).
GitHub releases ship a ready-to-install `fable-ext-<tag>-vortex-extension.zip` archive.

## What it does

- Zero-step archive installer (`lib/installer.js`) normalizing `<mod_id>/manifest.json`,
  wrapper folders, root `manifest.json` zips, and the FableExt runtime archive (staging
  `version.dll` and `fallback-winhttp/winhttp.dll` safely without ever placing two proxies
  at the game root or allowing mod archives to touch framework binaries).
- Automatic `FableExtMods/fablex_load_order.json` synchronization (`lib/load_order.js`)
  after every deploy (`did-deploy`) plus an on-demand "Sync FableExt Load Order" button.
- Health check (`registerTest`) when Fable becomes the active game, with a short
  summary and per-mod details in the long description.
- After every deploy (`did-deploy`), re-runs the check and raises a notification
  (error or warning) with a "Details" button that opens a per-mod report dialog.
- A "Check FableExt conflicts" button in the Mods page toolbar runs it on demand.
- A second health check runs `fablex doctor --json --mod-manager vortex` on the game
  folder and reports install problems (proxy DLL, runtime files, game version vs ID
  table, mod folder layout, deployed files that are gone, last start's log, crash
  reports). Helpers are in `lib/doctor.js`.
- A "Run FableExt doctor" button and a zero-CLI "View FableExt Log" button in the Mods
  page toolbar.

## Locating the fablex CLI

In order: `cliPath` in the settings file, the `FABLEX_BIN` environment variable,
then `PATH`. Folders that mods deploy into (`FableExtMods`, the game folder and mod
staging folders) are never searched, because any downloaded mod could ship its own
`fablex.exe` there and it would run automatically after every deploy.
If none is found a warning explains where it looked.

Settings live in `%APPDATA%\Vortex\fablex-diagnostics.json` (no settings UI yet):

```json
{ "cliPath": "C:\\tools\\fablex.exe", "timeoutSeconds": 15, "includeWarnings": true, "includeInfo": false }
```

## Install

1. `npm run package` (or `node scripts/package.js`) creates `dist/fablex-vortex-diagnostics-<version>.zip`.
2. In Vortex open Extensions, choose "Install From File", and pick the zip.
   Alternatively copy the files into `%APPDATA%\Vortex\plugins\fablex-diagnostics\`
   (so `info.json` and `index.js` sit directly in that folder) and restart Vortex.

Zips and `dist/` are git-ignored; nothing built is committed.

## Develop

```
cd vortex-extension
npm test        # node --test  (no Vortex needed; Node 18+)
```

Parsing, formatting, CLI discovery and process running are in `lib/` and are covered
by tests. `index.js` is the only file that needs Vortex; it requires `vortex-api`,
which Vortex provides at runtime.
