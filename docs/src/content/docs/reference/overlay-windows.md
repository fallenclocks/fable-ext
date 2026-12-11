---
title: Overlay windows
description: How interactive windows (the in-game console, a settings menu) register with the FableExt overlay, draw through WidgetUi, and take game input while open.
---

The FableExt overlay can show interactive windows that you click and type into while the game runs. The [in-game console](/reference/console/) is one. A settings menu is another. They all use the same pieces, all `0.x-experimental`:

- `WindowSpec` describes the window: a global id (`fablex.console`), a title, an optional toggle key, which input it takes while open, and its first-use size and position.
- `OverlayUiRegistry::register_window(mod_id, spec, draw)` registers it. `set_window_open`, `toggle_window` and `is_window_open` open and close it from code.
- `draw` is a `WindowDrawCallback`: `Fn(&mut dyn WidgetUi)`, called once per frame while the window is open.
- `WidgetUi` is the widget surface: text, buttons, checkboxes, sliders, combos, text fields with history, tabs, collapsing headers, child regions, tooltips, disabled sections, and a "press a key to bind it" call. Containers take a closure, so a window can never leave the UI half-built.

These live in `fablex-bridge-api` (`widgets.rs`, `overlay_ui.rs`) and do not expose Dear ImGui, so a window crate does not depend on it. `RecordingUi` draws headlessly for unit tests and can script clicks, typing, slider moves and key presses.

:::note
Windows are a Rust-level API for FableExt itself and companion crates for now. Native plugins can use the parked `ui` domain's text panels (`register_panel`); Lua mods have no panel or window API yet. A mod-facing window API will come later.
:::

## Example

```rust
use std::sync::Arc;
use fablex_bridge_api::{KeyChord, WidgetUi, WindowSpec};

let mut spec = WindowSpec::interactive("mytool.main", "My tool");
spec.toggle_key = Some(KeyChord::parse("F9")?);
let state = std::sync::Mutex::new(false);
registry.register_window("mytool", spec, Arc::new(move |ui: &mut dyn WidgetUi| {
    let mut on = state.lock().unwrap();
    if ui.checkbox("God mode", &mut on) {
        // apply the change
    }
}))?;
```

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

Mods that only need to block input without a window can still call `set_input_capture`; the effective capture is the union of that and every open window.
