//! What the overlay last drew, for the self-test script outside the game. It is only filled in
//! while the self-test watches the overlay.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// What the overlay drew.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct OverlaySeen {
    /// Overlay frames handed to the GPU.
    pub frames: u64,
    /// Size of the game's picture in the last frame.
    pub viewport: [u32; 2],
    /// The game's picture was HDR in the last frame.
    pub hdr: bool,
    /// Interactive windows in the last frame.
    pub windows: usize,
    /// How many pixels of a window's content did not fit its width in the last frame.
    pub cut_off: f32,
    /// Codes of every notice drawn so far, such as `FX-E407`.
    pub notices: BTreeSet<String>,
}

static WATCHED: AtomicBool = AtomicBool::new(false);
static SEEN: Mutex<Option<OverlaySeen>> = Mutex::new(None);

/// Starts remembering what the overlay draws.
pub fn watch() {
    WATCHED.store(true, Ordering::Release);
}

/// What the overlay drew since [`watch`].
#[must_use]
pub fn seen() -> OverlaySeen {
    SEEN.lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_default()
}

/// The code in a notice line, `[WARN] FX-E407: ...`.
fn notice_code(line: &str) -> Option<&str> {
    let (code, _) = line
        .strip_prefix('[')?
        .split_once("] ")?
        .1
        .split_once(':')?;
    code.starts_with("FX-").then_some(code)
}

/// One overlay frame was handed to the GPU. `lines` are the lines of its corner panel.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn note_frame(
    viewport: [u32; 2],
    hdr: bool,
    windows: usize,
    cut_off: f32,
    lines: &[String],
) {
    if !WATCHED.load(Ordering::Acquire) {
        return;
    }
    let mut guard = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let seen = guard.get_or_insert_with(OverlaySeen::default);
    seen.frames += 1;
    seen.viewport = viewport;
    seen.hdr = hdr;
    seen.windows = windows;
    seen.cut_off = cut_off;
    for code in lines.iter().filter_map(|l| notice_code(l)) {
        if !seen.notices.contains(code) {
            seen.notices.insert(code.to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_notices_and_the_last_frame() {
        let lines = [
            "[WARN] FX-E407: 2 mods are off".to_owned(),
            "plain".to_owned(),
        ];
        note_frame([1, 1], false, 0, 0.0, &lines);
        assert_eq!(seen(), OverlaySeen::default(), "nobody watches yet");
        watch();
        note_frame([640, 360], false, 0, 0.0, &lines);
        note_frame([1280, 720], true, 1, 4.0, &[]);
        let seen = seen();
        assert_eq!((seen.frames, seen.viewport), (2, [1280, 720]));
        assert!(seen.hdr && seen.windows == 1 && seen.cut_off == 4.0);
        assert_eq!(seen.notices.into_iter().collect::<Vec<_>>(), ["FX-E407"]);
    }

    #[test]
    fn finds_the_code_of_a_notice() {
        assert_eq!(notice_code("[ERROR] FX-E401: a: b"), Some("FX-E401"));
        assert_eq!(notice_code("[SELFTEST-A] ####"), None);
        assert_eq!(notice_code("overlay frame 3"), None);
    }
}
