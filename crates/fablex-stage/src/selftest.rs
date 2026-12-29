//! In-game self-test runner.
//!
//! Turned on by a config file only (`[selftest] enabled = true` in
//! `_config/fablex.toml`), never by a cargo feature or environment variable, so the
//! DLL that ships is the DLL that gets tested, and a Steam relaunch (which drops the
//! environment) still runs it.
//!
//! The orchestrator (`scripts/selftest/selftest.ps1`) writes a plan file
//! (`_selftest/plan.json` by default) with a run nonce, the case IDs it expects and the
//! ones to skip. The runner is driven from the runtime tick, waits on frame counts and
//! explicit events (never sleeps), and appends one flushed JSON line per case event to
//! `_runtime/selftest/results.jsonl`:
//!
//! ```json
//! {"type":"run_start","nonce":"…","cases":["boot.stage0", …]}
//! {"type":"case","nonce":"…","id":"boot.stage0","status":"started","frame":0}
//! {"type":"case","nonce":"…","id":"boot.stage0","status":"PASS","detail":"…","frame":0}
//! {"type":"heartbeat","nonce":"…","frame":120,"t_ms":2041}
//! {"type":"done","nonce":"…","frame":2400}
//! ```
//!
//! Cases come from three places: the runtime itself (boot, frames, isolation, address
//! library, co-saves, hot reload), the Lua test mod and the native test plugin, which
//! report through the event bus topic [`RESULT_TOPIC`]. Each layer has one canary that
//! must FAIL: if a canary passes, the harness itself is broken.
//!
//! The results hold no game data: case IDs, statuses, counts and short reasons only.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value as JsonValue};

/// Event-bus topic the Lua test mod and the native test plugin report results on.
///
/// Payload: `{"id": "lua.events", "status": "PASS"|"FAIL"|"SKIP", "detail": "…"}`.
pub const RESULT_TOPIC: &str = "fablex.selftest.result";
/// Event-bus subscriber name used by the runner.
pub const RUNNER_MOD_ID: &str = "fablex-selftest";
/// Default plan path relative to `FableExtMods/`.
pub const DEFAULT_PLAN_PATH: &str = "_selftest/plan.json";
/// Results file relative to `FableExtMods/`.
pub const RESULTS_RELATIVE_PATH: &str = "_runtime/selftest/results.jsonl";
/// What the overlay and the input layer do right now, relative to `FableExtMods/`. Rewritten all
/// the time for the script, which presses keys and looks here for what they did.
pub const OVERLAY_STATE_RELATIVE_PATH: &str = "_runtime/selftest/overlay.json";
/// Mod ID of the Lua test mod.
pub const LUA_MOD_ID: &str = "fablex_selftest_lua";
/// Mod ID of the native test plugin.
pub const NATIVE_MOD_ID: &str = "fablex_selftest_native";
/// Mod ID of the Lua test mod that requires the stand-in ID (reports `lua.addr`).
pub const LUA_ADDR_MOD_ID: &str = "fablex_selftest_lua_addr";
/// Mod ID of the Lua test mod that calls a game function (reports `lua.addr_call`) and hooks it
/// (for `lua.hook_threads`).
pub const LUA_CALL_MOD_ID: &str = "fablex_selftest_lua_call";
/// Mod ID of the deliberately broken mod (must be disabled at boot, others unaffected).
pub const BROKEN_MOD_ID: &str = "fablex_selftest_broken";
/// Mod ID of the mod that requires an ID no table defines (must be disabled, `FX-E304`).
pub const NEEDS_ID_MOD_ID: &str = "fablex_selftest_needs_id";
/// Stand-in ID resolved from the per-build offset in the local table.
pub const STANDIN_OFFSET_ID: &str = "selftest.entry_by_offset";
/// Stand-in ID that only has a signature, so it resolves by scanning.
pub const STANDIN_SIGNATURE_ID: &str = "selftest.entry_by_signature";
/// Stand-in ID of a game function that only returns 1; absent when the EXE has none.
pub const STANDIN_CALL_ID: &str = "selftest.returns_one";
/// Stand-in ID in a DLL of the game that resolves from the table's stored offset.
pub const STANDIN_DLL_OFFSET_ID: &str = "selftest.dll_entry_by_offset";
/// Stand-in ID in a DLL of the game that resolves by signature scan.
pub const STANDIN_DLL_SIGNATURE_ID: &str = "selftest.dll_entry_by_signature";
/// Line in the Lua test mod that the hot-reload case rewrites.
pub const HOT_RELOAD_MARKER_V1: &str = "SELFTEST_REV = 1";
/// Replacement written by the hot-reload case.
pub const HOT_RELOAD_MARKER_V2: &str = "SELFTEST_REV = 2";

/// Case status as written to the results file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    /// Case began.
    #[serde(rename = "started")]
    Started,
    /// Case passed.
    #[serde(rename = "PASS")]
    Pass,
    /// Case failed.
    #[serde(rename = "FAIL")]
    Fail,
    /// Case could not run; `detail` says why.
    #[serde(rename = "SKIP")]
    Skip,
}

impl Status {
    fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_uppercase().as_str() {
            "PASS" => Some(Self::Pass),
            "FAIL" => Some(Self::Fail),
            "SKIP" => Some(Self::Skip),
            _ => None,
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::Pass => "PASS",
            Self::Fail => "FAIL",
            Self::Skip => "SKIP",
        }
    }
}

/// What a case waits for before it may settle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gate {
    /// Settles from Stage 0 facts.
    Boot,
    /// Needs Stage 1 (mods loaded).
    Live,
    /// Needs a loaded world (`on_world_ready`).
    World,
}

/// Where a case's result comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    /// The runtime evaluates it.
    Runtime,
    /// Reported over the event bus by the Lua test mod.
    Lua,
    /// Reported over the event bus by the native test plugin.
    Native,
}

/// One entry of the case catalogue.
#[derive(Debug, Clone, Copy)]
pub struct CaseDef {
    /// Stable case ID (`layer.name`).
    pub id: &'static str,
    /// One-line description shown in the report.
    pub title: &'static str,
    gate: Gate,
    source: Source,
    /// Canary: this case must FAIL. A PASS means the harness is broken.
    pub canary: bool,
}

const fn case(id: &'static str, title: &'static str, gate: Gate, source: Source) -> CaseDef {
    CaseDef {
        id,
        title,
        gate,
        source,
        canary: false,
    }
}

const fn canary(id: &'static str, title: &'static str, gate: Gate, source: Source) -> CaseDef {
    CaseDef {
        id,
        title,
        gate,
        source,
        canary: true,
    }
}

