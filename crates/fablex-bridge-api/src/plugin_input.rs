//! Keyboard and mouse for native plugins: what each mod sees, and what mods keep from the game.
//!
//! The game-window input layer pushes [`InputSignal`]s as they arrive, on whatever thread that
//! is. [`PluginInput::begin_frame`] turns them into one fixed picture per mod for the frame, so
//! two reads in one frame agree. An open window comes first: a mod sees nothing of a device that
//! another mod's window (or FableExt's own) is using, and of its own window only what the player
//! does outside it. Platform-free, so all of the rules are tested without a game.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use fablex_abi::{
    FablexInputEvent, FablexInputState, FABLEX_INPUT_EVENT_BUTTON_DOWN,
    FABLEX_INPUT_EVENT_BUTTON_UP, FABLEX_INPUT_EVENT_KEY_DOWN, FABLEX_INPUT_EVENT_KEY_UP,
    FABLEX_INPUT_EVENT_WHEEL, FABLEX_INPUT_HIDE_CURSOR, FABLEX_INPUT_HOLD_CURSOR,
    FABLEX_INPUT_KEYBOARD, FABLEX_INPUT_MOUSE, FABLEX_MODIFIER_ALT, FABLEX_MODIFIER_CTRL,
    FABLEX_MODIFIER_SHIFT, FABLEX_MODIFIER_SUPER,
};

use crate::domains::InputCaptureState;
use crate::widgets::vk;

/// Mods stop holding input when no frame has started for this long (a hang or a long load), and
/// hold it again when frames come back.
pub const CAPTURE_FRAME_TIMEOUT: Duration = Duration::from_secs(3);

/// More key, button and wheel changes than this in one frame are dropped, with everything released.
const MAX_SIGNALS_PER_FRAME: usize = 1024;

const KNOWN_CAPTURE_BITS: u32 = FABLEX_INPUT_KEYBOARD
    | FABLEX_INPUT_MOUSE
    | FABLEX_INPUT_HIDE_CURSOR
    | FABLEX_INPUT_HOLD_CURSOR;

/// One piece of input from the game window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InputSignal {
    /// A key went down or up (repeats may be sent; they are ignored).
    Key {
        /// Win32 virtual-key code.
        vk: u16,
        /// `true` for down.
        down: bool,
    },
    /// A mouse button (`FABLEX_MOUSE_*`) went down or up.
    Button {
        /// Button number.
        button: u8,
        /// `true` for down.
        down: bool,
    },
    /// The wheel moved, in notches (`[sideways, up]`).
    Wheel([f32; 2]),
    /// The cursor is here, in client pixels.
    CursorAt([f32; 2]),
    /// The cursor would have moved this far, in pixels, but is held in place.
    CursorPushed([f32; 2]),
    /// The mouse itself moved, in counts (raw input).
    RawMotion([f32; 2]),
    /// The window lost focus: nothing is held any more.
    ReleaseAll,
}

/// Who uses the keyboard and mouse this frame, as far as windows go.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WindowInputUse {
    /// Owners of the open windows that take the keyboard.
    pub keyboard_owners: Vec<String>,
    /// Owners of the open windows that take the mouse.
    pub mouse_owners: Vec<String>,
    /// The player is typing into a window.
    pub typing: bool,
    /// The cursor is on a window, or a drag that began on one is still going.
    pub mouse_on_window: bool,
}

impl WindowInputUse {
    fn blocked_for(&self, mod_id: &str) -> u32 {
        let other = |owners: &[String]| owners.iter().any(|o| o != mod_id);
        let mut bits = 0;
        if self.typing || other(&self.keyboard_owners) {
            bits |= FABLEX_INPUT_KEYBOARD;
        }
        if self.mouse_on_window || other(&self.mouse_owners) {
            bits |= FABLEX_INPUT_MOUSE;
        }
        bits
    }
}

