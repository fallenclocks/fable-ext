local player = fablex.player
local same = bench.same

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

bench.check("health.at_one", function()
  local before = read_health()
  player.set_health(1)
  local low = player.get_health()
  player.set_health(before)
  bench.expect(same(low, 1), "health did not go to 1")
  bench.expect(same(player.get_health(), before), "the old health did not come back")
end)

bench.check("health.stops_at_max", function()
  local before = read_health()
  local max = player.get_max_health()
  local applied = player.set_health(max * 2)
  local at_once = player.get_health()
  bench.frames(1)
  local next_frame = player.get_health()
  player.set_health(before)
  bench.expect(same(applied, max), "the applied health was reported wrong")
  bench.expect(same(at_once, max) and next_frame < max * 1.01, "health went above max health")
end)

bench.check("max_health.round_trip", function()
  local health = read_health()
  local max = player.get_max_health()
  bench.round_trip("the new max health", player.get_max_health, player.set_max_health, max + 10)
  bench.expect(math.abs(player.get_health() - health) < max / 10, "changing max health changed health")
end)

bench.check("god_mode.round_trip", function()
  if player.get_god_mode() then bench.skip("god mode is already on") end
  bench.round_trip("god mode", player.get_god_mode, player.set_god_mode, true)
end)

bench.check("damage.round_trip", function()
  for _, multiplier in ipairs({ 0, 0.5, 2 }) do
    bench.round_trip("the damage multiplier",
      player.get_damage_multiplier, player.set_damage_multiplier, multiplier)
  end
end)
