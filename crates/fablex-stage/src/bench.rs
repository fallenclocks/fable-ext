//! Gameplay test runner: the self-test's `gameplay` scenario.
//!
//! The [self-test runner](crate::selftest) proves that FableExt itself works inside a game.
//! This one proves that what FableExt knows *about* the game still works: that health reads
//! as health, that gold goes up by one, that a replaced file reaches the game. It runs small
//! test mods (`tests/bench-mods/`) one check at a time and writes the same results file, so
//! the orchestrator's timeouts, crash handling and reports apply unchanged.
//!
//! The checks are listed in a [`Catalogue`]. The runner, not the mod, decides whether a
//! check can run: a missing gameplay function makes it `NOT_MAPPED` (never a pass), a check
//! that changes the save is skipped unless the tester gave a throwaway save, and a check
//! that needs a person is `MANUAL`.
//!
//! A game is not deterministic, so nothing here depends on exact values or fixed waits:
//! checks compare against what they read first, each runs several times, and mixed results
//! are `UNSTABLE`, which is not a pass either.
//!
//! At the end it writes two files next to the results:
//!
//! * [`REPORT_FILE`], every check with its status, for `fablex bench compare`;
//! * [`CANARY_FILE`], the four checks `fablex addrlib verify-release` asks for. Its `origin`
//!   is `live` only inside the real game (see [`BuildFacts::origin`]).
//!
//! Neither holds game data: check names, statuses, counts and our own IDs only.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use fablex_bridge_api::GameplayOp;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as JsonValue};

/// `scenario` in the plan file that selects this runner.
pub const SCENARIO: &str = "gameplay";
/// Catalogue path relative to `FableExtMods/`.
pub const CATALOGUE_PATH: &str = "_selftest/bench-catalogue.toml";
/// Topic the runner asks a test mod to run a check on: `{"id": "…", "attempt": 1}`.
pub const RUN_TOPIC: &str = "fablex.bench.run";
/// Topic a test mod answers on: `{"id", "attempt", "status": "PASS"|"FAIL"|"SKIP", "detail"}`.
pub const RESULT_TOPIC: &str = "fablex.bench.result";
/// Report file name, next to the results file.
pub const REPORT_FILE: &str = "bench-report.json";
/// Canary report file name, next to the results file.
pub const CANARY_FILE: &str = "canary-report.json";
/// `schema` of [`REPORT_FILE`].
pub const REPORT_SCHEMA: &str = "fablex.bench-report/1";
/// `mod` of the checks the runtime evaluates itself.
pub const RUNTIME_MOD: &str = "runtime";
/// Runtime check: every ID in the table resolves on this build.
pub const CHECK_IDS: &str = "ids.resolve_all";
/// Runtime check: the game opened the file [`FILES_MOD_ID`] replaces.
pub const CHECK_FILE_SERVED: &str = "files.override_served";
/// Runtime check: a normal frame of FableExt's own work takes 2 ms or less.
pub const CHECK_FRAME_COST: &str = "load.frame_cost";
/// Test mod whose `assets/` hold the replaced file. The orchestrator puts it there, so no
/// game file name or content is part of the repository.
pub const FILES_MOD_ID: &str = "bench_files";

/// Fable on Steam.
const FABLE_STEAM_APP_ID: u32 = 2_769_570;
/// `game` of the ID table that ships.
const FABLE_TABLE_GAME: &str = "fable";
/// Frames between world ready and the first check, and between checks.
const SETTLE_FRAMES: u64 = 30;
/// Frames the game gets to open the replaced file once the other checks are done.
const FILE_FRAMES: u64 = 600;
/// Frames measured for [`CHECK_FRAME_COST`], while no other check runs.
const COST_FRAMES: usize = 600;
/// The most a normal (median) tick may take: the default `[lua] frame_budget_ms`.
pub(crate) const MAX_TICK_COST: Duration = Duration::from_millis(2);
/// Longest detail kept from a test mod.
const MAX_DETAIL_BYTES: usize = 200;

/// How strong a pass is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// The value is sane.
    Read,
    /// A write reads back, and the old value was restored.
    RoundTrip,
    /// The game acts on it, seen through something else than the write.
    Effect,
    /// It survives a reload, travel or a day passing.
    Lasting,
    /// Two mods on the same system give the documented result.
    Together,
}

/// Result of one check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Outcome {
    /// Passed every time it ran.
    Pass,
    /// Failed every time it ran.
    Fail,
    /// Passed and failed: not a pass.
    Unstable,
    /// The build lacks a function, item or stat it needs: not a pass.
    NotMapped,
    /// Needs a person to look.
    Manual,
    /// Did not run; the detail says why.
    Skip,
}

impl Outcome {
    /// The name used in result files.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Fail => "FAIL",
            Self::Unstable => "UNSTABLE",
            Self::NotMapped => "NOT_MAPPED",
            Self::Manual => "MANUAL",
            Self::Skip => "SKIP",
        }
    }
}

const fn yes() -> bool {
    true
}

const fn default_frames() -> u64 {
    300
}

