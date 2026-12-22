local HERO, call, must = world.HERO, world.call, world.must
local SKELETON = 1
local EASY, HARD = 1, 3
local SKILL = 7

world.check("progress.experience_once", function()
  local gained = world.watch("progress.on_experience")
  for i, difficulty in ipairs({ EASY, HARD }) do
    must("progress.set_difficulty", difficulty)
    local before = call("progress.experience")
    must("combat.finisher", must("combat.spawn", SKELETON, 50))
    bench.expect(#gained == i, "a kill did not give experience exactly once")
    bench.expect(
      call("progress.experience") == before + gained[i][1],
      "experience and the event disagree"
    )
  end
end)

world.check("progress.skill_costs_a_point", function()
  for _ = 1, 20 do
    if call("progress.points") > 0 then break end
    must("combat.finisher", must("combat.spawn", SKELETON, 50))
  end
  local points = call("progress.points")
  bench.expect(points > 0, "kills gave no skill point")
  must("progress.learn", SKILL)
  bench.expect(call("progress.has_skill", SKILL) == 1, "the learned skill is not active")
  bench.expect(call("progress.points") == points - 1, "the skill did not cost one point")
  bench.expect(call("progress.learn", SKILL) == 0, "a skill can be learned twice")
end)

world.check("progress.weapon_survives_reload", function()
  local level, gold = call("progress.weapon_level"), call("hero.gold")
  must("progress.upgrade_weapon")
  bench.expect(call("progress.weapon_level") == level + 1, "the weapon did not go up one level")
  local paid = call("hero.gold")
  bench.expect(paid < gold, "the upgrade was free")
  world.reload()
  bench.expect(call("progress.weapon_level") == level + 1, "a reload took the upgrade away")
  bench.expect(call("hero.gold") == paid, "a reload changed the gold")
end)
