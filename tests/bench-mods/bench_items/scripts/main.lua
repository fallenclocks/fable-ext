local inventory = fablex.inventory
local GOLD = "fable:gold"

bench.check("gold.round_trip", function()
  local before = inventory.get_count(GOLD)
  local reported = inventory.add_item(GOLD, 1)
  local at_once = inventory.get_count(GOLD)
  bench.frames(1)
  local next_frame = inventory.get_count(GOLD)
  -- Take back what really arrived, so a failure never leaves the save richer.
  if at_once > before then inventory.remove_item(GOLD, at_once - before) end
  local restored = inventory.get_count(GOLD)

  bench.expect(at_once == before + 1, "adding one gold did not add exactly one")
  bench.expect(reported == at_once, "the new total was reported wrong")
  bench.expect(next_frame == at_once, "the gold was gone a frame later")
  bench.expect(restored == before, "the old amount did not come back")
end)
