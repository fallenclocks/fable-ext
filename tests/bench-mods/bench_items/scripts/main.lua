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

bench.check("gold.spend_more_than_owned", function()
  local before = inventory.get_count(GOLD)
  if before < 1 or before > 9998 then bench.skip("needs between 1 and 9998 gold") end
  local removed = inventory.remove_item(GOLD, before + 1)
  local left = inventory.get_count(GOLD)
  if left < before then inventory.add_item(GOLD, before - left) end
  local restored = inventory.get_count(GOLD)
  bench.expect(left == 0, "spending more gold than owned did not leave zero")
  bench.expect(removed == before, "the gold taken was reported wrong")
  bench.expect(restored == before, "the old amount did not come back")
end)

bench.check("items.one_and_stack", function()
  local item
  for _, id in ipairs(inventory.known_items()) do
    if id ~= GOLD and id:find("^fable:") then
      item = id
      break
    end
  end
  if not item then bench.skip("this build knows no item but gold") end
  for _, count in ipairs({ 1, 5 }) do
    local before = inventory.get_count(item)
    inventory.add_item(item, count)
    local at_once = inventory.get_count(item)
    bench.frames(1)
    local next_frame = inventory.get_count(item)
    if at_once > before then inventory.remove_item(item, at_once - before) end
    bench.expect(at_once == before + count, "adding items did not add exactly that many")
    bench.expect(next_frame == at_once, "the items were gone a frame later")
    bench.expect(inventory.get_count(item) == before, "the old amount did not come back")
  end
end)

bench.check("items.unknown_refused", function()
  local before = inventory.get_count(GOLD)
  local accepted = pcall(inventory.add_item, "fable:bench_no_such_item", 1)
  bench.expect(not accepted, "an item that does not exist was accepted")
  bench.expect(inventory.get_count(GOLD) == before, "refusing an item changed the gold")
end)
