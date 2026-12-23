//! Keyboard and mouse for native plugins: read what the player does this frame, and keep it
//! from the game while your mod is using it.
//!
//! ```no_run
//! # fn on_tick(kept: &fablex_sdk::KeptHost, editing: bool) -> Result<(), fablex_sdk::SdkError> {
//! use fablex_sdk::{vk, InputDevices, Modifiers, MouseButton};
//!
//! let host = kept.api()?;
//! let Some(input) = host.input()? else {
//!     return Ok(()); // the overlay is off, so there is no input to read
//! };
//! if editing {
//!     // The game does not see the mouse until `release_input`.
//!     host.capture_input(InputDevices::MOUSE)?;
//! }
//! if input.button_pressed(MouseButton::Left) {
//!     let [_x, _y] = input.mouse_position();
//! }
//! let _undo = input.key_pressed_with(u16::from(b'Z'), Modifiers::CTRL);
//! let _close = input.key_pressed(vk::ESCAPE);
//! # Ok(())
//! # }
//! ```

use fablex_abi::{
    FablexInputEvent, FablexInputState, FablexStatus, FablexStr, FABLEX_INPUT_EVENT_BUTTON_DOWN,
    FABLEX_INPUT_EVENT_BUTTON_UP, FABLEX_INPUT_EVENT_KEY_DOWN, FABLEX_INPUT_EVENT_KEY_UP,
    FABLEX_INPUT_EVENT_WHEEL, FABLEX_INPUT_HIDE_CURSOR, FABLEX_INPUT_HOLD_CURSOR,
    FABLEX_INPUT_KEYBOARD, FABLEX_INPUT_MOUSE, FABLEX_MOUSE_LEFT, FABLEX_MOUSE_MIDDLE,
    FABLEX_MOUSE_RIGHT, FABLEX_MOUSE_X1, FABLEX_MOUSE_X2,
};

use crate::error::SdkError;
use crate::host::HostApi;
use crate::keybind::Modifiers;

bitflags::bitflags! {
    /// Input devices, for [`HostApi::capture_input`] and [`InputFrame::captured`].
    ///
    /// `all()` is the keyboard and the mouse. The cursor options ([`Self::HIDE_CURSOR`],
    /// [`Self::HOLD_CURSOR`]) are never part of it: add them by name.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct InputDevices: u32 {
        /// The keyboard.
        const KEYBOARD = FABLEX_INPUT_KEYBOARD;
        /// Mouse position, buttons and wheel.
        const MOUSE = FABLEX_INPUT_MOUSE;
    }
}

// Outside the macro, so that `all()` does not turn them on.
impl InputDevices {
    /// With [`Self::MOUSE`]: FableExt draws no cursor, because the mod draws its own or
    /// uses only [`InputFrame::mouse_motion`].
    pub const HIDE_CURSOR: Self = Self::from_bits_retain(FABLEX_INPUT_HIDE_CURSOR);
    /// With [`Self::MOUSE`]: the cursor stays where it is while
    /// [`InputFrame::mouse_motion`] goes on, to turn a camera. FableExt from before this
    /// flag refuses it.
    pub const HOLD_CURSOR: Self = Self::from_bits_retain(FABLEX_INPUT_HOLD_CURSOR);
}

/// A mouse button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum MouseButton {
    /// Left button.
    Left = FABLEX_MOUSE_LEFT,
    /// Right button.
    Right = FABLEX_MOUSE_RIGHT,
    /// Middle button (the wheel).
    Middle = FABLEX_MOUSE_MIDDLE,
    /// First side button.
    X1 = FABLEX_MOUSE_X1,
    /// Second side button.
    X2 = FABLEX_MOUSE_X2,
}

impl MouseButton {
    fn from_code(code: u32) -> Option<Self> {
        [Self::Left, Self::Right, Self::Middle, Self::X1, Self::X2]
            .into_iter()
            .find(|b| *b as u32 == code)
    }
}

/// One change during a frame, from [`InputFrame::events`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InputEvent {
    /// A key went down (once; key repeat is left out) or up.
    Key {
        /// Virtual-key code, see [`crate::vk`].
        key: u16,
        /// `true` for down.
        down: bool,
        /// Modifiers held at the time.
        modifiers: Modifiers,
    },
    /// A mouse button went down or up.
    Button {
        /// Which one.
        button: MouseButton,
        /// `true` for down.
        down: bool,
        /// Modifiers held at the time.
        modifiers: Modifiers,
        /// Cursor position at the time, in client pixels.
        position: [f32; 2],
    },
    /// The wheel moved.
    Wheel {
        /// Notches (`[sideways, up]`).
        notches: [f32; 2],
        /// Modifiers held at the time.
        modifiers: Modifiers,
    },
}

