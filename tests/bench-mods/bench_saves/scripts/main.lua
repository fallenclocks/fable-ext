-- Notes the gold and the clock in this mod's own save data whenever the game saves. After a
-- load, the notes must match the game again: then the data came from the save that was loaded.
-- FableExt cannot make the game save or load yet, so this watches the saves someone makes.
local GOLD = "fable:gold"

local watching = false
local loads = 0
local notes_made = {}
local problem

local function matches(note)
  local hours = fablex.world.game_time_hours()
  -- The clock may have moved a little since the load, but never backwards.
  return note.gold == fablex.inventory.get_count(GOLD)
    and hours >= note.hours - 0.01 and hours < note.hours + 0.5
end

function on_save()
  if not watching then return end
  local note = { gold = fablex.inventory.get_count(GOLD), hours = fablex.world.game_time_hours() }
  fablex.cosave.set("note", note)
  table.insert(notes_made, note)
end

function on_load()
  if not watching then return end
  local note = fablex.cosave.get("note")
  if note then
    loads = loads + 1
    if not matches(note) then problem = problem or "a load brought back the data of another save" end
    return
  end
  -- A save from before this run rightly has no data. One made during it must have some.
  for _, made in ipairs(notes_made) do
    if matches(made) then problem = problem or "a load lost the data of its save" end
  end
end

bench.check("saves.data_follows_save", function()
  watching, loads, notes_made, problem = true, 0, {}, nil
  for _ = 1, 1800 do
    bench.frames(1)
    if problem or loads >= 4 then break end
  end
  watching = false
  fablex.cosave.delete("note")
  bench.expect(not problem, problem)
  if loads == 0 then bench.skip("nobody saved and loaded while it watched") end
end)
