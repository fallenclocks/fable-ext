//! Per-frame Lua scheduling: a shared time budget across all Lua mods, per-mod frame
//! timing, and throttling of mods that stay slow.
//!
//! Every frame, [`crate::ScriptHost::run_frame`] runs each Lua mod's per-frame work
//! (`on_tick`, due `fablex.after` / `fablex.every` timers, due `fablex.task` coroutines)
//! on the game's render thread. Lua cannot be paused mid-call, so the budget works
//! between mods:
//!
//! * **Shared budget** ([`FrameSettings::budget`], default 2 ms). Once the frame's Lua time
//!   passes it, the remaining mods wait for the next frame, which starts with them. A
//!   deferred mod's next `on_tick` gets the summed `dt`, so game time stays right.
//! * **Per-mod instruction cap** (`lua_limits.max_instructions_per_tick`, default 100,000).
//!   A `fablex.task` that reaches it pauses and continues next frame. Any other work is
//!   stopped for the frame (`FX-W410`). Each overrun is a strike
//!   for the mod's [`Supervisor`]: three close together suspend it (`FX-W430`), and
//!   repeated suspensions quarantine it (`FX-E402`).
//! * **Throttling** ([`FrameSettings::slow_mod`], default 1 ms). A mod whose average frame
//!   cost stays above the threshold gets a warning (`FX-W411`) and then runs every 2nd,
//!   4th, then 8th frame. It returns to every frame once it is fast again (`FX-I411`).

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

/// Something a mod did wrong, reported to its [`Supervisor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Fault {
    /// A callback raised a Lua error (`FX-E401`).
    ScriptError,
    /// Per-frame work went over `max_instructions_per_tick` (`FX-W410`).
    TickOverrun,
    /// One run took longer than the hard per-run time limit (`lua_limits.max_run_ms`).
    SlowRun,
    /// A host API refused the call: bad operand, actuator inside a pure pipeline phase,
    /// or undeclared override.
    InvalidCall,
    /// A native callback returned a failure status.
    NativeStatus,
    /// An asset or data file of the mod was refused or made a load fail.
    AssetRefused,
    /// Memory limit or per-call instruction limit: the VM can no longer be trusted.
    HardLimit,
}

impl Fault {
    /// Short lowercase label used in logs and diagnostics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ScriptError => "script_error",
            Self::TickOverrun => "tick_overrun",
            Self::SlowRun => "slow_run",
            Self::InvalidCall => "invalid_call",
            Self::NativeStatus => "native_status",
            Self::AssetRefused => "asset_refused",
            Self::HardLimit => "hard_limit",
        }
    }
}

/// Tuning for the per-mod [`Supervisor`] (`[supervisor]` in `fablex.toml`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SupervisorPolicy {
    /// A strike older than this many frames no longer counts in the rolling window.
    pub window_frames: u64,
    /// Strikes inside the rolling window that suspend the mod.
    pub strikes_to_suspend: u32,
    /// Length of the first suspension in frames. Each later suspension doubles.
    pub suspend_frames: u64,
    /// Suspensions allowed before the mod is quarantined.
    pub max_suspensions: u32,
    /// Clean frames without a fault after which earlier suspensions are forgotten.
    pub forgive_frames: u64,
}

impl Default for SupervisorPolicy {
    fn default() -> Self {
        Self {
            window_frames: 600,
            strikes_to_suspend: 3,
            suspend_frames: 600,
            max_suspensions: 2,
            forgive_frames: 36_000,
        }
    }
}

/// Where a mod stands under its [`Supervisor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupervisorState {
    /// Callbacks run normally.
    Running,
    /// Callbacks, timers, and pipeline handlers are skipped until `until_frame`. Everything
    /// the mod registered stays registered, and its leases are released.
    Suspended {
        /// First frame the mod runs again.
        until_frame: u64,
    },
    /// Everything the mod registered is detached. Only a reload brings it back.
    Quarantined,
}

/// What the host must do after reporting a fault or advancing a frame on [`Supervisor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupervisorAction {
    /// Nothing changes. The failed call is dropped; the mod keeps running.
    Continue,
    /// Skip the mod until `until_frame`, release its leases, and suspend its pipeline handlers.
    Suspend {
        /// First frame the mod runs again.
        until_frame: u64,
    },
    /// The suspension period ended. Run the mod again.
    Resume,
    /// Detach everything (`quarantine_vm`), keeping co-save data intact.
    Quarantine {
        /// The fault that triggered quarantine.
        cause: Fault,
    },
}

