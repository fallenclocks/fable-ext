---
title: "fablex.act"
description: "Lua API reference for fablex.act."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Preview until verified in game — names, arguments, or return shapes may adjust once mapped to Fable, with release notes naming every replacement (see the [stability policy](/reference/stability/)).

Single validated, capability-gated, save-state-classified actuator door for mutating world state. See [Shared Contracts & Actuators](/reference/contracts/).

## `fablex.act.call`

```text
fablex.act.call(name, args?) -> FablexActuatorOutcome
```

Invokes any named actuator through the validated, capability-gated actuator door.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `name` | `string` |  |
| `args` | `table<string, FablexJsonValue>` | optional |

**Returns:** `FablexActuatorOutcome`

```lua
local out = fablex.act.call("ShowToast", { message = "Hello from actuator door" })
fablex.log.info("status: " .. out.status .. " (" .. out.persistence .. ")")
```

## `fablex.act.adjust_gold`

```text
fablex.act.adjust_gold(amount, reason?) -> FablexActuatorOutcome
```

Adjusts player gold by a non-zero integer delta (`vanilla_state`).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `amount` | `integer` |  |
| `reason` | `string` | optional |

**Returns:** `FablexActuatorOutcome`

```lua
local out = fablex.act.adjust_gold(25, "example:reward")
fablex.log.info("adjust_gold: " .. out.status)
```

## `fablex.act.spawn_item`

```text
fablex.act.spawn_item(item_id, count?) -> FablexActuatorOutcome
```

Spawns an item into inventory (`vanilla_state` for `fable:*`, `mod_state` for mod items).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `item_id` | `string` |  |
| `count` | `integer` | optional |

**Returns:** `FablexActuatorOutcome`

```lua
local out = fablex.act.spawn_item("fable:health_potion", 1)
fablex.log.info("spawn_item: " .. out.status)
```

## `fablex.act.modify_stat`

```text
fablex.act.modify_stat(stat_id, value) -> FablexActuatorOutcome
```

Sets a permanent player stat (`vanilla_state`).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `stat_id` | `string` |  |
| `value` | `number` |  |

**Returns:** `FablexActuatorOutcome`

```lua
local out = fablex.act.modify_stat("fable:strength", 15.0)
fablex.log.info("modify_stat: " .. out.status)
```

## `fablex.act.set_npc_attitude`

```text
fablex.act.set_npc_attitude(npc_id, attitude) -> FablexActuatorOutcome
```

Adjusts an NPC's attitude (`vanilla_state`).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `npc_id` | `string` |  |
| `attitude` | `number` |  |

**Returns:** `FablexActuatorOutcome`

```lua
local out = fablex.act.set_npc_attitude("fable:merchant_01", 25.0)
fablex.log.info("set_npc_attitude: " .. out.status)
```

## `fablex.act.show_toast`

```text
fablex.act.show_toast(message, title?) -> FablexActuatorOutcome
```

Displays a short core runtime toast notification (`ephemeral`, always available).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `message` | `string` |  |
| `title` | `string` | optional |

**Returns:** `FablexActuatorOutcome`

```lua
local out = fablex.act.show_toast("Quest updated", "Journal")
fablex.log.info("show_toast: " .. out.status)
```

## `fablex.act.play_stock_emote`

```text
fablex.act.play_stock_emote(actor, emote_id) -> FablexActuatorOutcome
```

Plays a stock animation/emote by ID on an actor (`ephemeral`).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `actor` | `FablexActorRef` |  |
| `emote_id` | `string` |  |

**Returns:** `FablexActuatorOutcome`

```lua
local out = fablex.act.play_stock_emote("hero", "fable:emote_wave")
fablex.log.info("play_stock_emote: " .. out.status)
```

## `fablex.act.set_world_flag`

```text
fablex.act.set_world_flag(flag, value) -> FablexActuatorOutcome
```

Sets a world flag (`mod_state` in co-save for `<mod_id>:<flag>`, `vanilla_state` for `fable:<flag>`).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `flag` | `string` |  |
| `value` | `boolean\|integer\|string` |  |

**Returns:** `FablexActuatorOutcome`

```lua
local out = fablex.act.set_world_flag("example:bridge_repaired", true)
fablex.log.info("set_world_flag: " .. out.status)
```

## `fablex.act.get_world_flag`

```text
fablex.act.get_world_flag(flag) -> boolean|integer|string|nil
```

Reads a world flag this mod set in the current save, by a script, a plugin or a quest file. Returns nil when the flag is not set. Raises an error for a flag of the game or another mod.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `flag` | `string` | `<mod_id>:<flag>`, with the ID of this mod |

**Returns:** `boolean|integer|string|nil`

**Errors:** Raises an error for a flag of the game or another mod, and for text that is not `<mod_id>:<flag>`.

```lua
if not fablex.act.get_world_flag("example:bridge_repaired") then
  fablex.log.info("the bridge is still broken")
end
```

## `fablex.act.register_interact_prompt`

```text
fablex.act.register_interact_prompt(target_id, label) -> FablexActuatorOutcome
```

Registers a transient interaction prompt on a target (`ephemeral`).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `target_id` | `string` |  |
| `label` | `string` |  |

**Returns:** `FablexActuatorOutcome`

```lua
local out = fablex.act.register_interact_prompt("fable:notice_board_01", "Read Notices")
fablex.log.info("register_interact_prompt: " .. out.status)
```

## Types

### `FablexActuatorOutcome`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `status` | `"accepted"\|"unavailable"\|"refused"` |  |
| `persistence` | `"ephemeral"\|"vanilla_state"\|"mod_state"` |  |
| `reason` | `"invalid_argument"\|"pure_phase"\|"wrong_thread"\|"suspended"\|"isolation"` | may be nil |
| `detail` | `string` | may be nil |
| `result` | `FablexJsonValue` | may be nil |

### `FablexJsonValue`

`FablexJsonScalar|FablexJsonValue[]|table<string, FablexJsonValue>`

### `FablexActorRef`

`integer|string|FablexActorFacts|{handle?: integer, id?: integer|string, persistent_id?: integer|string}`
