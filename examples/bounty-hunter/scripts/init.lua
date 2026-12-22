-- A mod that uses the Bounty Board library. The manifest lists the library under
-- `dependencies` and the interface under `requires_interfaces`, so FableExt loads Bounty Board
-- first, and does not load this mod when Bounty Board is missing or too old.

local bounties, err = fablex.interop.get("bounty-board/bounties", "^1.0")
if not bounties then
  fablex.log.warn("Bounty Board is not available: " .. err)
  return
end

fablex.events.on("bounty-board.posted", function(bounty)
  fablex.log.info(("New bounty: %s for %d gold"):format(bounty.target, bounty.reward))
end)

function on_world_ready()
  bounties.post({ target = "Hobbe", reward = 50 })
  fablex.log.info("A Hobbe is worth " .. bounties.reward({ target = "Hobbe" }))

  -- A bad call comes back as nil and a message. It does not raise an error here.
  local ok, why = bounties.post({ target = "Balverine" })
  if not ok then
    fablex.log.info("Refused: " .. why)
  end
end
