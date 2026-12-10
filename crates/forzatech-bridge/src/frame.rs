//! Frame and process-exit callbacks driven by the game's own `Present` and `ExitProcess`.
//!
//! The Win32 detours call [`on_present`] once per presented frame (outside nested Present
//! calls) and [`on_process_exit`] once before the process exits. The runtime registers what
//! should happen through [`set_frame_callback`] and [`set_exit_callback`]. Everything here is
//! plain Rust so it is unit-tested on any OS; tests drive it by calling [`on_present`].

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

/// Called once per presented frame with the seconds since the previous frame.
pub type FrameCallback = Arc<dyn Fn(f32) + Send + Sync>;
/// Called once before the process exits.
pub type ExitCallback = Arc<dyn Fn() + Send + Sync>;

/// Upper bound for one frame's delta, so a long stall (loading screen, debugger, alt-tab) does
/// not hand scripts a huge time step.
pub const MAX_FRAME_DT_SECONDS: f32 = 0.25;

static FRAME_CALLBACK: RwLock<Option<FrameCallback>> = RwLock::new(None);
static EXIT_CALLBACK: RwLock<Option<ExitCallback>> = RwLock::new(None);
static LAST_PRESENT: Mutex<Option<Instant>> = Mutex::new(None);
static FRAMES_PRESENTED: AtomicU64 = AtomicU64::new(0);
static IN_FRAME_CALLBACK: AtomicBool = AtomicBool::new(false);
static EXIT_FIRED: AtomicBool = AtomicBool::new(false);

/// Installs (or with `None`, removes) the per-frame callback.
pub fn set_frame_callback(cb: Option<FrameCallback>) {
    *FRAME_CALLBACK.write().unwrap_or_else(|e| e.into_inner()) = cb;
}

/// Installs (or with `None`, removes) the process-exit callback.
pub fn set_exit_callback(cb: Option<ExitCallback>) {
    *EXIT_CALLBACK.write().unwrap_or_else(|e| e.into_inner()) = cb;
    EXIT_FIRED.store(false, Ordering::Release);
}

/// Number of frames presented since the process started (counts frames with no callback too).
#[must_use]
pub fn frames_presented() -> u64 {
    FRAMES_PRESENTED.load(Ordering::Acquire)
}

/// Called by the Present detours. Computes the frame delta and runs the frame callback.
///
/// Re-entrant calls (a callback that somehow presents) and panics are swallowed, since this
/// runs on the game's render thread and must never unwind into it.
pub fn on_present() {
    let now = Instant::now();
    let dt = {
        let mut last = LAST_PRESENT.lock().unwrap_or_else(|e| e.into_inner());
        let dt = last.map_or(0.0, |prev| now.duration_since(prev).as_secs_f32());
        *last = Some(now);
        dt.clamp(0.0, MAX_FRAME_DT_SECONDS)
    };
    FRAMES_PRESENTED.fetch_add(1, Ordering::AcqRel);

    if IN_FRAME_CALLBACK.swap(true, Ordering::AcqRel) {
        return;
    }
    let cb = FRAME_CALLBACK
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let Some(cb) = cb {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cb(dt)));
    }
    IN_FRAME_CALLBACK.store(false, Ordering::Release);
}

/// Exit code the game passed to `ExitProcess`, once the detour has seen it.
static EXIT_CODE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);

/// Records the code the game passed to `ExitProcess` (called by the detour).
pub fn record_exit_code(code: u32) {
    EXIT_CODE.store(u64::from(code), Ordering::Release);
}

/// The code the game passed to `ExitProcess`, if it went through the hook.
#[must_use]
pub fn exit_code() -> Option<u32> {
    u32::try_from(EXIT_CODE.load(Ordering::Acquire)).ok()
}

/// Called by the `ExitProcess` detour (and safe to call from anywhere). Runs the exit callback
/// at most once per registration.
pub fn on_process_exit() {
    if EXIT_FIRED.swap(true, Ordering::AcqRel) {
        return;
    }
    let cb = EXIT_CALLBACK
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let Some(cb) = cb {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cb()));
    }
}

/// Serializes tests (here and in other crates) that touch the process-wide frame state.
#[doc(hidden)]
pub static TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    #[test]
    fn frame_callback_gets_clamped_deltas_and_survives_panics() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen2 = Arc::clone(&seen);
        set_frame_callback(Some(Arc::new(move |dt| {
            seen2.lock().unwrap().push(dt);
            if seen2.lock().unwrap().len() == 2 {
                panic!("callback panic must not escape on_present");
            }
        })));
        *LAST_PRESENT.lock().unwrap() = None;
        let before = frames_presented();
        on_present();
        std::thread::sleep(std::time::Duration::from_millis(5));
        on_present();
        on_present();
        assert_eq!(frames_presented() - before, 3);
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[0], 0.0);
        assert!(seen[1] > 0.0 && seen[1] <= MAX_FRAME_DT_SECONDS);
        set_frame_callback(None);
        on_present();
    }

    #[test]
    fn exit_callback_runs_once_per_registration() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let count = Arc::new(AtomicUsize::new(0));
        let c = Arc::clone(&count);
        set_exit_callback(Some(Arc::new(move || {
            c.fetch_add(1, Ordering::SeqCst);
        })));
        on_process_exit();
        on_process_exit();
        assert_eq!(count.load(Ordering::SeqCst), 1);
        set_exit_callback(None);
    }
}
