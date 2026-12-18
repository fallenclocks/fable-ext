-- Hero Boost: the finished mod from the "Your first Lua mod" tutorial.
-- Quick check in the mock game:  fablex run examples/first-lua-mod

-- 1. Read settings (config.defaults.toml, overridden by the player's _config file).
local god_mode = fablex.config.get("god_mode", false)
local damage_multiplier = fablex.config.get("damage_multiplier", 1.0)
local potions = fablex.config.get("potions", 0)

fablex.log.info("Hero Boost loaded")

-- 2. Change the hero once the world is ready (and again after a hot reload).
function on_world_ready()
  -- Gameplay functions exist only once FableExt has mapped them for the running
  -- game build, so check first instead of failing.
  if not fablex.player.is_available() then
    fablex.log.warn("Gameplay functions are not mapped for this game build yet")
    return
  end

  fablex.player.set_god_mode(god_mode)
  fablex.player.set_damage_multiplier(damage_multiplier)
  if potions > 0 then
    local total = fablex.inventory.add_item("fable:health_potion", potions)
    fablex.log.info(("Gave %d health potions (now %d)"):format(potions, total))
  end
  fablex.log.info(("God mode %s, damage x%.1f"):format(god_mode and "on" or "off", damage_multiplier))
end

-- 3. Top the hero up every 5 seconds of game time, in case god mode is off.
fablex.every(5, function()
  if fablex.player.is_available() and not god_mode then
    fablex.player.set_health(fablex.player.get_max_health())
  end
end)
