---
title: CLI Reference (fablex)
description: Command reference for fablex new, fablex check, fablex inspect, fablex pack, and fablex codegen.
---

The `fablex` executable (`crates/fablex-cli`) is the cross-platform developer and CI tool for FableExt.

## `fablex new`

Scaffold a new mod directory with `manifest.json`, `config.defaults.toml`, tier templates, `.luarc.json`, and a `MockEngineBridge` test harness:

```bash
fablex new <mod_id> --tier <asset|script|native> [--dir <path>]
```

- `<mod_id>`: Must match `^[a-z0-9][a-z0-9_-]{1,63}$`.
- `--tier`: `asset` (Tier 1), `script` (Tier 2 Lua 5.4), or `native` (Tier 3 Rust/C ABI).
- `--dir`: Optional parent directory (defaults to current working directory).

## `fablex check`

Validate manifests, load order, `.patch.json` selectors/types, Lua 5.4 syntax, ForzaTech asset headers, and simulated `.bxml` conflict merges:

```bash
fablex check <mods_dir> [--json] [--load-order <path>] [--game-build <ver>] [--strict]
```

- Exits `0` when zero `error`-severity diagnostics exist, or `1` when any error is present (or on warnings when `--strict` is set).
- `--json` outputs the locked machine-readable envelope consumed by `mo2-plugin/fablex_diagnose.py` and CI:

```json
{
  "schema_version": 1,
  "ok": true,
  "load_order": ["mod_a", "mod_b"],
  "diagnostics": [],
  "summary": { "errors": 0, "warnings": 0, "info": 0 }
}
```

## `fablex inspect`

Inspect ForzaTech binary containers and `.bxml` patch provenance traces without modifying files:

```bash
fablex inspect <file_or_archive> [--trace] [--patches <mods_dir>] [--json]
```

Supported `forzatech-formats` containers and tables:

- `.modelbin` (`Grub` bundle & chunk walker: `Modl`, `Skel`, `Mrph`, `Skin`, `Mesh`, `VLay`, `VerB`, `IndB`, `MatI`)
- `.swatchbin` / `.pb` (`TXCB` / `TXCH` DXGI texture metadata)
- `.materialbin` / `.shaderbin` (`Grub`, `MATL`/`MATI`, `DXBC`, `SHDR`/`DXIL`)
- `.bxml` (typed binary XML node tree + `--trace` transformation chains such as `base -> mod_a(*1.2) -> mod_b(+10)`)
- `.str` (`FSTR` / `LSBL` / `LSB2` localization tables)
- `.zip` / `.minizip` (ZIP64 & ForzaTech LZX methods `21`/`22`, `PGZP` streams)
- `.slt` / SQLite 3 (schema inspector with clean TFIT-encryption detection)

## `fablex pack`

Preflight-check a mod and package it into a Nexus-ready `.zip` archive:

```bash
fablex pack <mod_dir> [--out <zip_path>] [--fomod]
```

Passing `--fomod` generates standard `fomod/info.xml` and `fomod/ModuleConfig.xml` metadata compatible with Mod Organizer 2 and Vortex.

## `fablex codegen`

Generate or verify drift-free IDE definitions under `sdk-types/`:

```bash
fablex codegen [--out-dir <sdk-types>] [--check]
```

- Regenerates `sdk-types/fablex_sdk.h` (C11/C++17 header via `cbindgen`) and `sdk-types/fablex_api.lua` (LuaLS / LuaCATS stubs from `fablex-script`).
- With `--check`, exits non-zero if committed `sdk-types/` files have drifted out of sync.
