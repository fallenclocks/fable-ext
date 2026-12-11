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

## `fablex.morphs.set`

```text
fablex.morphs.set(actor, channel, value, opts?) -> status: "applied"|"pending"|"not_applied_yet"|nil, error: string?
```

Sets this mod's value on a morph channel of an actor. Every mod's value is added to the channel default and the body's shape defaults, then clamped to the channel range. Returns "applied", "pending" (the actor is not loaded; applied when its model is ready) or "not_applied_yet" (no `morphs.apply` capability yet; kept and saved), or nil and an error (`FX-E602`: undeclared channel; `FX-I613`: the player excluded the actor).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `actor` | `FablexActorRef` |  |
| `channel` | `string` | `<mod_id>:<name>` declared in some mod's character/morphs.json |
| `value` | `number` |  |
| `opts` | `FablexMorphOptions` | optional |

**Returns:** `"applied"\|"pending"\|"not_applied_yet"\|nil` status, `string?` error

```lua
local player = fablex.actors.player()
if player then
  -- Grow 0.1 more muscular over 20 seconds, smoothly.
  local now = fablex.morphs.get(player, "my_mod:muscle") or 0
  local status, err = fablex.morphs.set(player, "my_mod:muscle", now + 0.1, { over = 20 })
  if status == nil then
    fablex.log.warn(err)
  end
end
```

## `fablex.morphs.get`

```text
fablex.morphs.get(actor, channel) -> number?, error: string?
```

This mod's own target on the channel (what it last set), or nil.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `actor` | `FablexActorRef` |  |
| `channel` | `string` |  |

**Returns:** `number?`, `string?` error

```lua
local player = fablex.actors.player()
local mine = player and fablex.morphs.get(player, "my_mod:muscle")
fablex.log.info("this mod's muscle value: " .. tostring(mine))
```

## `fablex.morphs.value`

```text
fablex.morphs.value(actor, channel) -> number?, error: string?
```

The channel's composed value now: every mod, the body and the default, clamped.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `actor` | `FablexActorRef` |  |
| `channel` | `string` |  |

**Returns:** `number?`, `string?` error

```lua
local player = fablex.actors.player()
if player then
  fablex.log.info("muscle on screen: " .. tostring(fablex.morphs.value(player, "my_mod:muscle")))
end
```

## `fablex.morphs.clear`

```text
fablex.morphs.clear(actor, channel?) -> boolean?, error: string?
```

Removes this mod's value on one channel, or on every channel when `channel` is nil, saved values included. Returns true if there was any.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `actor` | `FablexActorRef` |  |
| `channel` | `string` | optional |

**Returns:** `boolean?`, `string?` error

```lua
local player = fablex.actors.player()
if player and fablex.morphs.clear(player) then
  fablex.log.info("removed this mod's morph values")
end
```

## `fablex.morphs.channels`

```text
fablex.morphs.channels() -> FablexMorphChannelInfo[]
```

Every channel declared by an installed mod.

**Returns:** `FablexMorphChannelInfo[]`

```lua
for _, ch in ipairs(fablex.morphs.channels()) do
  fablex.log.info(ch.id .. " (" .. ch.min .. " to " .. ch.max .. ") from " .. ch.mod)
end
```

## `fablex.morphs.explain`

```text
fablex.morphs.explain(actor) -> table<string, table>
```

Per channel: the value, the default, the body's share and each mod's contribution.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `actor` | `FablexActorRef` |  |

**Returns:** `table<string, table>`

```lua
local player = fablex.actors.player()
if player then
  for channel, info in pairs(fablex.morphs.explain(player)) do
    fablex.log.info(channel .. " = " .. info.value .. " from " .. #info.contributions .. " mod(s)")
  end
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

Calls `fn` on the next tick after each clock jump (sleeping, waiting, fast travel). Normal passing of time is not reported. Same as fablex.events.on("world.time_skipped", fn); returns the subscription ID for fablex.events.off.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `fn` | `fun(ev: FablexTimeSkip)` |  |

**Returns:** `integer` subscription_id

**Errors:** Raises an error if `fn` is not a function. Works when the clock is not mapped too; it then never fires.

```lua
fablex.world.on_time_skipped(function(ev)
  if ev.reason == "sleep" then
    fablex.player.set_health(fablex.player.get_max_health())
  end
end)
```

## `fablex.ui.is_available`

```text
fablex.ui.is_available() -> boolean
```

Whether the overlay is on, so windows will be shown. Windows created while it is off still work as objects but are never drawn.

**Returns:** `boolean`

```lua
if not fablex.ui.is_available() then
  fablex.log.info("overlay off: the cheat menu is hidden, hotkeys still work")
