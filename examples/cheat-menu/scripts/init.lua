-- Cheat Menu: a window with cheats. This file draws it, and cheats.lua changes the game.

local cheats = require("cheats")

local NOT_YET = "This doesn't work in this version of Fable yet."
local NO_SAVE = "Load a save first."
local MAX_LISTED = 200 -- a drop-down list holds at most 256 entries
local MAX_GOLD = 999999

local win
local works = {} -- which cheats this version of the game has
local in_world = false -- true once a save is loaded
local status = NO_SAVE
local all_items, all_stats = {}, {} -- made by by_title
local shown_items, items_found = {}, 0 -- what the item list shows, and how many match the search
local search = ""
local item_task
local draw -- defined below

local function show(text)
  status = text
  if win then
    win:set("status", text)
  end
end

-- Runs a cheat. If the game refuses, for example because no save is loaded, the player sees a
-- message and the mod keeps working.
local function try(done, action, ...)
  local ok, err = pcall(action, ...)
  if ok then
    if done then
      show(done)
    end
  else
    fablex.log.warn("A cheat did not work: " .. tostring(err))
    show("That didn't work. Load a save and try again.")
  end
  return ok
end

-- A whole number the player typed, or nil. Takes "1,000" and "1 000" too.
local function whole_number(text)
  local number = tonumber((text or ""):gsub("[,%s]", ""), 10)
  return number
end

local function format_number(value)
  if value == math.floor(value) then
    return string.format("%.0f", value)
  end
  return string.format("%.2f", value)
end

