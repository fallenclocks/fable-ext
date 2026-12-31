---
title: "fablex.act"
description: "Lua API reference for fablex.act."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Preview until verified in game. Names, arguments and return values may still change once we have checked them in Fable, and the release notes will list every replacement (see the [stability policy](/reference/stability/)).

Functions that change the game world, such as adding gold or spawning an item. Each call checks its arguments and returns whether the change was accepted. `persistence` in the result says where the change is kept: in the game's save (`vanilla_state`), in the mod's co-save (`mod_state`) or nowhere (`ephemeral`). See [Shared contracts & actuators](/reference/contracts/).

## `fablex.act.call`

```text
fablex.act.call(name, args?) -> FablexActuatorOutcome
```

Calls an actuator by name. The arguments are checked first.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `name` | `string` |  |
| `args` | `table<string, FablexJsonValue>` | optional |

**Returns:** `FablexActuatorOutcome`

```lua
local out = fablex.act.call("ShowToast", { message = "Hello from my mod" })
fablex.log.info("status: " .. out.status .. " (" .. out.persistence .. ")")
```

## `fablex.act.adjust_gold`

```text
fablex.act.adjust_gold(amount, reason?) -> FablexActuatorOutcome
```

Adds gold to the player, or takes it away with a negative amount. The amount can't be 0 (`vanilla_state`).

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

Adds an item to the player's inventory (`vanilla_state` for `fable:*`, `mod_state` for mod items).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `item_id` | `FablexItemId` |  |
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
| `stat_id` | `FablexStatId` |  |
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

**Experimental:** does nothing in Fable yet and returns `unavailable` there (see [Experimental features](/reference/experimental/)).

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

Shows a short notification (`ephemeral`, always available).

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

**Experimental:** does nothing in Fable yet and returns `unavailable` there (see [Experimental features](/reference/experimental/)).

Plays one of the game's own animations or emotes on an actor, by ID (`ephemeral`).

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

Sets a world flag. `<mod_id>:<flag>` is kept in the co-save (`mod_state`), and `fable:<flag>` in the game's save (`vanilla_state`).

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

**Experimental:** does nothing in Fable yet and returns `unavailable` there (see [Experimental features](/reference/experimental/)).

Shows an interaction prompt on a target. It isn't saved (`ephemeral`).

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

### `FablexItemId`

`string`

### `FablexStatId`

`string`

### `FablexActorRef`

`integer|string|FablexActorFacts|{handle?: integer, id?: integer|string, persistent_id?: integer|string}`
