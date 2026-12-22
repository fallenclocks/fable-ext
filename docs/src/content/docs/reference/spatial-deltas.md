---
title: "Spatial Deltas (Draft)"
description: Draft file format for adding, hiding and moving world objects per region (`fablex.spatial-delta/1`), and what works today.
---

:::caution[Draft specification]
`fablex.spatial-delta/1` is a draft and may change. FableExt loads, checks and combines spatial delta files, but **nothing changes in the game world yet**: the functions that place, hide and move objects can only be mapped once the game is out.
:::

## Overview

A spatial delta lists changes to one region of the world. They are designed to apply when the region loads and to disappear when the mod is removed. Nothing is compiled into static world data or written into the game's own save file.

- **Schema file:** [`spatial_delta.schema.json`](/schemas/spatial_delta.schema.json)
- **Schema ID:** `fablex.spatial-delta/1`
- **Location in mod:** `<mod_id>/world/*.json`. `fablex check` validates every file and reports overlapping moves. `fablex run` lists the regions it combined.

## Merge rules

When multiple mods target the same region, FableExt composes their deltas deterministically:

1. **Adds always combine.** Every mod declares added objects in its own `<mod_id>:<name>` namespace, so additions from different mods never collide or overwrite one another.
2. **Hides are idempotent.** Two mods hiding the same base-game object produce one hide with no conflict.
3. **Moves follow the phased override law.** Two mods moving the same target object are an override conflict: higher `priority` wins (flagged as shadowed), equal priority breaks ties by load order (later mod wins, flagged as a tie), matching the value law used by patches and runtime pipelines.
4. **Uninstall safety.** Deltas are never written into world archives or the game's own saves, so removing a mod removes its added objects and puts hidden or moved objects back on the next load.

## Example

```json
{
  "$schema": "https://fablex.dev/schemas/spatial_delta.schema.json",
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
