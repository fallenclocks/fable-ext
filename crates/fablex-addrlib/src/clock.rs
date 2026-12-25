//! Works out time skips from the in-game clock.
//!
//! The ID table only says where the clock is. A skip (sleeping, waiting, fast travel) is the
//! clock moving on much faster than it does in play, either in one step or as a quick time
//! lapse. The clock cannot say what caused it, so the reason is always
//! [`TimeSkipReason::Other`].

use fablex_bridge_api::{TimeSkip, TimeSkipReason};

/// The fastest the clock may run in normal play, in game hours per real second: 600 times
/// real time, a whole day in under two and a half minutes.
const MAX_PLAY_SPEED: f64 = 600.0 / 3600.0;
/// Shortest skip that is reported, in game hours.
const MIN_SKIP_HOURS: f64 = 0.25;
/// Real seconds without another jump after which a skip is over.
const SETTLE_SECONDS: f64 = 0.5;
/// Longest real time one look can count for. A loading screen of a minute must not make a
/// jump of hours look like normal play.
const MAX_GAP_SECONDS: f64 = 2.0;

/// Looks at the clock once per frame and reports each jump once.
#[derive(Debug, Default)]
pub(crate) struct SkipWatch {
    /// The clock at the last look.
    last: Option<f64>,
    /// Game hours that normal play cannot explain. Drains at [`MAX_PLAY_SPEED`].
    excess: f64,
    /// The clock when `excess` was last zero.
    from: f64,
    /// The highest `excess` of the running skip, and the clock at that moment.
    peak: f64,
    to: f64,
    /// Real seconds since `peak` last rose.
    quiet: f64,
}

impl SkipWatch {
    /// Starts over, for example because another save was loaded.
    pub fn forget(&mut self) {
        *self = Self::default();
    }

    /// Takes the clock in game hours, `dt` real seconds after the last call. `step` is the
    /// smallest amount the clock can move by, such as 1 for a clock that counts whole hours.
    pub fn look(&mut self, clock: f64, dt: f64, step: f64) -> Option<TimeSkip> {
        let last = match self.last {
            // Time only runs backward when another save is loaded.
            Some(last) if clock >= last => last,
            _ => {
                *self = Self {
                    last: Some(clock),
                    from: clock,
                    ..Self::default()
                };
                return None;
            }
        };
        self.last = Some(clock);
        let dt = dt.clamp(0.0, MAX_GAP_SECONDS);
        self.excess += (clock - last) - dt * MAX_PLAY_SPEED;
        if self.excess > self.peak {
            self.peak = self.excess;
            self.to = clock;
            self.quiet = 0.0;
        } else {
            self.quiet += dt;
        }
        let over = self.peak >= MIN_SKIP_HOURS + step && self.quiet >= SETTLE_SECONDS;
        let skip = over.then_some(TimeSkip {
            from_hours: self.from,
            to_hours: self.to,
            reason: TimeSkipReason::Other,
        });
        // A skip in progress may drain to zero before it has settled only when it is short.
        if over || self.excess <= 0.0 {
            self.excess = 0.0;
            self.peak = 0.0;
            self.quiet = 0.0;
            self.from = clock;
        }
        skip
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: f64 = 1.0 / 60.0;

    /// Runs `seconds` of frames in which the clock moves by `speed` times real time.
    fn play(watch: &mut SkipWatch, clock: &mut f64, seconds: f64, speed: f64) -> Vec<(f64, f64)> {
        (0..(seconds / FRAME).round() as u32)
            .filter_map(|_| {
                *clock += speed * FRAME / 3600.0;
                watch.look(*clock, FRAME, 0.0)
            })
            .map(|s| (s.from_hours, s.to_hours))
            .collect()
    }

    #[test]
    fn normal_play_is_never_a_skip() {
        for speed in [0.0, 1.0, 60.0, 599.0] {
            let (mut watch, mut clock) = (SkipWatch::default(), 100.0);
            assert_eq!(play(&mut watch, &mut clock, 120.0, speed), []);
        }
    }

    #[test]
    fn a_jump_is_reported_once_with_its_ends() {
        let (mut watch, mut clock) = (SkipWatch::default(), 100.0);
        play(&mut watch, &mut clock, 5.0, 60.0);
        let before = clock;
        clock += 8.0;
        let seen = play(&mut watch, &mut clock, 30.0, 60.0);
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert!((seen[0].0 - before).abs() < 0.001, "{seen:?}");
        assert!((seen[0].1 - before - 8.0).abs() < 0.001, "{seen:?}");

        // A second one straight after the first is its own event.
        clock += 1.0;
        assert_eq!(play(&mut watch, &mut clock, 30.0, 60.0).len(), 1);
    }

    #[test]
    fn a_time_lapse_is_one_skip() {
        let (mut watch, mut clock) = (SkipWatch::default(), 0.0);
        play(&mut watch, &mut clock, 1.0, 30.0);
        let start = clock;
        // 8 hours in 4 seconds.
        assert_eq!(play(&mut watch, &mut clock, 4.0, 7200.0), []);
        let seen = play(&mut watch, &mut clock, 1.0, 30.0);
        assert_eq!(seen.len(), 1);
        assert!((seen[0].0 - start).abs() < 0.01 && (seen[0].1 - start - 8.0).abs() < 0.01);
    }

    #[test]
    fn a_jump_behind_a_long_loading_screen_counts() {
        let mut watch = SkipWatch::default();
        watch.look(10.0, 0.0, 0.0);
        assert_eq!(watch.look(13.0, 60.0, 0.0), None);
        let skip = watch.look(13.0, 1.0, 0.0).unwrap();
        assert_eq!((skip.from_hours, skip.to_hours), (10.0, 13.0));
        assert_eq!(skip.reason, TimeSkipReason::Other);
    }

    #[test]
    fn a_clock_that_counts_whole_hours_ticks_without_a_skip() {
        let mut watch = SkipWatch::default();
        let mut seen = Vec::new();
        // One hour per real minute, then a jump of three.
        for second in 0..600 {
            let jump = if second >= 300 { 3.0 } else { 0.0 };
            seen.extend(watch.look(f64::from(second / 60) + jump, 1.0, 1.0));
        }
        assert_eq!(seen.len(), 1);
        assert_eq!((seen[0].from_hours, seen[0].to_hours), (4.0, 8.0));
    }

    #[test]
    fn another_save_is_not_a_skip() {
        let mut watch = SkipWatch::default();
        watch.look(50.0, FRAME, 0.0);
        // Backward: an older save.
        assert_eq!(watch.look(20.0, 1.0, 0.0), None);
        assert_eq!(watch.look(20.0, 1.0, 0.0), None);
        // Forward: only the runtime knows, and says so.
        watch.forget();
        assert_eq!(watch.look(90.0, 1.0, 0.0), None);
        assert_eq!(watch.look(90.0, 1.0, 0.0), None);
    }
}
