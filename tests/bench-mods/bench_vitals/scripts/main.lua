local player = fablex.player

local function same(a, b)
  return math.abs(a - b) <= math.max(math.abs(b), 1) * 1e-4
end

local function read_health()
  local health = player.get_health()
  bench.expect(type(health) == "number" and health == health, "health is not a number")
  bench.expect(health > 0, "health is not above zero")
  if player.is_available("get_max_health") then
    local max = player.get_max_health()
    bench.expect(max > 0 and (health < max or same(health, max)), "health is above max health")
  end
  return health
end

bench.check("health.read", read_health)

bench.check("health.round_trip", function()
  local before = read_health()
  -- A whole number, so a game that stores health as one reads back the same.
  local half = math.floor(before / 2)
  if half < 1 then bench.skip("the hero's health is too low to halve") end

  player.set_health(half)
  local at_once = player.get_health()
  bench.frames(1)
  local next_frame = player.get_health()
  -- Put it back before judging, so a failure never leaves the hero hurt.
  player.set_health(before)
  local restored = player.get_health()

  bench.expect(same(at_once, half), "half health did not read back")
  -- Regeneration or a hit may move it a little in one frame; the old value may not return.
  bench.expect(math.abs(next_frame - half) < (before - half) / 2, "half health was gone a frame later")
  bench.expect(same(restored, before), "the old health did not come back")
end)
