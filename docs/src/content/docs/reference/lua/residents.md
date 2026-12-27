---
title: "fablex.residents"
description: "Lua API reference for fablex.residents."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Preview until verified in game. Names, arguments and return values may still change once we have checked them in Fable, and the release notes will list every replacement (see the [stability policy](/reference/stability/)).

The people who live in the world, read-only: names, jobs, homes, opinions and whatever else is mapped for the running game build. Call `is_available()` first. See [Residents and settlements](/reference/address-library/#residents-and-settlements) for how they are mapped.

## `fablex.residents.is_available`

```text
fablex.residents.is_available(field?) -> boolean
```

Whether the running game build has residents, or the value called `field` of them (such as `"opinion"`).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `field` | `string` | optional |

**Returns:** `boolean`

```lua
local ok = fablex.residents.is_available("opinion")
```

## `fablex.residents.fields`

```text
fablex.residents.fields() -> string[]
```

Names of the values residents can have on this build, sorted. A name with a dot is a group: `mood.anger` is read as `resident.mood.anger`.

**Returns:** `string[]`

**Errors:** Raises an error when `is_available()` is false.

```lua
fablex.log.info("mapped: " .. table.concat(fablex.residents.fields(), ", "))
```

## `fablex.residents.all`

```text
fablex.residents.all(filter?) -> FablexResident[]
```

Every resident, or those whose values equal all of `filter`. Each call reads the game again, so keep the result instead of calling this every frame.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `filter` | `FablexRecordFilter` | optional |

**Returns:** `FablexResident[]`

**Errors:** Raises an error when `is_available()` is false, when no save is loaded, or for a filter that names a value this build does not have.

```lua
if fablex.residents.is_available("settlement") then
  for _, resident in ipairs(fablex.residents.all({ settlement = "1" })) do
    fablex.log.info((resident.name or resident.id) .. " lives here")
  end
end
```

## `fablex.residents.get`

```text
fablex.residents.get(id) -> FablexResident?
```

The resident with this ID, or nil.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` |  |

**Returns:** `FablexResident?`

**Errors:** Raises an error when `is_available()` is false, when no save is loaded, or when `id` is not a string.

```lua
local resident = fablex.residents.get("101")
if resident and resident.opinion then
  fablex.log.info("opinion of you: " .. resident.opinion)
end
```

## Types

### `FablexResident`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` | the game's own ID, which stays the same in a save |
| `name` | `string` | may be nil |
| `job` | `string` | may be nil |
| `trait` | `string` | may be nil |
| `home` | `string` | may be nil |
| `settlement` | `string` | may be nil; ID for `fablex.settlements.get` |
| `opinion` | `number` | may be nil; what this resident thinks of the player |
| `alive` | `boolean` | may be nil |
| `[string]` | `any` |  |

### `FablexRecordFilter`

`table<string, string|number|boolean>`
