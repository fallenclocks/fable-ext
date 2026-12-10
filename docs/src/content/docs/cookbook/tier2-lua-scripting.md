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
  "abi_version": "0.1",
  "required_domains": {
    "economy": ">=0.1, <0.2",
    "world": ">=0.1, <0.2"
  },
  "tiers": {
    "scripts": ["scripts/main.lua"]
  },
  "lua_limits": {
    "max_memory_bytes": 16777216,
    "max_instructions_per_call": 1000000
  }
}
```

Then write `scripts/main.lua`:

```lua
---@type FablexApi
local fablex = require("fablex")

local cfg = fablex.config.load()
local bonus_gold = cfg.bounty_bonus or 50

fablex.on_world_ready(function()
  local world = fablex.domains.world()
  if not world then
    fablex.log.warn("World domain unavailable on this game build; skipping quest hooks.")
    return
  end

  local count = fablex.cosave.get("bounties_completed") or 0
  fablex.log.info("Loaded bounty counter: " .. tostring(count))
end)

-- Inter-mod typed event bus (serialization depth cap: 16)
fablex.events.on("bounty:claimed", function(payload)
  local total = (fablex.cosave.get("bounties_completed") or 0) + 1
  fablex.cosave.set("bounties_completed", total)
  fablex.events.emit("economy:grant_reward", {
    amount = (payload.base_gold or 100) + bonus_gold,
    source = "guild_bounty_tracker",
  })
end)
```

## Sandbox Guarantees & Hot-Reload

- **Stripped Unsafe Globals:** `io`, `os`, `debug`, `package.loadlib`, `dofile`, and `loadfile` are stripped; `require` is confined strictly to the mod's own `scripts/` directory.
- **Deterministic Quotas (`FX-E401` / `FX-E402`):** Runtime/syntax errors emit `FX-E401` with file/line tracebacks; exceeding `max_memory_bytes` or `max_instructions_per_call` aborts cleanly with `FX-E402`. Pattern matching in `string.find`/`match`/`gmatch`/`gsub` counts toward the instruction budget too, so a catastrophic backtracking pattern is stopped like any runaway loop. In both cases, **only the offending mod is quarantined** (its callbacks are detached)—healthy mods and Fable continue running.
- **Atomic Hot-Reload:** `fablex-stage` runs a USVFS-safe `PollWatcher` (250–500ms) over `real_path` directories. Saving `scripts/*.lua` detaches the mod's callbacks from `ArcSwap` multiplexers, drops the old Lua VM cleanly, and boots a fresh VM with zero leaked closures.

For a worked example using the gameplay API, see [Write a cheat mod](/cookbook/write-a-cheat-mod/).
