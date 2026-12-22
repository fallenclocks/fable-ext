local call, must = world.call, world.must

-- The business where someone works already, bought by the hero, and people without work.
local function buy()
  local free, business, worker = {}, nil, nil
  for _, id in ipairs(world.people()) do
    local work = call("people.work", id)
    if work == 0 then
      table.insert(free, id)
    else
      business, worker = work, id
    end
  end
  must("business.buy", business)
  return business, worker, free
end

local function profit(business)
  local before = call("business.chest", business)
  must("clock.advance", 24)
  return call("business.chest", business) - before
end

world.check("business.hire_and_fire", function()
  local business, _, free = buy()
  local staff = call("business.staff", business)
  local events = world.watch("business.on_staff")
  must("business.hire", business, free[1], 15)
  bench.expect(call("business.staff", business) == staff + 1, "hiring did not add one person")
  bench.expect(call("people.work", free[1]) == business, "the person does not know the new job")
  must("business.set_wage", business, free[1], 18)
  bench.expect(call("business.wage", business, free[1]) == 18, "the wage did not change")
  must("business.set_price", business, 11)
  bench.expect(call("business.price", business) == 11, "the price did not change")
  must("business.fire", business, free[1])
  bench.expect(call("business.staff", business) == staff, "firing did not remove one person")
  bench.expect(call("people.work", free[1]) == 0, "the person still has the job")
  bench.expect(
    #events == 2 and events[1][3] == 1 and events[2][3] == 0,
    "hiring and firing did not give one event each"
  )
end)

world.check("business.staff_bonus_once", function()
  local business, _, free = buy()
  local WAGE = 5
  local none = profit(business)
  must("business.hire", business, free[1], WAGE)
  local one = profit(business)
  must("business.hire", business, free[2], WAGE)
  local two = profit(business)
  bench.expect(one + WAGE > none, "a worker brings nothing")
  bench.expect(two - one == one - none, "the second worker's bonus counts more than once")
end)

world.check("business.chest_is_income_less_wages", function()
  local business, worker = buy()
  local before = profit(business)
  must("business.set_wage", business, worker, call("business.wage", business, worker) + 5)
  bench.expect(profit(business) == before - 5, "a higher wage did not lower the profit")
  local gold, chest = call("hero.gold"), call("business.chest", business)
  bench.expect(call("business.empty_chest", business) == chest, "the chest held another amount")
  bench.expect(call("hero.gold") == gold + chest, "the hero did not get the profit")
  bench.expect(call("business.empty_chest", business) == 0, "the chest could be emptied twice")
  bench.expect(call("hero.gold") == gold + chest, "the second time paid again")
end)