/// Per-mod fault supervisor with true rolling-window strike tracking, exponential-backoff
/// suspension ("hot quarantine"), and forgiveness after a long clean run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Supervisor {
    policy: SupervisorPolicy,
    state: SupervisorState,
    /// Timestamps (in frame numbers) of faults still inside the rolling `window_frames`.
    strike_frames: VecDeque<u64>,
    last_fault_frame: u64,
    has_fault: bool,
    suspensions: u32,
}

impl Default for Supervisor {
    fn default() -> Self {
        Self::new(SupervisorPolicy::default())
    }
}

impl Supervisor {
    /// Creates a running supervisor with a clean record under `policy`.
    #[must_use]
    pub fn new(policy: SupervisorPolicy) -> Self {
        Self {
            policy,
            state: SupervisorState::Running,
            strike_frames: VecDeque::new(),
            last_fault_frame: 0,
            has_fault: false,
            suspensions: 0,
        }
    }

    /// Returns the active [`SupervisorPolicy`].
    #[must_use]
    pub const fn policy(&self) -> SupervisorPolicy {
        self.policy
    }

    /// Updates the policy (used when runtime settings are applied after creation).
    pub fn set_policy(&mut self, policy: SupervisorPolicy) {
        self.policy = policy;
    }

    /// Current supervisor state.
    #[must_use]
    pub const fn state(&self) -> SupervisorState {
        self.state
    }

    /// Whether the mod's callbacks may run in the current frame.
    #[must_use]
    pub const fn may_run(&self) -> bool {
        matches!(self.state, SupervisorState::Running)
    }

    /// Number of strikes currently inside the rolling window.
    #[must_use]
    pub fn active_strikes(&self) -> u32 {
        self.strike_frames.len() as u32
    }

    /// Number of suspensions recorded since the last forgiveness or reload.
    #[must_use]
    pub const fn suspensions(&self) -> u32 {
        self.suspensions
    }

    /// Reports a fault seen in `frame`.
    pub fn on_fault(&mut self, fault: Fault, frame: u64) -> SupervisorAction {
        if self.state != SupervisorState::Running {
            return SupervisorAction::Continue;
        }
        if fault == Fault::HardLimit {
            self.strike_frames.clear();
            self.state = SupervisorState::Quarantined;
            return SupervisorAction::Quarantine { cause: fault };
        }
        if self.has_fault
            && frame.saturating_sub(self.last_fault_frame) > self.policy.forgive_frames
        {
            self.suspensions = 0;
        }
        // True rolling window: expire strikes strictly older than `window_frames` before `frame`.
        while self
            .strike_frames
            .front()
            .is_some_and(|&f| frame.saturating_sub(f) > self.policy.window_frames)
        {
            self.strike_frames.pop_front();
        }
        self.strike_frames.push_back(frame);
        self.last_fault_frame = frame;
        self.has_fault = true;

        let threshold = self.policy.strikes_to_suspend.max(1);
        if (self.strike_frames.len() as u32) < threshold {
            return SupervisorAction::Continue;
        }
        self.strike_frames.clear();
        if self.suspensions >= self.policy.max_suspensions {
            self.state = SupervisorState::Quarantined;
            return SupervisorAction::Quarantine { cause: fault };
        }
        let length = self
            .policy
            .suspend_frames
            .saturating_mul(1u64 << self.suspensions.min(32));
        self.suspensions += 1;
        let until_frame = frame.saturating_add(length);
        self.state = SupervisorState::Suspended { until_frame };
        SupervisorAction::Suspend { until_frame }
    }

    /// Advances the supervisor to `frame`; returns [`SupervisorAction::Resume`] when a
    /// suspension expires.
    pub fn on_frame(&mut self, frame: u64) -> SupervisorAction {
        match self.state {
            SupervisorState::Suspended { until_frame } if frame >= until_frame => {
                self.state = SupervisorState::Running;
                // Restart the forgiveness clock when the mod resumes.
                self.last_fault_frame = frame;
                self.has_fault = true;
                SupervisorAction::Resume
            }
            _ => SupervisorAction::Continue,
        }
    }

    /// Resets the supervisor to a clean running state (called on mod reload).
    pub fn on_reload(&mut self) {
        *self = Self::new(self.policy);
    }
}

