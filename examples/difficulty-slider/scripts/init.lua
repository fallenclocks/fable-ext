-- Difficulty Slider: changes the damage the player deals and takes.
-- Quick check in the mock game:  fablex run examples/difficulty-slider
-- Tests:                         fablex test examples/difficulty-slider

local PRESETS = {
  easy = { dealt = 1.5, taken = 0.5 },
  normal = { dealt = 1.0, taken = 1.0 },
  hard = { dealt = 1.0, taken = 1.5 },
  brutal = { dealt = 0.75, taken = 2.5 },
}

local dealt, taken = 1.0, 1.0

local function read_settings()
  local preset = fablex.config.get("difficulty.preset", "normal")
  local numbers = PRESETS[preset]
    or {
      dealt = fablex.config.get("difficulty.damage_dealt", 1.0),
      taken = fablex.config.get("difficulty.damage_taken", 1.0),
    }
  dealt, taken = numbers.dealt, numbers.taken
  fablex.log.info(("Difficulty %s: you deal x%.2f and take x%.2f"):format(preset, dealt, taken))
end

read_settings()
fablex.config.on_change("difficulty", read_settings)

-- The game asks this function about every hit, and multiplies the damage by the number it
-- returns. Returning nothing leaves the hit alone. Other mods' numbers are multiplied in too,
-- so two damage mods work together in any load order.
--
-- It can run on another thread of the game, in the middle of a fight. So it only compares and
-- returns: the settings were read above, not here.
fablex.pipeline("combat.damage"):multiply(function(hit)
  if hit.attacker_is_player then return dealt end
  if hit.defender_is_player then return taken end
end)

function on_world_ready()
  if not fablex.has("pipeline.combat.damage") then
    fablex.log.warn("FableExt can't change damage in this game version yet, so nothing is different")
  end
end