/// Every case the runner knows. Plans may list a subset.
pub const CATALOGUE: &[CaseDef] = &[
    // Boot (Stage 0).
    case(
        "boot.stage0",
        "Stage 0 ran inside the game process",
        Gate::Boot,
        Source::Runtime,
    ),
    case(
        "boot.build_identity",
        "Game build identified (EXE hash or Steam build)",
        Gate::Boot,
        Source::Runtime,
    ),
    case(
        "boot.safety_armed",
        "Safety gate armed (no store build, anti-cheat or kill switch)",
        Gate::Boot,
        Source::Runtime,
    ),
    case(
        "boot.broken_mod_isolated",
        "A broken mod is disabled and the others still boot",
        Gate::Boot,
        Source::Runtime,
    ),
    case(
        "addr.table_loaded",
        "Address library table loaded for this build",
        Gate::Boot,
        Source::Runtime,
    ),
    case(
        "addr.resolve_offset",
        "ID resolved from the table's stored offset",
        Gate::Boot,
        Source::Runtime,
    ),
    case(
        "addr.resolve_signature",
        "ID resolved by signature scan",
        Gate::Boot,
        Source::Runtime,
    ),
    case(
        "addr.dll_offset",
        "ID in a DLL of the game resolved from the stored offset",
        Gate::Boot,
        Source::Runtime,
    ),
    case(
        "addr.dll_signature",
        "ID in a DLL of the game resolved by signature scan",
        Gate::Boot,
        Source::Runtime,
    ),
    case(
        "addr.missing_id_disables_mod",
        "A mod needing a missing ID is disabled (FX-E304)",
        Gate::Boot,
        Source::Runtime,
    ),
    canary(
        "canary.runtime",
        "Runtime canary (must FAIL)",
        Gate::Boot,
        Source::Runtime,
    ),
    // Frames (Stage 1).
    case(
        "frame.stage1_from_present",
        "Stage 1 started from the game's own Present",
        Gate::Live,
        Source::Runtime,
    ),
    case(
        "frame.ticking",
        "Runtime ticks every frame from Present",
        Gate::Live,
        Source::Runtime,
    ),
    case(
        "frame.dt_sane",
        "Frame delta times are plausible",
        Gate::Live,
        Source::Runtime,
    ),
    case(
        "mods.lua_active",
        "Lua test mod is loaded and active",
        Gate::Live,
        Source::Runtime,
    ),
    case(
        "mods.native_loaded",
        "Native test plugin is loaded",
        Gate::Live,
        Source::Runtime,
    ),
    case(
        "hotreload.lua",
        "Editing a Lua file reloads it in-game",
        Gate::Live,
        Source::Runtime,
    ),
    // In-game console (needs the overlay; SKIP when it is off).
    case(
        "console.window",
        "Console window registered and the game window hooked for its toggle key",
        Gate::Live,
        Source::Runtime,
    ),
    case(
        "console.lua",
        "Console runs a Lua line typed into it",
        Gate::Live,
        Source::Runtime,
    ),
    case(
        "console.capture",
        "Opening the console takes game input; closing it gives input back",
        Gate::Live,
        Source::Runtime,
    ),
    // Integrity check: does the game read its own code?
    case(
        crate::integrity_canary::CASE_INLINE,
        "A harmless code hook stays in place; reports whether the game reads the changed code",
        Gate::Live,
        Source::Runtime,
    ),
    case(
        crate::integrity_canary::CASE_VTABLE,
        "A harmless vtable hook stays in place; reports whether the game reads that code",
        Gate::Live,
        Source::Runtime,
    ),
    // Cost of FableExt, measured after every other live case.
    case(
        crate::frame_cost::CASE,
        "FableExt's time per frame, with the test mods and with mods paused",
        Gate::Live,
        Source::Runtime,
    ),
    // Object explorer.
    case(
        "explorer.index",
        "Explorer indexed the game's RTTI types and reads game memory",
        Gate::Live,
        Source::Runtime,
    ),
    // Lua test mod.
    case(
        "lua.boot",
        "Lua mod main chunk ran",
        Gate::Live,
        Source::Lua,
    ),
    case("lua.on_init", "Lua on_init fired", Gate::Live, Source::Lua),
    case(
        "lua.events",
        "Lua event bus round trip",
        Gate::Live,
        Source::Lua,
    ),
    case(
        "lua.config",
        "Lua reads its config defaults",
        Gate::Live,
        Source::Lua,
    ),
    case(
        "lua.cosave_memory",
        "Lua co-save set/get in memory",
        Gate::Live,
        Source::Lua,
    ),
    case(
        "lua.interop",
        "Lua publishes an interface, sees it and its capability flag, and a self-call is refused",
        Gate::Live,
        Source::Lua,
    ),
    case(
        "lua.cosave_actor",
        "Lua per-actor co-save set/get in memory",
        Gate::Live,
        Source::Lua,
    ),
    case(
        "lua.tick",
        "Lua on_tick fires repeatedly",
        Gate::Live,
        Source::Lua,
    ),
    case(
        "lua.addr",
        "Lua resolves an address-library ID",
        Gate::Live,
        Source::Lua,
    ),
    case(
        "lua.addr_call",
        "Lua calls a game function and reads its result",
        Gate::Live,
        Source::Lua,
    ),
    case(
        "lua.hook_threads",
        "A Lua hook changes the result of a call from a second thread",
        Gate::Live,
        Source::Runtime,
    ),
    case(
        "lua.error_contained",
        "A Lua error inside pcall does not quarantine the mod",
        Gate::Live,
        Source::Lua,
    ),
    canary(
        "canary.lua",
        "Lua canary (must FAIL)",
        Gate::Live,
        Source::Lua,
    ),
    // Native test plugin.
    case(
        "native.handshake",
        "Native plugin ABI handshake",
        Gate::Live,
        Source::Native,
    ),
    case(
        "native.build_info",
        "Native plugin reads build info",
        Gate::Live,
        Source::Native,
    ),
    case(
        "native.resolve_unknown",
        "Unknown ID is refused with NotFound",
        Gate::Live,
        Source::Native,
    ),
    case(
        "native.resolve_id",
        "Native plugin resolves the stand-in ID",
        Gate::Live,
        Source::Native,
    ),
    case(
        "native.hook_roundtrip",
        "Hook install and remove on real game code",
        Gate::Live,
        Source::Native,
    ),
    case(
        "native.hook_outside_exe_refused",
        "Hook on a non-game address is refused",
        Gate::Live,
        Source::Native,
    ),
    case(
        "native.tick",
        "Native on_tick fires",
        Gate::Live,
        Source::Native,
    ),
    case(
        "native.input",
        "Native plugin reads input, keeps the keyboard from the game and gives it back",
        Gate::Live,
        Source::Native,
    ),
    case(
        "native.own_lua",
        "A mod's Lua script calls a function of the mod's own native plugin",
        Gate::Live,
        Source::Native,
    ),
    canary(
        "canary.native",
        "Native canary (must FAIL)",
        Gate::Live,
        Source::Native,
    ),
    // World.
    case(
        "world.ready",
        "on_world_ready fired",
        Gate::World,
        Source::Runtime,
    ),
    case(
        "world.hook",
        "World ready came from the game's world-loaded hook (game.world_loaded)",
        Gate::World,
        Source::Runtime,
    ),
    case(
        "lua.world_ready",
        "Lua on_world_ready fired",
        Gate::World,
        Source::Lua,
    ),
    case(
        "cosave.disk_roundtrip",
        "Co-save written next to a save and read back",
        Gate::World,
        Source::Runtime,
    ),
    case(
        "domains.contract",
        "Gameplay domain contract suite (mock-backed domains SKIP)",
        Gate::World,
        Source::Runtime,
    ),
];

/// Looks up a case definition.
#[must_use]
pub fn case_def(id: &str) -> Option<&'static CaseDef> {
    CATALOGUE.iter().find(|c| c.id == id)
}

/// Frame budgets for the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Budgets {
    /// Frames after Stage 1 before Stage 1 cases that never reported FAIL.
    pub live_frames: u64,
    /// Frames after Stage 1 to wait for a world before world cases SKIP.
    pub world_ready_frames: u64,
    /// Frames after world ready before world cases that never reported FAIL.
    pub world_case_frames: u64,
    /// Frames to wait for a hot reload after the file is rewritten.
    pub hot_reload_frames: u64,
    /// Frames counted for `frame.ticking` / `frame.dt_sane`.
    pub tick_sample_frames: u64,
}

impl Default for Budgets {
    fn default() -> Self {
        Self {
            live_frames: 1200,
            world_ready_frames: 3600,
            world_case_frames: 900,
            hot_reload_frames: 900,
            tick_sample_frames: 300,
        }
    }
}

/// The plan file written by the orchestrator.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Plan {
    /// Run nonce echoed on every result line; results without it are ignored.
    pub nonce: String,
    /// Case IDs to run. Empty means the whole catalogue.
    pub cases: Vec<String>,
    /// Case IDs to skip (for example the case that crashed the previous launch).
    pub exclude: Vec<String>,
    /// Scenario label (`full`, `late-boot`, `crash`, `overlay`), echoed in the results.
    /// `gameplay` runs the test mods in [`crate::bench`] instead of the catalogue.
    pub scenario: String,
    /// `gameplay` only: the loaded save may be changed, and a copy of it was made.
    pub throwaway_save: bool,
    /// `gameplay` only: the replaced file is one of the game's whole archives.
    pub replaced_archive: bool,
    /// `gameplay` only: times each check runs (default 3).
    pub repeat: Option<u32>,
    /// `gameplay` only: seconds to wait for a loaded save (default 600).
    pub world_ready_seconds: Option<u64>,
    /// Keep [`OVERLAY_STATE_RELATIVE_PATH`] up to date.
    pub watch_overlay: bool,
    /// Frame budgets.
    pub budgets: Budgets,
}

