---
title: "Spatial Deltas (Draft)"
description: Draft specification for region-scoped world object additions, hides, and moves (`fablex.spatial-delta/1`).
---

:::caution[Draft specification]
This document describes a post-launch file format (`fablex.spatial-delta/1`). **No runtime reads spatial delta files yet.** The schema and merge rules are published now so future world-editing support builds cleanly on FableExt's content ID and save-isolation contracts without a breaking change.
:::

## Overview

A spatial delta declares per-region world changes that apply dynamically when a region loads and vanish automatically if the mod is removed. Nothing is compiled into static world data or written into the game's own save file.

- **Schema file:** [`spatial_delta.schema.json`](/schemas/spatial_delta.schema.json)
- **Schema ID:** `fablex.spatial-delta/1`

## Merge rules

When multiple mods target the same region, FableExt composes their deltas deterministically:

1. **Adds always combine.** Every mod declares added objects in its own `<mod_id>:<name>` namespace, so additions from different mods never collide or overwrite one another.
2. **Hides are idempotent.** Two mods hiding the same base-game object produce one hide with no conflict.
3. **Moves follow the phased override law.** Two mods moving the same target object are an override conflict: higher `priority` wins (flagged as shadowed), equal priority breaks ties by load order (later mod wins, flagged as a tie), matching the value law used by patches and runtime pipelines.
4. **Uninstall safety.** Because deltas apply at region stream-in and never bake into world archives or vanilla saves, removing a mod cleanly removes its added objects and restores hidden or moved vanilla objects on the next load.

## Example

```json
{
  "$schema": "https://fable-ext.dev/schemas/spatial_delta.schema.json",
  "schema": "fablex.spatial-delta/1",
  "region": "fable:bowerstone_market",
  "add": [
    {
      "id": "oakvale_armory:anvil_prop",
      "template": "fable:prop_blacksmith_anvil",
      "transform": {
        "position": [112.5, 4.0, -38.25],
        "rotation_deg": [0.0, 90.0, 0.0],
        "scale": [1.0, 1.0, 1.0]
      }
    }
  ],
  "hide": [
    "fable:market_crate_04"
  ],
  "move": [
    {
      "target": "fable:market_signpost_01",
      "priority": 10,
      "transform": {
        "position": [110.0, 4.0, -35.0],
        "rotation_deg": [0.0, 45.0, 0.0]
      }
    }
  ]
}
```
