---
title: "fablex.hooks"
description: "Lua API reference for fablex.hooks."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Stable from launch, because it doesn't depend on the game (see the [stability policy](/reference/stability/)).

Runs a function at a named point in the game loop. Only `tick`, `world_pre_init` and `world_ready` fire on today's builds. The other hook points belong to the parked RPG domains.

## `fablex.hooks.on`

```text
fablex.hooks.on(hook_point, callback, priority?) -> handle: integer
```

Runs `callback` at a game hook point. Lower `priority` runs first (default 0); equal priorities run in registration order. Return `"cancel"` or `"stop_propagation"` to change what happens next, or nothing to continue.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `hook_point` | `FablexHookPoint` |  |
| `callback` | `fun(ctx: FablexHookContext): FablexHookControl?` |  |
| `priority` | `integer` | optional |

**Returns:** `integer` handle

**Errors:** Raises an error for an unknown hook point name.

```lua
fablex.hooks.on("world_ready", function(ctx)
  fablex.log.info("world ready hook")
end)
```

## `fablex.hooks.off`

```text
fablex.hooks.off(handle) -> boolean
```

Removes a hook registered with `fablex.hooks.on`.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `handle` | `integer` |  |

**Returns:** `boolean`

```lua
local handle = fablex.hooks.on("tick", function(ctx) end)
fablex.hooks.off(handle)
```

## Types

### `FablexHookContext`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `hook_point` | `FablexHookPoint` |  |
| `dt_seconds` | `number` |  |
| `source_mod` | `string` | may be nil |
| `vpath` | `string` | may be nil |
| `cancelled` | `boolean` |  |
| `data` | `table<string, boolean\|integer\|number\|string\|number[]>` |  |

### `FablexHookPoint`

One of: `tick`, `world_pre_init`, `world_ready`, `asset_resolve`, `ui_render`, `menu_event`, `shop_populate`, `price_calc`, `property_rent`, `job_reward`, `npc_routine`, `npc_relationship`, `combat_damage`, `spell_upgrade`, `combat_finisher`, `encounter_spawn`, `quest_stage_changed`, `demon_door`, `region_stream`, `save_load`, `save_write`, `string`

### `FablexHookControl`

One of: `continue`, `stop_propagation`, `cancel`