#[derive(Default)]
struct View {
    state: FablexInputState,
    events: Vec<FablexInputEvent>,
}

impl View {
    fn key_is_down(&self, key: u16) -> bool {
        self.state
            .keys_down
            .get(usize::from(key / 64))
            .is_some_and(|w| w >> (key % 64) & 1 == 1)
    }

    fn modifiers(&self) -> u32 {
        let any = |keys: [u16; 3]| keys.iter().any(|k| self.key_is_down(*k));
        let mut bits = 0;
        if any([vk::CONTROL, vk::LCONTROL, vk::RCONTROL]) {
            bits |= FABLEX_MODIFIER_CTRL;
        }
        if any([vk::SHIFT, vk::LSHIFT, vk::RSHIFT]) {
            bits |= FABLEX_MODIFIER_SHIFT;
        }
        if any([vk::MENU, vk::LMENU, vk::RMENU]) {
            bits |= FABLEX_MODIFIER_ALT;
        }
        if any([vk::LWIN, vk::RWIN, vk::RWIN]) {
            bits |= FABLEX_MODIFIER_SUPER;
        }
        bits
    }

    fn key(&mut self, key: u16, down: bool) {
        if key >= 256 || self.key_is_down(key) == down {
            return;
        }
        self.state.keys_down[usize::from(key / 64)] ^= 1 << (key % 64);
        self.events.push(FablexInputEvent {
            kind: if down {
                FABLEX_INPUT_EVENT_KEY_DOWN
            } else {
                FABLEX_INPUT_EVENT_KEY_UP
            },
            code: u32::from(key),
            modifiers: self.modifiers(),
            x: 0.0,
            y: 0.0,
        });
    }

    fn button(&mut self, button: u8, down: bool, at: [f32; 2]) {
        if button >= 32 || (self.state.buttons_down >> button & 1 == 1) == down {
            return;
        }
        self.state.buttons_down ^= 1 << button;
        self.events.push(FablexInputEvent {
            kind: if down {
                FABLEX_INPUT_EVENT_BUTTON_DOWN
            } else {
                FABLEX_INPUT_EVENT_BUTTON_UP
            },
            code: u32::from(button),
            modifiers: self.modifiers(),
            x: at[0],
            y: at[1],
        });
    }

    fn release_keys(&mut self) {
        for key in 0..256u16 {
            self.key(key, false);
        }
    }

    fn release_buttons(&mut self, at: [f32; 2]) {
        for button in 0..32u8 {
            self.button(button, false, at);
        }
    }
}

#[derive(Default)]
struct Inner {
    /// Changes since the last frame, with the cursor position at the time.
    signals: Vec<(InputSignal, [f32; 2])>,
    cursor: Option<[f32; 2]>,
    client_size: [u32; 2],
    raw_motion_seen: bool,
    raw_motion: [f32; 2],
    cursor_motion: [f32; 2],
    /// Buttons the game window saw go down and not up yet.
    buttons_held: u32,
    /// Windows as of the last frame.
    windows: WindowInputUse,
    views: BTreeMap<String, View>,
    captures: BTreeMap<String, u32>,
    last_frame: Option<Instant>,
}

impl Inner {
    /// Frames are coming, so what mods hold counts.
    fn running_at(&self, now: Instant) -> bool {
        self.last_frame
            .is_some_and(|t| now.saturating_duration_since(t) < CAPTURE_FRAME_TIMEOUT)
    }

