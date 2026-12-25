-- Run with: fablex test examples/gold-and-items
-- fablex_test.click presses a button and fablex_test.edit changes a slider or list, as a
-- player would. The first name is the window's id, the second a widget's id or label.

local gold = function() return fablex.inventory.get_count("fable:gold") end

test("the gold buttons give gold", function()
  local before = gold()
  fablex_test.click("menu", "+100")
  fablex_test.click("menu", "+10000")
  assert_eq(gold(), before + 10100)
end)

test("Give item gives the chosen item", function()
  local item = "fable:lockpick"
  local items = {}
  for _, id in ipairs(fablex.inventory.known_items()) do
    if id ~= "fable:gold" then items[#items + 1] = id end
  end
  local index
  for i, id in ipairs(items) do
    if id == item then index = i end
  end

  local before = fablex.inventory.get_count(item)
  fablex_test.edit("menu", "item", index)
  fablex_test.edit("menu", "amount", 7)
  fablex_test.click("menu", "Give item")
  assert_eq(fablex.inventory.get_count(item), before + 7)
end)

test("the first item in the list can be given too", function()
  fablex_test.edit("menu", "item", 1)
  local id = fablex.inventory.known_items()[1]
  if id == "fable:gold" then id = fablex.inventory.known_items()[2] end
  local before = fablex.inventory.get_count(id)
  fablex_test.edit("menu", "amount", 1)
  fablex_test.click("menu", "Give item")
  assert_eq(fablex.inventory.get_count(id), before + 1)
end)
