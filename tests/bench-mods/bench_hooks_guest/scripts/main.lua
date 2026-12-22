-- Hooks the same function as bench_hooks when asked to, as a second mod would.
local hook
local raised = false

local function install(request, change)
  hook = fablex.addr.hook(request.id, function(args, original)
    if args[1] == request.mark then return change(original) end
    return original()
  end)
end

fablex.events.on("fablex.bench.guest", function(request)
  if request.what == "add" then
    install(request, function(original) return original() * 10 + 3 end)
  elseif request.what == "raise" then
    raised = false
    install(request, function()
      raised = true
      error("raised on purpose by a test mod")
    end)
  elseif hook then
    fablex.addr.unhook(hook)
    hook = nil
  end
  fablex.events.emit("fablex.bench.guest_done", { what = request.what, raised = raised })
end)