    fn push(&mut self, signal: InputSignal) {
        match signal {
            InputSignal::Button { button, down } if button < 32 => {
                self.buttons_held = self.buttons_held & !(1 << button) | u32::from(down) << button;
            }
            InputSignal::ReleaseAll => self.buttons_held = 0,
            _ => {}
        }
        match signal {
            InputSignal::CursorAt(at) => {
                if let Some(old) = self.cursor.replace(at) {
                    self.cursor_motion[0] += at[0] - old[0];
                    self.cursor_motion[1] += at[1] - old[1];
                }
            }
            InputSignal::CursorPushed([dx, dy]) => {
                self.cursor_motion[0] += dx;
                self.cursor_motion[1] += dy;
            }
            InputSignal::RawMotion([dx, dy]) => {
                self.raw_motion_seen = true;
                self.raw_motion[0] += dx;
                self.raw_motion[1] += dy;
            }
            _ if self.views.is_empty() => {}
            _ => {
                let at = self.cursor.unwrap_or_default();
                if self.signals.len() >= MAX_SIGNALS_PER_FRAME {
                    self.signals.clear();
                    self.signals.push((InputSignal::ReleaseAll, at));
                } else {
                    self.signals.push((signal, at));
                }
            }
        }
    }
}

impl std::fmt::Debug for PluginInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginInput")
            .field("available", &self.is_available())
            .field("captures", &self.lock().captures)
            .finish_non_exhaustive()
    }
}

/// Input shared between the game window and the mods that read it. See the module docs.
#[derive(Default)]
pub struct PluginInput {
    available: AtomicBool,
    has_readers: AtomicBool,
    inner: Mutex<Inner>,
}

impl PluginInput {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Set by the input layer: `true` while it is attached to the game window. `false` also
    /// ends every capture.
    pub fn set_available(&self, available: bool) {
        if self.available.swap(available, Ordering::AcqRel) && !available {
            let mut inner = self.lock();
            inner.captures.clear();
            inner.buttons_held = 0;
            inner.signals.clear();
            inner.signals.push((InputSignal::ReleaseAll, [0.0; 2]));
        }
    }

    /// `true` when mods can read input here.
    #[must_use]
    pub fn is_available(&self) -> bool {
        self.available.load(Ordering::Acquire)
    }

    /// `true` once a mod has read or captured input, so the input layer can skip work before.
    #[must_use]
    pub fn has_readers(&self) -> bool {
        self.has_readers.load(Ordering::Acquire)
    }

    /// Size of the game window's client area in pixels.
    pub fn set_client_size(&self, width: u32, height: u32) {
        self.lock().client_size = [width, height];
    }

    /// Adds one piece of input. Safe from any thread.
    pub fn push(&self, signal: InputSignal) {
        self.lock().push(signal);
    }

    /// Lets go of every held button that is not in `down` (bit `n`: button `n`) and returns
    /// those buttons. Windows sends no release for a button let go outside the game window.
    pub fn release_buttons_except(&self, down: u32) -> u32 {
        let mut inner = self.lock();
        let gone = inner.buttons_held & !down;
        for button in (0..32u8).filter(|b| gone >> b & 1 == 1) {
            inner.push(InputSignal::Button {
                button,
                down: false,
            });
        }
        gone
    }

    /// `true` while a button that went down in the game window has not come up.
    #[must_use]
    pub fn any_button_held(&self) -> bool {
        self.lock().buttons_held != 0
    }

    /// `true` once raw input has reported mouse movement, which goes on while the cursor stands
    /// still.
    #[must_use]
    pub fn has_raw_motion(&self) -> bool {
        self.lock().raw_motion_seen
    }