/// Default shared Lua time budget per frame.
pub const DEFAULT_FRAME_BUDGET: Duration = Duration::from_millis(2);

/// Default average per-frame cost above which a mod counts as slow.
pub const DEFAULT_SLOW_MOD_THRESHOLD: Duration = Duration::from_millis(1);

/// Consecutive slow runs before a mod is warned about or throttled one step further.
pub const SLOW_RUNS_BEFORE_ACTION: u32 = 120;

/// Consecutive fast runs before a throttled mod gets one step faster.
pub const FAST_RUNS_BEFORE_RECOVERY: u32 = 600;

/// Largest throttle interval: a throttled mod runs at least every 8th frame.
pub const MAX_THROTTLE_INTERVAL: u32 = 8;

/// Per-tick instruction overruns that quarantine a mod when they come close together.
pub const OVERRUN_STRIKES_TO_QUARANTINE: u32 = 3;

/// Frames without an overrun after which a mod's overrun count resets.
pub const OVERRUN_STRIKE_WINDOW_FRAMES: u64 = 600;

/// At most one "frame budget exceeded" report per this many frames.
pub const BUDGET_REPORT_INTERVAL_FRAMES: u64 = 600;

/// Weight of the newest sample in each mod's moving average.
const AVG_WEIGHT: f64 = 0.1;

/// Tuning for the frame runner (`[lua]` in `fablex.toml`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameSettings {
    /// Shared Lua time budget per frame. Zero turns deferral off.
    pub budget: Duration,
    /// Average per-frame cost above which a mod counts as slow.
    pub slow_mod: Duration,
    /// Throttle slow mods (`true`) or only warn about them (`false`).
    pub throttle_slow_mods: bool,
}

impl Default for FrameSettings {
    fn default() -> Self {
        Self {
            budget: DEFAULT_FRAME_BUDGET,
            slow_mod: DEFAULT_SLOW_MOD_THRESHOLD,
            throttle_slow_mods: true,
        }
    }
}

/// Consecutive deferred tick wait streak (`max_tick_wait_frames`) at which `FX-W412`
/// flags multi-frame starvation even when no individual mod exceeds `slow_mod_ms` (AUD-15).
pub const STARVATION_WAIT_FRAMES_THRESHOLD: u64 = 10;

/// Something the runtime should log after a frame.
#[derive(Debug, Clone, PartialEq)]
pub enum FrameEvent {
    /// `FX-W410`: a mod's work went over `max_instructions_per_tick` and was stopped.
    TickOverBudget {
        /// The mod.
        mod_id: String,
        /// Its per-tick instruction limit.
        limit: u64,
        /// Overruns within the strike window, this one included.
        strikes: u32,
        /// True when this overrun quarantined the mod.
        quarantined: bool,
    },
    /// `FX-W411`: a mod stayed slow; it now runs every `interval` frames
    /// (`interval == 1` when throttling is off).
    SlowMod {
        /// The mod.
        mod_id: String,
        /// Its average cost per run, in milliseconds.
        avg_ms: f64,
        /// Frames between runs from now on.
        interval: u32,
    },
    /// `FX-I411`: a throttled mod got faster; it now runs every `interval` frames.
    Recovered {
        /// The mod.
        mod_id: String,
        /// Frames between runs from now on (`1` = every frame).
        interval: u32,
    },
    /// `FX-W412`: Lua work went over the shared budget and some mods waited a frame.
    /// Reported at most once per [`BUDGET_REPORT_INTERVAL_FRAMES`] (or earlier when
    /// multi-frame starvation exceeds [`STARVATION_WAIT_FRAMES_THRESHOLD`]).
    BudgetExceeded {
        /// Frames over budget since the last report.
        frames_over: u64,
        /// Mod runs postponed since the last report.
        deferred_runs: u64,
        /// The shared budget, in milliseconds.
        budget_ms: f64,
        /// Worst consecutive tick wait streak across mods (`max_tick_wait_frames`).
        max_wait_frames: u64,
        /// `true` when `max_wait_frames >= STARVATION_WAIT_FRAMES_THRESHOLD` (AUD-15).
        starved: bool,
        /// Top 3 mods by average frame cost `(mod_id, avg_ms)` consuming the shared budget.
        top_contributors: Vec<(String, f64)>,
    },
    /// Mod was temporarily suspended by its [`Supervisor`] until `until_frame`.
    ModSuspended {
        /// The suspended mod.
        mod_id: String,
        /// First frame the mod will run again.
        until_frame: u64,
        /// The fault that tripped suspension.
        cause: Fault,
    },
    /// Mod resumed running after its suspension period elapsed.
    ModResumed {
        /// The resumed mod.
        mod_id: String,
    },
}

