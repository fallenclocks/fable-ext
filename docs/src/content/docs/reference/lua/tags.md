---
title: "fablex.tags"
description: "Lua API reference for fablex.tags."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Experimental.

:::caution[Not in Fable yet]
These functions only have a full effect in the mock game. The part that talks to Fable isn't written yet, so a mod for launch shouldn't depend on them. Names, arguments and return values may change. See [Experimental features](/reference/experimental/).
:::

Tags on actors and items, from `character/tags.json`. See [Character data](/reference/character-data/#lua-api).

## `fablex.tags.of`

```text
fablex.tags.of(actor) -> string[]
```

Every tag the actor carries, built-in `core:` tags included.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `actor` | `FablexActorRef` |  |

**Returns:** `string[]`

```lua
local player = fablex.actors.player()
if player then
  for _, tag in ipairs(fablex.tags.of(player)) do
    fablex.log.info("player has " .. tag)
  end
end
```

## `fablex.tags.has`

```text
fablex.tags.has(actor, tag) -> boolean
```

Whether the actor carries the tag.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `actor` | `FablexActorRef` |  |
| `tag` | `string` | `<mod_id>:<name>` |

**Returns:** `boolean`

```lua
local player = fablex.actors.player()
if player and fablex.tags.has(player, "my_mod:cursed") then
  fablex.log.info("the player is cursed")
end
```

## `fablex.tags.item`

```text
fablex.tags.item(item_id) -> string[]
```

Tags attached to an item ID.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `item_id` | `FablexItemId` |  |

**Returns:** `string[]`

```lua
for _, tag in ipairs(fablex.tags.item("iron_sword")) do
  fablex.log.info("iron_sword: " .. tag)
end
```

## `fablex.tags.defined`

```text
fablex.tags.defined() -> FablexTagInfo[]
```

Every tag any loaded mod defines.

**Returns:** `FablexTagInfo[]`

```lua
for _, info in ipairs(fablex.tags.defined()) do
  fablex.log.info(info.tag .. " from " .. info.mod)
end
```

## Types

### `FablexTagInfo`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `tag` | `string` |  |
| `mod` | `string` |  |
| `description` | `string` |  |

### `FablexActorRef`

`integer|string|FablexActorFacts|{handle?: integer, id?: integer|string, persistent_id?: integer|string}`

### `FablexItemId`

`string`