impl InputEvent {
    fn from_raw(ev: &FablexInputEvent) -> Option<Self> {
        let modifiers = Modifiers::from_bits_truncate(ev.modifiers as u8);
        Some(match ev.kind {
            FABLEX_INPUT_EVENT_KEY_DOWN | FABLEX_INPUT_EVENT_KEY_UP => Self::Key {
                key: u16::try_from(ev.code).ok()?,
                down: ev.kind == FABLEX_INPUT_EVENT_KEY_DOWN,
                modifiers,
            },
            FABLEX_INPUT_EVENT_BUTTON_DOWN | FABLEX_INPUT_EVENT_BUTTON_UP => Self::Button {
                button: MouseButton::from_code(ev.code)?,
                down: ev.kind == FABLEX_INPUT_EVENT_BUTTON_DOWN,
                modifiers,
                position: [ev.x, ev.y],
            },
            FABLEX_INPUT_EVENT_WHEEL => Self::Wheel {
                notches: [ev.x, ev.y],
                modifiers,
            },
            // A kind added by a newer FableExt.
            _ => return None,
        })
    }
}

/// Keyboard and mouse as this mod sees them this frame, from [`HostApi::input`].
#[derive(Debug, Clone, PartialEq)]
pub struct InputFrame {
    state: FablexInputState,
    events: Vec<InputEvent>,
}

impl InputFrame {
    /// Every change this frame, in order.
    #[must_use]
    pub fn events(&self) -> &[InputEvent] {
        &self.events
    }

    /// `true` while `key` (see [`crate::vk`]) is held.
    #[must_use]
    pub fn key_down(&self, key: u16) -> bool {
        self.state
            .keys_down
            .get(usize::from(key / 64))
            .is_some_and(|w| w >> (key % 64) & 1 == 1)
    }

    /// `true` in the frame `key` goes down, whatever modifiers are held.
    #[must_use]
    pub fn key_pressed(&self, key: u16) -> bool {
        self.key_event(key, true)
    }

    /// `true` in the frame `key` goes down with exactly `modifiers` held.
    #[must_use]
    pub fn key_pressed_with(&self, key: u16, modifiers: Modifiers) -> bool {
        self.events.contains(&InputEvent::Key {
            key,
            down: true,
            modifiers,
        })
    }

    /// `true` in the frame `key` comes up.
    #[must_use]
    pub fn key_released(&self, key: u16) -> bool {
        self.key_event(key, false)
    }

    fn key_event(&self, want: u16, want_down: bool) -> bool {
        self.events.iter().any(
            |e| matches!(e, InputEvent::Key { key, down, .. } if *key == want && *down == want_down),
        )
    }

    /// `true` while `button` is held.
    #[must_use]
    pub fn button_down(&self, button: MouseButton) -> bool {
        self.state.buttons_down >> (button as u32) & 1 == 1
    }

    /// `true` in the frame `button` goes down.
    #[must_use]
    pub fn button_pressed(&self, button: MouseButton) -> bool {
        self.button_event(button, true)
    }

    /// `true` in the frame `button` comes up.
    #[must_use]
    pub fn button_released(&self, button: MouseButton) -> bool {
        self.button_event(button, false)
    }

    fn button_event(&self, want: MouseButton, want_down: bool) -> bool {
        self.events.iter().any(|e| {
            matches!(e, InputEvent::Button { button, down, .. }
                if *button == want && *down == want_down)
        })
    }

    /// Cursor position in pixels from the top left of the game window's client area.
    #[must_use]
    pub fn mouse_position(&self) -> [f32; 2] {
        [self.state.mouse_x, self.state.mouse_y]
    }

    /// Mouse movement this frame (`[right, down]`). It goes on at the edge of the screen when the
    /// game reads raw input; the unit is then mouse counts, else pixels.
    #[must_use]
    pub fn mouse_motion(&self) -> [f32; 2] {
        [self.state.mouse_dx, self.state.mouse_dy]
    }

