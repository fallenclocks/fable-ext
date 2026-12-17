//! In-game action-mark recorder (`sledgehammer.action-marks/1`, work order `F-73`).
//!
//! Drives the player-guided marking sequence (`baseline_begin` -> 3 seconds standing still ->
//! `baseline_end` + `begin` -> "now!" -> mark key press -> `end`) and appends each step to
//! `_runtime/marks/<session>.jsonl` in the exact `sledgehammer.action-marks/1` JSONL format
//! accepted by Sledgehammer's `import-marks` (`S-08`).
//!
//! Action IDs are validated against `run-directions/fable.json` so labels and discovery plans
//! cannot drift apart.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};

/// Schema identifier written on line 1 of every marks file (Appendix B.5).
pub const ACTION_MARKS_SCHEMA: &str = "sledgehammer.action-marks/1";
/// Default baseline standing-still duration in seconds before the "now" prompt.
pub const DEFAULT_BASELINE_SECS: f32 = 3.0;
/// Default number of trials displayed in notices (Sledgehammer requires >= 5; default 6).
pub const DEFAULT_TARGET_TRIALS: u32 = 6;

/// Clock source producing `(qpc, qpc_frequency)` for action-mark timestamps.
///
/// On Windows runtime sessions `fablex-stage` injects `QueryPerformanceCounter` /
/// `QueryPerformanceFrequency` so marks share one clock with a co-hosted Sledgehammer
/// recorder (`S-11`). Off Windows and in mock tests, [`MonotonicMarkClock`] supplies a
/// portable monotonic nanosecond counter.
pub trait MarkClock: Send + Sync {
    /// Current counter tick value.
    fn now_qpc(&self) -> u64;
    /// Counter ticks per second.
    fn qpc_frequency(&self) -> u64;
}

/// Portable monotonic clock with 1 GHz frequency (1 tick = 1 ns).
#[derive(Debug)]
pub struct MonotonicMarkClock {
    origin: Instant,
}

impl Default for MonotonicMarkClock {
    fn default() -> Self {
        Self::new()
    }
}

impl MonotonicMarkClock {
    /// Creates a monotonic clock anchored at now.
    #[must_use]
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl MarkClock for MonotonicMarkClock {
    fn now_qpc(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_nanos()).unwrap_or(u64::MAX)
    }

    fn qpc_frequency(&self) -> u64 {
        1_000_000_000
    }
}

/// Header line (line 1) of a `sledgehammer.action-marks/1` JSONL file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionMarksHeader {
    /// Must equal [`ACTION_MARKS_SCHEMA`].
    pub schema: String,
    /// Lowercase 64-hex SHA-256 of the game executable.
    pub exe_sha256: String,
    /// Performance counter ticks per second.
    pub qpc_frequency: u64,
    /// Directions identifier (`"fable"`).
    pub directions: String,
    /// Directions content version.
    pub directions_version: u32,
    /// Producing framework (`"fablex"`).
    pub origin: String,
}

/// Step tag inside one trial (Appendix B.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionMarkStep {
    /// Start of the 3-second standing-still baseline.
    BaselineBegin,
    /// End of the 3-second standing-still baseline.
    BaselineEnd,
    /// Start of the marked action window ("now").
    Begin,
    /// End of the marked action window (mark key pressed).
    End,
}

/// One step record (line 2+) in a `sledgehammer.action-marks/1` JSONL file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionMarkRecord {
    /// Action ID from `run-directions/fable.json`.
    pub action: String,
    /// 1-based trial counter for this action.
    pub trial: u32,
    /// Step within the trial.
    pub step: ActionMarkStep,
    /// Performance counter reading at the boundary.
    pub qpc: u64,
    /// Frame number at the boundary.
    pub frame: u64,
}

/// Configuration for an [`ActionMarkController`].
#[derive(Debug, Clone)]
pub struct ActionMarkConfig {
    /// Destination `_runtime/marks/<session>.jsonl` file path.
    pub out_path: PathBuf,
    /// Lowercase 64-hex SHA-256 of the running executable.
    pub exe_sha256: String,
    /// Directions identifier (for example `"fable"`).
    pub directions_id: String,
    /// Directions version number.
    pub directions_version: u32,
    /// Action IDs permitted by `run-directions/fable.json` (excluding `"idle"`).
    pub valid_actions: BTreeSet<String>,
    /// Target trials shown in progress notices (default [`DEFAULT_TARGET_TRIALS`]).
    pub target_trials: u32,
    /// Baseline recording duration in seconds (default [`DEFAULT_BASELINE_SECS`]).
    pub baseline_secs: f32,
}

