---
title: "Tier 2: Lua 5.4 Scripting"
description: Build hot-reloadable Lua 5.4 mods inside sandboxed per-mod VMs with quotas, events, and LuaLS autocomplete.
---

Tier 2 mods run **Lua 5.4** scripts (`scripts/*.lua`) inside dedicated, sandboxed `mlua` virtual machines—one isolated VM per mod—giving creators full IDE autocomplete via [`fablex_api.lua`](/reference/abi-sdk-lua/#luals-stubs-fablex_apilua) and sub-100ms hot-reload.

## Minimal Tier 2 Example

Declare your entry script and optional sandbox limits in `manifest.json`:

```json
{
  "schema_version": 1,
  "mod_id": "guild_bounty_tracker",
  "name": "Guild Bounty Tracker",
  "version": "1.0.0",
  "abi_version": "0.3",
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

  -- RPG domains are parked for launch, so this is nil on today's builds.
  -- Check before use instead of listing the domain in required_domains.
  -- (This is the parked world domain, not `fablex.world`, the in-game clock.)
  local world_domain = fablex.domains.world
  if not world_domain then
    fablex.log.warn("World domain unavailable on this game build; skipping quest hooks.")
    return
  end
  world_domain.on_quest_stage(function(ev)
    fablex.log.info(ev.quest_id .. " reached stage " .. tostring(ev.new_stage))
  end)
end

-- Inter-mod event bus (emits nested inside handlers are capped at 16 levels)
fablex.events.on("bounty:claimed", function(payload)
  local total = (fablex.cosave.get("bounties_completed") or 0) + 1
  fablex.cosave.set("bounties_completed", total)
  fablex.events.emit("economy:grant_reward", {
    amount = (payload.base_gold or 100) + bonus_gold,
    source = "guild_bounty_tracker",
  })
end)
```

Add `bounty_bonus = 50` to `config.defaults.toml` so players can change it in the settings menu.

## Sandbox Guarantees & Hot-Reload

- **Stripped Unsafe Globals:** `io`, `os`, `debug`, `package.loadlib`, `dofile`, and `loadfile` are stripped; `require` is confined strictly to the mod's own `scripts/` directory.
- **Deterministic Quotas (`FX-E401` / `FX-E402`):** Runtime/syntax errors emit `FX-E401` with file/line tracebacks; exceeding `max_memory_bytes` or `max_instructions_per_call` aborts cleanly with `FX-E402`. Pattern matching in `string.find`/`match`/`gmatch`/`gsub` counts toward the instruction budget too, so a catastrophic backtracking pattern is stopped like any runaway loop. In both cases, **only the offending mod is quarantined** (its callbacks are detached)—healthy mods and Fable continue running.
- **Atomic Hot-Reload:** with `[dev] hot_reload = true` in `_config/fablex.toml` (or `fablex run --watch` outside the game), saving a file under `scripts/`, the mod's `config.defaults.toml` or its `_config/<mod_id>.toml` reloads that mod. The new scripts are syntax-checked first: if one has an error, the file and line are reported and the **previous version keeps running**. Otherwise the old VM's callbacks are detached and a fresh VM boots with zero leaked closures, then receives `on_init`, `on_world_pre_init` and `on_world_ready` again (only those the game has reached) and finally `on_reload()` if you define it.

## Keep frames smooth

Lua runs on the **frame thread** (do not rely on which OS thread that is: today ticks are driven by `Present`, and may move to a `game.update` hook once verified in game). Every millisecond your mod spends in a frame is a millisecond the game cannot spend on that frame, so FableExt keeps per-frame Lua cheap:

| Limit | Default | What happens when it is hit |
| :--- | :--- | :--- |
| `lua_limits.max_instructions_per_tick` | 100,000 instructions (roughly 0.3 to 1 ms) | Your work for that frame (`on_tick`, timers, tasks, `tick` hooks) is stopped and `FX-W410` is logged. `pcall` cannot catch it. Three overruns within about 10 seconds quarantine the mod (`FX-E402`). |
| `lua.frame_budget_ms` (player setting) | 2 ms shared by all Lua mods | Mods that have not run yet this frame run next frame instead. Their `on_tick` then gets the combined `dt`, so timers and game time stay correct. |
| `lua.slow_mod_ms` (player setting) | 1 ms average | `FX-W411`, then the mod runs every 2nd, 4th, then 8th frame until it is fast again. |

Boot-time code (top-level script, `on_init`, console commands) still gets the larger `max_instructions_per_call` limit.

**Spread heavy work across frames.** Instead of a big loop in `on_tick`, run it as a task and yield every so often:

```lua
fablex.task(function()
  local npcs = build_npc_list()           -- thousands of entries
  for i, npc in ipairs(npcs) do
    refresh_outfit(npc)
    if i % 50 == 0 then fablex.yield() end -- continue next frame
  end
end)
```

**Run things less often.** Most mods do not need to run every frame:

```lua
fablex.every(0.5, function() update_hud_counters() end)  -- twice a second
local id = fablex.after(10, function() fablex.log.info("10 s of game time later") end)
fablex.cancel(id)                                           -- changed our mind
fablex.task(function()
  fablex.wait(3)                                            -- pause this task for 3 s
  fablex.log.info("done waiting")
end)
```

- Nothing you schedule runs in the frame you scheduled it in; the earliest is the next frame.
- A repeating timer that falls behind (a long frame, or your mod was throttled) fires once, not in a burst.
- `fablex.wait` and `fablex.yield` only work inside `fablex.task`.
- Each mod can have up to 10,000 pending timers and tasks.
- An error inside a timer or task quarantines the mod, like any other callback (`FX-E401`).

**Measure.** Type `perf` in the console to see each mod's average, last and peak milliseconds per frame, how often it ran late, and whether it is throttled.

For a worked example using the gameplay API, see [Write a cheat mod](/cookbook/write-a-cheat-mod/).
