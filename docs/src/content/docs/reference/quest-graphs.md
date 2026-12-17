---
title: "Quest Graphs (Draft)"
description: Draft specification for thin-hook quest state machines (`fablex.quest-graph/1`).
---

:::caution[Draft specification]
This document describes a post-launch file format (`fablex.quest-graph/1`). **No runtime reads quest graph files yet.** The schema and merge rules are published now so future thin-hook quest mods build cleanly on FableExt's co-save versioning and actuator door without a breaking change.
:::

## Overview

A quest graph attaches to named points of base-game quests (a stage entered, an objective completed, or a dialogue line chosen) and runs a small mod-owned state machine whose transitions are driven by events and whose effects are validated actuator calls.

- **Schema file:** [`quest_graph.schema.json`](/schemas/quest_graph.schema.json)
- **Schema ID:** `fablex.quest-graph/1`

## Composition and save rules

1. **Additive attachment.** Multiple mods may attach separate quest graphs to the same base-game quest stage, objective, or dialogue line without overwriting the base quest asset.
2. **Co-save owned state.** A graph's active state and mod-owned flags (`<mod_id>:<flag>`) live exclusively in the mod's co-save namespace, respecting co-save schema versions and parking if the mod is uninstalled.
3. **Effects go through the actuator door.** Every `on_enter` and transition `effects` entry invokes a named actuator (`AdjustGold`, `SpawnItem`, `SetWorldFlag`, `ShowToast`, etc.), inheriting capability gating, validation, save-persistence classification, and crash breadcrumbs automatically.

## Example

```json
{
  "$schema": "https://fable-ext.dev/schemas/quest_graph.schema.json",
  "schema": "fablex.quest-graph/1",
  "id": "oakvale_armory:forge_commission",
  "initial_state": "unstarted",
  "attach": [
    {
      "quest": "fable:bowerstone_arrival",
      "on": "stage_entered",
      "point": "entered_market",
      "event": "market_reached"
    },
    {
      "quest": "fable:bowerstone_arrival",
      "on": "line_chosen",
      "point": "blacksmith_offer_accepted",
      "event": "commission_accepted"
    }
  ],
  "states": {
    "unstarted": {
      "transitions": [
        {
          "event": "market_reached",
          "to": "offered",
          "effects": [
            {
              "actuator": "ShowToast",
              "args": { "text": "The armorer in Bowerstone has work for you." }
            }
          ]
        }
      ]
    },
    "offered": {
      "transitions": [
        {
          "event": "commission_accepted",
          "to": "completed",
          "effects": [
            {
              "actuator": "SetWorldFlag",
              "args": { "flag": "oakvale_armory:forge_lit", "value": true }
            },
            {
              "actuator": "AdjustGold",
              "args": { "amount": 150, "reason": "oakvale_armory:commission_advance" }
            }
          ]
        }
      ]
    },
    "completed": {
      "terminal": true
    }
  }
}
```
