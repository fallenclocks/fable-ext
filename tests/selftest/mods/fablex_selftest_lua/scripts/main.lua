-- FableExt in-game self-test: Lua side.
--
-- Every check reports once on the "fablex.selftest.result" topic with
-- { id = "<case id>", status = "PASS" | "FAIL" | "SKIP", detail = "<short reason>" }.
-- The runtime's self-test runner owns the case list, timeouts and the results file.
--
-- The hot-reload case rewrites the next line to "SELFTEST_REV = 2"; keep it exact.
SELFTEST_REV = 1

local TOPIC = "fablex.selftest.result"
local reported = {}

local function report(id, ok, detail)
  if reported[id] then return end
  reported[id] = true
  local status = ok and "PASS" or "FAIL"
  if ok == nil then status = "SKIP" end
  fablex.events.emit(TOPIC, { id = id, status = status, detail = tostring(detail or "") })
end

-- Runs fn in pcall so one broken check reports FAIL instead of quarantining the mod.
local function check(id, fn)
  local ok, res, detail = pcall(fn)
  if not ok then
    report(id, false, "error: " .. tostring(res))
  else
    report(id, res, detail)
  end
end

-- After a hot reload the chunk runs again; earlier results already count.
if SELFTEST_REV == 1 then
  check("lua.boot", function() return true, "main chunk ran in " .. fablex.mod.id end)

  check("lua.events", function()
    local got = nil
    local sub = fablex.events.on("fablex_selftest_lua.ping", function(payload)
      got = payload and payload.value
    end)
    fablex.events.emit("fablex_selftest_lua.ping", { value = 7 })
    fablex.events.off(sub)
    return got == 7, "payload value " .. tostring(got)
  end)

  check("lua.config", function()
    local s = fablex.config.get("probe_string")
    local n = fablex.config.get("probe_number")
    local d = fablex.config.get("missing_key", "fallback")
    local ok = s == "fablex-selftest" and n == 42 and d == "fallback"
    return ok, string.format("probe_string=%s probe_number=%s default=%s", tostring(s), tostring(n), tostring(d))
  end)

  check("lua.cosave_memory", function()
    fablex.cosave.set("probe", { n = 3, s = "x" })
    local v = fablex.cosave.get("probe")
    return v ~= nil and v.n == 3 and v.s == "x", "read back " .. tostring(v and v.n)
  end)

  check("lua.interop", function()
    local full = fablex.interop.provide("probe", "1.0.0", {
      echo = function(args) return args end,
    })
    local version = fablex.interop.version(full)
    local has = fablex.has("core.interop")
    -- A mod may not call its own interface (re-entry); the call must fail cleanly.
    local res, err = fablex.interop.call(full, "echo", { v = 1 })
    local ok = full == fablex.mod.id .. "/probe" and version == "1.0.0" and has and res == nil and err ~= nil
    return ok, string.format("full=%s version=%s has=%s self_call_err=%s",
      tostring(full), tostring(version), tostring(has), tostring(err))
  end)

  check("lua.cosave_actor", function()
    local a = fablex.cosave.actor(4242)
    a:set("probe", { mood = "calm" })
    local v = a:get("probe")
    local other = fablex.cosave.actor("4243"):get("probe")
    return v ~= nil and v.mood == "calm" and other == nil and a.id == "4242",
      "read back " .. tostring(v and v.mood) .. ", other actor " .. tostring(other)
  end)

  check("lua.error_contained", function()
    local ok = pcall(function() error("deliberate error inside pcall") end)
    return ok == false, "pcall returned " .. tostring(ok)
  end)

  -- Canary: must FAIL. If the report says PASS, the harness is broken.
  report("canary.lua", false, "deliberate canary failure")
end

local ticks = 0
function on_init()
  report("lua.on_init", true, "on_init fired")
end

function on_tick(dt)
  ticks = ticks + 1
  if ticks == 60 then
    report("lua.tick", true, "60 ticks, last dt " .. string.format("%.4f", dt or -1))
  end
end

function on_world_ready()
  report("lua.world_ready", true, "on_world_ready fired after " .. ticks .. " ticks")
end

-- Settings menu demo (config.ui.toml): log every change so the overlay check can confirm
-- in the runtime log that the menu reached the mod. Not a self-test case.
fablex.config.on_change("menu_demo", function(key, value, old, source)
  fablex.log.info(string.format("settings menu: %s = %s (was %s, from %s)",
    key, tostring(value), tostring(old), source))
end)