/// One entry of the check list.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    /// Stable ID (`system.name`).
    pub id: String,
    /// Game system it belongs to.
    pub system: String,
    /// One-line description.
    pub title: String,
    /// What a pass proves.
    pub level: Level,
    /// Test mod that runs it, or [`RUNTIME_MOD`].
    #[serde(rename = "mod")]
    pub mod_id: String,
    /// [`GameplayOp`] names it needs, such as `player.get_health`.
    #[serde(default)]
    pub needs: Vec<String>,
    /// Address library IDs it needs. The mod declares them in its manifest.
    #[serde(default)]
    pub needs_ids: Vec<String>,
    /// Items it needs, such as `fable:gold`.
    #[serde(default)]
    pub needs_items: Vec<String>,
    /// Other test mods it works with.
    #[serde(default)]
    pub with_mods: Vec<String>,
    /// Times it runs, instead of [`Options::repeat`].
    #[serde(default)]
    pub runs: Option<u32>,
    /// `false` when it also works at the main menu, or in a game whose saves FableExt
    /// cannot see.
    #[serde(default = "yes")]
    pub needs_world: bool,
    /// `false` when a person has to look.
    #[serde(default = "yes")]
    pub automatic: bool,
    /// Writes to the game, even if it restores the value: runs on a throwaway save only.
    #[serde(default)]
    pub changes_save: bool,
    /// Check ID in the canary report this one stands for.
    #[serde(default)]
    pub canary: Option<String>,
    /// Frames one run may take.
    #[serde(default = "default_frames")]
    pub frames: u64,
    /// Deliberately broken versions of the mock game this check must fail on.
    #[serde(default)]
    pub caught_by: Vec<String>,
}

/// The check list (`tests/bench-mods/catalogue.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalogue {
    /// Format version, `1`.
    pub schema: u32,
    /// Checks, in running order.
    #[serde(rename = "check")]
    pub checks: Vec<Check>,
}

impl Catalogue {
    /// Parses and validates a check list.
    pub fn parse(text: &str) -> Result<Self, String> {
        let list: Self = toml::from_str(text).map_err(|e| format!("bench catalogue: {e}"))?;
        list.validate()
            .map_err(|e| format!("bench catalogue: {e}"))?;
        Ok(list)
    }

    fn validate(&self) -> Result<(), String> {
        if self.schema != 1 {
            return Err(format!("unsupported schema {}", self.schema));
        }
        let mut ids = BTreeSet::new();
        let mut canaries = BTreeSet::new();
        for c in &self.checks {
            let id = &c.id;
            if !ids.insert(id) {
                return Err(format!("'{id}' is listed twice"));
            }
            if c.mod_id == RUNTIME_MOD {
                if ![CHECK_IDS, CHECK_FILE_SERVED, CHECK_FRAME_COST].contains(&id.as_str()) {
                    return Err(format!("the runtime has no check '{id}'"));
                }
            } else if !c.mod_id.starts_with("bench_") {
                return Err(format!("'{id}': test mod IDs start with 'bench_'"));
            }
            if let Some(op) = c.needs.iter().find(|n| GameplayOp::from_name(n).is_none()) {
                return Err(format!(
                    "'{id}' needs '{op}', which is no gameplay function"
                ));
            }
            if c.frames == 0 || c.runs == Some(0) {
                return Err(format!("'{id}' has no frames or no runs to run in"));
            }
            if c.automatic && c.caught_by.is_empty() {
                return Err(format!(
                    "'{id}' is automatic, so it needs a broken version that fails it (caught_by)"
                ));
            }
            if let Some(canary) = &c.canary {
                if !canaries.insert(canary) {
                    return Err(format!("two checks stand for canary '{canary}'"));
                }
                if !c.automatic {
                    return Err(format!("'{id}' is a canary, so it must be automatic"));
                }
            }
        }
        Ok(())
    }
}

/// What is known about the running program and its ID table when Stage 0 ends.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuildFacts {
    /// Executable file name.
    pub exe: String,
    /// Lowercase SHA-256 of the executable, empty when unknown.
    pub exe_sha256: String,
    /// Steam app the executable belongs to, 0 when unknown.
    pub steam_app_id: u32,
    /// Steam build, 0 when the executable is not in a Steam library.
    pub steam_build_id: u64,
    /// `game` of the loaded ID table.
    pub table_game: Option<String>,
    /// `sha256:<hex>` of the loaded ID table file.
    pub table_digest: Option<String>,
    /// The table lists this exact executable.
    pub known_build: bool,
    /// IDs the table does not hold back on this build.
    pub ids_total: usize,
    /// How many of them resolved.
    pub ids_resolved: usize,
}

impl BuildFacts {
    /// `live` inside Fable, `stand_in` in any other program.
    ///
    /// It takes the Steam copy of Fable (its own app manifest, not just an environment
    /// variable) and a Fable table that lists this exact executable. Other games and the CI
    /// host fail that whatever their table says.
    #[must_use]
    pub fn origin(&self) -> &'static str {
        let live = self.steam_app_id == FABLE_STEAM_APP_ID
            && self.steam_build_id != 0
            && self.known_build
            && self.table_game.as_deref() == Some(FABLE_TABLE_GAME);
        if live {
            "live"
        } else {
            "stand_in"
        }
    }
}