/// Outcome of one [`crate::ScriptHost::run_frame`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrameReport {
    /// Wall time spent in Lua this frame.
    pub lua_time: Duration,
    /// Mods whose per-frame work ran.
    pub mods_run: usize,
    /// Mods postponed to the next frame by the shared budget.
    pub mods_deferred: usize,
    /// Mods skipped this frame because they are throttled.
    pub mods_throttled: usize,
    /// Actor events delivered to Lua this frame (the rest wait for the next frame).
    pub actor_events_delivered: usize,
    /// Events to log.
    pub events: Vec<FrameEvent>,
}

/// Per-mod frame statistics, as shown by the console's `perf` command.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModFrameStats {
    /// The mod.
    pub mod_id: String,
    /// Lua time in the mod's latest run.
    pub last: Duration,
    /// Moving average of Lua time per run, in milliseconds.
    pub avg_ms: f64,
    /// Longest run seen.
    pub peak: Duration,
    /// Frames the mod's per-frame work ran.
    pub runs: u64,
    /// Runs postponed by the shared budget.
    pub deferred: u64,
    /// Entries into the ordinary Lua `on_tick` function, including errors.
    pub tick_calls: u64,
    /// Ordinary tick calls that returned a Lua error.
    pub tick_errors: u64,
    /// Entries into Lua `fablex.hooks.on("tick", ...)` handlers, including errors.
    pub shared_tick_calls: u64,
    /// Shared tick calls that returned a Lua error.
    pub shared_tick_errors: u64,
    /// Registered ordinary ticks postponed by the shared budget.
    pub tick_deferred: u64,
    /// Registered ordinary ticks skipped by throttling.
    pub tick_throttled: u64,
    /// Longest consecutive run of ordinary tick deferrals or throttle skips.
    pub max_tick_wait_frames: u64,
    /// Most simulated seconds accumulated in such a run, excluding the delivery frame.
    pub max_tick_wait_seconds: f64,
    /// Total simulated seconds passed to ordinary ticks, including catch-up time.
    pub tick_seconds: f64,
    /// Per-tick instruction overruns (`FX-W410`).
    pub overruns: u64,
    /// Frames between runs (`1` = every frame; higher = throttled).
    pub interval: u32,
    /// Pending `fablex.after` / `fablex.every` timers.
    pub timers: usize,
    /// Live `fablex.task` coroutines.
    pub tasks: usize,
    /// Frames in which the mod's tasks reached the per-tick instruction limit and were paused.
    pub task_pauses: u64,
    /// Total `fablex.addr.hook` callback invocations attributed to this mod (`#270`).
    pub hook_calls: u64,
    /// Cumulative wall time spent inside this mod's `fablex.addr.hook` callbacks (`#270`).
    pub hook_time: Duration,
}

#[derive(Debug, Default)]
pub(crate) struct ModFrameState {
    pub stats: ModFrameStats,
    /// Game time not yet handed to the mod's `on_tick` (deferred or throttled frames).
    pub pending_dt: f64,
    last_tick_miss: u64,
    tick_wait_frames: u64,
    tick_wait_seconds: f64,
    pub skip_count: u32,
    pub slow_runs: u32,
    pub fast_runs: u32,
    pub warned: bool,
    pub supervisor: Supervisor,
    /// The world became ready while the mod was suspended, so it gets `on_world_ready` when it
    /// runs again.
    pub missed_world_ready: bool,
}

impl ModFrameState {
    pub fn new(mod_id: &str, policy: SupervisorPolicy) -> Self {
        Self {
            stats: ModFrameStats {
                mod_id: mod_id.to_owned(),
                interval: 1,
                ..ModFrameStats::default()
            },
            supervisor: Supervisor::new(policy),
            ..Self::default()
        }
    }

    /// Retire elapsed time and the current wait together, keeping lifetime stats.
    pub fn reset_pending(&mut self) {
        self.pending_dt = 0.0;
        self.last_tick_miss = 0;
        self.tick_wait_frames = 0;
        self.tick_wait_seconds = 0.0;
    }

