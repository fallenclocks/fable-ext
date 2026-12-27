---
title: "fablex.settlements"
description: "Lua API reference for fablex.settlements."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Preview until verified in game. Names, arguments and return values may still change once we have checked them in Fable, and the release notes will list every replacement (see the [stability policy](/reference/stability/)).

Towns and villages, read-only, with each reputation of the player under its own name. Call `is_available()` first.

## `fablex.settlements.is_available`

```text
fablex.settlements.is_available(field?) -> boolean
```

Whether the running game build has settlements, or the value called `field` of them (such as `"reputation.generous"`).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `field` | `string` | optional |

**Returns:** `boolean`

```lua
local ok = fablex.settlements.is_available()
```

## `fablex.settlements.fields`

```text
fablex.settlements.fields() -> string[]
```

Names of the values settlements can have on this build, sorted. A name with a dot is a group: `reputation.generous` is read as `settlement.reputation.generous`.

**Returns:** `string[]`

**Errors:** Raises an error when `is_available()` is false.

```lua
local names = fablex.settlements.fields()
```

## `fablex.settlements.all`

```text
fablex.settlements.all(filter?) -> FablexSettlement[]
```

Every settlement, or those whose values equal all of `filter`.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `filter` | `FablexRecordFilter` | optional |

**Returns:** `FablexSettlement[]`

**Errors:** Raises an error when `is_available()` is false, when no save is loaded, or for a filter that names a value this build does not have.

```lua
for _, town in ipairs(fablex.settlements.all()) do
  for trait, amount in pairs(town.reputation or {}) do
    fablex.log.info((town.name or town.id) .. ": " .. trait .. " " .. amount)
  end
end
```

## `fablex.settlements.get`

```text
fablex.settlements.get(id) -> FablexSettlement?
```

The settlement with this ID, or nil.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` |  |

**Returns:** `FablexSettlement?`

**Errors:** Raises an error when `is_available()` is false, when no save is loaded, or when `id` is not a string.

```lua
local town = fablex.settlements.get("1")
```

## Types

### `FablexSettlement`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` | the game's own ID, which stays the same in a save |
| `name` | `string` | may be nil |
| `reputation` | `table<string, number>` | may be nil; what the settlement knows the player for, by name |
| `[string]` | `any` |  |

### `FablexRecordFilter`

`table<string, string|number|boolean>`
