-- What the cheats do in the game. The window is in init.lua.

local cheats = {}

cheats.GOLD = "fable:gold" -- a placeholder ID until Fable is mapped
cheats.MAX_MULTIPLIER = 10

-- Which cheats work in this version of the game. A build can have some and not others, so this
-- asks for each function on its own.
function cheats.available()
  local player, inventory, stats = fablex.player, fablex.inventory, fablex.stats
  -- Gold counts as an item, so a build can have gold and no other item.
  local has_gold, has_items = false, false
  if inventory.is_available() then
    for _, id in ipairs(inventory.known_items()) do
      if id == cheats.GOLD then
        has_gold = true
      else
        has_items = true
      end
      if has_gold and has_items then
        break
      end
    end
  end
  return {
    god_mode = player.is_available("set_god_mode"),
    heal = player.is_available("set_health") and player.is_available("get_max_health"),
    damage = player.is_available("set_damage_multiplier"),
    max_health = player.is_available("set_max_health") and player.is_available("get_max_health"),
    items = has_items and inventory.is_available("add_item"),
    gold = has_gold and fablex.has("actuator.adjust_gold"),
    see_gold = has_gold and inventory.is_available("get_count"),
    stats = stats.is_available(), -- choosing one from the list
    see_stats = stats.is_available("get"),
    set_stats = stats.is_available("set"),
  }
end

-- A multiplier from the settings, kept between 1 and 10 even if the file was edited by hand.
function cheats.multiplier(name)
  local value = fablex.config.get("cheats." .. name, 1)
  if type(value) ~= "number" or value ~= value then
    return 1
  end
  return math.max(1, math.min(cheats.MAX_MULTIPLIER, value))
end

function cheats.god_mode_wanted()
  return fablex.config.get("cheats.god_mode", false) == true
end

-- FableExt keeps these two for each mod and undoes them when the mod is gone. They are only
-- touched once the player has asked for something, so other cheat mods are left alone.
local god_mode_used, damage_used = false, false

function cheats.apply_god_mode()
  local on = cheats.god_mode_wanted()
  if on or god_mode_used then
    fablex.player.set_god_mode(on)
    god_mode_used = true
  end
end

function cheats.apply_damage()
  local multiplier = cheats.multiplier("damage_multiplier")
  if multiplier ~= 1 or damage_used then
    fablex.player.set_damage_multiplier(multiplier)
    damage_used = true
  end
end

-- Max health is different: the game keeps the new number, maybe in the save itself. So we store
-- the normal value (`base`) and the one we set (`applied`) with the save. Without that, each
-- load would multiply it again, and turning the cheat off could not bring it back.
local function read_max_health()
  local current = fablex.player.get_max_health()
  local ours = fablex.cosave.get("max_health")
  if not ours then
    return current, current
  end
  if current >= ours.applied - 0.5 then
    -- Still ours. Anything on top is health the player earned since, such as a level.
    return ours.base + (current - ours.applied), current
  end
  -- Lower than we left it: the game worked the number out again.
  return current, current
end

function cheats.apply_max_health()
  local multiplier = cheats.multiplier("max_health_multiplier")
  if multiplier == 1 and not fablex.cosave.get("max_health") then
    return
  end
  local base = read_max_health()
  fablex.player.set_max_health(base * multiplier)
  if multiplier == 1 then
    fablex.cosave.delete("max_health")
  else
    -- Read it back, because the game may round the number or have a highest value.
    fablex.cosave.set("max_health", { base = base, applied = fablex.player.get_max_health() })
  end
end

-- Before a save: note what the player earned since we last set it. Changes nothing in the game.
function cheats.remember_max_health()
  if fablex.cosave.get("max_health") then
    local base, current = read_max_health()
    fablex.cosave.set("max_health", { base = base, applied = current })
  end
end

function cheats.heal()
  fablex.player.set_health(fablex.player.get_max_health())
end

-- Gives gold, or takes it with a negative amount. Never takes more than the player has.
function cheats.change_gold(amount)
  if amount < 0 and fablex.inventory.is_available("get_count") then
    amount = math.max(amount, -fablex.inventory.get_count(cheats.GOLD))
    if amount == 0 then
      return
    end
  end
  local outcome = fablex.act.adjust_gold(amount, "cheat-menu:gold")
  if outcome.status ~= "accepted" then
    error(outcome.detail or outcome.status)
  end
end

-- "fable:health_potion" becomes "Health potion". Things from other mods keep the mod's name.
function cheats.title(id)
  local owner, name = id:match("^([^:]+):(.+)$")
  if not name then
    return id
  end
  name = name:gsub("[_./-]+", " "):gsub("^%l", string.upper)
  return owner == "fable" and name or name .. " (" .. owner .. ")"
end

return cheats
