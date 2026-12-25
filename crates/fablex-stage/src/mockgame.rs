//! Headless mock game loop for mod authors (`fablex run`, the `fablex-mock` binary).
//!
//! Loads one or more mods (Lua scripts and native plugins) against a [`MockEngineBridge`] with
//! every RPG domain and the in-memory gameplay bridge enabled, then plays a short scripted
//! session: `on_init`, `on_world_pre_init`, a number of frames with `on_world_ready` partway
//! through, and `on_shutdown`. Every `fablex.log` line and native plugin log line is printed
//! as it happens, so authors see their mod run in seconds without the game.
//!
//! With `watch`, the loop keeps running at about 60 frames a second and hot-reloads Lua and
//! config files on save, exactly like `[dev] hot_reload = true` in the game. Such a session has no
//! end to report on, so its output is only printed and nothing of it is kept.
//!
//! Nothing here touches a game process, game files or Win32 hooks; it runs the same on Linux,
//! macOS and Windows.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fablex_bridge_api::{EngineBridge, MockEngineBridge};
use fablex_scene::{
    CallbackMultiplexer, Diagnostic, LoadOrderSolver, ModCandidate, ModManifest, ResolvedMod,
    Severity, SolveOptions,
};
use fablex_script::{clip_text, BoundedHistory, ScriptHost, ScriptHostOptions, TextWeight};
use fablex_sdk::CoSaveStore;

use crate::hot_reload::{HotReloader, WatchedModRoot};
use crate::isolation::dependents_closure;

mod repro;

/// Set while a session runs with [`MockOptions::json`]: progress lines go to stderr so stdout
/// holds only the JSON report.
static PROGRESS_TO_STDERR: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Prints a progress line to stdout, or to stderr in JSON mode.
macro_rules! say {
    ($($arg:tt)*) => {
        if PROGRESS_TO_STDERR.load(std::sync::atomic::Ordering::Relaxed) {
            eprintln!($($arg)*);
        } else {
            println!($($arg)*);
        }
    };
}
use crate::native_loader::{NativeHostContext, NativePluginManager};

/// Mock clock speed: one real second is one in-game minute.
pub const MOCK_GAME_HOURS_PER_SECOND: f64 = 1.0 / 60.0;
/// The mock player sleeps 8 hours this many frames after `on_world_ready`, so
/// `fablex.world.on_time_skipped` handlers run in every session.
pub const MOCK_SLEEP_AFTER_FRAMES: u64 = 30;

/// The mock game has two hits and one price worked out this many frames after
/// `on_world_ready`, so that `fablex.pipeline` handlers run in every session.
pub const MOCK_VALUES_AFTER_FRAMES: u64 = 35;

/// With [`MockOptions::save_reload`], the mock player saves this many frames after
/// `on_world_ready` and loads that save right away. A shorter session does it on its last frame.
pub const MOCK_SAVE_AFTER_FRAMES: u64 = 60;

/// Has the mods change two hits and one price, as the game would. Values that no mod wants
/// are not worked out.
fn play_values(host: &ScriptHost, frame: u64) {
    use fablex_bridge_api::HookValue;
    const PLAYER: i64 = fablex_addrlib::mockworld::PLAYER_ADDRESS as i64;
    const BANDIT: i64 = fablex_addrlib::mockworld::NPC_ADDRESS as i64;
    let hit = |attacker: i64, defender: i64, damage: f64| {
        vec![
            ("attacker", HookValue::Int(attacker)),
            ("attacker_is_player", HookValue::Bool(attacker == PLAYER)),
            ("defender", HookValue::Int(defender)),
            ("defender_is_player", HookValue::Bool(defender == PLAYER)),
            ("damage_kind", HookValue::String("melee".to_owned())),
            ("is_critical", HookValue::Bool(false)),
            ("base_damage", HookValue::Float(damage)),
        ]
    };
    let price = vec![
        ("shop_id", HookValue::String("1".to_owned())),
        (
            "item_id",
            HookValue::String("fable:health_potion".to_owned()),
        ),
        ("is_buying", HookValue::Bool(true)),
        ("base_price", HookValue::Int(100)),
    ];
    let values = [
        (
            "the player hits a bandit",
            "combat.damage",
            10.0,
            hit(PLAYER, BANDIT, 10.0),
        ),
        (
            "a bandit hits the player",
            "combat.damage",
            8.0,
            hit(BANDIT, PLAYER, 8.0),
        ),
        (
            "the player buys a health potion",
            "economy.price",
            100.0,
            price,
        ),
    ];
    for (what, seam, base, context) in values {
        // `--no-gameplay` is a build that does not feed the values.
        let fed = host.engine_bridge().capabilities();
        if !fed.has(&format!("pipeline.{seam}")) || !host.pipelines().is_wanted(seam) {
            continue;
        }
        let data = context
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect();
        let Some(outcome) = crate::value_feeds::evaluate(host, seam, base, data) else {
            continue;
        };
        match outcome.vetoed {
            Some((mod_id, reason)) => {
                say!("  mock   [{frame:>4}] {what}: {seam} refused by {mod_id} ({reason})");
            }
            None => say!(
                "  mock   [{frame:>4}] {what}: {seam} {base} -> {}",
                outcome.value
            ),
        }
    }
}

/// Lists Lua mod windows once the world is ready.
fn print_windows(overlay: &fablex_bridge_api::OverlayUiRegistry) {
    for (mod_id, id, key) in overlay.registered_windows() {
        match key {
            Some(k) => say!("  window {mod_id}: {id} (toggle with {k}; not drawn in the mock)"),
            None => say!("  window {mod_id}: {id} (no hotkey; not drawn in the mock)"),
        }
    }
}

/// Options for one mock session.
#[derive(Debug, Clone)]
pub struct MockOptions {
    /// Mod folders (containing `manifest.json`) or mods folders (containing mod folders).
    pub inputs: Vec<PathBuf>,
    /// Frames to run before shutting down (ignored with `watch`).
    pub frames: u32,
    /// Frame on which `on_world_ready` fires (0 = before the first frame).
    pub world_ready_frame: u32,
    /// Seconds per simulated frame.
    pub dt_seconds: f32,
    /// Keep running and hot-reload Lua and config files until the process is stopped.
    pub watch: bool,
    /// Ends a `watch` session after this many frames, for callers that cannot stop the process.
    pub watch_frames: Option<u64>,
    /// Text that must appear in at least one log line for the run to pass. Not with `watch`.
    pub expect: Vec<String>,
    /// Folder for players' config overrides (`<mod_id>.toml`); defaults to `_config/` next
    /// to the mods.
    pub config_dir: Option<PathBuf>,
    /// Print framework log lines too, not only mod logs.
    pub verbose: bool,
    /// Send progress lines to stderr, so the caller can print [`MockReport::to_json`] alone
    /// on stdout.
    pub json: bool,
    /// Optional address-library ID table (`fablex-ids.json`) used to seed mock addressing.
    /// When `None`, `data/addrlib/fablex-ids.json` is loaded if found from the current directory.
    pub id_table: Option<PathBuf>,
    /// Deterministic PRNG seed for `math.random` (`F-77`) and `--permute` (`F-78`).
    pub seed: Option<u64>,
    /// Replay a previously recorded `.fablex-repro` archive (`F-77`, `fablex run --repro`).
    pub repro: Option<PathBuf>,
    /// Record this mock session via `RecordingBridge` and pack a `.fablex-repro` archive (`F-77`).
    pub record_repro: Option<PathBuf>,
    /// Run `N` constrained valid load-order permutations and verify identical final co-save (`F-78`).
    pub permute: Option<usize>,
    /// Write a `fablex.canary-report/1` JSON report for §8.4 / `F-82` after running the canary mod.
    pub canary_out: Option<PathBuf>,
    /// Expected lowercase 64-hex EXE SHA-256 recorded in `--canary-out` (defaults to newest build in `--id-table`).
    pub exe_sha256: Option<String>,
    /// Print per-mod tick latency, overrun, and memory profiling summary at session end.
    pub profile: bool,
    /// Enforce real frame budgets/throttling and fail if any mod overruns or exceeds slow-mod budget.
    pub enforce_budget: bool,
    /// Leave out the RPG domains, gameplay functions, actuators and actors, as in a game build
    /// whose functions FableExt has not mapped yet. Not with recording, replay or canary runs.
    pub no_gameplay: bool,
    /// Save during the session and load that save again, so `on_save` and `on_load` run.
    /// Not with recording or replay.
    pub save_reload: bool,
    /// Load the mods' save data from this file (if it exists) before the world is ready, and
    /// save it there at the end. Not with recording, replay, `permute` or `watch`.
    pub save_file: Option<PathBuf>,
    /// Do not load native plugins, for callers that must not run a mod's native code.
    pub no_plugins: bool,
}

impl Default for MockOptions {
    fn default() -> Self {
        Self {
            inputs: Vec::new(),
            frames: 120,
            world_ready_frame: 1,
            dt_seconds: 1.0 / 60.0,
            watch: false,
            watch_frames: None,
            expect: Vec::new(),
            config_dir: None,
            verbose: false,
            json: false,
            id_table: None,
            seed: None,
            repro: None,
            record_repro: None,
            permute: None,
            canary_out: None,
            exe_sha256: None,
            profile: false,
            enforce_budget: false,
            no_gameplay: false,
            save_reload: false,
            save_file: None,
            no_plugins: false,
        }
    }
}

/// One line of mod output captured during the session.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MockLogLine {
    /// Frame the line was written in (0 = during load).
    pub frame: u64,
    /// Mod that wrote it.
    pub mod_id: String,
    /// `trace`, `debug`, `info`, `warn` or `error`.
    pub level: String,
    /// The text.
    pub message: String,
}

/// An error of one mod, split up for tools.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MockProblem {
    /// The mod.
    pub mod_id: String,
    /// Its `FX-*` code.
    pub code: String,
    /// What went wrong, on one line.
    pub message: String,
    /// Script the error is in, relative to the mod folder.
    pub file: Option<String>,
    /// Line in `file`.
    pub line: Option<u32>,
    /// Lua call stack, innermost call first.
    pub traceback: Vec<String>,
    /// Local variables of the innermost calls, one line per call:
    /// `scripts/init.lua:4: hp = nil, name = "x"`.
    #[serde(default)]
    pub locals: Vec<String>,
    /// Frame it happened in (0 = during load).
    pub frame: u64,
}

impl MockProblem {
    /// Splits `text`, an error message that may end with a Lua traceback.
    fn new(mod_id: &str, code: &str, message: &str, text: &str, frame: u64) -> Self {
        const TRACEBACK_HEADER: &str = "stack traceback:";
        let after = |header: &'static str| {
            text.lines()
                .skip_while(move |l| l.trim() != header)
                .skip(1)
                .map(|l| l.trim().to_owned())
        };
        let locals = after(fablex_script::LOCALS_HEADER)
            .take_while(|l| l != TRACEBACK_HEADER)
            .collect();
        let traceback = after(TRACEBACK_HEADER).collect();
        let place = [message, text].into_iter().find_map(script_line);
        Self {
            mod_id: mod_id.to_owned(),
            code: code.to_owned(),
            message: message.to_owned(),
            file: place.as_ref().map(|(file, _)| file.clone()),
            line: place.map(|(_, line)| line),
            traceback,
            locals,
            frame,
        }
    }
}

/// The first `path.lua:12` in `text`.
fn script_line(text: &str) -> Option<(String, u32)> {
    text.match_indices(".lua:").find_map(|(at, ext)| {
        let digits: String = text[at + ext.len()..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        let start = text[..at]
            .rfind(|c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '(' | '[' | '<'))
            .map_or(0, |i| i + 1);
        Some((text[start..at + 4].to_owned(), digits.parse().ok()?))
    })
}

/// Per-mod runtime profiling snapshot captured at the end of a mock session (`--profile`).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MockModProfile {
    /// Mod identifier.
    pub mod_id: String,
    /// Moving average Lua tick duration in milliseconds.
    pub avg_ms: f64,
    /// Peak single-frame Lua duration in milliseconds.
    pub peak_ms: f64,
    /// Number of frame ticks executed.
    pub runs: u64,
    /// Frames postponed by the shared budget.
    pub deferred: u64,
    /// Per-tick instruction overruns (`FX-W410`).
    pub overruns: u64,
    /// Current throttle interval (`1` = every frame).
    pub throttle_interval: u32,
    /// Lua heap usage in bytes at session end.
    pub memory_bytes: usize,
    /// Declared or default Lua memory ceiling in bytes.
    pub memory_limit_bytes: usize,
    /// Mod VM status (`active`, `suspended`, `quarantined`).
    pub status: String,
}

/// Aggregate session profile captured by [`run`] (`--profile` / `--enforce-budget`).
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MockProfileReport {
    /// Time spent loading manifests, content, plugins, and Lua VMs (ms).
    pub load_ms: f64,
    /// Total simulated frame loop wall duration (ms).
    pub session_ms: f64,
    /// Per-mod runtime performance snapshots in load order.
    pub mods: Vec<MockModProfile>,
}

/// What a mock session did.
#[derive(Debug, Default)]
pub struct MockReport {
    /// Mods loaded, in load order.
    pub loaded: Vec<String>,
    /// Native plugin files that loaded, by mod.
    pub plugins: Vec<(String, PathBuf)>,
    /// Validated quest graph IDs loaded into the mock `QuestGraphEngine`.
    pub quest_graphs: Vec<String>,
    /// Validated world spatial delta regions loaded into the mock `SpatialDeltaRegistry`.
    pub spatial_regions: Vec<String>,
    /// Every mod log line, in order. Empty after a `watch` session, which only prints them.
    pub logs: Vec<MockLogLine>,
    /// Mod log lines printed, also in a `watch` session.
    pub log_lines: u64,
    /// Log lines and diagnostics that were dropped before they could be read, because more came
    /// at once than the mock game keeps. A finite session that lost any does not pass.
    pub lost_lines: u64,
    /// Problems found: load-order errors, script errors, failed plugin callbacks, plugins that
    /// failed to load.
    pub errors: Vec<String>,
    /// Likely mistakes that do not fail the run, such as a callback that is never called.
    pub warnings: Vec<String>,
    /// The `errors` that a mod's code raised, split up for tools.
    pub problems: Vec<MockProblem>,
    /// `expect` strings that never appeared.
    pub missing_expectations: Vec<String>,
    /// Frames run.
    pub frames: u64,
    /// Deterministic serialized co-save bytes at the end of the session (`F-77`, `F-78`).
    pub final_cosave_bytes: Vec<u8>,
    /// Supervisor lifecycle decisions recorded during the session (`F-77`).
    pub supervisor_events: Vec<String>,
    /// Cross-VM events emitted during the session (`(frame, topic, payload)`, `F-77`).
    pub event_log: Vec<(u64, String, serde_json::Value)>,
    /// Per-mod and startup profiling report (`--profile` / `--enforce-budget`).
    pub profile: Option<MockProfileReport>,
}

impl MockReport {
    /// True when nothing failed and every expectation was met.
    #[must_use]
    pub fn passed(&self) -> bool {
        self.errors.is_empty() && self.missing_expectations.is_empty()
    }

