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
    HistoryDirection, InputTextOptions, InputTextResult, KeyChord, OverlayUiRegistry,
    UiWindowHandle, WidgetBody, WidgetUi,
};
use imgui::{Condition, Key, MouseButton, TreeNodeFlags, Ui};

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
/// `want_mouse` turns on ImGui's software cursor (games hide the OS cursor).
pub fn begin_frame_input(io: &mut imgui::Io, want_input: bool, want_mouse: bool) {
    io.mouse_draw_cursor = want_mouse;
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
}

impl<'ui> ImguiWidgets<'ui> {
    /// Wraps the current frame's `Ui`.
    #[must_use]
    pub fn new(ui: &'ui Ui) -> Self {
        Self { ui }
    }
}

struct HistoryHandler<'a, 'b> {
    cb: &'a mut (dyn FnMut(HistoryDirection, &str) -> Option<String> + 'b),
}

impl imgui::InputTextCallbackHandler for HistoryHandler<'_, '_> {
    fn on_history(&mut self, dir: imgui::HistoryDirection, mut data: imgui::TextCallbackData) {
        let d = match dir {
            imgui::HistoryDirection::Up => HistoryDirection::Older,
            imgui::HistoryDirection::Down => HistoryDirection::Newer,
        };
        let current = data.str().to_owned();
        if let Some(next) = (self.cb)(d, &current) {
            data.clear();
            data.push_str(&next);
        }
    }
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
        self.ui.slider(label, min, max.max(min), value)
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
        let pressed = match history {
            Some(cb) => builder
                .callback(imgui::InputTextCallback::HISTORY, HistoryHandler { cb })
                .build(),
            None => builder.build(),
        };
        let changed = buf.len() != before_len || fxhash(buf) != before_hash;
        InputTextResult {
            changed,
            submitted: enter_returns_true && pressed,
        }
    }
    fn tooltip(&mut self, text: &str) {
        if self.ui.is_item_hovered() {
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
    fn child(&mut self, id: &str, size: [f32; 2], border: bool, body: WidgetBody<'_>) {
        let ui = self.ui;
        if let Some(_t) = ui.child_window(id).size(size).border(border).begin() {
            body(self);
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
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WindowsDrawn {
    /// Windows drawn.
    pub drawn: usize,
    /// Windows closed because their draw callback panicked: `(window id, panic message)`.
    pub panicked: Vec<(String, String)>,
}

/// Draws every open registry window into the current ImGui frame.
///
/// A window's callback that panics is closed (never retried until reopened) and reported,
/// instead of unwinding into the game's Present call.
pub fn draw_windows(ui: &Ui, registry: &OverlayUiRegistry) -> WindowsDrawn {
    let mut out = WindowsDrawn::default();
    let display = ui.io().display_size;
    let open = registry.open_windows();
    let mut last = LAST_OPEN.lock().unwrap_or_else(|e| e.into_inner());
    let now_open: BTreeSet<UiWindowHandle> = open.iter().map(|w| w.handle).collect();
    for w in open {
        let newly_opened = !last.contains(&w.handle);
        let spec = &w.spec;
        let mut keep_open = true;
        let pos = [
            display[0] * spec.default_pos[0],
            display[1] * spec.default_pos[1],
        ];
        let size = [
            (display[0] * spec.default_size[0]).max(200.0),
            (display[1] * spec.default_size[1]).max(120.0),
        ];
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
        let result = catch_unwind(AssertUnwindSafe(|| {
            builder.build(|| {
                let mut widgets = ImguiWidgets::new(ui);
                cb(&mut widgets);
            })
        }));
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

    // The input queue is process-global: run the ImGui scenarios in one test.
    #[test]
    fn imgui_windows_take_typing_history_and_close() {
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
        let _imgui = crate::IMGUI_CONTEXT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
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
