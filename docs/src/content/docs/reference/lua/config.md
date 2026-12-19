---
title: "fablex.config"
description: "Lua API reference for fablex.config."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Stable from launch (game-independent surface; see the [stability policy](/reference/stability/)).

This mod's settings: `config.defaults.toml` shipped in the mod, merged with the player's overrides in `FableExtMods/_config/<mod_id>.toml`. See [Mod settings menu](/reference/settings-menu/).

## `fablex.config.get`

```text
fablex.config.get(key, default?) -> FablexJsonValue
```

Reads a value. `key` may be dotted (`"cheats.damage_scale"`).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `key` | `string` |  |
| `default` | `FablexJsonValue` | optional |

**Returns:** `FablexJsonValue`

```lua
local scale = fablex.config.get("cheats.damage_scale", 1.0)
```

## `fablex.config.get_all`

```text
fablex.config.get_all() -> table<string, FablexJsonValue>
```

Every config key as one table.

**Returns:** `table<string, FablexJsonValue>`

```lua
for key, value in pairs(fablex.config.get_all()) do
  fablex.log.debug(key .. " = " .. tostring(value))
end
```

## `fablex.config.set`

```text
fablex.config.set(key, value) -> stored: FablexJsonValue
```

Stores a value in memory (dotted keys allowed), emits `config.changed`, and queues it for the debounced background writer (saved shortly after the call, not during it). Keys declared in config.ui.toml are checked and clamped; nil resets to the default. Raises an error for a value of the wrong type; disk write failures log FX-W414 once while keeping the value in memory. Returns the value actually stored.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `key` | `string` |  |
| `value` | `FablexJsonValue` |  |

**Returns:** `FablexJsonValue` stored

**Errors:** Raises an error when the value has the wrong type for a key declared in `config.ui.toml`. Disk writes happen shortly after on a background writer; a read-only override directory logs `FX-W414` once instead of raising a Lua error.

```lua
fablex.config.set("cheats.god_mode", true)
```

## `fablex.config.reload`

```text
fablex.config.reload() -> boolean
```

Re-reads config files from disk; fires on_change for every value that changed.

**Returns:** `boolean`

**Errors:** Raises an error when `config.defaults.toml` or the player's override file cannot be read or parsed.

```lua
fablex.config.reload()
```

## `fablex.config.on_change`

```text
fablex.config.on_change(key_prefix, handler) -> subscription_id: integer
```

Calls `handler` when one of this mod's values changes (script, settings menu or reload). With `key_prefix`, only keys equal to it or under it (`"cheats"` matches `"cheats.scale"`). Returns a subscription id for fablex.events.off.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `key_prefix` | `string` |  |
| `handler` | `fun(key: string, value: FablexJsonValue, old_value: FablexJsonValue, source: "script"\|"menu"\|"reload")` |  |

**Returns:** `integer` subscription_id

```lua
fablex.config.on_change("cheats", function(key, value, old_value, source)
  fablex.log.info(key .. " changed from the " .. source)
end)
```

## Types

### `FablexJsonValue`

`FablexJsonScalar|FablexJsonValue[]|table<string, FablexJsonValue>`