    /// Starts a frame: everything pushed since the last one becomes this frame's input.
    pub fn begin_frame(&self, now: Instant, windows: &WindowInputUse) {
        let mut guard = self.lock();
        let inner = &mut *guard;
        inner.last_frame = Some(now);
        inner.windows.clone_from(windows);
        let signals = std::mem::take(&mut inner.signals);
        let raw = std::mem::take(&mut inner.raw_motion);
        let moved = std::mem::take(&mut inner.cursor_motion);
        let motion = if inner.raw_motion_seen { raw } else { moved };
        let cursor = inner.cursor.unwrap_or_default();
        for (mod_id, view) in &mut inner.views {
            let blocked = windows.blocked_for(mod_id);
            let keyboard = blocked & FABLEX_INPUT_KEYBOARD == 0;
            let mouse = blocked & FABLEX_INPUT_MOUSE == 0;
            view.events.clear();
            view.state.blocked = blocked;
            [view.state.mouse_x, view.state.mouse_y] = cursor;
            [view.state.mouse_dx, view.state.mouse_dy] = if mouse { motion } else { [0.0; 2] };
            [view.state.wheel_x, view.state.wheel_y] = [0.0; 2];
            [view.state.client_width, view.state.client_height] = inner.client_size;
            if !keyboard {
                view.release_keys();
            }
            if !mouse {
                view.release_buttons(cursor);
            }
            for (signal, at) in &signals {
                match *signal {
                    InputSignal::Key { vk, down } if keyboard => view.key(vk, down),
                    InputSignal::Button { button, down } if mouse => view.button(button, down, *at),
                    InputSignal::Wheel([x, y]) if mouse => {
                        view.state.wheel_x += x;
                        view.state.wheel_y += y;
                        let modifiers = view.modifiers();
                        view.events.push(FablexInputEvent {
                            kind: FABLEX_INPUT_EVENT_WHEEL,
                            code: 0,
                            modifiers,
                            x,
                            y,
                        });
                    }
                    InputSignal::ReleaseAll => {
                        view.release_keys();
                        view.release_buttons(*at);
                    }
                    _ => {}
                }
            }
        }
    }

    fn with_view<R>(&self, mod_id: &str, f: impl FnOnce(&View) -> R) -> Option<R> {
        if !self.is_available() {
            return None;
        }
        let mut guard = self.lock();
        let inner = &mut *guard;
        if !inner.views.contains_key(mod_id) {
            // A key held right now counts for this mod only once it is pressed again.
            let mut view = View::default();
            [view.state.mouse_x, view.state.mouse_y] = inner.cursor.unwrap_or_default();
            [view.state.client_width, view.state.client_height] = inner.client_size;
            inner.views.insert(mod_id.to_owned(), view);
            self.has_readers.store(true, Ordering::Release);
        }
        inner.views.get(mod_id).map(f)
    }

    /// This frame's state for `mod_id`, or `None` when input is not available. The caller fills
    /// in `captured`.
    #[must_use]
    pub fn state(&self, mod_id: &str) -> Option<FablexInputState> {
        self.with_view(mod_id, |v| v.state)
    }

    /// Runs `f` on this frame's changes for `mod_id`; `None` when input is not available.
    pub fn with_events<R>(
        &self,
        mod_id: &str,
        f: impl FnOnce(&[FablexInputEvent]) -> R,
    ) -> Option<R> {
        self.with_view(mod_id, |v| f(&v.events))
    }

    /// Replaces what `mod_id` keeps from the game (`FABLEX_INPUT_*` bits; `0` for nothing).
    ///
    /// # Errors
    /// [`CaptureError`] for an unknown bit, or when input is not available (never for `0`).
    pub fn set_capture(&self, mod_id: &str, devices: u32) -> Result<(), CaptureError> {
        if devices & !KNOWN_CAPTURE_BITS != 0 {
            return Err(CaptureError::UnknownBits);
        }
        let holds = devices & (FABLEX_INPUT_KEYBOARD | FABLEX_INPUT_MOUSE) != 0;
        if !holds {
            self.lock().captures.remove(mod_id);
            return Ok(());
        }
        // Reading starts here too, so the first presses after the call are not missed.
        self.with_view(mod_id, |_| ())
            .ok_or(CaptureError::Unavailable)?;
        self.lock().captures.insert(mod_id.to_owned(), devices);
        Ok(())
    }

    /// Gives back what `mod_id` holds and forgets its view (suspended, quarantined, unloaded).
    pub fn release_mod(&self, mod_id: &str) {
        let mut inner = self.lock();
        inner.captures.remove(mod_id);
        inner.views.remove(mod_id);
        self.has_readers
            .store(!inner.views.is_empty(), Ordering::Release);
    }

