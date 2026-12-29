<p align="center">
  <a href="https://fablex.dev"><img src=".github/assets/banner.svg" alt="FableExt: the modding framework, script extender and address library for Fable (2027) on PC" width="100%"></a>
</p>

<p align="center">
  <a href="https://github.com/fallenclocks/fable-ext/actions/workflows/ci.yml"><img src="https://github.com/fallenclocks/fable-ext/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI status"></a>
  <a href="https://fablex.dev"><img src="https://img.shields.io/badge/docs-fablex.dev-1f8f83" alt="Docs at fablex.dev"></a>
  <a href="#license"><img src="https://img.shields.io/badge/license-MPL--2.0%20%2B%20MIT-b07d2b" alt="License: MPL-2.0 and MIT"></a>
  <img src="https://img.shields.io/badge/platform-Windows%20%28Steam%29-24405c" alt="Platform: Windows, Steam version">
</p>

<p align="center">
  <a href="https://fablex.dev/getting-started/install-for-players/">Install</a> ·
  <a href="https://fablex.dev/tutorials/">Make your first mod</a> ·
  <a href="https://fablex.dev/examples/gallery/">Examples</a> ·
  <a href="https://fablex.dev/reference/lua/">Lua API</a> ·
  <a href="https://fablex.dev/status/">Status</a>
</p>

# FableExt: a modding framework for Fable (2027)

**FableExt is an open-source modding framework, script extender and address library for *Fable* (2027) on PC (Steam).** Players install it once, and other Fable mods run on top of it, the way Skyrim mods use SKSE and Address Library. Mod authors can write mods in Lua, Rust, C++ or plain data files.

> [!NOTE]
> *Fable*'s Early Access starts on February 18, 2027. FableExt is being built ahead of it and hasn't been tested on the real game yet. Until then it is tested in a mock game, a small DirectX 12 program and Cyberpunk 2077.

## What you can do with it

