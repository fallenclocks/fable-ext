-- FableExt in-game self-test: calls a game function that only returns 1.
local ID = "selftest.returns_one"

local ran, status, detail = pcall(function()
  local ok, result = fablex.addr.call(ID, 1, 2, 3, 4)
  if not ok then return "FAIL", "call failed: " .. tostring(result) end
  if result ~= 1 then return "FAIL", "expected 1, got " .. tostring(result) end
  -- A wrong argument must be refused before the game function runs.
  local wrong_ok, why = fablex.addr.call(ID, "text", 2, 3, 4)
  if wrong_ok then return "FAIL", "a text argument was accepted for a number" end
  return "PASS", "returned 1; wrong argument refused: " .. tostring(why)
end)
if not ran then status, detail = "FAIL", "error: " .. tostring(status) end

fablex.events.emit("fablex.selftest.result", { id = "lua.addr_call", status = status, detail = detail })
