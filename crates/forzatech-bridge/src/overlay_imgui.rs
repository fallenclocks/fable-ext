//! Dear ImGui side of interactive overlay windows: the [`WidgetUi`] implementation, the
//! Win32-to-ImGui input queue, and window drawing for [`OverlayUiRegistry`].
//!
//! Nothing here touches Win32 or D3D12, so its tests run headless (no GPU, no window) in
//! the Windows CI job; ImGui itself is a Windows-only dependency of this crate.
//! `win32::input` pushes events in and `win32::dx12_overlay` calls [`begin_frame_input`]
//! and [`draw_windows`] once per presented frame.

use std::collections::{BTreeSet, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Mutex;

use fablex_bridge_api::widgets::{is_modifier_key, vk};
use fablex_bridge_api::Modifiers;
use fablex_bridge_api::{
    CompletionFn, HistoryDirection, HistoryFn, InputTextOptions, InputTextResult, KeyChord,
    OverlayUiRegistry, UiWindowHandle, WidgetBody, WidgetUi,
};
use imgui::{BackendFlags, Condition, Key, MouseButton, TabItemFlags, TreeNodeFlags, Ui};

use crate::overlay_layout::{clamp_default_window_rect, xinput_btn};

/// One input event captured from the game window, in the order it arrived.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InputEvent {
    /// Key press or release (Win32 virtual-key code; `extended` = right-hand Ctrl/Alt, Enter on keypad).
    Key {
        /// Virtual-key code.
        vk: u16,
        /// Pressed (`true`) or released.
        down: bool,
        /// Extended-key bit from the message.
        extended: bool,
    },
    /// Typed character (after keyboard layout translation).
    Char(char),
    /// Mouse position in client pixels.
    MousePos([f32; 2]),
    /// Mouse button 0 = left, 1 = right, 2 = middle.
    MouseButton(u8, bool),
    /// Wheel delta in notches (`[horizontal, vertical]`).
    Wheel([f32; 2]),
    /// Normalized XInput gamepad state for ImGui controller navigation.
    Gamepad {
        /// XInput `wButtons` bitmask.
        buttons: u16,
        /// Left stick X in `[-1.0, 1.0]`.
        left_x: f32,
        /// Left stick Y in `[-1.0, 1.0]` (`+1.0` = up).
        left_y: f32,
        /// Left trigger in `[0.0, 1.0]`.
        left_trigger: f32,
        /// Right trigger in `[0.0, 1.0]`.
        right_trigger: f32,
    },
    /// Window lost focus or capture ended: release every key and button.
    ReleaseAll,
}

const MAX_QUEUED_EVENTS: usize = 1024;
static INPUT_QUEUE: Mutex<VecDeque<InputEvent>> = Mutex::new(VecDeque::new());

/// Queues an event for the next overlay frame. Oldest events are dropped past 1024.
pub fn push_input(ev: InputEvent) {
    let mut q = INPUT_QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if q.len() >= MAX_QUEUED_EVENTS {
        q.pop_front();
    }
    q.push_back(ev);
}

