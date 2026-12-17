---
title: "RPG domain recipes (parked)"
description: Parked 0.x-experimental recipes across character meshes, menu events, economy shop pricing, and world quest hooks (not available at launch).
---

Practical recipes combining Tier 1 `.patch.json` edits, Tier 2 Lua 5.4 scripts, and the six capability-gated `0.x-experimental` RPG domains (`character`, `ui`, `economy`, `npc_social`, `combat`, `world`).

:::caution[Parked: not available at launch]
The RPG domain recipes on this page are parked. These domains are not available in-game (see [RPG Domains](/reference/rpg-domains/)). The recipes show the planned shape and run against `MockEngineBridge` in tests. Shop pricing in particular belongs to a later gameplay framework mod, not to core.
:::

Every recipe follows the same pattern: `fablex` is a global, the domain is a table on `fablex.domains` that is `nil` when the game build does not offer it, and the code runs from a lifecycle function such as `on_world_ready`. Check for `nil` instead of listing the domain in `required_domains`.

## Recipe 1: Character Meshes & Morph Weights (`character`)

Override a hero slot `.modelbin` via `assets/` and register a wardrobe item from Lua when the `character` domain is available. For morph weights, use [`fablex.morphs`](/cookbook/smooth-body-morphing/) instead of the domain's `set_morph_weight`: it keeps one value per mod and saves it per actor.

```lua
local PLAYER = 1 -- EntityHandle::PLAYER; other handles come from the game once it is mapped

function on_world_ready()
  local character = fablex.domains.character
  if not character then return end

  -- Morph weights: fablex.morphs.set(PLAYER, "<mod_id>:<channel>", 0.85), see the link above.
  character.register_wardrobe_item({
    namespaced_id = "hero_morph_unlocker:oakvale_coat",
    slot = "torso",
    model_vpath = "Media/Characters/Hero/oakvale_coat.modelbin",
  })
end
```

## Recipe 2: Dynamic Shop Pricing (`economy`)

Use Tier 1 `.patch.json` for static base prices and [`fablex.pipeline("economy.price")`](/reference/lua/pipeline/) for reputation-scaled discounts so multiple economy mods compose independently of load order (`fablex.domains.economy.on_price_calc` is read-only):

```lua
function on_world_ready()
  local price = fablex.pipeline("economy.price")
  price:multiply(function(ev)
    if ev.shop_id == "bowerstone_market" and (ev.reputation_modifier or 0) >= 0.5 then
      return 0.85
    end
  end)
end
```

## Recipe 3: React to Menus (`ui`)

The parked `ui` domain tells a mod when game menus open and close, and whether the FableExt overlay is on. For drawing your own interactive Lua overlay windows today, use [`fablex.ui`](/reference/lua/ui/) instead; see [Overlay windows](/reference/overlay-windows/).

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
