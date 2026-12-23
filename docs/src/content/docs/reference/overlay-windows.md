---
title: Overlay windows
description: How interactive windows (the in-game console, a settings menu) register with the FableExt overlay, draw through WidgetUi, and take game input while open.
---

The FableExt overlay can show interactive windows that you click and type into while the game runs. The [in-game console](/reference/console/) is one. The [settings menu](/reference/settings-menu/) is another.

Writing a Lua mod? Skip to [Lua mod windows](#lua-mod-windows). The rest of this page covers the Rust window API and shared behavior.

Every window uses the same pieces, all `0.x-experimental`:

- `WindowSpec` describes the window: a global id (`fablex.console`), a title, an optional toggle key, which input it takes while open, and its first-use size and position.
- `OverlayUiRegistry::register_window(mod_id, spec, draw)` registers it. `set_window_open`, `toggle_window` and `is_window_open` open and close it from code.
- `draw` is a `WindowDrawCallback`: `Fn(&mut dyn WidgetUi)`, called once per frame while the window is open.
- `WidgetUi` is the widget surface: text, buttons, checkboxes, sliders, combos, text fields with history, tabs, collapsing headers, child regions, tooltips, disabled sections, and a "press a key to bind it" call. Containers take a closure, so a window can never leave the UI half-built.

These live in `fablex-bridge-api` (`widgets.rs`, `overlay_ui.rs`) and do not expose Dear ImGui, so a window crate does not depend on it. `RecordingUi` draws headlessly for unit tests and can script clicks, typing, slider moves and key presses.

:::note
Lua mods create windows with `fablex.ui.create_window` (see [Lua mod windows](#lua-mod-windows)). The Rust API below is for FableExt itself and companion crates. Native plugins have no window API yet: a native window ABI, CJK glyphs and modal dialogs come after launch.
:::

## Example

```rust
use std::sync::Arc;
use fablex_bridge_api::{KeyChord, WidgetUi, WindowSpec};

let mut spec = WindowSpec::interactive("mytool.main", "My tool");
spec.toggle_key = Some(KeyChord::parse("F8")?);
let state = std::sync::Mutex::new(false);
registry.register_window("mytool", spec, Arc::new(move |ui: &mut dyn WidgetUi| {
    let mut on = state.lock().unwrap();
    if ui.checkbox("God mode", &mut on) {
        // apply the change
    }
}))?;
```

## Lua mod windows

A Lua mod hands core a list of widgets. Core keeps the list and draws it every frame with `WidgetUi`, so no Lua runs on the render thread. Clicks and value changes are queued and reach the mod's callbacks at the start of its next tick, inside the normal Lua frame budget.

```lua
local win = fablex.ui.create_window{
  id = "cheats",          -- a-z, 0-9, '_', '-'; the overlay id is "<mod_id>.cheats"
  title = "Cheats",
  hotkey = "F7",          -- optional; same key names as below
  open = false,           -- optional, default false
  capture_input = true,   -- optional, default true (keyboard, mouse and controller)
  size = { 0.3, 0.5 },    -- optional, fractions of the screen
  pos = { 0.05, 0.2 },    -- optional, top-left corner
}
win:set_widgets{
  { type = "label", id = "status", text = "Ready" },
  { type = "button", label = "Heal", on_click = function() end },
  { type = "checkbox", id = "god", label = "God mode", value = false, on_change = function(on) end },
  { type = "slider", id = "dmg", label = "Damage", min = 0, max = 10, value = 1, integer = false,
    on_change = function(value) end },
  { type = "combo", id = "item", label = "Item", items = { "a", "b" }, value = 1,
    on_change = function(index, item) end },
  { type = "separator" },
}
```

- **Widgets.** `label` (`text`), `button` (`on_click()`), `checkbox` (`on_change(boolean)`), `slider` (`min`, `max`, optional `integer`; `on_change(number)` once, when the slider is released), `combo` (`items`, `value` is the item number from 1; `on_change(index, item)`), `separator`. Also `selectable`, `input_text`, and the layout widgets `same_line`, `collapsing_header`, `tab_bar` and `child`; a `label` can have a `color`. The [`fablex.ui` reference](/reference/lua/ui/) lists every field. Every widget may have `id`, `tooltip` and `disabled`.
- **Values live in core.** A change shows at once and `win:get(id)` returns it before the callback runs. `win:set(id, value)` changes a value (or a label's text) without calling `on_change`. When `set_widgets` is called again, a widget that keeps its `id` and type and leaves out `value` keeps its current value.
- **Methods.** `set_widgets`, `get`, `set`, `open`, `close`, `toggle`, `is_open`, `is_shown` (registered with the overlay) and `destroy`.
- **Limits.** 16 windows per mod, 256 widgets per window, 256 combo items, 1024 bytes per text. Widget ids must be unique in a window. A bad list raises an error naming the widget and leaves the previous list in place.
- **Hotkeys.** A hotkey another window already owns is dropped with a warning in the mod's log; the window still opens with `win:open()`.
- **Lifetime.** Windows are removed when the mod is unloaded, hot-reloaded or quarantined. With the overlay off, `fablex.ui.is_available()` is `false` and windows are inert objects: the calls work, nothing is drawn.
- **Mock game.** `fablex run` registers windows and lists them with their hotkeys, but draws nothing. Tests in Rust can draw them with `RecordingUi`.

## Keys

- Each toggle key belongs to one window. Registering a second window with the same key, or with Escape, is refused.
- Escape closes the most recently opened window that has `close_on_escape` set.
- Key names: `F1`-`F24`, `A`-`Z`, `0`-`9`, `Numpad0`-`Numpad9`, `Insert`, `Delete`, `Home`, `End`, `PageUp`, `PageDown`, `Pause`, `ScrollLock`, `Grave` (also `` ` `` or `~`), and punctuation names such as `Minus` and `Slash`, with optional `Ctrl+`, `Shift+`, `Alt+`, `Super+`. Modifiers must match exactly.

## Input while a window is open

The input a window's spec asks for is kept from the game while it is open (the console and settings windows take keyboard, mouse and controller):

- Keyboard and mouse messages go to the window instead of the game.
- Games that read raw input get neutral packets: no movement, and presses turned into releases.
- The cursor is released from the game's clip rectangle, and the game's cursor reads and moves are held so the camera does not turn.
- Key and button releases always reach the game, so a key held when the window opened does not stay stuck.
- If the overlay stops drawing (it was turned off, or the GPU stopped returning frames), open windows close after 3 seconds and the game gets its input back.

Lua windows choose this with `capture_input` in the `fablex.ui.create_window` spec (default `true`; set `false` for a window that should leave game input alone). The effective capture is the union of every open window's and of what native plugins hold ([Input for native plugins](/reference/plugin-input/)).