    /// Only consecutive eligible misses belong to the same wait. Idle and
    /// save-disabled frames interrupt the streak without changing pending_dt.
    pub fn miss_tick(&mut self, frame: u64, dt: f64, throttled: bool) {
        if self.last_tick_miss + 1 != frame {
            self.tick_wait_frames = 0;
            self.tick_wait_seconds = 0.0;
        }
        self.last_tick_miss = frame;
        self.tick_wait_frames += 1;
        self.tick_wait_seconds += dt;
        let st = &mut self.stats;
        if throttled {
            st.tick_throttled += 1;
        } else {
            st.tick_deferred += 1;
        }
        st.max_tick_wait_frames = st.max_tick_wait_frames.max(self.tick_wait_frames);
        st.max_tick_wait_seconds = st.max_tick_wait_seconds.max(self.tick_wait_seconds);
    }

    /// Counts a throttled frame. Returns `true` if the mod should run this frame.
    pub fn throttle_allows_run(&mut self) -> bool {
        let interval = self.stats.interval.max(1);
        if interval == 1 {
            return true;
        }
        self.skip_count += 1;
        if self.skip_count >= interval {
            self.skip_count = 0;
            true
        } else {
            false
        }
    }

    /// Records one run that cost `took` and applies the slow-mod rules.
    pub fn record_run(&mut self, took: Duration, settings: &FrameSettings) -> Option<FrameEvent> {
        let ms = took.as_secs_f64() * 1000.0;
        let st = &mut self.stats;
        st.last = took;
        st.peak = st.peak.max(took);
        st.avg_ms = if st.runs == 0 {
            ms
        } else {
            st.avg_ms + AVG_WEIGHT * (ms - st.avg_ms)
        };
        st.runs += 1;

        let threshold_ms = settings.slow_mod.as_secs_f64() * 1000.0;
        if threshold_ms <= 0.0 {
            return None;
        }
        // Throttling spreads the cost: compare what the mod costs per frame on average.
        let per_frame_ms = st.avg_ms / f64::from(st.interval.max(1));
        if per_frame_ms > threshold_ms {
            self.fast_runs = 0;
            self.slow_runs += 1;
            if self.slow_runs < SLOW_RUNS_BEFORE_ACTION {
                return None;
            }
            self.slow_runs = 0;
            if settings.throttle_slow_mods && st.interval < MAX_THROTTLE_INTERVAL {
                st.interval = (st.interval.max(1) * 2).min(MAX_THROTTLE_INTERVAL);
                self.skip_count = 0;
                self.warned = true;
                return Some(FrameEvent::SlowMod {
                    mod_id: st.mod_id.clone(),
                    avg_ms: st.avg_ms,
                    interval: st.interval,
                });
            }
            if !self.warned {
                self.warned = true;
                return Some(FrameEvent::SlowMod {
                    mod_id: st.mod_id.clone(),
                    avg_ms: st.avg_ms,
                    interval: st.interval,
                });
            }
            return None;
        }

        self.slow_runs = 0;
        // Step back up only when the mod would be comfortably fast at the faster rate.
        let faster = (st.interval / 2).max(1);
        if st.avg_ms / f64::from(faster) < threshold_ms / 2.0 {
            self.fast_runs += 1;
        } else {
            self.fast_runs = 0;
        }
        if self.fast_runs >= FAST_RUNS_BEFORE_RECOVERY && (st.interval > 1 || self.warned) {
            self.fast_runs = 0;
            st.interval = faster;
            if st.interval == 1 {
                self.warned = false;
            }
            return Some(FrameEvent::Recovered {
                mod_id: st.mod_id.clone(),
                interval: st.interval,
            });
        }
        None
    }

    /// Records a callback run outside frame mode so non-frame timing is still tracked (`F-45`).
    pub fn record_non_frame_call(&mut self, took: Duration) {
        let ms = took.as_secs_f64() * 1000.0;
        let st = &mut self.stats;
        st.last = took;
        st.peak = st.peak.max(took);
        st.avg_ms = if st.runs == 0 {
            ms
        } else {
            st.avg_ms + AVG_WEIGHT * (ms - st.avg_ms)
        };
        st.runs += 1;
    }

