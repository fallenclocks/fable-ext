---
title: "fablex.domains (parked)"
description: "Lua API reference for fablex.domains (parked)."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Parked (`0.x-experimental`). It is `nil` on launch builds (see the [stability policy](/reference/stability/)).

The six RPG domains. They are parked for launch (`0.x-experimental`): each one is a table that is `nil` when the game build does not offer it, which is every build today. Check for `nil` instead of listing a domain in `required_domains`. See [RPG domains](/reference/rpg-domains/).

## `fablex.domains.character.set_slot_mesh`

```text
fablex.domains.character.set_slot_mesh(entity, slot, model_vpath)
```

Shows `model_vpath` in an equipment slot of `entity`, replacing the slot's current mesh.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `entity` | `integer` |  |
| `slot` | `FablexCharacterSlot` |  |
| `model_vpath` | `string` |  |

**Errors:** Raises an error for an invalid path or slot, or when the game refuses the change.

```lua
local character = fablex.domains.character
if character then
  character.set_slot_mesh(0, "torso", "Media/Characters/Hero/coat.modelbin")
end
```

## `fablex.domains.character.clear_slot_mesh`

```text
fablex.domains.character.clear_slot_mesh(entity, slot)
```

Removes a mesh set with `set_slot_mesh`, so the slot shows the game's own mesh again.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `entity` | `integer` |  |
| `slot` | `FablexCharacterSlot` |  |

```lua
local character = fablex.domains.character
if character then character.clear_slot_mesh(0, "torso") end
```

## `fablex.domains.character.get_slot_mesh`

```text
fablex.domains.character.get_slot_mesh(entity, slot) -> string?
```

The mesh path set on a slot with `set_slot_mesh`, or nil.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `entity` | `integer` |  |
| `slot` | `FablexCharacterSlot` |  |

**Returns:** `string?`

```lua
local character = fablex.domains.character
local mesh = character and character.get_slot_mesh(0, "torso")
```

## `fablex.domains.character.set_morph_weight`

```text
fablex.domains.character.set_morph_weight(entity, morph_id, weight)
```

Sets a body morph weight on `entity`.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `entity` | `integer` |  |
| `morph_id` | `string` |  |
| `weight` | `number` |  |

```lua
local character = fablex.domains.character
if character then character.set_morph_weight(0, "athletic_build", 0.8) end
```

## `fablex.domains.character.get_morph_weight`

```text
fablex.domains.character.get_morph_weight(entity, morph_id) -> number
```

Reads a body morph weight of `entity`.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `entity` | `integer` |  |
| `morph_id` | `string` |  |

**Returns:** `number`

```lua
local character = fablex.domains.character
local w = character and character.get_morph_weight(0, "athletic_build")
```

## `fablex.domains.character.register_wardrobe_item`

```text
fablex.domains.character.register_wardrobe_item(item)
```

Adds an item to the wardrobe list other mods and menus can pick from.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `item` | `FablexWardrobeItem` |  |

**Errors:** Raises an error for an invalid slot, item ID or path.

```lua
local character = fablex.domains.character
if character then
  character.register_wardrobe_item({
    namespaced_id = "my_outfits:oakvale_coat",
    slot = "torso",
    model_vpath = "Media/Characters/Hero/oakvale_coat.modelbin",
  })
end
```

## `fablex.domains.character.list_wardrobe`

```text
fablex.domains.character.list_wardrobe() -> FablexWardrobeItem[]
```

Every wardrobe item registered this session, by any mod.

**Returns:** `FablexWardrobeItem[]`

```lua
local character = fablex.domains.character
local items = character and character.list_wardrobe() or {}
```

## `fablex.domains.ui.is_overlay_enabled`

```text
fablex.domains.ui.is_overlay_enabled() -> boolean
```

Whether the FableExt overlay is on (`ui.overlay_enabled` in the runtime config).

**Returns:** `boolean`

```lua
local ui = fablex.domains.ui
local on = ui and ui.is_overlay_enabled()
```

## `fablex.domains.ui.set_input_capture`

```text
fablex.domains.ui.set_input_capture(state)
```

Asks the overlay to take keyboard, mouse or gamepad input away from the game.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `state` | `FablexInputCaptureState` |  |

```lua
local ui = fablex.domains.ui
if ui then ui.set_input_capture({ keyboard = true, mouse = true }) end
```

## `fablex.domains.ui.get_input_capture`

```text
fablex.domains.ui.get_input_capture() -> FablexInputCaptureState
```

Which input the overlay currently takes from the game.

**Returns:** `FablexInputCaptureState`

```lua
local ui = fablex.domains.ui
local capture = ui and ui.get_input_capture()
```

## `fablex.domains.ui.on_menu_event`

```text
fablex.domains.ui.on_menu_event(callback) -> handle: integer
```

Calls `callback` when a game menu opens or closes.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `callback` | `fun(ev: FablexMenuEvent)` |  |

**Returns:** `integer` handle

```lua
local ui = fablex.domains.ui
if ui then
  ui.on_menu_event(function(ev)
    fablex.log.info(ev.menu_id .. " " .. ev.kind)
  end)
end
```