/// Drops queued events (used when no window wants input).
pub fn clear_input() {
    INPUT_QUEUE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

fn take_input() -> Vec<InputEvent> {
    INPUT_QUEUE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drain(..)
        .collect()
}

/// Maps a Win32 virtual-key code to an ImGui key.
#[must_use]
pub fn vk_to_imgui_key(code: u16, extended: bool) -> Option<Key> {
    let key = match code {
        vk::TAB => Key::Tab,
        vk::LEFT => Key::LeftArrow,
        vk::RIGHT => Key::RightArrow,
        vk::UP => Key::UpArrow,
        vk::DOWN => Key::DownArrow,
        vk::PRIOR => Key::PageUp,
        vk::NEXT => Key::PageDown,
        vk::HOME => Key::Home,
        vk::END => Key::End,
        vk::INSERT => Key::Insert,
        vk::DELETE => Key::Delete,
        vk::BACK => Key::Backspace,
        vk::SPACE => Key::Space,
        vk::RETURN if extended => Key::KeypadEnter,
        vk::RETURN => Key::Enter,
        vk::ESCAPE => Key::Escape,
        vk::OEM_7 => Key::Apostrophe,
        vk::OEM_COMMA => Key::Comma,
        vk::OEM_MINUS => Key::Minus,
        vk::OEM_PERIOD => Key::Period,
        vk::OEM_2 => Key::Slash,
        vk::OEM_1 => Key::Semicolon,
        vk::OEM_PLUS => Key::Equal,
        vk::OEM_4 => Key::LeftBracket,
        vk::OEM_5 => Key::Backslash,
        vk::OEM_6 => Key::RightBracket,
        vk::OEM_3 => Key::GraveAccent,
        vk::PAUSE => Key::Pause,
        vk::SCROLL => Key::ScrollLock,
        vk::LSHIFT => Key::LeftShift,
        vk::RSHIFT => Key::RightShift,
        vk::SHIFT => Key::LeftShift,
        vk::LCONTROL => Key::LeftCtrl,
        vk::RCONTROL => Key::RightCtrl,
        vk::CONTROL if extended => Key::RightCtrl,
        vk::CONTROL => Key::LeftCtrl,
        vk::LMENU => Key::LeftAlt,
        vk::RMENU => Key::RightAlt,
        vk::MENU if extended => Key::RightAlt,
        vk::MENU => Key::LeftAlt,
        vk::LWIN => Key::LeftSuper,
        vk::RWIN => Key::RightSuper,
        0x30..=0x39 => DIGITS[usize::from(code - 0x30)],
        0x41..=0x5A => LETTERS[usize::from(code - 0x41)],
        c if (vk::NUMPAD0..vk::NUMPAD0 + 10).contains(&c) => KEYPAD[usize::from(c - vk::NUMPAD0)],
        c if (vk::F1..vk::F1 + 12).contains(&c) => FKEYS[usize::from(c - vk::F1)],
        _ => return None,
    };
    Some(key)
}

const DIGITS: [Key; 10] = [
    Key::Alpha0,
    Key::Alpha1,
    Key::Alpha2,
    Key::Alpha3,
    Key::Alpha4,
    Key::Alpha5,
    Key::Alpha6,
    Key::Alpha7,
    Key::Alpha8,
    Key::Alpha9,
];
const LETTERS: [Key; 26] = [
    Key::A,
    Key::B,
    Key::C,
    Key::D,
    Key::E,
    Key::F,
    Key::G,
    Key::H,
    Key::I,
    Key::J,
    Key::K,
    Key::L,
    Key::M,
    Key::N,
    Key::O,
    Key::P,
    Key::Q,
    Key::R,
    Key::S,
    Key::T,
    Key::U,
    Key::V,
    Key::W,
    Key::X,
    Key::Y,
    Key::Z,
];
const KEYPAD: [Key; 10] = [
    Key::Keypad0,
    Key::Keypad1,
    Key::Keypad2,
    Key::Keypad3,
    Key::Keypad4,
    Key::Keypad5,
    Key::Keypad6,
    Key::Keypad7,
    Key::Keypad8,
    Key::Keypad9,
];
const FKEYS: [Key; 12] = [
    Key::F1,
    Key::F2,
    Key::F3,
    Key::F4,
    Key::F5,
    Key::F6,
    Key::F7,
    Key::F8,
    Key::F9,
    Key::F10,
    Key::F11,
    Key::F12,
];

/// Every non-modifier key [`ImguiWidgets::capture_key_chord`] can report, with its VK code.
fn bindable_keys() -> impl Iterator<Item = (u16, Key)> {
    let mut v: Vec<(u16, Key)> = Vec::with_capacity(96);
    for code in (0x30..=0x39).chain(0x41..=0x5A) {
        if let Some(k) = vk_to_imgui_key(code, false) {
            v.push((code, k));
        }
    }
    for code in (vk::F1..vk::F1 + 12).chain(vk::NUMPAD0..vk::NUMPAD0 + 10) {
        if let Some(k) = vk_to_imgui_key(code, false) {
            v.push((code, k));
        }
    }
    for code in [
        vk::INSERT,
        vk::DELETE,
        vk::HOME,
        vk::END,
        vk::PRIOR,
        vk::NEXT,
        vk::PAUSE,
        vk::SCROLL,
        vk::OEM_3,
        vk::OEM_1,
        vk::OEM_PLUS,
        vk::OEM_COMMA,
        vk::OEM_MINUS,
        vk::OEM_PERIOD,
        vk::OEM_2,
        vk::OEM_4,
        vk::OEM_5,
        vk::OEM_6,
        vk::OEM_7,
        vk::TAB,
        vk::SPACE,
        vk::RETURN,
        vk::BACK,
        vk::LEFT,
        vk::RIGHT,
        vk::UP,
        vk::DOWN,
    ] {
        if let Some(k) = vk_to_imgui_key(code, false) {
            v.push((code, k));
        }
    }
    v.into_iter()
}

/// Feeds queued input into ImGui and sets per-frame IO. Call before `new_frame`.
///
/// `draw_cursor` turns on ImGui's software cursor (games hide the OS cursor).
pub fn begin_frame_input(io: &mut imgui::Io, want_input: bool, draw_cursor: bool) {
    io.mouse_draw_cursor = draw_cursor;
    let events = take_input();
    if !want_input {
        // Nothing is listening: make sure no key or button stays held inside ImGui.
        if !events.is_empty() {
            release_all(io);
        }
        return;
    }
    for ev in events {
        match ev {
            InputEvent::Key { vk, down, extended } => {
                if let Some(k) = vk_to_imgui_key(vk, extended) {
                    io.add_key_event(k, down);
                }
                match vk {
                    vk::SHIFT | vk::LSHIFT | vk::RSHIFT => io.add_key_event(Key::ModShift, down),
                    vk::CONTROL | vk::LCONTROL | vk::RCONTROL => {
                        io.add_key_event(Key::ModCtrl, down);
                    }
                    vk::MENU | vk::LMENU | vk::RMENU => io.add_key_event(Key::ModAlt, down),
                    vk::LWIN | vk::RWIN => io.add_key_event(Key::ModSuper, down),
                    _ => {}
                }
            }
            InputEvent::Char(c) => {
                if !c.is_control() {
                    io.add_input_character(c);
                }
            }
            InputEvent::MousePos(p) => io.add_mouse_pos_event(p),
            InputEvent::MouseButton(b, down) => {
                let button = match b {
                    0 => MouseButton::Left,
                    1 => MouseButton::Right,
                    2 => MouseButton::Middle,
                    3 => MouseButton::Extra1,
                    _ => MouseButton::Extra2,
                };
                io.add_mouse_button_event(button, down);
            }
            InputEvent::Wheel(w) => io.add_mouse_wheel_event(w),
            InputEvent::Gamepad {
                buttons,
                left_x,
                left_y,
                left_trigger,
                right_trigger,
            } => {
                io.backend_flags.insert(BackendFlags::HAS_GAMEPAD);
                let btn = |mask: u16| (buttons & mask) != 0;
                io.add_key_event(Key::GamepadStart, btn(xinput_btn::START));
                io.add_key_event(Key::GamepadBack, btn(xinput_btn::BACK));
                io.add_key_event(Key::GamepadFaceDown, btn(xinput_btn::A));
                io.add_key_event(Key::GamepadFaceRight, btn(xinput_btn::B));
                io.add_key_event(Key::GamepadFaceLeft, btn(xinput_btn::X));
                io.add_key_event(Key::GamepadFaceUp, btn(xinput_btn::Y));
                io.add_key_event(Key::GamepadDpadLeft, btn(xinput_btn::DPAD_LEFT));
                io.add_key_event(Key::GamepadDpadRight, btn(xinput_btn::DPAD_RIGHT));
                io.add_key_event(Key::GamepadDpadUp, btn(xinput_btn::DPAD_UP));
                io.add_key_event(Key::GamepadDpadDown, btn(xinput_btn::DPAD_DOWN));
                io.add_key_event(Key::GamepadL1, btn(xinput_btn::LEFT_SHOULDER));
                io.add_key_event(Key::GamepadR1, btn(xinput_btn::RIGHT_SHOULDER));
                io.add_key_event(Key::GamepadL3, btn(xinput_btn::LEFT_THUMB));
                io.add_key_event(Key::GamepadR3, btn(xinput_btn::RIGHT_THUMB));
                io.add_key_analog_event(Key::GamepadL2, left_trigger > 0.1, left_trigger);
                io.add_key_analog_event(Key::GamepadR2, right_trigger > 0.1, right_trigger);
                let lx_neg = (-left_x).max(0.0);
                let lx_pos = left_x.max(0.0);
                let ly_pos = left_y.max(0.0);
                let ly_neg = (-left_y).max(0.0);
                io.add_key_analog_event(Key::GamepadLStickLeft, lx_neg > 0.1, lx_neg);
                io.add_key_analog_event(Key::GamepadLStickRight, lx_pos > 0.1, lx_pos);
                io.add_key_analog_event(Key::GamepadLStickUp, ly_pos > 0.1, ly_pos);
                io.add_key_analog_event(Key::GamepadLStickDown, ly_neg > 0.1, ly_neg);
            }
            InputEvent::ReleaseAll => release_all(io),
        }
    }
}

fn release_all(io: &mut imgui::Io) {
    // SAFETY-free equivalent of AddFocusEvent(false): release everything we may have pressed.
    for (_, k) in bindable_keys() {
        io.add_key_event(k, false);
    }
    for k in [
        Key::LeftShift,
        Key::RightShift,
        Key::LeftCtrl,
        Key::RightCtrl,
        Key::LeftAlt,
        Key::RightAlt,
        Key::LeftSuper,
        Key::RightSuper,
        Key::ModShift,
        Key::ModCtrl,
        Key::ModAlt,
        Key::ModSuper,
        Key::Escape,
        Key::KeypadEnter,
        Key::GamepadStart,
        Key::GamepadBack,
        Key::GamepadFaceDown,
        Key::GamepadFaceRight,
        Key::GamepadFaceLeft,
        Key::GamepadFaceUp,
        Key::GamepadDpadLeft,
        Key::GamepadDpadRight,
        Key::GamepadDpadUp,
        Key::GamepadDpadDown,
        Key::GamepadL1,
        Key::GamepadR1,
        Key::GamepadL2,
        Key::GamepadR2,
        Key::GamepadL3,
        Key::GamepadR3,
        Key::GamepadLStickLeft,
        Key::GamepadLStickRight,
        Key::GamepadLStickUp,
        Key::GamepadLStickDown,
    ] {
        io.add_key_event(k, false);
    }
    for b in [
        MouseButton::Left,
        MouseButton::Right,
        MouseButton::Middle,
        MouseButton::Extra1,
        MouseButton::Extra2,
    ] {
        io.add_mouse_button_event(b, false);
    }
}

/// [`WidgetUi`] over an ImGui frame.
#[allow(missing_debug_implementations)]
pub struct ImguiWidgets<'ui> {
    ui: &'ui Ui,
    ui_scale: f32,
    escape_suppressed: bool,
    cut_off: f32,
}

