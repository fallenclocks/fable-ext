# FableExt

**FableExt is an open-source modding framework, script extender and address library for *Fable* (2027) on PC (Steam).** It is the shared base that other Fable mods install on, like SKSE and Address Library for Skyrim: Lua 5.4 scripting, native plugins in Rust or C++ through a C ABI, runtime asset and body replacement, an in-game mod settings menu, and a `fablex` CLI and Mod Organizer 2 plugin for mod authors. Mods ask for game functions by stable IDs, so most of them keep working when the game updates.

FableExt targets Playground Games' 2027 *Fable* only. It is not for *Fable: The Lost Chapters*, *Fable Anniversary*, *Fable II* or *Fable III*. The game's Early Access starts on February 18, 2027; FableExt is being built ahead of it and has not been tested on the real game yet.

> **Unofficial.** FableExt is a fan-made project. It is not affiliated with, endorsed by or sponsored by Microsoft, Xbox Game Studios or Playground Games. *Fable* is a trademark of the Microsoft group of companies. FableExt contains no game code or game assets. Its ID tables hold only names, offsets and short search patterns that locate the game's functions at runtime.

**Docs:** [fablex.dev](https://fablex.dev) has tutorials for Lua, Rust and C++, the player install guide and the full reference. New here? Start with [What is FableExt?](https://fablex.dev/getting-started/what-is-fableext/)

**Sledgehammer Desktop:** Open this folder or [`sledgehammer.toml`](sledgehammer.toml) in Sledgehammer Desktop to load the Fable profile (ForzaTech engine pack, Fable run directions, and `package-sync-v1` table sync for `data/addrlib/fablex-ids.json`). The executable name `Fable.exe` is a guess until the game is out.

## Try it before release

- **Mod authors** can extract the Windows SDK, put its folder on `PATH`, and run `fablex new lanterns --lang lua` followed by `fablex run lanterns`. Open the generated folder in VS Code and choose **Terminal > Run Task** to watch or package the mod. For a native mod, start with [SDK-START.md](scripts/release/SDK-START.md).
- **Address maintainers** can run `fablex addrlib readiness --table data/addrlib/fablex-ids.json`. A table-only check exits 2 because it cannot verify an executable. Follow the [first-build guide](docs/src/content/docs/reference/address-library.md#check-the-first-build) to review a local candidate.
- **Rehearse a patch** with `python scripts/selftest/rehearse_patch.py`. This [drill](scripts/selftest/README-patch.md) takes three made-up game builds from the pinned Sledgehammer checkout, resolves their addresses and runs a Lua test. It leaves the repository table unchanged.

## How the code is organized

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

## Three ways to write a mod

1. **Tier 1, data and assets:** replacement files under `assets/`, and small patches (`patches/*.patch.json`) that change single values and stack with other mods. `schemas/patch.schema.json` describes them.
2. **Tier 2, Lua 5.4 scripts:** each mod's `scripts/*.lua` run in their own sandbox with memory and instruction limits. Scripts can send events to other mods and reload while the game runs, and `sdk-types/fablex_api.lua` gives editors autocomplete.
3. **Tier 3, native plugins:** DLLs (`plugins/*.dll`) built against `sdk-types/fablex_sdk.h` or `fablex-sdk`. If one crashes, the game crashes too, and the crash report names the mod.

A mod can use all three.

### Before you build a loader

If your mod is a library for other mods, it can be a normal FableExt mod that they call by name. It doesn't need its own proxy DLL, overlay hook or save file. Read [Before you build a loader](https://fablex.dev/cookbook/expose-a-framework-api/#before-you-build-a-loader) first.

## Schemas and tools

- **JSON Schemas (Draft 2020-12):** `schemas/manifest.schema.json`, `schemas/patch.schema.json`, and `schemas/load_order.schema.json`.
- **Mod Organizer 2 plugin:** `mo2-plugin/` (`game_fable.py`, `fablex_mo2_sync.py`, `fablex_diagnose.py`) adds Fable to MO2, handles `nxm://` downloads and shows the results of `fablex check --json`.
- **Install doctor:** `fablex doctor` checks an install (proxy DLL, runtime files, game version, mod folders, mod manager deployment, logs, crash reports) and says what to fix. `fablex explain FX-E304` explains any code. The MO2 plugin and the optional Vortex diagnostics extension (source in `vortex-extension/`) show its results.
- **Documentation:** <https://fablex.dev>, built with Astro and Starlight from `docs/` and served by Cloudflare Workers (`docs/wrangler.toml`).

## Building and testing

```bash
# Run all cross-platform workspace tests
cargo test --workspace

# Run Clippy with warnings denied across all targets
cargo clippy --workspace --all-targets -- -D warnings

# Verify Rustdoc builds cleanly across all workspace crates
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
```

## License

Copyright (c) 2026 FableExt contributors. FableExt uses two licenses (details in [`LICENSE`](LICENSE)):

- **MIT** for everything a mod links against, copies or generates: `crates/fablex-abi`, `crates/fablex-sdk`, `crates/fablex-spatial`, `sdk-types/` (C header and Lua API stubs), `schemas/`, `examples/`, `docs/` (including cookbook code), `vortex-extension/`, and files that `fablex new` generates.
- **MPL-2.0** for everything else: the runtime (proxy DLL, `fablex_core.dll`, crash watcher), address library, script host, asset staging, the `fablex` CLI and the MO2 plugin.

Mods that use FableExt can use any license, including closed source. Changes to FableExt's own MPL-2.0 files must stay open when you distribute them.