    /// Wheel movement this frame in notches (`[sideways, up]`).
    #[must_use]
    pub fn wheel(&self) -> [f32; 2] {
        [self.state.wheel_x, self.state.wheel_y]
    }

    /// Size of the game window's client area in pixels, to compare with
    /// [`Self::mouse_position`]. `[0, 0]` until the first frame is drawn.
    #[must_use]
    pub fn client_size(&self) -> [u32; 2] {
        [self.state.client_width, self.state.client_height]
    }

    /// Devices the game does not see now, whoever asked for it.
    #[must_use]
    pub fn captured(&self) -> InputDevices {
        InputDevices::from_bits_truncate(self.state.captured)
    }

    /// Devices a FableExt window is using, so this mod sees nothing of them.
    #[must_use]
    pub fn blocked(&self) -> InputDevices {
        InputDevices::from_bits_truncate(self.state.blocked)
    }
}

fn missing(field: &'static str) -> SdkError {
    SdkError::MissingFunctionPointer {
        context: "FablexHostApi (input)",
        field,
    }
}

fn failed(operation: &'static str, status: FablexStatus) -> SdkError {
    SdkError::HostStatus {
        operation,
        status,
        code: status.as_i32(),
    }
}

impl HostApi<'_> {
    /// Keyboard and mouse this frame, or `None` when there is no input to read (the overlay is
    /// off, or no frame has been drawn yet). Call it from `on_tick`; it works whether or not the
    /// mod captures input. A key held at the first call counts once it is pressed again.
    ///
    /// # Errors
    /// `ErrConflict` off the frame thread.
    #[allow(unsafe_code)]
    pub fn input(&self) -> Result<Option<InputFrame>, SdkError> {
        let read_state = self
            .raw()
            .input_state
            .ok_or_else(|| missing("input_state"))?;
        let read_events = self
            .raw()
            .input_events
            .ok_or_else(|| missing("input_events"))?;
        let mod_id = FablexStr::from_str(self.mod_id().unwrap_or(""));
        let mut state = FablexInputState::empty();
        // SAFETY: validated host vtable; `state` is writable and says its own size.
        match unsafe { read_state(self.raw().host_ctx, mod_id, &mut state) } {
            FablexStatus::Ok => {}
            FablexStatus::ErrDomainUnavailable => return Ok(None),
            s => return Err(failed("input_state", s)),
        }
        let mut raw = [FablexInputEvent::default(); 32].to_vec();
        loop {
            let mut count = 0usize;
            // SAFETY: validated host vtable; `raw` has room for `raw.len()` events.
            let status = unsafe {
                read_events(
                    self.raw().host_ctx,
                    mod_id,
                    raw.as_mut_ptr(),
                    raw.len(),
                    &mut count,
                )
            };
            match status {
                FablexStatus::Ok => {
                    raw.truncate(count);
                    break;
                }
                // The list does not change within a frame, so the second try always fits.
                FablexStatus::ErrBufferTooSmall if count > raw.len() => {
                    raw.resize(count, FablexInputEvent::default());
                }
                s => return Err(failed("input_events", s)),
            }
        }
        Ok(Some(InputFrame {
            state,
            events: raw.iter().filter_map(InputEvent::from_raw).collect(),
        }))
    }

    /// Keeps `devices` from the game until the next call; each call replaces the one before.
    /// Returns `false` when input is not available here (see [`Self::input`]).
    ///
    /// The host gives the input back when the plugin is suspended, quarantined, unloaded
    /// or off for the loaded save.
    ///
    /// # Errors
    /// `ErrConflict` off the frame thread.
    #[allow(unsafe_code)]
    pub fn capture_input(&self, devices: InputDevices) -> Result<bool, SdkError> {
        let f = self
            .raw()
            .input_capture
            .ok_or_else(|| missing("input_capture"))?;
        let mod_id = FablexStr::from_str(self.mod_id().unwrap_or(""));
        // SAFETY: validated host vtable; the string lives for the call.
        match unsafe { f(self.raw().host_ctx, mod_id, devices.bits()) } {
            FablexStatus::Ok => Ok(true),
            FablexStatus::ErrDomainUnavailable => Ok(false),
            s => Err(failed("input_capture", s)),
        }
    }

    /// Gives the game its input back.
    ///
    /// # Errors
    /// As [`Self::capture_input`].
    pub fn release_input(&self) -> Result<(), SdkError> {
        self.capture_input(InputDevices::empty()).map(|_| ())
    }
}
