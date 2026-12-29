-- Flame Sword: adds a new item and gives one to the player.
-- Quick check in the mock game:  fablex run examples/new-item
--
-- The item itself is declared in content/items.json. This script only reads it back
-- and hands one to the player once the world is ready.

local SWORD = "flame-sword:flame_sword"

local sword = fablex.content.get(SWORD)
if sword then
  fablex.log.info(("Declared %s (copies %s, loot tier %s)"):format(
    sword.name, sword.template, tostring(sword.ext["loot/tier"])))
else
  -- FableExt leaves the item out when the game has no iron sword to copy.
  fablex.log.warn("The Flame Sword was not created on this game build")
end

function on_world_ready()
  if not sword then
    return
  end
  -- New items exist in the game only once FableExt has mapped its item table.
  if not (fablex.content.is_available() and fablex.inventory.is_available()) then
    fablex.log.warn("New items are not created on this game build yet")
    return
  end
  local total = fablex.inventory.add_item(SWORD, 1)
  fablex.log.info(("Gave the player a Flame Sword (now %d)"):format(total))
end