/// Settings of one run, from the plan file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// Run nonce echoed on every result line.
    pub nonce: String,
    /// Checks to run; empty means all.
    pub only: Vec<String>,
    /// Checks to leave out, such as the one that stopped the game in the last launch.
    pub exclude: Vec<String>,
    /// The tester said the loaded save may be changed, and it was backed up.
    pub throwaway_save: bool,
    /// The file [`FILES_MOD_ID`] replaces is one of the game's whole archives, because the
    /// game opens no loose files. The result says so.
    pub replaced_archive: bool,
    /// Times each test-mod check runs.
    pub repeat: u32,
    /// Seconds to wait for a loaded world.
    pub world_ready_seconds: u64,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            nonce: String::new(),
            only: Vec::new(),
            exclude: Vec::new(),
            throwaway_save: false,
            replaced_archive: false,
            repeat: 3,
            world_ready_seconds: 600,
        }
    }
}

/// What the runner needs to know every frame.
#[allow(missing_debug_implementations)] // holds closures
pub struct Tick<'a> {
    /// Frames ticked since Stage 1.
    pub frame: u64,
    /// Frames the Present hook has seen.
    pub presented: u64,
    /// Time FableExt spent in this tick, without this runner.
    pub tick_cost: Duration,
    /// The part of `tick_cost` spent in the mods' Lua.
    pub lua_cost: Duration,
    /// A world is loaded.
    pub world_ready: bool,
    /// Replaced files the game opened, of how many. `None` when none is set up.
    pub files_served: Option<(usize, usize)>,
    /// Whether a gameplay function works on this build.
    pub supports: &'a dyn Fn(GameplayOp) -> bool,
    /// Whether an address library ID resolved.
    pub id_resolved: &'a dyn Fn(&str) -> bool,
    /// Whether the build knows an item.
    pub knows_item: &'a dyn Fn(&str) -> bool,
    /// Whether a test mod is loaded and running.
    pub mod_active: &'a dyn Fn(&str) -> bool,
}

/// Asks a test mod to run a check (sent on [`RUN_TOPIC`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRequest {
    /// Check ID.
    pub id: String,
    /// Which repeat this is, from 1.
    pub attempt: u32,
}

impl RunRequest {
    /// The event payload.
    #[must_use]
    pub fn payload(&self) -> JsonValue {
        json!({ "id": self.id, "attempt": self.attempt })
    }
}

/// A test mod's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// Check ID.
    pub id: String,
    /// The repeat it answers.
    pub attempt: u32,
    /// `PASS`, `FAIL` or `SKIP`.
    pub status: String,
    /// Short reason.
    pub detail: String,
}

impl Answer {
    /// Reads an event payload; a missing field is left empty and then matches no check.
    #[must_use]
    pub fn from_payload(payload: &JsonValue) -> Self {
        let text = |k: &str| {
            payload
                .get(k)
                .and_then(JsonValue::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        // Lua numbers can arrive as floats.
        let attempt = payload
            .get("attempt")
            .and_then(JsonValue::as_f64)
            .unwrap_or(0.0) as u32;
        Self {
            id: text("id"),
            attempt,
            status: text("status"),
            detail: text("detail"),
        }
    }
}

/// Median and 99th percentile, in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub(crate) struct Spread {
    pub(crate) median_ms: f64,
    pub(crate) p99_ms: f64,
}

impl Spread {
    pub(crate) fn of(mut samples: Vec<Duration>) -> Self {
        samples.sort_unstable();
        // Nearest rank; whole microseconds are plenty.
        let at = |percent: usize| {
            let rank = (samples.len() * percent).div_ceil(100).max(1) - 1;
            let time = samples.get(rank).copied().unwrap_or_default();
            time.as_micros() as f64 / 1000.0
        };
        Self {
            median_ms: at(50),
            p99_ms: at(99),
        }
    }
}

/// What FableExt costs per frame while the test mods are loaded and no check runs.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
struct FrameCost {
    frames: usize,
    /// All of FableExt's work.
    fablex: Spread,
    /// The part spent in the mods' Lua. The rest is what FableExt costs without mods.
    lua: Spread,
    /// From one frame to the next. Depends on the scene, the PC and the frame limit, so it is
    /// never judged.
    frame: Spread,
}

/// One measured frame: tick cost, Lua cost and time since the frame before.
type CostSample = (Duration, Duration, Duration);

#[derive(Debug)]
struct Running {
    index: usize,
    attempt: u32,
    since: u64,
    passes: u32,
    fails: u32,
    detail: String,
}

/// The runner. Pure apart from its result lines: the runtime feeds it facts and answers.
#[derive(Debug)]
pub struct BenchRunner {
    checks: Vec<Check>,
    results: BTreeMap<String, (Outcome, String)>,
    options: Options,
    facts: BuildFacts,
    lines: Vec<String>,
    running: Option<Running>,
    sorted_out: bool,
    world_at: Option<u64>,
    next_at: u64,
    files_until: Option<u64>,
    last_step: Option<Duration>,
    cost_from: Option<u64>,
    cost_samples: Vec<CostSample>,
    frame_cost: Option<FrameCost>,
    last_heartbeat_ms: Option<u64>,
    done: bool,
}

impl BenchRunner {
    /// Starts a run.
    #[must_use]
    pub fn new(catalogue: Catalogue, options: Options, facts: BuildFacts) -> Self {
        let mut checks = catalogue.checks;
        checks.retain(|c| options.only.is_empty() || options.only.contains(&c.id));
        let mut runner = Self {
            checks,
            results: BTreeMap::new(),
            options,
            facts,
            lines: Vec::new(),
            running: None,
            sorted_out: false,
            world_at: None,
            next_at: 0,
            files_until: None,
            last_step: None,
            cost_from: None,
            cost_samples: Vec::new(),
            frame_cost: None,
            last_heartbeat_ms: None,
            done: false,
        };
        let ids: Vec<&str> = runner.checks.iter().map(|c| c.id.as_str()).collect();
        let line = json!({
            "type": "run_start", "nonce": runner.options.nonce, "scenario": SCENARIO,
            "cases": ids, "excluded": runner.options.exclude,
            "runner_version": env!("CARGO_PKG_VERSION"),
        });
        runner.lines.push(line.to_string());
        runner
    }

