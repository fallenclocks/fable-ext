//! Where the time goes outside Lua (`#291`): time spent in native plugins per frame and
//! start-up step durations.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// `component` of every start-up step line in `fablex.jsonl`.
pub const TIMING_COMPONENT: &str = "fablex-timing";

/// Slow frames in a row before a native plugin is reported (`FX-W413`), as for Lua mods.
const SLOW_FRAMES_BEFORE_WARN: u32 = 120;

/// Weight of the newest frame in the moving average, as for Lua mods.
const AVG_WEIGHT: f64 = 0.1;

/// Time FableExt spent calling one mod's native plugins.
///
/// `avg_ms`, `peak_ms` and `last_ms` are per frame: `on_tick`, frame tasks, event callbacks,
/// interface calls, pipeline handlers and lease callbacks together. Time inside the plugin's
/// own hooks is not included, because the game calls those directly.
#[derive(Debug, Clone, Default)]
pub struct NativeTickStats {
    /// Moving average per frame in milliseconds.
    pub avg_ms: f64,
    /// Worst single frame in milliseconds.
    pub peak_ms: f64,
    /// Most recent frame in milliseconds.
    pub last_ms: f64,
    /// Frames measured.
    pub frames: u64,
    /// Slowest single call in milliseconds.
    pub slowest_call_ms: f64,
    /// What the slowest single call was, for example `on_tick` or `event weather.changed`.
    pub slowest_call: String,
    frame_total: Duration,
    slow_frames: u32,
    warned: bool,
}

/// Timings by mod ID, shared by the plugin manager, the console and the F10 Mod Profiler.
pub type NativeTimings = Arc<Mutex<BTreeMap<String, NativeTickStats>>>;

thread_local! {
    /// Time spent in calls nested inside the current one, so a plugin that triggers another
    /// plugin's callback is not charged for it.
    static NESTED: Cell<Duration> = const { Cell::new(Duration::ZERO) };
}

/// Runs one call into a plugin of `mod_id` and adds its time to that mod's current frame.
/// `label` names the call and is only evaluated for a new slowest call.
pub(crate) fn timed_native_call<R>(
    timings: &NativeTimings,
    mod_id: &str,
    label: impl FnOnce() -> String,
    call: impl FnOnce() -> R,
) -> R {
    let outer_nested = NESTED.replace(Duration::ZERO);
    let started = Instant::now();
    let result = call();
    let total = started.elapsed();
    let own = total.saturating_sub(NESTED.get());
    NESTED.set(outer_nested.saturating_add(total));

    let mut map = timings.lock().unwrap_or_else(|e| e.into_inner());
    if !map.contains_key(mod_id) {
        map.insert(mod_id.to_owned(), NativeTickStats::default());
    }
    if let Some(stats) = map.get_mut(mod_id) {
        stats.frame_total += own;
        let own_ms = ms(own);
        if own_ms > stats.slowest_call_ms {
            stats.slowest_call_ms = own_ms;
            stats.slowest_call = label();
        }
    }
    result
}

/// Closes the current frame for every mod. Returns the mods that have now stayed above
/// `slow_mod` for long enough to report, each once per session, with their average in
/// milliseconds. A zero `slow_mod` reports nothing.
pub(crate) fn finish_frame(timings: &NativeTimings, slow_mod: Duration) -> Vec<(String, f64)> {
    let mut slow = Vec::new();
    let mut map = timings.lock().unwrap_or_else(|e| e.into_inner());
    for (mod_id, stats) in map.iter_mut() {
        let frame_ms = ms(std::mem::take(&mut stats.frame_total));
        stats.last_ms = frame_ms;
        stats.peak_ms = stats.peak_ms.max(frame_ms);
        stats.avg_ms = if stats.frames == 0 {
            frame_ms
        } else {
            stats.avg_ms + AVG_WEIGHT * (frame_ms - stats.avg_ms)
        };
        stats.frames += 1;
        if slow_mod.is_zero() || stats.avg_ms <= ms(slow_mod) {
            stats.slow_frames = 0;
            continue;
        }
        stats.slow_frames = stats.slow_frames.saturating_add(1);
        if !stats.warned && stats.slow_frames >= SLOW_FRAMES_BEFORE_WARN {
            stats.warned = true;
            slow.push((mod_id.clone(), stats.avg_ms));
        }
    }
    slow
}

/// Milliseconds as a float.
pub(crate) fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// The log line for one start-up step. `fablex doctor` reads these back.
pub(crate) fn startup_step_line(step: &str, mod_id: Option<&str>, took: Duration) -> String {
    let took_ms = (ms(took) * 100.0).round() / 100.0;
    let mut line = serde_json::json!({
        "level": "info",
        "component": TIMING_COMPONENT,
        "message": match mod_id {
            Some(id) => format!("{step} of '{id}' took {took_ms} ms"),
            None => format!("{step} took {took_ms} ms"),
        },
        "step": step,
        "ms": took_ms,
    });
    if let Some(id) = mod_id {
        line["mod_id"] = serde_json::Value::from(id);
    }
    line.to_string()
}

