//! The in-game console window: [`fablex_script::Console`] drawn in the overlay.
//!
//! The window is registered at Stage 0 (so its toggle key works even before mods load)
//! and shows a waiting message until Stage 1 attaches a [`Console`]. Input typed in the
//! window is queued and runs on the next runtime tick, with the runtime lock held, like
//! every other piece of Lua; the window only ever draws a snapshot, so a slow command
//! never stalls the render thread inside the overlay.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use fablex_addrlib::Addressing as _;
use fablex_bridge_api::{
    HistoryDirection, InputTextOptions, KeyChord, OverlayUiRegistry, UiWindowHandle, WidgetUi,
    WindowDrawCallback, WindowSpec,
};
use fablex_script::console::{ConsoleLevel, IdEntry, IdSource, IdStatus, ViewLine};
use fablex_script::Console;

/// Window id of the console.
pub const CONSOLE_WINDOW_ID: &str = "fablex.console";
/// Default toggle key: the key left of `1` (`` ` `` / `~` on US layouts).
pub const DEFAULT_CONSOLE_HOTKEY: &str = "Grave";
/// Owner mod id used for the window registration.
pub const CONSOLE_OWNER: &str = "fablex";
/// Lines drawn at most (the newest); older ones stay reachable with the filter.
pub const MAX_DRAWN_LINES: usize = 500;

const LEVELS: [ConsoleLevel; 5] = [
    ConsoleLevel::Trace,
    ConsoleLevel::Debug,
    ConsoleLevel::Info,
    ConsoleLevel::Warn,
    ConsoleLevel::Error,
];
const LEVEL_NAMES: [&str; 5] = ["trace", "debug", "info", "warn", "error"];

#[derive(Debug, Clone)]
enum Pending {
    Submit(String),
    SetLevel(ConsoleLevel),
    SetFilter(String),
}

#[derive(Debug, Default)]
struct Snapshot {
    lines: Vec<ViewLine>,
    hidden: usize,
    dropped: u64,
    /// Bumped when new lines arrived (the window scrolls if it was at the bottom).
    gen: u64,
}

#[derive(Default)]
struct Shared {
    console: Mutex<Option<Console>>,
    history_path: Mutex<Option<std::path::PathBuf>>,
    pending: Mutex<Vec<Pending>>,
    snapshot: Mutex<Arc<Snapshot>>,
    gen: AtomicU64,
    typed: Mutex<TypedState>,
}

/// The console as the player last saw it, for the overlay check of the self-test.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TypedState {
    /// The text in the input line.
    pub input: String,
    /// The log shows its newest line.
    pub at_bottom: bool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn shared() -> &'static Arc<Shared> {
    static SHARED: OnceLock<Arc<Shared>> = OnceLock::new();
    SHARED.get_or_init(|| Arc::new(Shared::default()))
}

/// Per-window UI state (input line, filter box, scroll behaviour).
struct UiState {
    input: String,
    filter: String,
    level: usize,
    autoscroll: bool,
    seen_gen: u64,
    last_drawn: Option<Instant>,
    focus_input: bool,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            input: String::new(),
            filter: String::new(),
            level: 0,
            autoscroll: true,
            seen_gen: 0,
            last_drawn: None,
            focus_input: true,
        }
    }
}

/// Parses `ui.console_hotkey`, falling back to the default (and saying why) when invalid.
#[must_use]
pub fn parse_hotkey(text: Option<&str>) -> (KeyChord, Option<String>) {
    let default = KeyChord::parse(DEFAULT_CONSOLE_HOTKEY).expect("default hotkey parses");
    match text {
        None => (default, None),
        Some(t) => match KeyChord::parse(t) {
            Ok(k) => (k, None),
            Err(e) => (
                default,
                Some(format!("{e}; using {DEFAULT_CONSOLE_HOTKEY}")),
            ),
        },
    }
}

/// The console's window description.
#[must_use]
pub fn window_spec(hotkey: KeyChord) -> WindowSpec {
    let mut spec = WindowSpec::interactive(CONSOLE_WINDOW_ID, "FableExt Console");
    spec.toggle_key = Some(hotkey);
    spec.default_pos = [0.02, 0.03];
    spec.default_size = [0.55, 0.45];
    spec
}