| If you want to | FableExt gives you |
| :--- | :--- |
| **Change game data** | [Small patches](https://fablex.dev/cookbook/tier1-patches-and-assets/) for prices, stats and other values. Patches from different mods can change the same file. |
| **Replace textures, models and bodies** | Files and bodies that are [swapped while the game runs](https://fablex.dev/cookbook/replace-a-body-mesh/), with no BodySlide-style build step. |
| **Script in Lua 5.4** | [Scripts that reload](https://fablex.dev/cookbook/tier2-lua-scripting/) in the running game when you save them. |
| **Write native plugins** | A Rust SDK and a C++ header, with [game functions you can hook by name](https://fablex.dev/cookbook/tier3-native-plugins/). |
| **Give players a settings menu** | [An in-game menu](https://fablex.dev/reference/settings-menu/) built from a settings file in your mod. |
| **Find out what broke** | `fablex doctor` to check an install, and crash reports that name the mod that crashed. |

## Make a mod in two commands

Download the Windows SDK from [Releases](https://fablex.dev/releases/), unzip it, add its folder to your `PATH` and run:

```bash
fablex new lanterns --lang lua
fablex run lanterns
```

`fablex run` loads the mod in a mock game, so you can try it before *Fable* is out:

```text
fablex mock game: 1 mod(s), mock bridge with every domain and gameplay enabled
  load   lanterns 0.1.0
  [frame    0] lanterns  info   Hello from lanterns!
  [frame    1] lanterns  info   The world is ready.
fablex mock game: 120 frame(s), 2 log line(s), 0 error(s)
  PASS
```

A cheat mod is about this long:

```lua
function on_world_ready()
  -- False until FableExt has found these functions in your version of the game.
  if not fablex.player.is_available() then return end

  fablex.player.set_god_mode(true)
  fablex.player.set_damage_multiplier(2.0)
  fablex.inventory.add_item("fable:health_potion", 3)
end
```

The [Lua tutorial](https://fablex.dev/tutorials/first-lua-mod/) builds this mod step by step. There are tutorials for [Rust](https://fablex.dev/tutorials/first-rust-mod/), [C++](https://fablex.dev/tutorials/first-cpp-mod/) and [mods without code](https://fablex.dev/tutorials/first-data-mod/) too, and the [`examples/`](examples) folder has finished mods to copy.

## How FableExt works

<p align="center">
  <img src=".github/assets/how-it-works.svg" alt="FableExt architecture. Data and asset mods, Lua scripts and Rust or C++ plugins sit on FableExt. FableExt has the load order and patches, the Lua sandbox, the plugin loader, the settings menu and console, the ID table and save data for mods. It runs on the Sledgehammer runtime inside Fable.exe." width="820">
</p>

A mod can mix all three kinds. [Market Day](examples/market-day) uses a patch, a Lua script and a Rust plugin together.

[Sledgehammer](https://github.com/fallenclocks/sledgehammer) is a separate project that does the low-level work inside the game process. Mods don't see it. They only use FableExt's own Lua API, SDK and C ABI.

## What happens when Fable updates

A game update moves the code that mods hook into. Mods built on FableExt ask for a function by name, such as `player.apply_damage`, and FableExt works out where it is in the version you're running.

```mermaid
flowchart TD
    A[Fable updates] --> B{{Is this version in the ID table?}}
    B -- Yes --> C[Use the addresses in the table]
    B -- No --> D[Search the game for each function]
    D --> E{{Was the function found?}}
    E -- Yes --> F[The mod loads]
    C --> F
    E -- No --> G[Only the mods that need it are switched off]
    G -. new ID table .-> F
```

Most mods should keep working without a new version from their author. [When Fable updates](https://fablex.dev/getting-started/game-updates/) covers what players should do after a patch.

## Coming from Skyrim or Cyberpunk 2077?

| You know | In FableExt |
| :--- | :--- |
| SKSE, RED4ext | The FableExt runtime, plus native plugins in Rust or C++ |
| Address Library for SKSE Plugins | The ID table, included in the download |
| Papyrus, Cyber Engine Tweaks Lua | Lua 5.4 scripts, with a console and overlay windows in the game |
| MCM | The settings menu, on F10 |
| BodySlide, Nemesis | Nothing to run. Files are swapped while the game runs |

The [full comparison](https://fablex.dev/getting-started/coming-from-other-games/) has more tools and the differences to watch for.

## Installing mods as a player

[Fable Mod Manager](https://fablex.dev/mod-manager/) installs FableExt and your mods, and can find the mod that crashes the game. It is an early test build, with its own [repository and downloads](https://github.com/fallenclocks/fable-mod-manager). Mod Organizer 2 and installing by hand work too, and the [install guide](https://fablex.dev/getting-started/install-for-players/) covers each of them.

<p align="center">
  <a href="https://fablex.dev/mod-manager/"><img src="docs/src/assets/mod-manager/mods-page.png" alt="Fable Mod Manager with four mods switched on and the settings of the selected mod beside them" width="720"></a>
</p>

## Common questions

**Which Fable games does it support?** Only the 2027 *Fable* from Playground Games, in the Steam version and in single player. It doesn't work with *Fable: The Lost Chapters*, *Fable Anniversary*, *Fable II* or *Fable III*. [What is FableExt?](https://fablex.dev/getting-started/what-is-fableext/) lists tools for the older games.

**Does it work with Game Pass?** No. The Microsoft Store and Game Pass versions aren't supported.

**Does it include any game files?** No. The ID tables hold only names, offsets and short search patterns that locate the game's functions while it runs.

**I'm writing a library for other mods. Do I need my own loader?** No. It can be a normal FableExt mod that other mods call by name. Read [Before you build a loader](https://fablex.dev/cookbook/expose-a-framework-api/#before-you-build-a-loader) first.

**Where do I get help?** Start with [Troubleshooting](https://fablex.dev/getting-started/troubleshooting/), then see [Getting help](SUPPORT.md).

## Working on FableExt

[`CONTRIBUTING.md`](CONTRIBUTING.md) is the full guide. These are the checks to run first:

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
```

| Folder | What's in it |
| :--- | :--- |
| `crates/` | The runtime, the SDK and the `fablex` command-line tool |
| `sdk-types/` | The C and C++ headers and the Lua autocomplete file |
| `schemas/` | JSON Schemas for manifests, patches and load orders |
| `examples/` | Finished mods in Lua, Rust, C++ and data files |
| `mo2-plugin/`, `vortex-extension/` | The Mod Organizer 2 plugin and the Vortex diagnostics extension |
| `docs/` | The source of [fablex.dev](https://fablex.dev) |

<details>
<summary><b>All crates and what they do</b></summary>

<br>

The Windows and DirectX 12 code is kept apart from the cross-platform crates, and the crates that read the engine's file formats are kept apart from the ones that solve load order and merge patches. Apart from the test host, crates only depend on lower tiers. CI checks these rules (see [Workspace crate DAG](https://fablex.dev/architecture/workspace-dag/)).

| Tier | Crate | What it does | Platform |
| :--- | :--- | :--- | :--- |
| **T0** | `crates/fablex-abi` | The `#[repr(C)]` C ABI for plugins, `query_domain`, 6 experimental domain vtables, and the source of the generated C header | Cross-platform |
| **T0** | `crates/fablex-formats` | Readers for ForzaTech files (`.modelbin`, `.swatchbin`/`.pb`, `.materialbin`, `.shaderbin`, `.bxml` read/write, `.str`, `.zip`/`.minizip`, `.slt`/SQLite), without `unsafe` | Cross-platform |
| **T0** | `crates/fablex-lua-debug` | Opens Lua's `debug` library for the host only, so crash reports can show local variables | Cross-platform |
| **T0** | `crates/fablex-proxy` | FableExt's own `version.dll` / `winhttp.dll` proxy, for CI and self-test comparison runs | Windows x64 (`cfg(windows)`) |
| **T0** | `crates/fablex-proxy-sledgehammer` | The `version.dll` / `winhttp.dll` proxy that ships, built on Sledgehammer's `sledgehammer-proxy` | Windows x64 (`cfg(windows)`) |
| **T0** | `tests/dummy-dx12-host` | A small DX12 program for CI that tests the proxy, HDR resize, Lua hot reload and crash capture. It can also act as a made-up game that is as unhelpful as a real one (`--mode start-up`) | Windows x64 (`cfg(windows)`) |
| **T1** | `crates/fablex-sdk` | Safe Rust wrappers for plugins, `export_fablex_plugin!`, layered TOML config, `.fablex` co-save API | Cross-platform |
| **T1** | `tests/dummy-dx12-host/faulty-plugin` | A plugin that crashes on purpose, so CI can check that the crash report names it | Cross-platform / Windows SEH |
| **T2** | `crates/fablex-spatial` | World-change file format (`world/*.json`) and the rules that merge it across mods. MIT, so editors and other tools can use it | Cross-platform |
| **T2** | `crates/fablex-bridge-api` | The `EngineBridge` and `FableRpgBridge` traits that hide the engine from the other crates, and `MockEngineBridge` | Cross-platform |
| **T3** | `crates/fablex-addrlib` | Address library: named IDs, the ID table (`fablex-ids.json`), signature fallbacks, and the regeneration and patch-day tools on Sledgehammer's scanner | Cross-platform |
| **T3** | `crates/forzatech-bridge` | DX12 ImGui overlay (SDR, HDR10, scRGB) and its input, file redirects that work under MO2, and recon mode | Windows x64 (`cfg(windows)`) |
| **T4** | `crates/fablex-scene` | Load order, the `.bxml` patch engine and its trace of who changed what, hook lists, the file override registry and boot rollback | Cross-platform |
| **T5** | `crates/fablex-character` | Character data: actor tags, conditions, rules and body packages | Cross-platform |
| **T5** | `crates/fablex-bxml` | Converts between `.bxml` and `DataDocument` without losing data, for the CLI and the runtime | Cross-platform |
| **T6** | `crates/fablex-script` | A sandboxed Lua 5.4 VM (`mlua`) per mod with memory and instruction limits, the `fablex.events` bus, hot reload, and the LuaLS stub generator | Cross-platform |
| **T7** | `crates/fablex-settings-menu` | Optional in-game mod settings menu (MCM-style) built from each mod's `config.ui.toml`. An overlay window now, an entry in the game's pause menu later | Cross-platform |
| **T7** | `crates/fablex-cli` | The `fablex` CLI (`new`, `run`, `dev`, `check --json`, `inspect --trace`, `pack --fomod`, `doctor`, `addrlib`, `save`, `codegen`; full list at [fablex.dev/reference/cli](https://fablex.dev/reference/cli/)) | Cross-platform |
| **T8** | `crates/fablex-stage` | The runtime, `fablex_core.dll`: loads mods, catches native crashes and names the mod, watches files for hot reload. Also builds `fablex-crashwatch.exe`. Runs on Sledgehammer, with its own code as a fallback (`[core] runtime`) | Windows x64 (`cfg(windows)`) |

</details>

<details>
<summary><b>For ID table maintainers</b></summary>

<br>

- **Check a table:** run `fablex addrlib readiness --table data/addrlib/fablex-ids.json`. A table-only check exits 2 because it cannot verify an executable. Follow the [first-build guide](docs/src/content/docs/reference/address-library.md#check-the-first-build) to review a local candidate.
- **Rehearse a patch:** run `python scripts/selftest/rehearse_patch.py`. This [drill](scripts/selftest/README-patch.md) takes three made-up game builds from the pinned Sledgehammer checkout, resolves their addresses and runs a Lua test. It leaves the repository table unchanged.
- **Sledgehammer Desktop:** open this folder or [`sledgehammer.toml`](sledgehammer.toml) to load the Fable profile (ForzaTech engine pack, Fable run directions, and `package-sync-v1` table sync for `data/addrlib/fablex-ids.json`). The executable name `Fable.exe` is a guess until the game is out.

</details>

## License

Copyright (c) 2026 FableExt contributors. FableExt uses two licenses (details in [`LICENSE`](LICENSE)):

- **MIT** for everything a mod links against, copies or generates: `crates/fablex-abi`, `crates/fablex-sdk`, `crates/fablex-spatial`, `sdk-types/` (C header and Lua API stubs), `schemas/`, `examples/`, `docs/` (including cookbook code), `vortex-extension/`, and files that `fablex new` generates.
- **MPL-2.0** for everything else: the runtime (proxy DLL, `fablex_core.dll`, crash watcher), address library, script host, asset staging, the `fablex` CLI and the MO2 plugin.

Mods that use FableExt can use any license, including closed source. Changes to FableExt's own MPL-2.0 files must stay open when you distribute them.

## Unofficial project

FableExt is a fan-made project. It is not affiliated with, endorsed by or sponsored by Microsoft, Xbox Game Studios or Playground Games. *Fable* is a trademark of the Microsoft group of companies.
