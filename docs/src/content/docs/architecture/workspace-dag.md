---
title: Workspace Crate DAG
description: Strict acyclic dependency graph separating cross-platform core crates from Windows x64 / DirectX 12 runtime crates.
---

FableExt enforces a strict directed acyclic graph (DAG) across its 13 workspace crates plus `tests/dummy-dx12-host`, verified in CI via `cargo tree` and `workspace_layers` checks.

## Architectural Separation Rules

1. **Zero OS / DX12 Leakage into Core:** `fablex-abi`, `forzatech-formats`, `fablex-sdk`, `fablex-bridge-api`, `fablex-scene`, `fablex-character`, `fablex-script`, `fablex-settings-menu`, and `fablex-cli` **never** depend on `windows`, `windows-sys`, `winapi`, `d3d12`, `dxgi`, or `minhook`.
2. **Engine Format Isolation:** `fablex-scene`, `fablex-character` and `fablex-script` **never** depend on `forzatech-formats`. `fablex-scene` operates on an engine-agnostic `DataDocument` DOM; the `fablex-bxml` crate adapts `forzatech_formats::bxml::BxmlDocument` ↔ `fablex_scene::DataDocument` for both `fablex-cli` and `fablex-stage`.
3. **Windows-Gated Runtime:** `forzatech-bridge`, `fablex-proxy`, `fablex-stage`, `tests/dummy-dx12-host`, and `tests/dummy-dx12-host/faulty-plugin` gate Win32/DX12 dependencies strictly under `[target.'cfg(windows)'.dependencies]` so `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` pass on both Linux and Windows.

## Crate Dependency Graph

| Tier | Crate | Direct Internal Dependencies | Platform Scope |
| :--- | :--- | :--- | :--- |
| **T0** | `fablex-abi` | *(none)* | Cross-platform (`#![deny(missing_docs)]`) |
| **T0** | `forzatech-formats` | *(none)* | Cross-platform (zero `unsafe`) |
| **T0** | `fablex-proxy` | *(none — dynamically loads `fablex_core.dll`)* | Windows x64 (`cfg(windows)`) |
| **T0** | `dummy-dx12-host` | *(none — statically imports `version.dll`)* | Windows x64 (`cfg(windows)`) |
| **T1** | `fablex-sdk` | `fablex-abi` | Cross-platform (`#![deny(missing_docs)]`) |
| **T1** | `faulty-plugin` | `fablex-abi` | Cross-platform / Windows SEH fixture |
| **T2** | `fablex-bridge-api` | `fablex-abi`, `fablex-sdk` | Cross-platform (`#![deny(missing_docs)]`) |
| **T3** | `fablex-scene` | `fablex-abi`, `fablex-sdk`, `fablex-bridge-api` | Cross-platform (zero `unsafe`) |
| **T3** | `forzatech-bridge` | `fablex-abi`, `fablex-bridge-api`, `forzatech-formats` | Windows x64 (`cfg(windows)`) |
| **T3** | `fablex-character` | `fablex-sdk`, `fablex-bridge-api`, `fablex-scene` | Cross-platform (zero `unsafe`); pure character data: tags, conditions, rules, body packages |
| **T4** | `fablex-script` | `fablex-abi`, `fablex-sdk`, `fablex-bridge-api`, `fablex-scene`, `fablex-character` | Cross-platform (zero `unsafe`) |
| **T4** | `fablex-bxml` | `fablex-scene`, `forzatech-formats` | Cross-platform (zero `unsafe`) |
| **T5** | `fablex-settings-menu` | `fablex-sdk`, `fablex-bridge-api`, `fablex-script` | Cross-platform (zero `unsafe`); optional, only `fablex-stage` depends on it |
| **T5** | `fablex-cli` | `fablex-abi`, `fablex-sdk`, `forzatech-formats`, `fablex-bridge-api`, `fablex-scene`, `fablex-character`, `fablex-script`, `fablex-bxml` | Cross-platform (zero `unsafe`) |
| **T5** | `fablex-stage` | `fablex-abi`, `fablex-sdk`, `fablex-bridge-api`, `fablex-scene`, `fablex-script`, `forzatech-bridge`, `fablex-bxml`, `fablex-settings-menu` | Windows x64 (`cfg(windows)`). Also builds two binaries: `fablex-crashwatch` (the out-of-process crash watcher that writes crash bundles) and `fablex-mock` (the mock game behind `fablex run`, `mockgame` feature). |
