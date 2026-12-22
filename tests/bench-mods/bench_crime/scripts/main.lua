local call, must = world.call, world.must
local THEFT, ASSAULT = 1, 2
local CRIMINAL = 99

local function criminal(town)
  for i = 0, call("reputation.label_count", town) - 1 do
    if call("reputation.label", town, i) == CRIMINAL then return true end
  end
  return false
end

local function opinions()
  local list = {}
  for i, id in ipairs(world.people()) do list[i] = call("people.opinion", id) end
  return list
end

world.check("crime.guards_come_once", function()
  local town = call("area.town")
  local guards = world.watch("crime.on_guards")
  local first = call("crime.bounty", town)
  must("crime.commit", town, THEFT)
  bench.expect(#guards == 1, "one crime did not call the guards exactly once")
  bench.expect(criminal(town), "the town does not call the hero a criminal")
  local second = call("crime.bounty", town)
  bench.expect(second > first, "a crime added no bounty")
  must("crime.commit", town, ASSAULT)
  bench.expect(#guards == 2, "the second crime did not call the guards exactly once")
  bench.expect(call("crime.bounty", town) > second, "the second crime added no bounty")
end)

world.check("crime.fine_is_paid_once", function()
  local town = call("area.town")
  must("crime.commit", town, THEFT)
  local bounty, gold, minds = call("crime.bounty", town), call("hero.gold"), opinions()
  must("crime.pay", town)
  bench.expect(call("hero.gold") == gold - bounty, "the fine is not the bounty")
  bench.expect(call("crime.bounty", town) == 0, "paying did not clear the bounty")
  bench.expect(not criminal(town), "the town still calls the hero a criminal")
  bench.expect(world.equal(opinions(), minds), "paying changed what people think")
  bench.expect(call("crime.pay", town) == 0, "a fine can be paid twice")
  bench.expect(call("hero.gold") == gold - bounty, "the second fine still cost gold")
end)

world.check("crime.reload_undoes_it", function()
  local town = call("area.town")
  local bounty, gold, minds = call("crime.bounty", town), call("hero.gold"), opinions()
  must("save.save", world.SLOT)
  must("crime.commit", town, ASSAULT)
  must("save.load", world.SLOT)
  bench.expect(call("crime.bounty", town) == bounty, "the bounty survived the reload")
  bench.expect(not criminal(town), "the label survived the reload")
  bench.expect(call("hero.gold") == gold, "the reload changed the gold")
  bench.expect(world.equal(opinions(), minds), "people remember a crime that never happened")
end)
