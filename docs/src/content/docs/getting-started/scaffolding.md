---
title: Scaffolding with fablex new
description: Create, validate, inspect, and package a FableExt mod using the unified fablex CLI toolchain.
---

The `fablex` CLI (`fablex-cli`) provides an end-to-end local development workflow that runs cross-platform on both Windows and Linux without requiring the live game executable.

## 1. Scaffold a New Mod

Choose your authoring tier (`asset`, `script`, or `native`):

```bash
# Tier 1: Virtual assets & declarative .patch.json diffs
fablex new economy_rebalance --tier asset

# Tier 2: Hot-reloadable Lua 5.4 mod with LuaLS autocomplete
fablex new npc_inspector --tier script

# Tier 3: Native C ABI plugin (Rust or C/C++)
fablex new hero_morph_unlocker --tier native
```

Every scaffolded mod directory contains:

- `manifest.json` — Validated against [`manifest.schema.json`](/schemas/manifest.schema.json) (`schema_version: 1`, `mod_id` matching `^[a-z0-9][a-z0-9_-]{1,63}$`, SemVer `version`, and `abi_version`).
- `config.defaults.toml` — Immutable default configuration shipped inside the mod archive.
- Tier entry points (`assets/` + `patches/example.patch.json`, `scripts/main.lua` + `.luarc.json`, or native plugin template) and a `MockEngineBridge` unit test harness.

## 2. Validate Before Launching

Run `fablex check` over your `FableExtMods/` staging directory to catch schema violations, dependency cycles, Lua 5.4 syntax errors, invalid ForzaTech asset headers, and `.bxml` patch conflicts:

```bash
fablex check ./FableExtMods --json
```

`fablex check` exits `0` when zero `error`-severity diagnostics exist and `1` otherwise. The structured JSON envelope reports `schema_version`, `ok`, `load_order`, `diagnostics` (each with `code`, `severity`, `what`, `mods`, `why`, `how_to_fix`, optional `location`), and `summary` counts.

## 3. Inspect Assets & Patch Provenance

Inspect ForzaTech binary containers or trace how multiple mods compose on a `.bxml` target:

```bash
# Inspect a ForzaTech asset header / chunk tree
fablex inspect path/to/hero_sword.modelbin

# Trace per-attribute patch provenance across a mod directory
fablex inspect Media/Data/Items.bxml --trace --patches ./FableExtMods
```

## 4. Package for Nexus Mods

Verify and bundle your mod into a clean Nexus-ready `.zip` (with optional FOMOD installer files):

```bash
fablex pack ./FableExtMods/economy_rebalance --out dist/economy_rebalance-1.0.0.zip --fomod
```

See the [CLI Reference](/reference/cli/) for all flags and options.
