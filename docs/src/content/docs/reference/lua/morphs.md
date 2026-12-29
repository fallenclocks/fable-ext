---
title: "fablex.morphs"
description: "Lua API reference for fablex.morphs."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Experimental.

:::caution[Not in Fable yet]
These functions only have a full effect in the mock game. The part that talks to Fable isn't written yet, so a mod for launch shouldn't depend on them. Names, arguments and return values may change. See [Experimental features](/reference/experimental/).
:::

Smooth body shape channels that mods declare in `character/morphs.json`. Every mod's value on a channel is added up. See [Smooth body morphing](/cookbook/smooth-body-morphing/).

## `fablex.morphs.set`

```text
fablex.morphs.set(actor, channel, value, opts?) -> status: "applied"|"pending"|"not_applied_yet"|nil, error: string?
```

Sets this mod's value on a morph channel of an actor. Every mod's value is added to the channel default and the body's shape defaults, then clamped to the channel range. Returns "applied", "pending" (the actor is not loaded; applied when its model is ready) or "not_applied_yet" (no `morphs.apply` capability yet; kept and saved), or nil and an error (`FX-E602`: undeclared channel; `FX-I613`: the player excluded the actor). If this mod is disabled for the current save, saved writes return nil and a reason.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `actor` | `FablexActorRef` |  |
| `channel` | `string` | `<mod_id>:<name>` declared in some mod's character/morphs.json |
| `value` | `number` |  |
| `opts` | `FablexMorphOptions` | optional |

**Returns:** `"applied"|"pending"|"not_applied_yet"|nil` status, `string?` error

```lua
local player = fablex.actors.player()
if player then
  -- Grow 0.1 more muscular over 20 seconds, smoothly.
  local now = fablex.morphs.get(player, "my_mod:muscle") or 0
  local status, err = fablex.morphs.set(player, "my_mod:muscle", now + 0.1, { over = 20 })
  if status == nil then
    fablex.log.warn(err)
  end
end
```

## `fablex.morphs.get`

```text
fablex.morphs.get(actor, channel) -> number?, error: string?
```

This mod's own target on the channel (what it last set), or nil.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `actor` | `FablexActorRef` |  |
| `channel` | `string` |  |

**Returns:** `number?`, `string?` error

```lua
local player = fablex.actors.player()
local mine = player and fablex.morphs.get(player, "my_mod:muscle")
fablex.log.info("this mod's muscle value: " .. tostring(mine))
```

## `fablex.morphs.value`

```text
fablex.morphs.value(actor, channel) -> number?, error: string?
```

The channel's composed value now: every mod, the body and the default, clamped.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `actor` | `FablexActorRef` |  |
| `channel` | `string` |  |

**Returns:** `number?`, `string?` error

```lua
local player = fablex.actors.player()
if player then
  fablex.log.info("muscle on screen: " .. tostring(fablex.morphs.value(player, "my_mod:muscle")))
end
```

## `fablex.morphs.clear`

```text
fablex.morphs.clear(actor, channel?) -> boolean?, error: string?
```

Removes this mod's value on one channel, or on every channel when `channel` is nil, saved values included. Returns true if there was any. Returns nil and a reason if this mod is disabled for the current save.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `actor` | `FablexActorRef` |  |
| `channel` | `string` | optional |

**Returns:** `boolean?`, `string?` error

```lua
local player = fablex.actors.player()
if player and fablex.morphs.clear(player) then
  fablex.log.info("removed this mod's morph values")
end
```

## `fablex.morphs.channels`

```text
fablex.morphs.channels() -> FablexMorphChannelInfo[]
```

Every channel declared by an installed mod.

**Returns:** `FablexMorphChannelInfo[]`

```lua
for _, ch in ipairs(fablex.morphs.channels()) do
  fablex.log.info(ch.id .. " (" .. ch.min .. " to " .. ch.max .. ") from " .. ch.mod)
end
```

## `fablex.morphs.explain`

```text
fablex.morphs.explain(actor) -> table<string, table>
```

Per channel: the value, the default, the body's share and each mod's contribution.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `actor` | `FablexActorRef` |  |

**Returns:** `table<string, table>`

```lua
local player = fablex.actors.player()
if player then
  for channel, info in pairs(fablex.morphs.explain(player)) do
    fablex.log.info(channel .. " = " .. info.value .. " from " .. #info.contributions .. " mod(s)")
  end
end
```

## Types

### `FablexMorphOptions`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `over` | `number` | may be nil; seconds to reach the value (default 0: at once; at most 3600) |
| `curve` | `"smooth"\|"linear"` | may be nil; transition curve (default "smooth") |
| `save` | `boolean` | may be nil; keep it in this mod's per-actor co-save (default true) |

### `FablexMorphChannelInfo`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` | `<mod_id>:<name>` |
| `mod` | `string` | declaring mod |
| `min` | `number` |  |
| `max` | `number` |  |
| `default` | `number` |  |
| `description` | `string` |  |

### `FablexActorRef`

`integer|string|FablexActorFacts|{handle?: integer, id?: integer|string, persistent_id?: integer|string}`
