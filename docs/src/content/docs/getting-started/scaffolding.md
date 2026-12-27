---
title: Make a new mod with fablex new
description: Create, check, inspect and package a FableExt mod with the fablex command-line tool.
---

The `fablex` command-line tool creates, checks and packages mods on Windows and Linux. Before you publish, test your mod in the game too, for example with [`fablex dev`](/reference/cli/#fablex-dev).

## 1. Make the folder

Pick a language, or `--tier asset` for a mod without code:

```bash
# Lua script mod with editor autocomplete
fablex new npc_inspector --lang lua

# Native plugin in Rust (cargo) or C++ (CMake)
fablex new hero_morph_unlocker --lang rust
fablex new milestone_herald --lang cpp

# No code: patches and replaced files only
fablex new economy_rebalance --tier asset
```

One mod can also have patches, Lua and a plugin together: see [Combine patches, Lua and Rust in one mod](/cookbook/combine-patches-lua-and-rust/).

Every new mod folder contains:

- `manifest.json` says what the mod is: its ID, name, version and parts. The ID has 2 to 64 lowercase letters, digits, `_` or `-`, and the version looks like `1.0.0`. Rust and C++ mods also have an `abi_version`, which says which FableExt they were built for. Every field is in [the manifest reference](/reference/schemas/).
- `config.defaults.toml` has the default settings. Players can change their settings without touching this file.
- The first script or source file, and a `README.md` with the commands for it. Lua mods get the API types in `.fablex/types/` for autocomplete. C++ mods get `include/fablex_sdk.h` and the C++ wrapper `include/fablex.hpp`.

You can run the new mod in the mock game straight away:

```bash
fablex run npc_inspector --watch
```

The [tutorials](/tutorials/) walk through a first mod in each language in about ten minutes.

## 2. Check it

`fablex check` finds mistakes before you start the game. It looks for wrong fields, typos in scripts, damaged textures or models, missing mods that yours needs, and two mods that change the same thing:

```bash
fablex check ./npc_inspector      # one mod
fablex check ./FableExtMods       # all your mods together
```

Each problem has a code such as `FX-E201`, and `fablex explain FX-E201` tells you more about it. Add `--json` if another program will read the result; the [CLI reference](/reference/cli/) describes the format.

## 3. Look inside files and patches

`fablex inspect` shows what is in a game file, and what your patches do to it:

```bash
# What is in this file?
fablex inspect path/to/hero_sword.modelbin

# Which mod changed which value?
fablex inspect Media/Data/Items.bxml --trace --patches ./FableExtMods
```

## 4. Package it for Nexus Mods

`fablex pack` checks the mod once more and makes the `.zip` that you upload. `--fomod` adds the files that Mod Organizer 2 and Vortex use to install it:

```bash
fablex pack ./FableExtMods/economy_rebalance --out dist/economy_rebalance-1.0.0.zip --fomod
```

See the [CLI reference](/reference/cli/) for every option.
