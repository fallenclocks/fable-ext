-- FableExt in-game self-test: calls and hooks a game function that only returns 1.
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

-- For `lua.hook_threads`: FableExt calls the function with MARK from a second thread and expects
-- 77. The game may call it too, from any thread, and must keep getting 1.
local MARK = 48879
local FRAMES, MAX_CALLS = 120, 20000

local frames, calls = 0, 0
local hook = fablex.addr.hook(ID, function(args, original)
  calls = calls + 1
  if args[1] == MARK then return original() + 76 end
end)

function on_tick()
  frames = frames + 1
  if hook and (frames >= FRAMES or calls >= MAX_CALLS) then
    fablex.addr.unhook(hook)
    hook = nil
  end
end
