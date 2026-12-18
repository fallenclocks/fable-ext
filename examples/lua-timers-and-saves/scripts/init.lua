-- Timers and Saves: small patterns every Lua mod ends up needing.
-- Quick check in the mock game:  fablex run examples/lua-timers-and-saves

-- Co-save: per-save storage only this mod can read. It is written next to the game save.
local visits = (fablex.cosave.get("visits") or 0) + 1
fablex.cosave.set("visits", visits)
fablex.log.info(("Visit number %d in this save"):format(visits))

-- One-shot timer: runs once, half a second of game time from now.
fablex.after(0.5, function()
  fablex.log.info("Half a second has passed")
end)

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

-- Frame task: long work split across frames so no single frame stalls.
fablex.task(function()
  local total = 0
  for i = 1, 5 do
    total = total + i
    fablex.yield() -- continue next frame
  end
  fablex.log.info(("Task finished over several frames: total %d"):format(total))
end)

-- Save hook: last chance to store state before the game writes its save.
function on_save()
  fablex.cosave.set("last_saved_visit", visits)
end
