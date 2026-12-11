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
//!   Going over stops that mod's work for the frame (`FX-W410`). Three overruns close
//!   together quarantine it (`FX-E402`).
//! * **Throttling** ([`FrameSettings::slow_mod`], default 1 ms). A mod whose average frame
//!   cost stays above the threshold gets a warning (`FX-W411`) and then runs every 2nd,
//!   4th, then 8th frame. It returns to every frame once it is fast again (`FX-I411`).

use std::collections::HashMap;
use std::time::Duration;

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
    /// Reported at most once per [`BUDGET_REPORT_INTERVAL_FRAMES`].
    BudgetExceeded {
        /// Frames over budget since the last report.
        frames_over: u64,
        /// Mod runs postponed since the last report.
        deferred_runs: u64,
        /// The shared budget, in milliseconds.
        budget_ms: f64,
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
    /// Per-tick instruction overruns (`FX-W410`).
    pub overruns: u64,
    /// Frames between runs (`1` = every frame; higher = throttled).
    pub interval: u32,
    /// Pending `fablex.after` / `fablex.every` timers.
    pub timers: usize,
    /// Live `fablex.task` coroutines.
    pub tasks: usize,
}

#[derive(Debug, Default)]
pub(crate) struct ModFrameState {
    pub stats: ModFrameStats,
    /// Game time not yet handed to the mod's `on_tick` (deferred or throttled frames).
    pub pending_dt: f64,
    pub skip_count: u32,
    pub slow_runs: u32,
    pub fast_runs: u32,
    pub warned: bool,
    pub strikes: u32,
    pub last_strike_frame: u64,
}

impl ModFrameState {
    pub fn new(mod_id: &str) -> Self {
        Self {
            stats: ModFrameStats {
                mod_id: mod_id.to_owned(),
                interval: 1,
                ..ModFrameStats::default()
            },
            ..Self::default()
        }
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

    /// Records a per-tick instruction overrun in `frame`. Returns the strike count.
    pub fn record_overrun(&mut self, frame: u64) -> u32 {
        if frame.saturating_sub(self.last_strike_frame) > OVERRUN_STRIKE_WINDOW_FRAMES {
            self.strikes = 0;
        }
        self.strikes += 1;
        self.last_strike_frame = frame;
        self.stats.overruns += 1;
        self.strikes
    }
}

/// Host-wide frame runner state.
#[derive(Debug, Default)]
pub(crate) struct FrameState {
    pub settings: FrameSettings,
    pub frame: u64,
    /// Load-order index the next frame starts at (the first mod deferred last frame).
    pub cursor: usize,
    pub mods: HashMap<String, ModFrameState>,
    pub frames_over_since_report: u64,
    pub deferred_since_report: u64,
    pub last_budget_report: u64,
}

impl FrameState {
    pub fn mod_state(&mut self, mod_id: &str) -> &mut ModFrameState {
        if !self.mods.contains_key(mod_id) {
            self.mods
                .insert(mod_id.to_owned(), ModFrameState::new(mod_id));
        }
        self.mods.get_mut(mod_id).expect("inserted above")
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
        let mut m = ModFrameState::new("slow");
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
        let mut m = ModFrameState::new("slow");
        let events: Vec<_> = (0..SLOW_RUNS_BEFORE_ACTION * 4)
            .filter_map(|_| m.record_run(Duration::from_millis(5), &s))
            .collect();
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(m.stats.interval, 1);
    }

    #[test]
    fn throttle_runs_every_nth_frame() {
        let mut m = ModFrameState::new("m");
        m.stats.interval = 4;
        let runs = (0..16).filter(|_| m.throttle_allows_run()).count();
        assert_eq!(runs, 4);
    }

    #[test]
    fn overrun_strikes_reset_after_a_quiet_window() {
        let mut m = ModFrameState::new("m");
        assert_eq!(m.record_overrun(10), 1);
        assert_eq!(m.record_overrun(20), 2);
        assert_eq!(m.record_overrun(20 + OVERRUN_STRIKE_WINDOW_FRAMES + 1), 1);
    }
}
