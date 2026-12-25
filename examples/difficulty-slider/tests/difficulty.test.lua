-- Run with: fablex test examples/difficulty-slider
-- fablex_test.value asks the mod what it makes of a value, here a hit of 20 damage.

local function player_hits() return fablex_test.value("combat.damage", 20, { attacker_is_player = true }) end
local function player_is_hit() return fablex_test.value("combat.damage", 20, { defender_is_player = true }) end

test("normal changes nothing", function()
  assert_near(player_hits(), 20)
  assert_near(player_is_hit(), 20)
end)

test("brutal: deal less, take more", function()
  fablex_test.set_config("difficulty.preset", "brutal")
  assert_near(player_hits(), 15)
  assert_near(player_is_hit(), 50)
end)

test("the sliders count only with the custom preset", function()
  fablex_test.set_config("difficulty.damage_dealt", 3.0)
  fablex_test.set_config("difficulty.damage_taken", 0.0)
  fablex_test.set_config("difficulty.preset", "easy")
  assert_near(player_hits(), 30)
  assert_near(player_is_hit(), 10)
  fablex_test.set_config("difficulty.preset", "custom")
  assert_near(player_hits(), 60)
  assert_near(player_is_hit(), 0)
end)

test("a fight between others is left alone", function()
  fablex_test.set_config("difficulty.preset", "brutal")
  assert_near(fablex_test.value("combat.damage", 20, { attacker_is_player = false, defender_is_player = false }), 20)
  assert_near(fablex_test.value("combat.damage", 20), 20)
end)
