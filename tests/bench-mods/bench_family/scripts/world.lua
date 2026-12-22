-- Helper for test mods of systems FableExt has no function for yet. Every such test mod
-- ships this file unchanged, after bench.lua.
--
-- It reaches the game through the address library, under IDs that start with "bench.". Those
-- IDs exist only in the made-up world in crates/fablex-stage/tests/mock_world/. They are our
-- own names, not the game's.
world = { HERO = 1 }

-- Save slots. Each check starts from a save and goes back to it, pass or fail.
local BEFORE = 900
world.SLOT = 901

local hooks = {}

-- Calls bench.<id>. `0` usually means the world refused.
function world.call(id, ...)
  local ok, result = fablex.addr.call("bench." .. id, ...)
  bench.expect(ok, "the call to " .. id .. " was refused")
  return result
end

-- Same, for a step that has to work.
function world.must(id, ...)
  local result = world.call(id, ...)
  bench.expect(result ~= 0, id .. " did nothing")
  return result
end

-- Hooks bench.<id> until the check ends. Returns a function that unhooks earlier.
function world.hook(id, fn)
  local hook = fablex.addr.hook("bench." .. id, fn)
  hooks[hook] = true
  return function()
    hooks[hook] = nil
    fablex.addr.unhook(hook)
  end
end

-- Lists the arguments of every call of bench.<id> from now on. With `log`, adds them there.
function world.watch(id, log)
  log = log or {}
  world.hook(id, function(args, original)
    table.insert(log, args)
    return original()
  end)
  return log
end

function world.reload()
  world.must("save.save", world.SLOT)
  world.must("save.load", world.SLOT)
end

-- Waits until `done()` is true, and fails with `why` if that takes too long.
function world.wait(done, why)
  for _ = 1, 100 do
    if done() then return end
    bench.frames(1)
  end
  bench.expect(false, why)
end

-- IDs of the people in this town: grown-ups and children.
function world.people()
  local adults, children = {}, {}
  for i = 0, world.call("people.count") - 1 do
    local id = world.call("people.id", world.call("people.at", i))
    local child = world.call("people.is_child", id) == 1
    table.insert(child and children or adults, id)
  end
  bench.expect(#adults > 0, "nobody is in this town")
  return adults, children
end

function world.has(list, value)
  for _, v in ipairs(list) do
    if v == value then return true end
  end
  return false
end

-- Whether two lists hold the same values in the same order.
function world.equal(a, b)
  if #a ~= #b then return false end
  for i = 1, #a do
    if a[i] ~= b[i] then return false end
  end
  return true
end

function world.check(id, fn)
  bench.check(id, function()
    world.must("save.save", BEFORE)
    -- Not pcall: a check may wait, and fablex.yield does not work inside pcall.
    local run = coroutine.create(fn)
    local ok, err = coroutine.resume(run)
    while ok and coroutine.status(run) ~= "dead" do
      fablex.yield()
      ok, err = coroutine.resume(run)
    end
    for hook in pairs(hooks) do fablex.addr.unhook(hook) end
    hooks = {}
    fablex.addr.call("bench.save.load", BEFORE)
    if not ok then error(err, 0) end
  end)
end