/// Registers the console window with the overlay.
pub fn register(registry: &OverlayUiRegistry, hotkey: KeyChord) -> Result<UiWindowHandle, String> {
    let state = Arc::new(Mutex::new(UiState::default()));
    let cb: WindowDrawCallback = Arc::new(move |ui: &mut dyn WidgetUi| {
        draw(ui, &mut lock(&state));
    });
    registry
        .register_window(CONSOLE_OWNER, window_spec(hotkey), cb)
        .map_err(|e| e.to_string())
}

/// Attaches the live console (Stage 1). Lines logged before this point are pulled in on
/// the first sync.
pub fn attach(console: Console) {
    attach_with_history(console, None);
}

/// Attaches the live console (Stage 1) and loads/persists command history at `history_path`.
pub fn attach_with_history(mut console: Console, history_path: Option<std::path::PathBuf>) {
    if let Some(ref path) = history_path {
        console.load_history_file(path);
    }
    let s = shared();
    *lock(&s.history_path) = history_path;
    *lock(&s.console) = Some(console);
    s.gen.fetch_add(1, Ordering::AcqRel);
}

/// Drops the console (shutdown), flushing persisted command history if configured.
pub fn detach() {
    let s = shared();
    let history_path = lock(&s.history_path).take();
    if let (Some(path), Some(console)) = (history_path, lock(&s.console).take()) {
        console.save_history_file(&path);
    }
    lock(&s.pending).clear();
    *lock(&s.snapshot) = Arc::new(Snapshot::default());
}

/// `true` once Stage 1 attached a console.
#[must_use]
pub fn is_attached() -> bool {
    lock(&shared().console).is_some()
}

/// Queues a line as if typed into the console (runs on the next [`tick`]).
pub fn queue_submit(line: &str) {
    lock(&shared().pending).push(Pending::Submit(line.to_owned()));
}

/// Runtime-tick side: runs queued input, pulls new logs while the window is open, and
/// refreshes the snapshot the window draws. Call with the runtime lock held.
pub fn tick(window_open: bool) {
    let s = shared();
    let pending: Vec<Pending> = std::mem::take(&mut *lock(&s.pending));
    if pending.is_empty() && !window_open {
        return;
    }
    let mut guard = lock(&s.console);
    let Some(console) = guard.as_mut() else {
        return;
    };
    let mut submitted_any = false;
    for p in pending {
        match p {
            Pending::Submit(line) => {
                console.submit(&line);
                submitted_any = true;
            }
            Pending::SetLevel(l) => console.set_min_level(l),
            Pending::SetFilter(f) => console.set_text_filter(&f),
        }
    }
    if submitted_any {
        if let Some(ref path) = *lock(&s.history_path) {
            console.save_history_file(path);
        }
    }
    console.sync();
    if console.is_dirty() {
        let view = console.view();
        let gen = if view.scroll_to_bottom {
            s.gen.fetch_add(1, Ordering::AcqRel) + 1
        } else {
            s.gen.load(Ordering::Acquire)
        };
        *lock(&s.snapshot) = Arc::new(Snapshot {
            lines: view.lines,
            hidden: view.hidden_count,
            dropped: view.dropped_count,
            gen,
        });
    }
}

/// Visible console text, newest last (for the self-test and tests).
#[must_use]
pub fn snapshot_text() -> Vec<String> {
    lock(&shared().snapshot)
        .lines
        .iter()
        .map(|l| l.text.clone())
        .collect()
}

/// The console as it was last drawn.
#[must_use]
pub fn typed_state() -> TypedState {
    lock(&shared().typed).clone()
}

fn history(dir: HistoryDirection, current: &str) -> Option<String> {
    // Same thread as the tick in practice; never block the render thread if not.
    let mut guard = shared().console.try_lock().ok()?;
    let console = guard.as_mut()?;
    match dir {
        HistoryDirection::Older => console.history_prev(current),
        HistoryDirection::Newer => console.history_next(),
    }
}

fn complete(current: &str) -> Option<String> {
    let guard = shared().console.try_lock().ok()?;
    guard.as_ref()?.complete(current)
}

