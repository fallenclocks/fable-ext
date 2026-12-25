-- Gold and Items Menu: press F7 for a window with buttons that give gold and items.
-- Quick check in the mock game:  fablex run examples/gold-and-items
-- Tests:                         fablex test examples/gold-and-items

local GOLD = "fable:gold"
local GOLD_BUTTONS = { 100, 1000, 10000 }

local win = fablex.ui.create_window{
  id = "menu",
  title = "Gold and items",
  hotkey = fablex.config.get("hotkey", "F7"),
}

local items = {} -- every item the game knows, without gold

-- "fable:health_potion" -> "Health potion"
local function pretty(id)
  local name = id:gsub("^.-:", ""):gsub("_", " ")
  return name:sub(1, 1):upper() .. name:sub(2)
end

local function say(text)
  win:set("status", text)
  fablex.log.info(text)
end

-- Game calls stop with an error when no save is loaded or when a game update moved
-- something, so ask with pcall and show "?" instead.
local function count(id)
  local ok, n = pcall(fablex.inventory.get_count, id)
  return ok and n or "?"
end

local function show_gold()
  win:set("gold", "Gold: " .. count(GOLD))
end

-- fablex.act calls never stop with an error. They say what happened in `status`.
local function give_gold(amount)
  local out = fablex.act.adjust_gold(amount, "gold-and-items:button")
  if out.status == "accepted" then
    say("Gave " .. amount .. " gold")
  else
    say("No gold given: " .. (out.detail or out.status))
  end
  show_gold()
end

local function give_item()
  local id = items[win:get("item")]
  local amount = math.floor(win:get("amount")) -- a slider value is never an integer in Lua
  local out = fablex.act.spawn_item(id, amount)
  if out.status == "accepted" then
    say(("Gave %d x %s (now %s)"):format(amount, pretty(id), count(id)))
  else
    say("No item given: " .. (out.detail or out.status))
  end
end

-- The window's content, from top to bottom.
local function build()
  local widgets = { { type = "label", id = "gold", text = "Gold: " .. count(GOLD) } }

  for i, amount in ipairs(GOLD_BUTTONS) do
    if i > 1 then widgets[#widgets + 1] = { type = "same_line" } end
    widgets[#widgets + 1] = {
      type = "button",
      label = "+" .. amount,
      disabled = not fablex.has("actuator.adjust_gold"),
      on_click = function() give_gold(amount) end,
    }
  end

  widgets[#widgets + 1] = { type = "separator" }
  if #items > 0 then
    local names = {}
    for i, id in ipairs(items) do names[i] = pretty(id) end
    widgets[#widgets + 1] = { type = "combo", id = "item", label = "Item", items = names }
    widgets[#widgets + 1] =
      { type = "slider", id = "amount", label = "How many", min = 1, max = 50, integer = true }
    widgets[#widgets + 1] = {
      type = "button",
      label = "Give item",
      disabled = not fablex.has("actuator.spawn_item"),
      on_click = give_item,
    }
  else
    widgets[#widgets + 1] = { type = "label", text = "No items: FableExt can't add items in this game version yet." }
  end

  widgets[#widgets + 1] = { type = "separator" }
  widgets[#widgets + 1] = { type = "label", id = "status", text = "" }
  win:set_widgets(widgets)
end

-- Runs after every save the player loads.
function on_world_ready()
  items = {}
  if fablex.inventory.is_available("known_items") then
    for _, id in ipairs(fablex.inventory.known_items()) do
      if id ~= GOLD then items[#items + 1] = id end
    end
  end
  build()
  fablex.log.info(("Gold and Items Menu ready: %d items, press %s"):format(#items, win.hotkey or "(no key)"))
end

-- Gold also changes when the player buys something, so refresh it while the window is open.
fablex.every(1, function()
  if win:is_open() then show_gold() end
end)