    /// Takes the result lines written since the last call.
    pub fn take_lines(&mut self) -> Vec<String> {
        std::mem::take(&mut self.lines)
    }

    /// `true` once every check has a result.
    #[must_use]
    pub const fn is_done(&self) -> bool {
        self.done
    }

    /// Result of a check, once it has one.
    #[must_use]
    pub fn result(&self, id: &str) -> Option<(Outcome, &str)> {
        self.results.get(id).map(|(o, d)| (*o, d.as_str()))
    }

    fn settle(&mut self, id: &str, outcome: Outcome, detail: &str, frame: u64) {
        let Some(check) = self.checks.iter().find(|c| c.id == id) else {
            return;
        };
        if self.results.contains_key(id) {
            return;
        }
        let detail = clip(detail);
        let line = json!({
            "type": "case", "nonce": self.options.nonce, "id": id, "status": outcome.as_str(),
            "detail": detail, "frame": frame, "system": check.system, "level": check.level,
        });
        self.lines.push(line.to_string());
        self.results.insert(id.to_owned(), (outcome, detail));
    }

    fn mark_started(&mut self, id: &str, frame: u64) {
        let line = json!({
            "type": "case", "nonce": self.options.nonce, "id": id, "status": "started",
            "frame": frame,
        });
        self.lines.push(line.to_string());
    }

    /// Records a test mod's answer. Late answers of an earlier repeat are ignored.
    pub fn on_answer(&mut self, answer: &Answer, frame: u64) {
        let Some(run) = self.running.as_mut() else {
            return;
        };
        if self.checks[run.index].id != answer.id || run.attempt != answer.attempt {
            return;
        }
        match answer.status.as_str() {
            "PASS" => run.passes += 1,
            // Skipping is the mod's word that this save cannot show it, so don't repeat.
            "SKIP" => {
                self.running = None;
                self.next_at = frame + SETTLE_FRAMES;
                self.settle(&answer.id, Outcome::Skip, &answer.detail, frame);
                return;
            }
            "FAIL" => {
                run.fails += 1;
                run.detail.clone_from(&answer.detail);
            }
            other => {
                run.fails += 1;
                run.detail = format!("the test mod answered '{other}'");
            }
        }
        self.finish_attempt(frame);
    }

    fn finish_attempt(&mut self, frame: u64) {
        self.next_at = frame + SETTLE_FRAMES;
        let Some(index) = self.running.as_ref().map(|r| r.index) else {
            return;
        };
        let repeat = self.checks[index]
            .runs
            .unwrap_or(self.options.repeat)
            .max(1);
        let Some(run) = self.running.take_if(|r| r.passes + r.fails >= repeat) else {
            return;
        };
        let id = self.checks[run.index].id.clone();
        let (outcome, detail) = if run.fails == 0 {
            (Outcome::Pass, format!("{} of {repeat} runs", run.passes))
        } else if run.passes == 0 {
            (Outcome::Fail, run.detail)
        } else {
            let detail = format!("passed {} of {repeat} runs: {}", run.passes, run.detail);
            (Outcome::Unstable, detail)
        };
        self.settle(&id, outcome, &detail, frame);
    }

    /// Why `check` cannot run on this build or save, if it cannot.
    fn blocked(&self, check: &Check, tick: &Tick<'_>) -> Option<(Outcome, String)> {
        if self.options.exclude.contains(&check.id) {
            return Some((
                Outcome::Fail,
                "left out: the game stopped while it ran in the launch before".to_owned(),
            ));
        }
        let missing: Vec<&str> = check
            .needs
            .iter()
            .filter(|n| !GameplayOp::from_name(n).is_some_and(|op| (tick.supports)(op)))
            .chain(check.needs_ids.iter().filter(|id| !(tick.id_resolved)(id)))
            .chain(check.needs_items.iter().filter(|i| !(tick.knows_item)(i)))
            .map(String::as_str)
            .collect();
        if !missing.is_empty() {
            return Some((
                Outcome::NotMapped,
                format!("this build has no {}", missing.join(", ")),
            ));
        }
        if !check.automatic {
            return Some((Outcome::Manual, "needs a person to look".to_owned()));
        }
        if check.changes_save && !self.options.throwaway_save {
            return Some((
                Outcome::Skip,
                "changes the save, and no throwaway save was given".to_owned(),
            ));
        }
        let idle = std::iter::once(&check.mod_id)
            .filter(|m| *m != RUNTIME_MOD)
            .chain(&check.with_mods)
            .find(|m| !(tick.mod_active)(m));
        if let Some(m) = idle {
            return Some((Outcome::Fail, format!("test mod {m} is not running")));
        }
        None
    }