fn draw(ui: &mut dyn WidgetUi, st: &mut UiState) {
    let now = Instant::now();
    if st
        .last_drawn
        .is_none_or(|t| now.duration_since(t) > Duration::from_millis(250))
    {
        // Just opened: type straight away.
        st.focus_input = true;
    }
    st.last_drawn = Some(now);

    let s = shared();
    let attached = is_attached();
    let snap = Arc::clone(&lock(&s.snapshot));
    let scale = ui.ui_scale().max(0.5);

    // Toolbar: level, filter, clear, copy, auto-scroll.
    ui.set_next_item_width(90.0 * scale);
    let mut level = st.level;
    if ui.combo("##level", &mut level, &LEVEL_NAMES) {
        st.level = level;
        lock(&s.pending).push(Pending::SetLevel(LEVELS[level.min(LEVELS.len() - 1)]));
    }
    ui.tooltip("Lowest log level shown");
    ui.same_line();
    let filter = ui.input_text(
        "##filter",
        &mut st.filter,
        InputTextOptions {
            hint: Some("filter"),
            width: Some(180.0 * scale),
            ..InputTextOptions::default()
        },
    );
    if filter.changed {
        lock(&s.pending).push(Pending::SetFilter(st.filter.clone()));
    }
    ui.same_line();
    if ui.small_button("Clear") {
        lock(&s.pending).push(Pending::Submit("clear".to_owned()));
    }
    ui.same_line();
    if ui.small_button("Copy") {
        let skip = snap.lines.len().saturating_sub(MAX_DRAWN_LINES);
        let text: Vec<&str> = snap.lines[skip..].iter().map(|l| l.text.as_str()).collect();
        ui.set_clipboard(&text.join("\n"));
    }
    ui.tooltip("Copy visible console lines to clipboard");
    ui.same_line();
    ui.checkbox("Auto-scroll", &mut st.autoscroll);
    if snap.hidden > 0 {
        ui.same_line();
        ui.text_disabled(&format!("{} hidden", snap.hidden));
    }

    // Log area.
    let footer = ui.line_height() + 10.0 * scale;
    let new_lines = snap.gen != st.seen_gen;
    st.seen_gen = snap.gen;
    let autoscroll = st.autoscroll;
    let mut log_at_bottom = true;
    ui.child("##log", [0.0, -footer], true, &mut |ui| {
        if !attached {
            ui.text_wrapped(
                "Scripts are not running yet. The console starts when mods load \
                 (FableExt Stage 1); this window stays usable meanwhile.",
            );
            return;
        }
        let at_bottom = ui.is_scrolled_to_bottom();
        log_at_bottom = at_bottom;
        let skip = snap.lines.len().saturating_sub(MAX_DRAWN_LINES);
        if skip > 0 || snap.dropped > 0 {
            ui.text_disabled(&format!(
                "{} earlier lines not shown (use the filter to find them)",
                skip as u64 + snap.dropped
            ));
        }
        for line in &snap.lines[skip..] {
            ui.text_colored(line.color.rgba(), &line.text);
        }
        if new_lines && autoscroll && at_bottom {
            ui.scroll_to_bottom();
        }
    });

    // Input line.
    ui.text(">");
    ui.same_line();
    if st.focus_input {
        ui.set_keyboard_focus_here();
        st.focus_input = false;
    }
    let mut hist = history;
    let mut comp = complete;
    let res = ui.input_text(
        "##console_input",
        &mut st.input,
        InputTextOptions {
            hint: Some(if attached {
                "Lua or a command (help, Tab to complete)"
            } else {
                "waiting for scripts to load"
            }),
            enter_returns_true: true,
            width: Some(-1.0),
            history: Some(&mut hist),
            completion: Some(&mut comp),
            read_only: !attached,
        },
    );
    if res.submitted {
        let line = std::mem::take(&mut st.input);
        if !line.trim().is_empty() {
            queue_submit(&line);
        }
        // ImGui drops focus on Enter; keep typing.
        st.focus_input = true;
        st.autoscroll = true;
    }
    if crate::selftest::watches_overlay() {
        *lock(&s.typed) = TypedState {
            input: st.input.clone(),
            at_bottom: log_at_bottom,
        };
    }
}

// ----------------------------------------------------------------------------
// Self-test cases (console.window, console.lua, console.capture)
// ----------------------------------------------------------------------------

