local HERO, call, must = world.HERO, world.call, world.must
local SKELETON, WRAITH, MINI_BOSS = 1, 3, 4
local BEFOWL = 7

local function chicken()
  local enemy = must("combat.spawn", SKELETON, 100)
  must("magic.equip", 1, BEFOWL)
  must("magic.cast", 1, enemy, 0)
  bench.expect(call("magic.chicken", enemy) == 1, "the enemy is no chicken")
  return enemy
end

world.check("enemies.same_without_limbs", function()
  local enemy = must("combat.spawn", SKELETON, 100)
  local hits = world.watch("combat.on_damage")
  for _ = 1, call("combat.limbs", enemy) do
    must("combat.sever_limb", enemy)
    must("combat.attack", HERO, enemy)
    bench.expect(call("combat.alive", enemy) == 1, "the enemy is gone after losing a limb")
  end
  for _, hit in ipairs(hits) do
    bench.expect(hit[2] == enemy, "the enemy has another ID after losing a limb")
  end
end)

world.check("enemies.one_owner_per_body", function()
  local first, second = must("combat.spawn", WRAITH, 50), must("combat.spawn", WRAITH, 50)
  local body, other = must("combat.spawn", SKELETON, 50), must("combat.spawn", SKELETON, 50)
  must("combat.possess", first, body)
  call("combat.possess", second, body)
  bench.expect(call("combat.possessed_by", body) == first, "a second Wraith took a taken body")
  must("combat.possess", first, other)
  bench.expect(call("combat.possessed_by", body) == 0, "one Wraith owns two bodies")
  must("combat.finisher", first)
  bench.expect(call("combat.possessed_by", other) == 0, "a dead Wraith still owns a body")
end)

world.check("enemies.boss_phases", function()
  local boss = must("combat.spawn", MINI_BOSS, 90)
  local phases = { call("combat.phase", boss) }
  while call("combat.alive", boss) == 1 do
    local phase = call("combat.phase", boss)
    if phase ~= phases[#phases] then table.insert(phases, phase) end
    must("combat.attack", HERO, boss)
  end
  bench.expect(world.equal(phases, { 1, 2, 3 }), "the phases did not come once each, in order")
end)

world.check("enemies.chicken_and_back", function()
  local enemy = chicken()
  world.wait(function() return call("magic.chicken", enemy) == 0 end, "it stays a chicken")
  bench.expect(call("combat.alive", enemy) == 1, "the enemy did not come back")
  bench.expect(call("combat.health", enemy) == 100, "the enemy came back with other health")
end)

world.check("enemies.chicken_that_dies", function()
  local enemy = chicken()
  local deaths = world.watch("combat.on_death")
  must("combat.finisher", enemy)
  bench.expect(#deaths == 1 and deaths[1][1] == enemy, "a dead chicken did not give one death")
  bench.expect(call("magic.chicken", enemy) == 0, "the spell is still on a dead enemy")
  bench.frames(70) -- longer than the spell lasts
  bench.expect(call("combat.alive", enemy) == 0, "the enemy came back when the spell wore off")
end)
