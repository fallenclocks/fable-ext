---
title: "Write a cheat mod"
description: Build a Tier 2 Lua cheat mod with the gameplay API (player, inventory, stats), a settings description for a toggle and a multiplier, console testing, and safe failure handling.
---

This recipe builds a small Tier 2 Lua mod, `friendly_hero`, that can give the player god mode and scale the damage they deal. It uses the launch gameplay API (`fablex.player`, `fablex.inventory`, `fablex.stats`) and ships a settings description so a future in-game menu can show a toggle and a slider.

:::caution[Item and stat IDs are placeholders]
The ID tables behind `fablex.inventory` and `fablex.stats` are **placeholders** until the real game build has been mapped. Names such as `fable:gold`, `fable:health_potion` or `fable:strength` are generic stand-ins that exist so scripts and tests have something to refer to. A name only survives if the real game has a matching concept; others will be dropped and raise an unknown-ID error. Do not hard-code an ID and assume it exists. Ask the running build what it knows with `fablex.inventory.known_items()` and `fablex.stats.known_stats()`.

Today the real game bridge reports **unavailable**: `is_available()` returns `false` on every real build and every other gameplay call raises an error. The API is documented here so you can write and test mods now (the console and the test bridge exercise it); it does nothing in the live game until the engine functions are mapped.
:::

## 1. Scaffold the mod

```bash
fablex new friendly_hero --tier script
```

This creates `manifest.json`, `config.defaults.toml`, `scripts/init.lua` and `.luarc.json`. See [Scaffolding with fablex new](/getting-started/scaffolding/).

## 2. Manifest

The gameplay API is not an RPG domain, so no `required_domains` entry is needed.

```json
{
  "schema_version": 1,
  "mod_id": "friendly_hero",
  "name": "Friendly Hero",
  "version": "0.1.0",
  "abi_version": "1.0",
  "description": "God mode toggle and a damage multiplier.",
  "tiers": {
    "scripts": ["scripts/init.lua"]
  },
  "lua_limits": {
    "max_memory_bytes": 16777216,
    "max_instructions_per_call": 1000000
  }
}
```

## 3. Defaults and settings description

`config.defaults.toml` holds the values your script reads:

```toml
[cheats]
god_mode = false
damage_multiplier = 1.0
```

`config.ui.toml` describes how a settings menu should present those keys. Every `key` must exist in `config.defaults.toml` with a matching type, and bounds must agree (otherwise `fablex check` reports [`FX-E113` or `FX-E114`](/reference/error-codes/)). See [Settings description schema](/reference/settings-schema/) for every field.

```toml
schema_version = 1
title = "Friendly Hero"

[[pages]]
id = "cheats"
label = "Cheats"

[[pages.sections]]
id = "combat"
label = "Combat"

[[pages.sections.settings]]
type = "bool"
key = "cheats.god_mode"
label = "God mode"
tooltip = "Ignore incoming damage."

[[pages.sections.settings]]
type = "float"
key = "cheats.damage_multiplier"
label = "Damage multiplier"
tooltip = "1.0 is normal damage."
min = 0.0
max = 10.0
step = 0.25
```

:::note
The in-game settings menu is not built yet; it may ship later as a follow-up mod. Until then `config.ui.toml` is validated by `fablex check` but nothing renders it. Players change values by editing `FableExtMods/_config/friendly_hero.toml`. Also, `fablex.config.set` does not yet validate against `config.ui.toml`, so check ranges in your script (the gameplay API validates its own arguments in any case).
:::

## 4. The script

Always guard gameplay calls with `is_available()`. The three tables exist on every build, but on an unmapped build their functions raise errors.