## `fablex.domains.economy.on_price_calc`

```text
fablex.domains.economy.on_price_calc(callback, priority?) -> handle: integer
```

Observes shop item pricing (read-only). To modify prices, use `fablex.pipeline("economy.price")`.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `callback` | `fun(ev: FablexPriceCalcEvent): FablexHookControl?` |  |
| `priority` | `integer` | optional |

**Returns:** `integer` handle

**Errors:** Assigning fields on `ev` raises a Lua error; use `fablex.pipeline("economy.price")` to modify prices.

```lua
local economy = fablex.domains.economy
if economy then
  economy.on_price_calc(function(ev)
    fablex.log.info(ev.item_id .. " price: " .. tostring(ev.final_price))
  end)
end
```

## `fablex.domains.npc_social.set_memory_flag`

```text
fablex.domains.npc_social.set_memory_flag(npc_id, flag, value)
```

Stores a number an NPC remembers about the player under `flag`.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `npc_id` | `string` |  |
| `flag` | `string` |  |
| `value` | `integer` |  |

```lua
local social = fablex.domains.npc_social
if social then social.set_memory_flag("npc_barnum", "saved_by_player", 1) end
```

## `fablex.domains.npc_social.get_memory_flag`

```text
fablex.domains.npc_social.get_memory_flag(npc_id, flag) -> integer?
```

Reads a flag set with `set_memory_flag`, or nil.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `npc_id` | `string` |  |
| `flag` | `string` |  |

**Returns:** `integer?`

```lua
local social = fablex.domains.npc_social
local saved = social and social.get_memory_flag("npc_barnum", "saved_by_player")
```

## `fablex.domains.npc_social.set_settlement_reputation`

```text
fablex.domains.npc_social.set_settlement_reputation(settlement_id, reputation)
```

Sets the player's reputation in a settlement.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `settlement_id` | `string` |  |
| `reputation` | `number` |  |

```lua
local social = fablex.domains.npc_social
if social then social.set_settlement_reputation("oakvale", 75) end
```

## `fablex.domains.npc_social.get_settlement_reputation`

```text
fablex.domains.npc_social.get_settlement_reputation(settlement_id) -> number
```

The player's reputation in a settlement.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `settlement_id` | `string` |  |

**Returns:** `number`

```lua
local social = fablex.domains.npc_social
local rep = social and social.get_settlement_reputation("oakvale")
```

## `fablex.domains.npc_social.on_relationship_change`

```text
fablex.domains.npc_social.on_relationship_change(callback, priority?) -> handle: integer
```

Calls `callback` when an NPC's opinion of the player changes.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `callback` | `fun(ev: FablexNpcRelationshipEvent): FablexHookControl?` |  |
| `priority` | `integer` | optional |

**Returns:** `integer` handle

```lua
local social = fablex.domains.npc_social
if social then
  social.on_relationship_change(function(ev)
    fablex.log.info(ev.npc_id .. " affinity now " .. ev.current_affinity)
  end)
end
```

## `fablex.domains.combat.override_weapon_stat`

```text
fablex.domains.combat.override_weapon_stat(weapon_id, stat_name, value)
```

Overrides one stat of a weapon type for this session.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `weapon_id` | `string` |  |
| `stat_name` | `string` |  |
| `value` | `number` |  |

```lua
local combat = fablex.domains.combat
if combat then combat.override_weapon_stat("sword_iron", "damage", 40) end
```

## `fablex.domains.combat.get_weapon_stat_override`

```text
fablex.domains.combat.get_weapon_stat_override(weapon_id, stat_name) -> number?
```

The value set with `override_weapon_stat`, or nil.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `weapon_id` | `string` |  |
| `stat_name` | `string` |  |

**Returns:** `number?`

```lua
local combat = fablex.domains.combat
local dmg = combat and combat.get_weapon_stat_override("sword_iron", "damage")
```

## `fablex.domains.combat.on_damage`

```text
fablex.domains.combat.on_damage(callback, priority?) -> handle: integer
```

Observes combat damage before it is applied (read-only). To modify damage, use `fablex.pipeline("combat.damage")`.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `callback` | `fun(ev: FablexCombatDamageEvent): FablexHookControl?` |  |
| `priority` | `integer` | optional |

**Returns:** `integer` handle

**Errors:** Assigning fields on `ev` raises a Lua error; use `fablex.pipeline("combat.damage")` to modify damage.

```lua
local combat = fablex.domains.combat
if combat then
  combat.on_damage(function(ev)
    if ev.is_critical then
      fablex.log.info("critical hit for " .. tostring(ev.final_damage))
    end
  end)
end
```

## `fablex.domains.world.set_quest_stage`

```text
fablex.domains.world.set_quest_stage(quest_id, stage)
```

Moves a quest to `stage`.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `quest_id` | `FablexQuestId` |  |
| `stage` | `integer` |  |

```lua
local world = fablex.domains.world
if world then world.set_quest_stage("q_demon_door_oakvale", 2) end
```

## `fablex.domains.world.get_quest_stage`

```text
fablex.domains.world.get_quest_stage(quest_id) -> integer?
```

