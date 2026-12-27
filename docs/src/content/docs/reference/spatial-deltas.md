---
title: "Spatial deltas (draft)"
description: Draft file format for adding, hiding and moving world objects per region (`fablex.spatial-delta/1`), and what works today.
---

:::caution[Draft specification]
`fablex.spatial-delta/1` is a draft and may change. FableExt loads, checks and combines spatial delta files, but **nothing changes in the game world yet**. The functions that place, hide and move objects can only be mapped once the game is out.
:::

## Overview

A spatial delta lists changes to one region of the world. The changes are meant to apply when the region loads and to disappear when the mod is removed. FableExt doesn't write them into the game's world files or its saves.

- **Schema file:** [`spatial_delta.schema.json`](/schemas/spatial_delta.schema.json)
- **Schema ID:** `fablex.spatial-delta/1`
- **Location in mod:** `<mod_id>/world/*.json`. `fablex check` validates every file and reports overlapping moves. `fablex run` lists the regions it combined.

## Merge rules

When several mods change the same region, FableExt combines their files. The result is always the same for the same mods and load order:

1. **Adds always combine.** Every mod declares added objects in its own `<mod_id>:<name>` namespace, so additions from different mods never collide or overwrite one another.
2. **Hiding twice is fine.** If two mods hide the same base-game object, it is hidden once and there is no conflict.
3. **Moves can conflict.** If two mods move the same object, the higher `priority` wins (the other is flagged as shadowed). With equal priority, the later mod in the load order wins (flagged as a tie). Patches and pipelines settle overrides the same way.
4. **Uninstalling is safe.** Removing a mod removes the objects it added, and puts hidden or moved objects back on the next load, because nothing was written into world archives or saves.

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
