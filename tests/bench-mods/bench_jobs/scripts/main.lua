local call, must = world.call, world.must
local BLACKSMITH = 1

-- One job with two strikes of this accuracy. Returns the pay.
local function work(accuracy)
  must("jobs.start", BLACKSMITH)
  for _ = 1, 2 do must("jobs.strike", accuracy) end
  local gold = call("hero.gold")
  local pay = must("jobs.finish")
  bench.expect(call("hero.gold") == gold + pay, "the hero did not get the pay exactly once")
  return pay
end

world.check("jobs.pay_follows_accuracy", function()
  local pay = {}
  for i, accuracy in ipairs({ 0, 50, 100 }) do
    pay[i] = work(accuracy)
    must("clock.advance", 24)
  end
  bench.expect(pay[3] > pay[1], "accurate work pays no more")
  bench.expect(pay[2] * 2 == pay[1] + pay[3], "the bonus does not grow evenly with accuracy")
end)

world.check("jobs.leaving_pays_nothing", function()
  local gold = call("hero.gold")
  must("jobs.start", BLACKSMITH)
  must("jobs.strike", 100)
  must("jobs.leave")
  bench.expect(call("hero.gold") == gold, "leaving halfway paid something")
  bench.expect(call("jobs.finish") == 0, "a job that was left can still be finished")
  bench.expect(call("jobs.done_today", BLACKSMITH) == 0, "a job that was left counts as done")
end)

world.check("jobs.day_survives_reload", function()
  work(100)
  world.reload()
  bench.expect(call("jobs.done_today", BLACKSMITH) == 1, "a reload forgot today's job")
  bench.expect(call("jobs.start", BLACKSMITH) == 0, "the job can be done twice a day")
  must("clock.advance", 24)
  must("jobs.start", BLACKSMITH)
  bench.expect(call("jobs.current") == BLACKSMITH, "the job did not start the next day")
end)