    fn check_ids(&self) -> (Outcome, String) {
        let f = &self.facts;
        let counts = format!("{} of {}", f.ids_resolved, f.ids_total);
        if f.table_digest.is_none() {
            (Outcome::NotMapped, "no ID table is installed".to_owned())
        } else if !f.known_build {
            let detail = "the ID table does not list this build".to_owned();
            (Outcome::NotMapped, detail)
        } else if f.ids_total == 0 {
            (Outcome::NotMapped, "the ID table is empty".to_owned())
        } else if f.ids_resolved == f.ids_total {
            (Outcome::Pass, counts)
        } else {
            (Outcome::Fail, counts)
        }
    }

    /// One frame. `elapsed` counts from the start of the run. Returns the check a test mod
    /// must run now, if any.
    pub fn step(&mut self, tick: &Tick<'_>, elapsed: Duration) -> Option<RunRequest> {
        if self.done {
            return None;
        }
        let elapsed_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
        let frame_time = elapsed.saturating_sub(self.last_step.replace(elapsed).unwrap_or(elapsed));
        let frame = tick.frame;
        if self
            .last_heartbeat_ms
            .is_none_or(|t| elapsed_ms.saturating_sub(t) >= 1000)
        {
            self.last_heartbeat_ms = Some(elapsed_ms);
            let line = json!({
                "type": "heartbeat", "nonce": self.options.nonce, "frame": frame,
                "presented": tick.presented, "t_ms": elapsed_ms,
            });
            self.lines.push(line.to_string());
        }

        // What cannot run is known before a world loads, so a game with nothing mapped is
        // done in seconds.
        if !self.sorted_out {
            self.sorted_out = true;
            for check in self.checks.clone() {
                let verdict = self
                    .blocked(&check, tick)
                    .or_else(|| (check.id == CHECK_IDS).then(|| self.check_ids()));
                if let Some((outcome, detail)) = verdict {
                    self.settle(&check.id, outcome, &detail, frame);
                }
            }
        }

        if tick.world_ready && self.world_at.is_none() {
            self.world_at = Some(frame);
            self.next_at = frame + SETTLE_FRAMES;
        }
        let gave_up =
            self.world_at.is_none() && elapsed_ms >= self.options.world_ready_seconds * 1000;
        if gave_up {
            for check in self.checks.clone() {
                let waits = check.mod_id != RUNTIME_MOD || check.id == CHECK_FRAME_COST;
                if waits && check.needs_world {
                    self.settle(&check.id, Outcome::Skip, "no save was loaded", frame);
                }
            }
        }

        let request = self.step_mod_check(tick);
        let mods_done = self
            .checks
            .iter()
            .all(|c| c.mod_id == RUNTIME_MOD || self.results.contains_key(&c.id));
        self.step_files(tick, mods_done);
        if mods_done {
            self.step_frame_cost(tick, frame_time);
        }

        if self.checks.iter().all(|c| self.results.contains_key(&c.id)) {
            self.finish(frame, elapsed_ms);
        }
        request
    }

    fn step_mod_check(&mut self, tick: &Tick<'_>) -> Option<RunRequest> {
        let frame = tick.frame;
        if let Some(run) = self.running.as_mut() {
            // `attempt` runs until its answer is counted.
            if run.attempt > run.passes + run.fails {
                let check = &self.checks[run.index];
                let stopped = !(tick.mod_active)(&check.mod_id);
                if !stopped && frame.saturating_sub(run.since) < check.frames {
                    return None;
                }
                run.fails += 1;
                run.detail = if stopped {
                    format!("test mod {} stopped", check.mod_id)
                } else {
                    format!("no answer within {} frames", check.frames)
                };
                self.finish_attempt(frame);
                return None;
            }
        }
        if frame < self.next_at {
            return None;
        }
        if self.running.is_none() {
            let index = self.checks.iter().position(|c| {
                c.mod_id != RUNTIME_MOD
                    && (!c.needs_world || self.world_at.is_some())
                    && !self.results.contains_key(&c.id)
            })?;
            let id = self.checks[index].id.clone();
            self.mark_started(&id, frame);
            self.running = Some(Running {
                index,
                attempt: 0,
                since: frame,
                passes: 0,
                fails: 0,
                detail: String::new(),
            });
        }
        let run = self.running.as_mut()?;
        run.attempt += 1;
        run.since = frame;
        Some(RunRequest {
            id: self.checks[run.index].id.clone(),
            attempt: run.attempt,
        })
    }

