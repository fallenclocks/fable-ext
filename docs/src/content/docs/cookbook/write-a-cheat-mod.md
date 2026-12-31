---
title: "Write a Fable cheat mod"
description: Make a Lua cheat mod for Fable with god mode, a damage slider, a settings page and a menu window, and make it safe when something is missing.
---

You will make `friendly_hero`, a Lua mod that can give the player god mode and change the damage they deal. It has a page in the settings menu (F10) with a checkbox and a slider. If you have not made a Lua mod before, do [Your first Lua mod](/tutorials/first-lua-mod/) first.

For a finished cheat mod with items, gold and stats, look at the [Cheat Menu example](https://github.com/fallenclocks/fable-ext/tree/main/examples/cheat-menu). It uses the same functions as this page.

:::caution[Item and stat IDs are placeholders]
The item and stat IDs behind `fablex.inventory` and `fablex.stats` are **placeholders** until we have mapped the real game. Names such as `fable:gold`, `fable:health_potion` or `fable:strength` are generic stand-ins, so that scripts and tests have something to refer to. A name stays only if the real game has something that matches it. The others will be dropped and raise an unknown-ID error. Don't hard-code an ID and assume it exists. Ask the running build what it knows with `fablex.inventory.known_items()` and `fablex.stats.known_stats()`.

**These functions don't work in the real game yet.** `is_available()` returns `false` there, and every other call stops with an error. They start to work once the ID table says [where to find them](/reference/address-library/#gameplay-recipes) in the game. Until then you can write and test your mod in the mock game, where they all work on made-up values.
:::

## 1. Make the mod

```bash
fablex new friendly_hero --lang lua
```

This creates `manifest.json`, `config.defaults.toml`, `scripts/init.lua`, the editor files (`.luarc.json`, `.fablex/types/`, `.vscode/`) and `AGENTS.md` / `CLAUDE.md` for AI assistants. See [Make a new mod with fablex new](/getting-started/scaffolding/).

## 2. Manifest

```json
{
  "schema_version": 1,
  "mod_id": "friendly_hero",
  "name": "Friendly Hero",
  "version": "0.1.0",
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
With the overlay on, the optional [settings menu](/reference/settings-menu/) (F10) shows this file as a page, and `fablex.config.set` clamps values to the bounds declared here. Players without the overlay can still edit `FableExtMods/_config/friendly_hero.toml`.
:::

## 4. The script

Always guard gameplay calls with `is_available()`. The three tables exist on every build, but on an unmapped build their functions raise errors. A build can also have some functions and not others: `is_available("set_god_mode")` answers for one. Even a mapped function raises an error while no save is loaded.

```lua
---@type FablexApi
local fablex = fablex

local function apply_cheats()
  if not fablex.player.is_available() then
    fablex.log.warn("Gameplay functions are not mapped for this game build; cheats disabled.")
    return
  end

  -- Dotted keys match the `key` fields in config.ui.toml.
  local god = fablex.config.get("cheats.god_mode", false) == true
  local mult = fablex.config.get("cheats.damage_multiplier", 1.0)

  if fablex.player.is_available("set_god_mode") then
    fablex.player.set_god_mode(god)
  end
  if fablex.player.is_available("set_damage_multiplier") then
    fablex.player.set_damage_multiplier(mult)  -- 0 to 1000, 1 is normal
  end

  fablex.log.info(string.format("god_mode=%s damage x%.2f", tostring(god), mult))
end

function on_world_ready()
  apply_cheats()
end

-- Re-apply whenever a cheat setting changes (settings menu, script or config reload).
fablex.config.on_change("cheats", function()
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
| `fablex.world` | `is_available`, `game_time_hours`, `game_day`, `time_of_day`, `on_time_skipped` (the in-game clock) |
| `fablex.ui` | `is_available`, `create_window` (overlay windows) |

Items and stats are named by `<namespace>:<name>` strings (lowercase letters, digits, `_`, `-`; names also allow `.` and `/`; at most 128 bytes). Base-game content uses the `fable` namespace. Arguments are validated before the game is touched: health 0 to 1e9, max health above 0 up to 1e9, damage multiplier 0 to 1000, item count 1 to 9999 per call, stat values within plus or minus 1e9. Invalid arguments raise a Lua error naming the function.

### Damage: dealt or taken

`fablex.player.set_damage_multiplier` only changes the damage the player deals. To change the damage the player takes, or to decide hit by hit, use [`fablex.pipeline("combat.damage")`](/reference/lua/pipeline/). Use one of the two for the damage the player deals, not both.

### When two cheat mods change the same thing

Damage multiplier and god mode are settings that stay on, so FableExt keeps each mod's request separately. The last call doesn't simply win:

- **Damage multiplier:** each mod's multiplier is multiplied together. If two mods each set `2`, the player deals 4x damage, whichever loaded first. The result is capped at 1000. Setting `1` withdraws your mod's share, and `get_damage_multiplier()` returns the combined value.
- **God mode:** it stays on while any mod has it on. `set_god_mode(false)` withdraws only your mod's request.
- **Unload, reload or quarantine:** your mod's share is dropped and the value goes back to what the other mods asked for. A broken cheat mod can't leave the player stuck in god mode.

Health, max health, items and stats work differently. Each call changes the game directly, and the last call wins.

### A cheat menu window

The settings menu (F10) already lists your `config.ui.toml` options. If you want your own menu, with buttons that do something right away, create an overlay window. You describe the widgets once. FableExt draws them every frame and calls your functions on your next tick.

```lua
local win = fablex.ui.create_window{ id = "cheats", title = "Cheats", hotkey = "F7" }

local function refresh()
  local items = fablex.inventory.is_available() and fablex.inventory.known_items() or { "(none)" }
  win:set_widgets{
    { type = "label", id = "status", text = "Day " .. (fablex.world.is_available() and fablex.world.game_day() or "?") },
    { type = "button", label = "Full health", disabled = not fablex.player.is_available(),
      on_click = function()
        fablex.player.set_health(fablex.player.get_max_health())
      end },
    { type = "checkbox", id = "god", label = "God mode",
      on_change = function(on) fablex.player.set_god_mode(on) end },
    { type = "slider", id = "dmg", label = "Damage", min = 0.5, max = 10, value = 1,
      tooltip = "Applied when you let go of the slider",
      on_change = function(v) fablex.player.set_damage_multiplier(v) end },
    { type = "separator" },
    { type = "combo", id = "item", label = "Item", items = items },
    { type = "button", label = "Give item", disabled = not fablex.inventory.is_available(),
      on_click = function() fablex.inventory.add_item(items[win:get("item")], 1) end },
  }
end

-- A script defines on_world_ready once. Add `refresh()` to the on_world_ready you wrote
-- above, so it reads:
--   function on_world_ready()
--     apply_cheats()
--     refresh()
--   end
-- (Defining a second on_world_ready would silently replace the first.)

-- A night's sleep updates the day counter in the label.
fablex.world.on_time_skipped(function()
  win:set("status", "Day " .. fablex.world.game_day())
end)
```

Widgets that keep their `id` keep their value when you call `set_widgets` again, so `refresh()` can run whenever the list changes. `win:get(id)` reads a value and `win:set(id, value)` changes one without calling `on_change`. A field with a wrong name does nothing, and the log says so. With the overlay off, `fablex.ui.is_available()` is false and the window is never drawn, but the calls still work. See [Overlay windows](/reference/overlay-windows/#lua-mod-windows) for every widget field. To press its buttons from a test, see [`fablex test`](/reference/cli/#fablex-test).

### Grey out what doesn't work yet

A game build can have some functions and not others. Ask for each one, and set `disabled` on the widget that needs it. The rest of your menu then keeps working:

```lua
local win = fablex.ui.create_window{ id = "heal", title = "Heal" }
local can_heal = fablex.player.is_available("set_health") and fablex.player.is_available("get_max_health")
win:set_widgets{
  { type = "button", label = "Full heal", disabled = not can_heal,
    tooltip = can_heal and "Back to full health." or "This doesn't work in this version of Fable yet.",
    on_click = function() fablex.player.set_health(fablex.player.get_max_health()) end },
}
```

Only a window can do this. A setting on the F10 page can't be greyed out, and the page has no buttons. Don't list these functions in `requires_ids` either, because one missing ID there turns your whole mod off (`FX-E304`).

### Max health stays in the save

Damage and god mode go back to normal when your mod is gone. Max health may not, because the game keeps the number you set. If you multiply it each time a save loads, it grows with every load. Keep the normal value in [`fablex.cosave`](/reference/lua/cosave/) and always multiply that one. `scripts/cheats.lua` in the Cheat Menu example shows how, including what to do when the player gains a level.

### Gold

Gold is an item, `fable:gold`, so `fablex.inventory` counts and adds it like any other. To give or take gold, `fablex.act.adjust_gold(amount)` is the better choice. It allows up to 999,999 at a time instead of 9,999, takes negative amounts, and returns what happened instead of stopping your script with an error. `fablex.act.spawn_item` does the same for items.

## 5. Test in the console

Turn the overlay on and press the console key in game (the key left of 1 by default; see [Console commands](/reference/console/#opening-the-console)). The console runs Lua in a sandboxed VM and has `mods`, `run` and `lua` commands. Outside the game, `fablex run` drives the same script host against the mock game.

```text
> mods
friendly_hero  active
quarantined: none
> run friendly_hero fablex.player.is_available()
false
> fablex.inventory.known_items()
```

Where the functions are not available, the last line gives the error `fablex.inventory.known_items: unavailable: gameplay functions are not mapped for this game build yet (check fablex.inventory.is_available() first)`. If you see it, add the guard.

## 6. What happens when something goes wrong

Each mod runs on its own. If one of your functions has an error, FableExt logs it (`FX-E401`) and stops that call. Repeated errors suspend the mod for a while (`FX-W430`) and, if they continue, **quarantine** it: none of its functions are called until it is reloaded. Going over `max_memory_bytes` or `max_instructions_per_call` quarantines it at once (`FX-E402`). Other mods and the game keep running. `mods` in the console shows `active`, `suspended` or `quarantined`, and hot-reloading a fixed script boots a fresh VM with a clean record. See [Strikes, suspension and quarantine](/cookbook/tier2-lua-scripting/#strikes-suspension-and-quarantine).

So don't assume that a call will succeed. Guard with `is_available()`, check `known_items()` before using a name, and wrap optional work in `pcall` if you want the rest of the callback to continue.

```lua
local ok, err = pcall(fablex.stats.set, "fable:renown", 100)
if not ok then fablex.log.warn("could not set renown: " .. tostring(err)) end
```

## 7. Validate and package

```bash
fablex check ./FableExtMods --strict
```

Then follow [Publish your mod on Nexus](/getting-started/mo2-and-nexus/). Nexus has a category for cheat mods. In the description, say clearly what your mod changes.
