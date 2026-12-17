//! Headless mock game loop for mod authors (`fablex run`, the `fablex-mock` binary).
//!
//! Loads one or more mods (Lua scripts and native plugins) against a [`MockEngineBridge`] with
//! every RPG domain and the in-memory gameplay bridge enabled, then plays a short scripted
//! session: `on_init`, `on_world_pre_init`, a number of frames with `on_world_ready` partway
//! through, and `on_shutdown`. Every `fablex.log` line and native plugin log line is printed
//! as it happens, so authors see their mod run in seconds without the game.
//!
//! With `watch`, the loop keeps running at about 60 frames a second and hot-reloads Lua and
//! config files on save, exactly like `[dev] hot_reload = true` in the game.
//!
//! Nothing here touches a game process, game files or Win32 hooks; it runs the same on Linux,
//! macOS and Windows.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fablex_bridge_api::{EngineBridge, HookContext, HookPoint, MockEngineBridge};
use fablex_scene::{
    discover_mods_dir, CallbackMultiplexer, Diagnostic, LoadOrderSolver, ModCandidate, ModManifest,
    ResolvedMod, Severity, SolveOptions,
};
use fablex_script::{ScriptHost, ScriptHostOptions};
use fablex_sdk::CoSaveStore;

use crate::hot_reload::{HotReloader, WatchedModRoot};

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
    /// Text that must appear in at least one log line for the run to pass.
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
}

impl Default for MockOptions {
    fn default() -> Self {
        Self {
            inputs: Vec::new(),
            frames: 120,
            world_ready_frame: 1,
            dt_seconds: 1.0 / 60.0,
            watch: false,
            expect: Vec::new(),
            config_dir: None,
            verbose: false,
            json: false,
            id_table: None,
        }
    }
}

/// One line of mod output captured during the session.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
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

/// What a mock session did.
#[derive(Debug, Default)]
pub struct MockReport {
    /// Mods loaded, in load order.
    pub loaded: Vec<String>,
    /// Native plugin files that loaded, by mod.
    pub plugins: Vec<(String, PathBuf)>,
    /// Every mod log line, in order.
    pub logs: Vec<MockLogLine>,
    /// Problems found: load-order errors, quarantined scripts, plugins that failed to load.
    pub errors: Vec<String>,
    /// `expect` strings that never appeared.
    pub missing_expectations: Vec<String>,
    /// Frames run.
    pub frames: u64,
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
        serde_json::json!({
            "schema": "fablex-run-report/1",
            "passed": self.passed(),
            "frames": self.frames,
            "loaded": self.loaded,
            "plugins": self.plugins.iter().map(|(mod_id, file)| serde_json::json!({
                "mod_id": mod_id,
                "file": file.display().to_string(),
            })).collect::<Vec<_>>(),
            "errors": self.errors,
            "missing_expectations": self.missing_expectations,
            "logs": self.logs,
        })
    }
}

