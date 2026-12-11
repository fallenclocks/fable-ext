---
title: "fablex: timers, tasks and lifecycle"
description: "Lua API reference for fablex: timers, tasks and lifecycle."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

Functions directly on the `fablex` global, and the lifecycle functions your script can define. `fablex` is a global in every script; there is nothing to `require`.

## Lifecycle functions

Define any of these as globals in your script and FableExt calls them:

| Function | When it runs |
| :--- | :--- |
| `on_init` | Optional lifecycle callback invoked once, after every mod's scripts have loaded. |
| `on_world_pre_init` | Optional lifecycle callback invoked before world state finishes loading. |
| `on_world_ready` | Optional lifecycle callback invoked once the world is ready. |
| `on_reload` | Optional callback invoked after this mod is hot-reloaded. Before it runs, the new scripts get `on_init`, `on_world_pre_init` and `on_world_ready` again (only those the game has already reached), so most mods need nothing here. |
| `on_save` | Optional callback invoked just before the game writes a save (co-save values set here are included). |
| `on_load` | Optional callback invoked after the game loads a save and its co-save. |
| `on_shutdown` | Optional callback invoked when the game exits. |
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
| `item_id` | `string` |  |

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

## `fablex.bodies.list`

```text
fablex.bodies.list() -> FablexBodyPackageInfo[]
```

Every registered body package.

**Returns:** `FablexBodyPackageInfo[]`

```lua
for _, package in ipairs(fablex.bodies.list()) do
  fablex.log.info(package.id .. " (" .. package.family .. ")")
end
```

## `fablex.bodies.get`

```text
fablex.bodies.get(actor) -> FablexBodyDecision?
```

Which body the actor has and why, or nil when it is not loaded.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `actor` | `FablexActorRef` |  |

**Returns:** `FablexBodyDecision?`

```lua
local player = fablex.actors.player()
local decision = player and fablex.bodies.get(player)
if decision then
  fablex.log.info("body: " .. (decision.value or "vanilla") .. ", because " .. decision.reason)
end
```

## `fablex.bodies.assign`

```text
fablex.bodies.assign(actor, package, opts?) -> status: "applied"|"pending"|"not_applied_yet"|nil, error: string?
```

Assigns a body package to one actor, stored in this mod's per-actor co-save. Returns "applied", "pending" (applied when the actor's model is ready) or "not_applied_yet" (this game build has no `bodies.assign` capability yet), or nil and an `FX-E602`, `FX-I613` or `FX-E611` message.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `actor` | `FablexActorRef` |  |
| `package` | `string` |  |
| `opts` | `{exclusive?: boolean}` | optional |

**Returns:** `"applied"\|"pending"\|"not_applied_yet"\|nil` status, `string?` error

```lua
local player = fablex.actors.player()
if player then
  local status, err = fablex.bodies.assign(player, "my_mod:athletic")
  if status == nil then
    fablex.log.warn(err)
  end
end
```

## `fablex.bodies.clear`

```text
fablex.bodies.clear(actor) -> boolean
```

Removes this mod's assignment. Returns true if there was one.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `actor` | `FablexActorRef` |  |

**Returns:** `boolean`

```lua
local player = fablex.actors.player()
if player and fablex.bodies.clear(player) then
  fablex.log.info("removed this mod's body choice")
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
fablex.after(seconds, callback) -> id: integer
```

Runs `callback` once, `seconds` of game time from now (at the earliest next frame). Counts toward this mod's per-frame budget when it runs.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `seconds` | `number` | 0 to 31536000 |
| `callback` | `fun()` |  |

**Returns:** `integer` id (pass to `fablex.cancel`)

**Errors:** Raises an error if `seconds` is negative, not a number or above 31536000, or if the mod already has too many pending timers and tasks.

```lua
fablex.after(5, function()
  fablex.log.info("five seconds of game time have passed")
end)
```

## `fablex.every`

```text
fablex.every(seconds, callback) -> id: integer
```

Runs `callback` every `seconds` of game time (0 = every frame), at most once per frame.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `seconds` | `number` | 0 to 31536000 |
| `callback` | `fun()` |  |

**Returns:** `integer` id (pass to `fablex.cancel`)

**Errors:** Same as `fablex.after`.

```lua
local id = fablex.every(1, function()
  fablex.log.debug("one second tick")
end)
```

## `fablex.task`

```text
fablex.task(fn) -> id: integer
```

Starts `fn` as a frame task: a coroutine resumed once per frame, from the next frame on. Inside it, `fablex.yield()` waits for the next frame and `fablex.wait(s)` for `s` seconds, so heavy work can be spread across frames instead of stalling one.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `fn` | `fun()` |  |

**Returns:** `integer` id (pass to `fablex.cancel`)

**Errors:** Raises an error if the mod already has too many pending timers and tasks. An error inside the task is reported like any other script error (`FX-E401`).

```lua
fablex.task(function()
  for i = 1, 3 do
    fablex.log.info("step " .. i)
    fablex.yield() -- continue next frame
  end
end)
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

## Types

### `FablexActorFacts`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `handle` | `integer` |  |
| `id` | `string` | persistent actor ID |
| `persistent_id` | `string` | same as id |
| `template` | `string` |  |
| `body_type` | `string` |  |
| `species` | `string` |  |
| `faction` | `string` |  |
| `age_class` | `"adult"\|"child"\|"unknown"` |  |
| `area` | `string` |  |

### `FablexActorFilter`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `templates` | `string[]` | may be nil; the actor's template is one of these |
| `tags` | `string[]` | may be nil; same as tags_any |
| `tags_any` | `string[]` | may be nil; the actor carries at least one of these tags |
| `tags_all` | `string[]` | may be nil; the actor carries every one of these tags |

### `FablexTagInfo`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `tag` | `string` |  |
| `mod` | `string` |  |
| `description` | `string` |  |

### `FablexBodyPackageInfo`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` |  |
| `family` | `string` |  |
| `mod` | `string` |  |
| `description` | `string` |  |
| `mesh` | `string` | virtual path the package is served at |

### `FablexBodyDecision`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `registry` | `string` |  |
| `value` | `string` | may be nil; package ID, nil for the vanilla body |
| `source` | `"excluded"\|"explicit"\|"rule"\|"vanilla"` |  |
| `source_mod` | `string` | may be nil |
| `rule_id` | `string` | may be nil |
| `reason` | `string` |  |
| `code` | `string` | may be nil |
| `losers` | `table[]` |  |

### `FablexActorRef`

`integer\|string\|FablexActorFacts\|{handle?: integer, id?: integer\|string, persistent_id?: integer\|string}`
