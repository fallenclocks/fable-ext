-- Muscle Morph: the hero grows more muscular as strength rises, smoothly, like the classic
-- Fable games. Quick check in the mock game:  fablex run examples/lua-muscle-morph
--
-- character/morphs.json declares the channel. A body mesh with a shape key of the same name
-- (made in Blender) is what changes in game; any other mod can add to the same channel.

local CHANNEL = "lua-muscle-morph:muscle"
local FULL_STRENGTH = 100 -- strength at which the body is fully muscular
local SECONDS = 1 -- how long each change takes (a real mod would use 30 or more)

fablex.log.info("Muscle Morph loaded")

local function muscle_for(strength)
  return math.max(0, math.min(1, strength / FULL_STRENGTH))
end

local last_target

-- Look at the stat and, when it moved, start a smooth change toward the new shape. The value
-- is kept in this mod's per-actor save data, so a loaded save shows the right body at once.
local function update()
  local player = fablex.actors.player()
  if not player or not fablex.stats.is_available() then
    return
  end
  local target = muscle_for(fablex.stats.get("fable:strength"))
  if last_target and math.abs(target - last_target) < 0.01 then
    return
  end
  last_target = target
  local status, err = fablex.morphs.set(player, CHANNEL, target, { over = SECONDS })
  if status == nil then
    fablex.log.warn(err)
    return
  end
  fablex.log.info(("Muscle heading to %.2f over %d s (%s)"):format(target, SECONDS, status))
end

function on_world_ready()
  -- Pick up where the save left off.
  local player = fablex.actors.player()
  if player then
    last_target = fablex.morphs.get(player, CHANNEL)
  end
  update()
  fablex.every(0.25, update)

  -- Demo only: train a little so the mock game shows a change. A real mod would just watch.
  if fablex.stats.is_available() then
    fablex.after(0.25, function()
      fablex.stats.set("fable:strength", fablex.stats.get("fable:strength") + 60)
      fablex.log.info("Trained: strength is now " .. fablex.stats.get("fable:strength"))
    end)
    fablex.after(1.5, function()
      local p = fablex.actors.player()
      if p then
        fablex.log.info(("Muscle on screen: %.2f"):format(fablex.morphs.value(p, CHANNEL)))
      end
    end)
  end
end