impl<'ui> ImguiWidgets<'ui> {
    /// Wraps the current frame's `Ui` at `1.0` scale.
    #[must_use]
    pub fn new(ui: &'ui Ui) -> Self {
        Self::with_scale(ui, 1.0)
    }

    /// Wraps the current frame's `Ui` with an explicit HiDPI scale factor.
    #[must_use]
    pub fn with_scale(ui: &'ui Ui, ui_scale: f32) -> Self {
        Self {
            ui,
            ui_scale: ui_scale.clamp(
                crate::overlay_layout::MIN_UI_SCALE,
                crate::overlay_layout::MAX_UI_SCALE,
            ),
            escape_suppressed: false,
            cut_off: 0.0,
        }
    }

    /// Returns `true` if any widget asked to suppress Escape-to-close this frame.
    #[must_use]
    pub const fn escape_suppressed(&self) -> bool {
        self.escape_suppressed
    }

    /// Notes how much of the window or child being filled lies outside its width.
    fn note_cut_off(&mut self) {
        self.cut_off = self.cut_off.max(self.ui.scroll_max_x());
    }
}

struct InputCallbackRouter<'a> {
    history: Option<HistoryFn<'a>>,
    completion: Option<CompletionFn<'a>>,
}

impl imgui::InputTextCallbackHandler for InputCallbackRouter<'_> {
    fn on_history(&mut self, dir: imgui::HistoryDirection, mut data: imgui::TextCallbackData) {
        let Some(cb) = self.history.as_mut() else {
            return;
        };
        let d = match dir {
            imgui::HistoryDirection::Up => HistoryDirection::Older,
            imgui::HistoryDirection::Down => HistoryDirection::Newer,
        };
        let current = data.str().to_owned();
        if let Some(next) = cb(d, &current) {
            data.clear();
            data.push_str(&next);
        }
    }

    fn on_completion(&mut self, mut data: imgui::TextCallbackData) {
        let Some(cb) = self.completion.as_mut() else {
            return;
        };
        let current = data.str().to_owned();
        if let Some(next) = cb(&current) {
            data.clear();
            data.push_str(&next);
        }
    }
}

