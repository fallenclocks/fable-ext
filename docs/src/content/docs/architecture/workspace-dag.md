---
title: Workspace Crate DAG
description: Strict acyclic dependency graph separating cross-platform core crates from Windows x64 / DirectX 12 runtime crates.
---

FableExt enforces a strict directed acyclic graph (DAG) across its 16 workspace crates plus four test fixtures (`tests/dummy-dx12-host` and its `faulty-plugin` and `hook-plugin`, and the self-test's `native-plugin`), verified in CI via `cargo tree` and `workspace_layers` checks. The shared [Sledgehammer](https://github.com/fallenclocks/sledgehammer) crates come in as git dependencies pinned to one revision (`SLEDGEHAMMER_REV`).

## Architectural Separation Rules

1. **Zero OS / DX12 Leakage into Core:** `fablex-abi`, `forzatech-formats`, `fablex-sdk`, `fablex-bridge-api`, `fablex-addrlib`, `fablex-scene`, `fablex-character`, `fablex-script`, `fablex-settings-menu`, and `fablex-cli` **never** depend on `windows`, `windows-sys`, `winapi`, `d3d12`, `dxgi`, or `minhook`.
2. **Engine Format Isolation:** `fablex-scene`, `fablex-character` and `fablex-script` **never** depend on `forzatech-formats`. `fablex-scene` operates on an engine-agnostic `DataDocument` DOM; the `fablex-bxml` crate adapts `forzatech_formats::bxml::BxmlDocument` ↔ `fablex_scene::DataDocument` for both `fablex-cli` and `fablex-stage`.
3. **Windows-Gated Runtime:** `forzatech-bridge`, `fablex-proxy`, `fablex-proxy-sledgehammer`, `fablex-stage`, `tests/dummy-dx12-host`, and `tests/dummy-dx12-host/faulty-plugin` gate Win32/DX12 dependencies strictly under `[target.'cfg(windows)'.dependencies]` so `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` pass on both Linux and Windows.
4. **Sledgehammer stays underneath:** only `fablex-addrlib` (`sledgehammer-scan`, plus `sledgehammer-discover` behind its `patch-tools` feature for the CLI), `forzatech-bridge`, `fablex-stage`, `fablex-proxy-sledgehammer` and `fablex-cli` use Sledgehammer crates. Mods never see them: the ABI, SDK and Lua API are FableExt's own.

## Crate Dependency Graph

| Tier | Crate | Direct Internal Dependencies | Platform Scope |
| :--- | :--- | :--- | :--- |
| **T0** | `fablex-abi` | *(none)* | Cross-platform (`#![deny(missing_docs)]`) |
| **T0** | `forzatech-formats` | *(none)* | Cross-platform (zero `unsafe`) |
| **T0** | `fablex-proxy` | *(none — dynamically loads `fablex_core.dll`)* | Windows x64 (`cfg(windows)`). FableExt's own proxy, built for CI and the self-test bundle; does not ship. |
| **T0** | `fablex-proxy-sledgehammer` | `sledgehammer-proxy` *(dynamically loads `fablex_core.dll`)* | Windows x64. The proxy that ships, on Sledgehammer's code. Either proxy can boot either `[core] runtime`. |
| **T0** | `dummy-dx12-host` | *(none — statically imports `version.dll`)* | Windows x64 (`cfg(windows)`) |
| **T1** | `fablex-sdk` | `fablex-abi` | Cross-platform (`#![deny(missing_docs)]`) |
| **T1** | `faulty-plugin`, self-test `native-plugin` | `fablex-abi` | Test fixtures (SEH fault, in-game self-test) |
| **T2** | `fablex-bridge-api` | `fablex-abi`, `fablex-sdk` | Cross-platform (`#![deny(missing_docs)]`) |
| **T2** | `hook-plugin` | `fablex-abi`, `fablex-sdk` | Test fixture (hooks a dummy-host function by ID) |
| **T3** | `fablex-addrlib` | `fablex-bridge-api`, `sledgehammer-scan` (`sledgehammer-discover` optional) | Cross-platform (zero `unsafe`); ID table, resolver, regeneration and patch-day tools |
| **T3** | `forzatech-bridge` | `fablex-abi`, `fablex-bridge-api`, `forzatech-formats`, `sledgehammer-hook`, `sledgehammer-io` | Windows x64 (`cfg(windows)`) |
| **T4** | `fablex-scene` | `fablex-abi`, `fablex-sdk`, `fablex-bridge-api`, `fablex-addrlib` | Cross-platform (zero `unsafe`) |
| **T5** | `fablex-character` | `fablex-sdk`, `fablex-bridge-api`, `fablex-scene` | Cross-platform (zero `unsafe`); pure character data: tags, conditions, rules, body packages |
| **T5** | `fablex-bxml` | `fablex-scene`, `forzatech-formats` | Cross-platform (zero `unsafe`) |
| **T6** | `fablex-script` | `fablex-abi`, `fablex-sdk`, `fablex-bridge-api`, `fablex-addrlib`, `fablex-scene`, `fablex-character` | Cross-platform (zero `unsafe`) |
| **T7** | `fablex-settings-menu` | `fablex-sdk`, `fablex-bridge-api`, `fablex-script` | Cross-platform (zero `unsafe`); optional, only `fablex-stage` depends on it |
| **T7** | `fablex-cli` | `fablex-abi`, `fablex-sdk`, `forzatech-formats`, `fablex-bridge-api`, `fablex-addrlib`, `fablex-scene`, `fablex-character`, `fablex-script`, `fablex-bxml`, `sledgehammer-scan` | Cross-platform (zero `unsafe`) |
| **T8** | `fablex-stage` | `fablex-abi`, `fablex-sdk`, `fablex-bridge-api`, `fablex-addrlib`, `fablex-scene`, `fablex-script`, `forzatech-bridge`, `fablex-bxml`, `fablex-settings-menu`, `sledgehammer-hook`, `sledgehammer-io`, `sledgehammer-seh`, `sledgehammer-gate`, `sledgehammer-rt` | Windows x64 (`cfg(windows)`). Also builds two binaries: `fablex-crashwatch` (the out-of-process crash watcher that writes crash bundles) and `fablex-mock` (the mock game behind `fablex run`, `mockgame` feature). |
| **T8** | `fablex-mods-app` | `fablex-cli`, `fablex-scene` | Windows x64 (`cfg(windows)`). The FableExt Mods desktop app; its window toolkit (`egui`) stays out of every other crate. |
