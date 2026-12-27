---
title: "fablex.player"
description: "Lua API reference for fablex.player."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Preview until verified in game. Names, arguments and return values may still change once we have checked them in Fable, and the release notes will list every replacement (see the [stability policy](/reference/stability/)).

The player character, for cheat and balance mods. Call `is_available()` first: until the game build is mapped it returns false and every other function raises an error. See [Write a cheat mod](/cookbook/write-a-cheat-mod/).

## `fablex.player.is_available`

```text
fablex.player.is_available(name?) -> boolean
```

Whether the running game build has any of these functions, or the one called `name` (such as `"set_health"`). A build can have some and not others.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `name` | `string` | optional |

**Returns:** `boolean`

```lua
if not fablex.player.is_available() then
  fablex.log.warn("cheats are not available on this game build yet")
  return
end
if fablex.player.is_available("set_god_mode") then fablex.player.set_god_mode(true) end
```

## `fablex.player.get_health`

```text
fablex.player.get_health() -> health: number
```

The player's current health.

**Returns:** `number` health

**Errors:** Raises an error when `is_available()` is false.

```lua
local health = fablex.player.get_health()
```

## `fablex.player.set_health`

```text
fablex.player.set_health(health) -> applied_health: number
```

Sets current health (0 to 1e9), clamped to max health.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `health` | `number` |  |

**Returns:** `number` applied_health

**Errors:** Raises an error when `is_available()` is false, or for health outside 0 to 1e9.

```lua
fablex.player.set_health(fablex.player.get_max_health())
```

## `fablex.player.get_max_health`

```text
fablex.player.get_max_health() -> max_health: number
```

The player's maximum health.

**Returns:** `number` max_health

**Errors:** Raises an error when `is_available()` is false.

```lua
local max = fablex.player.get_max_health()
```

## `fablex.player.set_max_health`

```text
fablex.player.set_max_health(max_health)
```

Sets max health (above 0, up to 1e9). Current health is lowered to fit.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `max_health` | `number` |  |

**Errors:** Raises an error when `is_available()` is false, or for a value that is not above 0 and at most 1e9.

```lua
fablex.player.set_max_health(500)
```

## `fablex.player.get_damage_multiplier`

```text
fablex.player.get_damage_multiplier() -> multiplier: number
```

The multiplier set with `set_damage_multiplier` (1 is normal).

**Returns:** `number` multiplier

**Errors:** Raises an error when `is_available()` is false.

```lua
local mult = fablex.player.get_damage_multiplier()
```

## `fablex.player.set_damage_multiplier`

```text
fablex.player.set_damage_multiplier(multiplier)
```

Scales damage the player deals (0 to 1000, 1 is normal). Each mod's multiplier is kept separately and they multiply together (two mods at 2 give 4); 1 removes this mod's share. get_damage_multiplier returns the combined value.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `multiplier` | `number` |  |

**Errors:** Raises an error when `is_available()` is false, or for a multiplier outside 0 to 1000.

```lua
fablex.player.set_damage_multiplier(3)
```

## `fablex.player.get_god_mode`

```text
fablex.player.get_god_mode() -> enabled: boolean
```

Whether god mode is on.

**Returns:** `boolean` enabled

**Errors:** Raises an error when `is_available()` is false.

```lua
local on = fablex.player.get_god_mode()
```

## `fablex.player.set_god_mode`

```text
fablex.player.set_god_mode(enabled)
```

Makes the player ignore incoming damage. God mode stays on while any mod has it on; false only withdraws this mod's request.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `enabled` | `boolean` |  |

**Errors:** Raises an error when `is_available()` is false.

```lua
fablex.player.set_god_mode(true)
```
