-- Cases where two systems could disagree about who owns a change.
local HERO, call, must = world.HERO, world.call, world.must
local SKELETON = 1
local LIFT, BEFOWL = 4, 7
local BODY, MORPH = 1, 2
local RENTED_HOME, SHOP, ITEM = 12, 11, 1
local OTHER_TOWN, NEW_TOWN = 2, 3
local THEFT = 1
local MARRIED, DIVORCED = 3, 4
local DAY = 24

-- Asks bench_scenarios_guest, the second mod, to do something.
local answered
fablex.events.on("fablex.bench.scenario_guest_done", function(reply) answered = reply.what end)

local function guest(what)
  answered = nil
  fablex.events.emit("fablex.bench.scenario_guest", { what = what })
  world.wait(function() return answered == what end, "the second test mod did not answer")
end

local function labels(town)
  local list = {}
  for i = 1, call("reputation.label_count", town) do
    list[i] = call("reputation.label", town, i - 1)
  end
  return list
end

world.check("scenarios.growing_up", function()
  local child = must("hero.handle")
  must("looks.set", HERO, BODY, 71)
  must("looks.set", HERO, MORPH, 72)
  must("progress.upgrade_weapon")
  local level = call("progress.weapon_level")
  must("story.grow_up")
  bench.expect(call("people.id", child) == 0, "a handle still points at the child")
  bench.expect(call("people.id", call("hero.handle")) == HERO, "the adult cannot be found")
  bench.expect(call("progress.weapon_level") == level, "the weapon upgrade is gone")
  for look, value in pairs({ [BODY] = 71, [MORPH] = 72 }) do
    must("looks.set", HERO, look, value)
    bench.expect(call("looks.get", HERO, look) == value, "a look cannot be set again")
  end
end)

world.check("scenarios.chicken_with_a_new_body", function()
  local enemy = must("combat.spawn", SKELETON, 100)
  must("looks.set", enemy, BODY, 71)
  must("magic.equip", 1, BEFOWL)
  must("magic.cast", 1, enemy, 0)
  bench.expect(call("looks.visible_body", enemy) == 0, "the new body sticks to the chicken")
  world.wait(function() return call("magic.chicken", enemy) == 0 end, "it stays a chicken")
  bench.expect(call("looks.visible_body", enemy) == 71, "the new body did not come back")
end)

world.check("scenarios.god_mode_and_a_scripted_defeat", function()
  must("combat.set_god_mode", 1)
  must("story.scripted_defeat")
  bench.expect(call("combat.health", HERO) == 1, "god mode stopped the scripted defeat")
  must("story.advance")
  bench.expect(call("combat.god_mode") == 1, "god mode is off after the scripted defeat")
end)