end
```

## `fablex.ui.create_window`

```text
fablex.ui.create_window(spec) -> FablexWindow
```

Creates a window drawn by core from the widget list you give it with set_widgets.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `spec` | `FablexWindowSpec` |  |

**Returns:** `FablexWindow`

**Errors:** Raises an error for a missing or malformed `id` (a-z, 0-9, `_`, `-`, up to 32 characters), an id this mod already uses, an unknown `hotkey` name, `size`/`pos` outside 0 to 1, or a 17th window. A hotkey another window owns is dropped with a warning, and the window still works.

```lua
local win = fablex.ui.create_window{ id = "cheats", title = "Cheats", hotkey = "F7" }
```

## `FablexWindow:set_widgets`

```text
FablexWindow:set_widgets(widgets)
```

Replaces the widget list. Widgets that keep their id and type but leave out `value` keep their current value.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `widgets` | `FablexWidget[]` |  |

**Errors:** Raises an error naming the widget for an unknown `type`, a missing `label`, slider `min` not below `max`, an empty combo, a combo `value` out of range, a repeated `id`, a callback that is not a function, or more than 256 widgets. On error the previous list stays.

```lua
local win = fablex.ui.create_window{ id = "cheats", title = "Cheats" }
win:set_widgets{
  { type = "label", id = "status", text = "Ready" },
  { type = "button", label = "Heal", on_click = function()
      fablex.player.set_health(fablex.player.get_max_health())
    end },
  { type = "checkbox", id = "god", label = "God mode", on_change = function(on)
      fablex.player.set_god_mode(on)
    end },
  { type = "slider", id = "dmg", label = "Damage", min = 0.5, max = 10, value = 1,
    on_change = function(v) fablex.player.set_damage_multiplier(v) end },
  { type = "separator" },
  { type = "combo", id = "item", label = "Item", items = { "fable:health_potion" } },
}
```

## `FablexWindow:get`

```text
FablexWindow:get(id) -> any
```

Current value of the widget with this id (label text, checkbox state, slider value, combo item number), or nil.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` |  |

**Returns:** `any`

```lua
local win = fablex.ui.create_window{ id = "cheats" }
win:set_widgets{ { type = "checkbox", id = "god", label = "God mode" } }
local on = win:get("god")
```

## `FablexWindow:set`

```text
FablexWindow:set(id, value)
```

Sets a widget's value without calling its on_change.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` |  |
| `value` | `any` |  |

**Errors:** Raises an error for an unknown id, a button or separator, or a value of the wrong type (labels take a string, checkboxes a boolean, sliders and combos a number).

```lua
local win = fablex.ui.create_window{ id = "cheats" }
win:set_widgets{ { type = "label", id = "status", text = "" } }
win:set("status", "Day " .. fablex.world.game_day())
```

## `FablexWindow:open`

```text
FablexWindow:open()
```

```lua
local win = fablex.ui.create_window{ id = "welcome", title = "Welcome" }
win:open()
```

## `FablexWindow:close`

```text
FablexWindow:close()
```

```lua
local win = fablex.ui.create_window{ id = "welcome", open = true }
win:close()
```

## `FablexWindow:toggle`

```text
FablexWindow:toggle() -> open: boolean
```

**Returns:** `boolean` open

```lua
local win = fablex.ui.create_window{ id = "cheats" }
local open = win:toggle()
```

## `FablexWindow:is_open`

```text
FablexWindow:is_open() -> boolean
```

**Returns:** `boolean`

