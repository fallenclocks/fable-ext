local HERO, call, must = world.HERO, world.call, world.must
local SKELETON = 1
local FIREBALL, LIGHTNING, LIFT, HEAL = 1, 2, 4, 8

local function ready(slot)
  world.wait(function() return call("magic.cooldown", slot) == 0 end, "a cooldown never ended")
end

world.check("will.slots_report", function()
  local enemy = must("combat.spawn", SKELETON, 1000)
  local casts = world.watch("magic.on_cast")
  local cooldowns = world.watch("magic.on_cooldown")
  for slot = 1, 4 do must("magic.cast", slot, enemy, 0) end
  for slot = 1, 4 do ready(slot) end
  bench.expect(#casts == 4, "a cast did not give exactly one event")
  for slot = 1, 4 do
    bench.expect(
      casts[slot][1] == slot and casts[slot][2] == call("magic.spell", slot),
      "a cast names the wrong slot or spell"
    )
    local started, ended = 0, 0
    for _, event in ipairs(cooldowns) do
      if event[1] == slot and event[2] == 1 then started = started + 1 end
      if event[1] == slot and event[2] == 0 then ended = ended + 1 end
    end
    bench.expect(started == 1, "a cooldown did not start exactly once")
    bench.expect(ended == 1, "a cooldown did not end exactly once")
  end
end)

world.check("will.charged_differs", function()
  local enemy = must("combat.spawn", SKELETON, 1000)
  must("magic.equip", 1, FIREBALL)
  local damage, cooldown = {}, {}
  for charged = 0, 1 do
    local before = call("combat.health", enemy)
    must("magic.cast", 1, enemy, charged)
    damage[charged] = before - call("combat.health", enemy)
    cooldown[charged] = call("magic.cooldown", 1)
    ready(1)
  end
  bench.expect(damage[1] > damage[0], "a charged cast does no more than a quick one")
  bench.expect(cooldown[1] > cooldown[0], "a charged cast cools down as fast as a quick one")
end)

world.check("will.second_lift_lets_go", function()
  local enemy = must("combat.spawn", SKELETON, 1000)
  must("magic.equip", 1, LIFT)
  local casts = world.watch("magic.on_cast")
  must("magic.cast", 1, enemy, 0)
  bench.expect(call("magic.lifted", enemy) == 1, "the enemy was not lifted")
  call("magic.cast", 1, enemy, 0)
  bench.expect(call("magic.lifted", enemy) == 0, "the second press did not let go")
  bench.expect(#casts == 1, "the second press counts as a new cast")
end)

world.check("will.swap_keeps_cooldown", function()
  local enemy = must("combat.spawn", SKELETON, 1000)
  must("magic.equip", 1, FIREBALL)
  must("magic.cast", 1, enemy, 0)
  must("magic.equip", 1, LIGHTNING)
  bench.expect(call("magic.cooldown", 1) > 0, "swapping the spell ended the cooldown")
  bench.expect(call("magic.cast", 1, enemy, 0) == 0, "the new spell ignores the cooldown")
end)

world.check("will.heal_stops_at_max", function()
  must("magic.equip", 1, HEAL)
  local max = call("combat.max_health", HERO)
  must("combat.set_health", HERO, max - 1)
  must("magic.cast", 1, HERO, 0)
  bench.expect(call("combat.health", HERO) == max, "healing did not stop at max health")
end)