    /// Records a per-tick instruction overrun in `frame` through the mod's [`Supervisor`].
    pub fn record_overrun(&mut self, frame: u64) -> (SupervisorAction, u32) {
        self.stats.overruns += 1;
        let action = self.supervisor.on_fault(Fault::TickOverrun, frame);
        let strikes = match action {
            SupervisorAction::Continue => self.supervisor.active_strikes(),
            SupervisorAction::Suspend { .. } | SupervisorAction::Quarantine { .. } => {
                self.supervisor.policy().strikes_to_suspend
            }
            SupervisorAction::Resume => 0,
        };
        (action, strikes)
    }
    /// Current live consecutive wait streak for this mod's `on_tick`.
    #[must_use]
    pub const fn current_tick_wait_frames(&self) -> u64 {
        self.tick_wait_frames
    }
}

/// Host-wide frame runner state.
#[derive(Debug, Default)]
pub(crate) struct FrameState {
    pub settings: FrameSettings,
    pub supervisor_policy: SupervisorPolicy,
    pub frame: u64,
    /// Load-order index the next frame starts at (the first mod deferred last frame).
    pub cursor: usize,
    pub mods: HashMap<String, ModFrameState>,
    pub frames_over_since_report: u64,
    pub deferred_since_report: u64,
    pub max_wait_since_report: u64,
    pub last_budget_report: u64,
}

impl FrameState {
    pub fn mod_state(&mut self, mod_id: &str) -> &mut ModFrameState {
        let policy = self.supervisor_policy;
        if !self.mods.contains_key(mod_id) {
            self.mods
                .insert(mod_id.to_owned(), ModFrameState::new(mod_id, policy));
        }
        self.mods.get_mut(mod_id).expect("inserted above")
    }