/// Native plugin log lines captured from the `tracing` events of `native_loader`.
#[derive(Clone, Default)]
struct NativeLogSink {
    lines: Arc<Mutex<Vec<(String, String, String)>>>,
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
        meta.target().contains("native_loader")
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
        if meta.target().contains("native_loader") {
            if let Some(mod_id) = grab.mod_id {
                native_sink()
                    .lines
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push((mod_id, level, message));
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

/// Finds a mod's built plugin: the path in `manifest.json` first, then the usual build output
/// folders, using this platform's library name (`foo.dll`, `libfoo.so`, `libfoo.dylib`).
#[must_use]
pub fn find_plugin_file(mod_dir: &Path, declared: &str) -> Option<PathBuf> {
    let direct = mod_dir.join(declared);
    if direct.is_file() {
        return Some(direct);
    }
    let stem = Path::new(declared).file_stem()?.to_str()?.to_owned();
    let names: Vec<String> = if cfg!(windows) {
        vec![format!("{stem}.dll")]
    } else if cfg!(target_os = "macos") {
        vec![format!("lib{stem}.dylib"), format!("{stem}.dylib")]
    } else {
        vec![format!("lib{stem}.so"), format!("{stem}.so")]
    };
    let dirs = [
        "plugins",
        "target/debug",
        "target/release",
        "build",
        "build/Debug",
        "build/Release",
        "build/RelWithDebInfo",
    ];
    for dir in dirs {
        for name in &names {
            let candidate = mod_dir.join(dir).join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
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
    for input in inputs {
        let manifest = input.join("manifest.json");
        if manifest.is_file() {
            let fallback = input.file_name().and_then(|n| n.to_str());
            match ModManifest::from_file(&manifest, fallback) {
                Ok(m) => candidates.push(ModCandidate {
                    manifest: m,
                    mod_dir: Some(input.clone()),
                    manifest_path: Some(manifest),
                }),
                Err(d) => diags.push(d),
            }
            continue;
        }
        match discover_mods_dir(input) {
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

/// Prints lines as they arrive and keeps them for the report.
struct Printer {
    script_cursor: usize,
    native_cursor: usize,
    diag_seq: u64,
    width: usize,
}

impl Printer {
    fn drain(&mut self, host: &ScriptHost, frame: u64, report: &mut MockReport) {
        let (lua, next) = host.logs_since(self.script_cursor);
        self.script_cursor = next;
        for entry in lua {
            self.emit(
                report,
                MockLogLine {
                    frame,
                    mod_id: entry.mod_id,
                    level: entry.level.to_owned(),
                    message: entry.message,
                },
            );
        }
        let native: Vec<(String, String, String)> = {
            let lines = native_sink()
                .lines
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let out = lines.get(self.native_cursor..).unwrap_or_default().to_vec();
            self.native_cursor = lines.len();
            out
        };
        for (mod_id, level, message) in native {
            self.emit(
                report,
                MockLogLine {
                    frame,
                    mod_id,
                    level,
                    message,
                },
            );
        }
        let (diags, seq) = host.diagnostics_since(self.diag_seq);
        self.diag_seq = seq;
        for d in diags.iter().filter(|d| d.severity == Severity::Error) {
            let line = format_diag(d);
            eprintln!("  error  {line}");
            report.errors.push(line);
        }
    }

    fn emit(&self, report: &mut MockReport, line: MockLogLine) {
        say!(
            "  [frame {:>4}] {:<width$}  {:<5}  {}",
            line.frame,
            line.mod_id,
            line.level,
            line.message,
            width = self.width
        );
        report.logs.push(line);
    }
}

/// Runs one mock session and returns what happened. Prints progress to stdout/stderr.
#[must_use]
pub fn run(options: &MockOptions) -> MockReport {
    PROGRESS_TO_STDERR.store(options.json, std::sync::atomic::Ordering::Relaxed);
    let _ = tracing::subscriber::set_global_default(MockTracing {
        verbose: options.verbose,
    });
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
        eprintln!(
            "  error  {}",
            report.errors.last().map_or("", String::as_str)
        );
        return report;
    }

    let config_dir = options
        .config_dir
        .clone()
        .or_else(|| default_config_dir(&options.inputs));
    let mock_bridge = Arc::new(
        MockEngineBridge::new()
            .with_all_mock_domains()
            .with_mock_gameplay()
            .with_capabilities([
                fablex_bridge_api::CAPABILITY_LEASE_AI_PAUSE,
                fablex_bridge_api::CAPABILITY_LEASE_EQUIPMENT_HIDE,
            ])
            .with_mock_actuators()
            .with_mock_content()
            .with_cosave_isolation()
            .with_mock_actors(),
    );
    // One player actor, so `fablex.actors.player()`, bodies and morphs have someone to act on.
    if let Some(world) = mock_bridge.mock_actors() {
        world.spawn_player(
            fablex_bridge_api::MockActorSpec::template("hero")
                .species("human")
                .body_type("standard"),
        );
    }
    let bridge: Arc<dyn EngineBridge> = Arc::clone(&mock_bridge) as Arc<dyn EngineBridge>;
    let cosave = Arc::new(Mutex::new(CoSaveStore::new()));
    let host = Arc::new(ScriptHost::new(ScriptHostOptions {
        engine_bridge: bridge,
        multiplexer: Arc::new(CallbackMultiplexer::new()),
        cosave: Arc::clone(&cosave),
        config_override_dir: config_dir.clone(),
    }));
    // Lua mod windows register here; nothing draws them, but ids, hotkeys and errors show.
    let overlay = Arc::new(fablex_bridge_api::OverlayUiRegistry::default());
    host.set_overlay_ui(Some(Arc::clone(&overlay)));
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

    let width = mods
        .iter()
        .map(|m| m.mod_id.len())
        .max()
        .unwrap_or(8)
        .max(8);
    let mut printer = Printer {
        script_cursor: 0,
        native_cursor: native_sink()
            .lines
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len(),
        diag_seq: 0,
        width,
    };

    say!(
        "fablex mock game: {} mod(s), mock bridge with every domain and gameplay enabled",
        mods.len()
    );
    for m in &mods {
        say!("  load   {} {}", m.mod_id, m.manifest.version);
        report.loaded.push(m.mod_id.clone());
    }
    host.set_content(Some(Arc::new(load_mock_content(
        &mods,
        mock_bridge.as_ref(),
        &mut report,
    ))));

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
        merged_configs: Mutex::new(merged_configs),
        domain_available: [true; 6],
        interop: Arc::clone(host.interop()),
        leases: Arc::clone(host.leases()),
        morphs: Arc::clone(host.morphs()),
        pipelines: Arc::clone(host.pipelines()),
        interop_state: crate::native_interop::NativeInteropState::default(),
        pipeline_state: crate::native_pipelines::NativePipelineState::default(),
        actuator: Some(Arc::new(move |mod_id, name, args| {
            host_for_act.actuate(mod_id, name, args)
        })),
    });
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
    for m in &mods {
        let (Some(dir), Some(tiers)) = (&m.mod_dir, &m.manifest.tiers) else {
            continue;
        };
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
                continue;
            };
            say!("  plugin {} <- {}", m.mod_id, file.display());
            match natives.load_plugin(&m.mod_id, &file) {
                Ok(()) => report.plugins.push((m.mod_id.clone(), file)),
                Err(err) => {
                    let msg = format!("[{}] {err}", m.mod_id);
                    eprintln!("  error  {msg}");
                    report.errors.push(msg);
                }
            }
        }
    }
    printer.drain(&host, 0, &mut report);

    host.load_resolved_mods(&mods, None);
    printer.drain(&host, 0, &mut report);
    let _ = host.dispatch_lifecycle_global("on_init", None);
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

    let world_ready = |host: &ScriptHost, natives: &NativePluginManager| {
        let mut ctx = HookContext::new(HookPoint::WorldReady);
        host.dispatch_hook(&HookPoint::WorldReady, &mut ctx);
        let _ = host.dispatch_lifecycle_global("on_world_ready", None);
        natives.fire_world_ready();
    };
    if options.world_ready_frame == 0 {
        world_ready(&host, &natives);
        print_windows(&overlay);
        printer.drain(&host, 0, &mut report);
    }

    let frame_time = Duration::from_secs_f32(options.dt_seconds.max(0.001));
    let mut frame: u64 = 0;
    loop {
        if !options.watch && frame >= u64::from(options.frames) {
            break;
        }
        frame += 1;
        let started = Instant::now();
        if let Some(ref mut r) = reloader {
            for (mod_id, ok) in r.process_reloads(&host) {
                if ok {
                    say!("  reload {mod_id}: ok");
                } else {
                    say!("  reload {mod_id}: failed, the previous version keeps running");
                }
            }
        }
        if let Some(g) = mock_bridge.mock_gameplay() {
            let _ = g.advance_game_time(f64::from(options.dt_seconds) * MOCK_GAME_HOURS_PER_SECOND);
            if frame == u64::from(options.world_ready_frame) + MOCK_SLEEP_AFTER_FRAMES {
                if let Ok(now) = g.skip_game_time(8.0, fablex_bridge_api::TimeSkipReason::Sleep) {
                    say!(
                        "  mock   [{frame:>4}] the player sleeps 8 hours (day {}, {:05.2} h): world.time_skipped",
                        (now / 24.0).floor() as i64 + 1,
                        now.rem_euclid(24.0)
                    );
                }
            }
        }
        let _ = host.run_frame(options.dt_seconds);
        natives.tick_all(options.dt_seconds);
        if frame == u64::from(options.world_ready_frame) {
            world_ready(&host, &natives);
            print_windows(&overlay);
        }
        printer.drain(&host, frame, &mut report);
        if options.watch {
            if let Some(rest) = frame_time.checked_sub(started.elapsed()) {
                std::thread::sleep(rest);
            }
        }
    }
    report.frames = frame;

    let _ = host.dispatch_lifecycle_global("on_shutdown", None);
    printer.drain(&host, frame, &mut report);
    natives.unload_all();
    printer.drain(&host, frame, &mut report);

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
        report.logs.len(),
        report.errors.len()
    );
    for missing in &report.missing_expectations {
        say!("  FAIL   expected a log line containing {missing:?}");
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
}