/// Most decimals a slider shows or sets.
const MAX_SLIDER_DECIMALS: usize = 6;

fn round_to(value: f64, decimals: usize) -> f64 {
    let scale = 10f64.powi(decimals as i32);
    let rounded = (value * scale).round() / scale;
    if rounded.is_finite() {
        rounded
    } else {
        value
    }
}

/// Decimals a dragged slider value keeps: enough for about a thousand steps over its range.
fn drag_decimals(min: f64, max: f64) -> usize {
    (1..MAX_SLIDER_DECIMALS)
        .find(|&d| (max - min) * 10f64.powi(d as i32) >= 900.0)
        .unwrap_or(MAX_SLIDER_DECIMALS)
}

/// Fewest decimals that show `value` as it is, and at least one: `1.0`, `2.5`, `0.25`.
fn shown_decimals(value: f64, min: f64, max: f64) -> usize {
    // A value that went through a 32-bit number is off by a little: 1.1 is 1.10000002.
    let close = (max - min).abs().max(value.abs()) * 1e-7;
    (1..MAX_SLIDER_DECIMALS)
        .find(|&d| (round_to(value, d) - value).abs() <= close)
        .unwrap_or(MAX_SLIDER_DECIMALS)
}

impl WidgetUi for ImguiWidgets<'_> {
    fn text(&mut self, text: &str) {
        self.ui.text(text);
    }
    fn text_colored(&mut self, rgba: [f32; 4], text: &str) {
        self.ui.text_colored(rgba, text);
    }
    fn text_disabled(&mut self, text: &str) {
        self.ui.text_disabled(text);
    }
    fn text_wrapped(&mut self, text: &str) {
        self.ui.text_wrapped(text);
    }
    fn separator(&mut self) {
        self.ui.separator();
    }
    fn same_line(&mut self) {
        self.ui.same_line();
    }
    fn spacing(&mut self) {
        self.ui.spacing();
    }
    fn button(&mut self, label: &str) -> bool {
        self.ui.button(label)
    }
    fn small_button(&mut self, label: &str) -> bool {
        self.ui.small_button(label)
    }
    fn selectable(&mut self, label: &str, selected: bool) -> bool {
        self.ui.selectable_config(label).selected(selected).build()
    }
    fn checkbox(&mut self, label: &str, value: &mut bool) -> bool {
        self.ui.checkbox(label, value)
    }
    fn slider_int(&mut self, label: &str, value: &mut i64, min: i64, max: i64) -> bool {
        self.ui.slider(label, min, max.max(min), value)
    }
    fn slider_float(&mut self, label: &str, value: &mut f64, min: f64, max: f64) -> bool {
        let max = max.max(min);
        // ImGui would round a dragged value to the decimals on show, which depend on the value
        // before the drag. So it is rounded here instead.
        let changed = self
            .ui
            .slider_config(label, min, max)
            .display_format(format!("%.{}f", shown_decimals(*value, min, max)))
            .flags(imgui::SliderFlags::NO_ROUND_TO_FORMAT)
            .build(value);
        if changed {
            *value = round_to(*value, drag_decimals(min, max)).clamp(min, max);
        }
        changed
    }
    fn combo(&mut self, label: &str, current: &mut usize, items: &[&str]) -> bool {
        if items.is_empty() {
            self.ui.text_disabled(label);
            return false;
        }
        if *current >= items.len() {
            *current = 0;
        }
        self.ui.combo_simple_string(label, current, items)
    }
    fn input_text(
        &mut self,
        label: &str,
        buf: &mut String,
        opts: InputTextOptions<'_>,
    ) -> InputTextResult {
        let InputTextOptions {
            hint,
            enter_returns_true,
            width,
            history,
            completion,
            read_only,
        } = opts;
        if let Some(w) = width {
            self.ui.set_next_item_width(w);
        }
        let before_len = buf.len();
        let before_hash = fxhash(buf);
        let mut builder = self
            .ui
            .input_text(label, buf)
            .enter_returns_true(enter_returns_true)
            .read_only(read_only);
        if let Some(h) = hint {
            builder = builder.hint(h);
        }
        let mut cb_flags = imgui::InputTextCallback::empty();
        if history.is_some() {
            cb_flags |= imgui::InputTextCallback::HISTORY;
        }
        if completion.is_some() {
            cb_flags |= imgui::InputTextCallback::COMPLETION;
        }
        let pressed = if !cb_flags.is_empty() {
            builder
                .callback(
                    cb_flags,
                    InputCallbackRouter {
                        history,
                        completion,
                    },
                )
                .build()
        } else {
            builder.build()
        };
        let changed = buf.len() != before_len || fxhash(buf) != before_hash;
        InputTextResult {
            changed,
            submitted: enter_returns_true && pressed,
        }
    }
    fn tooltip(&mut self, text: &str) {
        // Also on a greyed-out widget: that is where a mod says why it can't be used.
        if self
            .ui
            .is_item_hovered_with_flags(imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED)
        {
            self.ui.tooltip_text(text);
        }
    }
    fn collapsing_header(&mut self, label: &str, default_open: bool) -> bool {
        let flags = if default_open {
            TreeNodeFlags::DEFAULT_OPEN
        } else {
            TreeNodeFlags::empty()
        };
        self.ui.collapsing_header(label, flags)
    }
    fn tab_bar(&mut self, id: &str, body: WidgetBody<'_>) {
        if let Some(_t) = self.ui.tab_bar(id) {
            body(self);
        }
    }
    fn tab_item(&mut self, label: &str, body: WidgetBody<'_>) {
        if let Some(_t) = self.ui.tab_item(label) {
            body(self);
        }
    }
    fn tab_item_selected(&mut self, label: &str, force_select: bool, body: WidgetBody<'_>) {
        let flags = if force_select {
            TabItemFlags::SET_SELECTED
        } else {
            TabItemFlags::empty()
        };
        if let Some(_t) = self.ui.tab_item_with_flags(label, None, flags) {
            body(self);
        }
    }
    fn child(&mut self, id: &str, size: [f32; 2], border: bool, body: WidgetBody<'_>) {
        let ui = self.ui;
        if let Some(_t) = ui.child_window(id).size(size).border(border).begin() {
            body(self);
            self.note_cut_off();
        }
    }
    fn with_id(&mut self, id: &str, body: WidgetBody<'_>) {
        let _t = self.ui.push_id(id);
        body(self);
    }
    fn set_next_item_width(&mut self, width: f32) {
        self.ui.set_next_item_width(width);
    }
    fn capture_key_chord(&mut self) -> Option<KeyChord> {
        let ui = self.ui;
        if ui.is_key_pressed_no_repeat(Key::Escape) {
            return Some(KeyChord::key(vk::ESCAPE));
        }
        let io = ui.io();
        let mut mods = Modifiers::empty();
        if io.key_ctrl {
            mods |= Modifiers::CTRL;
        }
        if io.key_shift {
            mods |= Modifiers::SHIFT;
        }
        if io.key_alt {
            mods |= Modifiers::ALT;
        }
        if io.key_super {
            mods |= Modifiers::SUPER;
        }
        bindable_keys()
            .find(|(code, k)| !is_modifier_key(*code) && ui.is_key_pressed_no_repeat(*k))
            .map(|(code, _)| KeyChord {
                key: code,
                modifiers: mods,
            })
    }
    fn suppress_close_on_escape(&mut self) {
        self.escape_suppressed = true;
    }
    fn set_keyboard_focus_here(&mut self) {
        self.ui.set_keyboard_focus_here();
    }
    fn scroll_to_bottom(&mut self) {
        self.ui.set_scroll_here_y_with_ratio(1.0);
    }
    fn is_scrolled_to_bottom(&mut self) -> bool {
        self.ui.scroll_y() >= self.ui.scroll_max_y() - 1.0
    }
    fn is_item_hovered(&mut self) -> bool {
        self.ui.is_item_hovered()
    }
    fn is_item_deactivated_after_edit(&mut self) -> bool {
        self.ui.is_item_deactivated_after_edit()
    }
    fn disabled(&mut self, disabled: bool, body: WidgetBody<'_>) {
        let _t = self.ui.begin_disabled(disabled);
        body(self);
    }
    fn content_region_avail(&mut self) -> [f32; 2] {
        self.ui.content_region_avail()
    }
    fn line_height(&mut self) -> f32 {
        self.ui.text_line_height_with_spacing()
    }
    fn ui_scale(&mut self) -> f32 {
        self.ui_scale
    }
    fn set_clipboard(&mut self, text: &str) {
        // Dear ImGui's built-in Win32 clipboard functions (no custom backend is set).
        self.ui.set_clipboard_text(text);
    }
}

