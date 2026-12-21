//! Toolkit-free widget surface for interactive overlay windows (`0.x-experimental`).
//!
//! The overlay draws with Dear ImGui inside `forzatech-bridge`, but nothing outside that
//! crate sees ImGui: interactive windows (the in-game console, a settings menu, a mod's
//! own tool window) draw through the object-safe [`WidgetUi`] trait, and register with
//! [`crate::OverlayUiRegistry::register_window`] using a [`WindowSpec`].
//!
//! Containers take a closure instead of begin/end pairs, so a window can never leave the
//! UI stack unbalanced (the usual way an ImGui overlay crashes a game).
//!
//! [`RecordingUi`] is a headless implementation for unit tests: it records what was
//! drawn and replays scripted clicks, typing and key chords.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::sync::Arc;

pub use fablex_sdk::Modifiers;
use serde::{Deserialize, Serialize};

use crate::domains::InputCaptureState;

// ============================================================================
// Key chords
// ============================================================================

/// Win32 virtual-key codes for the keys the overlay names.
pub mod vk {
    /// Backspace.
    pub const BACK: u16 = 0x08;
    /// Tab.
    pub const TAB: u16 = 0x09;
    /// Enter.
    pub const RETURN: u16 = 0x0D;
    /// Shift (either).
    pub const SHIFT: u16 = 0x10;
    /// Ctrl (either).
    pub const CONTROL: u16 = 0x11;
    /// Alt (either).
    pub const MENU: u16 = 0x12;
    /// Pause.
    pub const PAUSE: u16 = 0x13;
    /// Escape.
    pub const ESCAPE: u16 = 0x1B;
    /// Space.
    pub const SPACE: u16 = 0x20;
    /// Page Up.
    pub const PRIOR: u16 = 0x21;
    /// Page Down.
    pub const NEXT: u16 = 0x22;
    /// End.
    pub const END: u16 = 0x23;
    /// Home.
    pub const HOME: u16 = 0x24;
    /// Left arrow.
    pub const LEFT: u16 = 0x25;
    /// Up arrow.
    pub const UP: u16 = 0x26;
    /// Right arrow.
    pub const RIGHT: u16 = 0x27;
    /// Down arrow.
    pub const DOWN: u16 = 0x28;
    /// Insert.
    pub const INSERT: u16 = 0x2D;
    /// Delete.
    pub const DELETE: u16 = 0x2E;
    /// Left Windows key.
    pub const LWIN: u16 = 0x5B;
    /// Right Windows key.
    pub const RWIN: u16 = 0x5C;
    /// Numpad 0 (Numpad 1-9 follow).
    pub const NUMPAD0: u16 = 0x60;
    /// F1 (F2-F24 follow).
    pub const F1: u16 = 0x70;
    /// Scroll Lock.
    pub const SCROLL: u16 = 0x91;
    /// Left Shift.
    pub const LSHIFT: u16 = 0xA0;
    /// Right Shift.
    pub const RSHIFT: u16 = 0xA1;
    /// Left Ctrl.
    pub const LCONTROL: u16 = 0xA2;
    /// Right Ctrl.
    pub const RCONTROL: u16 = 0xA3;
    /// Left Alt.
    pub const LMENU: u16 = 0xA4;
    /// Right Alt.
    pub const RMENU: u16 = 0xA5;
    /// `;:` on US layouts.
    pub const OEM_1: u16 = 0xBA;
    /// `=+`.
    pub const OEM_PLUS: u16 = 0xBB;
    /// `,<`.
    pub const OEM_COMMA: u16 = 0xBC;
    /// `-_`.
    pub const OEM_MINUS: u16 = 0xBD;
    /// `.>`.
    pub const OEM_PERIOD: u16 = 0xBE;
    /// `/?` on US layouts.
    pub const OEM_2: u16 = 0xBF;
    /// `` `~ `` on US layouts (the key left of `1`).
    pub const OEM_3: u16 = 0xC0;
    /// `[{` on US layouts.
    pub const OEM_4: u16 = 0xDB;
    /// `\|` on US layouts.
    pub const OEM_5: u16 = 0xDC;
    /// `]}` on US layouts.
    pub const OEM_6: u16 = 0xDD;
    /// `'"` on US layouts.
    pub const OEM_7: u16 = 0xDE;
    /// The extra `<>` / `\|` key on ISO keyboards.
    pub const OEM_102: u16 = 0xE2;
}

/// Hardware scan code of the key left of `1` (`` ` `` on US, `^` on German, `²` on French
/// layouts). [`KeyChord::matches`] accepts it for `Grave` whatever the layout maps it to.
pub const SCANCODE_GRAVE: u16 = 0x29;

