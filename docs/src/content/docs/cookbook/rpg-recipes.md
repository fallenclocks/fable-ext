---
title: "Cookbook: UI, Shops, Meshes & Quests"
description: Copy-pasteable recipes across character meshes, DX12 UI overlays, economy shop pricing, and world quest hooks.
---

Practical recipes combining Tier 1 `.patch.json` edits, Tier 2 Lua 5.4 scripts, and the six capability-gated `0.x-experimental` RPG domains (`character`, `ui`, `economy`, `npc_social`, `combat`, `world`).

> **Parked for launch:** these domains are not available in-game yet (see [RPG Domains](/reference/rpg-domains/)). The recipes show the planned shape and run against `MockEngineBridge` in tests.

Every recipe follows the same pattern: `fablex` is a global, the domain is a table on `fablex.domains` that is `nil` when the game build does not offer it, and the code runs from a lifecycle function such as `on_world_ready`. Check for `nil` instead of listing the domain in `required_domains`.

## Recipe 1: Character Meshes & Morph Weights (`character`)

Override a hero slot `.modelbin` via `assets/`, register a wardrobe item and adjust a morph weight from Lua when the `character` domain is available:

```lua
local PLAYER = 0 -- entity handle; real handles come from the game once it is mapped

function on_world_ready()
  local character = fablex.domains.character
  if not character then return end

  character.set_morph_weight(PLAYER, "athletic_build", 0.85)
  character.register_wardrobe_item({
    namespaced_id = "hero_morph_unlocker:oakvale_coat",
    slot = "torso",
    model_vpath = "Media/Characters/Hero/oakvale_coat.modelbin",
  })
end
```

## Recipe 2: Dynamic Shop Pricing (`economy`)

Use Tier 1 `.patch.json` for static base prices and the `economy` price hook for reputation-scaled discounts. The handler changes `final_price` on the event:

```lua
function on_world_ready()
  local economy = fablex.domains.economy
  if not economy then return end

  economy.on_price_calc(function(ev)
    if ev.shop_id == "bowerstone_market" and ev.reputation_modifier >= 0.5 then
      ev.final_price = math.floor(ev.base_price * 0.85)
    end
  end)
end
```

## Recipe 3: React to Menus (`ui`)

The `ui` domain tells a mod when game menus open and close, and whether the FableExt overlay is on. Lua mods cannot draw their own windows yet; see [Overlay windows](/reference/overlay-windows/).

```lua
function on_world_ready()
  local ui = fablex.domains.ui
  if not ui then return end

  ui.on_menu_event(function(ev)
    if ev.menu_id == "pause" and ev.kind == "opened" then
      fablex.log.info("Pause menu opened; overlay on: " .. tostring(ui.is_overlay_enabled()))
    end
  end)
end
```

## Recipe 4: Quest Stage Listeners & Co-Save Persistence (`world` + `npc_social`)

Track custom quest milestones inside `<save_slot>.fablex` without altering vanilla save binaries:

```lua
function on_world_ready()
  local world = fablex.domains.world
  local social = fablex.domains.npc_social
  if not world then return end

  world.on_quest_stage(function(ev)
    if ev.quest_id ~= "q_demon_door_oakvale" then return end
    fablex.cosave.set("oakvale_door_stage", ev.new_stage)
    if social and ev.new_stage >= 3 then
      social.set_settlement_reputation("oakvale", 75)
    end
  end)
end
```
