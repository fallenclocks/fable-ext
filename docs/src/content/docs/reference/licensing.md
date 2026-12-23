---
title: Licensing
description: Which parts of FableExt are MIT and which are MPL-2.0, and what that means for your mod.
---

FableExt is open source under two licenses. The copyright holder is "FableExt contributors". The full texts are in [`LICENSE-MIT`](https://github.com/fallenclocks/fable-ext/blob/main/LICENSE-MIT) and [`LICENSE-MPL-2.0`](https://github.com/fallenclocks/fable-ext/blob/main/LICENSE-MPL-2.0), and the split is in [`LICENSE`](https://github.com/fallenclocks/fable-ext/blob/main/LICENSE).

## What is under which license

| License | Covers |
| :--- | :--- |
| **MIT** | Everything a mod links against, copies or generates: `crates/fablex-abi`, `crates/fablex-sdk`, `crates/fablex-spatial`, `sdk-types/` (`fablex_sdk.h`, `fablex.hpp`, `fablex_api.lua`, `fablex_api.json`, `fablex_ids.*`), `schemas/`, `examples/`, these docs and all their code samples, `vortex-extension/`, and the files `fablex new` generates. |
| **MPL-2.0** | Everything else: the runtime (`version.dll` / `winhttp.dll` proxy, `fablex_core.dll`, `fablex-crashwatch.exe`), the address library, the Lua script host, asset staging, the `fablex` CLI and the Mod Organizer 2 plugin. |

## What it means for your mod

**Short version: your mod is yours.** Pick any license you want, including "all rights reserved" or closed source.

- **Lua mods, Tier 1 patch/asset mods and native plugins can use any license.** Loading into FableExt, calling its API, linking against `fablex-sdk`, including `fablex_sdk.h`, using the Lua stubs or copying code from the cookbook does not put your mod under the MPL. All of those pieces are MIT.
- **You can require FableExt as a dependency** on Nexus without any license obligations.
- **You can bundle FableExt's unmodified binaries** in a modpack or collection. Keep the license files and `THIRD-PARTY-NOTICES.html` with them. Linking to the Nexus page is still better, so players get updates.
- **If you distribute a modified FableExt file** (for example a patched `fablex_core.dll`), you must make the source of the FableExt files you changed available under the MPL-2.0. New files you add can use any license. Please send fixes upstream instead of forking the runtime: one shared core is the point of FableExt.
- The `license` field in a mod's `manifest.json` is your mod's own license. `fablex new` fills in `MIT OR Apache-2.0` as a starting point; change it to whatever you want.

## Contributing

There is no CLA. Contributions are licensed under the license of the files they change (inbound = outbound), and contributors keep their copyright. See [`CONTRIBUTING.md`](https://github.com/fallenclocks/fable-ext/blob/main/CONTRIBUTING.md).

## Third-party code

FableExt's dependencies all use permissive licenses (MIT, Apache-2.0, BSD, ISC, Zlib and similar) or MPL-2.0, and CI checks every new dependency. Each release archive includes `THIRD-PARTY-NOTICES.html` and `vendored-c-libraries.txt` with their license texts. Credits for format research, such as Nenkai's [ForzaTools](https://github.com/Nenkai/ForzaTools), are in [`THIRD-PARTY.md`](https://github.com/fallenclocks/fable-ext/blob/main/THIRD-PARTY.md).

## Game content and trademarks

FableExt is an unofficial fan project. It is not affiliated with, endorsed by or sponsored by Microsoft, Xbox Game Studios or Playground Games. *Fable* is a trademark of the Microsoft group of companies.

Neither of FableExt's licenses covers Fable itself. The repository holds no game code, binaries, assets or keys, and FableExt grants no rights to them. The ID tables hold only names, offsets and short search patterns that locate the game's functions at runtime. Mods that include or change game assets fall under Microsoft's [Game Content Usage Rules](https://www.xbox.com/en-US/developers/rules), which allow personal, non-commercial use: don't sell mods or put them behind a paywall.

### Text for mod pages

FableExt's Nexus page uses the notice below. Mod authors are welcome to reuse it:

> This mod is an unofficial fan creation. It is not affiliated with, endorsed by or sponsored by Microsoft, Xbox Game Studios or Playground Games. Fable © Microsoft Corporation. Fable is a trademark of the Microsoft group of companies.