const NAMED_KEYS: &[(&str, u16)] = &[
    ("Grave", vk::OEM_3),
    ("Backspace", vk::BACK),
    ("Tab", vk::TAB),
    ("Enter", vk::RETURN),
    ("Pause", vk::PAUSE),
    ("Escape", vk::ESCAPE),
    ("Space", vk::SPACE),
    ("PageUp", vk::PRIOR),
    ("PageDown", vk::NEXT),
    ("End", vk::END),
    ("Home", vk::HOME),
    ("Left", vk::LEFT),
    ("Up", vk::UP),
    ("Right", vk::RIGHT),
    ("Down", vk::DOWN),
    ("Insert", vk::INSERT),
    ("Delete", vk::DELETE),
    ("ScrollLock", vk::SCROLL),
    ("Semicolon", vk::OEM_1),
    ("Equals", vk::OEM_PLUS),
    ("Comma", vk::OEM_COMMA),
    ("Minus", vk::OEM_MINUS),
    ("Period", vk::OEM_PERIOD),
    ("Slash", vk::OEM_2),
    ("LeftBracket", vk::OEM_4),
    ("Backslash", vk::OEM_5),
    ("RightBracket", vk::OEM_6),
    ("Apostrophe", vk::OEM_7),
];

const KEY_ALIASES: &[(&str, u16)] = &[
    ("`", vk::OEM_3),
    ("~", vk::OEM_3),
    ("Tilde", vk::OEM_3),
    ("Backquote", vk::OEM_3),
    ("Esc", vk::ESCAPE),
    ("Return", vk::RETURN),
    ("Ins", vk::INSERT),
    ("Del", vk::DELETE),
    ("PgUp", vk::PRIOR),
    ("PgDn", vk::NEXT),
];

/// Returns the canonical name of a virtual-key code (`"F1"`, `"K"`, `"Grave"`), if named.
#[must_use]
pub fn key_name(key: u16) -> Option<String> {
    if let Some((name, _)) = NAMED_KEYS.iter().find(|(_, k)| *k == key) {
        return Some((*name).to_owned());
    }
    match key {
        0x30..=0x39 | 0x41..=0x5A => Some(char::from(key as u8).to_string()),
        k if (vk::NUMPAD0..vk::NUMPAD0 + 10).contains(&k) => {
            Some(format!("Numpad{}", k - vk::NUMPAD0))
        }
        k if (vk::F1..vk::F1 + 24).contains(&k) => Some(format!("F{}", k - vk::F1 + 1)),
        _ => None,
    }
}

/// Parses a key name (case-insensitive) into a virtual-key code.
#[must_use]
pub fn parse_key_name(name: &str) -> Option<u16> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    for (n, k) in NAMED_KEYS.iter().chain(KEY_ALIASES) {
        if n.eq_ignore_ascii_case(name) {
            return Some(*k);
        }
    }
    let upper = name.to_ascii_uppercase();
    if upper.len() == 1 {
        let c = upper.as_bytes()[0];
        if c.is_ascii_uppercase() || c.is_ascii_digit() {
            return Some(u16::from(c));
        }
    }
    if let Some(n) = upper.strip_prefix("NUMPAD") {
        if let Ok(d) = n.parse::<u16>() {
            if d < 10 {
                return Some(vk::NUMPAD0 + d);
            }
        }
    }
    if let Some(n) = upper.strip_prefix('F') {
        if let Ok(d) = n.parse::<u16>() {
            if (1..=24).contains(&d) {
                return Some(vk::F1 + d - 1);
            }
        }
    }
    None
}

/// A key plus required modifiers, e.g. `Ctrl+Shift+F1` (`0.x-experimental`).
///
/// Serializes as its display string, so it can sit directly in TOML (`console_hotkey = "Grave"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyChord {
    /// Win32 virtual-key code.
    pub key: u16,
    /// Modifiers that must be held (exactly; extra modifiers do not match).
    pub modifiers: Modifiers,
}

/// Error returned by [`KeyChord::parse`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid key chord '{input}': {reason}")]
pub struct KeyChordError {
    /// The rejected text.
    pub input: String,
    /// Why it was rejected.
    pub reason: String,
}

impl KeyChord {
    /// A chord with no modifiers.
    #[must_use]
    pub const fn key(key: u16) -> Self {
        Self {
            key,
            modifiers: Modifiers::empty(),
        }
    }