/// Facts the console self-test needs each tick.
#[derive(Debug, Clone, Copy)]
pub struct SelftestFacts {
    /// `ui.overlay_enabled` for this session.
    pub overlay_enabled: bool,
    /// Input layer status from the bridge.
    pub input: forzatech_bridge::OverlayInputStatus,
    /// Runtime frame number.
    pub frame: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TestPhase {
    Start,
    WaitAttach { since: u64 },
    Lua { since: u64 },
    CaptureOpen { since: u64, drawn0: u64 },
    CaptureClose { since: u64, drawn: u64 },
    Done,
}

static TEST_PHASE: Mutex<TestPhase> = Mutex::new(TestPhase::Start);

const CASE_WINDOW: &str = "console.window";
const CASE_LUA: &str = "console.lua";
const CASE_CAPTURE: &str = "console.capture";

/// One self-test tick for the console cases. Runtime lock held.
pub fn selftest_step(registry: &OverlayUiRegistry, f: SelftestFacts) {
    use crate::selftest::{mark_started, runtime_result, waits_for, Status};
    let any = [CASE_WINDOW, CASE_LUA, CASE_CAPTURE]
        .iter()
        .any(|c| waits_for(c));
    let mut phase = lock(&TEST_PHASE);
    if !any || *phase == TestPhase::Done {
        return;
    }
    let skip_all = |why: &str| {
        for c in [CASE_WINDOW, CASE_LUA, CASE_CAPTURE] {
            runtime_result(c, Status::Skip, why, f.frame);
        }
    };
    let fail_all = |why: &str| {
        for c in [CASE_WINDOW, CASE_LUA, CASE_CAPTURE] {
            runtime_result(c, Status::Fail, why, f.frame);
        }
    };
    match *phase {
        TestPhase::Start => {
            if !f.overlay_enabled {
                skip_all("overlay is off ([ui] overlay_enabled = false)");
                *phase = TestPhase::Done;
                return;
            }
            let registered = registry
                .registered_windows()
                .iter()
                .any(|(_, id, _)| id == CONSOLE_WINDOW_ID);
            if !registered {
                fail_all("console window not registered (ui.console_enabled = false, or FX-W050 in the log)");
                *phase = TestPhase::Done;
                return;
            }
            mark_started(CASE_WINDOW, f.frame);
            *phase = TestPhase::WaitAttach { since: f.frame };
        }
        TestPhase::WaitAttach { since } => {
            if f.input.window_attached {
                let key = registry
                    .registered_windows()
                    .into_iter()
                    .find(|(_, id, _)| id == CONSOLE_WINDOW_ID)
                    .and_then(|(_, _, k)| k)
                    .map_or_else(|| "none".to_owned(), |k| k.to_string());
                let detail = format!(
                    "toggle key {key}; raw input hooks {}; cursor hooks {}",
                    yes_no(f.input.raw_input_hooked),
                    yes_no(f.input.cursor_hooked)
                );
                runtime_result(CASE_WINDOW, Status::Pass, &detail, f.frame);
                mark_started(CASE_LUA, f.frame);
                queue_submit("return 6*7");
                *phase = TestPhase::Lua { since: f.frame };
            } else if f.frame.saturating_sub(since) > 600 {
                runtime_result(
                    CASE_WINDOW,
                    Status::Fail,
                    "the game window was never hooked (the overlay drew no frame)",
                    f.frame,
                );
                runtime_result(CASE_LUA, Status::Skip, "console.window failed", f.frame);
                runtime_result(CASE_CAPTURE, Status::Skip, "console.window failed", f.frame);
                *phase = TestPhase::Done;
            }
        }
        TestPhase::Lua { since } => {
            let text = snapshot_text();
            if text.iter().any(|l| l.trim() == "42") {
                runtime_result(CASE_LUA, Status::Pass, "`return 6*7` printed 42", f.frame);
            } else if f.frame.saturating_sub(since) > 60 {
                let tail = text.iter().rev().take(3).cloned().collect::<Vec<_>>();
                runtime_result(
                    CASE_LUA,
                    Status::Fail,
                    &format!("no `42` after 60 frames; last lines: {tail:?}"),
                    f.frame,
                );
            } else {
                return;
            }
            if registry.is_window_open(CONSOLE_WINDOW_ID) {
                // Someone already has it open: do not steal it from them.
                runtime_result(
                    CASE_CAPTURE,
                    Status::Skip,
                    "console was already open",
                    f.frame,
                );
                *phase = TestPhase::Done;
                return;
            }
            mark_started(CASE_CAPTURE, f.frame);
            let _ = registry.set_window_open(CONSOLE_WINDOW_ID, true);
            *phase = TestPhase::CaptureOpen {
                since: f.frame,
                drawn0: f.input.window_frames_drawn,
            };
        }
        TestPhase::CaptureOpen { since, drawn0 } => {
            let drawn = f.input.window_frames_drawn.saturating_sub(drawn0);
            let cap = f.input.capture;
            if drawn >= 3 && cap.keyboard && cap.mouse {
                let _ = registry.set_window_open(CONSOLE_WINDOW_ID, false);
                *phase = TestPhase::CaptureClose {
                    since: f.frame,
                    drawn,
                };
            } else if f.frame.saturating_sub(since) > 300 {
                let _ = registry.set_window_open(CONSOLE_WINDOW_ID, false);
                runtime_result(
                    CASE_CAPTURE,
                    Status::Fail,
                    &format!(
                        "console open for 300 frames: {drawn} frames drawn, capture keyboard={} mouse={}",
                        cap.keyboard, cap.mouse
                    ),
                    f.frame,
                );
                *phase = TestPhase::Done;
            }
        }
        TestPhase::CaptureClose { since, drawn } => {
            let cap = f.input.capture;
            if !cap.keyboard && !cap.mouse && !cap.gamepad {
                let detail = format!(
                    "drawn {drawn} frames while open; released after {} frames; legacy messages forced for {} raw device(s)",
                    f.frame.saturating_sub(since),
                    f.input.legacy_messages_forced
                );
                runtime_result(CASE_CAPTURE, Status::Pass, &detail, f.frame);
                *phase = TestPhase::Done;
            } else if f.frame.saturating_sub(since) > 120 {
                runtime_result(
                    CASE_CAPTURE,
                    Status::Fail,
                    "input still captured 120 frames after the console closed",
                    f.frame,
                );
                *phase = TestPhase::Done;
            }
        }
        TestPhase::Done => {}
    }
}

fn yes_no(b: bool) -> &'static str {
    if b {
        "yes"
    } else {
        "no"
    }
}