```lua
---@type FablexApi
local fablex = fablex

local function apply_cheats()
  if not fablex.player.is_available() then
    fablex.log.warn("Gameplay functions are not mapped for this game build; cheats disabled.")
    return
  end

  -- fablex.config.get looks up top-level keys only, so read the [cheats] table
  -- and pick fields from it. Dotted keys such as "cheats.god_mode" are not supported.
  local cheats = fablex.config.get("cheats") or {}
  local god = cheats.god_mode == true
  local mult = cheats.damage_multiplier or 1.0

  fablex.player.set_god_mode(god)
  fablex.player.set_damage_multiplier(mult)  -- 0 to 1000, 1 is normal

  fablex.log.info(string.format("god_mode=%s damage x%.2f", tostring(god), mult))
end

function on_world_ready()
  apply_cheats()
end

-- Re-apply when the player edits settings and the config is reloaded.
fablex.events.on("friendly_hero:reapply", function()
  fablex.config.reload()
  apply_cheats()
end)
```

### Items and stats

Resolve IDs at runtime instead of assuming them:

```lua
local function has(list, id)
  for _, v in ipairs(list) do
    if v == id then return true end
  end
  return false
end

local function grant_starter_kit()
  if not fablex.inventory.is_available() then return end

  local want = "fable:health_potion"          -- placeholder name
  if has(fablex.inventory.known_items(), want) then
    local total = fablex.inventory.add_item(want, 5)   -- count 1 to 9999, default 1
    fablex.log.info("potions now: " .. total)
  else
    fablex.log.warn(want .. " is not known on this build; skipping")
  end
end
```

The calls available today:

| Table | Functions |
| :--- | :--- |
| `fablex.player` | `is_available`, `get_health`, `set_health`, `get_max_health`, `set_max_health`, `get_damage_multiplier`, `set_damage_multiplier`, `get_god_mode`, `set_god_mode` |
| `fablex.inventory` | `is_available`, `add_item`, `remove_item`, `get_count`, `known_items` |
| `fablex.stats` | `is_available`, `get`, `set`, `known_stats` |

Items and stats are named by `<namespace>:<name>` strings (lowercase letters, digits, `_`, `-`; names also allow `.` and `/`; at most 128 bytes). Base-game content uses the `fable` namespace. Arguments are validated before the game is touched: health 0 to 1e9, max health above 0 up to 1e9, damage multiplier 0 to 1000, item count 1 to 9999 per call, stat values within plus or minus 1e9. Invalid arguments raise a Lua error naming the function.

## 5. Test in the console

The console core runs your Lua in a sandboxed VM and has `mods`, `run` and `lua` commands; see [Console commands](/reference/console/). The in-game console window is coming; the console core is built and tested, but the overlay that shows it is not wired up yet. Until then you can drive the same commands from tests that embed the script host.

```text
> mods
friendly_hero  active
quarantined: none
> run friendly_hero fablex.player.is_available()
false
> fablex.inventory.known_items()
```

On a bridge with no gameplay support, the last line raises `fablex.inventory.known_items: unavailable: gameplay functions are not mapped for this game build yet (check fablex.inventory.is_available() first)`. That message is your cue to add the guard.

## 6. What happens when something goes wrong

Each mod runs in its own VM. If any callback raises a Lua error or exceeds `lua_limits`, the host emits a structured diagnostic (`FX-E401` for errors, `FX-E402` for quota trips), detaches all of that mod's callbacks, and marks the mod **quarantined**. Other mods and the game keep running. `mods` in the console shows `quarantined`, and hot-reloading a fixed script boots a fresh VM.

A cheat mod should therefore never rely on a bare call succeeding: guard with `is_available()`, check `known_items()` before using a name, and wrap optional work in `pcall` if you want the rest of the callback to continue.

```lua
local ok, err = pcall(fablex.stats.set, "fable:renown", 100)
if not ok then fablex.log.warn("could not set renown: " .. tostring(err)) end
```

## 7. Validate and package

```bash
fablex check ./FableExtMods --strict
```

Then follow [MO2 & Nexus Packaging](/getting-started/mo2-and-nexus/). Cheat mods are a normal Nexus category; describe clearly what your mod changes.
