local HERO, call, must = world.HERO, world.call, world.must
local SKELETON = 1

world.check("strength.one_event_per_hit", function()
  local enemy = must("combat.spawn", SKELETON, 100)
  local hits = world.watch("combat.on_damage")
  must("combat.attack", HERO, enemy)
  bench.expect(#hits == 1, "one hit did not give exactly one damage event")
  bench.expect(hits[1][1] == HERO and hits[1][2] == enemy, "the event names the wrong fighters")
  bench.expect(call("combat.health", enemy) == 100 - hits[1][3], "health and the event disagree")
end)

world.check("strength.charged_hits_each_once", function()
  local enemies = {}
  for i = 1, 3 do enemies[i] = must("combat.spawn", SKELETON, 100) end
  local hits = world.watch("combat.on_damage")
  must("combat.charged_attack")
  local seen = {}
  for _, hit in ipairs(hits) do seen[hit[2]] = (seen[hit[2]] or 0) + 1 end
  for _, enemy in ipairs(enemies) do
    bench.expect(seen[enemy] == 1, "an enemy in reach did not get exactly one damage event")
  end
end)

world.check("strength.parry_and_dodge", function()
  local enemy = must("combat.spawn", SKELETON, 100)
  local hits = world.watch("combat.on_damage")
  local health = call("combat.health", HERO)
  for _, move in ipairs({ 1, 2 }) do
    must("combat.defend", move)
    call("combat.attack", enemy, HERO)
    bench.expect(#hits == 0, "a parried or dodged hit gave a damage event")
    bench.expect(call("combat.health", HERO) == health, "a parried or dodged hit took health")
  end
  must("combat.attack", enemy, HERO)
  bench.expect(#hits == 1, "the next hit gave no damage event")
end)

world.check("strength.finisher_is_one_death", function()
  local enemy = must("combat.spawn", SKELETON, 100)
  local deaths = world.watch("combat.on_death")
  must("combat.finisher", enemy)
  bench.expect(call("combat.alive", enemy) == 0, "the enemy survived a finisher")
  bench.expect(#deaths == 1 and deaths[1][1] == enemy, "a finisher did not give exactly one death")
end)

world.check("strength.god_mode_stops_hits", function()
  local enemy = must("combat.spawn", SKELETON, 100)
  local health = call("combat.health", HERO)
  must("combat.set_god_mode", 1)
  call("combat.attack", enemy, HERO)
  bench.expect(call("combat.health", HERO) == health, "a hit took health in god mode")
  must("combat.set_god_mode", 0)
  must("combat.attack", enemy, HERO)
  bench.expect(call("combat.health", HERO) < health, "god mode did not turn off")
end)
