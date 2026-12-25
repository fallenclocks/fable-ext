//! Cross-platform overlay layout, HiDPI/4K scaling, ultrawide window clamping, notice severity
//! coloring, and XInput gamepad chord parsing/edge-detection.
//!
//! Kept free of Win32 and Dear ImGui dependencies so all math and chord detection run under
//! unit tests on both Linux and Windows.

use crate::config::OverlayUiConfig;

/// Standard Windows baseline DPI (100% scaling).
pub const BASE_DPI: u32 = 96;
/// Minimum allowed UI scale factor.
pub const MIN_UI_SCALE: f32 = 0.5;
/// Maximum allowed UI scale factor.
pub const MAX_UI_SCALE: f32 = 4.0;
/// Minimum effective rasterized font pixel size.
pub const MIN_FONT_PIXELS: f32 = 10.0;
/// Maximum effective rasterized font pixel size.
pub const MAX_FONT_PIXELS: f32 = 72.0;

/// XInput gamepad button bitmask constants (`XINPUT_GAMEPAD_*`).
pub mod xinput_btn {
    /// D-pad Up.
    pub const DPAD_UP: u16 = 0x0001;
    /// D-pad Down.
    pub const DPAD_DOWN: u16 = 0x0002;
    /// D-pad Left.
    pub const DPAD_LEFT: u16 = 0x0004;
    /// D-pad Right.
    pub const DPAD_RIGHT: u16 = 0x0008;
    /// Start / Menu button.
    pub const START: u16 = 0x0010;
    /// Back / View / Select button.
    pub const BACK: u16 = 0x0020;
    /// Left thumbstick click (LS / L3).
    pub const LEFT_THUMB: u16 = 0x0040;
    /// Right thumbstick click (RS / R3).
    pub const RIGHT_THUMB: u16 = 0x0080;
    /// Left bumper / shoulder (LB / L1).
    pub const LEFT_SHOULDER: u16 = 0x0100;
    /// Right bumper / shoulder (RB / R1).
    pub const RIGHT_SHOULDER: u16 = 0x0200;
    /// Face button A (South / Cross).
    pub const A: u16 = 0x1000;
    /// Face button B (East / Circle).
    pub const B: u16 = 0x2000;
    /// Face button X (West / Square).
    pub const X: u16 = 0x4000;
    /// Face button Y (North / Triangle).
    pub const Y: u16 = 0x8000;
}

/// Default controller chord to toggle the F10 Mod Settings menu (`LB+RB+Back`).
pub const DEFAULT_GAMEPAD_MENU_CHORD: &str = "LB+RB+Back";

/// Default controller chord bitmask (`LB | RB | Back`).
pub const DEFAULT_GAMEPAD_MENU_MASK: u16 =
    xinput_btn::LEFT_SHOULDER | xinput_btn::RIGHT_SHOULDER | xinput_btn::BACK;

/// Resolves the effective UI scale factor from `[ui]` settings and window DPI (`GetDpiForWindow`).
///
/// When `cfg.ui_scale_percent == 0`, uses `window_dpi / 96.0` (falling back to `1.0` when
/// `window_dpi == 0`). Explicit values override DPI detection. Always clamped to `[0.5, 4.0]`.
#[must_use]
pub fn resolve_ui_scale(cfg: &OverlayUiConfig, window_dpi: u32) -> f32 {
    let raw = if cfg.ui_scale_percent > 0 {
        f32::from(cfg.ui_scale_percent) / 100.0
    } else if window_dpi > 0 {
        window_dpi as f32 / BASE_DPI as f32
    } else {
        1.0
    };
    raw.clamp(MIN_UI_SCALE, MAX_UI_SCALE)
}

/// Computes the rasterized atlas font pixel size for `cfg` and `ui_scale`.
#[must_use]
pub fn resolve_font_pixels(cfg: &OverlayUiConfig, ui_scale: f32) -> f32 {
    let base = cfg.font_size_px();
    (base * ui_scale)
        .round()
        .clamp(MIN_FONT_PIXELS, MAX_FONT_PIXELS)
}

