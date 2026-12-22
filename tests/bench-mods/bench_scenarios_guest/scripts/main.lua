-- The second mod in some scenarios of bench_scenarios. It loads after it and acts on request.
local HERO = 1
local hook

fablex.events.on("fablex.bench.scenario_guest", function(request)
  if hook then
    fablex.addr.unhook(hook)
    hook = nil
  end
  if request.what == "discount" then
    hook = fablex.addr.hook("bench.shops.price", function(_, original) return original() - 6 end)
  elseif request.what == "cheat" then
    hook = fablex.addr.hook("bench.combat.on_damage", function(args, original)
      if args[2] == HERO then return 0 end
      return original(args[1], args[2], args[3] * 3)
    end)
  end
  fablex.events.emit("fablex.bench.scenario_guest_done", { what = request.what })
end)