A quest's current stage, or nil if the quest is unknown.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `quest_id` | `FablexQuestId` |  |

**Returns:** `integer?`

```lua
local world = fablex.domains.world
local stage = world and world.get_quest_stage("q_demon_door_oakvale")
```

## `fablex.domains.world.set_time_of_day`

```text
fablex.domains.world.set_time_of_day(hours)
```

Sets the time of day, in hours.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `hours` | `number` |  |

```lua
local world = fablex.domains.world
if world then world.set_time_of_day(21.5) end
```

## `fablex.domains.world.get_time_of_day`

```text
fablex.domains.world.get_time_of_day() -> number?
```

The time of day in hours, or nil when the game does not report one.

**Returns:** `number?`

```lua
local world = fablex.domains.world
local hours = world and world.get_time_of_day()
```

## `fablex.domains.world.set_weather_override`

```text
fablex.domains.world.set_weather_override(weather_id?)
```

Forces a weather; nil gives control back to the game.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `weather_id` | `string` | optional |

```lua
local world = fablex.domains.world
if world then world.set_weather_override("storm") end
```

## `fablex.domains.world.get_weather_override`

```text
fablex.domains.world.get_weather_override() -> string?
```

The weather set with `set_weather_override`, or nil.

**Returns:** `string?`

```lua
local world = fablex.domains.world
local weather = world and world.get_weather_override()
```

## `fablex.domains.world.mount_audio_override`

```text
fablex.domains.world.mount_audio_override(cue_vpath, override_vpath) -> handle: integer
```

Plays `override_vpath` wherever the game plays the sound cue `cue_vpath`.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `cue_vpath` | `string` |  |
| `override_vpath` | `string` |  |

**Returns:** `integer` handle

**Errors:** Raises an error for an invalid path.

```lua
local world = fablex.domains.world
if world then
  world.mount_audio_override("Audio/Music/oakvale_day.wem", "Audio/Music/my_theme.wem")
end
```

## `fablex.domains.world.on_quest_stage`

```text
fablex.domains.world.on_quest_stage(callback, priority?) -> handle: integer
```

Calls `callback` when any quest changes stage.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `callback` | `fun(ev: FablexQuestStageEvent): FablexHookControl?` |  |
| `priority` | `integer` | optional |

**Returns:** `integer` handle

```lua
local world = fablex.domains.world
if world then
  world.on_quest_stage(function(ev)
    fablex.log.info(ev.quest_id .. " -> " .. ev.new_stage)
  end)
end
```

## `fablex.domains.world.on_demon_door`

```text
fablex.domains.world.on_demon_door(callback, priority?) -> handle: integer
```

Calls `callback` when the player opens or fails to open a demon door.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `callback` | `fun(ev: FablexDemonDoorEvent): FablexHookControl?` |  |
| `priority` | `integer` | optional |

**Returns:** `integer` handle

```lua
local world = fablex.domains.world
if world then
  world.on_demon_door(function(ev)
    if ev.unlocked then fablex.log.info("opened " .. ev.door_id) end
  end)
end
```

## Types

### `FablexWardrobeItem`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `namespaced_id` | `string` |  |
| `slot` | `FablexCharacterSlot` |  |
| `model_vpath` | `string` |  |
| `material_vpath` | `string` | may be nil |

### `FablexInputCaptureState`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `keyboard` | `boolean` | may be nil |
| `mouse` | `boolean` | may be nil |
| `gamepad` | `boolean` | may be nil |

### `FablexMenuEvent`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `menu_id` | `string` |  |
| `kind` | `FablexMenuEventKind` |  |

### `FablexPriceCalcEvent`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `shop_id` | `string` |  |
| `item_id` | `string` |  |
| `is_buying` | `boolean` |  |
| `base_price` | `integer` |  |
| `final_price` | `integer` |  |
| `reputation_modifier` | `number` |  |

### `FablexNpcRelationshipEvent`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `npc_id` | `string` |  |
| `relation_kind` | `string` |  |
| `affinity_delta` | `number` |  |
| `current_affinity` | `number` |  |

### `FablexCombatDamageEvent`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `attacker` | `integer` |  |
| `defender` | `integer` |  |
| `damage_kind` | `FablexDamageKind` |  |
| `base_damage` | `number` |  |
| `final_damage` | `number` |  |
| `is_critical` | `boolean` |  |

### `FablexQuestStageEvent`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `quest_id` | `FablexQuestId` |  |
| `previous_stage` | `integer` | may be nil |
| `new_stage` | `integer` |  |

### `FablexDemonDoorEvent`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `door_id` | `string` |  |
| `player` | `integer` |  |
| `unlocked` | `boolean` |  |

### `FablexCharacterSlot`

One of: `head`, `torso`, `hands`, `legs`, `hair`, `weapon`

### `FablexHookControl`

One of: `continue`, `stop_propagation`, `cancel`

### `FablexQuestId`

`string`

### `FablexMenuEventKind`

One of: `opened`, `closed`

### `FablexDamageKind`

One of: `melee`, `ranged`, `will_spell`, `environmental`, `other`
