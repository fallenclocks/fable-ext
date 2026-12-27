---
title: "fablex: timers, tasks and lifecycle"
description: "Lua API reference for fablex: timers, tasks and lifecycle."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Stable from launch, because it doesn't depend on the game (see the [stability policy](/reference/stability/)).

Functions directly on the `fablex` global, and the lifecycle functions your script can define. `fablex` is a global in every script, so you don't need to `require` it.

**Threading:** All lifecycle globals (`on_init`, `on_world_pre_init`, `on_world_ready`, `on_tick`, `on_reload`, `on_save`, `on_load`, `on_shutdown`), event handlers, timers, tasks, and UI callbacks run on the **frame thread**. Don't rely on which OS thread that is. It is the game's update thread when the ID table has `game.update`, and otherwise the one that calls DX12 `Present`. A mod's callbacks run one at a time, and a mod must not keep a raw game pointer from one callback to the next. 

Callbacks of [`fablex.addr.hook`](/reference/lua/addr/#fablexaddrhook) are different: they run on whichever thread calls the game function. FableExt lets one thread at a time run Lua, so they never race your other code, but other callbacks may run while `original()` does. On another thread than the frame thread, `fablex.events.emit` delivers the event at the start of the next frame, and `fablex.interop.call`, `fablex.contracts.ask`, `fablex.leases.acquire` and `fablex.act` refuse. Do such work with `fablex.after(0, fn)`.

**Writes take effect at the next commit point.** Today that is at once, but later it may be the end of the frame. A function that changes game state reports whether the change was accepted, and a mod must not rely on reading its own write back inside the same callback.

## Lifecycle functions

Define any of these as globals in your script and FableExt calls them:

| Function | When it runs |
| :--- | :--- |
| `on_init` | Optional lifecycle callback invoked once, after every mod's scripts have loaded. |
| `on_world_pre_init` | Optional lifecycle callback invoked before world state finishes loading. |
| `on_world_ready` | Optional lifecycle callback invoked once the world is ready, after each save the player loads. A mod that is suspended at that moment gets it when it runs again. |
| `on_reload` | Optional callback invoked after this mod is hot-reloaded. Before it runs, the new scripts get `on_init`, `on_world_pre_init` and `on_world_ready` again (only those the game has already reached), so most mods need nothing here. |
| `on_save` | Optional callback invoked before the co-save snapshot is taken (co-save values set here are included). It is not promised to run before the game writes its own file. |
| `on_load` | Optional callback invoked after the game loads a save and its co-save. |
| `on_shutdown` | Optional callback invoked when the player closes the game, right after the event `fablex.game.closing`. The save is already written, so co-save values set here are lost. |
| `on_tick` | Optional per-frame callback. Counts toward `lua_limits.max_instructions_per_tick` and the shared frame budget; `dt_seconds` covers every frame since the last call. |

```lua
function on_init()
  fablex.log.info("every mod's scripts have loaded")
end

function on_world_ready()
  fablex.log.info("the world is ready")
end

function on_tick(dt_seconds)
  -- runs every frame; keep it cheap
end
```

## `fablex.has`

```text
fablex.has(name) -> boolean
```

True when the running engine bridge offers capability `name` (for example "core.interop", "cosave.actor", "actors.identity").

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `name` | `string` |  |

**Returns:** `boolean`

```lua
if fablex.has("actors.identity") then
  fablex.log.info("actors keep their IDs across saves")
end
```

## `fablex.after`

```text
fablex.after(seconds, callback, scope?) -> id: integer
```

Runs `callback` once, `seconds` of game time from now (at the earliest next frame). Counts toward this mod's per-frame budget when it runs.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `seconds` | `number` | 0 to 31536000 |
| `callback` | `fun()` |  |
| `scope` | `"session"\|"world"` | optional; Session (default) lasts until VM replacement or unload. World work also ends on load or a new world. |

**Returns:** `integer` id (pass to `fablex.cancel`)

**Errors:** Raises an error if `seconds` is negative, not a number or above 31536000, if scope is neither `"world"` nor `"session"`, or if the mod already has too many pending timers and tasks.

```lua
fablex.after(5, function()
  fablex.log.info("five seconds in the same world")
end, "world")
```

## `fablex.every`

```text
fablex.every(seconds, callback, scope?) -> id: integer
```

Runs `callback` every `seconds` of game time (0 = every frame), at most once per frame.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `seconds` | `number` | 0 to 31536000 |
| `callback` | `fun()` |  |
| `scope` | `"session"\|"world"` | optional; Session (default) lasts until VM replacement or unload. World work also ends on load or a new world. |

**Returns:** `integer` id (pass to `fablex.cancel`)

**Errors:** Same as `fablex.after`.

```lua
local id = fablex.every(1, function()
  fablex.log.debug("one second tick")
end, "session")
```

## `fablex.task`

```text
fablex.task(fn, scope?) -> id: integer
```

Starts `fn` as a frame task: a coroutine resumed once per frame, from the next frame on. Inside it, `fablex.yield()` waits for the next frame and `fablex.wait(s)` for `s` seconds, so heavy work can be spread across frames instead of stalling one. A task that uses up the mod's instructions for a frame is paused and continues next frame. That can happen between any two instructions, and the mod's other callbacks may run in between.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `fn` | `fun()` |  |
| `scope` | `"session"\|"world"` | optional; Session (default) lasts until VM replacement or unload. World work also ends on load or a new world. |

**Returns:** `integer` id (pass to `fablex.cancel`)

**Errors:** Raises an error for an invalid scope or too many pending timers and tasks. An error inside the task is reported like any other script error (`FX-E401`). A task that runs too long inside `pcall`, a `table.sort` comparator or a coroutine of its own cannot be paused, so it is stopped (`FX-W410`).

```lua
fablex.task(function()
  for i = 1, 3 do
    fablex.log.info("step " .. i)
    fablex.yield() -- continue next frame
  end
end, "world")
```

## `fablex.cancel`

```text
fablex.cancel(id) -> cancelled: boolean
```

Cancels a timer or task.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `id` | `integer` |  |

**Returns:** `boolean` cancelled (false if it already finished or never existed)

```lua
local id = fablex.every(1, function() end)
fablex.cancel(id)
```

## `fablex.yield`

```text
fablex.yield()
```

Inside `fablex.task`: pauses until the next frame.

**Errors:** Raises an error when called outside a `fablex.task`.

```lua
fablex.task(function()
  fablex.log.info("this frame")
  fablex.yield()
  fablex.log.info("next frame")
end)
```

## `fablex.wait`

```text
fablex.wait(seconds)
```

Inside `fablex.task`: pauses for `seconds` of game time.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `seconds` | `number` | 0 to 31536000 |

**Errors:** Raises an error when called outside a `fablex.task`, or with `seconds` out of range.

```lua
fablex.task(function()
  fablex.wait(2)
  fablex.log.info("two seconds later")
end)
```

## `fablex.now`

```text
fablex.now() -> number
```

Game time in seconds since the scripts started (stops while the game shows no frames).

**Returns:** `number`

```lua
local started = fablex.now()
fablex.after(1, function()
  fablex.log.info(string.format("%.1f s elapsed", fablex.now() - started))
end)
```
