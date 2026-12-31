---
title: "fablex.actors"
description: "Lua API reference for fablex.actors."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Experimental.

:::caution[Not in Fable yet]
These functions only have a full effect in the mock game. The part that talks to Fable isn't written yet, so a mod for launch shouldn't depend on them. Names, arguments and return values may change. See [Experimental features](/reference/experimental/).
:::

Handles to actors in the world, for the character, body and morph APIs. See [Character data](/reference/character-data/#lua-api).

## `fablex.actors.get`

```text
fablex.actors.get(actor) -> FablexActorFacts?
```

Read-only facts about a loaded actor, or nil when it is not loaded.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `actor` | `FablexActorRef` |  |

**Returns:** `FablexActorFacts?`

```lua
local player = fablex.actors.player()
local facts = player and fablex.actors.get(player)
if facts then
  fablex.log.info("player " .. facts.id .. " is a " .. facts.template)
end
```

## `fablex.actors.player`

```text
fablex.actors.player() -> FablexActorFacts?
```

The player's facts (usable wherever an actor is expected), or nil before the player exists.

**Returns:** `FablexActorFacts?`

```lua
local player = fablex.actors.player()
if player == nil then
  fablex.log.info("no player yet")
end
```

## `fablex.actors.loaded`

```text
fablex.actors.loaded(filter?) -> fun(): FablexActorFacts?
```

Iterates loaded actors, optionally filtered. Each step gives the actor's facts, which can be passed wherever an actor is expected.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `filter` | `FablexActorFilter` | optional |

**Returns:** `fun(): FablexActorFacts?`

```lua
local count = 0
for actor in fablex.actors.loaded() do
  count = count + 1
end
fablex.log.info(count .. " actors are loaded")
```

## Types

### `FablexActorFacts`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `handle` | `integer` |  |
| `id` | `string` | persistent actor ID |
| `persistent_id` | `string` | same as id |
| `template` | `FablexTemplateId` |  |
| `body_type` | `string` |  |
| `species` | `string` |  |
| `faction` | `string` |  |
| `age_class` | `"adult"\|"child"\|"unknown"` |  |
| `area` | `string` |  |

### `FablexActorFilter`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `templates` | `FablexTemplateId[]` | may be nil; the actor's template is one of these |
| `tags` | `string[]` | may be nil; same as tags_any |
| `tags_any` | `string[]` | may be nil; the actor carries at least one of these tags |
| `tags_all` | `string[]` | may be nil; the actor carries every one of these tags |

### `FablexActorRef`

`integer|string|FablexActorFacts|{handle?: integer, id?: integer|string, persistent_id?: integer|string}`

### `FablexTemplateId`

`string`