    fn step_files(&mut self, tick: &Tick<'_>, mods_done: bool) {
        if self.results.contains_key(CHECK_FILE_SERVED)
            || !self.checks.iter().any(|c| c.id == CHECK_FILE_SERVED)
        {
            return;
        }
        let frame = tick.frame;
        let (outcome, detail) = match tick.files_served {
            None => (
                Outcome::NotMapped,
                "no file to replace is chosen for this game".to_owned(),
            ),
            Some((served, total)) if served == total => {
                let detail = if self.options.replaced_archive {
                    format!("{served} of {total} whole archives; single files not tested")
                } else {
                    format!("{served} of {total} files")
                };
                (Outcome::Pass, detail)
            }
            Some((served, total)) => {
                if !mods_done || frame < *self.files_until.get_or_insert(frame + FILE_FRAMES) {
                    return;
                }
                (
                    Outcome::Fail,
                    format!("the game opened {served} of {total} replaced files"),
                )
            }
        };
        self.settle(CHECK_FILE_SERVED, outcome, &detail, frame);
    }

    /// Measures quiet frames once the test mods have nothing left to do.
    fn step_frame_cost(&mut self, tick: &Tick<'_>, frame_time: Duration) {
        if self.world_at.is_none()
            || self.results.contains_key(CHECK_FRAME_COST)
            || !self.checks.iter().any(|c| c.id == CHECK_FRAME_COST)
        {
            return;
        }
        let from = *self.cost_from.get_or_insert(tick.frame + SETTLE_FRAMES);
        if tick.frame < from {
            return;
        }
        self.cost_samples
            .push((tick.tick_cost, tick.lua_cost, frame_time));
        if self.cost_samples.len() < COST_FRAMES {
            return;
        }
        let samples = std::mem::take(&mut self.cost_samples);
        let spread =
            |pick: fn(&CostSample) -> Duration| Spread::of(samples.iter().map(pick).collect());
        let cost = FrameCost {
            frames: samples.len(),
            fablex: spread(|s| s.0),
            lua: spread(|s| s.1),
            frame: spread(|s| s.2),
        };
        self.frame_cost = Some(cost);
        let outcome = if cost.fablex.median_ms <= MAX_TICK_COST.as_secs_f64() * 1000.0 {
            Outcome::Pass
        } else {
            Outcome::Fail
        };
        let detail = format!(
            "FableExt takes {:.3} ms per frame ({:.3} ms at the 99th percentile), {:.3} ms of it Lua",
            cost.fablex.median_ms, cost.fablex.p99_ms, cost.lua.median_ms
        );
        self.settle(CHECK_FRAME_COST, outcome, &detail, tick.frame);
    }

    fn finish(&mut self, frame: u64, elapsed_ms: u64) {
        self.done = true;
        let mut counts: BTreeMap<&str, u64> = BTreeMap::new();
        for (outcome, _) in self.results.values() {
            *counts.entry(outcome.as_str()).or_default() += 1;
        }
        let line = json!({
            "type": "done", "nonce": self.options.nonce, "frame": frame, "t_ms": elapsed_ms,
            "counts": counts,
        });
        self.lines.push(line.to_string());
    }

    /// The [`REPORT_FILE`] contents. `finished_at` is in seconds since 1970.
    #[must_use]
    pub fn report(&self, finished_at: u64) -> JsonValue {
        let mut reached: BTreeMap<&str, Option<Level>> = BTreeMap::new();
        let checks: Vec<JsonValue> = self
            .checks
            .iter()
            .filter_map(|c| {
                let (outcome, detail) = self.results.get(&c.id)?;
                let best = reached.entry(&c.system).or_default();
                if *outcome == Outcome::Pass {
                    *best = (*best).max(Some(c.level));
                }
                Some(json!({
                    "id": c.id, "system": c.system, "level": c.level,
                    "status": outcome, "detail": detail,
                }))
            })
            .collect();
        json!({
            "schema": REPORT_SCHEMA,
            "origin": self.facts.origin(),
            "game": self.facts.exe.to_ascii_lowercase().trim_end_matches(".exe"),
            "exe_sha256": self.facts.exe_sha256,
            "steam_build_id": self.facts.steam_build_id,
            "table_digest": self.facts.table_digest,
            "fablex_version": env!("CARGO_PKG_VERSION"),
            "finished_at": finished_at,
            "throwaway_save": self.options.throwaway_save,
            "frame_cost": self.frame_cost,
            "systems": reached,
            "checks": checks,
        })
    }

