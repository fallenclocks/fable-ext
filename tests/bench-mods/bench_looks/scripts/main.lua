local HERO, call, must = world.HERO, world.call, world.must
local BODY, HAIR, OUTFIT = 1, 3, 6
local OTHER_TOWN = 2

-- Gives every look but the full-body outfit its own value.
local function dress()
  for look = BODY, OUTFIT - 1 do must("looks.set", HERO, look, 70 + look) end
end

-- Looks that are not what dress() set. `except` may differ.
local function changed(except)
  for look = BODY, OUTFIT - 1 do
    if look ~= except and call("looks.get", HERO, look) ~= 70 + look then return true end
  end
  return false
end

world.check("looks.last", function()
  dress()
  world.reload()
  bench.expect(not changed(), "a reload changed the hero's looks")
  local town = call("area.town")
  must("area.travel", OTHER_TOWN)
  must("area.travel", town)
  bench.expect(not changed(), "a journey changed the hero's looks")
end)

world.check("looks.hairdresser_changes_hair", function()
  dress()
  must("looks.set", HERO, HAIR, 5)
  bench.expect(call("looks.get", HERO, HAIR) == 5, "the hair did not change")
  bench.expect(not changed(HAIR), "the hairdresser changed something else")
end)

world.check("looks.outfit_gives_the_body_back", function()
  dress()
  must("looks.set", HERO, OUTFIT, 9)
  bench.expect(call("looks.visible_body", HERO) == 0, "the body shows through a full-body outfit")
  must("looks.set", HERO, OUTFIT, 0)
  bench.expect(call("looks.visible_body", HERO) == 71, "the body did not come back")
  bench.expect(not changed(), "the outfit changed the hero's looks")
end)

world.check("looks.after_growing_up", function()
  dress()
  must("story.grow_up")
  -- A look may be dropped, but never mixed up with another.
  for look = BODY, OUTFIT - 1 do
    local now = call("looks.get", HERO, look)
    bench.expect(now == 0 or now == 70 + look, "growing up mixed up the hero's looks")
  end
  dress()
  bench.expect(not changed(), "the adult's looks cannot be set")
end)