world.check("scenarios.rent_day_twice", function()
  must("property.buy", RENTED_HOME)
  must("clock.advance", DAY)
  must("save.save", world.SLOT)
  local rents = world.watch("property.on_rent")
  local saved = call("hero.gold")
  must("clock.advance", DAY)
  local after = call("hero.gold")
  must("save.load", world.SLOT)
  bench.expect(call("hero.gold") == saved, "the reload kept the rent of a day that is gone")
  must("clock.advance", DAY)
  bench.expect(call("hero.gold") == after, "the same day paid another amount the second time")
  bench.expect(#rents == 2, "each day did not pay rent exactly once")
end)

world.check("scenarios.spouse_on_the_payroll", function()
  local people = world.people()
  local business, spouse = call("people.work", people[1]), people[2]
  must("business.buy", business)
  local staff = call("business.staff", business)
  local events = {}
  world.hook("family.on_relation", function(args, original)
    if args[3] == MARRIED then table.insert(events, "married") end
    if args[3] == DIVORCED then table.insert(events, "divorced") end
    return original()
  end)
  world.hook("business.on_staff", function(args, original)
    table.insert(events, args[3] == 1 and "hired" or "fired")
    return original()
  end)
  for _ = 1, MARRIED do must("family.next_step", spouse) end
  must("business.hire", business, spouse, 10)
  must("business.fire", business, spouse)
  must("family.divorce", spouse)
  bench.expect(
    world.equal(events, { "married", "hired", "fired", "divorced" }),
    "the four events did not come once each, in order"
  )
  bench.expect(call("business.staff", business) == staff, "the payroll has another length")
  bench.expect(call("business.wage", business, spouse) == 0, "the spouse is still on the payroll")
end)

world.check("scenarios.death_of_a_tenant", function()
  local people, children = world.people()
  local tenant, child = people[1], children[1]
  local home, business = call("people.home", tenant), call("people.work", tenant)
  bench.expect(call("family.parent", child) == tenant, "the tenant is not the child's parent")
  must("property.buy", home)
  must("business.buy", business)
  must("combat.finisher", tenant)
  bench.expect(call("property.tenant", home) == 0, "a dead person rents the home")
  bench.expect(call("business.wage", business, tenant) == 0, "a dead person is on the payroll")
  bench.expect(call("family.parent", child) == 0, "a dead person is still a parent")
  must("clock.advance", 5 * DAY)
  local next_tenant = call("property.tenant", home)
  bench.expect(call("combat.alive", tenant) == 0, "the dead tenant is alive again")
  bench.expect(next_tenant ~= 0, "nobody moved into the empty home")
  bench.expect(
    not world.has(people, next_tenant),
    "the new tenant has the ID of someone who lived here before"
  )
end)

world.check("scenarios.reload_before_the_fine", function()
  local town = call("area.town")
  local person = world.people()[1]
  must("crime.commit", town, THEFT)
  local function values()
    local list = labels(town)
    table.insert(list, call("hero.gold"))
    table.insert(list, call("crime.bounty", town))
    table.insert(list, call("people.opinion", person))
    return list
  end
  local before = values()
  must("save.save", world.SLOT)
  must("crime.pay", town)
  must("save.load", world.SLOT)
  bench.expect(world.equal(values(), before), "gold, bounty, label and opinion did not all go back")
end)

world.check("scenarios.crier_at_the_limit", function()
  local town = call("area.town")
  -- What a mod could keep for each label. It follows the label through the events.
  local notes = {}
  world.hook("reputation.on_label", function(args, original)
    local _, old, new = table.unpack(args)
    if new ~= 0 then notes[new] = notes[old] or "note " .. new end
    if old ~= 0 then notes[old] = nil end
    return original()
  end)
  for label = 1, 6 do must("reputation.add_label", town, label) end
  must("reputation.town_crier", town, 4, 7)
  local now = labels(town)
  bench.expect(#now == 6, "the town does not have six labels")
  bench.expect(notes[7] == "note 4", "the mod's note did not follow the replaced label")
  for _, label in ipairs(now) do
    bench.expect(notes[label] ~= nil, "a label lost its note")
    notes[label] = nil
  end
  bench.expect(next(notes) == nil, "a note is left for a label that is gone")
end)

world.check("scenarios.price_pile_up", function()
  must("crime.commit", call("area.town"), THEFT)
  local price = call("shops.price", SHOP, ITEM) -- with the markup for a bad name
  local function halve(_, original) return original() // 2 end
  -- This mod loads first, so its hook gets the price the second mod made, whichever of the
  -- two was hooked first.
  local wanted = (price - 6) // 2
  local remove = world.hook("shops.price", halve)
  guest("discount")
  local own_first = call("shops.price", SHOP, ITEM)
  remove()
  world.hook("shops.price", halve)
  local guest_first = call("shops.price", SHOP, ITEM)
  guest("stop")
  bench.expect(own_first == wanted and guest_first == wanted, "the discounts do not follow load order")
  bench.expect(call("shops.price", SHOP, ITEM) == price // 2, "the second mod's discount is still on")
end)

world.check("scenarios.empty_town", function()
  local town = call("area.town")
  local before = world.people()
  for _, id in ipairs(before) do must("combat.finisher", id) end
  must("area.travel", OTHER_TOWN)
  must("clock.advance", 6 * DAY)
  must("area.travel", town)
  local after = world.people()
  for _, id in ipairs(after) do
    bench.expect(not world.has(before, id), "a new person is treated as an old one")
    bench.expect(call("combat.alive", id) == 1, "the town lists someone who is dead")
    bench.expect(call("people.opinion", id) == 0, "a new person already has an opinion")
  end
end)

world.check("scenarios.save_in_the_middle", function()
  local enemy = must("combat.spawn", SKELETON, 100)
  must("magic.equip", 1, LIFT)
  must("jobs.start", 1)
  must("jobs.strike", 100)
  must("magic.cast", 1, enemy, 0)
  bench.frames(5)
  local cooldown = call("magic.cooldown", 1)
  must("save.save", world.SLOT)
  local pay = must("jobs.finish")
  local gold = call("hero.gold")
  must("save.load", world.SLOT)
  bench.expect(call("magic.lifted", enemy) == 1, "the load dropped the lifted enemy")
  bench.expect(call("magic.cooldown", 1) == cooldown, "the load changed the cooldown")
  bench.expect(call("jobs.finish") == pay, "the job pays another amount after the load")
  bench.expect(call("hero.gold") == gold, "the job was paid twice")
  world.wait(function() return call("magic.lifted", enemy) == 0 end, "the enemy hangs in the air")
  world.wait(function() return call("magic.cooldown", 1) == 0 end, "the spell never cools down")
end)

world.check("scenarios.two_cheat_mods", function()
  local enemy = must("combat.spawn", SKELETON, 10000)
  local normal = must("combat.attack", HERO, enemy)
  local health = call("combat.health", HERO)
  world.hook("combat.on_damage", function(args, original)
    if args[2] == HERO then return 0 end
    return original(args[1], args[2], args[3] * 2)
  end)
  guest("cheat")
  local both = must("combat.attack", HERO, enemy)
  call("combat.attack", enemy, HERO)
  local safe = call("combat.health", HERO) == health
  guest("stop")
  bench.expect(both == normal * 2 * 3, "the two damage settings do not count once each")
  bench.expect(safe, "a hit took health in god mode")
  bench.expect(must("combat.attack", HERO, enemy) == normal * 2, "this mod's damage did not stay")
  call("combat.attack", enemy, HERO)
  bench.expect(call("combat.health", HERO) == health, "this mod's god mode did not stay")
end)

world.check("scenarios.new_region", function()
  local town = call("area.town")
  local before = world.people()
  local homes = {}
  for i, id in ipairs(before) do homes[i] = call("people.home", id) end
  must("area.open_region")
  must("area.travel", NEW_TOWN)
  for _, id in ipairs(world.people()) do
    bench.expect(not world.has(before, id), "someone in the new region has a known ID")
  end
  must("area.travel", town)
  bench.expect(world.equal(world.people(), before), "known people have other IDs")
  for i, id in ipairs(before) do
    bench.expect(call("people.home", id) == homes[i], "a known ID means someone else now")
  end
  bench.expect(call("shops.price", SHOP, 999) == 0, "an unknown item has a price")
  bench.expect(call("shops.buy", SHOP, 999) == 0, "an unknown item could be bought")
end)