impl ActionMarkConfig {
    /// Builds configuration by parsing a `sledgehammer.run-directions/1` JSON string so the
    /// allowed action IDs and version stay locked to `run-directions/fable.json`.
    pub fn from_directions_json(
        out_path: PathBuf,
        exe_sha256: String,
        directions_json: &str,
    ) -> Result<Self, String> {
        let v: serde_json::Value = serde_json::from_str(directions_json)
            .map_err(|e| format!("parse run-directions JSON: {e}"))?;
        let directions_id = v
            .get("id")
            .and_then(serde_json::Value::as_str)
            .ok_or("run-directions missing 'id'")?
            .to_owned();
        let directions_version = v
            .get("version")
            .and_then(serde_json::Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .ok_or("run-directions missing 'version'")?;
        let mut valid_actions = BTreeSet::new();
        if let Some(arr) = v.get("actions").and_then(serde_json::Value::as_array) {
            for item in arr {
                if let Some(id) = item.get("id").and_then(serde_json::Value::as_str) {
                    if !id.is_empty() && id != "idle" {
                        valid_actions.insert(id.to_owned());
                    }
                }
            }
        }
        Ok(Self {
            out_path,
            exe_sha256,
            directions_id,
            directions_version,
            valid_actions,
            target_trials: DEFAULT_TARGET_TRIALS,
            baseline_secs: DEFAULT_BASELINE_SECS,
        })
    }
}

/// Active phase of an [`ActionMarkController`].
#[derive(Debug, Clone, PartialEq)]
pub enum MarkPhase {
    /// Waiting for `mark <action>` or a repeat press of `[dev] mark_key`.
    Idle,
    /// Recording the 3-second standing-still baseline before prompting the player.
    Baseline {
        /// Action being recorded.
        action: String,
        /// 1-based trial number.
        trial: u32,
        /// Elapsed baseline seconds.
        elapsed_secs: f32,
    },
    /// Prompted "now"; waiting for the player to press `[dev] mark_key` / `mark press`.
    WaitingForEnd {
        /// Action being recorded.
        action: String,
        /// 1-based trial number.
        trial: u32,
    },
}

/// Stateful action-mark trial runner and `sledgehammer.action-marks/1` JSONL writer.
pub struct ActionMarkController {
    config: ActionMarkConfig,
    clock: Arc<dyn MarkClock>,
    header_written: bool,
    phase: MarkPhase,
    last_action: Option<String>,
    completed: BTreeMap<String, u32>,
    next_trial: BTreeMap<String, u32>,
    current_frame: u64,
}

impl std::fmt::Debug for ActionMarkController {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActionMarkController")
            .field("out_path", &self.config.out_path)
            .field("phase", &self.phase)
            .field("completed", &self.completed)
            .finish_non_exhaustive()
    }
}

impl ActionMarkController {
    /// Creates a new controller using `clock`.
    #[must_use]
    pub fn new(config: ActionMarkConfig, clock: Arc<dyn MarkClock>) -> Self {
        Self {
            config,
            clock,
            header_written: false,
            phase: MarkPhase::Idle,
            last_action: None,
            completed: BTreeMap::new(),
            next_trial: BTreeMap::new(),
            current_frame: 0,
        }
    }

    /// Output path for the session's JSONL marks file.
    #[must_use]
    pub fn out_path(&self) -> &Path {
        &self.config.out_path
    }

    /// Current state-machine phase.
    #[must_use]
    pub fn phase(&self) -> &MarkPhase {
        &self.phase
    }

    /// Sorted list of action IDs accepted from `run-directions/fable.json`.
    #[must_use]
    pub fn valid_actions(&self) -> Vec<String> {
        self.config.valid_actions.iter().cloned().collect()
    }

    /// Number of completed trials recorded for `action`.
    #[must_use]
    pub fn completed_trials(&self, action: &str) -> u32 {
        self.completed.get(action).copied().unwrap_or(0)
    }

    /// Starts a new trial for `action`: validates it against `run-directions/fable.json`,
    /// writes `baseline_begin`, and returns the player notice text.
    pub fn start(&mut self, action: &str, frame: u64) -> Result<String, String> {
        let action = action.trim();
        if action.is_empty() || !self.config.valid_actions.contains(action) {
            let known: Vec<&str> = self
                .config
                .valid_actions
                .iter()
                .map(String::as_str)
                .collect();
            return Err(format!(
                "unknown action '{action}' (valid actions from run-directions: {})",
                if known.is_empty() {
                    "<none>".to_owned()
                } else {
                    known.join(", ")
                }
            ));
        }
        if !matches!(self.phase, MarkPhase::Idle) {
            return Err(format!(
                "a mark trial is already in progress ({}); finish it with `mark press` or cancel with `mark stop`",
                self.status()
            ));
        }
        self.current_frame = frame;
        let trial = self.next_trial.get(action).copied().unwrap_or(1);
        self.next_trial.insert(action.to_owned(), trial + 1);
        self.last_action = Some(action.to_owned());

        self.append_record(action, trial, ActionMarkStep::BaselineBegin, frame)?;
        self.phase = MarkPhase::Baseline {
            action: action.to_owned(),
            trial,
            elapsed_secs: 0.0,
        };
        Ok(format!(
            "Stand still ({:.0}s baseline) — {action}: {trial} of {}",
            self.config.baseline_secs, self.config.target_trials
        ))
    }

