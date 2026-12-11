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
fablex.actors.player() -> integer?
```

The player's handle, or nil before the player exists.

**Returns:** `integer?`

```lua
local player = fablex.actors.player()
if player == nil then
  fablex.log.info("no player yet")
end
```

## `fablex.actors.loaded`

```text
fablex.actors.loaded(filter?) -> fun(): integer?
```

Iterates loaded actors (handles), optionally filtered.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `filter` | `FablexActorFilter` | optional |

**Returns:** `fun(): integer?`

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

## `fablex.leases.acquire`

```text
fablex.leases.acquire(spec) -> lease: FablexLease?, refusal: FablexLeaseRefusal?
```

Takes a lease. Returns the lease, or `nil, refusal` when another mod holds it (the refusal names it) or the kind's effect is not live on this game build. Bad requests raise an error. Leases end on release, quarantine, unload, save load and despawn.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `spec` | `FablexLeaseSpec` |  |

**Returns:** `FablexLease?` lease, `FablexLeaseRefusal?` refusal

**Errors:** Raises an error for a malformed request: unknown kind, missing or unexpected actor, missing `intent` for `equipment_hide`, a bad `priority`, or a tag over 64 bytes. A lease someone else holds is not an error: it returns `nil` and a refusal.

```lua
local lease, refusal = fablex.leases.acquire{
  kind = "actor_control",
  actor = "4242",          -- a handle, an actor from fablex.actors, or a persistent ID string
  tag = "escort quest",
  on_release = function(ev)
    fablex.log.info("lost the escort to " .. tostring(ev.by) .. " (" .. ev.reason .. ")")
  end,
}
if not lease then
  fablex.log.info("busy: " .. refusal.holder .. " is " .. refusal.tag)
  return
end
-- ... drive the actor, then:
lease:release()
```

## `fablex.leases.release`

```text
fablex.leases.release(lease) -> released: boolean
```

Releases one of your leases (the lease or its token).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `lease` | `FablexLease\|integer` |  |

**Returns:** `boolean` released (false if it had already ended)

**Errors:** Raises an error for another mod's lease.

```lua
local lease = fablex.leases.acquire{ kind = "camera", tag = "photo mode" }
if lease then
  fablex.leases.release(lease)
end
```

## `fablex.leases.check`

```text
fablex.leases.check(kind, actor?, key?) -> FablexLeaseInfo?
```

Who holds a lease, or nil when it is free.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `kind` | `string` |  |
| `actor` | `FablexActorRef` | optional |
| `key` | `string` | optional |

**Returns:** `FablexLeaseInfo?`

```lua
local holder = fablex.leases.check("actor_control", "4242")
if holder and not holder.mine then
  fablex.log.info(holder.holder .. " is using this actor: " .. holder.tag)
end
```

## `fablex.leases.register_kind`

```text
fablex.leases.register_kind(name) -> full_name: string
```

Registers lease kind `<this mod id>:<name>` so other mods can acquire it too.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `name` | `string` | lowercase letters, digits, `_` and `.` |

**Returns:** `string` full_name

**Errors:** Raises an error for a name with characters other than lowercase letters, digits, `_` and `.`, or another mod's prefix.

```lua
local kind = fablex.leases.register_kind("mount")   -- "<your mod id>:mount"
```

## `fablex.leases.available`

```text
fablex.leases.available(kind) -> boolean
```

False for `ai_pause` / `equipment_hide` when their effect is not live on this game build.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `kind` | `string` |  |

**Returns:** `boolean`

```lua
if fablex.leases.available("ai_pause") then
  local pause = fablex.leases.acquire{ kind = "ai_pause", actor = "4242", tag = "conversation" }
end
```

## `fablex.leases.mine`

```text
fablex.leases.mine() -> FablexLeaseInfo[]
```

Every lease this mod holds.

**Returns:** `FablexLeaseInfo[]`

```lua
for _, l in ipairs(fablex.leases.mine()) do
  fablex.log.debug(l.kind .. " " .. tostring(l.actor))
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

### `FablexLeaseSpec`

What to lease. `kind` is built-in (`actor_control`, `camera`, `input`, `time_scale`, `ai_pause`, `equipment_hide`) or `<mod_id>:<name>`.

| Field | Type | Notes |
| :--- | :--- | :--- |
| `kind` | `string` |  |
| `actor` | `FablexActorRef` | may be nil; needed by actor kinds; leave out for `camera`, `input`, `time_scale` |
| `key` | `string` | may be nil; sub-key; for `equipment_hide`, the slot name |
| `priority` | `"low"\|"normal"\|"high"` | may be nil; higher takes the lease from lower (default normal) |
| `tag` | `string` | may be nil; what you are doing, shown to refused mods (at most 64 bytes) |
| `intent` | `"cosmetic"\|"gameplay"\|"scene"` | may be nil; required by `equipment_hide` |
| `on_release` | `fun(ev: FablexLeaseEvent)` | may be nil; runs when the lease is taken away (not when you release it) |

### `FablexLease`

A held lease. `local l <close> = fablex.leases.acquire{...}` releases it at the end of the block.

| Field | Type | Notes |
| :--- | :--- | :--- |
| `token` | `integer` |  |
| `kind` | `string` |  |
| `actor` | `string?` | may be nil; persistent actor ID |
| `key` | `string?` | may be nil |
| `tag` | `string` |  |
| `priority` | `string` |  |
| `release` | `fun(self: FablexLease): boolean` |  |
| `held` | `fun(self: FablexLease): boolean` |  |

### `FablexLeaseRefusal`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `reason` | `"held"\|"unsupported"\|"effect_failed"` |  |
| `message` | `string` |  |
| `holder` | `string?` | may be nil; for `held` |
| `tag` | `string?` | may be nil; for `held` |
| `priority` | `string?` | may be nil; for `held` |
| `capability` | `string?` | may be nil; for `unsupported` |

### `FablexLeaseInfo`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `token` | `integer` |  |
| `kind` | `string` |  |
| `actor` | `string?` | may be nil; persistent actor ID |
| `key` | `string?` | may be nil |
| `holder` | `string` | mod ID |
| `tag` | `string` |  |
| `priority` | `string` |  |
| `intent` | `string?` | may be nil |
| `mine` | `boolean` |  |

### `FablexActorRef`

`integer\|string\|{handle?: integer, id?: integer\|string, persistent_id?: integer\|string}`
