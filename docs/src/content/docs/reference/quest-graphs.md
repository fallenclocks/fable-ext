---
title: "Quest graphs (draft)"
description: Draft file format for small mod-owned quest state machines (`fablex.quest-graph/1`), and what works today.
---

:::caution[Draft specification]
`fablex.quest-graph/1` is a draft and may change. FableExt loads quest graphs and runs them when your mod sends them events. **Attachments to the game's own quests do nothing yet**, because the quest functions they need are not mapped.
:::

## Overview

A quest graph attaches to a named point of a base-game quest: a stage entered, an objective completed, or a dialogue line chosen. It runs a small state machine that belongs to your mod. Events move it from state to state, and each step can run game actions.

- **Schema file:** [`quest_graph.schema.json`](/schemas/quest_graph.schema.json)
- **Schema ID:** `fablex.quest-graph/1`
- **Location in mod:** `<mod_id>/quests/*.json`. `fablex check` validates every file, and the game, `fablex run` and `fablex test` load them.

## Drive a graph from Lua

Emit `fablex.quest.event` with the graph's ID and an event name. FableExt takes the matching transition, saves the new state, runs the effects, and then emits `fablex.quest.transition`:

```lua
function on_world_ready()
  fablex.events.on("fablex.quest.transition", function(step)
    if step.graph_id == "oakvale_armory:forge_commission" then
      fablex.log.info("commission is now " .. step.current_state)
    end
  end)

  fablex.events.emit("fablex.quest.event", {
    graph_id = "oakvale_armory:forge_commission",
    event = "market_reached",
  })
end
```

The transition event has `graph_id`, `mod_id`, `previous_state` (`nil` the first time), `current_state` and `completed`. An effect whose game action is not available on the running build is skipped, and the state still changes.

## Composition and save rules

1. **Attachments add up.** Several mods may attach separate quest graphs to the same base-game quest stage, objective, or dialogue line without overwriting the base quest asset.
2. **State is in the co-save.** A graph's active state and mod-owned flags (`<mod_id>:<flag>`) live only in the mod's co-save data. They follow the same version and parking rules as the rest of it, so they are still there if the mod is uninstalled and put back.
3. **Effects are game actions.** Every `on_enter` and transition `effects` entry runs one of the actions behind [`fablex.act`](/reference/contracts/) (`AdjustGold`, `SpawnItem`, `SetWorldFlag`, `ShowToast` and so on), with the same checks. A script of the same mod reads a flag that an effect set with `fablex.act.get_world_flag`. The new state is saved before the effects run, so an effect never runs twice.

## Example

```json
{
  "$schema": "https://fablex.dev/schemas/quest_graph.schema.json",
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
              "args": { "message": "The armorer in Bowerstone has work for you." }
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
