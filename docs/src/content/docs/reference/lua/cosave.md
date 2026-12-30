---
title: "fablex.cosave"
description: "Lua API reference for fablex.cosave."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Stable from launch, because it doesn't depend on the game (see the [stability policy](/reference/stability/)).

Data kept with each game save, in a `.fablex` file in `FableExtMods/_saves`. Values are JSON-like: nil, booleans, numbers, strings and tables of those. Values you set are written to disk when the game saves. If the player loads an older save, they go back with it, and values set after the last save are lost when the game closes.

## `fablex.cosave.get`

```text
fablex.cosave.get(key) -> FablexJsonValue
```

Reads a value this mod stored in the current save's co-save (`nil` if absent).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `key` | `string` |  |

**Returns:** `FablexJsonValue`

```lua
local visits = fablex.cosave.get("visits") or 0
```

## `fablex.cosave.set`

```text
fablex.cosave.set(key, value)
```

Stores a JSON-like value in the co-save. It is written to disk when the game saves, and only this mod can read it. Raises an error if this mod is disabled for the current save. Number keys and text keys come back as they were: `[42]` and `["42"]` stay different.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `key` | `string` |  |
| `value` | `FablexJsonValue` |  |

**Errors:** Raises an error for a value that is not JSON-like (a function, a userdata or a table with cycles) or that is nested too deeply. Also raises an error when growth exceeds the combined global and actor budget (`cosave.mod_total_limit_mib`, `FX-W420`).

```lua
local visits = (fablex.cosave.get("visits") or 0) + 1
fablex.cosave.set("visits", visits)
```

## `fablex.cosave.delete`

```text
fablex.cosave.delete(key) -> boolean
```

Removes a co-save key. Returns true if it existed. Raises an error if this mod is disabled for the current save.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `key` | `string` |  |

**Returns:** `boolean`

```lua
fablex.cosave.delete("visits")
```

## `fablex.cosave.list_keys`

```text
fablex.cosave.list_keys() -> string[]
```

Every co-save key this mod has stored. World flags are not listed.

**Returns:** `string[]`

```lua
for _, key in ipairs(fablex.cosave.list_keys()) do
  fablex.log.debug("stored: " .. key)
end
```

## `fablex.cosave.pairing`

```text
fablex.cosave.pairing() -> "paired"|"repaired"|"adopted"|"stale"|"fresh"
```

How sure FableExt is that the loaded co-save belongs to the active game save: `"paired"`, `"repaired"`, `"adopted"`, `"stale"`, or `"fresh"`.

**Returns:** `"paired"|"repaired"|"adopted"|"stale"|"fresh"`

```lua
local state = fablex.cosave.pairing()
if state == "stale" then
  fablex.log.warn("co-save may be out of step with this save")
end
```

## `fablex.cosave.actor`

```text
fablex.cosave.actor(actor) -> FablexActorCoSave
```

Opens this mod's per-actor co-save for `actor`: a persistent actor ID (integer or decimal string) or a table with a `persistent_id` field. Needs the `cosave.actor` capability.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `actor` | `integer\|string\|{persistent_id: integer\|string}` |  |

**Returns:** `FablexActorCoSave`

**Errors:** Raises an error when `actor` is not a valid persistent ID, or when the `cosave.actor` capability is off.

```lua
local data = fablex.cosave.actor(42)
data:set("mood", "grateful")
```

## `FablexActorCoSave:get`

```text
FablexActorCoSave:get(key) -> FablexJsonValue
```

Reads a value this mod stored for the actor, or nil.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `key` | `string` |  |

**Returns:** `FablexJsonValue`

```lua
local mood = fablex.cosave.actor(42):get("mood")
```

## `FablexActorCoSave:set`

```text
FablexActorCoSave:set(key, value)
```

Stores a value for the actor. Setting nil deletes the key. Raises an error past the per-actor or per-mod size limit. Raises an error if this mod is disabled for the current save.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `key` | `string` |  |
| `value` | `FablexJsonValue` |  |

**Errors:** Raises an error past `cosave.actor_limit_kib` for one actor, `cosave.mod_actor_limit_mib` for all actors, or `cosave.mod_total_limit_mib` for global and actor data combined (`FX-W420`).

```lua
fablex.cosave.actor(42):set("met_player", true)
```

## `FablexActorCoSave:delete`

```text
FablexActorCoSave:delete(key) -> removed: boolean
```

Removes a value stored for the actor. Returns true if it existed. Raises an error if this mod is disabled for the current save.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `key` | `string` |  |

**Returns:** `boolean` removed

```lua
fablex.cosave.actor(42):delete("mood")
```

## `FablexActorCoSave:keys`

```text
FablexActorCoSave:keys() -> string[]
```

Every key this mod has stored for the actor.

**Returns:** `string[]`

```lua
local keys = fablex.cosave.actor(42):keys()
```

## Types

### `FablexActorCoSave`

Data this mod keeps for one actor, saved with the game and dropped when the actor is gone.

| Field | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` | the actor's persistent ID, as a decimal string |

Methods: [`FablexActorCoSave:get`](#fablexactorcosaveget), [`FablexActorCoSave:set`](#fablexactorcosaveset), [`FablexActorCoSave:delete`](#fablexactorcosavedelete), [`FablexActorCoSave:keys`](#fablexactorcosavekeys)

### `FablexJsonValue`

`FablexJsonScalar|FablexJsonValue[]|table<string, FablexJsonValue>`
