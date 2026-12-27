---
title: "fablex.mod"
description: "Lua API reference for fablex.mod."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Stable from launch, because it doesn't depend on the game (see the [stability policy](/reference/stability/)).

Information about the loaded mods, for optional integrations with other mods.

## `fablex.mod.active_mods`

```text
fablex.mod.active_mods() -> string[]
```

IDs of every mod loaded this session, in load order.

**Returns:** `string[]`

```lua
fablex.log.info(#fablex.mod.active_mods() .. " mods loaded")
```

## `fablex.mod.is_mod_loaded`

```text
fablex.mod.is_mod_loaded(mod_id) -> boolean
```

Whether another mod is loaded, for optional integrations.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `mod_id` | `string` |  |

**Returns:** `boolean`

```lua
if fablex.mod.is_mod_loaded("bounty_board") then
  fablex.log.info("bounty board found; turning on the integration")
end
```

## `fablex.mod.plugin_state`

```text
fablex.mod.plugin_state(mod_id?) -> "running"|"suspended"|"quarantined"|"disabled"|nil
```

How the native plugin of a mod is doing: `"running"`, `"suspended"` (paused for a while after repeated errors), `"quarantined"` (off until the game restarts) or `"disabled"` (the mod is off for the loaded save). Returns nil when no plugin of that mod is loaded.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `mod_id` | `string` | optional; Defaults to this mod |

**Returns:** `"running"|"suspended"|"quarantined"|"disabled"|nil`

```lua
local state = fablex.mod.plugin_state("world_editor")
if state == "suspended" or state == "quarantined" then
  fablex.log.warn("the editor's plugin has failed (" .. state .. ")")
end
```

## `fablex.mod.has_domain`

```text
fablex.mod.has_domain(domain_name) -> boolean
```

Whether an RPG domain (`"character"`, `"ui"`, `"economy"`, `"npc_social"`, `"combat"`, `"world"`) is usable on this game build. Check before calling `fablex.domains.<name>`.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `domain_name` | `string` |  |

**Returns:** `boolean`

```lua
if fablex.mod.has_domain("world") then
  fablex.log.info("world domain available")
end
```