/// Computes a window's initial `(pos, size)` in viewport pixels, clamping excessive width on
/// ultrawide displays (e.g. 21:9 / 32:9) and keeping minimum sizes legible under HiDPI scaling.
#[must_use]
pub fn clamp_default_window_rect(
    display: [f32; 2],
    default_pos: [f32; 2],
    default_size: [f32; 2],
    ui_scale: f32,
) -> ([f32; 2], [f32; 2]) {
    let disp_w = display[0].max(1.0);
    let disp_h = display[1].max(1.0);
    let scale = ui_scale.clamp(MIN_UI_SCALE, MAX_UI_SCALE);

    // On ultrawide screens (aspect > ~16:9), cap percentage-based default widths to a 16:9
    // logical viewport so windows stay centered and comfortable instead of stretching across 5120px.
    let logical_w = disp_w.min(disp_h * (16.0 / 9.0));
    let min_w = (240.0 * scale).min(disp_w * 0.95);
    let min_h = (140.0 * scale).min(disp_h * 0.95);

    let width = (logical_w * default_size[0]).max(min_w).min(disp_w * 0.95);
    let height = (disp_h * default_size[1]).max(min_h).min(disp_h * 0.95);

    // Preserve left/right alignment within the centered 16:9 safe zone on ultrawide displays.
    let letterbox_x = ((disp_w - logical_w) * 0.5).max(0.0);
    let raw_x = letterbox_x + logical_w * default_pos[0];
    let raw_y = disp_h * default_pos[1];

    let x = raw_x.clamp(0.0, (disp_w - width).max(0.0));
    let y = raw_y.clamp(0.0, (disp_h - height).max(0.0));
    ([x, y], [width, height])
}

/// Parses a human-readable gamepad button chord such as `"LB+RB+Back"` or `"L1+R1+Start"` into
/// an XInput `wButtons` bitmask.
///
/// An empty string or `"none"`/`"off"` returns `Ok(0)` (disabled).
pub fn parse_gamepad_chord(spec: &str) -> Result<u16, String> {
    let trimmed = spec.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("none")
        || trimmed.eq_ignore_ascii_case("off")
    {
        return Ok(0);
    }
    let mut mask = 0u16;
    for part in trimmed.split('+') {
        let token = part.trim().to_ascii_lowercase();
        let bit = match token.as_str() {
            "dpad_up" | "dpadup" | "up" => xinput_btn::DPAD_UP,
            "dpad_down" | "dpaddown" | "down" => xinput_btn::DPAD_DOWN,
            "dpad_left" | "dpadleft" | "left" => xinput_btn::DPAD_LEFT,
            "dpad_right" | "dpadright" | "right" => xinput_btn::DPAD_RIGHT,
            "start" | "menu" | "options" => xinput_btn::START,
            "back" | "select" | "view" | "share" => xinput_btn::BACK,
            "ls" | "l3" | "left_thumb" | "leftthumb" => xinput_btn::LEFT_THUMB,
            "rs" | "r3" | "right_thumb" | "rightthumb" => xinput_btn::RIGHT_THUMB,
            "lb" | "l1" | "left_shoulder" | "leftshoulder" => xinput_btn::LEFT_SHOULDER,
            "rb" | "r1" | "right_shoulder" | "rightshoulder" => xinput_btn::RIGHT_SHOULDER,
            "a" | "cross" | "south" => xinput_btn::A,
            "b" | "circle" | "east" => xinput_btn::B,
            "x" | "square" | "west" => xinput_btn::X,
            "y" | "triangle" | "north" => xinput_btn::Y,
            "" => return Err(format!("empty button token in gamepad chord '{spec}'")),
            _ => return Err(format!("unknown gamepad button '{part}' in '{spec}'")),
        };
        mask |= bit;
    }
    Ok(mask)
}

/// Edge-detector for a held gamepad chord so holding `LB+RB+Back` toggles the menu exactly once
/// per press instead of flickering every frame.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct GamepadChordDetector {
    mask: u16,
    was_pressed: bool,
}

impl GamepadChordDetector {
    /// Creates a detector for `mask` (`0` = disabled).
    #[must_use]
    pub const fn new(mask: u16) -> Self {
        Self {
            mask,
            was_pressed: false,
        }
    }

    /// Updates the configured button mask and resets edge state.
    pub fn set_mask(&mut self, mask: u16) {
        self.mask = mask;
        self.was_pressed = false;
    }

    /// Returns `true` on the rising edge when all buttons in `mask` become held together.
    pub fn update(&mut self, buttons: u16) -> bool {
        if self.mask == 0 {
            self.was_pressed = false;
            return false;
        }
        let pressed = (buttons & self.mask) == self.mask;
        let triggered = pressed && !self.was_pressed;
        self.was_pressed = pressed;
        triggered
    }
}

