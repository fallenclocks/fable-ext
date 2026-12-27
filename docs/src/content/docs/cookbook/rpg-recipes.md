---
title: "RPG domain recipes (parked)"
description: Parked 0.x-experimental recipes across character meshes, menu events, economy shop pricing, and world quest hooks (not available at launch).
---

These recipes combine Tier 1 `.patch.json` edits, Tier 2 Lua scripts and the six `0.x-experimental` RPG domains (`character`, `ui`, `economy`, `npc_social`, `combat`, `world`).

:::caution[Parked: not available at launch]
The RPG domain recipes on this page are parked. These domains are not available in-game (see [RPG domains](/reference/rpg-domains/)). The recipes show the planned shape and run against `MockEngineBridge` in tests. Shop pricing will belong to a later gameplay framework mod, outside FableExt itself.
:::

Every recipe follows the same pattern. `fablex` is a global, and the domain is a table on `fablex.domains`, which is `nil` when the game build doesn't offer it. The code runs from a lifecycle function such as `on_world_ready`. Check for `nil` instead of listing the domain in `required_domains`.

## Recipe 1: Character meshes & morph weights (`character`)

Override a hero slot `.modelbin` via `assets/` and register a wardrobe item from Lua when the `character` domain is available. For morph weights, use [`fablex.morphs`](/cookbook/smooth-body-morphing/) instead of the domain's `set_morph_weight`, because it keeps one value per mod and saves it per actor.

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

## Recipe 2: Dynamic shop pricing (`economy`)

Use a Tier 1 `.patch.json` for fixed base prices and [`fablex.pipeline("economy.price")`](/reference/lua/pipeline/) for discounts that depend on reputation. Several economy mods then combine in any load order. (`fablex.domains.economy.on_price_calc` is read-only.)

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

## Recipe 3: React to menus (`ui`)

The parked `ui` domain tells a mod when game menus open and close, and whether the FableExt overlay is on. To draw your own Lua windows today, use [`fablex.ui`](/reference/lua/ui/) instead. See [Overlay windows](/reference/overlay-windows/).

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

## Recipe 4: Quest stage listeners & co-save persistence (`world` + `npc_social`)

Track your own quest milestones in the co-save, without changing the game's save files:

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
