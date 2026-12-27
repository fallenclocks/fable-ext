---
title: "fablex.addr"
description: "Lua API reference for fablex.addr."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Preview until verified in game. Names, arguments and return values may still change once we have checked them in Fable, and the release notes will list every replacement (see the [stability policy](/reference/stability/)).

Stable address IDs and hooks on game functions. A script may only use IDs listed in its manifest's `requires_ids`. See [Address library & hooks](/reference/address-library/).

## `fablex.addr.resolve_id`

```text
fablex.addr.resolve_id(id) -> address: integer?, error: string?
```

Resolves a stable ID (e.g. `player.apply_damage`) to an absolute address.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` |  |

**Returns:** `integer?` address, `string?` error

**Errors:** Raises an error for an ID that is not in the mod's `requires_ids`, or when the address library is not available.

```lua
local addr, err = fablex.addr.resolve_id("player.get_health")
if not addr then fablex.log.warn(err) end
```

## `fablex.addr.build_info`

```text
fablex.addr.build_info() -> FablexBuildInfo
```

The running game build and how many of the ID table's IDs resolved on it.

**Returns:** `FablexBuildInfo`

**Errors:** Raises an error when the address library is not available.

```lua
local info = fablex.addr.build_info()
fablex.log.info("game build " .. info.steam_build_id)
```

## `fablex.addr.hook`

```text
fablex.addr.hook(id, callback) -> handle: integer
```

Hooks the function behind `id` using the `prototype` declared on that ID in `fablex-ids.json` (up to 8 arguments of `ptr`, `int`, `f32`, `f64`, or `bool`, and a matching return type or `void`). An ID without a prototype is refused, because the hook could corrupt registers. Use a native plugin for other signatures. Multiple Lua mods may hook the same ID and chain in load order (with one overlap warning). Callbacks run on the thread that called the function, which is often not the frame thread. In such a callback, use its arguments and `fablex.addr`, and pass everything else to `fablex.after(0, fn)`. One thread runs Lua at a time: a call that would have to wait too long goes on without the callback (`FX-W414`). The console's `hooks` command shows how often that happened.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` |  |
| `callback` | `fun(args: any[], original: fun(...: any): any): any` |  |

**Returns:** `integer` handle

**Errors:** Raises an error for an ID that is not in the mod's `requires_ids`, an ID that did not resolve on this build, or an ID that is not a function.

```lua
fablex.addr.hook("player.get_health", function(args, original)
  return math.max(original(), 999)
end)
```

## `fablex.addr.unhook`

```text
fablex.addr.unhook(handle) -> removed: boolean
```

Removes a hook made with `fablex.addr.hook`. Returns true if it was installed.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `handle` | `integer` |  |

**Returns:** `boolean` removed

```lua
local handle = fablex.addr.hook("player.get_health", function(args, original) end)
fablex.addr.unhook(handle)
```

## `fablex.addr.call`

```text
fablex.addr.call(id, ...) -> ok: boolean, result_or_error: any
```

Calls the game function behind `id` with arguments that match its `prototype` (at most 8). Returns true and the result (nil for a `void` function), or false and an error when the call was not made. Arguments are checked, and numbers are not rounded to fit. A `ptr` takes an address or nil. Hooks on the function run too. An `int` result is the full 64-bit register, so a 32-bit -1 arrives as 4294967295. The game runs whatever it is given: a stale address or a call at the wrong moment crashes it. Call from a frame or event callback, and read addresses again each time.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` |  |
| `...` | `any` |  |

**Returns:** `boolean` ok, `any` result_or_error

**Errors:** Raises an error for an ID that is not in the mod's `requires_ids`, or inside a pipeline step that must not change the game. Returns false and an error for an ID that did not resolve, has no `prototype`, or got the wrong arguments.

```lua
local player = fablex.addr.deref("world.player_singleton")
if player and player ~= 0 then
  local ok, err = fablex.addr.call("player.apply_damage", player, 10.0)
  if not ok then fablex.log.warn(err) end
end
```

## `fablex.addr.field`

```text
fablex.addr.field(id) -> offset: integer?, value_type: string?, error: string?
```

Resolves a `field_offset` ID (e.g. `character.health`) to its byte offset on this game build and its type (`f32`, `i32`, `ptr`, ...). Offsets move between patches, so don't hard-code them.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` |  |

**Returns:** `integer?` offset, `string?` value_type, `string?` error

**Errors:** Raises an error for an ID that is not in the mod's `requires_ids`, or when the address library is not available. Returns nil and an error for an ID that is not a `field_offset` ID or did not resolve on this build.

```lua
local offset, value_type = fablex.addr.field("character.health")
if offset then fablex.log.info(("health at +0x%X (%s)"):format(offset, value_type)) end
```

## `fablex.addr.read_field`

```text
fablex.addr.read_field(object, id) -> value: (integer|number|boolean)?, error: string?
```

Reads field `id` of the object at `object` (an address from a hook argument, `deref` or another pointer field). Unreadable memory returns nil and an error.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `object` | `integer` |  |
| `id` | `string` |  |

**Returns:** `(integer|number|boolean)?` value, `string?` error

**Errors:** Raises an error for an ID that is not in the mod's `requires_ids`. Returns nil and an error for a null or unreadable object.

```lua
local player = fablex.addr.deref("world.player_singleton")
local gold, err = fablex.addr.read_field(player, "player.gold")
if not gold then fablex.log.warn(err) end
```

## `fablex.addr.write_field`

```text
fablex.addr.write_field(object, id, value) -> ok: true?, error: string?
```

Writes field `id` of the object at `object`. Only writable data is changed, never code.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `object` | `integer` |  |
| `id` | `string` |  |
| `value` | `integer\|number\|boolean` |  |

**Returns:** `true?` ok, `string?` error

**Errors:** Raises an error for an ID that is not in the mod's `requires_ids`. Returns nil and an error for a value of the wrong type or memory that is not writable data.

```lua
local player = fablex.addr.deref("world.player_singleton")
fablex.addr.write_field(player, "character.health", 100.0)
```

## `fablex.addr.deref`

```text
fablex.addr.deref(id) -> pointer: integer?, error: string?
```

Reads the pointer stored at a `data` ID, such as a global singleton (`world.player_singleton`).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` |  |

**Returns:** `integer?` pointer, `string?` error

**Errors:** Raises an error for an ID that is not in the mod's `requires_ids`. Returns nil and an error when the ID is not a `data` ID or the pointer cannot be read.

```lua
local player, err = fablex.addr.deref("world.player_singleton")
if not player then fablex.log.warn(err) end
```

## Types

### `FablexBuildInfo`

Running game build reported by `fablex.addr.build_info()`.

| Field | Type | Notes |
| :--- | :--- | :--- |
| `steam_app_id` | `integer` |  |
| `steam_build_id` | `integer` |  |
| `exe_version` | `string` |  |
| `exe_sha256` | `string?` | may be nil |
| `table_version` | `integer?` | may be nil |
| `known_build` | `boolean?` | may be nil |
| `ids_resolved` | `integer?` | may be nil |
| `ids_failed` | `integer?` | may be nil |