    /// The report as JSON (`fablex run --json`), for tools and coding assistants.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        let mut obj = serde_json::json!({
            "schema": "fablex-run-report/1",
            "passed": self.passed(),
            "frames": self.frames,
            "loaded": self.loaded,
            "plugins": self.plugins.iter().map(|(mod_id, file)| serde_json::json!({
                "mod_id": mod_id,
                "file": file.display().to_string(),
            })).collect::<Vec<_>>(),
            "quest_graphs": self.quest_graphs,
            "spatial_regions": self.spatial_regions,
            "errors": self.errors,
            "problems": self.problems,
            "warnings": self.warnings,
            "missing_expectations": self.missing_expectations,
            "lost_log_lines": self.lost_lines,
            "logs": self.logs,
        });
        if let Some(ref prof) = self.profile {
            if let Some(map) = obj.as_object_mut() {
                map.insert(
                    "profile".to_owned(),
                    serde_json::to_value(prof).unwrap_or(serde_json::Value::Null),
                );
            }
        }
        obj
    }
}

/// Most native plugin log lines kept between two drains (once per frame).
const MAX_NATIVE_LINES: usize = fablex_script::MAX_CONSOLE_LOG_LINES;

/// Errors a `watch` session keeps for its result; all of them are printed.
const MAX_WATCH_ERRORS: usize = 32;

/// One log line of a native plugin.
#[derive(Clone)]
struct NativeLine {
    mod_id: String,
    level: String,
    message: String,
    /// The loader reports a problem with the plugin; not a line the plugin logged.
    fault: bool,
}

impl TextWeight for NativeLine {
    fn text_bytes(&self) -> usize {
        self.mod_id.len() + self.message.len()
    }
}

/// Native plugin log lines captured from the `tracing` events of `native_loader`. One buffer
/// serves every session of the process, so each session reads from where it started.
struct NativeLogSink {
    lines: Mutex<BoundedHistory<NativeLine>>,
}

impl Default for NativeLogSink {
    fn default() -> Self {
        Self {
            lines: Mutex::new(BoundedHistory::new(
                MAX_NATIVE_LINES,
                fablex_script::MAX_CONSOLE_LOG_BYTES,
            )),
        }
    }
}

impl NativeLogSink {
    fn lock(&self) -> std::sync::MutexGuard<'_, BoundedHistory<NativeLine>> {
        self.lines.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn push(&self, mod_id: String, level: String, message: &str, fault: bool) {
        self.lock().push(NativeLine {
            mod_id,
            level,
            message: clip_text(message, fablex_script::MAX_LOG_MESSAGE_BYTES).into_owned(),
            fault,
        });
    }
}

impl std::fmt::Debug for NativeLogSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeLogSink").finish_non_exhaustive()
    }
}

static NATIVE_SINK: std::sync::OnceLock<NativeLogSink> = std::sync::OnceLock::new();

fn native_sink() -> &'static NativeLogSink {
    NATIVE_SINK.get_or_init(NativeLogSink::default)
}

struct FieldGrab {
    mod_id: Option<String>,
    message: Option<String>,
    rest: String,
}

impl tracing::field::Visit for FieldGrab {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        match field.name() {
            "mod_id" => self.mod_id = Some(value.to_owned()),
            "message" => self.message = Some(value.to_owned()),
            other => {
                let _ = write!(self.rest, " {other}={value}");
            }
        }
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        match field.name() {
            "mod_id" => self.mod_id = Some(format!("{value:?}").trim_matches('"').to_owned()),
            "message" => self.message = Some(format!("{value:?}")),
            other => {
                let _ = write!(self.rest, " {other}={value:?}");
            }
        }
    }
}

/// Routes plugin log lines (and, when verbose, framework lines) to the mock's output.
struct MockTracing {
    verbose: bool,
}

impl tracing::Subscriber for MockTracing {
    fn enabled(&self, meta: &tracing::Metadata<'_>) -> bool {
        meta.target() == "fablex_native_mod_log"
            || meta.target().contains("native_loader")
            || meta.target().contains("hot_reload")
            || (self.verbose && *meta.level() <= tracing::Level::INFO)
    }

    fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let mut grab = FieldGrab {
            mod_id: None,
            message: None,
            rest: String::new(),
        };
        event.record(&mut grab);
        let meta = event.metadata();
        let level = meta.level().as_str().to_ascii_lowercase();
        let message = grab.message.unwrap_or_default();
        if meta.target() == "fablex_native_mod_log" || meta.target().contains("native_loader") {
            if let Some(mod_id) = grab.mod_id {
                // The loader only names a mod when something is wrong with it. Its fields say which
                // callback failed.
                let fault = meta.target() != "fablex_native_mod_log";
                let message = if fault {
                    format!("{message}{}", grab.rest)
                } else {
                    message
                };
                native_sink().push(mod_id, level, &message, fault);
                return;
            }
        }
        if meta.target().contains("hot_reload") {
            // The watch loop prints reload results and the script host's diagnostics.
            return;
        }
        if self.verbose {
            eprintln!("  [fablex] {level:<5} {message}{}", grab.rest);
        }
    }

    fn enter(&self, _span: &tracing::span::Id) {}

    fn exit(&self, _span: &tracing::span::Id) {}
}