    /// The [`CANARY_FILE`] contents: only what ran, under the canary's own check IDs.
    #[must_use]
    pub fn canary_report(&self) -> JsonValue {
        let rows: Vec<JsonValue> = self
            .checks
            .iter()
            .filter_map(|c| {
                let canary = c.canary.as_ref()?;
                let (outcome, detail) = self.results.get(&c.id)?;
                let detail = if *outcome == Outcome::Pass {
                    detail.clone()
                } else {
                    format!("{}: {detail}", outcome.as_str())
                };
                Some(json!({
                    "id": canary, "passed": *outcome == Outcome::Pass, "detail": detail,
                }))
            })
            .collect();
        let passed = !rows.is_empty() && rows.iter().all(|r| r["passed"] == true);
        json!({
            "schema": "fablex.canary-report/1",
            "origin": self.facts.origin(),
            "exe_sha256": self.facts.exe_sha256,
            "table_digest": self.facts.table_digest.as_deref().unwrap_or_default(),
            "passed": passed,
            "checks": rows,
        })
    }
}

fn clip(s: &str) -> String {
    if s.len() <= MAX_DETAIL_BYTES {
        return s.to_owned();
    }
    let mut end = MAX_DETAIL_BYTES;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

// ---------------------------------------------------------------------------------------
// The run inside the runtime.
// ---------------------------------------------------------------------------------------

struct Active {
    runner: BenchRunner,
    out: File,
    dir: PathBuf,
    started: Instant,
    inbox: Arc<Mutex<Vec<Answer>>>,
    replaced: Option<Vec<fablex_bridge_api::VPath>>,
}

fn active() -> MutexGuard<'static, Option<Active>> {
    static CELL: OnceLock<Mutex<Option<Active>>> = OnceLock::new();
    CELL.get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Starts a run whose results go to `results`. Returns the number of checks.
pub(crate) fn start(
    mods_dir: &Path,
    results: &Path,
    options: Options,
    facts: BuildFacts,
) -> Result<usize, String> {
    let path = mods_dir.join(CATALOGUE_PATH);
    let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let catalogue = Catalogue::parse(&text)?;
    let dir = results.parent().unwrap_or(mods_dir).to_path_buf();
    // A run that dies must not leave the reports of an earlier one behind.
    for name in [REPORT_FILE, CANARY_FILE] {
        let _ = fs::remove_file(dir.join(name));
    }
    let out = OpenOptions::new()
        .create(true)
        .append(true)
        .open(results)
        .map_err(|e| format!("results file unwritable: {e}"))?;
    let mut run = Active {
        runner: BenchRunner::new(catalogue, options, facts),
        out,
        dir,
        started: Instant::now(),
        inbox: Arc::default(),
        replaced: None,
    };
    run.write_lines();
    let count = run.runner.checks.len();
    *active() = Some(run);
    Ok(count)
}

impl Active {
    fn write_lines(&mut self) {
        for line in self.runner.take_lines() {
            let _ = writeln!(self.out, "{line}");
        }
        let _ = self.out.flush();
    }

    fn write_reports(&self) -> Result<(), String> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        for (name, value) in [
            (REPORT_FILE, self.runner.report(now)),
            (CANARY_FILE, self.runner.canary_report()),
        ] {
            let text = serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?;
            fs::write(self.dir.join(name), text + "\n").map_err(|e| format!("{name}: {e}"))?;
        }
        Ok(())
    }
}

/// `true` while a gameplay run is active.
#[must_use]
pub fn is_active() -> bool {
    active().is_some()
}

/// Listens for the test mods' answers. Called in Stage 1 before any mod loads.
pub(crate) fn attach_event_bus(bus: &fablex_script::EventBus) {
    let Some(inbox) = active().as_ref().map(|a| Arc::clone(&a.inbox)) else {
        return;
    };
    // Lua answers on the tick thread, so queue here and drain on the next tick.
    let handler: fablex_script::EventHandlerFn = Arc::new(move |_topic, payload| {
        inbox
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Answer::from_payload(payload));
    });
    let _ = bus.subscribe(crate::selftest::RUNNER_MOD_ID, RESULT_TOPIC, handler);
}

/// Feeds one tick to the run. Returns the check to ask a test mod for.
pub(crate) fn tick(facts: &Tick<'_>) -> Option<RunRequest> {
    let mut guard = active();
    let run = guard.as_mut()?;
    if run.runner.is_done() {
        return None;
    }
    let answers = std::mem::take(&mut *run.inbox.lock().unwrap_or_else(|e| e.into_inner()));
    for answer in &answers {
        run.runner.on_answer(answer, facts.frame);
    }
    let request = run.runner.step(facts, run.started.elapsed());
    // The orchestrator closes the game on "done", so the reports must exist by then.
    if run.runner.is_done() {
        if let Err(e) = run.write_reports() {
            let line = json!({ "type": "error", "nonce": run.runner.options.nonce, "detail": e });
            run.runner.lines.insert(0, line.to_string());
        }
    }
    run.write_lines();
    request
}

/// Stops the run (runtime shutdown).
pub(crate) fn stop() {
    *active() = None;
}

/// The virtual paths the `assets/` folder of `mod_dir` replaces, listed once per run.
pub(crate) fn replaced_files(mod_dir: &Path) -> Vec<fablex_bridge_api::VPath> {
    active()
        .as_mut()
        .map(|run| {
            run.replaced
                .get_or_insert_with(|| asset_paths(mod_dir))
                .clone()
        })
        .unwrap_or_default()
}