    /// What mods together keep from the game at `now`.
    #[must_use]
    pub fn capture_at(&self, now: Instant) -> InputCaptureState {
        let inner = self.lock();
        if !inner.running_at(now) {
            return InputCaptureState::default();
        }
        let bits = inner.captures.values().fold(0, |a, b| a | b);
        InputCaptureState {
            keyboard: bits & FABLEX_INPUT_KEYBOARD != 0,
            mouse: bits & FABLEX_INPUT_MOUSE != 0,
            gamepad: false,
        }
    }

    /// `true` when the cursor must stay in place at `now`: a mod asked for it, and no window
    /// keeps the mouse from that mod.
    #[must_use]
    pub fn holds_cursor_at(&self, now: Instant) -> bool {
        const HOLD: u32 = FABLEX_INPUT_MOUSE | FABLEX_INPUT_HOLD_CURSOR;
        let inner = self.lock();
        inner.running_at(now)
            && inner.captures.iter().any(|(mod_id, bits)| {
                bits & HOLD == HOLD && inner.windows.blocked_for(mod_id) & FABLEX_INPUT_MOUSE == 0
            })
    }

    /// `true` when a mod that holds the mouse wants FableExt to draw a cursor.
    #[must_use]
    pub fn wants_cursor(&self) -> bool {
        self.lock()
            .captures
            .values()
            .any(|d| d & (FABLEX_INPUT_MOUSE | FABLEX_INPUT_HIDE_CURSOR) == FABLEX_INPUT_MOUSE)
    }
}

