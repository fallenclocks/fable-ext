local stats = fablex.stats

local function read_all()
  local ids = stats.known_stats()
  if #ids == 0 then bench.skip("this build knows no stats") end
  local values = {}
  for _, id in ipairs(ids) do
    local value = stats.get(id)
    bench.expect(type(value) == "number" and value == value and math.abs(value) < 1e9,
      id .. " is not a sensible number")
    values[id] = value
  end
  return ids, values
end

bench.check("stats.read_all", read_all)

bench.check("stats.round_trip", function()
  local ids, before = read_all()
  for _, id in ipairs(ids) do
    local linked
    bench.round_trip(id, function() return stats.get(id) end, function(value)
      stats.set(id, value)
      for _, other in ipairs(ids) do
        if other ~= id and not bench.same(stats.get(other), before[other]) then linked = true end
      end
    end, before[id] + 1)
    bench.expect(not linked, "changing " .. id .. " changed another stat")
  end
end)
