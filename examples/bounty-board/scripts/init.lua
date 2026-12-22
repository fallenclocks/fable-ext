-- A library mod. Other mods call it through the interface "bounty-board/bounties"; it does
-- nothing on its own. The list lives in the co-save, so it travels with the player's save.

local function load()
  return fablex.cosave.get("bounties") or {}
end

-- Provide while the script loads, so the interface is there before any consumer asks for it.
fablex.interop.provide("bounties", "1.0.0", {
  -- post({ target = "Hobbe", reward = 50 }) adds or replaces a bounty.
  post = function(args)
    if type(args) ~= "table" or type(args.target) ~= "string" or type(args.reward) ~= "number" then
      error("post needs { target = string, reward = number }")
    end
    local bounties = load()
    bounties[args.target] = args.reward
    fablex.cosave.set("bounties", bounties)
    -- Tell everyone else, so no mod has to ask for the list every frame.
    fablex.events.emit("bounty-board.posted", { target = args.target, reward = args.reward })
    return true
  end,

  -- reward({ target = "Hobbe" }) returns the reward, or nil when there is no bounty.
  reward = function(args)
    return load()[args.target]
  end,
})

fablex.log.info("Bounty Board is ready")