```lua
local win = fablex.ui.create_window{ id = "cheats" }
if win:is_open() then
  fablex.log.debug("menu is open")
end
```

## `FablexWindow:is_shown`

```text
FablexWindow:is_shown() -> boolean
```

Whether the window is registered with the overlay (false when the overlay is off).

**Returns:** `boolean`

```lua
local win = fablex.ui.create_window{ id = "cheats" }
local shown = win:is_shown()
```

## `FablexWindow:destroy`

```text
FablexWindow:destroy()
```

Removes the window. The object does nothing afterwards.

```lua
local win = fablex.ui.create_window{ id = "tmp" }
win:destroy()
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

### `FablexMorphOptions`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `over` | `number` | may be nil; seconds to reach the value (default 0: at once; at most 3600) |
| `curve` | `"smooth"\|"linear"` | may be nil; transition curve (default "smooth") |
| `save` | `boolean` | may be nil; keep it in this mod's per-actor co-save (default true) |

### `FablexMorphChannelInfo`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` | `<mod_id>:<name>` |
| `mod` | `string` | declaring mod |
| `min` | `number` |  |
| `max` | `number` |  |
| `default` | `number` |  |
| `description` | `string` |  |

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

### `FablexTimeSkip`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `hours` | `number` | Length of the jump in hours |
| `from_hours` | `number` | Clock before the jump |
| `to_hours` | `number` | Clock after the jump |
| `reason` | `"sleep"\|"wait"\|"fast_travel"\|"other"` |  |

### `FablexWindowSpec`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` | Short id, unique within your mod (a-z, 0-9, '_', '-') |
| `title` | `string` | may be nil; Title bar text (default: the id) |
| `hotkey` | `string` | may be nil; Key that toggles the window, like "F7" or "Ctrl+K" |
| `open` | `boolean` | may be nil; Open right away (default false) |
| `capture_input` | `boolean` | may be nil; Keep keyboard, mouse and controller from the game while open (default true) |
| `size` | `number[]` | may be nil; {width, height} as fractions of the screen (default {0.3, 0.5}) |
| `pos` | `number[]` | may be nil; {x, y} of the top-left corner as fractions of the screen |

### `FablexWindow`

A window created with fablex.ui.create_window.

| Field | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` |  |
| `title` | `string` |  |
| `hotkey` | `string` | may be nil; The hotkey in effect (nil if none or if another window owns it) |

Methods: [`FablexWindow:set_widgets`](#fablexwindowset_widgets), [`FablexWindow:get`](#fablexwindowget), [`FablexWindow:set`](#fablexwindowset), [`FablexWindow:open`](#fablexwindowopen), [`FablexWindow:close`](#fablexwindowclose), [`FablexWindow:toggle`](#fablexwindowtoggle), [`FablexWindow:is_open`](#fablexwindowis_open), [`FablexWindow:is_shown`](#fablexwindowis_shown), [`FablexWindow:destroy`](#fablexwindowdestroy)

### `FablexWidget`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `type` | `"label"\|"button"\|"checkbox"\|"slider"\|"combo"\|"separator"` |  |
| `id` | `string` | may be nil; Needed for win:get and win:set, and to keep a value across set_widgets calls |
| `label` | `string` | may be nil; Text next to the control (labels use `text`) |
| `text` | `string` | may be nil; Text of a label |
| `tooltip` | `string` | may be nil; Shown while the mouse is over the widget |
| `disabled` | `boolean` | may be nil; Greyed out and not clickable |
| `value` | `boolean\|number` | may be nil; Checkbox state, slider value, or combo item number (from 1) |
| `min` | `number` | may be nil; Slider minimum |
| `max` | `number` | may be nil; Slider maximum |
| `integer` | `boolean` | may be nil; Slider moves in whole numbers |
| `items` | `string[]` | may be nil; Combo choices |
| `on_click` | `fun()` | may be nil; Button callback |
| `on_change` | `fun(value: any, item?: string)` | may be nil; Checkbox, slider (when released) or combo callback |

### `FablexActorRef`

`integer\|string\|FablexActorFacts\|{handle?: integer, id?: integer\|string, persistent_id?: integer\|string}`
