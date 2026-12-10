---
title: Licensing
description: Which parts of FableExt are MIT and which are MPL-2.0, and what that means for your mod.
---

FableExt is open source under two licenses. The copyright holder is "FableExt contributors". The full texts are in [`LICENSE-MIT`](https://github.com/fallenclocks/fable-ext/blob/main/LICENSE-MIT) and [`LICENSE-MPL-2.0`](https://github.com/fallenclocks/fable-ext/blob/main/LICENSE-MPL-2.0), and the split is in [`LICENSE`](https://github.com/fallenclocks/fable-ext/blob/main/LICENSE).

## What is under which license

| License | Covers |
| :--- | :--- |
| **MIT** | Everything a mod links against, copies or generates: `crates/fablex-abi`, `crates/fablex-sdk`, `sdk-types/` (`fablex_sdk.h`, `fablex_api.lua`), `schemas/`, `examples/`, these docs and all their code samples, `vortex-extension/`, and the files `fablex new` generates. |
| **MPL-2.0** | Everything else: the runtime (`version.dll` / `winhttp.dll` proxy, `fablex_core.dll`, `fablex-crashwatch.exe`), the address library, the Lua script host, asset staging, the `fablex` CLI and the Mod Organizer 2 plugin. |

## What it means for your mod

- **Your mod can use any license**, including closed source. Loading into FableExt, calling its API, using the SDK headers or Lua stubs, or copying cookbook code does not put your mod under the MPL.
- **You can bundle FableExt's unmodified binaries** with a modpack or collection. Linking to the Nexus page is still preferred, so players get updates.
- **If you distribute a modified FableExt file** (for example a patched `fablex_core.dll`), the source of the files you changed must stay available under the MPL-2.0. New files you add can use any license. Please send fixes upstream instead of forking the runtime: one shared core is the point of FableExt.
- The `license` field in a mod's `manifest.json` is your mod's own license. `fablex new` fills in `MIT OR Apache-2.0` as a starting point; change it to whatever you want.

## Game content

Neither license covers Fable itself. The repository holds no game code, binaries or assets, and FableExt grants no rights to them.
