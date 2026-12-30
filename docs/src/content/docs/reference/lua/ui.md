---
title: "fablex.ui"
description: "Lua API reference for fablex.ui."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Preview until verified in game. Names, arguments and return values may still change once we have checked them in Fable, and the release notes will list every replacement (see the [stability policy](/reference/stability/)).

Overlay windows for Lua mods. `create_window` returns a window object whose methods are listed below. This is not the parked `fablex.domains.ui`. Experimental until the day-one runbook has run on the real game (see the [stability policy](/reference/stability/)). See [Overlay windows](/reference/overlay-windows/#lua-mod-windows).

## `fablex.ui.is_available`

```text
fablex.ui.is_available() -> boolean
```

Whether the overlay is on, so windows will be shown. Windows created while it is off still work as objects but are never drawn.

**Returns:** `boolean`

```lua
if not fablex.ui.is_available() then
  fablex.log.info("overlay off: the cheat menu is hidden, hotkeys still work")
end
```

## `fablex.ui.create_window`

```text
fablex.ui.create_window(spec) -> FablexWindow
```

Creates a window. FableExt draws it from the widget list you give it with set_widgets.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `spec` | `FablexWindowSpec` |  |

**Returns:** `FablexWindow`

**Errors:** Raises an error for a missing or malformed `id` (a-z, 0-9, `_`, `-`, up to 32 characters), an id this mod already uses, an unknown `hotkey` name, `size`/`pos` outside 0 to 1, or a 17th window. A hotkey another window owns is dropped with a warning, and the window still works.

```lua
local win = fablex.ui.create_window{ id = "cheats", title = "Cheats", hotkey = "F7" }
```

## `FablexWindow:set_widgets`

```text
FablexWindow:set_widgets(widgets)
```

Replaces the widget list. Widgets that keep their id and type but leave out `value` keep their current value.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `widgets` | `FablexWidget[]` |  |

**Errors:** Raises an error naming the widget for an unknown `type`, a missing `label`, slider `min` not below `max`, an empty combo, a combo `value` out of range, a repeated `id`, a callback that is not a function, or more than 256 widgets. On error the previous list stays. A field the widget does not have is ignored, and the log names it.

```lua
local win = fablex.ui.create_window{ id = "cheats", title = "Cheats" }
win:set_widgets{
  { type = "label", id = "status", text = "Ready" },
  { type = "button", label = "Heal", on_click = function()
      fablex.player.set_health(fablex.player.get_max_health())
    end },
  { type = "checkbox", id = "god", label = "God mode", on_change = function(on)
      fablex.player.set_god_mode(on)
    end },
  { type = "slider", id = "dmg", label = "Damage", min = 0.5, max = 10, value = 1,
    on_change = function(v) fablex.player.set_damage_multiplier(v) end },
  { type = "separator" },
  { type = "combo", id = "item", label = "Item", items = { "fable:health_potion" } },
}
```

## `FablexWindow:get`

```text
FablexWindow:get(id) -> any
```

Current value of the widget with this id (label/input_text string, checkbox/selectable state, slider value, combo item number), or nil. Searches inside containers too.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` |  |

**Returns:** `any`

```lua
local win = fablex.ui.create_window{ id = "cheats" }
win:set_widgets{ { type = "checkbox", id = "god", label = "God mode" } }
local on = win:get("god")
```

## `FablexWindow:set`

```text
FablexWindow:set(id, value)
```

Sets a widget's value without calling its on_change. Searches inside containers too.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` |  |
| `value` | `any` |  |

**Errors:** Raises an error for an unknown id, a button or separator, or a value of the wrong type (labels take a string, checkboxes a boolean, sliders and combos a number).

```lua
local win = fablex.ui.create_window{ id = "cheats" }
win:set_widgets{ { type = "label", id = "status", text = "" } }
win:set("status", "Day " .. fablex.world.game_day())
```

## `FablexWindow:open`

```text
FablexWindow:open()
```

Shows the window.

```lua
local win = fablex.ui.create_window{ id = "welcome", title = "Welcome" }
win:open()
```

## `FablexWindow:close`

```text
FablexWindow:close()
```

Hides the window. It keeps its widgets and their values.

```lua
local win = fablex.ui.create_window{ id = "welcome", open = true }
win:close()
```

## `FablexWindow:toggle`

```text
FablexWindow:toggle() -> open: boolean
```

Shows the window if it is hidden, and hides it if it is shown. Returns true if it is now open.

**Returns:** `boolean` open

```lua
local win = fablex.ui.create_window{ id = "cheats" }
local open = win:toggle()
```

## `FablexWindow:is_open`

```text
FablexWindow:is_open() -> boolean
```

Whether the window is open.

**Returns:** `boolean`

```lua
local win = fablex.ui.create_window{ id = "cheats" }
if win:is_open() then
  fablex.log.debug("menu is open")
end
```

## `FablexWindow:is_shown`

```text
FablexWindow:is_shown() -> boolean
```

Whether the window is registered with the overlay (false when the overlay is off).

**Returns:** `boolean`

```lua
local win = fablex.ui.create_window{ id = "cheats" }
local shown = win:is_shown()
```

## `FablexWindow:destroy`

```text
FablexWindow:destroy()
```

Removes the window. The object does nothing afterwards.

```lua
local win = fablex.ui.create_window{ id = "tmp" }
win:destroy()
```

## Types

### `FablexWindowSpec`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` | Short id, unique within your mod (a-z, 0-9, '_', '-') |
| `title` | `string` | may be nil; Title bar text (default: the id) |
| `hotkey` | `string` | may be nil; Key that toggles the window, like "F7" or "Ctrl+K" |
| `open` | `boolean` | may be nil; Open right away (default false) |
| `capture_input` | `boolean` | may be nil; Keep keyboard, mouse and controller from the game while open (default true) |
| `size` | `number[]` | may be nil; {width, height} as fractions of the screen (default {0.3, 0.5}) |
| `pos` | `number[]` | may be nil; {x, y} of the top-left corner as fractions of the screen |

### `FablexWindow`

A window created with fablex.ui.create_window.

| Field | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` |  |
| `title` | `string` |  |
| `hotkey` | `string` | may be nil; The hotkey in effect (nil if none or if another window owns it) |

Methods: [`FablexWindow:set_widgets`](#fablexwindowset_widgets), [`FablexWindow:get`](#fablexwindowget), [`FablexWindow:set`](#fablexwindowset), [`FablexWindow:open`](#fablexwindowopen), [`FablexWindow:close`](#fablexwindowclose), [`FablexWindow:toggle`](#fablexwindowtoggle), [`FablexWindow:is_open`](#fablexwindowis_open), [`FablexWindow:is_shown`](#fablexwindowis_shown), [`FablexWindow:destroy`](#fablexwindowdestroy)

### `FablexWidget`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `type` | `"label"\|"button"\|"selectable"\|"checkbox"\|"slider"\|"combo"\|"input_text"\|"separator"\|"same_line"\|"collapsing_header"\|"tab_bar"\|"child"` |  |
| `id` | `string` | may be nil; Needed for win:get and win:set, and to keep a value across set_widgets calls |
| `label` | `string` | may be nil; Text next to the control (labels use `text`) |
| `text` | `string` | may be nil; Text of a label |
| `color` | `string\|number[]` | may be nil; Optional label color ("#RRGGBB", "#RRGGBBAA", or {r, g, b[, a]} in 0..1) |
| `tooltip` | `string` | may be nil; Shown while the mouse is over the widget |
| `disabled` | `boolean` | may be nil; Greyed out and not clickable |
| `value` | `boolean\|number\|string` | may be nil; Checkbox/selectable state, slider value, combo item number (from 1), or input_text string |
| `selected` | `boolean` | may be nil; Highlight state for selectable rows |
| `hint` | `string` | may be nil; Placeholder text for input_text |
| `enter_returns_true` | `boolean` | may be nil; Report Enter as submitted for input_text (default true) |
| `read_only` | `boolean` | may be nil; Prevent editing for input_text |
| `width` | `number` | may be nil; Optional width in pixels for input_text or child regions |
| `height` | `number` | may be nil; Optional height in pixels for child regions (default 160) |
| `border` | `boolean` | may be nil; Draw a border around child regions (default true) |
| `default_open` | `boolean` | may be nil; Whether a collapsing_header starts expanded (default true) |
| `widgets` | `FablexWidget[]` | may be nil; Child widgets for collapsing_header or child containers |
| `tabs` | `FablexTabSpec[]` | may be nil; Tab definitions for tab_bar containers |
| `min` | `number` | may be nil; Slider minimum |
| `max` | `number` | may be nil; Slider maximum |
| `integer` | `boolean` | may be nil; Slider moves in whole numbers |
| `items` | `string[]` | may be nil; Combo choices |
| `on_click` | `fun()` | may be nil; Button or selectable callback |
| `on_change` | `fun(value: any, extra?: any)` | may be nil; Checkbox, slider (when released), combo `(index, item)`, or input_text `(text, submitted)` callback |

### `FablexTabSpec`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `label` | `string` | Tab title |
| `widgets` | `FablexWidget[]` | Widgets shown while this tab is selected |
