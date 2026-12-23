---
title: Input for native plugins
description: How a native plugin reads keys, the mouse and the wheel each frame, and keeps that input from the game while it is using it.
---

A native plugin can read the keyboard and mouse, and keep either of them from the game for as long as it needs. Use these functions instead of `GetAsyncKeyState`, `GetCursorPos` and `SetCursorPos`: while a mod or a FableExt window has the input, those Windows calls answer "nothing pressed" to everyone in the game process, plugins included.

Lua mods use [`fablex.input.on_keybind`](/reference/lua/input/) for keys and [overlay windows](/reference/overlay-windows/) for the mouse.

| Host function | Rust | C++ | What it does |
| :--- | :--- | :--- | :--- |
| `input_state` | `host.input()` | `host.input()` | Keys and buttons held, cursor position, movement and wheel this frame |
| `input_events` | `frame.events()` | `frame.events` | Every key, button and wheel change this frame, in order |
| `input_capture` | `host.capture_input(devices)` | `host.capture_input(devices)` | Keeps the keyboard, the mouse or both from the game |

All three are for the frame thread, so call them from `on_tick`. They were appended to `FablexHostApi` without a version bump: C plugins check `struct_size` first, as the wrappers do.

## Rust

```rust
use fablex_sdk::{vk, InputDevices, KeptHost, Modifiers, MouseButton, SdkError};

#[derive(Default)]
struct Editor {
    host: Option<KeptHost>,
    open: bool,
}

impl Editor {
    fn update(&mut self) -> Result<(), SdkError> {
        let Some(kept) = &self.host else { return Ok(()) };
        let host = kept.api()?;
        let Some(input) = host.input()? else {
            return Ok(()); // the overlay is off: no input here
        };
        if input.key_pressed(vk::F1 + 5) {
            self.open = !self.open; // F6
            if self.open {
                host.capture_input(InputDevices::MOUSE)?;
            } else {
                host.release_input()?;
            }
        }
        if self.open && input.button_pressed(MouseButton::Left) {
            let [_x, _y] = input.mouse_position();
        }
        if self.open && input.key_pressed_with(u16::from(b'Z'), Modifiers::CTRL) {
            // undo
        }
        Ok(())
    }
}
```

## C++

```cpp
#include "fablex.hpp"

class Editor : public fablex::Plugin {
 public:
  void on_tick(float) override {
    auto in = host().input();
    if (!in) return;  // the overlay is off: no input here
    if (in->key_pressed('G')) host().capture_input(FABLEX_INPUT_KEYBOARD | FABLEX_INPUT_MOUSE);
    if (in->key_pressed(0x1B)) host().release_input();
    if (in->button_down(FABLEX_MOUSE_RIGHT)) yaw_ += in->state.mouse_dx * 0.1f;
  }

 private:
  float yaw_ = 0;
};
FABLEX_PLUGIN(Editor, "world-editor")
```

## What you read

- **One picture per frame.** Everything stays the same until the next frame, however often you ask. A key tapped between two frames still shows up in the events. Key repeat is left out.
- **Keys** are Win32 virtual-key codes. Shift, Ctrl and Alt are `0x10`, `0x11` and `0x12`, whichever side is pressed.
- **The position** is in pixels from the top left of the game window's client area. Compare it with `client_width` and `client_height`, because the game may render at another size.
- **Movement** (`mouse_dx`, `mouse_dy`) goes on at the edge of the screen when the game reads raw input, which most games do. It is then in mouse counts, else in pixels. Use it to turn a camera.
- **Reading starts with your first call.** A key that is already held then counts once it is pressed again.
- **No input** (`ErrDomainUnavailable`, `None`, an empty `optional`) means the overlay is turned off or no frame has been drawn yet. `fablex run` gives an input where nobody presses anything.

## Windows come first

- A FableExt window or another mod's window that takes input gets all of it. Your plugin sees nothing of that device, and everything you had seen as held is released. `blocked` tells you so.
- Your own mod's Lua window shares: the plugin sees the mouse except when it is on the window, and the keyboard except when the player is typing in a text field.
- Keys that open a window, such as the console's, never reach a plugin.

## Keeping input from the game

`input_capture` replaces what your mod held before; `0` gives everything back.

- Capture only while you use it. The player cannot steer the game meanwhile.
- The game gets no presses, movement or wheel. Releases still reach it, so no key stays stuck.
- FableExt draws a cursor while a mod holds the mouse, because games hide theirs. Add `FABLEX_INPUT_HIDE_CURSOR` (`InputDevices::HIDE_CURSOR`) if you draw your own or only use the movement.
- To turn a camera with the mouse, add `FABLEX_INPUT_HOLD_CURSOR` (`InputDevices::HOLD_CURSOR`) while the player looks around, and call again without it afterwards. The cursor stays where it was, `mouse_x` and `mouse_y` stand still, and `mouse_dx` and `mouse_dy` go on. An open window that uses the mouse frees the cursor. FableExt from before this flag refuses the call with `ErrInvalidArg`, so fall back to the call without it.
- In Rust, `InputDevices::all()` is the keyboard and the mouse, without these two cursor options.
- While any mod holds the keyboard, manifest keybinds and `on_keybind` do not fire. Read your "close" key in the plugin.
- The controller is not covered: the game still gets it.
- Two mods can capture at once, and both see the input. Take the `input` [lease](/reference/leases/) to agree on one.
- The game gets its input back without your help when the plugin is suspended, quarantined, unloaded or off for the loaded save. When the plugin runs again, capture again. It also gets it back while no frames arrive for 3 seconds, and loses it again when they return.