/// Panel lines of the in-game self-test and their colours. `selftest.ps1` looks for the first
/// colour above the second in a picture of the game window, to see that the overlay is on screen.
pub const SELFTEST_MARKS: [(&str, [f32; 4]); 2] = [
    ("[SELFTEST-A] ################", [1.0, 0.0, 1.0, 1.0]),
    ("[SELFTEST-B] ################", [0.0, 1.0, 0.0, 1.0]),
];

/// Returns a display RGBA tint for a corner overlay notice line based on its `[SEVERITY]` prefix.
#[must_use]
pub fn notice_line_color(line: &str) -> Option<[f32; 4]> {
    if line.starts_with("[ERROR]") {
        Some([1.0, 0.45, 0.40, 1.0])
    } else if line.starts_with("[WARN]") {
        Some([1.0, 0.85, 0.30, 1.0])
    } else if line.starts_with("[INFO]") {
        Some([0.75, 0.92, 1.0, 1.0])
    } else {
        SELFTEST_MARKS
            .iter()
            .find(|(mark, _)| *mark == line)
            .map(|(_, rgba)| *rgba)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_auto_and_explicit_dpi_scale() {
        let auto = OverlayUiConfig::default();
        assert!((resolve_ui_scale(&auto, 96) - 1.0).abs() < 1e-4);
        assert!((resolve_ui_scale(&auto, 144) - 1.5).abs() < 1e-4);
        assert!((resolve_ui_scale(&auto, 192) - 2.0).abs() < 1e-4);
        assert!((resolve_ui_scale(&auto, 0) - 1.0).abs() < 1e-4);

        let manual = OverlayUiConfig {
            ui_scale_percent: 175,
            font_size_tenths: 180,
            ..OverlayUiConfig::default()
        };
        assert!((resolve_ui_scale(&manual, 96) - 1.75).abs() < 1e-4);
        assert!((resolve_font_pixels(&manual, 1.75) - 32.0).abs() < 1e-4);
    }

    #[test]
    fn clamps_ultrawide_window_width_and_centers_safe_zone() {
        // 32:9 super-ultrawide (5120x1440): logical 16:9 width is 2560, letterbox is 1280.
        let (pos, size) =
            clamp_default_window_rect([5120.0, 1440.0], [0.19, 0.15], [0.62, 0.7], 1.5);
        assert!(size[0] <= 2560.0 * 0.62 + 1.0, "got width {}", size[0]);
        assert!(
            pos[0] >= 1280.0,
            "expected centered safe-zone x >= 1280, got {}",
            pos[0]
        );
        assert!((size[1] - 1440.0 * 0.7).abs() < 1.0);
    }

    #[test]
    fn parses_gamepad_chords_and_detects_rising_edge_only() {
        let mask = parse_gamepad_chord(DEFAULT_GAMEPAD_MENU_CHORD).unwrap();
        assert_eq!(mask, DEFAULT_GAMEPAD_MENU_MASK);
        assert_eq!(
            parse_gamepad_chord("L1 + R1 + View").unwrap(),
            DEFAULT_GAMEPAD_MENU_MASK
        );
        assert_eq!(parse_gamepad_chord("").unwrap(), 0);
        assert_eq!(parse_gamepad_chord("none").unwrap(), 0);
        assert!(parse_gamepad_chord("LB+Banana").is_err());

        let mut det = GamepadChordDetector::new(mask);
        assert!(!det.update(xinput_btn::LEFT_SHOULDER | xinput_btn::RIGHT_SHOULDER));
        assert!(det.update(mask));
        // Holding across frames must not retrigger.
        assert!(!det.update(mask));
        assert!(!det.update(mask | xinput_btn::A));
        // Releasing one button arms the next press.
        assert!(!det.update(xinput_btn::LEFT_SHOULDER));
        assert!(det.update(mask));
    }

    #[test]
    fn classifies_notice_severity_colors() {
        assert!(notice_line_color("[ERROR] FX-E403: failed").is_some());
        assert!(notice_line_color("[WARN] FX-W080: guarded").is_some());
        assert!(notice_line_color("[INFO] FX-I430: resumed").is_some());
        assert!(notice_line_color("plain line").is_none());
        for (line, rgba) in SELFTEST_MARKS {
            assert_eq!(notice_line_color(line), Some(rgba));
        }
    }
}