    pub fn set_supervisor_policy(&mut self, policy: SupervisorPolicy) {
        self.supervisor_policy = policy;
        for m in self.mods.values_mut() {
            m.supervisor.set_policy(policy);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> FrameSettings {
        FrameSettings::default()
    }

    #[test]
    fn slow_mod_is_throttled_step_by_step_and_recovers() {
        let s = settings();
        let mut m = ModFrameState::new("slow", SupervisorPolicy::default());
        let mut events = Vec::new();
        for _ in 0..SLOW_RUNS_BEFORE_ACTION * 3 {
            events.extend(m.record_run(Duration::from_millis(10), &s));
        }
        let intervals: Vec<u32> = events
            .iter()
            .map(|e| match e {
                FrameEvent::SlowMod { interval, .. } => *interval,
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(intervals, vec![2, 4, 8]);

        // Fast again: steps back down 8 -> 4 -> 2 -> 1.
        let mut back = Vec::new();
        for _ in 0..FAST_RUNS_BEFORE_RECOVERY * 3 + 200 {
            back.extend(m.record_run(Duration::from_micros(50), &s));
        }
        let intervals: Vec<u32> = back
            .iter()
            .map(|e| match e {
                FrameEvent::Recovered { interval, .. } => *interval,
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(intervals, vec![4, 2, 1]);
        assert_eq!(m.stats.interval, 1);
    }

    #[test]
    fn warn_only_when_throttling_is_off() {
        let s = FrameSettings {
            throttle_slow_mods: false,
            ..settings()
        };
        let mut m = ModFrameState::new("slow", SupervisorPolicy::default());
        let events: Vec<_> = (0..SLOW_RUNS_BEFORE_ACTION * 4)
            .filter_map(|_| m.record_run(Duration::from_millis(5), &s))
            .collect();
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(m.stats.interval, 1);
    }

    #[test]
    fn throttle_runs_every_nth_frame() {
        let mut m = ModFrameState::new("m", SupervisorPolicy::default());
        m.stats.interval = 4;
        let runs = (0..16).filter(|_| m.throttle_allows_run()).count();
        assert_eq!(runs, 4);
    }

    #[test]
    fn overrun_strikes_reset_after_a_quiet_window() {
        let mut m = ModFrameState::new("m", SupervisorPolicy::default());
        assert_eq!(m.record_overrun(10), (SupervisorAction::Continue, 1));
        assert_eq!(m.record_overrun(20), (SupervisorAction::Continue, 2));
        assert_eq!(
            m.record_overrun(20 + OVERRUN_STRIKE_WINDOW_FRAMES + 1),
            (SupervisorAction::Continue, 1)
        );
    }

    #[test]
    fn a_rare_error_never_stops_a_mod() {
        let mut s = Supervisor::new(SupervisorPolicy::default());
        for n in 0..50u64 {
            assert_eq!(
                s.on_fault(Fault::ScriptError, n * 1_000),
                SupervisorAction::Continue
            );
        }
        assert!(s.may_run());
    }

    #[test]
    fn strikes_spread_beyond_rolling_window_do_not_suspend() {
        // Regression test for true rolling window: consecutive gaps of 500 frames are each
        // <= 600, but strike 1 (frame 100) has expired by frame 1100 (1100 - 100 = 1000 > 600),
        // leaving only 2 active strikes inside [500, 1100].
        let mut s = Supervisor::new(SupervisorPolicy::default());
        assert_eq!(
            s.on_fault(Fault::ScriptError, 100),
            SupervisorAction::Continue
        );
        assert_eq!(
            s.on_fault(Fault::ScriptError, 600),
            SupervisorAction::Continue
        );
        assert_eq!(
            s.on_fault(Fault::ScriptError, 1_100),
            SupervisorAction::Continue
        );
        assert_eq!(s.active_strikes(), 2);
        assert!(s.may_run());
        // A third strike still inside the 600-frame window (frame 1150: [600, 1100, 1150]) DOES suspend.
        assert_eq!(
            s.on_fault(Fault::ScriptError, 1_150),
            SupervisorAction::Suspend {
                until_frame: 1_150 + 600
            }
        );
    }

    #[test]
    fn a_fault_storm_suspends_then_doubles_then_quarantines() {
        let mut s = Supervisor::new(SupervisorPolicy::default());
        assert_eq!(
            s.on_fault(Fault::TickOverrun, 10),
            SupervisorAction::Continue
        );
        assert_eq!(
            s.on_fault(Fault::ScriptError, 11),
            SupervisorAction::Continue
        );
        assert_eq!(
            s.on_fault(Fault::TickOverrun, 12),
            SupervisorAction::Suspend { until_frame: 612 }
        );
        assert!(!s.may_run());
        assert_eq!(
            s.on_fault(Fault::NativeStatus, 13),
            SupervisorAction::Continue
        );
        assert_eq!(s.on_frame(611), SupervisorAction::Continue);
        assert_eq!(s.on_frame(612), SupervisorAction::Resume);

        for f in 620..622 {
            assert_eq!(s.on_fault(Fault::SlowRun, f), SupervisorAction::Continue);
        }
        assert_eq!(
            s.on_fault(Fault::SlowRun, 622),
            SupervisorAction::Suspend {
                until_frame: 622 + 1_200
            }
        );
        assert_eq!(s.on_frame(1_822), SupervisorAction::Resume);

        for f in 1_830..1_832 {
            assert_eq!(
                s.on_fault(Fault::InvalidCall, f),
                SupervisorAction::Continue
            );
        }
        assert_eq!(
            s.on_fault(Fault::InvalidCall, 1_832),
            SupervisorAction::Quarantine {
                cause: Fault::InvalidCall
            }
        );
        assert_eq!(s.state(), SupervisorState::Quarantined);
        assert_eq!(s.on_frame(999_999), SupervisorAction::Continue);
    }

    #[test]
    fn a_hard_limit_quarantines_at_once() {
        let mut s = Supervisor::new(SupervisorPolicy::default());
        assert_eq!(
            s.on_fault(Fault::HardLimit, 5),
            SupervisorAction::Quarantine {
                cause: Fault::HardLimit
            }
        );
    }

    #[test]
    fn a_long_clean_run_forgives_earlier_suspensions() {
        let mut s = Supervisor::new(SupervisorPolicy::default());
        for f in 0..3 {
            s.on_fault(Fault::ScriptError, f);
        }
        assert_eq!(s.on_frame(602), SupervisorAction::Resume);
        let later = 602 + 36_001;
        s.on_fault(Fault::ScriptError, later);
        s.on_fault(Fault::ScriptError, later + 1);
        assert_eq!(
            s.on_fault(Fault::ScriptError, later + 2),
            SupervisorAction::Suspend {
                until_frame: later + 2 + 600
            }
        );
    }

    #[test]
    fn a_reload_clears_the_record() {
        let mut s = Supervisor::new(SupervisorPolicy::default());
        s.on_fault(Fault::HardLimit, 1);
        s.on_reload();
        assert_eq!(s.state(), SupervisorState::Running);
        assert_eq!(
            s.on_fault(Fault::ScriptError, 2),
            SupervisorAction::Continue
        );
    }
}
