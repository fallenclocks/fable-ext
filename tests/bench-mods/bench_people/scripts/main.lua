local call, must = world.call, world.must
local OTHER_TOWN = 2
local QUIET_PLACE = 3

world.check("people.same_ids", function()
  local town = call("area.town")
  local before = world.people()
  local function same(when)
    bench.expect(world.equal(world.people(), before), "people have other IDs " .. when)
  end
  must("area.travel", OTHER_TOWN)
  must("area.travel", town)
  same("after leaving and returning")
  world.reload()
  same("after a reload")
  must("clock.advance", 24)
  same("the next day")
end)

world.check("people.old_handles_stop_working", function()
  local town = call("area.town")
  local handle = must("people.at", 0)
  local id = must("people.id", handle)
  must("area.travel", OTHER_TOWN)
  must("area.travel", town)
  bench.expect(call("people.id", handle) == 0, "a handle from before the journey still works")
  bench.expect(call("people.id", call("people.find", id)) == id, "the person cannot be found again")
end)

world.check("people.home_and_work_stay", function()
  local before = {}
  for _, id in ipairs(world.people()) do
    before[id] = { call("people.home", id), call("people.work", id) }
  end
  must("clock.advance", 24)
  world.reload()
  for id, was in pairs(before) do
    bench.expect(call("people.home", id) == was[1], "a person has another home the next day")
    bench.expect(call("people.work", id) == was[2], "a person has another job the next day")
    bench.expect(
      was[2] == 0 or call("business.wage", was[2], id) > 0,
      "a workplace does not know its worker"
    )
  end
end)

world.check("people.dead_stay_dead", function()
  local before = world.people()
  local dead = before[2]
  local home = call("people.home", dead)
  must("combat.finisher", dead)
  must("clock.advance", 5 * 24)
  world.reload()
  local after = world.people()
  bench.expect(call("combat.alive", dead) == 0, "a dead person is alive again")
  bench.expect(not world.has(after, dead), "a new person has a dead person's ID")
  local neighbour
  for _, id in ipairs(after) do
    if call("people.home", id) == home then neighbour = id end
  end
  bench.expect(neighbour, "nobody moved into the empty home")
  bench.expect(not world.has(before, neighbour), "the new neighbour has a known ID")
end)

world.check("people.routine_pauses", function()
  local worker = world.people()[1]
  must("people.pause", worker, 1)
  must("people.move", worker, QUIET_PLACE)
  must("clock.advance", 10)
  bench.expect(call("people.place", worker) == QUIET_PLACE, "a paused person walked away")
  must("people.pause", worker, 0)
  must("clock.advance", 1)
  bench.expect(call("people.place", worker) ~= QUIET_PLACE, "the routine did not start again")
end)