fn fxhash(s: &str) -> u64 {
    // Tiny FNV-1a: only used to notice edits that keep the length.
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Windows that were open last frame (so newly opened ones get focus).
static LAST_OPEN: Mutex<BTreeSet<UiWindowHandle>> = Mutex::new(BTreeSet::new());

/// What [`draw_windows`] did this frame.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct WindowsDrawn {
    /// Windows drawn.
    pub drawn: usize,
    /// Windows closed because their draw callback panicked: `(window id, panic message)`.
    pub panicked: Vec<(String, String)>,
    /// How many pixels of a window's content did not fit its width (the largest one).
    pub cut_off: f32,
}

/// Draws every open registry window into the current ImGui frame at `1.0` scale.
pub fn draw_windows(ui: &Ui, registry: &OverlayUiRegistry) -> WindowsDrawn {
    draw_windows_scaled(ui, registry, 1.0)
}

/// Width at which a panel line wraps, at 100% scale. Never more than half the screen.
const PANEL_WRAP_WIDTH: f32 = 560.0;

/// Draws the corner window with the lines of the overlay panels, such as FableExt's notices.
/// Returns its size, or `None` when ImGui skipped it.
pub fn draw_panels(
    ui: &Ui,
    titles: &[String],
    lines: &[String],
    ui_scale: f32,
) -> Option<[f32; 2]> {
    let pad = 12.0 * ui_scale;
    let wrap = (PANEL_WRAP_WIDTH * ui_scale).min(ui.io().display_size[0] / 2.0);
    ui.window("FableExt")
        .position([pad, pad], Condition::FirstUseEver)
        .always_auto_resize(true)
        .focus_on_appearing(false)
        .build(|| {
            let _wrap = ui.push_text_wrap_pos_with_pos(wrap);
            for title in titles {
                ui.text(title);
            }
            for line in lines {
                match crate::overlay_layout::notice_line_color(line) {
                    Some(rgba) => ui.text_colored(rgba, line),
                    None => ui.text(line),
                }
            }
            ui.window_size()
        })
}

