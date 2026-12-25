---
title: "Tier 1: Patches & Assets"
description: Author zero-code virtual asset overrides and composable attribute-keyed .patch.json diffs for ForzaTech .bxml tables.
---

Tier 1 mods require **zero programming or compiler setup**. You can ship loose virtual asset overrides under `assets/`, composable data patches under `patches/*.patch.json`, or both.

## Virtual Asset Overrides (`assets/`)

Mirror the game's relative `Media/...` path beneath `<mod_id>/assets/`:

```text
hero_cloak_retexture/
├── manifest.json
└── assets/
    └── Media/
        └── Characters/
            └── Hero/
                └── cloak_diffuse.swatchbin
```

The game can't load a `.png`, so turn your picture into a `.swatchbin` first: [Your first texture swap](/tutorials/first-texture-swap/) shows how.

Set `"tiers": { "assets": true }` in `manifest.json`. If your mod requires exclusive ownership of specific virtual paths, list them in `"exclusive_paths"` (collisions emit `FX-E209`).

> **Whole-File vs. Patch Layering (`FX-E210`):** If an earlier mod ships a whole-file override in `assets/` and a later mod applies a `.patch.json` diff to that target, the patch layers cleanly on top. However, if a *later* mod replaces an already-patched target with a whole-file `assets/` override, earlier patches are discarded and `fablex-scene` emits warning `FX-E210`.

## Composable `.bxml` Patches (`patches/*.patch.json`)

A patch can change a file that another mod ships, or one of the game's own `.bxml`, binary `.xml` and `.str` files. For how FableExt finds the game's file, see [Where a patch gets its original](/architecture/runtime-asset-serving/#where-a-patch-gets-its-original). If a patch does nothing, the log says why: `FX-W217` when there is no usable original, `FX-W218` when the patch does not fit the game's current file. Values in a `.slt` database can be patched too when the player switches on [`[database] live_patches`](/architecture/runtime-asset-serving/#patching-a-database-the-game-has-open).

FableExt strictly **forbids brittle positional selectors** like `Items/Weapon[3]` (which break whenever a game update inserts or reorders entries). Every selector in [`patch.schema.json`](/schemas/patch.schema.json) uses **attribute-keyed paths**:

```json
{
  "schema_version": 1,
  "target": "Media/Data/Items.bxml",
  "description": "Rebalance iron sword damage and add an enchanted variant.",
  "operations": [
    {
      "op": "multiply",
      "path": "Items/Weapon[@id='sword_iron']/@base_damage",
      "value": 1.25,
      "value_type": "f32",
      "comment": "Increase iron sword damage by 25%"
    },
    {
      "op": "clamp",
      "path": "Items/Weapon[@id='sword_iron']/@base_damage",
      "min": 10.0,
      "max": 250.0
    },
    {
      "op": "upsert",
      "path": "Items",
      "value": {
        "tag": "Weapon",
        "attrs": {
          "id": "sword_oakvale_runed",
          "base_damage": 42.0,
          "is_legendary": true
        },
        "children": []
      },
      "when": {
        "mod_not_loaded": "oakvale_overhaul"
      }
    }
  ]
}
```

### Supported Operations

| Operation | Payload (`value` / bounds) | Conflict Behavior |
| :--- | :--- | :--- |
| `set` | `scalarOrVec3` | Strong base override; load order breaks ties (`FX-E205` info diagnostic unless `exclusive: true` -> `FX-E209`) |
| `set_if_default` | `scalarOrVec3` | Weak base override: applies only when no strong `set` touches the cell, yielding silently without `FX-E205` (requires `"patch.set_if_default"` in `manifest.json` `required_capabilities`) |
| `add`, `multiply` | `numericOrVec3` | **Auto-composes** independently of load order in fixed phases: `(override or base + sum of adds) * product of multipliers` |
| `clamp` | `min` and/or `max` (no `value`) | Intersects all clamp ranges after multiply (independently of load order); if crossed, minimum wins |
| `append`, `prepend`, `insert_before`, `insert_after`, `upsert` | `dataNode` (`{ tag, attrs, children }`) | Structural edits run in Pass 1; `upsert` on an existing node resolves its attributes as overrides in Pass 2 |
| `merge_attrs` | Non-empty `attrMap` | Resolves each attribute as a strong override in Pass 2 |
| `remove` | *(no payload)* | Element `remove` runs in Pass 1 (attribute patches targeting that subtree emit `FX-E216` in either load order); attribute `remove` competes as a strong override to absent |

### Selector & Guard Controls

- `expect_matches` (default `1`) and `on_missing` (`"error" | "warn" | "skip"`, default `"error"`): Zero matches trigger `FX-E214` unless `expect_matches: 0` or `on_missing` is `"warn"`/`"skip"`.
- `allow_multi_match` (default `false`): Matching more than one node emits `FX-E215` unless `"allow_multi_match": true` is explicitly set for bulk edits.
- `value_type` (`i32 | f32 | bool | vec3 | string | hash`): Enforces strict binary type coercion (`FX-E202` on mismatch).
- `when`: Conditional guards supporting `mod_loaded`, `mod_not_loaded`, `build_gte`, `config`, `attr_equals`, `all`, `any`, and `not`.

### Let players tune a patch

A patch can read your mod's own settings, so players change a number in the settings menu instead of editing the patch:

```json
{
  "schema_version": 1,
  "target": "Media/Data/Economy.bxml",
  "operations": [
    {
      "op": "multiply",
      "path": "Economy/Bounty[@id='guild']/@reward",
      "value": 1.5,
      "value_from_config": "bounties.multiplier",
      "value_type": "f32",
      "when": {
        "config": { "key": "bounties.enabled", "equals": true }
      }
    }
  ]
}
```

- `value_from_config` is a dotted key in `config.defaults.toml` that the player can override in `_config/<mod_id>.toml`. It works with `set`, `set_if_default`, `add` and `multiply`. `value` is used when the key is missing.
- `when.config` takes a `key` and either `equals` or `not_equals`. With neither, it passes when the setting is "on".

The `guild-hud-toolkit` mod in the [example gallery](/examples/gallery/) uses both.
