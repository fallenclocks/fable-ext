---
title: "fablex.world"
description: "Lua API reference for fablex.world."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Preview until verified in game. Names, arguments and return values may still change once we have checked them in Fable, and the release notes will list every replacement (see the [stability policy](/reference/stability/)).

The in-game clock: time of day, day count and a callback when the player sleeps or waits. This is not the parked `fablex.domains.world`. Call `is_available()` first.

## `fablex.world.is_available`

```text
fablex.world.is_available() -> boolean
```

Whether the in-game clock is mapped for the running game build.

**Returns:** `boolean`

```lua
if not fablex.world.is_available() then
  fablex.log.warn("the game clock is not mapped for this build yet")
end
```

## `fablex.world.game_time_hours`

```text
fablex.world.game_time_hours() -> hours: number
```

Hours since midnight on day 1 (32.5 is 08:30 on day 2).

**Returns:** `number` hours

**Errors:** Raises an error when `is_available()` is false.

```lua
local started = fablex.world.game_time_hours()
```

## `fablex.world.game_day`

```text
fablex.world.game_day() -> day: integer
```

Current in-game day, starting at 1.

**Returns:** `integer` day

**Errors:** Raises an error when `is_available()` is false.

```lua
fablex.log.info("day " .. fablex.world.game_day())
```

## `fablex.world.time_of_day`

```text
fablex.world.time_of_day() -> hours: number
```

Hour of the current day, 0 up to (not including) 24.

**Returns:** `number` hours

**Errors:** Raises an error when `is_available()` is false.

```lua
local hour = fablex.world.time_of_day()
if hour >= 20 or hour < 6 then
  fablex.log.info("it is night")
end
```

## `fablex.world.on_time_skipped`

```text
fablex.world.on_time_skipped(fn) -> subscription_id: integer
```

Calls `fn` after each clock jump (sleeping, waiting, fast travel). In the game, that is about half a second after the clock is back at its normal speed, so a night that passes as a quick time lapse is one call. There the reason is "other": the clock does not say why it jumped. Normal passing of time and loading a save are not reported. Same as fablex.events.on("world.time_skipped", fn); returns the subscription ID for fablex.events.off.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `fn` | `fun(ev: FablexTimeSkip)` |  |

**Returns:** `integer` subscription_id

**Errors:** Raises an error if `fn` is not a function. Works when the clock is not mapped too; it then never fires.

```lua
fablex.world.on_time_skipped(function(ev)
  if ev.hours >= 6 then
    fablex.player.set_health(fablex.player.get_max_health())
  end
end)
```

## Types

### `FablexTimeSkip`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `hours` | `number` | Length of the jump in hours |
| `from_hours` | `number` | Clock before the jump |
| `to_hours` | `number` | Clock after the jump |
| `reason` | `"sleep"\|"wait"\|"fast_travel"\|"other"` |  |