/// Draws every open registry window into the current ImGui frame using `ui_scale` for
/// HiDPI / ultrawide window sizing and propagating per-frame Escape suppression.
///
/// A window's callback that panics is closed (never retried until reopened) and reported,
/// instead of unwinding into the game's Present call.
pub fn draw_windows_scaled(ui: &Ui, registry: &OverlayUiRegistry, ui_scale: f32) -> WindowsDrawn {
    let mut out = WindowsDrawn::default();
    let display = ui.io().display_size;
    let open = registry.open_windows();
    let mut last = LAST_OPEN.lock().unwrap_or_else(|e| e.into_inner());
    let now_open: BTreeSet<UiWindowHandle> = open.iter().map(|w| w.handle).collect();
    let mut any_escape_suppressed = false;
    for w in open {
        let newly_opened = !last.contains(&w.handle);
        let spec = &w.spec;
        let mut keep_open = true;
        let (pos, size) =
            clamp_default_window_rect(display, spec.default_pos, spec.default_size, ui_scale);
        let name = format!("{}###{}", spec.title, spec.id);
        let mut builder = ui
            .window(&name)
            .position(pos, Condition::FirstUseEver)
            .size(size, Condition::FirstUseEver)
            .collapsible(false)
            .opened(&mut keep_open);
        if newly_opened {
            builder = builder.focused(true);
        }
        let cb = w.draw_cb.clone();
        let mut suppressed = false;
        let mut cut_off = 0.0_f32;
        let result = catch_unwind(AssertUnwindSafe(|| {
            builder.build(|| {
                let mut widgets = ImguiWidgets::with_scale(ui, ui_scale);
                cb(&mut widgets);
                widgets.note_cut_off();
                suppressed = widgets.escape_suppressed();
                cut_off = widgets.cut_off;
            })
        }));
        any_escape_suppressed |= suppressed;
        out.cut_off = out.cut_off.max(cut_off);
        out.drawn += 1;
        match result {
            Ok(_) => {
                if !keep_open {
                    let _ = registry.set_window_open(&spec.id, false);
                }
            }
            Err(payload) => {
                let msg = payload
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_owned())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "panic".to_owned());
                let _ = registry.set_window_open(&spec.id, false);
                out.panicked.push((spec.id.clone(), msg));
            }
        }
    }
    registry.set_escape_suppressed(any_escape_suppressed);
    registry.set_window_focus(
        ui.io().want_text_input || any_escape_suppressed,
        ui.io().want_capture_mouse,
    );
    *last = now_open;
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use fablex_bridge_api::{WindowDrawCallback, WindowSpec};
    use std::sync::{Arc, Mutex as StdMutex};

    fn ctx() -> imgui::Context {
        let mut c = imgui::Context::create();
        c.set_ini_filename(None);
        let _ = c.fonts().build_rgba32_texture();
        c.io_mut().display_size = [1280.0, 720.0];
        c.io_mut().delta_time = 1.0 / 60.0;
        c
    }

    fn frame(c: &mut imgui::Context, reg: &OverlayUiRegistry) -> WindowsDrawn {
        let cap = reg.effective_capture();
        begin_frame_input(c.io_mut(), cap.keyboard || cap.mouse, cap.mouse);
        let ui = c.new_frame();
        let d = draw_windows(ui, reg);
        let _ = c.render();
        d
    }

    fn type_str(s: &str) {
        for ch in s.chars() {
            push_input(InputEvent::Char(ch));
        }
    }

    #[test]
    fn a_long_notice_wraps_and_stays_on_the_screen() {
        let _imgui = crate::IMGUI_CONTEXT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut c = ctx();
        let titles = ["FableExt Notices".to_owned()];
        let mut size = |line: &str| {
            let lines = [line.to_owned()];
            let mut size = [0.0; 2];
            // ImGui fits the window to its content over the first frames.
            for _ in 0..4 {
                size = draw_panels(c.new_frame(), &titles, &lines, 1.0).expect("drawn");
                let _ = c.render();
            }
            size
        };
        let short = size("[WARN] FX-W060: paused");
        let long = size(&format!(
            "[WARN] FX-W060: {}",
            "a mod's data was not saved. ".repeat(20)
        ));
        assert!(long[0] < 640.0, "{long:?}");
        assert!(long[1] > short[1] * 2.0, "{long:?} next to {short:?}");
        assert_eq!(size("[WARN] FX-W060: paused"), short, "shrinks again");
    }

    #[test]
    fn imgui_windows_take_typing_history_and_close() {
        let _imgui = crate::IMGUI_CONTEXT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        clear_input();
        let reg = OverlayUiRegistry::default();
        let submitted = Arc::new(StdMutex::new(Vec::<String>::new()));
        let buf = Arc::new(StdMutex::new(String::new()));
        let (s2, b2) = (submitted.clone(), buf.clone());
        let focus = Arc::new(StdMutex::new(true));
        let f2 = focus.clone();
        let cb: WindowDrawCallback = Arc::new(move |ui: &mut dyn WidgetUi| {
            ui.text("console");
            let mut b = b2.lock().unwrap();
            let mut hist = |dir: HistoryDirection, _cur: &str| {
                Some(match dir {
                    HistoryDirection::Older => "older".to_owned(),
                    HistoryDirection::Newer => String::new(),
                })
            };
            if std::mem::take(&mut *f2.lock().unwrap()) {
                ui.set_keyboard_focus_here();
            }
            let r = ui.input_text(
                "##in",
                &mut b,
                InputTextOptions {
                    enter_returns_true: true,
                    history: Some(&mut hist),
                    ..InputTextOptions::default()
                },
            );
            if r.submitted {
                s2.lock().unwrap().push(std::mem::take(&mut *b));
                *f2.lock().unwrap() = true;
            }
        });
        let mut spec = WindowSpec::interactive("fablex.console", "Console");
        spec.toggle_key = Some(KeyChord::key(vk::OEM_3));
        reg.register_window("fablex", spec, cb).unwrap();
        let mut c = ctx();

        // Closed: nothing drawn, typing goes nowhere.
        type_str("lost");
        assert_eq!(frame(&mut c, &reg).drawn, 0);

        assert!(reg.handle_key(vk::OEM_3, 0x29, Modifiers::empty()));
        frame(&mut c, &reg);
        frame(&mut c, &reg);
        type_str("1+1");
        frame(&mut c, &reg);
        push_input(InputEvent::Key {
            vk: vk::RETURN,
            down: true,
            extended: false,
        });
        frame(&mut c, &reg);
        push_input(InputEvent::Key {
            vk: vk::RETURN,
            down: false,
            extended: false,
        });
        frame(&mut c, &reg);
        assert_eq!(
            submitted.lock().unwrap().as_slice(),
            ["1+1"],
            "buf={:?}",
            buf.lock().unwrap()
        );

        // Up arrow pulls history into the field (focus returns after Enter).
        frame(&mut c, &reg);
        push_input(InputEvent::Key {
            vk: vk::UP,
            down: true,
            extended: false,
        });
        frame(&mut c, &reg);
        push_input(InputEvent::Key {
            vk: vk::UP,
            down: false,
            extended: false,
        });
        frame(&mut c, &reg);
        assert_eq!(buf.lock().unwrap().as_str(), "older");

        // A panicking window is closed, not propagated.
        let boom: WindowDrawCallback = Arc::new(|_ui: &mut dyn WidgetUi| panic!("boom"));
        let mut s = WindowSpec::interactive("test.boom", "Boom");
        s.initially_open = true;
        reg.register_window("test", s, boom).unwrap();
        let prev_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let d = frame(&mut c, &reg);
        std::panic::set_hook(prev_hook);
        assert_eq!(d.panicked.len(), 1);
        assert_eq!(d.panicked[0].0, "test.boom");
        assert!(!reg.is_window_open("test.boom"));
        assert!(reg.is_window_open("fablex.console"));
        // The frame is still balanced: the next one draws fine.
        assert_eq!(frame(&mut c, &reg).drawn, 1);
    }

    #[test]
    fn slider_numbers_are_short_and_exact() {
        for (value, min, max, shown) in [
            (1.0, 1.0, 10.0, "1.0"),
            (2.5, 1.0, 10.0, "2.5"),
            (1.25, 0.0, 2.0, "1.25"),
            (f64::from(1.1_f32), 1.0, 10.0, "1.1"),
            (0.005, 0.0, 0.01, "0.005"),
            (-3.0, -5.0, 5.0, "-3.0"),
            (1500.0, 0.0, 100_000.0, "1500.0"),
        ] {
            let decimals = shown_decimals(value, min, max);
            assert_eq!(format!("{value:.decimals$}"), shown);
        }
        assert_eq!(drag_decimals(1.0, 10.0), 2);
        assert_eq!(drag_decimals(0.0, 1.0), 3);
        assert_eq!(drag_decimals(0.0, 1000.0), 1);
        assert_eq!(drag_decimals(1.0, 1.0), MAX_SLIDER_DECIMALS);
    }

    #[test]
    fn greyed_out_widgets_show_their_tooltip_and_sliders_round() {
        let _imgui = crate::IMGUI_CONTEXT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut c = ctx();
        // One frame with a widget in a window; returns the widget's corners and the number of
        // windows drawn, which a tooltip adds one to.
        let mut frame = |mouse: [f32; 2], down: bool, draw: &mut dyn FnMut(&mut dyn WidgetUi)| {
            c.io_mut().mouse_pos = mouse;
            c.io_mut().mouse_down[0] = down;
            let ui = c.new_frame();
            let mut corners = ([0.0; 2], [0.0; 2]);
            ui.window("w")
                .position([10.0, 10.0], imgui::Condition::Always)
                .size([400.0, 200.0], imgui::Condition::Always)
                .build(|| {
                    draw(&mut ImguiWidgets::new(ui));
                    corners = (ui.item_rect_min(), ui.item_rect_max());
                });
            (corners, c.render().draw_lists_count())
        };
        let away = [1000.0, 700.0];

        for disabled in [true, false] {
            let clicked = std::cell::Cell::new(false);
            let mut heal = |ui: &mut dyn WidgetUi| {
                ui.disabled(disabled, &mut |ui: &mut dyn WidgetUi| {
                    clicked.set(clicked.get() | ui.button("Full heal"));
                });
                ui.tooltip("Load a save first.");
            };
            frame(away, false, &mut heal);
            let ((min, max), without) = frame(away, false, &mut heal);
            let over = [(min[0] + max[0]) / 2.0, (min[1] + max[1]) / 2.0];
            // A new tooltip window is hidden for its first frame while ImGui measures it.
            for _ in 0..3 {
                frame(over, false, &mut heal);
            }
            let (_, with) = frame(over, false, &mut heal);
            assert_eq!(with, without + 1, "disabled: {disabled}");
            frame(over, true, &mut heal);
            frame(over, false, &mut heal);
            assert_eq!(clicked.get(), !disabled, "a grey button stays dead");
            frame(away, false, &mut heal);
        }

        let mut value = 1.0;
        let mut slider = |ui: &mut dyn WidgetUi| {
            ui.slider_float("Damage", &mut value, 1.0, 10.0);
        };
        let ((min, max), _) = frame(away, false, &mut slider);
        let on = [min[0] + 101.0, (min[1] + max[1]) / 2.0];
        frame(on, false, &mut slider);
        frame(on, true, &mut slider);
        frame(on, true, &mut slider);
        frame(on, false, &mut slider);
        assert!(value > 1.5 && value < 9.5, "{value}");
        assert_eq!(value, round_to(value, 2));
    }

    #[test]
    fn key_map_covers_console_keys() {
        assert_eq!(vk_to_imgui_key(vk::RETURN, false), Some(Key::Enter));
        assert_eq!(vk_to_imgui_key(vk::RETURN, true), Some(Key::KeypadEnter));
        assert_eq!(vk_to_imgui_key(u16::from(b'A'), false), Some(Key::A));
        assert_eq!(vk_to_imgui_key(vk::F1 + 11, false), Some(Key::F12));
        assert_eq!(vk_to_imgui_key(vk::OEM_3, false), Some(Key::GraveAccent));
        assert_eq!(vk_to_imgui_key(0xFF, false), None);
        assert!(bindable_keys().count() > 70);
    }
}
