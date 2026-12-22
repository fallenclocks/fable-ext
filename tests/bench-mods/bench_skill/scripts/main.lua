local HERO, call, must = world.HERO, world.call, world.must
local SKELETON, ARMOURED = 1, 2
local BODY, HEAD = 1, 4

world.check("skill.arrow_names_the_part", function()
  local enemy = must("combat.spawn", SKELETON, 1000)
  local hits = world.watch("combat.on_damage")
  for part = BODY, HEAD do must("combat.shoot", enemy, part) end
  bench.expect(#hits == 4, "an arrow did not give exactly one damage event")
  for part = BODY, HEAD do
    bench.expect(hits[part][4] == part, "a hit names the wrong body part")
  end
end)

world.check("skill.armour_stops_arrows", function()
  local enemy = must("combat.spawn", ARMOURED, 1000)
  must("combat.set_damage_percent", 300)
  call("combat.shoot", enemy, BODY)
  bench.expect(call("combat.health", enemy) == 1000, "more damage let an arrow through armour")
  must("combat.attack", HERO, enemy)
  bench.expect(call("combat.health", enemy) < 1000, "a sword did nothing either")
end)

world.check("skill.weak_spot_counts_once", function()
  local enemy = must("combat.spawn", SKELETON, 1000)
  local body, head = {}, {}
  for i, percent in ipairs({ 100, 200 }) do
    must("combat.set_damage_percent", percent)
    body[i] = must("combat.shoot", enemy, BODY)
    head[i] = must("combat.shoot", enemy, HEAD)
    bench.expect(head[i] > body[i], "a hit on the weak spot does no extra damage")
  end
  -- The bonus must not grow with the damage setting.
  bench.expect(head[1] * body[2] == head[2] * body[1], "the bonus and the damage setting mix")
end)
