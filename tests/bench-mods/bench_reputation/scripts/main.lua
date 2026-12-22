local call, must = world.call, world.must
local OTHER_TOWN = 2

local function labels(town)
  local list = {}
  for i = 1, call("reputation.label_count", town) do
    list[i] = call("reputation.label", town, i - 1)
  end
  return list
end

world.check("reputation.deed_stays_in_town", function()
  local town = call("area.town")
  local here, there = call("reputation.score", town), call("reputation.score", OTHER_TOWN)
  local deeds = world.watch("reputation.on_deed")
  must("reputation.deed", world.people()[1], 5)
  bench.expect(#deeds == 1 and deeds[1][1] == town, "a deed did not give exactly one event")
  bench.expect(call("reputation.score", town) == here + 5, "the town did not notice the deed")
  bench.expect(call("reputation.score", OTHER_TOWN) == there, "another town noticed the deed")
end)

world.check("reputation.person_is_not_the_town", function()
  local town = call("area.town")
  local people = world.people()
  local first, second = call("people.opinion", people[1]), call("people.opinion", people[2])
  local before = labels(town)
  must("reputation.deed", people[1], 5)
  bench.expect(call("people.opinion", people[1]) > first, "the person did not notice the deed")
  bench.expect(call("people.opinion", people[2]) == second, "someone else changed their mind")
  bench.expect(world.equal(labels(town), before), "one deed changed the town's labels")
end)

world.check("reputation.six_labels", function()
  local town = call("area.town")
  local changes = world.watch("reputation.on_label")
  for label = 1, 6 do must("reputation.add_label", town, label) end
  local oldest = labels(town)[1]
  must("reputation.add_label", town, 7)
  bench.expect(#labels(town) == 6, "a seventh label did not keep to the limit of six")
  bench.expect(not world.has(labels(town), oldest), "the oldest label is still there")
  bench.expect(world.has(labels(town), 7), "the new label is missing")
  bench.expect(changes[7][2] == oldest and changes[7][3] == 7, "the event names other labels")
end)

world.check("reputation.crier_replaces_one", function()
  local town = call("area.town")
  must("reputation.add_label", town, 1)
  must("reputation.add_label", town, 2)
  local gold = call("hero.gold")
  must("reputation.town_crier", town, 1, 3)
  local price = gold - call("hero.gold")
  bench.expect(world.equal(labels(town), { 3, 2 }), "the Town Crier did not replace one label")
  bench.expect(price > 0, "the Town Crier worked for free")
  bench.expect(call("reputation.town_crier", town, 1, 4) == 0, "a label that is gone was replaced")
  bench.expect(call("hero.gold") == gold - price, "a refused change still cost gold")
end)
