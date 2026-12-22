-- The function under test only returns 1. In the real game it is one the self-test's
-- stand-in table finds, and the game may call it too, so hooks act on MARK only.
local ID = "selftest.returns_one"
local MARK = 48879

local function call()
  local ok, result = fablex.addr.call(ID, MARK, 0, 0, 0)
  bench.expect(ok, "the call was refused")
  return result
end

-- Appends a digit, so a result shows which hooks ran and in which order.
local function hook_appending(digit)
  return fablex.addr.hook(ID, function(args, original)
    local result = original()
    if args[1] == MARK then return result * 10 + digit end
    return result
  end)
end

-- Asks bench_hooks_guest to do something and waits for its answer.
local answer
fablex.events.on("fablex.bench.guest_done", function(reply) answer = reply end)

local function guest(what)
  answer = nil
  fablex.events.emit("fablex.bench.guest", { what = what, id = ID, mark = MARK })
  for _ = 1, 30 do
    if answer then break end
    bench.frames(1)
  end
  bench.expect(answer and answer.what == what, "the second test mod did not answer")
  return answer
end

bench.check("hooks.call", function()
  bench.expect(call() == 1, "the function did not return 1")
end)

bench.check("hooks.wrong_args_refused", function()
  local wrong = {
    ["a text"] = { "text", 0, 0, 0 },
    ["half a number"] = { MARK + 0.5, 0, 0, 0 },
    ["too many arguments"] = { MARK, 0, 0, 0, 0 },
  }
  for what, args in pairs(wrong) do
    local ok = fablex.addr.call(ID, table.unpack(args))
    bench.expect(not ok, what .. " was accepted")
  end
  bench.expect(call() == 1, "a refused call broke the next one")
end)

bench.check("hooks.hook_and_unhook", function()
  local hook = hook_appending(2)
  local hooked = call()
  local removed = fablex.addr.unhook(hook)
  local after = call()
  bench.expect(hooked == 12, "the hook did not change the result")
  bench.expect(removed and after == 1, "the hook still runs after it was removed")
end)

bench.check("hooks.two_mods_in_order", function()
  guest("add") -- appends 3
  local hook = hook_appending(2)
  local result = call()
  fablex.addr.unhook(hook)
  guest("remove")
  local after = call()
  -- This mod loads first, so its hook is the outer one although it was added second.
  bench.expect(result == 132, "the two hooks did not both run in load order")
  bench.expect(after == 1, "a hook still runs after it was removed")
end)

bench.check("hooks.error_contained", function()
  guest("raise")
  local hook = hook_appending(2)
  local result = call()
  fablex.addr.unhook(hook)
  local raised = guest("remove").raised
  local after = call()
  bench.expect(raised, "the hook that raises an error never ran")
  bench.expect(result == 12, "an error in a hook lost the result or stopped the other mod's hook")
  bench.expect(after == 1, "the function is broken after an error in a hook")
end)