-- Makes { id, title, search } entries, sorted by title. Sorting plain text keeps it quick: a
-- comparison function in Lua would run thousands of times for a long list.
local function by_title(ids)
  local keys, entries = {}, {}
  for _, id in ipairs(ids) do
    if id ~= cheats.GOLD then -- gold has its own buttons
      local title = cheats.title(id)
      local lower = title:lower()
      local key = lower .. "\0" .. id
      keys[#keys + 1] = key
      entries[key] = { id = id, title = title, search = lower }
    end
  end
  table.sort(keys)
  local list = {}
  for i, key in ipairs(keys) do
    list[i] = entries[key]
  end
  return list
end

-- Fable may have thousands of items, too many to go through in one frame. A task stops when the
-- mod's time for the frame is up and goes on in the next one.
local function update_items(ids)
  if item_task then
    fablex.cancel(item_task)
  end
  item_task = fablex.task(function()
    if ids then
      all_items = by_title(ids)
    end
    local wanted, matches, found = search:lower(), {}, 0
    for _, item in ipairs(all_items) do
      if item.search:find(wanted, 1, true) then
        found = found + 1
        if found <= MAX_LISTED then
          matches[found] = item
        end
      end
    end
    draw(matches, found)
    win:set("item", 1)
    item_task = nil
  end)
end

local function titles(list, empty)
  local names = {}
  for i = 1, math.min(#list, MAX_LISTED) do
    names[i] = list[i].title
  end
  return #names > 0 and names or { empty }
end

local function gold_text()
  if not (in_world and works.see_gold) then
    return "Gold"
  end
  local ok, gold = pcall(fablex.inventory.get_count, cheats.GOLD)
  return ok and "Gold: " .. format_number(gold) or "Gold"
end

local function chosen_stat()
  return all_stats[win:get("stat") or 1] or all_stats[1]
end

local function stat_text()
  local stat = chosen_stat()
  if not (in_world and works.see_stats and stat) then
    return "Value now: unknown"
  end
  local ok, value = pcall(fablex.stats.get, stat.id)
  return "Value now: " .. (ok and format_number(value) or "unknown")
end

-- Buttons -----------------------------------------------------------------------------------

local function add_item()
  local item = shown_items[win:get("item")]
  local count = math.floor(win:get("count"))
  if item then
    try(("Added %d x %s."):format(count, item.title), fablex.inventory.add_item, item.id, count)
  end
end

local function change_gold(sign)
  local amount = whole_number(win:get("gold_amount"))
  if not amount or amount < 1 or amount > MAX_GOLD then
    show("Type an amount of gold from 1 to 999,999.")
    return
  end
  if try(sign > 0 and "Gold added." or "Gold taken away.", cheats.change_gold, sign * amount) then
    win:set("gold", gold_text())
  end
end

local function set_stat()
  local stat = chosen_stat()
  local value = whole_number(win:get("stat_value"))
  if not value or math.abs(value) > 1e9 then
    show("Type a whole number for the new value.")
    return
  end
  if try(stat.title .. " is now " .. value .. ".", fablex.stats.set, stat.id, value) then
    win:set("stat_now", stat_text())
  end
end

local function all_off()
  fablex.config.set("cheats.god_mode", false)
  fablex.config.set("cheats.damage_multiplier", 1)
  fablex.config.set("cheats.max_health_multiplier", 1)
  draw()
end

-- Adds what every cheat's widget needs: grey, with the reason, while it can't be used.
local function cheat(name, widget)
  if not in_world then
    widget.disabled, widget.tooltip = true, NO_SAVE
  elseif not works[name] then
    widget.disabled, widget.tooltip = true, NOT_YET
  end
  return widget
end

local function setting(key)
  return function(value)
    fablex.config.set("cheats." .. key, value) -- on_change below applies it
  end
end

-- The same for a slider, in steps of 0.1.
local function multiplier_setting(widget, key)
  return function(value)
    value = math.floor(value * 10 + 0.5) / 10
    win:set(widget, value)
    fablex.config.set("cheats." .. key, value)
  end
end

-- `items_now` and `found` are given when the item list has changed.
function draw(items_now, found)
  items_now, found = items_now or shown_items, found or items_found
  local missing = in_world and not (
    works.god_mode and works.heal and works.damage and works.max_health
    and works.items and works.gold and works.set_stats
  )
  local list_note = found > MAX_LISTED
      and ("Showing %d of %d items. Type part of a name to find the rest."):format(MAX_LISTED, found)
    or ("%d items"):format(found)

  local health = {
    cheat("god_mode", {
      type = "checkbox", id = "god_mode", label = "God mode",
      value = cheats.god_mode_wanted(), on_change = setting("god_mode"),
      tooltip = "Nothing can hurt you.",
    }),
    cheat("heal", {
      type = "button", id = "heal", label = "Full heal",
      on_click = function() try("Healed.", cheats.heal) end,
    }),
    cheat("max_health", {
      type = "slider", id = "max_health", label = "Max health", min = 1, max = cheats.MAX_MULTIPLIER,
      value = cheats.multiplier("max_health_multiplier"), on_change = multiplier_setting("max_health", "max_health_multiplier"),
      tooltip = "1 is normal. Set it back to 1 before you remove this mod.",
    }),
    cheat("damage", {
      type = "slider", id = "damage", label = "Damage you deal", min = 1, max = cheats.MAX_MULTIPLIER,
      value = cheats.multiplier("damage_multiplier"), on_change = multiplier_setting("damage", "damage_multiplier"),
      tooltip = "1 is normal.",
    }),
    { type = "separator" },
    { type = "button", id = "all_off", label = "Turn all of these off", on_click = all_off },
  }

  local items = {
    cheat("items", {
      type = "input_text", id = "search", label = "Search", hint = "Part of a name, then Enter",
      on_change = function(text)
        search = text
        update_items()
      end,
    }),
    { type = "label", id = "list_note", text = list_note },
    cheat("items", {
      type = "combo", id = "item", label = "Item", items = titles(items_now, "Nothing found"),
    }),
    cheat("items", {
      type = "slider", id = "count", label = "How many", min = 1, max = 99, integer = true,
    }),
    cheat("items", { type = "button", id = "add_item", label = "Add to inventory", on_click = add_item }),
  }

  local stats = {
    { type = "label", id = "gold", text = gold_text() },
    cheat("gold", { type = "input_text", id = "gold_amount", label = "Amount", hint = "1000" }),
    cheat("gold", {
      type = "button", id = "add_gold", label = "Add gold", on_click = function() change_gold(1) end,
    }),
    { type = "same_line" },
    cheat("gold", {
      type = "button", id = "take_gold", label = "Take gold away", on_click = function() change_gold(-1) end,
    }),
    { type = "separator" },
    cheat("stats", {
      type = "combo", id = "stat", label = "Stat", items = titles(all_stats, "No stats found"),
      on_change = function() win:set("stat_now", stat_text()) end,
    }),
    { type = "label", id = "stat_now", text = stat_text() },
    cheat("set_stats", { type = "input_text", id = "stat_value", label = "New value" }),
    cheat("set_stats", {
      type = "button", id = "set_stat", label = "Change stat", on_click = set_stat,
      tooltip = "This stays in your save. Write down the old value if you may want it back.",
    }),
  }

  local widgets = { { type = "label", id = "status", text = status } }
  if missing then
    widgets[2] = { type = "label", text = "Cheats that are greyed out don't work in this version of Fable yet." }
  end
  widgets[#widgets + 1] = {
    type = "tab_bar", id = "tabs", tabs = {
      { label = "Health", widgets = health },
      { label = "Items", widgets = items },
      { label = "Gold and stats", widgets = stats },
    },
  }
  win:set_widgets(widgets)
  shown_items, items_found = items_now, found
end

-- The window and its key --------------------------------------------------------------------

-- { key = "F7", modifiers = ["ctrl"] } becomes "Ctrl+F7".
local function key_name()
  local bind = fablex.config.get("menu.key", {})
  if type(bind) ~= "table" or type(bind.key) ~= "string" or bind.key == "" then
    return nil
  end
  local parts = {}
  for _, modifier in ipairs(bind.modifiers or {}) do
    parts[#parts + 1] = modifier
  end
  parts[#parts + 1] = bind.key
  return table.concat(parts, "+")
end

local function make_window()
  if win then
    win:destroy()
  end
  local spec = { id = "menu", title = "Cheat Menu", hotkey = key_name(), size = { 0.3, 0.45 } }
  local ok, made = pcall(fablex.ui.create_window, spec)
  if not ok then -- a key name that doesn't exist, typed into the settings file
    fablex.log.warn("Can't use the menu key, so F7 opens the menu: " .. tostring(made))
    spec.hotkey = "F7"
    made = fablex.ui.create_window(spec)
  end
  win = made
  draw()
end

make_window()

local apply = {
  ["cheats.god_mode"] = { "god_mode", cheats.apply_god_mode },
  ["cheats.damage_multiplier"] = { "damage", cheats.apply_damage },
  ["cheats.max_health_multiplier"] = { "max_health", cheats.apply_max_health },
}

local function apply_setting(key, message)
  local entry = apply[key]
  if entry and in_world and works[entry[1]] then
    try(message, entry[2])
  end
end

fablex.config.on_change("cheats", function(key)
  apply_setting(key, "Changed.")
end)
fablex.config.on_change("menu", make_window)

-- Runs after each save that loads.
function on_world_ready()
  in_world = true
  works = cheats.available()
  all_stats = fablex.stats.is_available() and by_title(fablex.stats.known_stats()) or {}
  show("Ready.")
  for key in pairs(apply) do
    apply_setting(key)
  end
  draw()
  update_items(fablex.inventory.is_available() and fablex.inventory.known_items() or {})

  local working = 0
  for _, name in ipairs({ "god_mode", "heal", "damage", "max_health", "items", "gold", "set_stats" }) do
    working = working + (works[name] and 1 or 0)
  end
  fablex.log.info(("Cheat Menu ready: %d of 7 cheats work in this version of the game"):format(working))
  if not fablex.ui.is_available() then
    fablex.log.warn("The cheat menu can't be shown, because the overlay is off (overlay_enabled in fablex.toml)")
  end
end

function on_save()
  if works.max_health then
    try(nil, cheats.remember_max_health)
  end
end

-- Gold and stats change while you play, so keep the numbers fresh while the window is open.
fablex.every(1, function()
  if win:is_open() then
    win:set("gold", gold_text())
    win:set("stat_now", stat_text())
  end
end)
