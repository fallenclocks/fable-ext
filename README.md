# FableExt

**FableExt is an open-source modding framework, script extender and address library for *Fable* (2027) on PC (Steam).** It is the shared base that other Fable mods install on, like SKSE and Address Library for Skyrim: Lua 5.4 scripting, native plugins in Rust or C++ through a C ABI, runtime asset and body replacement, an in-game mod settings menu, and a `fablex` CLI and Mod Organizer 2 plugin for mod authors. Mods ask for game functions by stable IDs, so most of them keep working when the game updates.

FableExt targets Playground Games' 2027 *Fable* only. It is not for *Fable: The Lost Chapters*, *Fable Anniversary*, *Fable II* or *Fable III*. The game's Early Access starts on February 18, 2027; FableExt is being built ahead of it and has not been tested on the real game yet.

> **Unofficial.** FableExt is a fan-made project. It is not affiliated with, endorsed by or sponsored by Microsoft, Xbox Game Studios or Playground Games. *Fable* is a trademark of the Microsoft group of companies. FableExt contains no game code or game assets. Its ID tables hold only names, offsets and short search patterns that locate the game's functions at runtime.

**Docs:** [fablex.dev](https://fablex.dev) ([What is FableExt?](https://fablex.dev/getting-started/what-is-fableext/)) has tutorials for Lua, Rust and C++, the player install guide and the full reference.

**Sledgehammer Desktop:** Open this folder or [`sledgehammer.toml`](sledgehammer.toml) in Sledgehammer Desktop to load the Fable profile (ForzaTech engine pack, Fable run directions, and `package-sync-v1` table sync for `data/addrlib/fablex-ids.json`). The expected executable name `Fable.exe` is provisional until release.

## Build and test before release

- **Mod authors** can extract the Windows SDK, put its folder on `PATH`, and run `fablex new lanterns --lang lua` followed by `fablex run lanterns`. Open the generated folder in VS Code and choose **Terminal > Run Task** to watch or package the mod. For a native mod, start with [SDK-START.md](scripts/release/SDK-START.md).
- **Address maintainers** can run `fablex addrlib readiness --table data/addrlib/fablex-ids.json`. A table-only check exits 2 because it cannot verify an executable. Follow the [first-build guide](docs/src/content/docs/reference/address-library.md#check-the-first-build) to review a local candidate.
- **Rehearse a patch** with `python scripts/selftest/rehearse_patch.py`. This [synthetic drill](scripts/selftest/README-patch.md) follows three builds from the pinned Sledgehammer checkout through address resolution and a Lua test. It leaves the repository table unchanged.

## Architecture & Strict Crate DAG

FableExt strictly separates cross-platform core logic from Windows x64 / DirectX 12 runtime components and keeps engine binary formats isolated from core scene orchestration:

| Tier | Crate / Member | Purpose | Platform Scope |
| :--- | :--- | :--- | :--- |
| **T0** | `crates/fablex-abi` | Pure `#[repr(C)]` C ABI, `query_domain`, 6 `0.x-experimental` domain vtables, `cbindgen` header (`#![deny(missing_docs)]`) | Cross-platform |
| **T0** | `crates/fablex-formats` | Zero-`unsafe` ForzaTech binary parsers/inspectors (`.modelbin`, `.swatchbin`/`.pb`, `.materialbin`, `.shaderbin`, `.bxml` read/write, `.str`, `.zip`/`.minizip`, `.slt`/SQLite) | Cross-platform |
| **T0** | `crates/fablex-lua-debug` | Opens Lua's `debug` library for the host only, so crash reports can show local variables | Cross-platform |
| **T0** | `crates/fablex-proxy` | FableExt's own `version.dll` / `winhttp.dll` proxy, for CI and self-test comparison runs; deferred post-loader-lock IAT bootstrap | Windows x64 (`cfg(windows)`) |
| **T0** | `crates/fablex-proxy-sledgehammer` | The `version.dll` / `winhttp.dll` proxy that ships, built on Sledgehammer's `sledgehammer-proxy` | Windows x64 (`cfg(windows)`) |
| **T0** | `tests/dummy-dx12-host` | Headless WARP DX12 + proxy + HDR resize + Lua hot-reload + SEH crash CI harness, and a made-up game that is as unhelpful as a real one (`--mode start-up`) | Windows x64 (`cfg(windows)`) |
| **T1** | `crates/fablex-sdk` | Safe Rust wrappers, `export_fablex_plugin!`, layered TOML config, `.fablex` co-save API (`#![deny(missing_docs)]`) | Cross-platform |
| **T1** | `tests/dummy-dx12-host/faulty-plugin` | Deliberate Tier 3 SEH fault fixture for crash-attribution CI verification | Cross-platform / Windows SEH |
| **T2** | `crates/fablex-spatial` | World-change file format (`world/*.json`) and the rules that merge it across mods. MIT, so editors and other tools can use it (`#![deny(missing_docs)]`) | Cross-platform |
| **T2** | `crates/fablex-bridge-api` | Engine-agnostic `EngineBridge` + `FableRpgBridge` domain traits & `MockEngineBridge` (`#![deny(missing_docs)]`) | Cross-platform |
| **T3** | `crates/fablex-addrlib` | Address library: named IDs, the versioned ID table (`fablex-ids.json`), signature fallback resolver, regeneration and patch-day tools on Sledgehammer's scanner | Cross-platform |
| **T3** | `crates/forzatech-bridge` | DX12 ImGui overlay (SDR/HDR10/scRGB, `DIRECT` queue filter, input gating), USVFS-safe VFS & recon mode | Windows x64 (`cfg(windows)`) |
| **T4** | `crates/fablex-scene` | Load-order solver, keyed-path composable `.bxml` patch engine + provenance tracer, `ArcSwap` multiplexer, VFS registry, rollback log | Cross-platform (zero `fablex-formats` dep) |
| **T5** | `crates/fablex-character` | Character data: actor tags, conditions, rules and body packages | Cross-platform |
| **T5** | `crates/fablex-bxml` | Shared `.bxml` ↔ `DataDocument` adapter with lossless typed view, used by the CLI and the runtime | Cross-platform |
| **T6** | `crates/fablex-script` | Per-mod sandboxed Lua 5.4 (`mlua`) VMs, RAM/instruction quotas, `fablex.events` bus, atomic hot-reload, LuaLS stub generator | Cross-platform (zero `fablex-formats` dep) |
| **T7** | `crates/fablex-settings-menu` | Optional in-game mod settings menu (MCM-style) built from each mod's `config.ui.toml`; overlay window now, native pause-menu adapter later | Cross-platform |
| **T7** | `crates/fablex-cli` | Unified `fablex` CLI (`new`, `run`, `dev`, `check --json`, `inspect --trace`, `pack --fomod`, `doctor`, `addrlib`, `save`, `codegen`; full list at [fablex.dev/reference/cli](https://fablex.dev/reference/cli/)) | Cross-platform |
| **T8** | `crates/fablex-stage` | `fablex_core.dll` runtime orchestrator, MSVC C SEH attribution shim, `fablex-crashwatch.exe`, USVFS-safe `PollWatcher`; runs on Sledgehammer, with its own plumbing as a fallback (`[core] runtime`) | Windows x64 (`cfg(windows)`) |

## Three-Tier Mod Authoring Model

1. **Tier 1 (Declarative Assets & Patches):** Virtual asset overrides under `assets/` and composable keyed-selector patches (`patches/*.patch.json`) validated against `schemas/patch.schema.json`.
2. **Tier 2 (Sandboxed Lua 5.4 Scripts):** Isolated per-mod Lua 5.4 VMs (`scripts/*.lua`) with deterministic memory/instruction quotas, inter-mod typed events, hot-reload, and LuaLS autocomplete via `sdk-types/fablex_api.lua`.
3. **Tier 3 (Native C ABI Plugins):** Versioned `#[repr(C)]` DLL plugins (`plugins/*.dll`) compiled against `sdk-types/fablex_sdk.h` or `fablex-sdk`, isolated behind fail-fast SEH attribution and out-of-process crash bundling.

### Before you build a loader

If your mod is a library for other mods, it can be a normal FableExt mod that they call by name. It doesn't need its own proxy DLL, overlay hook or save file. Read [Before you build a loader](https://fablex.dev/cookbook/expose-a-framework-api/#before-you-build-a-loader) first.

## Locked Contracts & Tooling

- **JSON Schemas (Draft 2020-12):** `schemas/manifest.schema.json`, `schemas/patch.schema.json`, and `schemas/load_order.schema.json`.
- **Mod Organizer 2 & Nexus Integration:** `mo2-plugin/` (`game_fable.py`, `fablex_mo2_sync.py`, `fablex_diagnose.py`) integrates directly with MO2 USVFS, `nxm://`, and `fablex check --json`.
- **Player install doctor:** `fablex doctor` checks an install (proxy DLL, runtime files, game version vs the ID table, mod folders, mod manager deployment, logs, crash reports) and says what to fix; `fablex explain FX-E304` explains any code. The MO2 plugin (and the optional Vortex diagnostics extension, source in `vortex-extension/`) show its results.
- **Documentation:** <https://fablex.dev>. Static Astro + Starlight site in `docs/`, served as Cloudflare Workers static assets (`docs/wrangler.toml`).

## Building & Testing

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
