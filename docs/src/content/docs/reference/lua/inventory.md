---
title: "fablex.inventory"
description: "Lua API reference for fablex.inventory."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Preview until verified in game. Names, arguments and return values may still change once we have checked them in Fable, and the release notes will list every replacement (see the [stability policy](/reference/stability/)).

The player's items. Item IDs are `<namespace>:<name>` strings (`fable:health_potion`); base-game IDs are placeholders until the game build is mapped. Call `is_available()` first.

## `fablex.inventory.is_available`

```text
fablex.inventory.is_available(name?) -> boolean
```

Whether the running game build has any of these functions, or the one called `name` (such as `"add_item"`). A build can have some and not others.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `name` | `string` | optional |

**Returns:** `boolean`

```lua
local ok = fablex.inventory.is_available()
```

## `fablex.inventory.add_item`

```text
fablex.inventory.add_item(item_id, count?) -> new_total: integer
```

Adds items to the player's inventory (count 1 to 9999, default 1).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `item_id` | `FablexItemId` |  |
| `count` | `integer` | optional |

**Returns:** `integer` new_total

**Errors:** Raises an error when `is_available()` is false, for a malformed item ID, an unknown item, or a count outside 1 to 9999. For gold, `fablex.act.adjust_gold` allows larger amounts and raises no errors.

```lua
fablex.inventory.add_item("fable:health_potion", 3)
```

## `fablex.inventory.remove_item`

```text
fablex.inventory.remove_item(item_id, count?) -> removed: integer
```

Removes up to `count` items (1 to 9999, default 1).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `item_id` | `FablexItemId` |  |
| `count` | `integer` | optional |

**Returns:** `integer` removed

**Errors:** Same as `add_item`.

```lua
fablex.inventory.remove_item("fable:health_potion")
```

## `fablex.inventory.get_count`

```text
fablex.inventory.get_count(item_id) -> count: integer
```

How many of an item the player carries.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `item_id` | `FablexItemId` |  |

**Returns:** `integer` count

**Errors:** Raises an error when `is_available()` is false, or for a malformed or unknown item ID.

```lua
local potions = fablex.inventory.get_count("fable:health_potion")
```

## `fablex.inventory.known_items`

```text
fablex.inventory.known_items() -> string[]
```

Item IDs the running build knows, sorted.

**Returns:** `string[]`

**Errors:** Raises an error when `is_available()` is false.

```lua
for _, id in ipairs(fablex.inventory.known_items()) do
  fablex.log.debug(id)
end
```

## Types

### `FablexItemId`

`string`
