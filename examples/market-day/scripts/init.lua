-- Market Day, the Lua part: decides what to ask for and what to do with the answer.
-- The slow part (trying every order of the stops) is in src/lib.rs.

-- Made-up places and positions, in metres. The first one is the start.
local stops = {
  { name = "Bowerstone", x = 0, y = 0 },
  { name = "Oakvale", x = 420, y = -310 },
  { name = "Knothole Glade", x = -260, y = 540 },
  { name = "Hook Coast", x = 610, y = 700 },
  { name = "Barrow Fields", x = 150, y = -120 },
  { name = "Orchard Farm", x = -90, y = -240 },
  { name = "Snowspire", x = 330, y = 880 },
  { name = "Witchwood", x = -410, y = 260 },
}

local latest_request = 0

-- The functions of our own plugin, or nil if it did not load.
local routes = fablex.interop.get("market-day/routes")

-- The plugin sends this when it is done, some frames after the question.
fablex.events.on("market-day:route_ready", function(reply)
  if reply.request ~= latest_request then
    return -- an answer to an older question
  end
  if reply.error then
    fablex.log.warn("No route: " .. reply.error)
    return
  end
  local names = {}
  for _, index in ipairs(reply.order) do
    names[#names + 1] = stops[index].name
  end
  fablex.log.info(("Shortest trip (%.0f m): %s"):format(reply.metres, table.concat(names, ", ")))
end)

local function plan_route()
  if not routes then
    fablex.log.warn("Can't plan a route: the plugin did not load")
    return
  end

  -- Quick work: a direct call. The answer is there on the next line.
  local metres, err = routes.trip_length({ stops = stops })
  if err then -- for example when the plugin is suspended after errors
    fablex.log.warn("Can't plan a route: " .. err)
    return
  end
  fablex.log.info(("In the listed order the trip is %.0f m"):format(metres))

  -- Slow work: an event. The answer comes later, and the game does not wait for it.
  latest_request = latest_request + 1
  fablex.events.emit("market-day:plan_route", { request = latest_request, stops = stops })
  fablex.log.info("Asked the plugin for a route")
end

function on_world_ready()
  local multiplier = fablex.config.get("prices.potion_multiplier", 1.0)
  fablex.log.info(("Potions cost %.0f%% of the normal price"):format(multiplier * 100))
  plan_route()
end
