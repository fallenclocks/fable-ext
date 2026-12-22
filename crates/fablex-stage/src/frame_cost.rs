//! Self-test case `frame.cost`: what FableExt and the test mods cost per frame inside a real
//! game (`#283`).
//!
//! Once every other live case has a result, the case measures a run of frames as they are, then
//! the same number with all mods paused, in the same scene. Both numbers and the time between
//! frames go into the detail. Only FableExt's own time is judged: the time between frames
//! depends on the scene, the PC and the frame limit.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::bench::{Spread, MAX_TICK_COST};
use crate::selftest::{mark_started, ready_for_last, runtime_result, Status};

/// The case id.
pub const CASE: &str = "frame.cost";
/// Frames measured with mods running, and again with mods paused.
const FRAMES: usize = 180;
/// Frames ignored after each change.
const SETTLE_FRAMES: u32 = 20;

static MODS_PAUSED: AtomicBool = AtomicBool::new(false);
static STATE: Mutex<Option<State>> = Mutex::new(None);

/// `true` while the case measures frames without mods.
#[must_use]
pub fn mods_paused() -> bool {
    MODS_PAUSED.load(Ordering::Relaxed)
}

/// FableExt's time in one frame, and the time since the frame before.
type Sample = (Duration, Duration);

#[derive(Debug, Default)]
struct State {
    ignored: u32,
    with_mods: Vec<Sample>,
    paused: Vec<Sample>,
    last_frame: Option<Instant>,
}

impl State {
    /// Adds one frame. Returns `true` once both runs are complete.
    fn add(&mut self, sample: Sample) -> bool {
        if self.ignored < SETTLE_FRAMES {
            self.ignored += 1;
            return false;
        }
        if self.with_mods.len() < FRAMES {
            self.with_mods.push(sample);
            if self.with_mods.len() == FRAMES {
                self.ignored = 0;
            }
            return false;
        }
        self.paused.push(sample);
        self.paused.len() == FRAMES
    }

    fn wants_pause(&self) -> bool {
        self.with_mods.len() == FRAMES && self.paused.len() < FRAMES
    }

    fn result(self) -> (Status, String) {
        let own = |run: &[Sample]| Spread::of(run.iter().map(|s| s.0).collect());
        let between = |run: &[Sample]| Spread::of(run.iter().map(|s| s.1).collect());
        let (with_mods, paused) = (own(&self.with_mods), own(&self.paused));
        let limit_ms = MAX_TICK_COST.as_secs_f64() * 1000.0;
        let status = if with_mods.median_ms <= limit_ms {
            Status::Pass
        } else {
            Status::Fail
        };
        let detail = format!(
            "FableExt takes {:.3} ms per frame with the test mods ({:.3} ms at the 99th \
             percentile) and {:.3} ms with mods paused; a frame lasts {:.3} ms and {:.3} ms; \
             limit {limit_ms} ms",
            with_mods.median_ms,
            with_mods.p99_ms,
            paused.median_ms,
            between(&self.with_mods).median_ms,
            between(&self.paused).median_ms,
        );
        (status, detail)
    }
}

fn state() -> MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Feeds the time FableExt spent in this frame, without the self-test's own work.
pub fn selftest_step(own_time: Duration, frame: u64) {
    let mut slot = state();
    if slot.is_none() {
        if !ready_for_last(CASE) {
            return;
        }
        mark_started(CASE, frame);
    }
    let current = slot.get_or_insert_with(State::default);
    let now = Instant::now();
    let since_last = current.last_frame.replace(now).map(|last| now - last);
    let done = since_last.is_some_and(|time| current.add((own_time, time)));
    MODS_PAUSED.store(current.wants_pause(), Ordering::Relaxed);
    if done {
        if let Some(finished) = slot.take() {
            let (status, detail) = finished.result();
            runtime_result(CASE, status, &detail, frame);
        }
    }
}

/// Lets the mods run again when the self-test stops early.
pub fn reset() {
    MODS_PAUSED.store(false, Ordering::Relaxed);
    *state() = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_with_mods_first_and_paused_second() {
        let mut state = State::default();
        let frame = Duration::from_millis(16);
        let mut paused_frames = 0;
        for n in 0.. {
            let own = if state.wants_pause() {
                paused_frames += 1;
                Duration::from_micros(100)
            } else {
                Duration::from_micros(700)
            };
            if state.add((own, frame)) {
                break;
            }
            assert!(n < 1000, "never finished");
        }
        assert_eq!(paused_frames, FRAMES + SETTLE_FRAMES as usize);
        assert!(!state.wants_pause(), "mods run again after the last frame");
        let (status, detail) = state.result();
        assert_eq!(status, Status::Pass);
        assert!(detail.contains("0.700 ms per frame with the test mods"));
        assert!(detail.contains("0.100 ms with mods paused"));
    }

    #[test]
    fn a_heavy_tick_fails() {
        let mut state = State::default();
        while !state.add((Duration::from_millis(5), Duration::from_millis(16))) {}
        assert_eq!(state.result().0, Status::Fail);
    }
}
