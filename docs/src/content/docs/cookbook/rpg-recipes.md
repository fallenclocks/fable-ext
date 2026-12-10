---
title: "Cookbook: UI, Shops, Meshes & Quests"
description: Copy-pasteable recipes across character meshes, DX12 UI overlays, economy shop pricing, and world quest hooks.
---

Practical recipes combining Tier 1 `.patch.json` edits, Tier 2 Lua 5.4 scripts, and the six capability-gated `0.x-experimental` RPG domains (`character`, `ui`, `economy`, `npc_social`, `combat`, `world`).

> **Parked for launch:** these domains are not available in-game yet (see [RPG Domains](/reference/rpg-domains/)). The recipes show the planned shape and run against `MockEngineBridge` in tests.

## Recipe 1: Character Meshes & Runtime Morph Weights (`character`)

Override a hero slot `.modelbin` via `assets/` and adjust `Mrph` morph weights from Lua when the `character` domain is available:

```lua
local fablex = require("fablex")

fablex.on_world_ready(function()
  local character = fablex.domains.character()
  if not character then return end

  character.set_morph_weight("hero_player", "athletic_build", 0.85)
  character.register_wardrobe_slot("hero_morph_unlocker:oakvale_coat", {
    slot = "Torso",
    model = "Media/Characters/Hero/oakvale_coat.modelbin",
  })
end)
```

## Recipe 2: Dynamic Shop Pricing & Vendor Stock (`economy`)

Use Tier 1 `.patch.json` for static base prices and Tier 2 `economy` hooks for reputation-scaled discounts:

```lua
local fablex = require("fablex")

fablex.on_register(function()
  local economy = fablex.domains.economy()
  if not economy then return end

  economy.on_calculate_item_price(function(ctx)
    if ctx.settlement == "bowerstone_market" and ctx.reputation >= 50 then
      return math.floor(ctx.base_price * 0.85)
    end
    return ctx.base_price
  end)
end)
```

## Recipe 3: HDR-Safe ImGui Overlay Panel (`ui`)

FableExt's `FableUiBridge` automatically adapts to SDR (`R8G8B8A8_UNORM`), HDR10 (`R10G10B10A2_UNORM`), and scRGB (`R16G16B16A16_FLOAT`) swapchains, filters for `DIRECT` command queues, and gates `WndProc`/RawInput/`XInput` when focused:

```lua
local fablex = require("fablex")

fablex.on_register(function()
  local ui = fablex.domains.ui()
  if not ui then return end

  ui.register_panel("guild_bounty_tracker:hud", {
    title = "Guild Bounties",
    toggle_keybind = "toggle_bounty_hud",
  }, function(draw)
    draw.text("Active Bounties: 3")
  end)
end)
```

## Recipe 4: Quest Stage Listeners & Co-Save Persistence (`world` + `npc_social`)

Track custom quest milestones inside `<save_slot>.fablex` without altering vanilla save binaries:

```lua
local fablex = require("fablex")

fablex.on_register(function()
  local world = fablex.domains.world()
  local social = fablex.domains.npc_social()
  if not world then return end

  world.on_quest_stage_changed("q_demon_door_oakvale", function(stage)
    fablex.cosave.set("oakvale_door_stage", stage)
    if social and stage >= 3 then
      social.set_settlement_trait("oakvale", "hero_respected", true)
    end
  end)
end)
```