/// Finds a mod's built plugin: the path in `manifest.json` or the usual build output folders,
/// using this platform's library name (`foo.dll`, `libfoo.so`, `libfoo.dylib`).
///
/// When several exist, the one built last wins. `plugins/` holds the copy made for packaging, so
/// after a rebuild it is the old one.
#[must_use]
pub fn find_plugin_file(mod_dir: &Path, declared: &str) -> Option<PathBuf> {
    let mut candidates = vec![mod_dir.join(declared)];
    if let Some(stem) = Path::new(declared).file_stem().and_then(|s| s.to_str()) {
        let names: Vec<String> = if cfg!(windows) {
            vec![format!("{stem}.dll")]
        } else if cfg!(target_os = "macos") {
            vec![format!("lib{stem}.dylib"), format!("{stem}.dylib")]
        } else {
            vec![format!("lib{stem}.so"), format!("{stem}.so")]
        };
        for dir in [
            "plugins",
            "target/debug",
            "target/release",
            "build",
            "build/Debug",
            "build/Release",
            "build/RelWithDebInfo",
        ] {
            candidates.extend(names.iter().map(|name| mod_dir.join(dir).join(name)));
        }
    }
    let mut newest: Option<(std::time::SystemTime, PathBuf)> = None;
    for file in candidates.into_iter().filter(|f| f.is_file()) {
        let built = std::fs::metadata(&file)
            .and_then(|m| m.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        // On a tie the earlier candidate stays, so the declared path comes first.
        if newest.as_ref().is_none_or(|(best, _)| built > *best) {
            newest = Some((built, file));
        }
    }
    newest.map(|(_, file)| file)
}

fn format_diag(d: &Diagnostic) -> String {
    let mods = if d.mods.is_empty() {
        String::new()
    } else {
        format!(" [{}]", d.mods.join(", "))
    };
    format!(
        "{}{mods} {}: {} Fix: {}",
        d.code, d.what, d.why, d.how_to_fix
    )
}

/// Collects candidates from mod folders and mods folders, then solves the load order.
fn resolve_inputs(inputs: &[PathBuf]) -> (Vec<ResolvedMod>, Vec<String>) {
    let mut candidates = Vec::new();
    let mut diags = Vec::new();
    let parse_opts = fablex_scene::ManifestParseOptions::runtime();
    for input in inputs {
        let manifest = input.join("manifest.json");
        if manifest.is_file() {
            let fallback = input.file_name().and_then(|n| n.to_str());
            match ModManifest::from_file_with_options(&manifest, fallback, &parse_opts) {
                Ok(m) => candidates.push(ModCandidate {
                    manifest: m,
                    mod_dir: Some(input.clone()),
                    manifest_path: Some(manifest),
                }),
                Err(d) => diags.push(d),
            }
            continue;
        }
        match fablex_scene::discover_mods_dir_with_options(input, &parse_opts) {
            Ok(found) => {
                candidates.extend(found.candidates);
                diags.extend(found.diagnostics);
            }
            Err(d) => diags.push(d),
        }
    }
    let solved = LoadOrderSolver::solve(&candidates, diags, &SolveOptions::default());
    let errors = solved
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(format_diag)
        .collect();
    (solved.ordered_mods, errors)
}

/// Reads the mods' new items (`content/*.json`, `new_assets/`) and creates them in the mock,
/// with an in-memory ID ledger (nothing is written next to the mods). Errors fail the run;
/// warnings are printed.
fn load_mock_content(
    mods: &[ResolvedMod],
    bridge: &MockEngineBridge,
    report: &mut MockReport,
) -> fablex_scene::ContentRegistry {
    let (new_files, _, mut diags) = fablex_scene::content::scan_new_assets(mods);
    let base: std::collections::BTreeSet<String> = fablex_bridge_api::PLACEHOLDER_ITEM_IDS
        .iter()
        .map(|e| e.id.to_owned())
        .collect();
    let collected = fablex_scene::content::collect_content(mods, &new_files, Some(&base));
    diags.extend(collected.diagnostics);
    for d in &diags {
        let line = format_diag(d);
        if d.severity == Severity::Error {
            eprintln!("  error  {line}");
            report.errors.push(line);
        } else {
            say!("  warn   {line}");
        }
    }
    let mut registry = collected.registry;
    let mut ledger = fablex_scene::ContentIdLedger::new();
    let outcome = fablex_scene::content::register_content(&mut registry, bridge, &mut ledger);
    for f in &outcome.failed {
        let line = format!(
            "FX-E246 [{}] new item '{}' was not created: {}",
            f.mod_id, f.id, f.reason
        );
        eprintln!("  error  {line}");
        report.errors.push(line);
    }
    for rec in registry.iter() {
        say!(
            "  item   {} (copies {}{})",
            rec.id,
            rec.template,
            rec.name
                .as_deref()
                .map(|n| format!(", \"{n}\""))
                .unwrap_or_default()
        );
    }
    registry
}

fn default_config_dir(inputs: &[PathBuf]) -> Option<PathBuf> {
    let first = inputs.first()?;
    let mods_root = if first.join("manifest.json").is_file() {
        first.parent()?.to_path_buf()
    } else {
        first.clone()
    };
    let dir = mods_root.join("_config");
    dir.is_dir().then_some(dir)
}

fn discover_default_id_table() -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    for ancestor in cwd.ancestors() {
        let candidate = ancestor
            .join("data")
            .join("addrlib")
            .join("fablex-ids.json");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Prints lines as they arrive and, unless it only streams, keeps them for the report.
struct Printer {
    script_cursor: u64,
    native_cursor: u64,
    diag_seq: u64,
    width: usize,
    /// A `watch` session: keep nothing.
    stream: bool,
}

impl Printer {
    fn drain(&mut self, host: &ScriptHost, frame: u64, report: &mut MockReport) {
        let lua = host.logs_batch(self.script_cursor);
        self.script_cursor = lua.next;
        self.gap(report, frame, lua.missed, "log line(s) of scripts");
        for entry in lua.entries {
            // The host writes an uncaught script error to the mod's log with its code. The mod's
            // own `fablex.log.error` lines do not fail the run.
            let fault = entry.level == "error" && entry.message.starts_with("FX-E");
            self.emit(
                report,
                fault,
                MockLogLine {
                    frame,
                    mod_id: entry.mod_id,
                    level: entry.level.to_owned(),
                    message: entry.message,
                },
            );
        }
        let native = native_sink().lock().since(self.native_cursor);
        self.native_cursor = native.next;
        self.gap(
            report,
            frame,
            native.missed,
            "log line(s) of native plugins",
        );
        for line in native.entries {
            let NativeLine {
                mod_id,
                level,
                message,
                fault,
            } = line;
            if !report.loaded.iter().any(|id| id == &mod_id) {
                continue;
            }
            self.emit(
                report,
                fault,
                MockLogLine {
                    frame,
                    mod_id,
                    level,
                    message,
                },
            );
        }
        let diags = host.diagnostics_batch(self.diag_seq);
        self.diag_seq = diags.next;
        self.gap(report, frame, diags.missed, "diagnostic(s)");
        for d in &diags.entries {
            if d.severity == Severity::Error {
                self.error(report, format_diag(d));
                if !self.stream {
                    let mut problem = MockProblem::new(
                        d.mods.first().map_or("", String::as_str),
                        d.code.as_str(),
                        &d.what,
                        &d.why,
                        frame,
                    );
                    if problem.file.is_none() {
                        if let Some((file, line)) = d.location.as_deref().and_then(script_line) {
                            (problem.file, problem.line) = (Some(file), Some(line));
                        }
                    }
                    report.problems.push(problem);
                }
            }
        }
    }

    fn error(&self, report: &mut MockReport, line: String) {
        eprintln!("  error  {line}");
        if !self.stream || report.errors.len() < MAX_WATCH_ERRORS {
            report.errors.push(line);
        }
    }

    /// Says where lines are missing. A finite session cannot vouch for what it did not see, so
    /// there it is an error.
    fn gap(&self, report: &mut MockReport, frame: u64, missed: u64, what: &str) {
        if missed == 0 {
            return;
        }
        report.lost_lines += missed;
        let line = format!(
            "{missed} {what} were lost before frame {frame} ended, because too many came at once"
        );
        if self.stream {
            say!("  gap    {line}");
        } else {
            self.error(report, format!("{line}. This run is incomplete."));
        }
    }

    fn emit(&self, report: &mut MockReport, fault: bool, line: MockLogLine) {
        say!(
            "  [frame {:>4}] {:<width$}  {:<5}  {}",
            line.frame,
            line.mod_id,
            line.level,
            line.message,
            width = self.width
        );
        report.log_lines += 1;
        if fault && (!self.stream || report.errors.len() < MAX_WATCH_ERRORS) {
            let first = line.message.lines().next().unwrap_or_default();
            // The traceback starts on the next line.
            let first = first.trim_end_matches(" (The call was stopped.");
            report.errors.push(format!("[{}] {first}", line.mod_id));
            if let Some((code, what)) = first.split_once(": ").filter(|_| !self.stream) {
                report.problems.push(MockProblem::new(
                    &line.mod_id,
                    code,
                    what,
                    line.message.trim_end_matches(')'),
                    line.frame,
                ));
            }
        }
        if !self.stream {
            report.logs.push(line);
        }
    }
}

/// Runs one mock session and returns what happened. Prints progress to stdout/stderr.
#[must_use]
pub fn run(options: &MockOptions) -> MockReport {
    #[cfg(test)]
    let _runtime_guard = crate::RUNTIME_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    PROGRESS_TO_STDERR.store(options.json, std::sync::atomic::Ordering::Relaxed);
    let _ = tracing::subscriber::set_global_default(MockTracing {
        verbose: options.verbose,
    });

    let needs_an_end = !options.expect.is_empty()
        || options.repro.is_some()
        || options.record_repro.is_some()
        || options.canary_out.is_some();
    if options.watch && needs_an_end {
        let msg = "A watch session has no end and keeps no history, so it cannot check expected lines, record, replay or write a canary report. Run that separately, without watch.";
        eprintln!("  error  {msg}");
        return MockReport {
            errors: vec![msg.to_owned()],
            ..MockReport::default()
        };
    }
    let fixed_input = options.repro.is_some() || options.record_repro.is_some();
    let no_save_file = options.watch || options.permute.is_some();
    if (fixed_input && (options.save_reload || options.save_file.is_some()))
        || (no_save_file && options.save_file.is_some())
    {
        let msg = "A save file or a save and load in the session cannot be combined with recording or replay, and a save file not with watch or permute. Run that separately.";
        eprintln!("  error  {msg}");
        return MockReport {
            errors: vec![msg.to_owned()],
            ..MockReport::default()
        };
    }
    if let Some(perm_count) = options.permute.filter(|&n| n > 0) {
        return run_permuted(options, perm_count);
    }

    let (mods, solve_errors) = resolve_inputs(&options.inputs);
    run_with_mods(options, mods, solve_errors)
}

fn run_permuted(options: &MockOptions, perm_count: usize) -> MockReport {
    let mut report = MockReport::default();
    let (mods, solve_errors) = resolve_inputs(&options.inputs);
    for e in solve_errors {
        eprintln!("  error  {e}");
        report.errors.push(e);
    }
    if mods.is_empty() {
        report
            .errors
            .push("no mods to run: pass a mod folder (with manifest.json) or a mods folder".into());
        return report;
    }
    let seed = options.seed.unwrap_or(0x5EED_FAB1_E000_0001);
    let orders = fablex_scene::generate_valid_load_orders(&mods, perm_count, seed);
    let mut single_opts = options.clone();
    single_opts.permute = None;
    single_opts.watch = false;
    single_opts.seed = Some(seed);

    let baseline_ids: Vec<String> = orders[0].iter().map(|m| m.mod_id.clone()).collect();
    say!(
        "fablex mock game: checking {} valid load-order permutation(s) (seed={seed})",
        orders.len()
    );
    let baseline = run_with_mods(&single_opts, orders[0].clone(), Vec::new());
    report.loaded = baseline.loaded.clone();
    report.frames = baseline.frames;
    report.final_cosave_bytes = baseline.final_cosave_bytes.clone();
    report.log_lines = baseline.log_lines;
    report.lost_lines = baseline.lost_lines;
    report.errors.extend(baseline.errors.iter().cloned());
    report
        .missing_expectations
        .extend(baseline.missing_expectations.iter().cloned());

    // One archive and one canary report hold one session: the first order's.
    single_opts.record_repro = None;
    single_opts.canary_out = None;
    for (idx, order) in orders.iter().enumerate().skip(1) {
        let cur_ids: Vec<String> = order.iter().map(|m| m.mod_id.clone()).collect();
        let res = run_with_mods(&single_opts, order.clone(), Vec::new());
        if res.final_cosave_bytes != baseline.final_cosave_bytes {
            let msg = format!(
                "load-order permutation #{idx} ({cur_ids:?}) diverged in final co-save state from baseline ({baseline_ids:?})"
            );
            eprintln!("  error  {msg}");
            report.errors.push(msg);
        }
        if !res.errors.is_empty() && baseline.errors.is_empty() {
            let msg = format!(
                "load-order permutation #{idx} ({cur_ids:?}) failed while baseline succeeded: {}",
                res.errors.join("; ")
            );
            eprintln!("  error  {msg}");
            report.errors.push(msg);
        }
        report.log_lines += res.log_lines;
        report.lost_lines += res.lost_lines;
        for want in res.missing_expectations {
            if baseline.missing_expectations.contains(&want) {
                continue;
            }
            let msg = format!(
                "load-order permutation #{idx} ({cur_ids:?}) never logged {want:?}, which {baseline_ids:?} did"
            );
            eprintln!("  error  {msg}");
            report.errors.push(msg);
            if !report.missing_expectations.contains(&want) {
                report.missing_expectations.push(want);
            }
        }
    }
    if report.passed() {
        say!(
            "  PASS   all {} load-order permutation(s) produced identical co-save state",
            orders.len()
        );
    }
    report
}

fn format_frame_event(frame: u64, ev: &fablex_script::FrameEvent) -> Option<String> {
    match ev {
        fablex_script::FrameEvent::ModSuspended {
            mod_id,
            until_frame,
            cause,
        } => Some(format!(
            "f{frame}:suspended:{mod_id}:until={until_frame}:{cause:?}"
        )),
        fablex_script::FrameEvent::ModResumed { mod_id } => {
            Some(format!("f{frame}:resumed:{mod_id}"))
        }
        _ => None,
    }
}

fn mock_fixture() -> Arc<MockEngineBridge> {
    let mb = Arc::new(
        MockEngineBridge::new()
            .with_all_mock_domains()
            .with_mock_gameplay()
            .with_records(fablex_bridge_api::InMemoryWorldRecords::example())
            .with_capabilities([
                fablex_bridge_api::CAPABILITY_LEASE_AI_PAUSE,
                fablex_bridge_api::CAPABILITY_LEASE_EQUIPMENT_HIDE,
                "pipeline.combat.damage",
                "pipeline.economy.price",
            ])
            .with_mock_actuators()
            .with_mock_content()
            .with_cosave_isolation()
            .with_mock_actors(),
    );
    // One player actor, so `fablex.actors.player()`, bodies and morphs have someone to act on.
    if let Some(world) = mb.mock_actors() {
        world.spawn_player(
            fablex_bridge_api::MockActorSpec::template("hero")
                .species("human")
                .body_type("standard"),
        );
    }
    mb
}

/// The bridge of a game build whose functions are not mapped: files, events, timers, config and
/// co-saves work, everything that reaches into the game is unavailable.
fn unmapped_fixture() -> Arc<MockEngineBridge> {
    Arc::new(
        MockEngineBridge::new()
            .with_rpg_bridge_available(false)
            .with_mock_content()
            .with_cosave_isolation(),
    )
}

fn run_with_mods(
    options: &MockOptions,
    mut mods: Vec<ResolvedMod>,
    solve_errors: Vec<String>,
) -> MockReport {
    let mut report = MockReport::default();

    for e in solve_errors {
        eprintln!("  error  {e}");
        report.errors.push(e);
    }
    if mods.is_empty() {
        report
            .errors
            .push("no mods to run: pass a mod folder (with manifest.json) or a mods folder".into());
        eprintln!(
            "  error  {}",
            report.errors.last().map_or("", String::as_str)
        );
        return report;
    }

    // If replaying a `.fablex-repro`, load it and order mods to match the recorded load order.
    let loaded_repro = if let Some(ref repro_path) = options.repro {
        match crate::flight_recorder::load_repro_zip(repro_path) {
            Ok(loaded) => {
                let mut by_id: BTreeMap<String, ResolvedMod> =
                    mods.into_iter().map(|m| (m.mod_id.clone(), m)).collect();
                let mut ordered = Vec::with_capacity(loaded.manifest.load_order.len());
                for (prio, entry) in loaded.manifest.load_order.iter().enumerate() {
                    let Some(mut rm) = by_id.remove(&entry.mod_id) else {
                        let msg = format!(
                            "repro requires a missing mod at load-order position {}",
                            prio + 1
                        );
                        eprintln!("  error  {msg}");
                        report.errors.push(msg);
                        return report;
                    };
                    if let Some(ref dir) = rm.mod_dir {
                        if let Ok(actual_digest) = crate::flight_recorder::digest_mod_dir(dir) {
                            if actual_digest != entry.digest {
                                say!("  warn   mod '{}' digest differs from repro", rm.mod_id);
                            }
                        }
                    }
                    rm.priority = prio as u64;
                    ordered.push(rm);
                }
                mods = ordered;
                Some(loaded)
            }
            Err(err) => {
                eprintln!("  error  {err}");
                report.errors.push(err);
                return report;
            }
        }
    } else {
        None
    };

    let config_dir = options
        .config_dir
        .clone()
        .or_else(|| default_config_dir(&options.inputs));

    if loaded_repro.is_some() && options.canary_out.is_some() {
        let msg = "Replay cannot produce canary evidence. Run the mock checks separately.";
        eprintln!("  error  {msg}");
        report.errors.push(msg.into());
        return report;
    }
    if options.no_gameplay
        && (loaded_repro.is_some()
            || options.record_repro.is_some()
            || options.canary_out.is_some())
    {
        let msg = "A session without gameplay cannot be recorded, replayed or used as canary evidence. Run it separately.";
        eprintln!("  error  {msg}");
        report.errors.push(msg.into());
        return report;
    }
    let mut mock_replay = None;
    let mut replay_content = None;
    let mock_bridge: Option<Arc<MockEngineBridge>>;
    let recording_sink: Option<Arc<fablex_bridge_api::MemoryRecordSink>>;
    let recording_bridge: Option<Arc<fablex_bridge_api::RecordingBridge<MockEngineBridge>>>;
    let replay_bridge: Option<Arc<fablex_bridge_api::ReplayBridge>>;
    let bridge: Arc<dyn EngineBridge>;

    if let Some(ref repro) = loaded_repro {
        let Ok(settings) = toml::from_str::<toml::Table>(&repro.settings_toml) else {
            let msg = "invalid repro settings";
            eprintln!("  error  {msg}");
            report.errors.push(msg.into());
            return report;
        };
        if repro.manifest.exe_sha256 == "0".repeat(64) || settings.contains_key("mock_profile") {
            let (session, content) = match repro::MockReplay::open(repro, &mods, &mut report) {
                Ok(session) => session,
                Err(err) => {
                    eprintln!("  error  {err}");
                    report.errors.push(err);
                    return report;
                }
            };
            let session = Arc::new(session);
            replay_bridge = Some(Arc::clone(session.calls.inner()));
            bridge = session.clone();
            mock_replay = Some(session);
            replay_content = Some(content);
        } else {
            // Other recordings only have the surfaces provided by ReplayBridge.
            let rb = match fablex_bridge_api::ReplayBridge::from_jsonl(&repro.bridge_jsonl) {
                Ok(b) => Arc::new(b),
                Err(err) => {
                    eprintln!("  error  {err}");
                    report.errors.push(err);
                    return report;
                }
            };
            bridge = rb.clone();
            replay_bridge = Some(rb);
        }
        mock_bridge = None;
        recording_sink = None;
        recording_bridge = None;
    } else {
        let mb = if options.no_gameplay {
            unmapped_fixture()
        } else {
            mock_fixture()
        };
        if options.record_repro.is_some() {
            let sink = Arc::new(fablex_bridge_api::MemoryRecordSink::new());
            let rec = Arc::new(fablex_bridge_api::RecordingBridge::new(
                Arc::clone(&mb),
                Arc::clone(&sink) as Arc<dyn fablex_bridge_api::RecordSink>,
            ));
            bridge = Arc::clone(&rec) as Arc<dyn EngineBridge>;
            recording_sink = Some(sink);
            recording_bridge = Some(rec);
        } else {
            bridge = Arc::clone(&mb) as Arc<dyn EngineBridge>;
            recording_sink = None;
            recording_bridge = None;
        }
        mock_bridge = Some(mb);
        replay_bridge = None;
    }

    let session_seed = loaded_repro
        .as_ref()
        .map(|r| r.manifest.seed)
        .or(options.seed)
        .unwrap_or(0x5EED_FAB1_E000_0001);
    let mut initial_store = if let Some(ref repro) = loaded_repro {
        if repro.cosave_bytes.is_empty() {
            CoSaveStore::new()
        } else {
            match CoSaveStore::from_bytes(&repro.cosave_bytes) {
                Ok(s) => s,
                Err(err) => {
                    let msg = format!("failed reading repro cosave.fablex: {err}");
                    eprintln!("  error  {msg}");
                    report.errors.push(msg);
                    return report;
                }
            }
        }
    } else {
        let mut s = CoSaveStore::new();
        // Seed the character pick RNG deterministically so replays and permutations never
        // diverge on wall-clock `SystemTime::now()` entropy (`F-77`, `F-78`).
        s.set_character_seed(session_seed);
        s
    };
    if let Some(raw) = config_dir
        .as_ref()
        .and_then(|dir| std::fs::read_to_string(dir.join("fablex.toml")).ok())
    {
        crate::boot::BootConfig::parse(&raw).apply_cosave_limits(&mut initial_store);
    }
    let initial_cosave_bytes = initial_store.to_bytes().unwrap_or_default();
    let cosave = Arc::new(Mutex::new(initial_store));
    let domains = bridge.query_rpg_domain();
    let domain_available = fablex_bridge_api::DomainId::ALL
        .map(|id| domains.is_some_and(|rpg| rpg.is_domain_available(id)));
    let host = Arc::new(ScriptHost::new(ScriptHostOptions {
        engine_bridge: bridge,
        multiplexer: Arc::new(CallbackMultiplexer::new()),
        cosave: Arc::clone(&cosave),
        config_override_dir: config_dir.clone(),
    }));
    host.set_session_seed(session_seed);

    // Tap all emitted events so recorded and replayed sessions can be compared deterministically.
    // A watch session has nothing to compare and must not keep them.
    let current_frame_num = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let event_log_buf: Arc<Mutex<Vec<(u64, String, serde_json::Value)>>> =
        Arc::new(Mutex::new(Vec::new()));
    if !options.watch {
        let f_ref = Arc::clone(&current_frame_num);
        let ev_buf = Arc::clone(&event_log_buf);
        host.event_bus()
            .set_tap(Some(Arc::new(move |topic, payload| {
                let f = f_ref.load(std::sync::atomic::Ordering::Acquire);
                ev_buf.lock().unwrap_or_else(|e| e.into_inner()).push((
                    f,
                    topic.to_owned(),
                    payload.clone(),
                ));
            })));
    }
    let load_started = Instant::now();
    // Enforce real frame budgets under `--enforce-budget`; otherwise keep mock runs deterministic
    // regardless of host CPU load.
    if options.enforce_budget {
        host.set_frame_settings(fablex_script::FrameSettings::default());
    } else {
        host.set_frame_settings(fablex_script::FrameSettings {
            budget: std::time::Duration::ZERO,
            slow_mod: std::time::Duration::ZERO,
            throttle_slow_mods: false,
        });
    }
    // Lua mod windows register here; nothing draws them, but ids, hotkeys and errors show.
    let overlay = Arc::new(fablex_bridge_api::OverlayUiRegistry::default());
    host.set_overlay_ui(Some(Arc::clone(&overlay)));
    // Native plugins can read and capture input here; nobody presses anything.
    overlay.plugin_input().set_available(true);
    // The mock game's address library: field IDs and `deref` work on its heap
    // (`fablex explore --mock` shows the same objects), plus any IDs from the accepted
    // `fablex-ids.json` table (or `--id-table`). Hooks are refused: no code runs.
    let extra_table = match &options.id_table {
        Some(path) => match fablex_addrlib::IdTable::load(path) {
            Ok(t) => Some(t),
            Err(err) => {
                let msg = format!("failed to load ID table '{}': {err}", path.display());
                eprintln!("  error  {msg}");
                report.errors.push(msg);
                return report;
            }
        },
        None => discover_default_id_table().and_then(|p| fablex_addrlib::IdTable::load(&p).ok()),
    };
    let mock_world = Arc::new(fablex_addrlib::MockWorld::new(0, 0));
    let mock_addressing = match &extra_table {
        Some(table) => fablex_addrlib::MockAddressing::with_extra_table(mock_world, table),
        None => fablex_addrlib::MockAddressing::new(mock_world),
    };
    let addressing: Arc<dyn fablex_addrlib::Addressing> = Arc::new(mock_addressing);
    let addressing_for_canary = Arc::clone(&addressing);
    let build_label = match &extra_table {
        Some(t) => format!("mock build (table v{})", t.table_version),
        None => "mock build".to_owned(),
    };
    let req_outcome = fablex_scene::required_ids::apply_required_ids(
        mods,
        |id| addressing.is_resolved(id),
        &build_label,
    );
    for d in &req_outcome.diagnostics {
        let line = format_diag(d);
        eprintln!("  error  {line}");
        report.errors.push(line);
    }
    let mods = req_outcome.kept;
    host.set_addressing(Some(addressing));
    // Lease effects (paused AI, hidden equipment) are recorded, not drawn.
    host.leases()
        .set_effects(Some(Arc::new(fablex_bridge_api::MockLeaseEffects::new())));

    // Collect validated `quests/*.json` and `world/*.json` spatial deltas into mock runtime state.
    let collected_quests = fablex_scene::collect_quest_graphs(&mods);
    for d in &collected_quests.diagnostics {
        if d.severity == Severity::Error {
            let line = format_diag(d);
            eprintln!("  error  {line}");
            report.errors.push(line);
        }
    }
    report.quest_graphs = collected_quests
        .registry
        .iter()
        .map(|g| g.graph.id.clone())
        .collect();
    if !collected_quests.registry.is_empty() {
        let quest_engine = Arc::new(fablex_scene::QuestGraphEngine::new(
            collected_quests.registry,
        ));
        let cosave_q = Arc::clone(&cosave);
        let bus_q = Arc::clone(host.event_bus());
        let mb_q = mock_bridge.clone();
        let _ = host.event_bus().subscribe(
            "fablex.quest",
            "fablex.quest.event",
            Arc::new(move |_topic, payload| {
                let Some(graph_id) = payload.get("graph_id").and_then(|v| v.as_str()) else {
                    return;
                };
                let Some(event) = payload.get("event").and_then(|v| v.as_str()) else {
                    return;
                };
                let actuators = mb_q.as_deref().and_then(EngineBridge::query_actuators);
                let outcome = {
                    let mut store = cosave_q.lock().unwrap_or_else(|e| e.into_inner());
                    quest_engine.fire_event(&mut store, graph_id, event, actuators)
                };
                if let Ok(Some(step)) = outcome {
                    let _ = bus_q.emit(
                        "fablex.quest.transition",
                        &serde_json::json!({
                            "graph_id": step.graph_id,
                            "mod_id": step.mod_id,
                            "previous_state": step.previous_state,
                            "current_state": step.current_state,
                            "completed": step.completed,
                        }),
                    );
                }
            }),
        );
    }

    let collected_spatial = fablex_scene::collect_spatial_deltas(&mods);
    for d in &collected_spatial.diagnostics {
        if d.severity == Severity::Error {
            let line = format_diag(d);
            eprintln!("  error  {line}");
            report.errors.push(line);
        }
    }
    report.spatial_regions = collected_spatial
        .registry
        .regions()
        .keys()
        .cloned()
        .collect();

    {
        use fablex_bridge_api::FableUiBridge as _;
        for m in &mods {
            for kb in &m.manifest.keybinds {
                let _ = overlay.register_keybind(&m.mod_id, kb);
            }
        }
    }

    let width = mods
        .iter()
        .map(|m| m.mod_id.len())
        .max()
        .unwrap_or(8)
        .max(8);
    let mut printer = Printer {
        script_cursor: 0,
        native_cursor: native_sink().lock().next_seq(),
        diag_seq: 0,
        width,
        stream: options.watch,
    };

    say!(
        "fablex mock game: {} mod(s), {}",
        mods.len(),
        if mock_replay.is_some() {
            "mock fixture replay"
        } else if replay_bridge.is_some() {
            "recorded bridge replay"
        } else if options.no_gameplay {
            "mock bridge without gameplay, like a game build that is not mapped yet"
        } else {
            "mock bridge with every domain and gameplay enabled"
        }
    );
    if replay_bridge.is_none() && !options.no_gameplay {
        say!(
            "  note   gameplay calls change made-up values here; a game build may not have them yet (--no-gameplay shows that)"
        );
    }
    for m in &mods {
        say!("  load   {} {}", m.mod_id, m.manifest.version);
        report.loaded.push(m.mod_id.clone());
    }
    if !report.quest_graphs.is_empty() {
        say!(
            "  quests {} graph(s): {}",
            report.quest_graphs.len(),
            report.quest_graphs.join(", ")
        );
    }
    if !report.spatial_regions.is_empty() {
        say!(
            "  world  {} spatial delta region(s): {}",
            report.spatial_regions.len(),
            report.spatial_regions.join(", ")
        );
    }
    if let Some(content) = replay_content {
        host.set_content(Some(Arc::new(content)));
    } else if let Some(ref mb) = mock_bridge {
        host.set_content(Some(Arc::new(load_mock_content(
            &mods,
            mb.as_ref(),
            &mut report,
        ))));
    }

    // Native plugins first, as in the game.
    let mut merged_configs = BTreeMap::new();
    let override_dir = config_dir
        .clone()
        .unwrap_or_else(|| PathBuf::from("_no_config_overrides_"));
    for m in &mods {
        if let Some(merged) =
            crate::native_loader::merged_config_toml(m.mod_dir.as_deref(), &override_dir, &m.mod_id)
        {
            merged_configs.insert(m.mod_id.clone(), merged);
        }
    }
    let host_for_act = Arc::clone(&host);
    let mut natives = NativePluginManager::new(NativeHostContext {
        event_bus: Arc::clone(host.event_bus()),
        cosave: Arc::clone(&cosave),
        merged_configs: Arc::new(Mutex::new(merged_configs)),
        domain_available,
        interop: Arc::clone(host.interop()),
        leases: Arc::clone(host.leases()),
        morphs: Arc::clone(host.morphs()),
        pipelines: Arc::clone(host.pipelines()),
        overlay: Arc::clone(&overlay),
        interop_state: crate::native_interop::NativeInteropState::with_save_policy(&host),
        pipeline_state: crate::native_pipelines::NativePipelineState::default(),
        actuator: Some(Arc::new(move |mod_id, name, args| {
            host_for_act.actuate(mod_id, name, args)
        })),
    });
    host.set_native_states(natives.supervisor_states_handle());
    // Declared `provides` and `pipeline_overrides` of every mod, so native plugins can
    // register interfaces and declared strong overrides during `on_register`.
    host.declare_interfaces(&mods);
    {
        let order: Vec<String> = mods.iter().map(|m| m.mod_id.clone()).collect();
        host.pipelines().set_load_order(&order);
        for m in &mods {
            host.pipelines()
                .set_declared_overrides(&m.mod_id, m.manifest.pipeline_overrides.iter().cloned());
        }
    }
    let mut off = BTreeSet::new();
    for m in &mods {
        let (Some(dir), Some(tiers)) = (&m.mod_dir, &m.manifest.tiers) else {
            continue;
        };
        if off.contains(&m.mod_id) {
            continue;
        }
        if options.no_plugins && !tiers.plugins.is_empty() {
            say!(
                "  note   {}: native plugins are not loaded in this session",
                m.mod_id
            );
            continue;
        }
        for declared in &tiers.plugins {
            let Some(file) = find_plugin_file(dir, declared.as_str()) else {
                let msg = format!(
                    "[{}] plugin '{}' not found. Build it first (cargo build, or cmake --build build); \
                     fablex run also looks in target/debug, target/release and build/",
                    m.mod_id,
                    declared.as_str()
                );
                eprintln!("  error  {msg}");
                report.errors.push(msg);
                off.extend(dependents_closure(&m.mod_id, &mods));
                break;
            };
            say!("  plugin {} <- {}", m.mod_id, file.display());
            let packaged = dir.join(declared.as_str());
            if packaged != file && packaged.is_file() {
                say!(
                    "  note   {} is older than this build; copy the new one there before you package",
                    packaged.display()
                );
            }
            match natives.load_plugin(&m.mod_id, &file) {
                Ok(()) => report.plugins.push((m.mod_id.clone(), file)),
                Err(err) => {
                    let msg = format!("[{}] {err}", m.mod_id);
                    eprintln!("  error  {msg}");
                    report.errors.push(msg);
                    off.extend(dependents_closure(&m.mod_id, &mods));
                    break;
                }
            }
        }
    }
    // As in the game: a mod whose plugin fails is off, and so is every mod that requires it.
    for id in &off {
        natives.unload_mod(id);
        report.plugins.retain(|(mod_id, _)| mod_id != id);
        report.loaded.retain(|mod_id| mod_id != id);
        say!("  off    {id}: its plugin, or one it requires, did not load");
    }
    let mods: Vec<_> = mods
        .into_iter()
        .filter(|m| !off.contains(&m.mod_id))
        .collect();
    printer.drain(&host, 0, &mut report);

    host.load_resolved_mods(&mods, None);
    printer.drain(&host, 0, &mut report);
    let mut has_save_callbacks = false;
    for m in &mods {
        let Some(dir) = &m.mod_dir else { continue };
        for d in fablex_script::syntax::check_mod_callbacks(&m.mod_id, dir, &m.manifest) {
            let line = format_diag(&d);
            say!("  warn   {line}");
            report.warnings.push(line);
        }
        has_save_callbacks |=
            fablex_script::syntax::defines_any(dir, &m.manifest, &["on_save", "on_load"]);
    }
    if has_save_callbacks && !options.save_reload && options.save_file.is_none() {
        say!("  note   on_save and on_load do not run in this session; add --save-reload to test them");
    }
    let load_ms = load_started.elapsed().as_secs_f64() * 1000.0;
    let session_started = Instant::now();

    let world_ready = |host: &ScriptHost, natives: &NativePluginManager| {
        host.play_world_ready();
        natives.fire_world_ready();
    };
    let mut save_to_load = None;
    if let Some(file) = &options.save_file {
        match std::fs::read(file) {
            Ok(bytes) => save_to_load = Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => printer.error(
                &mut report,
                format!("could not read the save file '{}': {e}", file.display()),
            ),
        }
    }
    // The game loads the save after the scripts have started and before the world is ready.
    let mut first_load = |host: &ScriptHost, report: &mut MockReport| {
        let (Some(bytes), Some(file)) = (save_to_load.take(), &options.save_file) else {
            return true;
        };
        match host.play_load(&bytes) {
            Ok(()) => {
                say!("  mock   loaded the save data in '{}'", file.display());
                true
            }
            Err(e) => {
                let msg = format!("'{}': {e}", file.display());
                eprintln!("  error  {msg}");
                report.errors.push(msg);
                false
            }
        }
    };
    // Never overwrite a file that is not a readable save.
    let mut save_file_usable = true;

    let mut frame: u64 = 0;
    if let Some(ref rb) = replay_bridge {
        let mut steps = rb.replay_steps().iter().peekable();
        while let Some(step) = steps.next() {
            match step {
                fablex_bridge_api::ReplayStep::Lifecycle { frame: f, stage } => {
                    current_frame_num.store(*f, std::sync::atomic::Ordering::Release);
                    match stage.as_str() {
                        "on_init" => {
                            let _ = host.dispatch_lifecycle_global("on_init", None);
                            // Recording drains Lua and native lines together after pre-init.
                            if mock_replay.is_some() {
                                continue;
                            }
                        }
                        "on_world_pre_init" => {
                            let _ = host.dispatch_lifecycle_global("on_world_pre_init", None);
                            natives.fire_world_pre_init();
                        }
                        "on_world_ready" => {
                            world_ready(&host, &natives);
                            print_windows(&overlay);
                        }
                        "on_shutdown" => {
                            host.game_closing();
                            if mock_replay.is_some() {
                                printer.drain(&host, *f, &mut report);
                            }
                            natives.unload_all();
                        }
                        _ => {}
                    }
                    printer.drain(&host, *f, &mut report);
                }
                fablex_bridge_api::ReplayStep::Frame {
                    frame: f,
                    dt_seconds,
                } => {
                    frame = *f;
                    if let Some(session) = &mock_replay {
                        session.calls.set_frame(frame);
                    }
                    current_frame_num.store(frame, std::sync::atomic::Ordering::Release);
                    let fr = host.run_frame(*dt_seconds);
                    for ev in &fr.events {
                        if let Some(line) = format_frame_event(frame, ev) {
                            report.supervisor_events.push(line);
                        }
                    }
                    overlay.begin_input_frame();
                    natives.tick_all(*dt_seconds);
                    // A ready hook on this frame runs before the recording flushes logs.
                    if mock_replay.is_some()
                        && matches!(steps.peek(),
                        Some(fablex_bridge_api::ReplayStep::Lifecycle {stage, ..}) if stage == "on_world_ready")
                    {
                        continue;
                    }
                    printer.drain(&host, frame, &mut report);
                }
                fablex_bridge_api::ReplayStep::ExternalEvent {
                    frame: f,
                    topic,
                    payload,
                } => {
                    current_frame_num.store(*f, std::sync::atomic::Ordering::Release);
                    let _ = host.event_bus().emit(topic, payload);
                    printer.drain(&host, *f, &mut report);
                }
            }
        }
        report.frames = frame;
    } else {
        if let Some(ref rec) = recording_bridge {
            rec.record_lifecycle("on_init");
        }
        let _ = host.dispatch_lifecycle_global("on_init", None);
        if let Some(ref rec) = recording_bridge {
            rec.record_lifecycle("on_world_pre_init");
        }
        let _ = host.dispatch_lifecycle_global("on_world_pre_init", None);
        natives.fire_world_pre_init();
        printer.drain(&host, 0, &mut report);

        let mut reloader = if options.watch {
            let roots: Vec<WatchedModRoot> = mods
                .iter()
                .filter_map(|m| {
                    m.mod_dir.as_ref().map(|d| WatchedModRoot {
                        mod_id: m.mod_id.clone(),
                        watch_root: d.clone(),
                    })
                })
                .collect();
            let anchor = config_dir
                .as_ref()
                .and_then(|d| d.parent().map(Path::to_path_buf))
                .unwrap_or_else(|| PathBuf::from("."));
            match HotReloader::start(&anchor, roots) {
                Ok(r) => Some(r),
                Err(err) => {
                    eprintln!("  error  could not start the file watcher: {err}");
                    None
                }
            }
        } else {
            None
        };
        if options.watch {
            say!(
                "  watch  hot reload on: save a .lua or .toml file to reload its mod (Ctrl+C to stop)"
            );
        }

        if options.world_ready_frame == 0 {
            if let Some(ref rec) = recording_bridge {
                rec.record_lifecycle("on_world_ready");
            }
            save_file_usable &= first_load(&host, &mut report);
            world_ready(&host, &natives);
            print_windows(&overlay);
            printer.drain(&host, 0, &mut report);
        }

        let frame_time = Duration::from_secs_f32(options.dt_seconds.max(0.001));
        loop {
            let last = if options.watch {
                options.watch_frames
            } else {
                Some(u64::from(options.frames))
            };
            if last.is_some_and(|last| frame >= last) {
                break;
            }
            frame += 1;
            current_frame_num.store(frame, std::sync::atomic::Ordering::Release);
            let started = Instant::now();
            if let Some(ref mut r) = reloader {
                let native_cfgs = natives.merged_configs_handle();
                for ev in r.process_reloads_detailed(&host, native_cfgs.as_ref()) {
                    if ev.ok {
                        say!("  reload {}: {}", ev.mod_id, ev.detail);
                    } else {
                        say!("  reload {} FAILED: {}", ev.mod_id, ev.detail);
                    }
                }
            }
            if let Some(g) = mock_bridge.as_ref().and_then(|mb| mb.mock_gameplay()) {
                let _ =
                    g.advance_game_time(f64::from(options.dt_seconds) * MOCK_GAME_HOURS_PER_SECOND);
                if frame == u64::from(options.world_ready_frame) + MOCK_SLEEP_AFTER_FRAMES {
                    if let Ok(now) = g.skip_game_time(8.0, fablex_bridge_api::TimeSkipReason::Sleep)
                    {
                        say!(
                            "  mock   [{frame:>4}] the player sleeps 8 hours (day {}, {:05.2} h): world.time_skipped",
                            (now / 24.0).floor() as i64 + 1,
                            now.rem_euclid(24.0)
                        );
                    }
                }
            }
            if let Some(ref rec) = recording_bridge {
                rec.record_frame(frame, options.dt_seconds);
            }
            if frame == u64::from(options.world_ready_frame) + MOCK_VALUES_AFTER_FRAMES {
                play_values(&host, frame);
            }
            let fr = host.run_frame(options.dt_seconds);
            for ev in fr.events.iter().filter(|_| !options.watch) {
                if let fablex_script::FrameEvent::ModSuspended { mod_id, cause, .. } = ev {
                    report.errors.push(format!(
                        "[{mod_id}] suspended after repeated {} faults (FX-W430)",
                        cause.as_str()
                    ));
                }
                if let Some(line) = format_frame_event(frame, ev) {
                    report.supervisor_events.push(line);
                }
            }
            overlay.begin_input_frame();
            natives.tick_all(options.dt_seconds);
            if frame == u64::from(options.world_ready_frame) {
                if let Some(ref rec) = recording_bridge {
                    rec.record_lifecycle("on_world_ready");
                }
                save_file_usable &= first_load(&host, &mut report);
                world_ready(&host, &natives);
                print_windows(&overlay);
            }
            let save_frame = (u64::from(options.world_ready_frame) + MOCK_SAVE_AFTER_FRAMES)
                .min(u64::from(options.frames));
            if options.save_reload && frame == save_frame {
                say!("  mock   [{frame:>4}] the player saves, then loads that save");
                match host.play_save().and_then(|save| host.play_load(&save)) {
                    Ok(()) => world_ready(&host, &natives),
                    Err(e) => printer.error(&mut report, e),
                }
            }
            printer.drain(&host, frame, &mut report);
            if options.watch {
                if let Some(rest) = frame_time.checked_sub(started.elapsed()) {
                    std::thread::sleep(rest);
                }
            }
        }
        report.frames = frame;

        if let Some(ref rec) = recording_bridge {
            rec.record_lifecycle("on_shutdown");
        }
        if let Some(file) = options.save_file.as_ref().filter(|_| save_file_usable) {
            let written = host
                .play_save()
                .and_then(|bytes| std::fs::write(file, bytes).map_err(|e| e.to_string()));
            match written {
                Ok(()) => say!("  mock   saved to '{}'", file.display()),
                Err(e) => printer.error(
                    &mut report,
                    format!("could not write the save file '{}': {e}", file.display()),
                ),
            }
        }
        host.game_closing();
        printer.drain(&host, frame, &mut report);
        natives.unload_all();
        printer.drain(&host, frame, &mut report);
    }

    report.final_cosave_bytes = cosave
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .to_bytes()
        .unwrap_or_default();
    report.event_log = event_log_buf
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();

    if let (Some(session), Some(archive)) = (&mock_replay, &loaded_repro) {
        if let Err(reason) = session.verify(archive, &report) {
            let msg = format!("mock replay diverged: {reason}");
            eprintln!("  error  {msg}");
            report.errors.push(msg);
        }
    }

    if report.lost_lines > 0 && options.record_repro.is_some() {
        let msg = "No replay archive written: this run lost log lines, so a replay could not be checked against it.";
        eprintln!("  error  {msg}");
        report.errors.push(msg.into());
    } else if let (Some(ref out_repro), Some(ref sink)) = (&options.record_repro, &recording_sink) {
        let mut load_order = Vec::with_capacity(mods.len());
        for m in &mods {
            let digest = m
                .mod_dir
                .as_deref()
                .and_then(|d| crate::flight_recorder::digest_mod_dir(d).ok())
                .unwrap_or_else(|| format!("blake3:{}", "0".repeat(64)));
            load_order.push(crate::flight_recorder::ReproModEntry {
                mod_id: m.mod_id.clone(),
                version: m.manifest.version.clone(),
                digest,
            });
        }
        let mut log_jsonl = String::new();
        for l in &report.logs {
            if let Ok(line) = serde_json::to_string(l) {
                log_jsonl.push_str(&line);
                log_jsonl.push('\n');
            }
        }
        let manifest = crate::flight_recorder::ReproManifest {
            schema: crate::flight_recorder::REPRO_SCHEMA.to_owned(),
            fablex_version: env!("CARGO_PKG_VERSION").to_owned(),
            exe_sha256: "0".repeat(64),
            seed: session_seed,
            frames: crate::flight_recorder::ReproFrames {
                first: if frame > 0 { 1 } else { 0 },
                last: frame,
            },
            load_order,
            files: Vec::new(),
        };
        let bridge_jsonl = sink.to_jsonl();
        let settings = repro::settings(&bridge_jsonl, &initial_cosave_bytes, &report);
        if let Err(err) = crate::flight_recorder::pack_repro_zip(
            out_repro,
            manifest,
            &bridge_jsonl,
            &initial_cosave_bytes,
            &log_jsonl,
            &settings,
            None,
        ) {
            let msg = format!("failed writing repro '{}': {err}", out_repro.display());
            eprintln!("  error  {msg}");
            report.errors.push(msg);
        }
    }

    // If `--canary-out` is requested (§8.4, F-82), run the four canary checks and emit
    // `fablex.canary-report/1` (failing the run if any check fails).
    if let Some(ref canary_out) = options.canary_out {
        use sha2::{Digest, Sha256};

        let table_path = options.id_table.clone().or_else(discover_default_id_table);
        let (table_digest, exe_sha256, ids_total, ids_resolved) = match (&table_path, &extra_table)
        {
            (Some(tp), Some(t)) => {
                let bytes = std::fs::read(tp).unwrap_or_default();
                let hex: String = Sha256::digest(&bytes)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                let exe = options.exe_sha256.clone().unwrap_or_else(|| {
                    t.builds
                        .iter()
                        .max_by_key(|(_, b)| b.steam_build_id.unwrap_or(0))
                        .map(|(k, _)| k.clone())
                        .unwrap_or_else(|| "0".repeat(64))
                });
                let mut total = 0usize;
                let mut resolved_n = 0usize;
                let build_entry = t.builds.get(&exe);
                for id_name in t.ids.keys() {
                    if build_entry.is_some_and(|b| b.held.contains(id_name)) {
                        continue;
                    }
                    total += 1;
                    if addressing_for_canary.is_resolved(id_name).is_ok() {
                        resolved_n += 1;
                    }
                }
                (format!("sha256:{hex}"), exe, total, resolved_n)
            }
            _ => (
                format!("sha256:{}", "0".repeat(64)),
                options.exe_sha256.clone().unwrap_or_else(|| "0".repeat(64)),
                0usize,
                0usize,
            ),
        };

        let ids_ok = ids_resolved == ids_total;
        let canary_ev = report
            .event_log
            .iter()
            .rev()
            .find(|(_, topic, _)| topic == "fablex_canary:result")
            .map(|(_, _, payload)| payload);
        let hero_health_ok = canary_ev
            .and_then(|p| p.get("hero_health_ok"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let gold_ok = canary_ev
            .and_then(|p| p.get("gold_round_trip_ok"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);

        let vfs_ok = mock_bridge.as_ref().is_some_and(|mb| {
            let Ok(vp) = fablex_bridge_api::VPath::new("media/canary/probe.txt") else {
                return false;
            };
            let src = fablex_bridge_api::OverrideSource::in_memory(
                b"fablex-canary-override-v1".as_slice(),
            );
            mb.mount_virtual_override(&vp, src)
                .ok()
                .is_some_and(|h| mb.mounted_overrides().iter().any(|m| m.handle == h))
        });

        let complete = report.lost_lines == 0;
        let all_passed = complete && ids_ok && hero_health_ok && gold_ok && vfs_ok;
        let canary_json = serde_json::json!({
            "schema": "fablex.canary-report/1",
            "origin": "mock",
            "exe_sha256": exe_sha256,
            "table_digest": table_digest,
            "passed": all_passed,
            "checks": [
                {
                    "id": "ids.resolve_all",
                    "passed": ids_ok,
                    "detail": format!("{ids_resolved} of {ids_total}"),
                },
                {
                    "id": "hero.health.read",
                    "passed": hero_health_ok,
                },
                {
                    "id": "gold.adjust_round_trip",
                    "passed": gold_ok,
                },
                {
                    "id": "vfs.override_served",
                    "passed": vfs_ok,
                }
            ]
        });
        if let Some(parent) = canary_out.parent().filter(|p| !p.as_os_str().is_empty()) {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(err) = serde_json::to_string_pretty(&canary_json)
            .map_err(std::io::Error::other)
            .and_then(|s| std::fs::write(canary_out, format!("{s}\n")))
        {
            let msg = format!(
                "failed writing canary report '{}': {err}",
                canary_out.display()
            );
            eprintln!("  error  {msg}");
            report.errors.push(msg);
        }
        if !all_passed {
            report
                .errors
                .push("canary suite failed one or more §8.4 checks".to_owned());
        }
    }

    let session_ms = session_started.elapsed().as_secs_f64() * 1000.0;
    let frame_stats = host.frame_stats();
    let mem_bytes_map = host.lua_memory_bytes();
    let mut mod_profiles = Vec::with_capacity(mods.len());
    for m in &mods {
        let stats = frame_stats
            .iter()
            .find(|s| s.mod_id == m.mod_id)
            .cloned()
            .unwrap_or_default();
        let mem_bytes = mem_bytes_map.get(&m.mod_id).copied().unwrap_or(0);
        let mem_limit = m.manifest.lua_limits.as_ref().map_or_else(
            || fablex_scene::LuaLimits::default().max_memory_bytes,
            |l| l.max_memory_bytes,
        );
        let status_str = match host.mod_status(&m.mod_id) {
            Some(fablex_script::ModVmStatus::Active) => "active",
            Some(fablex_script::ModVmStatus::Suspended) => "suspended",
            Some(fablex_script::ModVmStatus::Quarantined) => "quarantined",
            None => "inactive",
        }
        .to_owned();
        mod_profiles.push(MockModProfile {
            mod_id: m.mod_id.clone(),
            avg_ms: stats.avg_ms,
            peak_ms: stats.peak.as_secs_f64() * 1000.0,
            runs: stats.runs,
            deferred: stats.deferred,
            overruns: stats.overruns,
            throttle_interval: stats.interval.max(1),
            memory_bytes: mem_bytes,
            memory_limit_bytes: mem_limit,
            status: status_str,
        });
    }
    let profile_report = MockProfileReport {
        load_ms,
        session_ms,
        mods: mod_profiles,
    };
    if options.profile {
        say!(
            "fablex profile (load: {:.2} ms, session: {:.2} ms, {} frame(s)):",
            profile_report.load_ms,
            profile_report.session_ms,
            report.frames
        );
        say!(
            "  {:<24} {:>8} {:>8} {:>8} {:>8} {:>9}  {}",
            "mod_id",
            "avg_ms",
            "peak_ms",
            "overruns",
            "deferred",
            "mem_kib",
            "status"
        );
        for p in &profile_report.mods {
            say!(
                "  {:<24} {:>8.3} {:>8.3} {:>8} {:>8} {:>9.1}  {}",
                p.mod_id,
                p.avg_ms,
                p.peak_ms,
                p.overruns,
                p.deferred,
                p.memory_bytes as f64 / 1024.0,
                p.status
            );
        }
    }
    if options.enforce_budget {
        let slow_limit_ms = fablex_script::frame::DEFAULT_SLOW_MOD_THRESHOLD.as_secs_f64() * 1000.0;
        for p in &profile_report.mods {
            if p.overruns > 0 {
                let msg = format!(
                    "[{}] --enforce-budget failed: {} per-tick instruction overrun(s) (FX-W410)",
                    p.mod_id, p.overruns
                );
                eprintln!("  error  {msg}");
                report.errors.push(msg);
            }
            if p.throttle_interval > 1 {
                let msg = format!(
                    "[{}] --enforce-budget failed: mod was throttled to every {} frames (avg {:.3} ms)",
                    p.mod_id, p.throttle_interval, p.avg_ms
                );
                eprintln!("  error  {msg}");
                report.errors.push(msg);
            }
            if p.runs > 0 && p.avg_ms > slow_limit_ms {
                let msg = format!(
                    "[{}] --enforce-budget failed: avg frame cost {:.3} ms exceeds {:.2} ms threshold",
                    p.mod_id, p.avg_ms, slow_limit_ms
                );
                eprintln!("  error  {msg}");
                report.errors.push(msg);
            }
            if p.status == "suspended" || p.status == "quarantined" {
                let msg = format!(
                    "[{}] --enforce-budget failed: mod ended session in '{}' state",
                    p.mod_id, p.status
                );
                if !report.errors.iter().any(|e| e.contains(&p.mod_id)) {
                    eprintln!("  error  {msg}");
                    report.errors.push(msg);
                }
            }
        }
    }
    if options.profile || options.enforce_budget {
        report.profile = Some(profile_report);
    }

    for q in host.quarantined_mods() {
        let msg = format!("[{q}] scripts were stopped after an error (see above)");
        if !report.errors.iter().any(|e| e.contains(&q)) {
            report.errors.push(msg);
        }
    }
    for want in &options.expect {
        if !report
            .logs
            .iter()
            .any(|l| l.message.contains(want.as_str()))
        {
            report.missing_expectations.push(want.clone());
        }
    }

    say!(
        "fablex mock game: {} frame(s), {} log line(s), {} error(s)",
        report.frames,
        report.log_lines,
        report.errors.len()
    );
    for missing in &report.missing_expectations {
        say!("  FAIL   expected a log line containing {missing:?}");
    }
    if let Some(first) = report.errors.first() {
        let line = first.lines().next().unwrap_or_default();
        match report.errors.len() {
            1 => say!("  FAIL   {line}"),
            n => say!("  FAIL   {line} (and {} more, see above)", n - 1),
        }
    }
    if report.passed() {
        say!("  PASS");
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lua_mod(root: &Path, id: &str, script: &str) -> PathBuf {
        let dir = root.join(id);
        std::fs::create_dir_all(dir.join("scripts")).unwrap();
        std::fs::write(
            dir.join("manifest.json"),
            serde_json::json!({
                "schema_version": 1,
                "mod_id": id,
                "name": id,
                "version": "1.0.0",
                "abi_version": format!("{}.{}", fablex_abi::FABLEX_ABI_MAJOR, fablex_abi::FABLEX_ABI_MINOR),
                "tiers": { "scripts": ["scripts/init.lua"] }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(dir.join("scripts/init.lua"), script).unwrap();
        dir
    }

    fn opts(inputs: Vec<PathBuf>, expect: &[&str]) -> MockOptions {
        MockOptions {
            inputs,
            frames: 5,
            expect: expect.iter().map(|s| (*s).to_owned()).collect(),
            ..MockOptions::default()
        }
    }

    #[test]
    fn mock_combined_budget_uses_the_config_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = lua_mod(
            tmp.path(),
            "budget_mod",
            r#"
            local chunk = string.rep("x", 65536)
            for i = 1, 15 do fablex.cosave.set("key" .. i, chunk) end
            local ok, why = pcall(fablex.cosave.set, "last", chunk)
            assert(not ok and string.find(tostring(why), "mod_total_limit_mib", 1, true))
            fablex.log.info("budget applied")
        "#,
        );
        let config = tmp.path().join("_config");
        std::fs::create_dir(&config).unwrap();
        std::fs::write(
            config.join("fablex.toml"),
            "[cosave]\nmod_total_limit_mib = 1",
        )
        .unwrap();
        let report = run(&opts(vec![dir], &["budget applied"]));
        assert!(report.passed(), "{report:?}");
    }

    #[test]
    fn mock_clock_sleeps_and_lua_windows_register() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = lua_mod(
            tmp.path(),
            "time_demo",
            r#"
            local win = fablex.ui.create_window{ id = "menu", title = "Menu", hotkey = "F7" }
            win:set_widgets{ { type = "button", label = "Heal" } }
            fablex.log.info("window shown=" .. tostring(win:is_shown()))
            fablex.world.on_time_skipped(function(ev)
              fablex.log.info(string.format("slept %.0f h (%s), day %d",
                ev.hours, ev.reason, fablex.world.game_day()))
            end)
            "#,
        );
        let mut o = opts(
            vec![dir],
            &["window shown=true", "slept 8 h (sleep), day 1"],
        );
        o.frames = 40;
        let report = run(&o);
        assert!(report.passed(), "{report:?}");
    }

    #[test]
    fn mock_hits_and_prices_go_through_the_mods() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = lua_mod(
            tmp.path(),
            "easy_mode",
            r#"
            assert(fablex.has("pipeline.combat.damage") and fablex.has("pipeline.economy.price"))
            local damage = fablex.pipeline("combat.damage")
            damage:multiply(function(ev)
              if ev.defender_is_player then return 0.5 end
              if ev.attacker_is_player then return 2 end
            end)
            damage:after(function(ev, result)
              fablex.log.info(string.format("hit %.0f became %.0f", ev.base_damage, result.value))
            end)
            fablex.pipeline("economy.price"):override(function(ev)
              fablex.log.info("price of " .. ev.item_id .. " was " .. ev.base_price)
            end, { weak = true })
            "#,
        );
        let expect = [
            "hit 10 became 20",
            "hit 8 became 4",
            "price of fable:health_potion was 100",
        ];
        let mut o = opts(vec![dir], &expect);
        o.frames = 40;
        let report = run(&o);
        assert!(report.passed(), "{report:?}");
    }

    #[test]
    fn lua_mod_runs_with_lifecycle_and_gameplay() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = lua_mod(
            tmp.path(),
            "cheat_demo",
            r#"
            fablex.log.info("loaded")
            function on_world_ready()
              fablex.player.set_god_mode(true)
              fablex.inventory.add_item("fable:health_potion", 3)
              fablex.log.info("potions=" .. fablex.inventory.get_count("fable:health_potion"))
            end
            local frames = 0
            function on_tick() frames = frames + 1 end
            function on_shutdown() fablex.log.info("frames=" .. frames) end
            "#,
        );
        let report = run(&opts(vec![dir], &["loaded", "potions=3", "frames=5"]));
        assert!(report.passed(), "{report:?}");
        assert_eq!(report.loaded, vec!["cheat_demo".to_owned()]);
        let ready = report
            .logs
            .iter()
            .find(|l| l.message == "potions=3")
            .unwrap();
        assert_eq!(ready.frame, 1, "world ready fires on frame 1 by default");
    }

    #[test]
    fn a_failed_plugin_turns_its_mod_and_the_mods_that_require_it_off() {
        let tmp = tempfile::tempdir().unwrap();
        let hello = r#"fablex.log.info("hello")"#;
        let edit = |dir: &Path, change: &dyn Fn(&mut serde_json::Value)| {
            let path = dir.join("manifest.json");
            let mut m = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            change(&mut m);
            std::fs::write(&path, m.to_string()).unwrap();
        };
        let broken = lua_mod(tmp.path(), "broken", hello);
        std::fs::create_dir(broken.join("plugins")).unwrap();
        std::fs::write(broken.join("plugins/broken.dll"), "not a library").unwrap();
        edit(&broken, &|m| {
            m["tiers"]["plugins"] = serde_json::json!(["plugins/broken.dll"]);
        });
        let needs = lua_mod(tmp.path(), "needs", hello);
        edit(&needs, &|m| {
            m["dependencies"] = serde_json::json!({ "broken": "*" });
        });
        let fine = lua_mod(tmp.path(), "fine", hello);

        let report = run(&opts(vec![broken, needs, fine], &["hello"]));
        let said: Vec<&str> = report.logs.iter().map(|l| l.mod_id.as_str()).collect();
        assert_eq!(said, ["fine"], "{:?}", report.logs);
        assert_eq!(report.loaded, ["fine"]);
        assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
        assert_eq!(report.plugins, []);
    }

    #[test]
    fn tutorial_mod_warns_and_changes_nothing_without_gameplay() {
        let example =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/first-lua-mod");
        let mapped = run(&opts(vec![example.clone()], &["God mode on, damage x2.0"]));
        assert!(mapped.passed(), "{mapped:?}");

        let warning = "Gameplay functions are not mapped for this game build yet";
        let mut o = opts(vec![example], &["Hero Boost loaded", warning]);
        o.no_gameplay = true;
        o.frames = 400; // past the five-second timer, which must stay quiet too
        let report = run(&o);
        assert!(report.passed(), "{report:?}");
        assert_eq!(report.logs.len(), 2, "{:?}", report.logs);
        assert_eq!(report.logs[1].level, "warn");

        o.canary_out = Some(PathBuf::from("never-written.json"));
        assert!(!run(&o).passed());
        assert!(!Path::new("never-written.json").exists());
    }

    #[test]
    fn field_ids_work_in_the_mock_game() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = lua_mod(
            tmp.path(),
            "gold_demo",
            r#"
            function on_world_ready()
              local player = assert(fablex.addr.deref("world.player_singleton"))
              local gold = fablex.addr.read_field(player, "player.gold")
              fablex.addr.write_field(player, "player.gold", gold + 100)
              fablex.log.info("gold=" .. fablex.addr.read_field(player, "player.gold"))
            end
            "#,
        );
        let manifest = dir.join("manifest.json");
        let mut m: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&manifest).unwrap()).unwrap();
        m["requires_ids"] = serde_json::json!(["world.player_singleton", "player.gold"]);
        std::fs::write(&manifest, m.to_string()).unwrap();
        let report = run(&opts(vec![dir], &["gold=350"]));
        assert!(report.passed(), "{report:?}");
    }

    #[test]
    fn mods_folder_loads_every_mod_and_events_cross_mods() {
        let tmp = tempfile::tempdir().unwrap();
        lua_mod(
            tmp.path(),
            "listener",
            r#"fablex.events.on("talker.hi", function(p) fablex.log.info("heard " .. p.n) end)"#,
        );
        lua_mod(
            tmp.path(),
            "talker",
            r#"function on_world_ready() fablex.events.emit("talker.hi", { n = 7 }) end"#,
        );
        let report = run(&opts(vec![tmp.path().to_path_buf()], &["heard 7"]));
        assert!(report.passed(), "{report:?}");
        assert_eq!(report.loaded.len(), 2);
    }

    #[test]
    fn save_reload_runs_the_save_callbacks_and_restores_the_data() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = lua_mod(
            tmp.path(),
            "saver",
            r#"
            local ready = 0
            function on_world_ready() ready = ready + 1 print("ready", ready) end
            function on_save() fablex.cosave.set("t", { [42] = "n", ["42"] = "s" }) end
            function on_load()
              local t = fablex.cosave.get("t")
              print("loaded", t[42], t["42"], fablex.cosave.pairing())
            end
            fablex.events.on("fablex.game.saving", function() fablex.cosave.set("t2", 1) end)
            "#,
        );
        let mut options = opts(vec![dir], &["ready 1", "loaded n s paired", "ready 2"]);
        let report = run(&MockOptions {
            save_reload: true,
            ..options.clone()
        });
        assert!(report.passed(), "{report:?}");
        // A session shorter than the usual save time still saves.
        options.frames = 5;
        options.save_reload = true;
        assert!(run(&options).passed());
        options.record_repro = Some(tmp.path().join("x.fablex-repro"));
        assert!(!run(&options).passed(), "refused together with recording");
    }

    #[test]
    fn a_save_file_carries_data_to_the_next_run_and_is_never_replaced_when_unreadable() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = lua_mod(
            tmp.path(),
            "saver",
            r#"
            print("top", fablex.cosave.get("n"))
            function on_world_ready()
              local n = (fablex.cosave.get("n") or 0) + 1
              fablex.cosave.set("n", n)
              print("run", n)
            end
            "#,
        );
        let file = tmp.path().join("my.fablex");
        for expect in ["run 1", "run 2"] {
            let report = run(&MockOptions {
                save_file: Some(file.clone()),
                // As in the game, the script starts before the save is loaded.
                ..opts(vec![dir.clone()], &[expect, "top nil"])
            });
            assert!(report.passed(), "{report:?}");
        }
        std::fs::write(&file, "not a save").unwrap();
        let report = run(&MockOptions {
            save_file: Some(file.clone()),
            ..opts(vec![dir], &[])
        });
        assert!(!report.passed());
        assert_eq!(std::fs::read(&file).unwrap(), b"not a save");
    }

    #[test]
    fn errors_are_also_reported_split_up_and_the_suspending_one_is_shown() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = lua_mod(
            tmp.path(),
            "broken",
            "local n = 0\nfablex.every(0.05, function()\n  n = n + 1\n  error({ code = n })\nend)\nfunction OnTick() end",
        );
        let report = run(&MockOptions {
            frames: 30,
            ..opts(vec![dir], &[])
        });
        let messages: Vec<&str> = report.problems.iter().map(|p| p.message.as_str()).collect();
        assert_eq!(messages.len(), 3, "{report:?}");
        assert!(messages[2].ends_with("{ code = 3 }"), "{messages:?}");
        assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);

        let dir = lua_mod(
            tmp.path(),
            "nilled",
            "local function deep(t)\n  return t.a.b\nend\nfunction on_world_ready()\n  deep({})\nend",
        );
        let report = run(&opts(vec![dir], &[]));
        let p = &report.problems[0];
        assert_eq!(p.mod_id, "nilled");
        assert_eq!(p.code, "FX-E401");
        assert_eq!(
            (p.file.as_deref(), p.line),
            (Some("scripts/init.lua"), Some(2))
        );
        assert_eq!(p.traceback.len(), 2, "{p:?}");
        assert!(
            p.traceback[1].ends_with("in function 'on_world_ready'"),
            "{p:?}"
        );
        assert_eq!(p.locals, ["scripts/init.lua:2: t = {}"]);

        let dir = lua_mod(
            tmp.path(),
            "tasked",
            "fablex.task(function()\n  local step = 1\n  fablex.wait(0.05)\n  step = step + 1\n  error('late')\nend)",
        );
        let report = run(&opts(vec![dir], &[]));
        let p = &report.problems[0];
        assert_eq!(p.locals, ["scripts/init.lua:5: step = 2"], "{p:?}");
        assert_eq!(p.traceback.len(), 2, "{p:?}");

        let dir = lua_mod(tmp.path(), "typo", "\n\nlocal = 5");
        let report = run(&opts(vec![dir], &[]));
        assert_eq!(report.problems[0].line, Some(3), "{report:?}");
    }

    #[test]
    fn script_error_and_missing_expectation_fail_the_run() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = lua_mod(tmp.path(), "broken", "error('boom')");
        let report = run(&opts(vec![dir], &["never printed"]));
        assert!(!report.passed());
        assert!(
            report.errors.iter().any(|e| e.contains("broken")),
            "{report:?}"
        );
        assert_eq!(
            report.missing_expectations,
            vec!["never printed".to_owned()]
        );
    }

    #[test]
    fn json_report_carries_the_verdict_errors_and_logs() {
        let tmp = tempfile::tempdir().unwrap();
        let ok = lua_mod(tmp.path(), "fine", r#"fablex.log.info("hello json")"#);
        let report = run(&opts(vec![ok], &["hello json"]));
        let json = report.to_json();
        assert_eq!(json["schema"], "fablex-run-report/1");
        assert_eq!(json["passed"], true);
        assert_eq!(json["loaded"][0], "fine");
        assert_eq!(json["logs"][0]["message"], "hello json");
        assert_eq!(json["logs"][0]["mod_id"], "fine");

        let tmp2 = tempfile::tempdir().unwrap();
        let bad = lua_mod(tmp2.path(), "broken_json", "local x = = 1");
        let json = run(&opts(vec![bad], &[])).to_json();
        assert_eq!(json["passed"], false);
        assert!(
            json["errors"][0].as_str().unwrap().starts_with("FX-E401"),
            "errors start with a code `fablex explain` knows: {json}"
        );
    }

    #[test]
    fn missing_plugin_is_an_error_with_a_build_hint() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("native_demo");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("manifest.json"),
            serde_json::json!({
                "schema_version": 1,
                "mod_id": "native_demo",
                "name": "Native demo",
                "version": "1.0.0",
                "abi_version": format!("{}.{}", fablex_abi::FABLEX_ABI_MAJOR, fablex_abi::FABLEX_ABI_MINOR),
                "tiers": { "plugins": ["plugins/native_demo.dll"] }
            })
            .to_string(),
        )
        .unwrap();
        let report = run(&opts(vec![dir], &[]));
        assert!(!report.passed());
        assert!(report.errors[0].contains("Build it first"), "{report:?}");
    }

    #[test]
    fn an_error_in_a_callback_fails_the_run() {
        let tmp = tempfile::tempdir().unwrap();
        let bad = lua_mod(
            tmp.path(),
            "typo",
            "function on_world_ready()\n  fablex.player.set_godmode(true)\nend",
        );
        let report = run(&opts(vec![bad], &[]));
        assert!(!report.passed(), "{report:?}");
        assert_eq!(report.errors.len(), 1, "{report:?}");
        let error = &report.errors[0];
        assert!(error.starts_with("[typo] FX-E401"), "{error}");
        assert!(error.ends_with("(field 'set_godmode')"), "{error}");
        // The full line keeps the traceback, once.
        assert_eq!(report.logs[0].message.matches("traceback").count(), 1);
    }

    #[test]
    fn a_suspended_mod_fails_the_run() {
        let tmp = tempfile::tempdir().unwrap();
        let bad = lua_mod(
            tmp.path(),
            "endless",
            "function on_tick()\n  while true do end\nend",
        );
        let report = run(&opts(vec![bad], &[]));
        assert!(
            report.errors.iter().any(|e| e.contains("suspended")),
            "{report:?}"
        );
    }

    #[test]
    fn a_mods_own_error_lines_do_not_fail_the_run() {
        let tmp = tempfile::tempdir().unwrap();
        let ok = lua_mod(tmp.path(), "grumpy", r#"fablex.log.error("no save yet")"#);
        let report = run(&opts(vec![ok], &["no save yet"]));
        assert!(report.passed(), "{report:?}");
    }

    #[test]
    fn plugin_search_prefers_the_newest_build() {
        let tmp = tempfile::tempdir().unwrap();
        let name = if cfg!(target_os = "macos") {
            "libmy_mod.dylib"
        } else if cfg!(windows) {
            "my_mod.dll"
        } else {
            "libmy_mod.so"
        };
        let packaged = tmp.path().join("plugins").join(name);
        let rebuilt = tmp.path().join("target/debug").join(name);
        let now = std::time::SystemTime::now();
        for (file, age_s) in [(&packaged, 60), (&rebuilt, 0)] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, b"").unwrap();
            std::fs::File::options()
                .write(true)
                .open(file)
                .unwrap()
                .set_modified(now - Duration::from_secs(age_s))
                .unwrap();
        }
        assert_eq!(
            find_plugin_file(tmp.path(), "plugins/my_mod.dll"),
            Some(rebuilt)
        );
    }

    #[test]
    fn plugin_search_uses_platform_names_and_build_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let built = if cfg!(windows) {
            "target/debug/my_mod.dll"
        } else if cfg!(target_os = "macos") {
            "target/debug/libmy_mod.dylib"
        } else {
            "target/debug/libmy_mod.so"
        };
        let file = tmp.path().join(built);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"").unwrap();
        assert_eq!(
            find_plugin_file(tmp.path(), "plugins/my_mod.dll"),
            Some(file)
        );
        assert_eq!(find_plugin_file(tmp.path(), "plugins/other.dll"), None);
    }

    #[test]
    fn mock_seeds_addressing_from_id_table_and_rejects_missing_sixth_required_id() {
        let tmp = tempfile::tempdir().unwrap();
        let table_path = tmp.path().join("fablex-ids.json");
        let fn_sig =
            serde_json::json!([{ "kind": "pattern", "pattern": "48 89 5C 24 ?? 57 48 83 EC 20" }]);
        let field_sig = serde_json::json!([{
            "kind": "field_insn",
            "pattern": "48 83 EC 28 48 8D 05 ?? ?? ?? ?? 8B 40 ?? 48 83 C4 28 C3",
            "offset": 0,
            "insn_index": 2,
            "base_reg": 0
        }]);
        std::fs::write(
            &table_path,
            serde_json::json!({
                "format": 1,
                "game": "fable",
                "table_version": 2,
                "ids": {
                    "custom.fn_one": { "kind": "function", "signatures": fn_sig },
                    "custom.fn_two": { "kind": "function", "signatures": fn_sig },
                    "custom.data_three": { "kind": "data", "signatures": fn_sig },
                    "custom.field_four": {
                        "kind": "field_offset",
                        "signatures": field_sig,
                        "field": { "owner": "Hero", "type": "f32" }
                    },
                    "custom.field_five": {
                        "kind": "field_offset",
                        "signatures": field_sig,
                        "field": { "owner": "Hero", "type": "i32" }
                    }
                },
                "builds": {}
            })
            .to_string(),
        )
        .unwrap();

        let ok_mod = lua_mod(
            tmp.path(),
            "uses_five",
            r#"
            function on_world_ready()
                local a = fablex.addr.resolve_id("custom.fn_one")
                local b = fablex.addr.resolve_id("custom.fn_two")
                local c = fablex.addr.resolve_id("custom.data_three")
                assert(a and b and c)
                fablex.log.info("resolved_all_five=true")
            end
            "#,
        );
        let manifest_path = ok_mod.join("manifest.json");
        let mut m: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
        m["requires_ids"] = serde_json::json!([
            "custom.fn_one",
            "custom.fn_two",
            "custom.data_three",
            "custom.field_four",
            "custom.field_five"
        ]);
        std::fs::write(&manifest_path, m.to_string()).unwrap();

        let mut run_ok = opts(vec![ok_mod], &["resolved_all_five=true"]);
        run_ok.id_table = Some(table_path.clone());
        let report_ok = run(&run_ok);
        assert!(report_ok.passed(), "{report_ok:?}");

        let bad_mod = lua_mod(
            tmp.path(),
            "needs_sixth",
            "fablex.log.info('should_not_run')",
        );
        let bad_manifest_path = bad_mod.join("manifest.json");
        let mut m2: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&bad_manifest_path).unwrap()).unwrap();
        m2["requires_ids"] = serde_json::json!(["custom.fn_one", "custom.missing_sixth"]);
        std::fs::write(&bad_manifest_path, m2.to_string()).unwrap();

        let mut run_bad = opts(vec![bad_mod], &[]);
        run_bad.id_table = Some(table_path);
        let report_bad = run(&run_bad);
        assert!(!report_bad.passed());
        assert!(
            report_bad
                .errors
                .iter()
                .any(|e| e.contains("FX-E304") && e.contains("custom.missing_sixth")),
            "{report_bad:?}"
        );
    }

    fn record_mock(inputs: &[PathBuf], archive: &Path, frames: u32) -> MockReport {
        let report = run(&MockOptions {
            inputs: inputs.to_vec(),
            frames,
            seed: Some(315),
            record_repro: Some(archive.to_path_buf()),
            ..MockOptions::default()
        });
        assert!(report.passed(), "{:?}", report.errors);
        report
    }

    fn replay_mock(inputs: &[PathBuf], archive: &Path) -> MockReport {
        run(&MockOptions {
            inputs: inputs.to_vec(),
            repro: Some(archive.to_path_buf()),
            ..MockOptions::default()
        })
    }

    fn assert_same_mock_session(recorded: &MockReport, replay: &MockReport) {
        assert!(replay.passed(), "{:?}", replay.errors);
        assert_eq!(replay.frames, recorded.frames);
        assert_eq!(replay.logs, recorded.logs);
        assert_eq!(replay.final_cosave_bytes, recorded.final_cosave_bytes);
        assert_eq!(replay.event_log, recorded.event_log);
        assert_eq!(replay.supervisor_events, recorded.supervisor_events);
    }

    fn write_mock_archive(path: &Path, archive: &crate::flight_recorder::LoadedRepro) {
        crate::flight_recorder::pack_repro_zip(
            path,
            archive.manifest.clone(),
            &archive.bridge_jsonl,
            &archive.cosave_bytes,
            &archive.log_jsonl,
            &archive.settings_toml,
            None,
        )
        .unwrap();
    }

    #[test]
    fn mock_replay_restores_domains_for_the_example_session_and_legacy_archives() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("examples.fablex-repro");
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
        let inputs =
            ["first-lua-mod", "lua-timers-and-saves", "lua-npc-inspector"].map(|id| root.join(id));
        let recorded = record_mock(&inputs, &archive, 600);
        assert_eq!(recorded.frames, 600);
        assert!(recorded.logs.iter().any(|l| l.message.contains(" rep=")));
        assert!(recorded
            .logs
            .iter()
            .all(|l| !l.message.contains("domain unavailable")));
        assert_same_mock_session(&recorded, &replay_mock(&inputs, &archive));
        let mut legacy = crate::flight_recorder::load_repro_zip(&archive).unwrap();
        assert!(legacy.settings_toml.contains("fablex.mock/1"));
        legacy.settings_toml.clear();
        write_mock_archive(&archive, &legacy);
        assert_same_mock_session(&recorded, &replay_mock(&inputs, &archive));
    }

    #[test]
    fn mock_replay_registers_content_and_spawns_the_player() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("fixture.fablex-repro");
        let probe = lua_mod(
            tmp.path(),
            "fixture_probe",
            r#"
            for _, name in ipairs({"character","ui","economy","npc_social","combat","world"}) do
                assert(fablex.mod.has_domain(name), name)
            end
            assert(fablex.actors.player())
            assert(fablex.content.is_available())
            local id = "flame-sword:flame_sword"
            assert(fablex.content.get(id))
            local found = false
            for _, item in ipairs(fablex.inventory.known_items()) do
                if item == id then found = true end
            end
            assert(found)
            fablex.log.info("fixture ready")
        "#,
        );
        let inputs = [
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/new-item"),
            probe,
        ];
        let recorded = record_mock(&inputs, &archive, 3);
        assert!(recorded
            .logs
            .iter()
            .any(|l| l.message.contains("fixture ready")));
        assert_same_mock_session(&recorded, &replay_mock(&inputs, &archive));
    }

    #[test]
    fn mock_replay_preserves_unknown_id_diagnostics_and_refused_actuators() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("negative.fablex-repro");
        let script = r#"
            function on_world_ready()
                local id = "fable:missing_fixture"
                local ok, message = pcall(fablex.inventory.get_count, id)
                assert(not ok)
                fablex.log.info(tostring(message))
                ok, message = pcall(fablex.stats.get, id)
                assert(not ok)
                fablex.log.info(tostring(message))
                fablex.log.info(fablex.act.spawn_item(id, 1).status)
                fablex.log.info(fablex.act.modify_stat(id, 2).status)
            end
        "#;
        let inputs = [lua_mod(tmp.path(), "negative", script)];
        let recorded = record_mock(&inputs, &archive, 2);
        for kind in ["item", "stat"] {
            let expected = format!(
                "unknown {kind} ID 'fable:missing_fixture' (not in the ID table for this build)"
            );
            assert!(recorded.logs.iter().any(|l| l.message.contains(&expected)));
        }
        assert_eq!(
            recorded
                .logs
                .iter()
                .filter(|l| l.message == "refused")
                .count(),
            2
        );
        assert_same_mock_session(&recorded, &replay_mock(&inputs, &archive));
        let mut legacy = crate::flight_recorder::load_repro_zip(&archive).unwrap();
        legacy.settings_toml.clear();
        write_mock_archive(&archive, &legacy);
        assert_same_mock_session(&recorded, &replay_mock(&inputs, &archive));
        std::fs::write(
            inputs[0].join("scripts/init.lua"),
            script.replace("missing_fixture", "other_fixture"),
        )
        .unwrap();
        let changed = replay_mock(&inputs, &archive);
        assert!(
            changed.errors.iter().any(|e| e.contains("calls diverged")),
            "{:?}",
            changed.errors
        );
    }

    #[test]
    fn mock_replay_round_trips_fractional_health_and_checks_one_ulp_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("fractional.fablex-repro");
        let script = r#"
            function on_world_ready()
                for i = 1, 150 do
                    local v = 10 + i / 997
                    fablex.player.set_health(v)
                    assert(fablex.player.get_health() == v, "roundtrip health changed")
                end
                fablex.log.info("decimal values passed")
            end
        "#;
        let inputs = [lua_mod(tmp.path(), "fractional", script)];
        let recorded = record_mock(&inputs, &archive, 2);
        assert!(recorded
            .logs
            .iter()
            .any(|l| l.message == "decimal values passed"));
        assert_same_mock_session(&recorded, &replay_mock(&inputs, &archive));

        // All values are in [8, 16). Advancing the request by one binary64
        // step must fail even though the archived response still satisfies Lua.
        std::fs::write(
            inputs[0].join("scripts/init.lua"),
            script.replace("set_health(v)", "set_health(v + 2^-49)"),
        )
        .unwrap();
        let changed = replay_mock(&inputs, &archive);
        assert!(
            changed.errors.iter().any(|e| e.contains("calls diverged")),
            "{:?}",
            changed.errors
        );
    }

    #[test]
    fn mock_replay_rejects_divergent_requests_and_results_even_when_lua_ignores_them() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("calls.fablex-repro");
        let original = r#"
            fablex.player.set_health(70)
            fablex.act.adjust_gold(2, "probe:change")
            fablex.cosave.set("marker", 1)
            fablex.events.emit("probe:sample", { value = 4 })
        "#;
        let inputs = [lua_mod(tmp.path(), "probe", original)];
        let recorded = record_mock(&inputs, &archive, 2);
        assert_same_mock_session(&recorded, &replay_mock(&inputs, &archive));
        for (old, new, expected) in [
            ("set_health(70)", "set_health(60)", "calls diverged"),
            ("adjust_gold(2", "adjust_gold(3", "calls diverged"),
            ("fablex.player.set_health(70)", "", "unconsumed"),
            (
                "set_health(70)",
                "set_health(70); pcall(fablex.player.get_health)",
                "calls diverged",
            ),
            ("marker\", 1", "marker\", 2", "final co-save"),
            ("value = 4", "value = 5", "event log"),
        ] {
            std::fs::write(
                inputs[0].join("scripts/init.lua"),
                original.replace(old, new),
            )
            .unwrap();
            let report = replay_mock(&inputs, &archive);
            assert!(
                report.errors.iter().any(|e| e.contains(expected)),
                "{expected}: {:?}",
                report.errors
            );
        }
    }

    #[test]
    fn mock_replay_rejects_corrupt_evidence_unknown_profiles_and_canary_output() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("evidence.fablex-repro");
        let inputs = [lua_mod(
            tmp.path(),
            "evidence",
            r#"fablex.log.info("expected")"#,
        )];
        record_mock(&inputs, &archive, 1);
        let canary = tmp.path().join("canary.json");
        let rejected = run(&MockOptions {
            inputs: inputs.to_vec(),
            repro: Some(archive.clone()),
            canary_out: Some(canary.clone()),
            ..MockOptions::default()
        });
        assert!(!rejected.passed());
        assert!(!canary.exists());
        let mut evidence = crate::flight_recorder::load_repro_zip(&archive).unwrap();
        let settings = evidence.settings_toml.clone();
        evidence.settings_toml = settings.replace("fablex.mock/1", "fablex.mock/99");
        write_mock_archive(&archive, &evidence);
        assert!(!replay_mock(&inputs, &archive).passed());
        evidence.settings_toml = settings;
        evidence.log_jsonl.clear();
        write_mock_archive(&archive, &evidence);
        assert!(!replay_mock(&inputs, &archive).passed());
        evidence.settings_toml.clear();
        let mut records = fablex_bridge_api::parse_flight_records(&evidence.bridge_jsonl).unwrap();
        let frame = records
            .iter_mut()
            .find(|r| matches!(r.event, fablex_bridge_api::BridgeEvent::Frame { .. }))
            .unwrap();
        frame.event = fablex_bridge_api::BridgeEvent::Frame { dt_seconds: -1.0 };
        evidence.bridge_jsonl = fablex_bridge_api::encode_flight_records(&records);
        write_mock_archive(&archive, &evidence);
        let invalid = replay_mock(&inputs, &archive);
        assert!(invalid
            .errors
            .iter()
            .any(|e| e.contains("invalid mock frame")));
        records[1].seq += 1;
        evidence.bridge_jsonl = fablex_bridge_api::encode_flight_records(&records);
        write_mock_archive(&archive, &evidence);
        let invalid = replay_mock(&inputs, &archive);
        assert!(invalid.errors.iter().any(|e| e.contains("sequence")));
        evidence.bridge_jsonl.clear();
        write_mock_archive(&archive, &evidence);
        let invalid = replay_mock(&inputs, &archive);
        assert!(invalid.errors.iter().any(|e| e.contains("header")));
    }

    #[test]
    fn f77_600_frame_recorded_session_replays_to_identical_events_cosave_and_supervisor() {
        let tmp = tempfile::tempdir().unwrap();
        let mods_root = tmp.path().join("mods");
        std::fs::create_dir_all(&mods_root).unwrap();

        // Mod A: uses seeded `math.random`, emits cross-mod events, calls gameplay + AdjustGold,
        // and stores state in co-save across 600 frames.
        lua_mod(
            &mods_root,
            "roller",
            r#"
            local tick = 0
            local total = 0
            function on_tick()
                tick = tick + 1
                local r = math.random(1, 100)
                total = total + r
                if tick % 50 == 0 then
                    local h = fablex.player.get_health()
                    local g = fablex.act.adjust_gold(r, "roller:tick")
                    fablex.events.emit("roller:milestone", { tick = tick, roll = r, health = h, gold_status = g.status })
                    fablex.cosave.set("total", total)
                end
            end
            "#,
        );
        // Mod B: listens to `roller:milestone`, records events into its own co-save, and
        // intentionally throws 3 times early to trigger a supervisor suspension + recovery!
        lua_mod(
            &mods_root,
            "listener_flaky",
            r#"
            local seen = 0
            local ticks = 0
            fablex.events.on("roller:milestone", function(ev)
                seen = seen + 1
                fablex.cosave.set("seen", seen)
                fablex.cosave.set("last_roll", ev.roll)
                fablex.log.info("milestone #" .. seen .. " roll=" .. ev.roll)
            end)
            function on_tick()
                ticks = ticks + 1
                if ticks <= 3 then
                    error("transient fault #" .. ticks)
                end
            end
            "#,
        );

        let repro_path = tmp.path().join("session_600.fablex-repro");
        let rec_report = run(&MockOptions {
            inputs: vec![mods_root.clone()],
            frames: 600,
            world_ready_frame: 1,
            seed: Some(7_719_283_744),
            record_repro: Some(repro_path.clone()),
            ..MockOptions::default()
        });
        assert_eq!(rec_report.frames, 600);
        assert!(
            !rec_report.final_cosave_bytes.is_empty(),
            "recorded session must write co-save state"
        );
        assert!(
            !rec_report.event_log.is_empty(),
            "recorded session must emit events"
        );
        assert!(
            rec_report
                .supervisor_events
                .iter()
                .any(|e| e.contains("suspended:listener_flaky")),
            "expected supervisor suspension event: {:?}",
            rec_report.supervisor_events
        );

        // Replay gameplay responses from the archive against a fresh mock fixture.
        let replay_report = run(&MockOptions {
            inputs: vec![mods_root],
            repro: Some(repro_path),
            ..MockOptions::default()
        });
        assert_eq!(replay_report.frames, rec_report.frames);
        assert_eq!(replay_report.event_log, rec_report.event_log);
        assert_eq!(
            replay_report.final_cosave_bytes,
            rec_report.final_cosave_bytes
        );
        assert_eq!(
            replay_report.supervisor_events,
            rec_report.supervisor_events
        );
        assert_eq!(replay_report.logs, rec_report.logs);
    }

    #[test]
    fn f78_mock_run_permute_detects_order_dependent_cosave_and_passes_commutative() {
        let tmp = tempfile::tempdir().unwrap();
        let mods_ok = tmp.path().join("ok_mods");
        std::fs::create_dir_all(&mods_ok).unwrap();
        lua_mod(
            &mods_ok,
            "mod_alpha",
            r#"
            fablex.pipeline("economy.price"):add(function() return 10 end)
            function on_world_ready()
                fablex.cosave.set("alpha_ran", true)
            end
            "#,
        );
        lua_mod(
            &mods_ok,
            "mod_beta",
            r#"
            fablex.pipeline("economy.price"):multiply(function() return 1.5 end)
            function on_world_ready()
                fablex.cosave.set("beta_ran", true)
            end
            "#,
        );
        let ok = run(&MockOptions {
            inputs: vec![mods_ok],
            frames: 5,
            seed: Some(42),
            permute: Some(8),
            ..MockOptions::default()
        });
        assert!(ok.passed(), "{ok:?}");

        // Order-dependent mods: whoever loads last overwrites shared gameplay gold, which mod_reader saves.
        let mods_bad = tmp.path().join("bad_mods");
        std::fs::create_dir_all(&mods_bad).unwrap();
        lua_mod(
            &mods_bad,
            "writer_a",
            r#"
            function on_init()
                fablex.player.set_health(50)
            end
            "#,
        );
        lua_mod(
            &mods_bad,
            "writer_b",
            r#"
            function on_init()
                fablex.player.set_health(90)
            end
            function on_world_ready()
                fablex.cosave.set("seen_health", fablex.player.get_health())
            end
            "#,
        );
        let bad = run(&MockOptions {
            inputs: vec![mods_bad],
            frames: 5,
            seed: Some(42),
            permute: Some(4),
            ..MockOptions::default()
        });
        assert!(!bad.passed(), "expected permutation divergence failure");
        assert!(bad.errors.iter().any(|e| e.contains("diverged")), "{bad:?}");
    }

    #[test]
    fn a_watch_session_streams_without_keeping_a_history() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = lua_mod(
            tmp.path(),
            "chatty",
            r#"
            local n = 0
            function on_tick()
              n = n + 1
              fablex.log.info("tick " .. n)
              fablex.events.emit("chatty:tick", { n = n })
              fablex.cosave.set("ticks", n)
              if n == 20 then
                for i = 1, 5000 do fablex.log.info("burst " .. i) end
              end
            end
            "#,
        );
        let mut o = opts(vec![dir], &[]);
        o.watch = true;
        o.watch_frames = Some(100);
        o.dt_seconds = 0.001;
        let report = run(&o);
        // It ran and printed everything it could, reported the gap, and kept nothing.
        assert_eq!(report.frames, 100);
        assert!(report.passed(), "{report:?}");
        let kept = fablex_script::MAX_CONSOLE_LOG_LINES as u64;
        assert_eq!(report.log_lines + report.lost_lines, 5100);
        assert_eq!(report.log_lines, 99 + kept);
        assert!(report.logs.is_empty());
        assert!(report.event_log.is_empty());
        assert!(report.supervisor_events.is_empty());
        let store = CoSaveStore::from_bytes(&report.final_cosave_bytes).unwrap();
        let mine = store.scoped("chatty").unwrap();
        assert_eq!(mine.get_json::<u32>("ticks").unwrap(), Some(100));
    }

    #[test]
    fn a_watch_session_refuses_what_needs_an_end() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = lua_mod(tmp.path(), "demo", r#"fablex.log.info("hello")"#);
        let archive = tmp.path().join("watch.fablex-repro");
        let mut o = opts(vec![dir], &["hello"]);
        o.watch = true;
        o.watch_frames = Some(1);
        assert!(!run(&o).passed());
        o.expect.clear();
        assert!(run(&o).passed());
        o.record_repro = Some(archive.clone());
        assert!(!run(&o).passed());
        assert!(!archive.exists());
    }

    #[test]
    fn an_incomplete_run_fails_and_writes_no_evidence() {
        let tmp = tempfile::tempdir().unwrap();
        let canary_mod = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/canary-mod");
        let dir = lua_mod(
            tmp.path(),
            "burst",
            r#"
            fablex.log.info("needle")
            for i = 1, 5000 do fablex.log.info("line " .. i) end
            "#,
        );
        let archive = tmp.path().join("burst.fablex-repro");
        let canary = tmp.path().join("canary.json");
        let mut o = opts(vec![dir, canary_mod], &["line 5000"]);
        o.frames = 10;
        o.record_repro = Some(archive.clone());
        o.canary_out = Some(canary.clone());
        let report = run(&o);
        assert!(report.missing_expectations.is_empty(), "{report:?}");
        assert!(report.lost_lines > 0);
        assert!(!report.passed());
        assert!(report.errors[0].contains("log line(s) of scripts were lost"));
        assert_eq!(report.to_json()["passed"], false);
        assert_eq!(report.to_json()["lost_log_lines"], report.lost_lines);
        assert!(!archive.exists());
        let written: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&canary).unwrap()).unwrap();
        assert_eq!(written["passed"], false);
        assert!(written["checks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["passed"] == true));
    }

    #[test]
    fn a_replay_that_loses_lines_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let quiet = r#"fablex.log.info("quiet")"#;
        let dir = lua_mod(tmp.path(), "burst", quiet);
        let archive = tmp.path().join("quiet.fablex-repro");
        let recorded = record_mock(std::slice::from_ref(&dir), &archive, 3);
        assert_eq!(recorded.lost_lines, 0);
        lua_mod(
            tmp.path(),
            "burst",
            r#"
            for i = 1, 5000 do fablex.log.info("line " .. i) end
            fablex.log.info("quiet")
            "#,
        );
        let replayed = replay_mock(&[dir], &archive);
        assert!(replayed.lost_lines > 0);
        assert!(!replayed.passed());
    }

    #[test]
    fn native_lines_are_bounded_and_stay_in_their_session() {
        let push = |mod_id: &str, text: &str| {
            native_sink().push(mod_id.to_owned(), "info".to_owned(), text, false);
        };
        // Lines an earlier session left behind do not reach the next one.
        let tmp = tempfile::tempdir().unwrap();
        let dir = lua_mod(tmp.path(), "native_demo", r#"fablex.log.info("script")"#);
        push("native_demo", "from an earlier session");
        let report = run(&opts(vec![dir], &["script"]));
        assert!(report.passed(), "{report:?}");
        assert_eq!(report.logs.len(), 1);

        let _runtime_guard = crate::RUNTIME_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let host = ScriptHost::new(ScriptHostOptions {
            engine_bridge: mock_fixture(),
            multiplexer: Arc::new(CallbackMultiplexer::new()),
            cosave: Arc::new(Mutex::new(CoSaveStore::new())),
            config_override_dir: None,
        });
        let mut printer = Printer {
            script_cursor: 0,
            native_cursor: native_sink().lock().next_seq(),
            diag_seq: 0,
            width: 8,
            stream: false,
        };
        let mut report = MockReport {
            loaded: vec!["native_demo".to_owned()],
            ..MockReport::default()
        };
        push("native_demo", &"x".repeat(1024 * 1024));
        printer.drain(&host, 1, &mut report);
        printer.drain(&host, 1, &mut report);
        assert_eq!(report.logs.len(), 1, "a second drain repeats nothing");
        assert!(report.logs[0].message.len() <= fablex_script::MAX_LOG_MESSAGE_BYTES);
        assert_eq!(report.lost_lines, 0);

        for i in 0..MAX_NATIVE_LINES + 3 {
            push("native_demo", &format!("line {i}"));
        }
        printer.drain(&host, 2, &mut report);
        printer.drain(&host, 2, &mut report);
        assert_eq!(report.lost_lines, 3);
        assert_eq!(report.errors.len(), 1, "one gap is reported once");
        assert!(report.errors[0].contains("3 log line(s) of native plugins"));
        assert_eq!(report.logs[1].message, "line 3");
        assert_eq!(report.logs.len(), 1 + MAX_NATIVE_LINES);
    }

    #[test]
    fn a_line_missing_in_only_one_load_order_fails_the_permuted_run() {
        let tmp = tempfile::tempdir().unwrap();
        lua_mod(
            tmp.path(),
            "a_listener",
            r#"fablex.events.on("b_speaker:hi", function() fablex.log.info("heard it") end)"#,
        );
        lua_mod(
            tmp.path(),
            "b_speaker",
            r#"fablex.events.emit("b_speaker:hi", {})"#,
        );
        let archive = tmp.path().join("first-order.fablex-repro");
        let mut o = opts(vec![tmp.path().to_path_buf()], &["heard it"]);
        o.permute = Some(2);
        o.record_repro = Some(archive.clone());
        let report = run(&o);
        assert!(!report.passed());
        assert_eq!(report.missing_expectations, ["heard it"]);
        assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
        assert!(report.errors[0].contains("never logged \"heard it\""));

        // The archive is the first order's, not overwritten by a later one.
        let kept = crate::flight_recorder::load_repro_zip(&archive).unwrap();
        assert_eq!(kept.manifest.load_order[0].mod_id, "a_listener");
    }

    #[test]
    fn f82_mock_run_canary_out_runs_real_canary_mod_and_writes_b10_report() {
        let tmp = tempfile::tempdir().unwrap();
        let canary_mod = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/canary-mod");
        let canary_out = tmp.path().join("canary.json");
        let report = run(&MockOptions {
            inputs: vec![canary_mod],
            frames: 10,
            world_ready_frame: 1,
            canary_out: Some(canary_out.clone()),
            ..MockOptions::default()
        });
        assert!(report.passed(), "{report:?}");
        let parsed: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&canary_out).unwrap()).unwrap();
        assert_eq!(parsed["schema"], "fablex.canary-report/1");
        assert_eq!(parsed["origin"], "mock");
        assert_eq!(parsed["passed"], true);
        let checks = parsed["checks"].as_array().unwrap();
        assert_eq!(checks.len(), 4);
        assert!(checks.iter().all(|c| c["passed"] == true));
    }

    #[test]
    fn mock_profile_and_quest_and_spatial_graphs_load_and_transition() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_dir = lua_mod(
            tmp.path(),
            "quest_demo",
            r#"
            local transitions = 0
            fablex.events.on("fablex.quest.transition", function(ev)
                transitions = transitions + 1
                fablex.log.info("transition:" .. ev.graph_id .. ":" .. tostring(ev.previous_state or "init") .. "->" .. ev.current_state)
                fablex.log.info("flag:" .. tostring(fablex.act.get_world_flag("quest_demo:barkeep/met")))
            end)
            function on_world_ready()
                fablex.events.emit("fablex.quest.event", {
                    graph_id = "quest_demo:tavern_intro",
                    event = "talked_to_barkeep",
                })
            end
            "#,
        );
        std::fs::create_dir_all(mod_dir.join("quests")).unwrap();
        std::fs::write(
            mod_dir.join("quests/tavern.json"),
            serde_json::json!({
                "schema": "fablex.quest-graph/1",
                "id": "quest_demo:tavern_intro",
                "initial_state": "start",
                "attach": [
                    {
                        "quest": "fable:tavern_main",
                        "on": "stage_entered",
                        "point": "speak_barkeep",
                        "event": "talked_to_barkeep"
                    }
                ],
                "states": {
                    "start": {
                        "transitions": [
                            {
                                "event": "talked_to_barkeep",
                                "to": "done",
                                "effects": [{
                                    "actuator": "SetWorldFlag",
                                    "args": { "flag": "quest_demo:barkeep/met", "value": true }
                                }]
                            }
                        ]
                    },
                    "done": {
                        "terminal": true
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::create_dir_all(mod_dir.join("world")).unwrap();
        std::fs::write(
            mod_dir.join("world/bowerstone.json"),
            serde_json::json!({
                "schema": "fablex.spatial-delta/1",
                "region": "bowerstone_square",
                "add": [
                    {
                        "id": "quest_demo:signpost",
                        "template": "fable:prop_signpost",
                        "transform": { "position": [1.0, 2.0, 3.0] }
                    }
                ]
            })
            .to_string(),
        )
        .unwrap();

        let report = run(&MockOptions {
            inputs: vec![mod_dir],
            frames: 8,
            world_ready_frame: 1,
            profile: true,
            enforce_budget: true,
            expect: vec![
                "transition:quest_demo:tavern_intro:init->done".to_owned(),
                "flag:true".to_owned(),
            ],
            ..MockOptions::default()
        });
        assert!(report.passed(), "{report:?}");
        assert_eq!(report.quest_graphs, vec!["quest_demo:tavern_intro"]);
        assert_eq!(report.spatial_regions, vec!["bowerstone_square"]);
        let prof = report.profile.as_ref().expect("profile report present");
        assert_eq!(prof.mods.len(), 1);
        assert_eq!(prof.mods[0].mod_id, "quest_demo");
        assert_eq!(prof.mods[0].overruns, 0);
        let json_val = report.to_json();
        assert_eq!(
            json_val["quest_graphs"],
            serde_json::json!(["quest_demo:tavern_intro"])
        );
        assert_eq!(
            json_val["spatial_regions"],
            serde_json::json!(["bowerstone_square"])
        );
        assert!(json_val["profile"]["mods"].is_array());
    }
}
