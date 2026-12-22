local call, must = world.call, world.must

world.check("companion.joins_and_leaves", function()
  local friend = world.people()[1]
  local changes = world.watch("companion.on_change")
  must("companion.join", friend)
  bench.expect(call("companion.current") == friend, "the companion did not join")
  must("companion.leave")
  bench.expect(call("companion.current") == 0, "the companion did not leave")
  bench.expect(
    #changes == 2 and changes[1][2] == 1 and changes[2][2] == 0,
    "joining and leaving did not give one event each"
  )
end)

world.check("companion.control_ends", function()
  local friend = world.people()[1]
  must("companion.join", friend)
  local ends = {
    { "a cutscene", function() must("story.cutscene") end },
    { "a reload", world.reload },
    { "a death", function() must("combat.finisher", friend) end },
  }
  for _, case in ipairs(ends) do
    must("companion.lease")
    case[2]()
    bench.expect(call("companion.leased") == 0, "a mod still has control after " .. case[1])
  end
  bench.expect(call("companion.current") == 0, "a dead companion is still there")
end)
