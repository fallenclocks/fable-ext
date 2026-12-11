---
title: "fablex.addr"
description: "Lua API reference for fablex.addr."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

Stable address IDs and hooks on game functions. A script may only use IDs listed in its manifest's `requires_ids`. See [Address Library & Hooks](/reference/address-library/).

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

Hooks the function behind `id`. The callback receives the first four integer/pointer arguments and `original(...)`, which runs the game's code (pass replacement arguments, or none to reuse the incoming ones). Return the value the call should return, or nil to return the original's result. Floating-point arguments are not supported in script hooks.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` |  |
| `callback` | `fun(args: integer[], original: fun(a1?: integer, a2?: integer, a3?: integer, a4?: integer): integer): integer?` |  |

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
