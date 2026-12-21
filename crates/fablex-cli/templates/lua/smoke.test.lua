-- Starter unit test for __NAME__ (__MOD_ID__).
-- Run offline with: fablex test .

test("logs greeting and world ready", function()
  local logs = fablex_test.logs()
  local saw_greeting = false
  local saw_world = false
  for _, entry in ipairs(logs) do
    local msg = entry.message or ""
    if string.find(msg, "from __MOD_ID__!", 1, true) then
      saw_greeting = true
    end
    if string.find(msg, "The world is ready.", 1, true) then
      saw_world = true
    end
  end
  assert_true(saw_greeting, "expected greeting log line on boot")
  assert_true(saw_world, "expected world-ready log line on boot")
end)

test("reads default greeting from config", function()
  assert_eq(fablex.config.get("greeting", ""), "Hello")
end)
