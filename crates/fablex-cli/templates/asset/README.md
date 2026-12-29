# __NAME__

A FableExt Tier 1 data and asset mod (`__MOD_ID__`).

| Do this | Command |
| --- | --- |
| Validate manifest, patches and assets | `fablex check .` |
| Inspect a `.bxml` patch trace | `fablex inspect assets/Media/Data/Sample.bxml --trace --patches .` |
| Check for conflicts with other mods | `fablex conflicts ..` |
| Refresh embedded JSON schemas | `fablex sync-sdk .` |
| Package it for Nexus / FOMOD | `fablex pack . --fomod` |

JSON schemas are bundled in `.fablex/schemas/` and wired in `.vscode/settings.json` so VS Code
autocompletes and validates `manifest.json` and `patches/*.patch.json` offline. It also covers the
files of [experimental features](https://fablex.dev/reference/experimental/), which do nothing in
Fable yet.

Docs: https://fablex.dev/tutorials/first-data-mod/
