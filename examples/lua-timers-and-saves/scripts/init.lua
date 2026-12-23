-- Timers and Saves: small patterns every Lua mod ends up needing.
-- Quick check in the mock game:  fablex run examples/lua-timers-and-saves --save-reload

-- Co-save: per-save storage only this mod can read. It is written next to the game save.
-- Read it here or in on_load. The script itself starts before the player's save is loaded.
local visits = 0
function on_world_ready()
  visits = (fablex.cosave.get("visits") or 0) + 1
  fablex.cosave.set("visits", visits)
  fablex.log.info(("Visit number %d in this save"):format(visits))
end

-- One-shot timer: runs once, half a second of game time from now.
fablex.after(0.5, function()
  fablex.log.info("Half a second has passed")
end, "session") -- Default: continues across loads until the VM is replaced or unloaded.

-- Repeating timer: keep the id to stop it later.
local beats = 0
local heartbeat
heartbeat = fablex.every(0.25, function()
  beats = beats + 1
  if beats == 3 then
    fablex.log.info("Three heartbeats, stopping the timer")
    fablex.cancel(heartbeat)
  end
end)

-- World work stops on a load, even when returning to the same save.
fablex.task(function()
  local total = 0
  for i = 1, 5 do
    total = total + i
    fablex.yield() -- continue next frame
  end
  fablex.log.info(("Task finished over several frames: total %d"):format(total))
end, "world")

-- Save hook: last chance to store state before the game writes its save.
function on_save()
  fablex.cosave.set("last_saved_visit", visits)
end