impl Plan {
    /// Parses a plan file's JSON text.
    pub fn parse(text: &str) -> Result<Self, String> {
        let plan: Self = serde_json::from_str(text).map_err(|e| format!("plan.json: {e}"))?;
        if plan.nonce.trim().is_empty() {
            return Err("plan.json: nonce is empty".to_owned());
        }
        Ok(plan)
    }

    /// The case IDs this plan runs, in catalogue order, minus exclusions. Unknown IDs
    /// are kept (they FAIL as unknown) so a typo in a plan is never silently dropped.
    #[must_use]
    pub fn selected(&self) -> Vec<String> {
        let excluded: BTreeSet<&str> = self.exclude.iter().map(String::as_str).collect();
        let mut out: Vec<String> = if self.cases.is_empty() {
            CATALOGUE.iter().map(|c| c.id.to_owned()).collect()
        } else {
            let wanted: BTreeSet<&str> = self.cases.iter().map(String::as_str).collect();
            let mut v: Vec<String> = CATALOGUE
                .iter()
                .filter(|c| wanted.contains(c.id))
                .map(|c| c.id.to_owned())
                .collect();
            v.extend(
                self.cases
                    .iter()
                    .filter(|id| case_def(id).is_none())
                    .cloned(),
            );
            v
        };
        out.retain(|id| !excluded.contains(id.as_str()));
        out
    }
}

/// `[selftest]` section of `_config/fablex.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfTestConfig {
    /// `selftest.enabled`.
    pub enabled: bool,
    /// `selftest.plan`, relative to `FableExtMods/` unless absolute.
    pub plan: String,
}

impl SelfTestConfig {
    /// Reads `[selftest]` from `<mods_dir>/_config/fablex.toml`; disabled when absent.
    #[must_use]
    pub fn load(mods_dir: &Path) -> Self {
        fs::read_to_string(mods_dir.join("_config").join("fablex.toml"))
            .map(|raw| Self::parse(&raw))
            .unwrap_or_else(|_| Self::disabled())
    }

    /// Parses `[selftest]` from TOML text.
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        let mut cfg = Self::disabled();
        let Ok(val) = toml::from_str::<toml::Value>(raw) else {
            return cfg;
        };
        if let Some(st) = val.get("selftest") {
            cfg.enabled = st
                .get("enabled")
                .and_then(toml::Value::as_bool)
                .unwrap_or(false);
            if let Some(p) = st.get("plan").and_then(toml::Value::as_str) {
                cfg.plan = p.to_owned();
            }
        }
        cfg
    }

    fn disabled() -> Self {
        Self {
            enabled: false,
            plan: DEFAULT_PLAN_PATH.to_owned(),
        }
    }
}

/// Facts the runtime hands the runner after Stage 0.
#[derive(Debug, Clone)]
pub struct BootFacts {
    /// Executable file name.
    pub exe: String,
    /// `true` when a build hash or Steam build ID was found.
    pub build_identified: bool,
    /// Short build label (hash prefix and Steam build) for the report.
    pub build_label: String,
    /// Mods disabled at boot, with their codes.
    pub disabled: BTreeMap<String, Vec<String>>,
    /// IDs of the mods that were discovered (enabled or not).
    pub discovered: BTreeSet<String>,
    /// Address library: `Some(build_info)` when a table loaded.
    pub addr_table: Option<JsonValue>,
    /// How [`STANDIN_OFFSET_ID`] resolved (`table`, `cache`, `scan`), or the error.
    pub addr_offset: Result<String, String>,
    /// How [`STANDIN_SIGNATURE_ID`] resolved, or the error.
    pub addr_signature: Result<String, String>,
    /// The same for [`STANDIN_DLL_OFFSET_ID`] and [`STANDIN_DLL_SIGNATURE_ID`]. `None` when
    /// the table has no ID in a DLL.
    pub addr_dll: Option<[Result<String, String>; 2]>,
    /// `true` when the table defines [`STANDIN_CALL_ID`].
    pub addr_call_id: bool,
    /// Value of `FABLEX_PROXY_BOOT` (which proxy path booted), if set.
    pub proxy_boot_path: Option<String>,
    /// Safety-gate codes from Stage 0 (warnings only: a blocking verdict stops boot).
    pub safety_codes: Vec<String>,
    /// The running program and its ID table, for the gameplay reports.
    pub build: crate::bench::BuildFacts,
}

impl Default for BootFacts {
    fn default() -> Self {
        Self {
            exe: String::new(),
            build_identified: false,
            build_label: String::new(),
            disabled: BTreeMap::new(),
            discovered: BTreeSet::new(),
            addr_table: None,
            addr_offset: Err("not resolved".to_owned()),
            addr_signature: Err("not resolved".to_owned()),
            addr_dll: None,
            addr_call_id: false,
            proxy_boot_path: None,
            safety_codes: Vec::new(),
            build: crate::bench::BuildFacts::default(),
        }
    }
}

/// Facts the runtime hands the runner every tick.
#[derive(Debug, Clone, Default)]
pub struct TickFacts {
    /// Frames ticked since Stage 1.
    pub frames_ticked: u64,
    /// Frames the Present hook has seen.
    pub frames_presented: u64,
    /// `dt` passed to this tick.
    pub dt_seconds: f32,
    /// What started Stage 1 (`present`, `tick`, `fallback-timer`, …).
    pub stage1_trigger: String,
    /// Status of the Lua test mod VM (`None` when not loaded).
    pub lua_mod_active: Option<bool>,
    /// `true` when the native test plugin is loaded.
    pub native_loaded: bool,
    /// Times `on_world_ready` fired.
    pub world_ready_count: u64,
    /// What fired the first world-ready (`hook:game.world_loaded`, `dev.…`, `notify`).
    pub world_ready_source: Option<String>,
    /// `true` when the `game.world_loaded` lifecycle hook is installed.
    pub world_hook_bound: bool,
    /// `true` when `dev.hot_reload` is on.
    pub hot_reload_enabled: bool,
    /// Lua test mod directory (for the hot-reload case).
    pub lua_mod_dir: Option<PathBuf>,
    /// `SELFTEST_REV` as seen inside the Lua VM.
    pub lua_rev: Option<i64>,
}

/// Something the runtime must do outside its lock, requested by the runner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Deferred {
    /// Run the co-save round trip against a scratch save file.
    CosaveRoundtrip {
        /// Scratch save path.
        save_path: PathBuf,
    },
}

#[derive(Debug, Clone)]
struct CaseState {
    def: Option<&'static CaseDef>,
    started: bool,
    settled: Option<Status>,
}

/// Result sink. The file sink flushes every line; tests use the memory sink.
enum Sink {
    File(File),
    Memory(Vec<String>),
}

impl Sink {
    fn write_line(&mut self, line: &str) {
        match self {
            Self::File(f) => {
                let _ = writeln!(f, "{line}");
                let _ = f.flush();
            }
            Self::Memory(v) => v.push(line.to_owned()),
        }
    }
}

/// The runner. Pure apart from the sink: the runtime feeds it facts and inbox events.
pub struct Runner {
    plan: Plan,
    order: Vec<String>,
    cases: BTreeMap<String, CaseState>,
    sink: Sink,
    started_at: Instant,
    last_heartbeat: Option<Instant>,
    live_since_frame: Option<u64>,
    world_since_frame: Option<u64>,
    dt_samples: Vec<f32>,
    hot_reload_written_at: Option<u64>,
    cosave_requested: bool,
    mods_dir: PathBuf,
    done: bool,
}

impl std::fmt::Debug for Runner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Runner")
            .field("nonce", &self.plan.nonce)
            .field("cases", &self.order.len())
            .field("done", &self.done)
            .finish_non_exhaustive()
    }
}