/// Why [`PluginInput::set_capture`] refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CaptureError {
    /// A bit that is not `FABLEX_INPUT_*`.
    #[error("unknown input device bit")]
    UnknownBits,
    /// The overlay is off or not attached to the game window yet.
    #[error("input is not available")]
    Unavailable,
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: u16 = b'W' as u16;

    fn key(vk: u16, down: bool) -> InputSignal {
        InputSignal::Key { vk, down }
    }

    fn button(down: bool) -> InputSignal {
        InputSignal::Button { button: 0, down }
    }

    struct Rig {
        input: PluginInput,
        windows: WindowInputUse,
        now: Instant,
    }

    impl Rig {
        fn new() -> Self {
            let input = PluginInput::default();
            input.set_available(true);
            assert!(input.state("me").is_some());
            Self {
                input,
                windows: WindowInputUse::default(),
                now: Instant::now(),
            }
        }
        fn frame(&mut self, signals: &[InputSignal]) -> (FablexInputState, Vec<(u32, u32)>) {
            for s in signals {
                self.input.push(*s);
            }
            self.input.begin_frame(self.now, &self.windows);
            let events = self
                .input
                .with_events("me", |e| e.iter().map(|e| (e.kind, e.code)).collect());
            (self.input.state("me").unwrap(), events.unwrap())
        }
    }

    fn down(s: &FablexInputState, vk: u16) -> bool {
        s.keys_down[usize::from(vk / 64)] >> (vk % 64) & 1 == 1
    }

    #[test]
    fn a_frame_has_every_change_once_and_keeps_held_keys() {
        let mut r = Rig::new();
        // A tap that starts and ends inside one frame is not lost; repeats are dropped.
        let (s, ev) = r.frame(&[
            key(W, true),
            key(W, true),
            key(0x20, true),
            key(0x20, false),
        ]);
        assert!(down(&s, W) && !down(&s, 0x20));
        assert_eq!(
            ev,
            [
                (FABLEX_INPUT_EVENT_KEY_DOWN, u32::from(W)),
                (FABLEX_INPUT_EVENT_KEY_DOWN, 0x20),
                (FABLEX_INPUT_EVENT_KEY_UP, 0x20)
            ]
        );
        let (s, ev) = r.frame(&[]);
        assert!(down(&s, W) && ev.is_empty());
        let (s, ev) = r.frame(&[InputSignal::ReleaseAll]);
        assert!(!down(&s, W));
        assert_eq!(ev, [(FABLEX_INPUT_EVENT_KEY_UP, u32::from(W))]);
    }

    #[test]
    fn mouse_position_motion_wheel_and_modifiers() {
        let mut r = Rig::new();
        let (s, _) = r.frame(&[InputSignal::CursorAt([100.0, 50.0])]);
        assert_eq!((s.mouse_x, s.mouse_dx), (100.0, 0.0), "no jump at first");
        r.frame(&[
            InputSignal::CursorAt([103.0, 48.0]),
            key(vk::CONTROL, true),
            button(true),
            InputSignal::CursorAt([110.0, 48.0]),
            InputSignal::Wheel([0.0, 1.0]),
            InputSignal::Wheel([0.0, 0.5]),
        ]);
        let s = r.input.state("me").unwrap();
        assert_eq!((s.mouse_dx, s.mouse_dy, s.wheel_y), (10.0, -2.0, 1.5));
        assert_eq!(s.buttons_down, 1);
        r.input.with_events("me", |e| {
            assert_eq!(e[1].kind, FABLEX_INPUT_EVENT_BUTTON_DOWN);
            assert_eq!((e[1].x, e[1].y), (103.0, 48.0), "where it was pressed");
            assert_eq!(e[1].modifiers, FABLEX_MODIFIER_CTRL);
            assert_eq!(e.len(), 4);
        });
        // Raw motion wins over the cursor once the game reads raw input.
        let (s, _) = r.frame(&[
            InputSignal::RawMotion([4.0, 0.0]),
            InputSignal::CursorAt([111.0, 48.0]),
        ]);
        assert_eq!(s.mouse_dx, 4.0);
        assert_eq!(r.frame(&[]).0.mouse_dx, 0.0);
    }

    #[test]
    fn a_button_let_go_outside_the_window_is_released_once() {
        let mut r = Rig::new();
        r.frame(&[button(true)]);
        assert!(r.input.any_button_held());
        assert_eq!(r.input.release_buttons_except(1), 0, "really still down");
        assert_eq!(r.input.release_buttons_except(0), 1);
        assert_eq!(r.input.release_buttons_except(0), 0);
        let (s, ev) = r.frame(&[button(false)]);
        assert_eq!(s.buttons_down, 0);
        assert_eq!(ev, [(FABLEX_INPUT_EVENT_BUTTON_UP, 0)]);
        // Focus loss and a quick click leave nothing behind either.
        r.frame(&[button(true), InputSignal::ReleaseAll]);
        assert!(!r.input.any_button_held());
    }

    #[test]
    fn a_held_cursor_stays_while_the_mouse_moves_until_a_window_needs_it() {
        let mut r = Rig::new();
        r.frame(&[InputSignal::CursorAt([100.0, 50.0])]);
        r.input
            .set_capture("me", FABLEX_INPUT_MOUSE | FABLEX_INPUT_HOLD_CURSOR)
            .unwrap();
        assert!(r.input.holds_cursor_at(r.now));
        let (s, _) = r.frame(&[InputSignal::CursorPushed([7.0, -2.0])]);
        assert_eq!((s.mouse_x, s.mouse_y), (100.0, 50.0));
        assert_eq!((s.mouse_dx, s.mouse_dy), (7.0, -2.0));

        r.windows.mouse_owners = vec!["fablex".to_owned()];
        r.frame(&[]);
        assert!(!r.input.holds_cursor_at(r.now), "a window needs the cursor");
        r.windows = WindowInputUse::default();
        r.frame(&[]);
        assert!(r.input.holds_cursor_at(r.now));
        assert!(!r.input.holds_cursor_at(r.now + CAPTURE_FRAME_TIMEOUT));
        r.input.set_capture("me", FABLEX_INPUT_HOLD_CURSOR).unwrap();
        assert!(!r.input.holds_cursor_at(r.now), "only with the mouse");
    }

    #[test]
    fn another_mods_window_takes_the_input_and_releases_what_was_held() {
        let mut r = Rig::new();
        r.frame(&[key(W, true), button(true)]);
        r.windows.keyboard_owners = vec!["fablex".to_owned()];
        r.windows.mouse_owners = vec!["fablex".to_owned()];
        let (s, ev) = r.frame(&[key(b'A'.into(), true), InputSignal::Wheel([0.0, 1.0])]);
        assert_eq!(s.blocked, FABLEX_INPUT_KEYBOARD | FABLEX_INPUT_MOUSE);
        assert_eq!((s.keys_down, s.buttons_down, s.wheel_y), ([0; 4], 0, 0.0));
        assert_eq!(ev.len(), 2, "one key and one button released");
        // Still held when the window closes: counts once it is pressed again.
        r.windows = WindowInputUse::default();
        let (s, ev) = r.frame(&[key(b'A'.into(), false)]);
        assert!(!down(&s, W) && ev.is_empty());
    }

    #[test]
    fn a_mods_own_window_leaves_it_the_input_outside_the_window() {
        let mut r = Rig::new();
        r.windows.keyboard_owners = vec!["me".to_owned()];
        r.windows.mouse_owners = vec!["me".to_owned()];
        let (s, _) = r.frame(&[key(W, true), button(true)]);
        assert_eq!((s.blocked, s.buttons_down), (0, 1));
        assert!(down(&s, W));
        r.windows.mouse_on_window = true;
        assert_eq!(r.frame(&[]).0.blocked, FABLEX_INPUT_MOUSE);
        r.windows.typing = true;
        assert!(!down(&r.frame(&[]).0, W));
    }

    #[test]
    fn capture_is_shared_replaced_and_ends_with_the_mod_or_the_frames() {
        let mut r = Rig::new();
        let i = &r.input;
        i.set_capture("me", FABLEX_INPUT_KEYBOARD).unwrap();
        assert_eq!(i.capture_at(r.now), InputCaptureState::default());
        r.frame(&[]);
        let i = &r.input;
        i.set_capture("other", FABLEX_INPUT_MOUSE | FABLEX_INPUT_HIDE_CURSOR)
            .unwrap();
        let both = i.capture_at(r.now);
        assert!(both.keyboard && both.mouse && !both.gamepad);
        assert!(!i.wants_cursor());
        i.set_capture("me", FABLEX_INPUT_MOUSE).unwrap();
        assert!(!i.capture_at(r.now).keyboard && i.wants_cursor());
        i.release_mod("other");
        assert!(i.capture_at(r.now).mouse);

        // No frames for 3 seconds: the game gets its input back until they return.
        let later = r.now + CAPTURE_FRAME_TIMEOUT;
        assert_eq!(i.capture_at(later), InputCaptureState::default());
        r.now = later;
        r.frame(&[]);
        let i = &r.input;
        assert!(i.capture_at(later).mouse);

        assert_eq!(i.set_capture("me", 4), Err(CaptureError::UnknownBits));
        i.set_available(false);
        assert_eq!(i.capture_at(later), InputCaptureState::default());
        assert_eq!(
            i.set_capture("me", FABLEX_INPUT_MOUSE),
            Err(CaptureError::Unavailable)
        );
        assert_eq!(i.set_capture("me", 0), Ok(()));
        assert!(i.state("me").is_none());
    }

    #[test]
    fn a_flood_of_input_releases_everything_instead_of_sticking() {
        let mut r = Rig::new();
        r.frame(&[key(W, true)]);
        let flood = vec![InputSignal::Wheel([0.0, 1.0]); MAX_SIGNALS_PER_FRAME + 1];
        let (s, _) = r.frame(&flood);
        assert!(!down(&s, W));
    }
}
