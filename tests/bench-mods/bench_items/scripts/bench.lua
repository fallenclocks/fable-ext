-- Shared by every test mod: each has its own identical copy (a test compares them), because
-- a mod cannot load another mod's scripts.
--
-- The runner asks for one check at a time and judges nothing it has not seen here:
--   bench.check("system.name", function() ... end)
-- Returning is a pass. bench.expect(false, "why") fails, bench.skip("why") says that this
-- save cannot show it. A check may wait with bench.frames(n).
--
-- Reasons end up in reports that are shared, so never put a game value in one.
bench = {}

local checks = {}

function bench.check(id, fn)
  checks[id] = fn
end

function bench.expect(ok, why)
  if not ok then error({ status = "FAIL", why = why }, 0) end
end

function bench.skip(why)
  error({ status = "SKIP", why = why }, 0)
end

function bench.frames(n)
  for _ = 1, n do fablex.yield() end
end

fablex.events.on("fablex.bench.run", function(request)
  local fn = checks[request.id]
  if not fn then return end
  fablex.task(function()
    -- A coroutine of its own instead of pcall, because fablex.yield does not work inside pcall.
    local check = coroutine.create(fn)
    local ok, err = coroutine.resume(check)
    while ok and coroutine.status(check) ~= "dead" do
      fablex.yield()
      ok, err = coroutine.resume(check)
    end
    local status, why = "PASS", ""
    if not ok then
      if type(err) == "table" then
        status, why = err.status, err.why
      else
        status, why = "FAIL", "error: " .. tostring(err)
      end
    end
    fablex.events.emit("fablex.bench.result", {
      id = request.id, attempt = request.attempt, status = status, detail = why,
    })
  end)
end)