impl Runner {
    fn new(plan: Plan, sink: Sink, mods_dir: PathBuf) -> Self {
        let order = plan.selected();
        let cases = order
            .iter()
            .map(|id| {
                (
                    id.clone(),
                    CaseState {
                        def: case_def(id),
                        started: false,
                        settled: None,
                    },
                )
            })
            .collect();
        let mut runner = Self {
            plan,
            order,
            cases,
            sink,
            started_at: Instant::now(),
            last_heartbeat: None,
            live_since_frame: None,
            world_since_frame: None,
            dt_samples: Vec::new(),
            hot_reload_written_at: None,
            cosave_requested: false,
            mods_dir,
            done: false,
        };
        let line = json!({
            "type": "run_start",
            "nonce": runner.plan.nonce,
            "scenario": runner.plan.scenario,
            "cases": runner.order,
            "excluded": runner.plan.exclude,
            "runner_version": env!("CARGO_PKG_VERSION"),
        });
        runner.sink.write_line(&line.to_string());
        // Unknown case IDs fail at once, loudly.
        let unknown: Vec<String> = runner
            .order
            .iter()
            .filter(|id| case_def(id).is_none())
            .cloned()
            .collect();
        for id in unknown {
            runner.settle(&id, Status::Fail, "unknown case ID in plan", 0);
        }
        runner
    }

    /// Creates a runner writing to memory (tests).
    #[must_use]
    pub fn in_memory(plan: Plan) -> Self {
        Self::new(plan, Sink::Memory(Vec::new()), PathBuf::new())
    }