/// `ids` command source backed by the active address library.
#[derive(Debug, Default, Clone, Copy)]
pub struct AddressingIds;

impl IdSource for AddressingIds {
    fn list_ids(&self, filter: &str) -> Vec<IdEntry> {
        let Some(host) = crate::addressing::active() else {
            return Vec::new();
        };
        let Some(res) = host.resolution() else {
            return Vec::new();
        };
        let needle = filter.to_ascii_lowercase();
        let wanted = |name: &str| needle.is_empty() || name.to_ascii_lowercase().contains(&needle);
        let mut out: Vec<IdEntry> = res
            .resolved
            .keys()
            .filter(|n| wanted(n))
            .map(|n| IdEntry {
                name: n.clone(),
                status: IdStatus::Resolved,
                address: host.resolve_id(n).ok(),
            })
            .collect();
        out.extend(res.failed.keys().filter(|n| wanted(n)).map(|n| IdEntry {
            name: n.clone(),
            status: IdStatus::Unresolved,
            address: None,
        }));
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }
}

/// The native rows of the console's `perf` command.
pub(crate) fn native_perf_source(
    timings: crate::timing::NativeTimings,
) -> fablex_script::console::NativePerfSource {
    Arc::new(move || {
        let map = timings.lock().unwrap_or_else(|e| e.into_inner());
        map.iter()
            .map(|(mod_id, st)| fablex_script::console::NativePerfRow {
                mod_id: mod_id.clone(),
                avg_ms: st.avg_ms,
                last_ms: st.last_ms,
                peak_ms: st.peak_ms,
                slowest_call_ms: st.slowest_call_ms,
                slowest_call: st.slowest_call.clone(),
            })
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fablex_bridge_api::RecordingUi;

    #[test]
    fn hotkey_parsing_falls_back() {
        assert_eq!(parse_hotkey(None).0.to_string(), "Grave");
        assert_eq!(parse_hotkey(Some("F1")).0.to_string(), "F1");
        let (k, warn) = parse_hotkey(Some("Hyper+Q"));
        assert_eq!(k.to_string(), "Grave");
        assert!(warn.unwrap().contains("Hyper"));
    }

    #[test]
    fn waiting_window_is_read_only() {
        let mut ui = RecordingUi::new();
        let mut st = UiState::default();
        detach();
        ui.type_text("##console_input", "1+1", true);
        draw(&mut ui, &mut st);
        assert!(!ui.entries("text:Scripts are not running yet").is_empty());
        assert!(lock(&shared().pending).is_empty());
        assert!(ui.drew("focus"));
    }
}
