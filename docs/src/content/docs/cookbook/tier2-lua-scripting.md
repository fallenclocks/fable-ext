---
title: "Lua scripting (Tier 2)"
description: How Lua mods for Fable work with FableExt. Events, saved data, errors, limits, timers and reloading a script while you play.
---

A Tier 2 mod is made of **Lua 5.4** scripts in `scripts/`. Each mod runs on its own, so one mod can't read or break another mod's variables. You can set up autocomplete in your editor ([how](/reference/abi-sdk-lua/#luals-stubs-fablex_apilua)), and a script reloads when you save it.

New to this? Start with [Your first Lua mod](/tutorials/first-lua-mod/). This page goes into the details.

## A small example

List your script in `manifest.json`. `lua_limits` is optional:

```json
{
  "schema_version": 1,
  "mod_id": "guild_bounty_tracker",
  "name": "Guild Bounty Tracker",
  "version": "1.0.0",
  "tiers": {
    "scripts": ["scripts/init.lua"]
  },
  "lua_limits": {
    "max_memory_bytes": 16777216,
    "max_instructions_per_call": 1000000,
    "max_instructions_per_tick": 100000
  }
}
```

Then write `scripts/init.lua`. `fablex` is a global in every script, so there is nothing to `require`:

```lua
local bonus_gold = fablex.config.get("bounty_bonus", 50)

function on_world_ready()
  local count = fablex.cosave.get("bounties_completed") or 0
  fablex.log.info("Loaded bounty counter: " .. tostring(count))

  -- Functions for quests are planned but don't work in any game version yet, so this
  -- is nil today. Always check before you use it.
  -- (This is not `fablex.world`, which is the in-game clock.)
  local world_domain = fablex.domains.world
  if not world_domain then
    fablex.log.warn("Quest functions are not available in this game version.")
    return
  end
  world_domain.on_quest_stage(function(ev)
    fablex.log.info(ev.quest_id .. " reached stage " .. tostring(ev.new_stage))
  end)
end

-- Events are how mods talk to each other. Any mod can send one, and any mod can listen.
fablex.events.on("bounty:claimed", function(payload)
  local total = (fablex.cosave.get("bounties_completed") or 0) + 1
  fablex.cosave.set("bounties_completed", total)
  fablex.events.emit("economy:grant_reward", {
    amount = (payload.base_gold or 100) + bonus_gold,
    source = "guild_bounty_tracker",
  })
end)
```

Read save data in `on_world_ready` or `on_load`. The top of the script is too early, because scripts start before the player's save is loaded. `fablex run . --save-reload` saves and loads once, so you can see that your data comes back.

Add `bounty_bonus = 50` to `config.defaults.toml` so players can change it in the settings menu.

## What scripts can and can't do

- **No files or programs:** `io`, `os`, `debug`, `package.loadlib`, `dofile` and `loadfile` don't exist, so a script can't touch the player's computer. `require` only finds files in the mod's own `scripts/` folder.
- **Errors and endless loops don't stop the game:** an error is logged as `FX-E401` with the file and line. A script that uses too much memory (`max_memory_bytes`) or never finishes (`max_instructions_per_call`) is stopped with `FX-E402`, and slow text searches with `string.find` and similar count too. Fable and the other mods keep running; see [Strikes, suspension and quarantine](#strikes-suspension-and-quarantine) for what happens to the mod.
- **`math.random`:** each mod gets its own random number generator, seeded per session, so a recorded session (`fablex run --record-repro`) replays with the same numbers. `math.randomseed(x)` reseeds only your mod's generator. Don't use it for anything that must be unpredictable.
- **Reload on save:** with `[dev] hot_reload = true` in `_config/fablex.toml` (or `fablex run --watch` outside the game), saving a file under `scripts/`, the mod's `config.defaults.toml` or its `_config/<mod_id>.toml` reloads that mod. The new scripts are syntax-checked first: if one has an error, the file and line are reported and the **previous version keeps running**. Otherwise the mod starts again from the top with empty variables, and gets `on_init`, `on_world_pre_init` and `on_world_ready` again (only those the game has reached) and finally `on_reload()` if you define it.

## Reading an error

When a function of your mod fails, the log shows the variables it had at that moment, then the calls that led there:

```text
FX-E401: Lua runtime error in mod 'healer': runtime error: scripts/init.lua:4: attempt to perform arithmetic on a nil value (local 'amount') (The call was stopped.
local variables:
	scripts/init.lua:4: target = { hp = 80, name = "Rose" }, amount = nil, before = 80
	scripts/init.lua:8: player = { hp = 80, name = "Rose" }
stack traceback:
	scripts/init.lua:4: in upvalue 'heal'
	scripts/init.lua:8: in function 'on_world_ready')
```

Here `on_world_ready` called `heal(player)` without the second argument. `fablex run`, `fablex test` and the game's log all show this.

- You see up to three calls, with up to 12 variables each. Long values are cut. Functions are left out.
- The first line also has the variables from outside the function that it uses, such as a `local config` at the top of the file.
- An error that your own `pcall` catches, or one in a coroutine that you made with `coroutine.create`, is yours to handle, so its variables are not shown.
- The values end up in the log, and players share logs, so don't keep anything private in a variable.

## Strikes, suspension and quarantine

A Lua error (`FX-E401`), a per-frame overrun (`FX-W410`), a host call FableExt refuses, or a run longer than `lua_limits.max_run_ms` (2 seconds by default) is a **strike**. The failing call is dropped and the mod keeps running.

- **Three strikes within 600 frames** (about 10 seconds at 60 fps) **suspend** the mod for 600 frames (`FX-W430`): its callbacks, timers and pipeline handlers are skipped and its [leases](/reference/leases/) are released, but everything it registered stays in place. It then resumes (`FX-I430`). Each later suspension lasts twice as long.
- **After two suspensions**, the next three strikes **quarantine** the mod: everything it registered is detached until it is reloaded. Its co-save data is kept.
- **Going over `max_memory_bytes` or `max_instructions_per_call`** quarantines the mod at once (`FX-E402`), because after that its Lua state may be broken.
- 36,000 frames (about 10 minutes) without a strike clear the suspension count, and a reload (hot reload or the console's `reload`) starts the mod with a clean record.

Players can tune these numbers under `[supervisor]` in [`fablex.toml`](/reference/runtime-config/). The console's `mods` command shows each mod as `active`, `suspended` or `quarantined`.

## Keep frames smooth

Lua runs on the **frame thread**. (Don't rely on which OS thread that is. Ticks come from the game's own update function when the ID table has `game.update`, and from `Present` otherwise.) Every millisecond your mod spends in a frame is one the game can't use, so FableExt limits how much Lua runs per frame:

| Limit | Default | What happens when it is hit |
| :--- | :--- | :--- |
| `lua_limits.max_instructions_per_tick` | 100,000 instructions per mod | A task pauses and continues next frame. Any other callback stops, and the mod gets one strike for that frame (`FX-W410`). Three strikes within about 10 seconds suspend it (`FX-W430`). Other mods can keep running. |
| `lua.frame_budget_ms` (player setting) | 2 ms shared by all Lua mods | Mods that have not run yet this frame run next frame instead. Their `on_tick` then gets the combined `dt`, so timers and game time stay correct. |
| `lua.slow_mod_ms` (player setting) | 1 ms average | `FX-W411`, then the mod runs every 2nd, 4th, then 8th frame until it is fast again. |

**Your callbacks share one frame allowance.** Hooks, events, `on_tick`, timers and tasks all count toward it. Tasks run last, on what the others left. If one is paused, the frame's tasks are taken off the count again, so event handlers later in the frame still have room. A `pcall` cannot clear an overrun. Due timers, tasks and queued actor and window notifications that have yet to start wait for the next frame.

The host samples instruction counts. Each task or coroutine resume reserves up to 63 instructions to cover work between samples. Tighter limits reduce the reservation. Frequent yields can exhaust the allowance early.

Code outside frame delivery (top-level scripts, `on_init`, console commands) still gets the `max_instructions_per_call` and `max_run_ms` limits. A top-level script or `on_init` that takes longer than 2 seconds needs a higher `max_run_ms` in the manifest (up to 60,000).

**Spread heavy work across frames.** Instead of a big loop in `on_tick`, run it as a task:

```lua
fablex.task(function()
  local npcs = build_npc_list()           -- thousands of entries
  for i, npc in ipairs(npcs) do
    refresh_outfit(npc)
  end
end)
```

When the task uses up the mod's allowance, FableExt pauses it and continues it next frame. That is not a strike. The console's `perf` command counts these pauses.

- A pause can fall between any two instructions, and your other callbacks can run before the task continues. If they must not see half-finished data, build it in a local table and assign it at the end.
- Values can change during a pause. An actor that existed before it may be gone.
- Lua cannot pause inside `pcall`, a `table.sort` comparator, an event handler the task triggers, or a coroutine you made yourself. A task that goes well over the limit there is stopped with `FX-W410`. Put the loop outside the `pcall`.
- Call `fablex.yield()` yourself to use less than the whole allowance per frame. If your mod has several long tasks, they take turns.

**Move heavy work to Rust.** When a task would take too many frames, a plugin in the same mod can do it on its own thread: see [Combine patches, Lua and Rust in one mod](/cookbook/combine-patches-lua-and-rust/).

**Run things less often.** Most mods do not need to run every frame:

```lua
fablex.every(0.5, function() update_hud_counters() end)  -- twice a second
local id = fablex.after(10, function() fablex.log.info("10 s of game time later") end)
fablex.cancel(id)                                           -- changed our mind
fablex.task(function()
  fablex.wait(3)                                            -- pause this task for 3 s
  fablex.log.info("done waiting")
end, "world")
```

**Choose a lifetime.** The last argument of `fablex.after`, `fablex.every` and `fablex.task` is optional. Use `"world"` when work captures an actor, a location or a save-specific value. Use `"session"` (the default) for work that should continue across loads. A session lasts for the mod's Lua VM. Unloading the mod or replacing its VM on hot reload discards both kinds of work. Each new call chooses its own scope, including calls inside another timer or task.

Every load cancels existing world work before load callbacks, even when reloading the same slot or when no path is available. A standalone world-ready transition also starts a new world. The first ready after boot or a load completes that transition, so work created in `on_init` or `on_load` survives the matching ready. A notification that never reaches the world-ready hooks has no effect. Reloading a script replays lifecycle callbacks for that VM without changing worlds for other mods. `fablex.now()` keeps advancing across loads. Cancelling an expired handle returns `false`.

- Nothing you schedule runs in the frame you scheduled it in; the earliest is the next frame.
- A repeating timer that falls behind (a long frame, or your mod was throttled) fires once when it catches up.
- `fablex.wait` and `fablex.yield` only work inside `fablex.task`.
- Each mod can have up to 10,000 pending timers and tasks, and up to 4,096 registered hooks, event subscriptions and other callbacks. Register a callback once. Don't register it again on every event.
- A table that you send, save or share can be up to 64 MiB. A table that it refers to in several places counts each time.
- `__gc` metamethods are refused, because Lua runs them without limits. Use a [`<close>` variable](https://www.lua.org/manual/5.4/manual.html#3.3.8) to clean up.
- An error inside a timer or task counts as a strike against the mod, like an error in any other callback (`FX-E401`).

**Measure.** Type `perf` in the console to see each mod's average, last and peak milliseconds per frame, how often it ran late, and whether it is throttled.

For a worked example using the gameplay API, see [Write a cheat mod](/cookbook/write-a-cheat-mod/).
