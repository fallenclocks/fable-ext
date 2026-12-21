-- Guild HUD Toolkit: flagship FableExt mod example.
-- Demonstrates rich fablex.ui widgets, fablex.input keybinds, co-save state, and config reads.

local hud_window = nil
local toggle_count = 0

local function build_widgets()
  local prefix = fablex.config.get("hud.note_prefix", "Guild")
  local mult = fablex.config.get("economy.bounty_multiplier", 1.25)
  local key_label = fablex.input.keybind_label("toggle_hud") or "Unbound"

  return {
    {
      type = "label",
      id = "header",
      text = prefix .. " HUD (Toggle: " .. key_label .. ")",
      color = { 0.83, 0.69, 0.22, 1.0 },
    },
    {
      type = "tab_bar",
      id = "main_tabs",
      tabs = {
        {
          id = "tab_overview",
          label = "Overview",
          children = {
            { type = "label", text = string.format("Bounty multiplier: %.2fx", mult) },
            {
              type = "input_text",
              id = "quick_note",
              label = "Quick Note",
              value = "",
              max_length = 64,
            },
            {
              type = "button",
              id = "save_note",
              label = "Save Note",
              on_click = function()
                if hud_window then
                  local note = hud_window:get("quick_note") or ""
                  fablex.cosave.set("last_note", note)
                  fablex.events.emit("guild_hud_toolkit:note_saved", { note = note })
                end
              end,
            },
            { type = "same_line" },
            {
              type = "selectable",
              id = "pin_hud",
              label = "Pinned",
              value = false,
            },
          },
        },
        {
          id = "tab_details",
          label = "Details",
          children = {
            {
              type = "collapsing_header",
              id = "diag_section",
              label = "Session Info",
              default_open = true,
              children = {
                { type = "label", id = "toggle_stat", text = "Toggles: " .. tostring(toggle_count) },
              },
            },
          },
        },
      },
    },
  }
end

local function ensure_window()
  if hud_window ~= nil then
    return hud_window
  end
  hud_window = fablex.ui.create_window({
    id = "guild_hud_main",
    title = "Guild HUD Toolkit",
    open = false,
  })
  hud_window:set_widgets(build_widgets())
  return hud_window
end

fablex.log.info(
  "Guild HUD Toolkit loaded (keybind=" .. tostring(fablex.input.keybind_label("toggle_hud")) .. ")"
)

fablex.input.on_keybind("toggle_hud", function(id)
  toggle_count = toggle_count + 1
  local win = ensure_window()
  local is_open = win:toggle()
  fablex.events.emit("guild_hud_toolkit:toggled", {
    keybind = id,
    open = is_open,
    count = toggle_count,
  })
end)

function on_world_ready()
  if fablex.config.get("hud.enabled", true) then
    ensure_window()
  end
  local visits = (fablex.cosave.get("visits") or 0) + 1
  fablex.cosave.set("visits", visits)
  fablex.log.info("Guild HUD Toolkit ready (visit " .. tostring(visits) .. ")")
end
