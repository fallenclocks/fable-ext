---
title: "fablex.stats"
description: "Lua API reference for fablex.stats."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Preview until verified in game. Names, arguments and return values may still change once we have checked them in Fable, and the release notes will list every replacement (see the [stability policy](/reference/stability/)).

The player's stats, named like items (`fable:strength`). Call `is_available()` first.

## `fablex.stats.is_available`

```text
fablex.stats.is_available(name?) -> boolean
```

Whether the running game build has any of these functions, or the one called `name` (such as `"set"`). A build can have some and not others.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `name` | `string` | optional |

**Returns:** `boolean`

```lua
local ok = fablex.stats.is_available()
```

## `fablex.stats.get`

```text
fablex.stats.get(stat_id) -> value: number
```

Reads a player stat.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `stat_id` | `FablexStatId` |  |

**Returns:** `number` value

**Errors:** Raises an error when `is_available()` is false, or for a malformed or unknown stat ID.

```lua
local strength = fablex.stats.get("fable:strength")
```

## `fablex.stats.set`

```text
fablex.stats.set(stat_id, value)
```

Sets a stat (-1e9 to 1e9).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `stat_id` | `FablexStatId` |  |
| `value` | `number` |  |

**Errors:** Raises an error when `is_available()` is false, for a malformed or unknown stat ID, or for a value outside plus or minus 1e9.

```lua
fablex.stats.set("fable:strength", 10)
```

## `fablex.stats.known_stats`

```text
fablex.stats.known_stats() -> string[]
```

Stat IDs the running build knows, sorted.

**Returns:** `string[]`

**Errors:** Raises an error when `is_available()` is false.

```lua
local stats = fablex.stats.known_stats()
```

## Types

### `FablexStatId`

`string`