fn asset_paths(mod_dir: &Path) -> Vec<fablex_bridge_api::VPath> {
    fn walk(dir: &Path, prefix: &str, out: &mut Vec<fablex_bridge_api::VPath>) {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let rel = format!("{prefix}{}", name.to_string_lossy());
            // The entry's own type: `Path::is_dir` opens the file on Windows.
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                walk(&entry.path(), &format!("{rel}/"), out);
            } else if let Ok(path) = fablex_bridge_api::VPath::new(&rel) {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(&mod_dir.join("assets"), "", &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(extra: &str) -> Result<Catalogue, String> {
        Catalogue::parse(&format!(
            "schema = 1\n[[check]]\nid = \"a.read\"\nsystem = \"a\"\ntitle = \"A\"\n\
             level = \"read\"\nmod = \"bench_a\"\nframes = 5\n{extra}"
        ))
    }

    fn tick(frame: u64, world_ready: bool) -> Tick<'static> {
        Tick {
            frame,
            presented: frame,
            tick_cost: Duration::ZERO,
            lua_cost: Duration::ZERO,
            world_ready,
            files_served: None,
            supports: &|_| true,
            id_resolved: &|_| true,
            knows_item: &|_| true,
            mod_active: &|_| true,
        }
    }

    fn step(runner: &mut BenchRunner, frame: u64, world_ready: bool) -> Option<RunRequest> {
        runner.step(&tick(frame, world_ready), Duration::from_secs(frame))
    }

    fn answer(attempt: u32, status: &str) -> Answer {
        Answer {
            id: "a.read".to_owned(),
            attempt,
            status: status.to_owned(),
            detail: "why".to_owned(),
        }
    }

    #[test]
    fn catalogue_mistakes_are_refused() {
        assert!(list("caught_by = [\"x\"]").is_ok());
        for (extra, why) in [
            ("", "needs a broken version"),
            ("caught_by = [\"x\"]\ntypo = 1", "unknown field"),
            (
                "caught_by = [\"x\"]\nneeds = [\"player.fly\"]",
                "no gameplay function",
            ),
            ("automatic = false\ncanary = \"c\"", "must be automatic"),
        ] {
            let err = list(extra).unwrap_err();
            assert!(err.contains(why), "{extra}: {err}");
        }
    }

    #[test]
    fn no_answer_is_a_failure_and_a_late_answer_does_not_count() {
        let options = Options {
            repeat: 2,
            ..Options::default()
        };
        let list = list("caught_by = [\"x\"]").unwrap();
        let mut runner = BenchRunner::new(list, options, BuildFacts::default());
        let mut asked = Vec::new();
        for frame in 1..200 {
            if let Some(request) = step(&mut runner, frame, true) {
                asked.push(request.attempt);
                if request.attempt == 2 {
                    runner.on_answer(&answer(1, "PASS"), frame);
                }
            }
        }
        assert_eq!(asked, [1, 2]);
        let (outcome, detail) = runner.result("a.read").unwrap();
        assert_eq!(outcome, Outcome::Fail);
        assert!(detail.contains("no answer"), "{detail}");
        assert!(runner.is_done());
    }

    #[test]
    fn without_a_loaded_save_mod_checks_are_skipped() {
        let options = Options {
            world_ready_seconds: 10,
            ..Options::default()
        };
        let list = list("caught_by = [\"x\"]").unwrap();
        let mut runner = BenchRunner::new(list, options, BuildFacts::default());
        for frame in 1..=10 {
            assert_eq!(step(&mut runner, frame, false), None);
        }
        assert_eq!(runner.result("a.read").unwrap().0, Outcome::Skip);
    }

    #[test]
    fn a_replaced_archive_is_named_in_the_report_and_must_still_be_opened() {
        let run = |served: usize| {
            let options = Options {
                replaced_archive: true,
                ..Options::default()
            };
            let list = Catalogue::parse(
                "schema = 1\n[[check]]\nid = \"files.override_served\"\nsystem = \"files\"\n\
                 title = \"F\"\nlevel = \"read\"\nmod = \"runtime\"\n\
                 canary = \"vfs.override_served\"\ncaught_by = [\"x\"]\n",
            )
            .unwrap();
            let mut runner = BenchRunner::new(list, options, BuildFacts::default());
            for frame in 1..=FILE_FRAMES + 2 {
                let tick = Tick {
                    files_served: Some((served, 1)),
                    ..tick(frame, true)
                };
                runner.step(&tick, Duration::from_secs(frame));
            }
            runner.canary_report()
        };
        let opened = run(1);
        assert_eq!(opened["passed"], true, "{opened}");
        let detail = opened["checks"][0]["detail"].as_str().unwrap();
        assert_eq!(detail, "1 of 1 whole archives; single files not tested");
        assert_eq!(run(0)["passed"], false);
    }

    #[test]
    fn a_spread_uses_the_nearest_rank() {
        let ms = |n: u64| Duration::from_millis(n);
        let spread = Spread::of((1..=200).rev().map(ms).collect());
        assert_eq!((spread.median_ms, spread.p99_ms), (100.0, 198.0));
        let one = Spread::of(vec![ms(7)]);
        assert_eq!((one.median_ms, one.p99_ms), (7.0, 7.0));
    }

    #[test]
    fn only_the_steam_copy_of_fable_with_a_table_for_it_is_live() {
        let live = BuildFacts {
            steam_app_id: FABLE_STEAM_APP_ID,
            steam_build_id: 1,
            table_game: Some("fable".to_owned()),
            known_build: true,
            ..BuildFacts::default()
        };
        assert_eq!(live.origin(), "live");
        for fake in [
            BuildFacts {
                steam_app_id: 1,
                ..live.clone()
            },
            BuildFacts {
                steam_build_id: 0,
                ..live.clone()
            },
            BuildFacts {
                known_build: false,
                ..live.clone()
            },
            BuildFacts {
                table_game: Some("other".to_owned()),
                ..live.clone()
            },
        ] {
            assert_eq!(fake.origin(), "stand_in", "{fake:?}");
        }
    }
}
