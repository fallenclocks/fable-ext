---
title: Scaffolding with fablex new
description: Create, check, inspect and package a FableExt mod with the fablex command-line tool.
---

The `fablex` command-line tool creates, checks and packages mods on Windows and Linux. Before you publish, test your mod in the game too, for example with [`fablex dev`](/reference/cli/#fablex-dev).

## 1. Scaffold a New Mod

Pick a language (or `--tier asset` for a patch-only mod):

```bash
# Lua script mod with editor autocomplete
fablex new npc_inspector --lang lua

# Native plugin in Rust (cargo) or C++ (CMake)
fablex new hero_morph_unlocker --lang rust
fablex new milestone_herald --lang cpp

# Patches and asset overrides only
fablex new economy_rebalance --tier asset
```

Every scaffolded mod directory contains:

- `manifest.json` — Validated against [`manifest.schema.json`](/schemas/manifest.schema.json) (`schema_version: 1`, `mod_id` matching `^[a-z0-9][a-z0-9_-]{1,63}$`, and SemVer `version`). Only the Rust and C++ templates add `abi_version`, because only mods with native plugins need it.
- `config.defaults.toml` — Default settings shipped inside the mod archive.
- The language's entry point and a `README.md` with the commands for it. Lua mods get the API types in `.fablex/types/` for autocomplete; C++ mods get `include/fablex_sdk.h` and the C++ wrapper `include/fablex.hpp`.

Each one runs as generated in the mock game:

```bash
fablex run npc_inspector --watch
```

The [tutorials](/tutorials/) walk through a first mod in each language in about ten minutes.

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
