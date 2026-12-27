---
title: "fablex.events"
description: "Lua API reference for fablex.events."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Stable from launch, because it doesn't depend on the game (see the [stability policy](/reference/stability/)).

A message bus shared by every mod, Lua and native. Prefix topics with your mod ID (`my_mod:thing_happened`).

## `fablex.events.on`

```text
fablex.events.on(topic, handler) -> subscription_id: integer
```

Subscribes to a topic on the cross-mod event bus. Handlers run in this mod's VM. For `actor.*` topics pass a filter first, so actors you do not care about cost nothing: `fablex.events.on("actor.model_ready", { templates = { "guard" } }, fn)`.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `topic` | `string` |  |
| `handler` | `fun(payload: FablexJsonValue, topic: string)` |  |

**Returns:** `integer` subscription_id

```lua
fablex.events.on("bounty_board:claimed", function(payload, topic)
  fablex.log.info("bounty claimed for " .. tostring(payload.gold) .. " gold")
end)
```

## `fablex.events.off`

```text
fablex.events.off(subscription_id) -> boolean
```

Removes a subscription made with `fablex.events.on`.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `subscription_id` | `integer` |  |

**Returns:** `boolean`

```lua
local sub = fablex.events.on("bounty_board:claimed", function() end)
fablex.events.off(sub)
```

## `fablex.events.emit`

```text
fablex.events.emit(topic, payload?) -> delivered_count: integer
```

Sends `payload` to every subscriber of `topic`, Lua or native. Use your mod ID as a prefix (`"my_mod.something"`) so topics from different mods do not collide. Only the game and FableExt send `actor.*`, `config.changed`, `world.time_skipped` and `fablex.*` topics. The exception is `fablex.quest.event`, which moves a quest file on.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `topic` | `string` |  |
| `payload` | `FablexJsonValue` | optional |

**Returns:** `integer` delivered_count

**Errors:** Raises an error for a topic that only the game and FableExt send, for a payload that is not JSON-like, or when emits nested inside handlers go deeper than 16.

```lua
fablex.events.emit("bounty_board:claimed", { gold = 100 })
```

## Types

### `FablexJsonValue`

`FablexJsonScalar|FablexJsonValue[]|table<string, FablexJsonValue>`
