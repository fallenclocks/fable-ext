---
title: "fablex.input"
description: "Lua API reference for fablex.input."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Preview until verified in game — names, arguments, or return shapes may adjust once mapped to Fable, with release notes naming every replacement (see the [stability policy](/reference/stability/)).

Keybind subscriptions for hotkeys declared in `manifest.json` (`keybinds`). Respects user rebinds stored under `keybinds.<id>` (or `<id>`) in `FableExtMods/_config/<mod_id>.toml` and suppresses dispatch while the overlay captures keyboard focus.

## `fablex.input.on_keybind`

```text
fablex.input.on_keybind(id, fn) -> handle: integer
```

Subscribes `fn` to a keybind declared in this mod's `manifest.json` `keybinds` array. Fires on the frame thread whenever the player presses the bound chord while the overlay is not capturing keyboard input, respecting overrides in `keybinds.<id>`.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` | Keybind ID declared in `manifest.json` |
| `fn` | `fun(id: string)` |  |

**Returns:** `integer` handle (pass to `fablex.input.off_keybind`)

**Errors:** Raises an error if `id` is not declared in `manifest.json` `keybinds`, if `fn` is not a function, or if called inside a pure pipeline phase.

```lua
-- Requires `"keybinds": [{ "id": "toggle_hud", "label": "Toggle HUD", "default_key": "F6" }]` in manifest.json.
local handle = fablex.input.on_keybind("toggle_hud", function(id)
  fablex.log.info("triggered keybind: " .. id)
end)
```

## `fablex.input.off_keybind`

```text
fablex.input.off_keybind(handle) -> removed: boolean
```

Unregisters a handler returned by `fablex.input.on_keybind`.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `handle` | `integer` |  |

**Returns:** `boolean` removed

```lua
local removed = fablex.input.off_keybind(999)
fablex.log.info("removed: " .. tostring(removed))
```

## `fablex.input.keybind_label`

```text
fablex.input.keybind_label(id) -> string?
```

Returns the active chord label (for example `"Ctrl+F6"`) for one of this mod's keybinds, or `nil` if the keybind is unbound or undeclared.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` |  |

**Returns:** `string?`

```lua
local label = fablex.input.keybind_label("toggle_hud")
fablex.log.info("binding: " .. tostring(label or "unbound"))
```

## `fablex.input.list_keybinds`

```text
fablex.input.list_keybinds() -> FablexKeybindInfo[]
```

Lists every keybind declared in this mod's `manifest.json`, with its active chord.

**Returns:** `FablexKeybindInfo[]`

```lua
for _, kb in ipairs(fablex.input.list_keybinds()) do
  fablex.log.info(kb.id .. " = " .. tostring(kb.chord or "unbound"))
end
```

## Types

### `FablexKeybindInfo`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` | Keybind identifier from `manifest.json` `keybinds` |
| `label` | `string` | Human-readable display label |
| `chord` | `string` | may be nil; Currently active key chord (user override or default) |
| `default_chord` | `string` | may be nil; Default chord declared in `manifest.json` |
| `allow_gamepad_chord` | `boolean` | Whether gamepad chords are permitted |
