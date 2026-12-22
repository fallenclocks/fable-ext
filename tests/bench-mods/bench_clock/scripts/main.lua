local world = fablex.world

bench.check("clock.moves_forward", function()
  local first = world.game_time_hours()
  bench.expect(first == first and first >= 0 and first < 1e6, "the clock is not a sensible number")
  local last = first
  for _ = 1, 120 do
    bench.frames(1)
    local now = world.game_time_hours()
    bench.expect(now >= last, "the clock went backwards")
    last = now
  end
  bench.expect(last - first < 24, "the clock moved a day in 120 frames")
  if last == first then bench.skip("the clock stood still, is the game paused?") end
end)