    /// Advances the trial timer by `dt_seconds` on `frame`.
    ///
    /// When the 3-second baseline finishes, appends `baseline_end` and `begin`, transitions
    /// to [`MarkPhase::WaitingForEnd`], and returns the `"now"` notice text.
    pub fn tick(&mut self, dt_seconds: f32, frame: u64) -> Result<Option<String>, String> {
        self.current_frame = frame;
        let finish = match &mut self.phase {
            MarkPhase::Baseline {
                action,
                trial,
                elapsed_secs,
            } => {
                *elapsed_secs += dt_seconds.max(0.0);
                if *elapsed_secs >= self.config.baseline_secs {
                    Some((action.clone(), *trial))
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some((action, trial)) = finish {
            self.append_record(&action, trial, ActionMarkStep::BaselineEnd, frame)?;
            self.append_record(&action, trial, ActionMarkStep::Begin, frame)?;
            self.phase = MarkPhase::WaitingForEnd {
                action: action.clone(),
                trial,
            };
            return Ok(Some(format!(
                "Now! Perform {action}, then press mark key — {action}: {trial} of {}",
                self.config.target_trials
            )));
        }
        Ok(None)
    }

    /// Handles a press of `[dev] mark_key` (or `mark press` in the console).
    ///
    /// - During [`MarkPhase::WaitingForEnd`]: writes `end`, increments completed trials, and
    ///   returns the progress notice (`"<action>: N of M"`).
    /// - While [`MarkPhase::Idle`]: if an action was previously started, begins the next trial.
    /// - During [`MarkPhase::Baseline`]: reminds the player to stay still until "now".
    pub fn press_key(&mut self, frame: u64) -> Result<String, String> {
        self.current_frame = frame;
        match self.phase.clone() {
            MarkPhase::WaitingForEnd { action, trial } => {
                self.append_record(&action, trial, ActionMarkStep::End, frame)?;
                let done = self.completed.entry(action.clone()).or_insert(0);
                *done += 1;
                let done_count = *done;
                self.phase = MarkPhase::Idle;
                Ok(format!(
                    "{action}: {done_count} of {} recorded",
                    self.config.target_trials
                ))
            }
            MarkPhase::Baseline {
                action,
                trial,
                elapsed_secs,
            } => {
                let left = (self.config.baseline_secs - elapsed_secs).max(0.0);
                Ok(format!(
                    "Hold still ({left:.1}s left in baseline) — {action}: {trial} of {}",
                    self.config.target_trials
                ))
            }
            MarkPhase::Idle => {
                if let Some(action) = self.last_action.clone() {
                    self.start(&action, frame)
                } else {
                    Err("no action selected yet; run `mark <action>` first".to_owned())
                }
            }
        }
    }

    /// Cancels an active trial without recording an `end` mark.
    pub fn stop(&mut self) -> String {
        let prev = std::mem::replace(&mut self.phase, MarkPhase::Idle);
        match prev {
            MarkPhase::Idle => "no active mark trial".to_owned(),
            MarkPhase::Baseline { action, trial, .. }
            | MarkPhase::WaitingForEnd { action, trial } => {
                format!("cancelled trial {trial} of {action}")
            }
        }
    }

    /// Human-readable status line for the console.
    #[must_use]
    pub fn status(&self) -> String {
        match &self.phase {
            MarkPhase::Idle => {
                if self.completed.is_empty() {
                    "idle (no trials recorded)".to_owned()
                } else {
                    let counts: Vec<String> = self
                        .completed
                        .iter()
                        .map(|(a, c)| format!("{a}: {c}/{}", self.config.target_trials))
                        .collect();
                    format!("idle ({})", counts.join(", "))
                }
            }
            MarkPhase::Baseline {
                action,
                trial,
                elapsed_secs,
            } => format!(
                "baseline {action} trial {trial}/{} ({elapsed_secs:.1}s/{:.0}s)",
                self.config.target_trials, self.config.baseline_secs
            ),
            MarkPhase::WaitingForEnd { action, trial } => format!(
                "waiting for end of {action} trial {trial}/{}",
                self.config.target_trials
            ),
        }
    }

    fn ensure_header(&mut self) -> Result<(), String> {
        if self.header_written {
            return Ok(());
        }
        if let Some(parent) = self.config.out_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create marks dir '{}': {e}", parent.display()))?;
        }
        let header = ActionMarksHeader {
            schema: ACTION_MARKS_SCHEMA.to_owned(),
            exe_sha256: self.config.exe_sha256.clone(),
            qpc_frequency: self.clock.qpc_frequency().max(1),
            directions: self.config.directions_id.clone(),
            directions_version: self.config.directions_version,
            origin: "fablex".to_owned(),
        };
        let line = serde_json::to_string(&header)
            .map_err(|e| format!("serialize action marks header: {e}"))?;
        let mut file = fs::File::create(&self.config.out_path).map_err(|e| {
            format!(
                "create marks file '{}': {e}",
                self.config.out_path.display()
            )
        })?;
        writeln!(file, "{line}").map_err(|e| format!("write action marks header: {e}"))?;
        self.header_written = true;
        Ok(())
    }

    fn append_record(
        &mut self,
        action: &str,
        trial: u32,
        step: ActionMarkStep,
        frame: u64,
    ) -> Result<(), String> {
        self.ensure_header()?;
        let rec = ActionMarkRecord {
            action: action.to_owned(),
            trial,
            step,
            qpc: self.clock.now_qpc(),
            frame,
        };
        let line = serde_json::to_string(&rec)
            .map_err(|e| format!("serialize action mark record: {e}"))?;
        let mut file = OpenOptions::new()
            .append(true)
            .open(&self.config.out_path)
            .map_err(|e| {
                format!(
                    "append marks file '{}': {e}",
                    self.config.out_path.display()
                )
            })?;
        writeln!(file, "{line}").map_err(|e| format!("write action mark record: {e}"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    struct StepClock {
        ticks: AtomicU64,
        freq: u64,
    }

    impl StepClock {
        fn new(freq: u64, start: u64) -> Self {
            Self {
                ticks: AtomicU64::new(start),
                freq,
            }
        }
        fn advance(&self, dt_ticks: u64) {
            self.ticks.fetch_add(dt_ticks, Ordering::SeqCst);
        }
    }

    impl MarkClock for StepClock {
        fn now_qpc(&self) -> u64 {
            self.ticks.load(Ordering::SeqCst)
        }
        fn qpc_frequency(&self) -> u64 {
            self.freq
        }
    }

    #[test]
    fn sequence_validates_actions_and_writes_appendix_b5_jsonl() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("session.jsonl");
        let directions = include_str!("../../../run-directions/fable.json");
        let cfg = ActionMarkConfig::from_directions_json(out.clone(), "a".repeat(64), directions)
            .unwrap();
        assert!(cfg.valid_actions.contains("buy_item"));
        assert!(!cfg.valid_actions.contains("idle"));

        let clock = Arc::new(StepClock::new(10_000_000, 10_000_000));
        let mut ctrl = ActionMarkController::new(cfg, clock.clone());

        // Rejects unknown action and idle.
        assert!(ctrl.start("made_up_action", 1).is_err());
        assert!(ctrl.start("idle", 1).is_err());

        for trial in 1u32..=5 {
            let notice = ctrl.start("buy_item", u64::from(trial) * 100).unwrap();
            assert!(notice.contains("buy_item"), "{notice}");
            clock.advance(30_000_000); // 3s baseline
            let prompt = ctrl
                .tick(3.0, u64::from(trial) * 100 + 180)
                .unwrap()
                .expect("baseline must transition to 'Now!'");
            assert!(prompt.contains("Now!"), "{prompt}");
            clock.advance(5_000_000); // 0.5s action
            let done = ctrl.press_key(u64::from(trial) * 100 + 210).unwrap();
            assert!(done.contains(&format!("buy_item: {trial} of 6")), "{done}");
            clock.advance(10_000_000);
        }
        assert_eq!(ctrl.completed_trials("buy_item"), 5);

        let lines: Vec<String> = fs::read_to_string(&out)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        // 1 header + 5 trials * 4 steps = 21 lines.
        assert_eq!(lines.len(), 21);
        let hdr: ActionMarksHeader = serde_json::from_str(&lines[0]).unwrap();
        assert_eq!(hdr.schema, ACTION_MARKS_SCHEMA);
        assert_eq!(hdr.qpc_frequency, 10_000_000);
        assert_eq!(hdr.directions, "fable");
        assert_eq!(hdr.origin, "fablex");
        let first: ActionMarkRecord = serde_json::from_str(&lines[1]).unwrap();
        assert_eq!(first.action, "buy_item");
        assert_eq!(first.trial, 1);
        assert_eq!(first.step, ActionMarkStep::BaselineBegin);
    }
}