    /// Parses `"F1"`, `"Grave"`, `"~"`, `"Ctrl+Shift+K"` (case-insensitive; `+` separated).
    pub fn parse(text: &str) -> Result<Self, KeyChordError> {
        let err = |reason: &str| KeyChordError {
            input: text.to_owned(),
            reason: reason.to_owned(),
        };
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(err("empty"));
        }
        // "Ctrl++" would be ambiguous; '+' as a key is spelled "Equals".
        let parts: Vec<&str> = trimmed.split('+').map(str::trim).collect();
        let (key_part, mod_parts) = parts.split_last().ok_or_else(|| err("empty"))?;
        let mut modifiers = Modifiers::empty();
        for m in mod_parts {
            let flag = match m.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => Modifiers::CTRL,
                "shift" => Modifiers::SHIFT,
                "alt" => Modifiers::ALT,
                "super" | "win" => Modifiers::SUPER,
                "" => return Err(err("empty modifier")),
                _ => return Err(err(&format!("unknown modifier '{m}'"))),
            };
            if modifiers.contains(flag) {
                return Err(err(&format!("duplicate modifier '{m}'")));
            }
            modifiers |= flag;
        }
        let key =
            parse_key_name(key_part).ok_or_else(|| err(&format!("unknown key '{key_part}'")))?;
        if is_modifier_key(key) {
            return Err(err("a modifier cannot be the key"));
        }
        Ok(Self { key, modifiers })
    }

    /// `true` when a key event (`vk`, hardware `scan` code, held `mods`) triggers this chord.
    ///
    /// `Grave` also matches the physical key left of `1` by scan code, so the default
    /// console key works on non-US layouts.
    #[must_use]
    pub fn matches(&self, vk_code: u16, scan: u16, mods: Modifiers) -> bool {
        let key_ok =
            vk_code == self.key || (self.key == vk::OEM_3 && scan == SCANCODE_GRAVE && scan != 0);
        key_ok && mods == self.modifiers
    }
}

/// `true` for Shift/Ctrl/Alt/Windows keys (either side).
#[must_use]
pub fn is_modifier_key(key: u16) -> bool {
    matches!(
        key,
        vk::SHIFT
            | vk::CONTROL
            | vk::MENU
            | vk::LSHIFT
            | vk::RSHIFT
            | vk::LCONTROL
            | vk::RCONTROL
            | vk::LMENU
            | vk::RMENU
            | vk::LWIN
            | vk::RWIN
    )
}

impl fmt::Display for KeyChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.modifiers.contains(Modifiers::CTRL) {
            f.write_str("Ctrl+")?;
        }
        if self.modifiers.contains(Modifiers::SHIFT) {
            f.write_str("Shift+")?;
        }
        if self.modifiers.contains(Modifiers::ALT) {
            f.write_str("Alt+")?;
        }
        if self.modifiers.contains(Modifiers::SUPER) {
            f.write_str("Super+")?;
        }
        match key_name(self.key) {
            Some(n) => f.write_str(&n),
            None => write!(f, "VK{:#04X}", self.key),
        }
    }
}

impl std::str::FromStr for KeyChord {
    type Err = KeyChordError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for KeyChord {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for KeyChord {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(d)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

// ============================================================================
// Widget surface
// ============================================================================

/// Direction of an Up/Down history request from an input field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryDirection {
    /// Up arrow: older entry.
    Older,
    /// Down arrow: newer entry.
    Newer,
}

/// History callback: given the direction and the current text, return the replacement text
/// (or `None` to leave the field alone).
pub type HistoryFn<'a> = &'a mut dyn FnMut(HistoryDirection, &str) -> Option<String>;

/// Tab-completion callback: given the current input text, return the completed replacement text
/// (or `None` to leave the field alone).
pub type CompletionFn<'a> = &'a mut dyn FnMut(&str) -> Option<String>;

/// Options for [`WidgetUi::input_text`].
#[derive(Default)]
pub struct InputTextOptions<'a> {
    /// Grey placeholder shown while the field is empty.
    pub hint: Option<&'a str>,
    /// Report Enter as [`InputTextResult::submitted`] (and keep the text for the caller).
    pub enter_returns_true: bool,
    /// Field width in pixels; negative fills the row minus that many pixels, `None` = default.
    pub width: Option<f32>,
    /// Up/Down arrows call this to recall history.
    pub history: Option<HistoryFn<'a>>,
    /// Tab calls this to complete the current input line.
    pub completion: Option<CompletionFn<'a>>,
    /// Field cannot be edited.
    pub read_only: bool,
}

impl fmt::Debug for InputTextOptions<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InputTextOptions")
            .field("hint", &self.hint)
            .field("enter_returns_true", &self.enter_returns_true)
            .field("width", &self.width)
            .field("history", &self.history.is_some())
            .field("completion", &self.completion.is_some())
            .field("read_only", &self.read_only)
            .finish()
    }
}

/// What an input field did this frame.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct InputTextResult {
    /// The text changed.
    pub changed: bool,
    /// Enter was pressed (only with [`InputTextOptions::enter_returns_true`]).
    pub submitted: bool,
}

/// Body closure for containers (tab bars, tab items, child regions, id scopes).
pub type WidgetBody<'a> = &'a mut dyn FnMut(&mut dyn WidgetUi);