    /// Lines written so far (memory sink only).
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        match &self.sink {
            Sink::Memory(v) => v.clone(),
            Sink::File(_) => Vec::new(),
        }
    }

    /// `true` once every case settled and `done` was written.
    #[must_use]
    pub const fn is_done(&self) -> bool {
        self.done
    }

    /// Current status of a case (`None` while pending).
    #[must_use]
    pub fn status(&self, id: &str) -> Option<Status> {
        self.cases.get(id).and_then(|c| c.settled)
    }

    fn elapsed_ms(&self) -> u128 {
        self.started_at.elapsed().as_millis()
    }

    fn start(&mut self, id: &str, frame: u64) {
        let nonce = self.plan.nonce.clone();
        let t_ms = self.elapsed_ms();
        let Some(state) = self.cases.get_mut(id) else {
            return;
        };
        if state.started || state.settled.is_some() {
            return;
        }
        state.started = true;
        let line = json!({
            "type": "case", "nonce": nonce, "id": id, "status": Status::Started.as_str(),
            "frame": frame, "t_ms": t_ms,
        });
        self.sink.write_line(&line.to_string());
    }

    fn settle(&mut self, id: &str, status: Status, detail: &str, frame: u64) {
        self.start(id, frame);
        let nonce = self.plan.nonce.clone();
        let t_ms = self.elapsed_ms();
        let Some(state) = self.cases.get_mut(id) else {
            return;
        };
        if state.settled.is_some() {
            return;
        }
        state.settled = Some(status);
        let canary = state.def.is_some_and(|d| d.canary);
        let mut line = json!({
            "type": "case", "nonce": nonce, "id": id, "status": status.as_str(),
            "detail": truncate(detail, 300), "frame": frame, "t_ms": t_ms,
        });
        if canary {
            line["canary"] = JsonValue::Bool(true);
            line["expected"] = JsonValue::from("FAIL");
        }
        self.sink.write_line(&line.to_string());
    }

    fn pending(&self, gate: Gate) -> Vec<String> {
        self.order
            .iter()
            .filter(|id| {
                self.cases
                    .get(*id)
                    .is_some_and(|c| c.settled.is_none() && c.def.is_some_and(|d| d.gate == gate))
            })
            .cloned()
            .collect()
    }

    fn wants(&self, id: &str) -> bool {
        self.cases.get(id).is_some_and(|c| c.settled.is_none())
    }

    /// Stage 0 finished: settle the boot cases.
    pub fn on_boot(&mut self, facts: &BootFacts) {
        let f = 0;
        if self.wants("boot.stage0") {
            let detail = format!(
                "exe={}, proxy boot path={}",
                facts.exe,
                facts.proxy_boot_path.as_deref().unwrap_or("unknown")
            );
            self.settle("boot.stage0", Status::Pass, &detail, f);
        }
        if self.wants("boot.safety_armed") {
            let detail = if facts.safety_codes.is_empty() {
                "armed, no warnings".to_owned()
            } else {
                format!("armed with warnings {:?}", facts.safety_codes)
            };
            self.settle("boot.safety_armed", Status::Pass, &detail, f);
        }
        if self.wants("boot.build_identity") {
            let st = if facts.build_identified {
                Status::Pass
            } else {
                Status::Fail
            };
            self.settle("boot.build_identity", st, &facts.build_label, f);
        }
        if self.wants("boot.broken_mod_isolated") {
            let (st, detail) = if !facts.discovered.contains(BROKEN_MOD_ID) {
                (Status::Skip, "broken test mod not installed".to_owned())
            } else if !facts.disabled.contains_key(BROKEN_MOD_ID) {
                (Status::Fail, "broken mod was not disabled".to_owned())
            } else if facts.disabled.contains_key(LUA_MOD_ID) {
                (
                    Status::Fail,
                    "the healthy Lua test mod was disabled together with the broken one".to_owned(),
                )
            } else {
                (
                    Status::Pass,
                    format!("disabled with {}", facts.disabled[BROKEN_MOD_ID].join(",")),
                )
            };
            self.settle("boot.broken_mod_isolated", st, &detail, f);
        }
        if self.wants("addr.table_loaded") {
            match &facts.addr_table {
                Some(info) => {
                    let known = info
                        .get("known_build")
                        .and_then(JsonValue::as_bool)
                        .unwrap_or(false);
                    let resolved = info.get("ids_resolved").and_then(JsonValue::as_u64);
                    let failed = info.get("ids_failed").and_then(JsonValue::as_u64);
                    let detail =
                        format!("known_build={known}, resolved={resolved:?}, failed={failed:?}");
                    let st = if known { Status::Pass } else { Status::Fail };
                    self.settle("addr.table_loaded", st, &detail, f);
                }
                None => self.settle(
                    "addr.table_loaded",
                    Status::Skip,
                    "no local stand-in ID table installed",
                    f,
                ),
            }
        }
        let table_loaded = facts.addr_table.is_some();
        for (id, res, want) in [
            ("addr.resolve_offset", &facts.addr_offset, &["table"][..]),
            (
                "addr.resolve_signature",
                &facts.addr_signature,
                &["scan", "cache"][..],
            ),
        ] {
            if !self.wants(id) {
                continue;
            }
            let (st, detail) = match res {
                _ if !table_loaded => (Status::Skip, "no ID table".to_owned()),
                Ok(src) if want.contains(&src.as_str()) => (Status::Pass, format!("source={src}")),
                Ok(src) => (
                    Status::Fail,
                    format!("resolved from {src}, expected {want:?}"),
                ),
                Err(e) => (Status::Fail, e.clone()),
            };
            self.settle(id, st, &detail, f);
        }
        for (i, id, want) in [
            (0, "addr.dll_offset", &["table"][..]),
            (1, "addr.dll_signature", &["scan", "cache"][..]),
        ] {
            if !self.wants(id) {
                continue;
            }
            let (st, detail) = match &facts.addr_dll {
                None => (
                    Status::Skip,
                    "the stand-in table has no ID in a DLL of the game".to_owned(),
                ),
                Some(res) => match &res[i] {
                    Ok(src) if want.contains(&src.as_str()) => {
                        (Status::Pass, format!("source={src}"))
                    }
                    Ok(src) => (
                        Status::Fail,
                        format!("resolved from {src}, expected {want:?}"),
                    ),
                    Err(e) => (Status::Fail, e.clone()),
                },
            };
            self.settle(id, st, &detail, f);
        }
        if self.wants("addr.missing_id_disables_mod") {
            let (st, detail) = if !facts.discovered.contains(NEEDS_ID_MOD_ID) {
                (Status::Skip, "test mod not installed".to_owned())
            } else {
                match facts.disabled.get(NEEDS_ID_MOD_ID) {
                    Some(codes) if codes.iter().any(|c| c == "FX-E304") => {
                        (Status::Pass, "disabled with FX-E304".to_owned())
                    }
                    Some(codes) => (
                        Status::Fail,
                        format!("disabled with {codes:?}, not FX-E304"),
                    ),
                    None => (Status::Fail, "mod was not disabled".to_owned()),
                }
            };
            self.settle("addr.missing_id_disables_mod", st, &detail, f);
        }
        if self.wants("lua.addr") {
            // The mod that reports it requires the stand-in ID, so without a local
            // table it is (correctly) disabled and never reports.
            if !table_loaded {
                self.settle("lua.addr", Status::Skip, "no local stand-in ID table", f);
            } else if let Some(codes) = facts.disabled.get(LUA_ADDR_MOD_ID) {
                let detail = format!("{LUA_ADDR_MOD_ID} disabled with {codes:?}");
                self.settle("lua.addr", Status::Fail, &detail, f);
            }
        }
        for case in ["lua.addr_call", "lua.hook_threads"] {
            if !self.wants(case) {
                continue;
            }
            // Same as `lua.addr`, but the table itself may not have the ID.
            if !table_loaded {
                self.settle(case, Status::Skip, "no local stand-in ID table", f);
            } else if !facts.addr_call_id {
                let detail = "no function in this EXE is known to be harmless to call";
                self.settle(case, Status::Skip, detail, f);
            } else if let Some(codes) = facts.disabled.get(LUA_CALL_MOD_ID) {
                let detail = format!("{LUA_CALL_MOD_ID} disabled with {codes:?}");
                self.settle(case, Status::Fail, &detail, f);
            }
        }
        if self.wants("canary.runtime") {
            self.settle(
                "canary.runtime",
                Status::Fail,
                "deliberate canary failure",
                f,
            );
        }
    }

    /// An event from the Lua mod or native plugin.
    pub fn on_report(&mut self, id: &str, status: &str, detail: &str, frame: u64) {
        let Some(def) = case_def(id) else {
            return;
        };
        if def.source == Source::Runtime || !self.wants(id) {
            return;
        }
        match Status::parse(status) {
            Some(st) => self.settle(id, st, detail, frame),
            None => self.settle(id, Status::Fail, &format!("bad status '{status}'"), frame),
        }
    }

    /// A result the runtime measured itself (console cases). Ignored unless the case is a
    /// runtime case this plan still waits for.
    pub fn on_runtime_result(&mut self, id: &str, status: Status, detail: &str, frame: u64) {
        if case_def(id).is_some_and(|d| d.source == Source::Runtime) && self.wants(id) {
            self.settle(id, status, detail, frame);
        }
    }

    /// `true` while this plan still waits for `id`.
    #[must_use]
    pub fn waits_for(&self, id: &str) -> bool {
        self.wants(id)
    }

    /// `true` once `id` is the only live case without a result and no world case is running.
    #[must_use]
    pub fn ready_for_last(&self, id: &str) -> bool {
        self.live_since_frame.is_some()
            && self.pending(Gate::Live).iter().map(String::as_str).eq([id])
            && (self.world_since_frame.is_none() || self.pending(Gate::World).is_empty())
    }

    /// Frames after the first one by which the last live case must have a result.
    fn last_case_deadline(&self) -> u64 {
        let b = &self.plan.budgets;
        b.live_frames + b.world_ready_frames + b.world_case_frames + 1000
    }

    /// Marks a runtime case as running (so a crash names it).
    pub fn mark_started(&mut self, id: &str, frame: u64) {
        if self.wants(id) {
            self.start(id, frame);
        }
    }

    /// One runtime tick. Returns work the runtime must do outside its lock.
    pub fn on_tick(&mut self, facts: &TickFacts) -> Vec<Deferred> {
        let mut deferred = Vec::new();
        let frame = facts.frames_ticked;

        // Heartbeat about once a second, from the tick, so a hung render thread shows. It goes
        // on after the last case: the script may still watch the game with a save loaded.
        let now = Instant::now();
        if self
            .last_heartbeat
            .is_none_or(|t| now.duration_since(t).as_millis() >= 1000)
        {
            self.last_heartbeat = Some(now);
            let line = json!({
                "type": "heartbeat", "nonce": self.plan.nonce, "frame": frame,
                "presented": facts.frames_presented, "t_ms": self.elapsed_ms(),
            });
            self.sink.write_line(&line.to_string());
        }

        if self.done {
            return deferred;
        }
        let live_since = *self.live_since_frame.get_or_insert(frame);
        let since_live = frame.saturating_sub(live_since);
        let budgets = self.plan.budgets;

        // Cases are marked "started" only when the runner begins work on them, so the
        // last started case without a result names what was running if the game dies.
        if self.wants("frame.stage1_from_present") {
            let st = if facts.stage1_trigger == "present" {
                Status::Pass
            } else {
                Status::Fail
            };
            let detail = format!("trigger={}", facts.stage1_trigger);
            self.settle("frame.stage1_from_present", st, &detail, frame);
        }
        if facts.dt_seconds.is_finite() && self.dt_samples.len() < 100_000 {
            self.dt_samples.push(facts.dt_seconds);
        }
        if since_live >= budgets.tick_sample_frames {
            if self.wants("frame.ticking") {
                let st = if facts.frames_presented > 0 {
                    Status::Pass
                } else {
                    Status::Fail
                };
                let detail = format!(
                    "{} ticks, {} presents",
                    facts.frames_ticked, facts.frames_presented
                );
                self.settle("frame.ticking", st, &detail, frame);
            }
            if self.wants("frame.dt_sane") {
                let n = self.dt_samples.len().max(1) as f32;
                let mean = self.dt_samples.iter().sum::<f32>() / n;
                let max = self.dt_samples.iter().copied().fold(0.0_f32, f32::max);
                let st = if mean > 0.0001 && mean < 0.25 {
                    Status::Pass
                } else {
                    Status::Fail
                };
                let detail = format!("mean_dt={mean:.4}s, max_dt={max:.3}s");
                self.settle("frame.dt_sane", st, &detail, frame);
            }
        }
        if self.wants("mods.lua_active") {
            match facts.lua_mod_active {
                Some(true) => self.settle("mods.lua_active", Status::Pass, "active", frame),
                Some(false) => self.settle("mods.lua_active", Status::Fail, "quarantined", frame),
                None => self.settle("mods.lua_active", Status::Fail, "not loaded", frame),
            }
        }
        if self.wants("mods.native_loaded") {
            let st = if facts.native_loaded {
                Status::Pass
            } else {
                Status::Fail
            };
            self.settle("mods.native_loaded", st, "", frame);
        }
        self.tick_hot_reload(facts, frame);

        // World gate.
        if facts.world_ready_count > 0 && self.world_since_frame.is_none() {
            self.world_since_frame = Some(frame);
            if self.wants("world.ready") {
                let detail = format!("after {since_live} frames");
                self.settle("world.ready", Status::Pass, &detail, frame);
            }
            if self.wants("world.hook") {
                let source = facts.world_ready_source.as_deref().unwrap_or("unknown");
                let (st, detail) = if source.starts_with("hook:") {
                    (Status::Pass, format!("source {source}"))
                } else if facts.world_hook_bound {
                    (
                        Status::Fail,
                        format!("hook bound but world ready came from {source} first"),
                    )
                } else {
                    (
                        Status::Skip,
                        format!("no game.world_loaded ID for this build (source {source})"),
                    )
                };
                self.settle("world.hook", st, &detail, frame);
            }
        }
        if let Some(world_at) = self.world_since_frame {
            if self.wants("cosave.disk_roundtrip") && !self.cosave_requested {
                self.cosave_requested = true;
                self.start("cosave.disk_roundtrip", frame);
                let save_path = self
                    .mods_dir
                    .join("_runtime")
                    .join("selftest")
                    .join("selftest_save.sav");
                deferred.push(Deferred::CosaveRoundtrip { save_path });
            }
            if frame.saturating_sub(world_at) >= budgets.world_case_frames {
                for id in self.pending(Gate::World) {
                    self.settle(&id, Status::Fail, "timed out waiting for a result", frame);
                }
            }
        } else if since_live >= budgets.world_ready_frames {
            for id in self.pending(Gate::World) {
                self.settle(&id, Status::Skip, "world not loaded", frame);
            }
        }

        if since_live >= budgets.live_frames {
            for id in self.pending(Gate::Live) {
                // Starts only after the others, so it gets its own time.
                if id == crate::frame_cost::CASE && since_live < self.last_case_deadline() {
                    continue;
                }
                let reason = match case_def(&id).map(|d| d.source) {
                    Some(Source::Lua) if facts.lua_mod_active.is_none() => {
                        "Lua test mod not loaded"
                    }
                    Some(Source::Native) if !facts.native_loaded => "native test plugin not loaded",
                    _ => "timed out waiting for a result",
                };
                self.settle(&id, Status::Fail, reason, frame);
            }
        }

        self.maybe_finish(frame);
        deferred
    }

    fn tick_hot_reload(&mut self, facts: &TickFacts, frame: u64) {
        if !self.wants("hotreload.lua") {
            return;
        }
        if !facts.hot_reload_enabled {
            self.settle(
                "hotreload.lua",
                Status::Skip,
                "dev.hot_reload is off",
                frame,
            );
            return;
        }
        let Some(dir) = facts.lua_mod_dir.as_ref() else {
            self.settle(
                "hotreload.lua",
                Status::Fail,
                "Lua test mod not loaded",
                frame,
            );
            return;
        };
        match self.hot_reload_written_at {
            None => {
                // Give the watcher a moment to take its baseline first.
                if facts.frames_ticked < 120 {
                    return;
                }
                let path = dir.join("scripts").join("main.lua");
                let result = fs::read_to_string(&path).and_then(|text| {
                    if text.contains(HOT_RELOAD_MARKER_V1) {
                        fs::write(
                            &path,
                            text.replace(HOT_RELOAD_MARKER_V1, HOT_RELOAD_MARKER_V2),
                        )
                    } else {
                        Err(std::io::Error::other("marker line not found"))
                    }
                });
                match result {
                    Ok(()) => {
                        self.start("hotreload.lua", frame);
                        self.hot_reload_written_at = Some(frame);
                    }
                    Err(e) => {
                        let detail = format!("could not edit main.lua: {e}");
                        self.settle("hotreload.lua", Status::Fail, &detail, frame);
                    }
                }
            }
            Some(at) => {
                if facts.lua_rev == Some(2) {
                    let detail = format!("reloaded after {} frames", frame - at);
                    self.settle("hotreload.lua", Status::Pass, &detail, frame);
                } else if frame - at >= self.plan.budgets.hot_reload_frames {
                    let detail = format!("SELFTEST_REV still {:?}", facts.lua_rev);
                    self.settle("hotreload.lua", Status::Fail, &detail, frame);
                }
            }
        }
    }

    /// `true` while `domains.contract` waits for the runtime to run the suite.
    #[must_use]
    pub fn wants_contract(&self) -> bool {
        self.world_since_frame.is_some() && self.wants("domains.contract")
    }

    /// Results of the engine contract suite (run by the runtime against its bridge).
    pub fn on_contract(&mut self, results: &[fablex_bridge_api::contract::CaseResult], frame: u64) {
        use fablex_bridge_api::contract::{tally, Verdict};
        let (pass, fail, skip) = tally(results);
        let failed: Vec<String> = results
            .iter()
            .filter(|r| r.verdict == Verdict::Fail)
            .map(|r| format!("{}: {}", r.id, r.detail))
            .collect();
        let skip_reasons: BTreeSet<&str> = results
            .iter()
            .filter(|r| r.verdict == Verdict::Skip)
            .map(|r| r.detail.as_str())
            .collect();
        let detail = format!(
            "{pass} pass, {fail} fail, {skip} skip{}{}",
            if failed.is_empty() {
                String::new()
            } else {
                format!("; failed: {}", failed.join("; "))
            },
            if skip_reasons.is_empty() {
                String::new()
            } else {
                format!(
                    "; skipped: {}",
                    skip_reasons.into_iter().collect::<Vec<_>>().join("; ")
                )
            }
        );
        let status = if fail > 0 {
            Status::Fail
        } else if pass == 0 {
            Status::Skip
        } else {
            Status::Pass
        };
        self.settle("domains.contract", status, &detail, frame);
    }

    /// Result of the deferred co-save round trip.
    pub fn on_cosave_result(&mut self, result: Result<String, String>, frame: u64) {
        match result {
            Ok(detail) => self.settle("cosave.disk_roundtrip", Status::Pass, &detail, frame),
            Err(e) => self.settle("cosave.disk_roundtrip", Status::Fail, &e, frame),
        }
    }

    fn maybe_finish(&mut self, frame: u64) {
        if self.done || self.cases.values().any(|c| c.settled.is_none()) {
            return;
        }
        self.done = true;
        let mut counts: BTreeMap<&str, u64> = BTreeMap::new();
        for c in self.cases.values() {
            if let Some(st) = c.settled {
                *counts.entry(st.as_str()).or_default() += 1;
            }
        }
        let line = json!({
            "type": "done", "nonce": self.plan.nonce, "frame": frame,
            "t_ms": self.elapsed_ms(), "counts": counts,
        });
        self.sink.write_line(&line.to_string());
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

// ---------------------------------------------------------------------------------------
// Process-global runner used by the runtime.
// ---------------------------------------------------------------------------------------

type Inbox = Arc<Mutex<Vec<(String, String, String)>>>;

struct Global {
    runner: Runner,
    inbox: Inbox,
}

fn global() -> MutexGuard<'static, Option<Global>> {
    static CELL: OnceLock<Mutex<Option<Global>>> = OnceLock::new();
    CELL.get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Starts the runner if `[selftest] enabled = true`. Called at the end of Stage 0.
///
/// Returns a log message when the self-test is on (or failed to start).
pub fn start(mods_dir: &Path, facts: &BootFacts) -> Option<String> {
    let cfg = SelfTestConfig::load(mods_dir);
    if !cfg.enabled {
        return None;
    }
    let plan_path = if Path::new(&cfg.plan).is_absolute() {
        PathBuf::from(&cfg.plan)
    } else {
        mods_dir.join(&cfg.plan)
    };
    let plan = match fs::read_to_string(&plan_path)
        .map_err(|e| format!("{}: {e}", plan_path.display()))
        .and_then(|t| Plan::parse(&t))
    {
        Ok(p) => p,
        Err(e) => return Some(format!("self-test enabled but the plan is unusable: {e}")),
    };
    let results = mods_dir.join(RESULTS_RELATIVE_PATH);
    if let Some(parent) = results.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if plan.scenario == crate::bench::SCENARIO {
        return Some(start_gameplay(mods_dir, &results, plan, facts));
    }
    let file = match OpenOptions::new().create(true).append(true).open(&results) {
        Ok(f) => f,
        Err(e) => return Some(format!("self-test results file unwritable: {e}")),
    };
    if plan.watch_overlay {
        WATCH_OVERLAY.store(true, Ordering::Release);
        forzatech_bridge::overlay_seen::watch();
    }
    let mut runner = Runner::new(plan, Sink::File(file), mods_dir.to_path_buf());
    runner.on_boot(facts);
    let msg = format!(
        "self-test running: {} cases, nonce {}",
        runner.order.len(),
        runner.plan.nonce
    );
    *global() = Some(Global {
        runner,
        inbox: Arc::new(Mutex::new(Vec::new())),
    });
    Some(msg)
}

fn start_gameplay(mods_dir: &Path, results: &Path, plan: Plan, facts: &BootFacts) -> String {
    let defaults = crate::bench::Options::default();
    let nonce = plan.nonce.clone();
    let options = crate::bench::Options {
        nonce: plan.nonce,
        only: plan.cases,
        exclude: plan.exclude,
        throwaway_save: plan.throwaway_save,
        replaced_archive: plan.replaced_archive,
        repeat: plan.repeat.unwrap_or(defaults.repeat),
        world_ready_seconds: plan
            .world_ready_seconds
            .unwrap_or(defaults.world_ready_seconds),
    };
    match crate::bench::start(mods_dir, results, options, facts.build.clone()) {
        Ok(count) => format!("gameplay tests running: {count} checks, nonce {nonce}"),
        Err(e) => format!("gameplay tests enabled but unusable: {e}"),
    }
}

static WATCH_OVERLAY: AtomicBool = AtomicBool::new(false);

/// `true` when the plan asks for [`OVERLAY_STATE_RELATIVE_PATH`].
#[must_use]
pub fn watches_overlay() -> bool {
    WATCH_OVERLAY.load(Ordering::Acquire)
}

/// Writes [`OVERLAY_STATE_RELATIVE_PATH`] about ten times a second.
pub fn write_overlay_state(
    mods_dir: &Path,
    frame: u64,
    open_windows: &[String],
    input: forzatech_bridge::OverlayInputStatus,
) {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if last.is_some_and(|t| t.elapsed().as_millis() < 100) {
        return;
    }
    *last = Some(Instant::now());
    let seen = forzatech_bridge::overlay_seen::seen();
    let console = crate::console_window::typed_state();
    let echo = crate::console_window::snapshot_text()
        .iter()
        .rev()
        .find_map(|l| l.strip_prefix("> ").map(str::to_owned));
    let state = json!({
        "frame": frame,
        "attached": input.window_attached,
        "open": open_windows,
        "keyboard_taken": input.capture.keyboard,
        "mouse_taken": input.capture.mouse,
        "keys_to_game": input.keys_to_game,
        "mouse_to_game": input.mouse_to_game,
        "drawn": seen.frames,
        "windows_drawn": seen.windows,
        "width": seen.viewport[0],
        "height": seen.viewport[1],
        "hdr": seen.hdr,
        "cut_off": seen.cut_off,
        "notices": seen.notices,
        "console_input": console.input,
        "console_at_bottom": console.at_bottom,
        "console_last_line": echo,
    });
    // The script reads this file at any moment: replace it whole.
    let path = mods_dir.join(OVERLAY_STATE_RELATIVE_PATH);
    let next = path.with_extension("next");
    let _ = fs::write(&next, state.to_string()).and_then(|()| fs::rename(&next, &path));
}

/// `true` while a self-test run is active.
#[must_use]
pub fn is_active() -> bool {
    global().is_some()
}

/// Subscribes the runner to [`RESULT_TOPIC`]. Called in Stage 1 before any mod loads.
pub fn attach_event_bus(bus: &fablex_script::EventBus) {
    crate::bench::attach_event_bus(bus);
    let Some(inbox) = global().as_ref().map(|g| Arc::clone(&g.inbox)) else {
        return;
    };
    let handler: fablex_script::EventHandlerFn = Arc::new(move |_topic, payload| {
        let field = |k: &str| {
            payload
                .get(k)
                .and_then(JsonValue::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        // Lua and native code run on the tick thread, which may already hold the
        // runner; queue and drain on the next tick instead of locking it here.
        inbox.lock().unwrap_or_else(|e| e.into_inner()).push((
            field("id"),
            field("status"),
            field("detail"),
        ));
    });
    let _ = bus.subscribe(RUNNER_MOD_ID, RESULT_TOPIC, handler);
}

/// Feeds one tick to the runner. Returns deferred work for the runtime.
pub fn tick(facts: &TickFacts) -> Vec<Deferred> {
    let mut guard = global();
    let Some(g) = guard.as_mut() else {
        return Vec::new();
    };
    let reports: Vec<_> = std::mem::take(&mut *g.inbox.lock().unwrap_or_else(|e| e.into_inner()));
    for (id, status, detail) in reports {
        g.runner
            .on_report(&id, &status, &detail, facts.frames_ticked);
    }
    g.runner.on_tick(facts)
}

/// `true` when the runner wants the engine contract suite run now.
#[must_use]
pub fn wants_contract() -> bool {
    global().as_ref().is_some_and(|g| g.runner.wants_contract())
}

/// Records the engine contract suite results.
pub fn contract_result(results: &[fablex_bridge_api::contract::CaseResult], frame: u64) {
    if let Some(g) = global().as_mut() {
        g.runner.on_contract(results, frame);
    }
}

/// Records the co-save round trip result.
pub fn cosave_result(result: Result<String, String>, frame: u64) {
    if let Some(g) = global().as_mut() {
        g.runner.on_cosave_result(result, frame);
    }
}

/// `true` while the active run still waits for case `id`.
#[must_use]
pub fn waits_for(id: &str) -> bool {
    global().as_ref().is_some_and(|g| g.runner.waits_for(id))
}

/// `true` when every live case except `id` has its result.
#[must_use]
pub fn ready_for_last(id: &str) -> bool {
    global()
        .as_ref()
        .is_some_and(|g| g.runner.ready_for_last(id))
}

/// Marks a runtime-measured case as started.
pub fn mark_started(id: &str, frame: u64) {
    if let Some(g) = global().as_mut() {
        g.runner.mark_started(id, frame);
    }
}

/// Records a runtime-measured case result.
pub fn runtime_result(id: &str, status: Status, detail: &str, frame: u64) {
    if let Some(g) = global().as_mut() {
        g.runner.on_runtime_result(id, status, detail, frame);
    }
}

/// Stops the runner (runtime shutdown).
pub fn stop() {
    crate::bench::stop();
    crate::frame_cost::reset();
    *global() = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(cases: &[&str]) -> Plan {
        Plan {
            nonce: "n1".into(),
            cases: cases.iter().map(|s| (*s).to_owned()).collect(),
            budgets: Budgets {
                live_frames: 50,
                world_ready_frames: 40,
                world_case_frames: 20,
                hot_reload_frames: 10,
                tick_sample_frames: 5,
            },
            ..Plan::default()
        }
    }

    fn parse_lines(r: &Runner) -> Vec<JsonValue> {
        r.lines()
            .iter()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn plan_requires_nonce_and_keeps_unknown_ids() {
        assert!(Plan::parse(r#"{"cases":[]}"#).is_err());
        let p = Plan::parse(
            r#"{"nonce":"x","cases":["boot.stage0","nope.case"],"exclude":["boot.stage0"]}"#,
        )
        .unwrap();
        assert_eq!(p.selected(), vec!["nope.case".to_owned()]);
        let all = Plan::parse(r#"{"nonce":"x"}"#).unwrap().selected();
        assert_eq!(all.len(), CATALOGUE.len());
    }

    #[test]
    fn unknown_case_fails_immediately() {
        let r = Runner::in_memory(plan(&["bogus.case"]));
        assert_eq!(r.status("bogus.case"), Some(Status::Fail));
    }

    #[test]
    fn config_is_off_unless_enabled() {
        assert!(!SelfTestConfig::parse("").enabled);
        let c = SelfTestConfig::parse("[selftest]\nenabled = true\nplan = \"p.json\"\n");
        assert!(c.enabled);
        assert_eq!(c.plan, "p.json");
    }

    #[test]
    fn lua_call_skips_without_the_id_and_fails_when_its_mod_is_disabled() {
        let status = |case: &str, addr_call_id: bool, disabled: bool| {
            let mut r = Runner::in_memory(plan(&[case]));
            let mut facts = BootFacts {
                addr_table: Some(json!({"known_build": true})),
                addr_call_id,
                ..BootFacts::default()
            };
            if disabled {
                facts
                    .disabled
                    .insert(LUA_CALL_MOD_ID.into(), vec!["FX-E304".into()]);
            }
            r.on_boot(&facts);
            r.status(case)
        };
        for case in ["lua.addr_call", "lua.hook_threads"] {
            assert_eq!(status(case, false, true), Some(Status::Skip));
            assert_eq!(status(case, true, true), Some(Status::Fail));
            // The mod is running: what it does decides.
            assert!(!matches!(
                status(case, true, false),
                Some(Status::Pass | Status::Fail | Status::Skip)
            ));
        }
    }

    #[test]
    fn dll_cases_skip_without_a_dll_id_and_name_a_wrong_source() {
        let ids = ["addr.dll_offset", "addr.dll_signature"];
        let run = |addr_dll| {
            let mut r = Runner::in_memory(plan(&ids));
            r.on_boot(&BootFacts {
                addr_table: Some(json!({"known_build": true})),
                addr_dll,
                ..Default::default()
            });
            ids.map(|id| r.status(id))
        };
        assert_eq!(run(None), [Some(Status::Skip); 2]);
        let ok = |s: &str| Ok(s.to_owned());
        assert_eq!(
            run(Some([ok("table"), ok("scan")])),
            [Some(Status::Pass); 2]
        );
        let bad = run(Some([ok("scan"), Err("not loaded".to_owned())]));
        assert_eq!(bad, [Some(Status::Fail); 2]);
    }

    #[test]
    fn heartbeats_go_on_after_the_last_case() {
        let mut r = Runner::in_memory(plan(&["canary.runtime"]));
        r.on_boot(&BootFacts::default());
        r.on_tick(&TickFacts::default());
        assert!(r.is_done());
        r.last_heartbeat = None;
        r.on_tick(&TickFacts::default());
        assert_eq!(parse_lines(&r).last().unwrap()["type"], "heartbeat");
    }

    #[test]
    fn boot_cases_and_canary() {
        let mut r = Runner::in_memory(plan(&[
            "boot.stage0",
            "boot.broken_mod_isolated",
            "addr.missing_id_disables_mod",
            "addr.resolve_offset",
            "canary.runtime",
        ]));
        let mut facts = BootFacts {
            exe: "Game.exe".into(),
            addr_table: Some(json!({"known_build": true})),
            addr_offset: Ok("table".into()),
            addr_signature: Err("x".into()),
            ..BootFacts::default()
        };
        facts.discovered.insert(BROKEN_MOD_ID.into());
        facts.discovered.insert(NEEDS_ID_MOD_ID.into());
        facts.discovered.insert(LUA_MOD_ID.into());
        facts
            .disabled
            .insert(BROKEN_MOD_ID.into(), vec!["FX-E101".into()]);
        facts
            .disabled
            .insert(NEEDS_ID_MOD_ID.into(), vec!["FX-E304".into()]);
        r.on_boot(&facts);
        assert_eq!(r.status("boot.stage0"), Some(Status::Pass));
        assert_eq!(r.status("boot.broken_mod_isolated"), Some(Status::Pass));
        assert_eq!(r.status("addr.missing_id_disables_mod"), Some(Status::Pass));
        assert_eq!(r.status("addr.resolve_offset"), Some(Status::Pass));
        assert_eq!(r.status("canary.runtime"), Some(Status::Fail));
        let lines = parse_lines(&r);
        assert_eq!(lines[0]["type"], "run_start");
        let canary = lines
            .iter()
            .find(|l| l["id"] == "canary.runtime" && l["status"] == "FAIL")
            .unwrap();
        assert_eq!(canary["expected"], "FAIL");
        // Every settled case was announced as started first.
        for id in ["boot.stage0", "canary.runtime"] {
            let started = lines
                .iter()
                .position(|l| l["id"] == id && l["status"] == "started")
                .unwrap();
            let settled = lines
                .iter()
                .position(|l| l["id"] == id && l["status"] != "started")
                .unwrap();
            assert!(started < settled);
        }
    }

    #[test]
    fn reports_settle_lua_cases_once_and_ignore_runtime_ids() {
        let mut r = Runner::in_memory(plan(&["lua.events", "boot.stage0"]));
        r.on_report("lua.events", "PASS", "ok", 3);
        r.on_report("lua.events", "FAIL", "late duplicate", 4);
        r.on_report("boot.stage0", "PASS", "spoofed", 4);
        assert_eq!(r.status("lua.events"), Some(Status::Pass));
        assert_eq!(r.status("boot.stage0"), None);
    }

    #[test]
    fn live_cases_time_out_and_world_cases_skip_without_world() {
        let mut r = Runner::in_memory(plan(&["lua.tick", "world.ready", "frame.ticking"]));
        for frame in 1..=60 {
            let _ = r.on_tick(&TickFacts {
                frames_ticked: frame,
                frames_presented: frame,
                dt_seconds: 1.0 / 60.0,
                stage1_trigger: "present".into(),
                lua_mod_active: Some(true),
                ..TickFacts::default()
            });
        }
        assert_eq!(r.status("frame.ticking"), Some(Status::Pass));
        assert_eq!(r.status("world.ready"), Some(Status::Skip));
        assert_eq!(r.status("lua.tick"), Some(Status::Fail));
        assert!(r.is_done());
        let last = parse_lines(&r).pop().unwrap();
        assert_eq!(last["type"], "done");
    }

    #[test]
    fn world_ready_requests_cosave_roundtrip_and_skips_contract() {
        let mut r = Runner::in_memory(plan(&[
            "world.ready",
            "cosave.disk_roundtrip",
            "domains.contract",
        ]));
        let mut deferred = Vec::new();
        for frame in 1..=3 {
            deferred.extend(r.on_tick(&TickFacts {
                frames_ticked: frame,
                world_ready_count: u64::from(frame >= 2),
                stage1_trigger: "present".into(),
                ..TickFacts::default()
            }));
        }
        assert_eq!(deferred.len(), 1);
        assert_eq!(r.status("world.ready"), Some(Status::Pass));
        assert!(r.wants_contract());
        let skipped = vec![fablex_bridge_api::contract::CaseResult {
            id: "gameplay.health_roundtrip".into(),
            verdict: fablex_bridge_api::contract::Verdict::Skip,
            backing: fablex_bridge_api::contract::Backing::Native,
            detail: "gameplay functions are not mapped on this build".into(),
        }];
        r.on_contract(&skipped, 3);
        assert_eq!(r.status("domains.contract"), Some(Status::Skip));
        r.on_cosave_result(Ok("ok".into()), 4);
        assert_eq!(r.status("cosave.disk_roundtrip"), Some(Status::Pass));
    }

    #[test]
    fn world_hook_case_reflects_the_world_ready_source() {
        let run = |source: &str, bound: bool| {
            let mut r = Runner::in_memory(plan(&["world.ready", "world.hook"]));
            let _ = r.on_tick(&TickFacts {
                frames_ticked: 1,
                world_ready_count: 1,
                world_ready_source: Some(source.into()),
                world_hook_bound: bound,
                stage1_trigger: "present".into(),
                ..TickFacts::default()
            });
            r.status("world.hook")
        };
        assert_eq!(run("hook:game.world_loaded", true), Some(Status::Pass));
        assert_eq!(
            run("dev.world_ready_after_frames", true),
            Some(Status::Fail)
        );
        assert_eq!(
            run("dev.world_ready_after_frames", false),
            Some(Status::Skip)
        );
    }

    #[test]
    fn fallback_stage1_fails_present_case() {
        let mut r = Runner::in_memory(plan(&["frame.stage1_from_present"]));
        let _ = r.on_tick(&TickFacts {
            frames_ticked: 1,
            stage1_trigger: "fallback-timer".into(),
            ..TickFacts::default()
        });
        assert_eq!(r.status("frame.stage1_from_present"), Some(Status::Fail));
    }

    #[test]
    fn hot_reload_rewrites_marker_and_waits_for_new_rev() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_dir = tmp.path().join("m");
        fs::create_dir_all(mod_dir.join("scripts")).unwrap();
        fs::write(
            mod_dir.join("scripts/main.lua"),
            format!("{HOT_RELOAD_MARKER_V1}\n"),
        )
        .unwrap();
        let mut p = plan(&["hotreload.lua"]);
        p.budgets.live_frames = 1000;
        let mut r = Runner::in_memory(p);
        let mut facts = TickFacts {
            hot_reload_enabled: true,
            lua_mod_dir: Some(mod_dir.clone()),
            lua_rev: Some(1),
            stage1_trigger: "present".into(),
            ..TickFacts::default()
        };
        for frame in 1..=121 {
            facts.frames_ticked = frame;
            let _ = r.on_tick(&facts);
        }
        let text = fs::read_to_string(mod_dir.join("scripts/main.lua")).unwrap();
        assert!(text.contains(HOT_RELOAD_MARKER_V2));
        facts.frames_ticked = 125;
        facts.lua_rev = Some(2);
        let _ = r.on_tick(&facts);
        assert_eq!(r.status("hotreload.lua"), Some(Status::Pass));
    }

    #[test]
    fn catalogue_ids_are_unique_and_canaries_exist_per_layer() {
        let ids: BTreeSet<&str> = CATALOGUE.iter().map(|c| c.id).collect();
        assert_eq!(ids.len(), CATALOGUE.len());
        for layer in [Source::Runtime, Source::Lua, Source::Native] {
            assert!(CATALOGUE.iter().any(|c| c.canary && c.source == layer));
        }
    }
}
