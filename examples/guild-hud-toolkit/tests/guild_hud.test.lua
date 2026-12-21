-- Offline unit tests for Guild HUD Toolkit (`fablex test examples/guild-hud-toolkit`).

test("declares default F6 toggle_hud keybind", function()
  assert_eq(fablex.input.keybind_label("toggle_hud"), "F6")
  local binds = fablex.input.list_keybinds()
  assert_eq(#binds, 1)
  assert_eq(binds[1].id, "toggle_hud")
end)

test("triggering toggle_hud emits toggled event", function()
  local received = nil
  local sub = fablex.events.on("guild_hud_toolkit:toggled", function(payload)
    received = payload
  end)

  local invoked = fablex_test.trigger_keybind("toggle_hud")
  assert_eq(invoked, 1)
  assert_true(received ~= nil, "expected guild_hud_toolkit:toggled event")
  assert_eq(received.keybind, "toggle_hud")
  assert_eq(received.count, 1)

  fablex.events.off(sub)
end)

test("live config override updates hud.note_prefix", function()
  assert_eq(fablex.config.get("hud.note_prefix", ""), "Guild")
  fablex_test.set_config("hud.note_prefix", "Heroes")
  assert_eq(fablex.config.get("hud.note_prefix", ""), "Heroes")
end)