/// Object-safe immediate-mode widget surface for overlay windows (`0.x-experimental`).
///
/// Labels follow ImGui rules: text after `##` is hidden and only makes the id unique
/// (`"Value##speed"`). Every call draws for the current frame only.
pub trait WidgetUi {
    /// Plain text.
    fn text(&mut self, text: &str);
    /// Text in an RGBA colour (0..1).
    fn text_colored(&mut self, rgba: [f32; 4], text: &str);
    /// Greyed-out text.
    fn text_disabled(&mut self, text: &str);
    /// Text wrapped to the window width.
    fn text_wrapped(&mut self, text: &str);
    /// Horizontal line.
    fn separator(&mut self);
    /// Put the next widget on the same line.
    fn same_line(&mut self);
    /// Small vertical gap.
    fn spacing(&mut self);
    /// Button; `true` on the frame it is clicked.
    fn button(&mut self, label: &str) -> bool;
    /// Compact button; `true` on the frame it is clicked.
    fn small_button(&mut self, label: &str) -> bool;
    /// Selectable row; `true` on the frame it is clicked.
    fn selectable(&mut self, label: &str, selected: bool) -> bool;
    /// Checkbox; `true` when toggled this frame.
    fn checkbox(&mut self, label: &str, value: &mut bool) -> bool;
    /// Integer slider; `true` when changed this frame.
    fn slider_int(&mut self, label: &str, value: &mut i64, min: i64, max: i64) -> bool;
    /// Float slider; `true` when changed this frame.
    fn slider_float(&mut self, label: &str, value: &mut f64, min: f64, max: f64) -> bool;
    /// Drop-down; `current` indexes `items`. `true` when the selection changed.
    fn combo(&mut self, label: &str, current: &mut usize, items: &[&str]) -> bool;
    /// Single-line text field.
    fn input_text(
        &mut self,
        label: &str,
        buf: &mut String,
        opts: InputTextOptions<'_>,
    ) -> InputTextResult;
    /// Tooltip shown while the previous widget is hovered.
    fn tooltip(&mut self, text: &str);
    /// Collapsible section header; `true` while expanded.
    fn collapsing_header(&mut self, label: &str, default_open: bool) -> bool;
    /// Tab bar; call [`WidgetUi::tab_item`] inside `body`.
    fn tab_bar(&mut self, id: &str, body: WidgetBody<'_>);
    /// One tab; `body` runs only while it is selected.
    fn tab_item(&mut self, label: &str, body: WidgetBody<'_>);
    /// One tab that can be programmatically focused for this frame when `force_select` is `true`.
    fn tab_item_selected(&mut self, label: &str, force_select: bool, body: WidgetBody<'_>) {
        let _ = force_select;
        self.tab_item(label, body);
    }
    /// Scrolling child region. `size` components: `0` = fill, negative = fill minus that much.
    fn child(&mut self, id: &str, size: [f32; 2], border: bool, body: WidgetBody<'_>);
    /// Scopes widget ids so repeated labels stay distinct (e.g. one per list row).
    fn with_id(&mut self, id: &str, body: WidgetBody<'_>);
    /// Width for the next widget (negative = fill minus that much).
    fn set_next_item_width(&mut self, width: f32);
    /// Returns the key chord pressed this frame, if any (for "press a key to bind" UIs).
    /// Modifier keys alone are not reported.
    fn capture_key_chord(&mut self) -> Option<KeyChord>;
    /// Prevents Escape from closing the topmost overlay window on the next key press
    /// (for example while a keybind capture widget is listening for a key or Escape cancel).
    fn suppress_close_on_escape(&mut self) {}
    /// Give keyboard focus to the next widget.
    fn set_keyboard_focus_here(&mut self);
    /// Scroll the current window or child to the bottom.
    fn scroll_to_bottom(&mut self);
    /// `true` when the current window or child is scrolled to (or near) the bottom.
    fn is_scrolled_to_bottom(&mut self) -> bool;
    /// `true` when the previous widget is hovered.
    fn is_item_hovered(&mut self) -> bool;
    /// `true` on the frame the previous widget stops being edited after changing its value
    /// (slider released, text field left), so settings apply once instead of every drag frame.
    fn is_item_deactivated_after_edit(&mut self) -> bool;
    /// Runs `body` greyed out and non-interactive when `disabled` is `true`.
    fn disabled(&mut self, disabled: bool, body: WidgetBody<'_>);
    /// Free space left in the current window or child, in pixels.
    fn content_region_avail(&mut self) -> [f32; 2];
    /// Height of one line of text plus spacing, in pixels.
    fn line_height(&mut self) -> f32;
    /// Active UI scale factor (`1.0` at 96 DPI, `1.5` at 144 DPI, `2.0` at 4K/192 DPI).
    fn ui_scale(&mut self) -> f32 {
        1.0
    }
    /// Copies `text` to the system clipboard (does nothing where there is none).
    fn set_clipboard(&mut self, text: &str) {
        let _ = text;
    }
}

// ============================================================================
// Window registration
// ============================================================================

/// Opaque handle for a registered interactive overlay window.
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
pub struct UiWindowHandle(pub u64);

impl UiWindowHandle {
    /// Returns the underlying raw identifier.
    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Description of an interactive overlay window (`0.x-experimental`).
#[derive(Debug, Clone, PartialEq)]
pub struct WindowSpec {
    /// Globally unique id (`^[a-z0-9][a-z0-9_.-]{0,63}$`), e.g. `fablex.console`.
    pub id: String,
    /// Title bar text.
    pub title: String,
    /// Key chord that toggles the window, if any.
    pub toggle_key: Option<KeyChord>,
    /// Input taken from the game while the window is open.
    pub captures_input: InputCaptureState,
    /// Open as soon as it is registered.
    pub initially_open: bool,
    /// Escape closes it when it is the most recently opened window.
    pub close_on_escape: bool,
    /// First-use size as a fraction of the viewport (`[0.6, 0.45]`).
    pub default_size: [f32; 2],
    /// First-use position as a fraction of the viewport (top-left corner).
    pub default_pos: [f32; 2],
}

impl WindowSpec {
    /// A window that takes keyboard and mouse while open and closes on Escape.
    #[must_use]
    pub fn interactive(id: &str, title: &str) -> Self {
        Self {
            id: id.to_owned(),
            title: title.to_owned(),
            toggle_key: None,
            captures_input: InputCaptureState {
                keyboard: true,
                mouse: true,
                gamepad: true,
            },
            initially_open: false,
            close_on_escape: true,
            default_size: [0.5, 0.5],
            default_pos: [0.25, 0.25],
        }
    }
}

/// Draw callback for an interactive window. Runs on the render thread, once per presented
/// frame while the window is open; keep it short and never block.
pub type WindowDrawCallback = Arc<dyn Fn(&mut dyn WidgetUi) + Send + Sync>;

/// Validates a window id (`^[a-z0-9][a-z0-9_.-]{0,63}$`).
pub fn validate_window_id(id: &str) -> Result<(), String> {
    let b = id.as_bytes();
    if b.is_empty() || b.len() > 64 {
        return Err("window id must be 1 to 64 characters".to_owned());
    }
    if !matches!(b[0], b'a'..=b'z' | b'0'..=b'9') {
        return Err("window id must start with a lowercase letter or digit".to_owned());
    }
    if !b
        .iter()
        .all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-'))
    {
        return Err("window id may only use a-z, 0-9, '_', '.' and '-'".to_owned());
    }
    Ok(())
}

// ============================================================================
// Headless implementation for tests
// ============================================================================

/// Headless [`WidgetUi`] for unit tests: records draws and replays scripted input.
///
/// Labels are matched with their `##id` suffix, and ids pushed by containers are not part
/// of the key, so script with the exact label you pass to the widget.
#[derive(Debug, Default)]
pub struct RecordingUi {
    /// One entry per widget drawn, e.g. `text:hello`, `button:Clear`.
    pub log: Vec<String>,
    clicks: BTreeSet<String>,
    typed: BTreeMap<String, (String, bool)>,
    history: BTreeMap<String, HistoryDirection>,
    completions: BTreeSet<String>,
    checkbox_toggles: BTreeSet<String>,
    combo_picks: BTreeMap<String, usize>,
    chords: VecDeque<KeyChord>,
    /// Reported by [`WidgetUi::is_scrolled_to_bottom`].
    pub at_bottom: bool,
    /// Selected tab label per tab bar id (default: the first tab).
    pub selected_tabs: BTreeMap<String, String>,
    /// Collapsing headers the script expanded.
    pub expanded: BTreeSet<String>,
    /// `true` if a widget called [`WidgetUi::suppress_close_on_escape`] during the draw pass.
    pub escape_suppressed: bool,
    /// Scale reported by [`WidgetUi::ui_scale`] (`0.0` defaults to `1.0`).
    pub scale: f32,
    current_tab_bar: Vec<(String, bool)>,
    disabled_depth: usize,
    last_item_edited: bool,
    slider_values: BTreeMap<String, f64>,
}

impl RecordingUi {
    /// New recorder, scrolled to the bottom.
    #[must_use]
    pub fn new() -> Self {
        Self {
            at_bottom: true,
            scale: 1.0,
            ..Self::default()
        }
    }
    /// The button with this label reports a click on the next frame drawn.
    pub fn click(&mut self, label: &str) {
        self.clicks.insert(label.to_owned());
    }
    /// The field with this label gets `text` (replacing its content); `submit` presses Enter.
    pub fn type_text(&mut self, label: &str, text: &str, submit: bool) {
        self.typed
            .insert(label.to_owned(), (text.to_owned(), submit));
    }
    /// Press Up (`Older`) or Down (`Newer`) in the field with this label.
    pub fn press_history(&mut self, label: &str, dir: HistoryDirection) {
        self.history.insert(label.to_owned(), dir);
    }
    /// Press Tab in the field with this label to invoke its completion callback.
    pub fn press_tab(&mut self, label: &str) {
        self.completions.insert(label.to_owned());
    }
    /// Toggle the checkbox with this label.
    pub fn toggle_checkbox(&mut self, label: &str) {
        self.checkbox_toggles.insert(label.to_owned());
    }
    /// Drag the slider with this label to `value` (clamped to its range) and release it.
    pub fn set_slider(&mut self, label: &str, value: f64) {
        self.slider_values.insert(label.to_owned(), value);
    }
    /// Pick item `index` in the combo with this label.
    pub fn pick(&mut self, label: &str, index: usize) {
        self.combo_picks.insert(label.to_owned(), index);
    }
    /// Report `chord` from the next [`WidgetUi::capture_key_chord`] call.
    pub fn press_chord(&mut self, chord: KeyChord) {
        self.chords.push_back(chord);
    }
    fn disabled_depth_active(&self) -> bool {
        self.disabled_depth > 0
    }
    /// `true` if any log entry equals `entry`.
    #[must_use]
    pub fn drew(&self, entry: &str) -> bool {
        self.log.iter().any(|l| l == entry)
    }
    /// Log entries that start with `prefix`.
    #[must_use]
    pub fn entries(&self, prefix: &str) -> Vec<&str> {
        self.log
            .iter()
            .filter(|l| l.starts_with(prefix))
            .map(String::as_str)
            .collect()
    }
}

impl WidgetUi for RecordingUi {
    fn set_clipboard(&mut self, text: &str) {
        self.log.push(format!("clipboard:{text}"));
    }
    fn text(&mut self, text: &str) {
        self.log.push(format!("text:{text}"));
    }
    fn text_colored(&mut self, rgba: [f32; 4], text: &str) {
        let _ = rgba;
        self.log.push(format!("text:{text}"));
    }
    fn text_disabled(&mut self, text: &str) {
        self.log.push(format!("text_disabled:{text}"));
    }
    fn text_wrapped(&mut self, text: &str) {
        self.log.push(format!("text:{text}"));
    }
    fn separator(&mut self) {
        self.log.push("separator".to_owned());
    }
    fn same_line(&mut self) {}
    fn spacing(&mut self) {}
    fn button(&mut self, label: &str) -> bool {
        self.log.push(format!("button:{label}"));
        !self.disabled_depth_active() && self.clicks.remove(label)
    }
    fn small_button(&mut self, label: &str) -> bool {
        self.button(label)
    }
    fn selectable(&mut self, label: &str, selected: bool) -> bool {
        self.log.push(format!(
            "selectable:{label}{}",
            if selected { " (selected)" } else { "" }
        ));
        !self.disabled_depth_active() && self.clicks.remove(label)
    }
    fn checkbox(&mut self, label: &str, value: &mut bool) -> bool {
        self.log.push(format!("checkbox:{label}"));
        if self.disabled_depth_active() {
            return false;
        }
        let toggled = self.checkbox_toggles.remove(label);
        if toggled {
            *value = !*value;
        }
        self.last_item_edited = toggled;
        toggled
    }
    fn slider_int(&mut self, label: &str, value: &mut i64, min: i64, max: i64) -> bool {
        self.log.push(format!("slider_int:{label}"));
        let target = match self.slider_values.remove(label) {
            Some(v) if !self.disabled_depth_active() => v as i64,
            _ => *value,
        };
        let clamped = target.clamp(min, max.max(min));
        let changed = clamped != *value;
        *value = clamped;
        self.last_item_edited = changed;
        changed
    }
    fn slider_float(&mut self, label: &str, value: &mut f64, min: f64, max: f64) -> bool {
        self.log.push(format!("slider_float:{label}"));
        let target = match self.slider_values.remove(label) {
            Some(v) if !self.disabled_depth_active() => v,
            _ => *value,
        };
        let clamped = target.clamp(min, max.max(min));
        let changed = (clamped - *value).abs() > f64::EPSILON;
        *value = clamped;
        self.last_item_edited = changed;
        changed
    }
    fn combo(&mut self, label: &str, current: &mut usize, items: &[&str]) -> bool {
        self.log.push(format!("combo:{label}"));
        if let Some(i) = self.combo_picks.remove(label) {
            if i < items.len() && i != *current {
                *current = i;
                return true;
            }
        }
        false
    }
    fn input_text(
        &mut self,
        label: &str,
        buf: &mut String,
        mut opts: InputTextOptions<'_>,
    ) -> InputTextResult {
        self.log.push(format!("input_text:{label}"));
        let mut res = InputTextResult::default();
        if opts.read_only || self.disabled_depth_active() {
            self.last_item_edited = false;
            return res;
        }
        if let Some(dir) = self.history.remove(label) {
            if let Some(cb) = opts.history.as_mut() {
                if let Some(next) = cb(dir, buf) {
                    *buf = next;
                    res.changed = true;
                }
            }
        }
        if self.completions.remove(label) {
            if let Some(cb) = opts.completion.as_mut() {
                if let Some(next) = cb(buf) {
                    *buf = next;
                    res.changed = true;
                }
            }
        }
        if let Some((text, submit)) = self.typed.remove(label) {
            if *buf != text {
                *buf = text;
                res.changed = true;
            }
            res.submitted = submit && opts.enter_returns_true;
        }
        // A scripted edit counts as finished on the same frame.
        self.last_item_edited = res.changed;
        res
    }
    fn tooltip(&mut self, text: &str) {
        self.log.push(format!("tooltip:{text}"));
    }
    fn collapsing_header(&mut self, label: &str, default_open: bool) -> bool {
        self.log.push(format!("header:{label}"));
        default_open || self.expanded.contains(label)
    }
    fn tab_bar(&mut self, id: &str, body: WidgetBody<'_>) {
        self.log.push(format!("tab_bar:{id}"));
        self.current_tab_bar.push((id.to_owned(), false));
        body(self);
        self.current_tab_bar.pop();
    }
    fn tab_item(&mut self, label: &str, body: WidgetBody<'_>) {
        self.tab_item_selected(label, false, body);
    }
    fn tab_item_selected(&mut self, label: &str, force_select: bool, body: WidgetBody<'_>) {
        self.log.push(format!("tab:{label}"));
        let Some((bar, any_selected)) = self.current_tab_bar.last().cloned() else {
            return;
        };
        if force_select {
            self.selected_tabs.insert(bar.clone(), label.to_owned());
        }
        let selected = match self.selected_tabs.get(&bar) {
            Some(want) => want == label,
            None => !any_selected,
        };
        if selected {
            if let Some(top) = self.current_tab_bar.last_mut() {
                top.1 = true;
            }
            body(self);
        }
    }
    fn child(&mut self, id: &str, size: [f32; 2], border: bool, body: WidgetBody<'_>) {
        let _ = (size, border);
        self.log.push(format!("child:{id}"));
        body(self);
        self.log.push(format!("end_child:{id}"));
    }
    fn with_id(&mut self, id: &str, body: WidgetBody<'_>) {
        let _ = id;
        body(self);
    }
    fn set_next_item_width(&mut self, width: f32) {
        let _ = width;
    }
    fn capture_key_chord(&mut self) -> Option<KeyChord> {
        self.chords.pop_front()
    }
    fn suppress_close_on_escape(&mut self) {
        self.escape_suppressed = true;
    }
    fn set_keyboard_focus_here(&mut self) {
        self.log.push("focus".to_owned());
    }
    fn scroll_to_bottom(&mut self) {
        self.log.push("scroll_to_bottom".to_owned());
        self.at_bottom = true;
    }
    fn is_scrolled_to_bottom(&mut self) -> bool {
        self.at_bottom
    }
    fn is_item_hovered(&mut self) -> bool {
        false
    }
    fn is_item_deactivated_after_edit(&mut self) -> bool {
        std::mem::take(&mut self.last_item_edited)
    }
    fn disabled(&mut self, disabled: bool, body: WidgetBody<'_>) {
        if disabled {
            self.disabled_depth += 1;
        }
        body(self);
        if disabled {
            self.disabled_depth -= 1;
        }
    }
    fn content_region_avail(&mut self) -> [f32; 2] {
        [800.0, 600.0]
    }
    fn line_height(&mut self) -> f32 {
        17.0 * self.ui_scale()
    }
    fn ui_scale(&mut self) -> f32 {
        if self.scale > 0.0 {
            self.scale
        } else {
            1.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_displays_chords() {
        let c = KeyChord::parse("ctrl+shift+f1").unwrap();
        assert_eq!(c.key, vk::F1);
        assert_eq!(c.modifiers, Modifiers::CTRL | Modifiers::SHIFT);
        assert_eq!(c.to_string(), "Ctrl+Shift+F1");
        assert_eq!(KeyChord::parse("~").unwrap().to_string(), "Grave");
        assert_eq!(KeyChord::parse("`").unwrap().key, vk::OEM_3);
        assert_eq!(KeyChord::parse("k").unwrap().to_string(), "K");
        assert_eq!(KeyChord::parse("Numpad5").unwrap().key, vk::NUMPAD0 + 5);
        assert_eq!(KeyChord::parse(" Insert ").unwrap().key, vk::INSERT);
        for bad in [
            "",
            "Ctrl+",
            "Hyper+K",
            "Ctrl+Ctrl+K",
            "F25",
            "Shift",
            "Banana",
        ] {
            assert!(KeyChord::parse(bad).is_err(), "{bad} should fail");
        }
    }

    #[test]
    fn grave_matches_by_scan_code_on_other_layouts() {
        let grave = KeyChord::parse("Grave").unwrap();
        assert!(grave.matches(vk::OEM_3, 0, Modifiers::empty()));
        // German layout: VK_OEM_5 on the same physical key.
        assert!(grave.matches(vk::OEM_5, SCANCODE_GRAVE, Modifiers::empty()));
        assert!(!grave.matches(vk::OEM_3, 0, Modifiers::SHIFT));
        let f1 = KeyChord::key(vk::F1);
        assert!(!f1.matches(vk::F1 + 1, SCANCODE_GRAVE, Modifiers::empty()));
    }

    #[test]
    fn chord_serde_roundtrip() {
        let c = KeyChord::parse("Alt+F12").unwrap();
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(json, "\"Alt+F12\"");
        let back: KeyChord = serde_json::from_str(&json).unwrap();
        assert_eq!(back, c);
    }

    #[test]
    fn window_ids() {
        assert!(validate_window_id("fablex.console").is_ok());
        assert!(validate_window_id("Mcm").is_err());
        assert!(validate_window_id("").is_err());
        assert!(validate_window_id("a b").is_err());
    }
}

/// Keys FableExt itself uses by default, with what they open. Mods that bind one of these
/// by default are reported as a conflict (`fablex check`, the settings menu).
pub const RESERVED_DEFAULT_KEYS: &[(&str, &str)] = &[
    ("Grave", "the FableExt console"),
    ("F10", "the mod settings menu"),
    ("F9", "the game object explorer"),
];

/// One key binding, for conflict detection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyUse {
    /// Who binds it: a mod ID, or `"fablex"` for FableExt's own keys.
    pub owner: String,
    /// What it does, such as a keybind id or label.
    pub action: String,
    /// The chord.
    pub chord: KeyChord,
}

/// FableExt's own default keys as [`KeyUse`]s, owned by `"fablex"`.
#[must_use]
pub fn reserved_key_uses() -> Vec<KeyUse> {
    RESERVED_DEFAULT_KEYS
        .iter()
        .filter_map(|(key, action)| {
            KeyChord::parse(key).ok().map(|chord| KeyUse {
                owner: "fablex".to_owned(),
                action: (*action).to_owned(),
                chord,
            })
        })
        .collect()
}

/// Groups bindings that use the same chord. Only groups of two or more are returned, in
/// chord order; a group made only of FableExt's own keys is never a conflict.
#[must_use]
pub fn keybind_conflicts(uses: &[KeyUse]) -> Vec<Vec<KeyUse>> {
    let mut by_chord: std::collections::BTreeMap<(u16, u8), Vec<KeyUse>> =
        std::collections::BTreeMap::new();
    for u in uses {
        by_chord
            .entry((u.chord.key, u.chord.modifiers.bits()))
            .or_default()
            .push(u.clone());
    }
    by_chord
        .into_values()
        .filter(|g| g.len() > 1 && g.iter().any(|u| u.owner != "fablex"))
        .collect()
}

#[cfg(test)]
mod keybind_conflict_tests {
    use super::*;

    fn use_of(owner: &str, action: &str, chord: &str) -> KeyUse {
        KeyUse {
            owner: owner.into(),
            action: action.into(),
            chord: KeyChord::parse(chord).unwrap(),
        }
    }

    #[test]
    fn same_chord_conflicts_regardless_of_spelling() {
        let mut uses = reserved_key_uses();
        uses.push(use_of("a", "god", "ctrl+f8"));
        uses.push(use_of("b", "fly", "Ctrl+F8"));
        uses.push(use_of("c", "menu", "F8"));
        uses.push(use_of("d", "console", "`"));
        let groups = keybind_conflicts(&uses);
        assert_eq!(groups.len(), 2, "{groups:#?}");
        assert!(groups
            .iter()
            .any(|g| g.iter().any(|u| u.owner == "d") && g.iter().any(|u| u.owner == "fablex")));
        assert!(groups
            .iter()
            .any(|g| g.iter().map(|u| u.owner.as_str()).collect::<Vec<_>>() == ["a", "b"]));
    }

    #[test]
    fn fablex_keys_alone_are_not_a_conflict() {
        assert!(keybind_conflicts(&reserved_key_uses()).is_empty());
    }
}
