-- fablex test examples/cheat-menu

local click, edit = fablex_test.click, fablex_test.edit

-- The item list is filled by a task, so give it some frames.
local function search_items(text)
  edit("menu", "search", text)
  fablex_test.tick(30)
end

-- Makes the game look like a build where only some functions were found.
local function with_missing(area, missing, body)
  local real = fablex[area].is_available
  fablex[area].is_available = function(name)
    if missing[name or "any"] then
      return false
    end
    return real(name)
  end
  on_world_ready()
  local ok, err = pcall(body)
  fablex[area].is_available = real
  on_world_ready()
  if not ok then
    error(err, 0)
  end
end

test("everything starts switched off", function()
  assert_false(fablex.player.get_god_mode())
  assert_eq(fablex.player.get_damage_multiplier(), 1)
  assert_eq(fablex.cosave.get("max_health"), nil)
end)

test("god mode and damage follow the menu", function()
  edit("menu", "god_mode", true)
  edit("menu", "damage", 4.04) -- steps of 0.1
  assert_true(fablex.player.get_god_mode())
  assert_eq(fablex.player.get_damage_multiplier(), 4)
  click("menu", "all_off")
  assert_false(fablex.player.get_god_mode())
  assert_eq(fablex.player.get_damage_multiplier(), 1)
end)

test("full heal", function()
  fablex.player.set_health(1)
  click("menu", "heal")
  assert_eq(fablex.player.get_health(), fablex.player.get_max_health())
end)

test("max health is not multiplied again by a load, and goes back", function()
  local normal = fablex.player.get_max_health()
  edit("menu", "max_health", 2)
  assert_near(fablex.player.get_max_health(), normal * 2)
  edit("menu", "max_health", 3)
  assert_near(fablex.player.get_max_health(), normal * 3)
  fablex_test.save()
  fablex_test.load()
  assert_near(fablex.player.get_max_health(), normal * 3)
  edit("menu", "max_health", 1)
  assert_near(fablex.player.get_max_health(), normal)
  assert_eq(fablex.cosave.get("max_health"), nil)
end)

test("health from a new level is kept", function()
  local normal = fablex.player.get_max_health()
  edit("menu", "max_health", 2)
  fablex.player.set_max_health(normal * 2 + 10) -- the game adds 10 for a level
  fablex_test.save()
  fablex_test.load()
  assert_near(fablex.player.get_max_health(), (normal + 10) * 2)
  edit("menu", "max_health", 1)
  assert_near(fablex.player.get_max_health(), normal + 10)
  fablex.player.set_max_health(normal)
end)

test("a game that does not save max health gets it again", function()
  local normal = fablex.player.get_max_health()
  edit("menu", "max_health", 2)
  fablex_test.save()
  fablex.player.set_max_health(normal)
  fablex_test.load()
  assert_near(fablex.player.get_max_health(), normal * 2)
  edit("menu", "max_health", 1)
  assert_near(fablex.player.get_max_health(), normal)
end)

test("find an item and add some", function()
  fablex_test.tick(30)
  local before = fablex.inventory.get_count("fable:health_potion")
  search_items("HEALTH")
  edit("menu", "count", 5)
  click("menu", "add_item")
  assert_eq(fablex.inventory.get_count("fable:health_potion"), before + 5)
  search_items("no such thing")
  click("menu", "add_item") -- nothing to add, and no error
  search_items("")
end)

test("a long item list can be searched", function()
  local real_list, real_add = fablex.inventory.known_items, fablex.inventory.add_item
  local ids, added = {}, nil
  for i = 1, 3000 do
    ids[i] = ("fable:thing_%04d"):format(i)
  end
  fablex.inventory.known_items = function() return ids end
  fablex.inventory.add_item = function(id) added = id end
  on_world_ready()
  fablex_test.tick(30)
  search_items("thing 2999")
  click("menu", "add_item")
  fablex.inventory.known_items, fablex.inventory.add_item = real_list, real_add
  search_items("")
  on_world_ready()
  fablex_test.tick(30)
  assert_eq(added, "fable:thing_2999")
end)

