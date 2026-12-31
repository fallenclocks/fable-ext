---
title: Workspace crate DAG
description: Which workspace crate may depend on which, and how the cross-platform crates stay free of Windows and DirectX 12 code.
---

The 17 workspace crates and four test fixtures (`tests/dummy-dx12-host` and its `faulty-plugin` and `hook-plugin`, and the self-test's `native-plugin`) may only depend on each other in one direction, as a directed acyclic graph (DAG). CI checks this with `cargo tree` and the `workspace_layers` checks. The shared [Sledgehammer](https://github.com/fallenclocks/sledgehammer) crates come in as git dependencies pinned to one revision (`SLEDGEHAMMER_REV`).

## Rules

1. **No Windows or DX12 code in the cross-platform crates:** `fablex-abi`, `fablex-formats`, `fablex-sdk`, `fablex-spatial`, `fablex-bridge-api`, `fablex-addrlib`, `fablex-scene`, `fablex-character`, `fablex-lua-debug`, `fablex-script`, `fablex-settings-menu`, and `fablex-cli` must not depend on `windows`, `windows-sys`, `winapi`, `d3d12`, `dxgi`, or `minhook`.
2. **Engine file formats stay separate:** `fablex-spatial`, `fablex-scene`, `fablex-character` and `fablex-script` must not depend on `fablex-formats`. `fablex-scene` works on `DataDocument`, a document type that knows nothing about the engine. The `fablex-bxml` crate converts `fablex_formats::bxml::BxmlDocument` ↔ `fablex_scene::DataDocument` for both `fablex-cli` and `fablex-stage`, and finds the game's own files for them.
3. **Windows dependencies are behind `cfg(windows)`:** `forzatech-bridge`, `fablex-proxy`, `fablex-proxy-sledgehammer`, `fablex-stage`, `tests/dummy-dx12-host`, and `tests/dummy-dx12-host/faulty-plugin` list Win32/DX12 dependencies only under `[target.'cfg(windows)'.dependencies]`, so `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` pass on both Linux and Windows.
4. **Only a few crates use Sledgehammer:** `fablex-addrlib` (`sledgehammer-scan`, plus `sledgehammer-discover` behind its `patch-tools` feature for the CLI), `forzatech-bridge`, `fablex-stage`, `fablex-proxy-sledgehammer` and `fablex-cli`. Mods don't see it, because the ABI, SDK and Lua API are FableExt's own.

## Crate dependency graph

| Tier | Crate | Direct Internal Dependencies | Platform Scope |
| :--- | :--- | :--- | :--- |
| **T0** | `fablex-abi` | *(none)* | Cross-platform (`#![deny(missing_docs)]`) |
| **T0** | `fablex-formats` | *(none)* | Cross-platform (zero `unsafe`) |
| **T0** | `fablex-lua-debug` | *(none)* | Cross-platform. One `unsafe` call that opens Lua's `debug` library for the host, so crash reports can show local variables and `fablex-script` stays free of `unsafe`. Mods never get the library. |
| **T0** | `fablex-proxy` | *(none; loads `fablex_core.dll` at runtime)* | Windows x64 (`cfg(windows)`). FableExt's own proxy, built for CI and the self-test bundle; does not ship. |
| **T0** | `fablex-proxy-sledgehammer` | `sledgehammer-proxy` *(loads `fablex_core.dll` at runtime)* | Windows x64. The proxy that ships, on Sledgehammer's code. Either proxy can boot either `[core] runtime`. |
| **T0** | `dummy-dx12-host` | `fablex-abi`, `fablex-bxml`, `fablex-formats`, `fablex-scene`: only to write and read its made-up game files (statically imports `version.dll`) | Windows x64 (`cfg(windows)`) |
| **T1** | `fablex-sdk` | `fablex-abi` | Cross-platform (`#![deny(missing_docs)]`) |
| **T1** | `faulty-plugin`, self-test `native-plugin` | `fablex-abi` | Test fixtures (SEH fault, in-game self-test) |
| **T2** | `fablex-spatial` | `fablex-sdk` | Cross-platform (`#![deny(missing_docs)]`, zero `unsafe`); world-change file format and merge rules. MIT, so editors can use it without the runtime |
| **T2** | `fablex-bridge-api` | `fablex-abi`, `fablex-sdk` | Cross-platform (`#![deny(missing_docs)]`) |
| **T2** | `hook-plugin` | `fablex-abi`, `fablex-sdk` | Test fixture (hooks a dummy-host function by ID) |
| **T3** | `fablex-addrlib` | `fablex-bridge-api`, `sledgehammer-scan` (`sledgehammer-discover` optional) | Cross-platform (zero `unsafe`); ID table, resolver, regeneration and patch-day tools |
| **T3** | `forzatech-bridge` | `fablex-abi`, `fablex-bridge-api`, `fablex-formats`, `sledgehammer-hook`, `sledgehammer-io` | Windows x64 (`cfg(windows)`) |
| **T4** | `fablex-scene` | `fablex-abi`, `fablex-sdk`, `fablex-spatial`, `fablex-bridge-api`, `fablex-addrlib` | Cross-platform (zero `unsafe`) |
| **T5** | `fablex-character` | `fablex-sdk`, `fablex-bridge-api`, `fablex-scene` | Cross-platform (zero `unsafe`); pure character data: tags, conditions, rules, body packages |
| **T5** | `fablex-bxml` | `fablex-bridge-api`, `fablex-scene`, `fablex-formats` | Cross-platform (zero `unsafe`) |
| **T6** | `fablex-script` | `fablex-abi`, `fablex-sdk`, `fablex-bridge-api`, `fablex-addrlib`, `fablex-scene`, `fablex-character`, `fablex-lua-debug` | Cross-platform (zero `unsafe`) |
| **T7** | `fablex-settings-menu` | `fablex-sdk`, `fablex-bridge-api`, `fablex-script` | Cross-platform (zero `unsafe`); optional, only `fablex-stage` depends on it |
| **T7** | `fablex-cli` | `fablex-abi`, `fablex-sdk`, `fablex-formats`, `fablex-bridge-api`, `fablex-addrlib`, `fablex-scene`, `fablex-character`, `fablex-script`, `fablex-bxml`, `sledgehammer-scan` | Cross-platform (zero `unsafe`) |
| **T8** | `fablex-stage` | `fablex-abi`, `fablex-formats`, `fablex-sdk`, `fablex-bridge-api`, `fablex-addrlib`, `fablex-scene`, `fablex-script`, `forzatech-bridge`, `fablex-bxml`, `fablex-settings-menu`, `sledgehammer-scan`, `sledgehammer-hook`, `sledgehammer-io`, `sledgehammer-seh`, `sledgehammer-gate`, `sledgehammer-rt` | Windows x64 (`cfg(windows)`). Also builds two binaries: `fablex-crashwatch` (the out-of-process crash watcher that writes crash bundles) and `fablex-mock` (the mock game behind `fablex run`, `mockgame` feature). |
