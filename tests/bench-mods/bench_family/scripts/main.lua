-- Records only: who is married to whom, who lives where. Nothing else is tested.
local call, must = world.call, world.must
local DATING, ENGAGED, MARRIED, DIVORCED, WIDOWED = 1, 2, 3, 4, 5
local EMPTY_HOME = 14

local function marry(who)
  for _ = DATING, MARRIED do must("family.next_step", who) end
end

world.check("family.states_are_separate", function()
  local people = world.people()
  local events = world.watch("family.on_relation")
  for step = DATING, MARRIED do
    must("family.next_step", people[1])
    bench.expect(call("family.relation", people[1]) == step, "a step was skipped or missed")
  end
  bench.expect(call("family.next_step", people[1]) == 0, "there is a step after marriage")
  must("family.divorce", people[1])
  bench.expect(call("family.relation", people[1]) == DIVORCED, "a divorce was not recorded")
  marry(people[2])
  must("combat.finisher", people[2])
  bench.expect(call("family.relation", people[2]) == WIDOWED, "a death was not recorded")
  local steps = {}
  for i, event in ipairs(events) do steps[i] = event[3] end
  bench.expect(
    world.equal(steps, { DATING, ENGAGED, MARRIED, DIVORCED, DATING, ENGAGED, MARRIED, WIDOWED }),
    "the events do not match the steps"
  )
end)

world.check("family.child_survives_reload", function()
  local parent = world.people()[2]
  marry(parent)
  local child = must("family.add_child", parent)
  world.reload()
  bench.expect(call("people.is_child", child) == 1, "the child is gone after a reload")
  bench.expect(call("family.parent", child) == parent, "the child has another parent after a reload")
end)

world.check("family.two_marriages", function()
  local town, people = call("area.town"), world.people()
  marry(people[1])
  marry(people[2])
  bench.expect(call("family.relation", people[1]) == MARRIED, "the second marriage ended the first")
  bench.expect(call("family.relation", people[2]) == MARRIED, "the second marriage did not count")
  bench.expect(call("family.spouses", town) == 2, "the town does not count two spouses")
end)

world.check("family.spouse_moves_in", function()
  local spouse = world.people()[2]
  must("property.buy", EMPTY_HOME)
  must("property.live_in", EMPTY_HOME)
  marry(spouse)
  bench.expect(call("people.home", spouse) == EMPTY_HOME, "the spouse did not move in")
  must("family.divorce", spouse)
  bench.expect(call("people.home", spouse) ~= EMPTY_HOME, "the spouse did not move out")
end)