test("gold can be added and taken away, but not below zero", function()
  local before = fablex.inventory.get_count("fable:gold")
  edit("menu", "gold_amount", "1,500")
  click("menu", "add_gold")
  assert_eq(fablex.inventory.get_count("fable:gold"), before + 1500)
  edit("menu", "gold_amount", "999999")
  click("menu", "take_gold")
  assert_eq(fablex.inventory.get_count("fable:gold"), 0)
  for _, bad in ipairs({ "", "lots", "-5", "0", "1000000", "1.5" }) do
    edit("menu", "gold_amount", bad)
    click("menu", "add_gold")
    assert_eq(fablex.inventory.get_count("fable:gold"), 0)
  end
end)

test("a stat can be changed", function()
  edit("menu", "stat", 1)
  local id = "fable:experience" -- first by name
  edit("menu", "stat_value", "42")
  click("menu", "set_stat")
  assert_eq(fablex.stats.get(id), 42)
  edit("menu", "stat_value", "many")
  click("menu", "set_stat")
  assert_eq(fablex.stats.get(id), 42)
end)

test("a game with very many stats still gets a menu", function()
  local real = fablex.stats.known_stats
  local ids = {}
  for i = 1, 400 do
    ids[i] = "fable:stat_" .. i
  end
  fablex.stats.known_stats = function() return ids end
  local ok, err = pcall(on_world_ready)
  fablex.stats.known_stats = real
  on_world_ready()
  assert_true(ok, tostring(err))
end)

test("only the cheats that are missing are greyed out", function()
  with_missing("player", { set_god_mode = true }, function()
    assert_throws(function() edit("menu", "god_mode", true) end)
    click("menu", "heal")
    click("menu", "add_item")
  end)
  with_missing("inventory", { add_item = true }, function()
    assert_throws(function() click("menu", "add_item") end)
    edit("menu", "god_mode", true)
    edit("menu", "god_mode", false)
  end)
end)

test("a build with gold and no other item only has the gold buttons", function()
  local real = fablex.inventory.known_items
  fablex.inventory.known_items = function() return { "fable:gold" } end
  on_world_ready()
  local before = fablex.inventory.get_count("fable:gold")
  edit("menu", "gold_amount", "10")
  click("menu", "add_gold")
  assert_eq(fablex.inventory.get_count("fable:gold"), before + 10)
  assert_throws(function() click("menu", "add_item") end)
  fablex.inventory.known_items = real
  on_world_ready()
end)

test("a setting for a missing cheat is left alone", function()
  with_missing("player", { set_damage_multiplier = true }, function()
    fablex_test.set_config("cheats.damage_multiplier", 5)
    assert_eq(fablex.player.get_damage_multiplier(), 1)
  end)
  -- Once the game has it, the setting is used.
  assert_eq(fablex.player.get_damage_multiplier(), 5)
  click("menu", "all_off")
end)

test("a settings file with nonsense in it does no harm", function()
  fablex_test.set_config("cheats.damage_multiplier", 5000)
  assert_eq(fablex.player.get_damage_multiplier(), 10)
  fablex_test.set_config("cheats.damage_multiplier", "lots")
  assert_eq(fablex.player.get_damage_multiplier(), 1)
  fablex_test.set_config("menu.key", { key = "Banana" })
  click("menu", "heal")
  fablex_test.set_config("menu.key", { key = "K", modifiers = { "ctrl", "shift" } })
  click("menu", "heal")
end)

test("the menu survives a cheat the game refuses", function()
  local real = fablex.player.set_health
  fablex.player.set_health = function() error("no save is loaded") end
  click("menu", "heal")
  fablex.player.set_health = real
  click("menu", "heal")
end)
