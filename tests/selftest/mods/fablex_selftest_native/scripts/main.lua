-- FableExt in-game self-test: a mod whose Lua script calls its own native plugin
-- (tests/selftest/native-plugin/src/lib.rs).

local function report(ok, detail)
  fablex.events.emit("fablex.selftest.result", {
    id = "native.own_lua", status = ok and "PASS" or "FAIL", detail = detail,
  })
end

function on_init()
  local answer, err = fablex.interop.call(fablex.mod.id .. "/math", "twice", 21)
  report(answer == 42, "twice(21) = " .. tostring(answer) .. (err and (", " .. tostring(err)) or ""))
end

-- The self-test script looks for this line after the game has closed.
fablex.events.on("fablex.game.closing", function()
  fablex.log.info("self-test heard that the game closes")
end)