/// How long this process has been running. `None` where the system does not say.
#[cfg(windows)]
#[allow(unsafe_code)]
pub(crate) fn process_age() -> Option<Duration> {
    use core::ffi::c_void;
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    impl FileTime {
        const fn ticks(self) -> u64 {
            ((self.high as u64) << 32) | self.low as u64
        }
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn GetProcessTimes(
            process: *mut c_void,
            created: *mut FileTime,
            exited: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        fn GetSystemTimeAsFileTime(now: *mut FileTime);
    }
    let mut created = FileTime::default();
    let mut unused = [FileTime::default(); 3];
    let mut now = FileTime::default();
    let [exited, kernel, user] = &mut unused;
    // SAFETY: every pointer is to a live local with the layout Windows documents, and the
    // pseudo handle from `GetCurrentProcess` is always valid.
    let ok = unsafe {
        GetSystemTimeAsFileTime(&mut now);
        GetProcessTimes(GetCurrentProcess(), &mut created, exited, kernel, user)
    };
    // FILETIME counts 100 ns ticks.
    (ok != 0)
        .then(|| now.ticks().checked_sub(created.ticks()))
        .flatten()
        .map(|ticks| Duration::from_nanos(ticks.saturating_mul(100)))
}

/// How long this process has been running. `None` where the system does not say.
#[cfg(not(windows))]
pub(crate) const fn process_age() -> Option<Duration> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const SLOW: Duration = Duration::from_millis(1);

    fn spend(timings: &NativeTimings, mod_id: &str, took: Duration) {
        timed_native_call(
            timings,
            mod_id,
            || "on_tick".to_owned(),
            || std::thread::sleep(took),
        );
    }

    #[test]
    fn calls_in_one_frame_add_up_and_the_slowest_is_named() {
        let timings = NativeTimings::default();
        spend(&timings, "a", Duration::from_millis(2));
        timed_native_call(
            &timings,
            "a",
            || "event x".to_owned(),
            // Far above the first call: a busy machine, or Miri, can stretch that one by several ms.
            || std::thread::sleep(Duration::from_millis(100)),
        );
        assert!(finish_frame(&timings, SLOW).is_empty());
        let map = timings.lock().unwrap();
        let a = &map["a"];
        assert!(a.last_ms >= 102.0, "{a:?}");
        assert!(a.slowest_call_ms >= 100.0, "{a:?}");
        assert!(a.slowest_call_ms < a.last_ms, "{a:?}");
        assert_eq!(a.slowest_call, "event x");
        assert_eq!(a.frames, 1);
    }

    #[test]
    fn a_plugin_is_not_charged_for_another_plugin_it_calls() {
        let timings = NativeTimings::default();
        timed_native_call(
            &timings,
            "caller",
            || "on_tick".to_owned(),
            || spend(&timings, "callee", Duration::from_millis(30)),
        );
        finish_frame(&timings, SLOW);
        let map = timings.lock().unwrap();
        assert!(map["callee"].last_ms >= 30.0);
        assert!(map["caller"].last_ms < 15.0, "{:?}", map["caller"]);
    }

    #[test]
    fn a_plugin_that_stays_slow_is_reported_once() {
        let timings = NativeTimings::default();
        let frame = |took: Duration, slow_mod| {
            timings
                .lock()
                .unwrap()
                .entry("a".to_owned())
                .or_default()
                .frame_total = took;
            finish_frame(&timings, slow_mod)
        };
        let busy = Duration::from_millis(3);
        for _ in 1..SLOW_FRAMES_BEFORE_WARN {
            assert!(frame(busy, SLOW).is_empty());
        }
        let slow = frame(busy, SLOW);
        assert_eq!(slow.len(), 1);
        assert_eq!(slow[0].0, "a");
        assert!((slow[0].1 - 3.0).abs() < 0.01, "{slow:?}");
        for _ in 0..500 {
            assert!(frame(busy, SLOW).is_empty());
        }
    }

    #[test]
    fn spikes_and_a_zero_threshold_report_nothing() {
        for (slow_mod, spike_every) in [(SLOW, 20), (Duration::ZERO, 1)] {
            let timings = NativeTimings::default();
            for i in 0..1000 {
                timings
                    .lock()
                    .unwrap()
                    .entry("a".to_owned())
                    .or_default()
                    .frame_total = Duration::from_millis(if i % spike_every == 0 { 5 } else { 0 });
                assert!(finish_frame(&timings, slow_mod).is_empty());
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn process_age_grows() {
        let first = process_age().unwrap();
        std::thread::sleep(Duration::from_millis(40));
        assert!(process_age().unwrap() > first);
    }
}
