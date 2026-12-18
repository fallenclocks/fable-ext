-- __NAME__ (__MOD_ID__): a FableExt Lua mod.
--
-- Quick check (mock game):  fablex run .
-- Edit it live:             fablex run . --watch   (save this file and it reloads)
-- Try it in Fable:          fablex dev --game "<Fable folder>"
-- Autocomplete:             open this folder in VS Code with the "Lua" extension (sumneko);
--                           the API types are in .fablex/types/fablex_api.lua.

-- Settings come from config.defaults.toml; players override them in
-- FableExtMods/_config/__MOD_ID__.toml.
local greeting = fablex.config.get("greeting", "Hello")

fablex.log.info(greeting .. " from __MOD_ID__!")

-- Called once the game world has loaded (and again after a hot reload).
function on_world_ready()
  fablex.log.info("The world is ready.")
end
