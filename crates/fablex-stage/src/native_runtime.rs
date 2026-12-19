//! Unified SEH guard, per-plugin frame timing (`#291`), and thread-safe frame-thread
//! callback/event dispatch (`#292`) for Tier 3 native plugins.

#![allow(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::{c_void, CStr, CString};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use fablex_abi::{FablexFrameTaskFn, FablexStatus};
use fablex_script::NativePerfEntry;

/// Default maximum queued `run_on_frame_thread` callbacks per native plugin (`#292`).
pub const DEFAULT_MAX_FRAME_TASKS_PER_MOD: usize = 2_048;

/// Default maximum queued off-frame `emit_event` messages across the runtime (`#292`).
pub const DEFAULT_MAX_QUEUED_EVENTS: usize = 4_096;

/// Default slow-mod warning threshold in microseconds (1 ms, matching `[lua] slow_mod_ms`).
pub const DEFAULT_NATIVE_SLOW_MOD_US: u64 = 1_000;

/// Consecutive slow frames before a native plugin emits `FX-W413` (matches Lua's 120 runs).
pub const DEFAULT_NATIVE_SLOW_RUNS_BEFORE_WARN: u32 = 120;

/// Weight of the newest frame sample in the moving average (matches `fablex-script`).
const AVG_WEIGHT: f64 = 0.1;

#[cfg(windows)]
extern "C" {
    fn fablex_seh_call_ptr1(
        mod_id: *const core::ffi::c_char,
        site: *const core::ffi::c_char,
        fn_ptr: Option<unsafe extern "C" fn(*mut c_void) -> i32>,
        ctx: *mut c_void,
    ) -> i32;
}

/// Native plugin calls go through Sledgehammer's SEH guard (`sh_seh_*`) on
/// `[core] runtime = "sledgehammer"`, so faults reach Sledgehammer's crashwatch, and
/// through FableExt's own (`fablex_seh_*`) otherwise.
#[cfg(windows)]
fn sledgehammer_guards() -> bool {
    crate::core_runtime::active_runs_on_sledgehammer(crate::SledgehammerPart::Seh)
}

/// Unified host-to-native call boundary (`#291`): enters a crash breadcrumb, runs `func`
/// inside the MSVC C SEH attribution shim (Windows) and a Rust panic guard, measures wall
/// time with [`Instant`], and records the elapsed time into `perf` for `mod_id` and `site`.
///
/// Every call from FableExt into a Tier 3 native plugin (`fablex_plugin_entry`, `on_register`,
/// `on_world_pre_init`, `on_world_ready`, `on_tick`, `on_unload`, `run_on_frame_thread` tasks,
/// event subscribers, interface `invoke_fn`, pipeline callbacks, and lease callbacks) MUST go
/// through this helper so faults are always attributed and per-plugin timing is always tracked.
pub(crate) fn guard_and_time_native_call<F>(
    mod_id: &str,
    mod_id_c: Option<&CStr>,
    site: &str,
    site_c: Option<&CStr>,
    perf: Option<&NativePerfTracker>,
    func: F,
) -> i32
where
    F: FnOnce() -> i32,
{
    let mod_ix = fablex_bridge_api::breadcrumbs::mod_index(mod_id);
    let site_id = fablex_bridge_api::breadcrumbs::intern_site(site);
    let _crumb = fablex_bridge_api::breadcrumbs::CrumbGuard::enter_global(
        fablex_bridge_api::breadcrumbs::Boundary::NativeCallback,
        fablex_bridge_api::breadcrumbs::Mark {
            mod_ix,
            site: site_id,
            frame: fablex_bridge_api::breadcrumbs::current_frame(),
            t_us: fablex_bridge_api::breadcrumbs::now_us(),
            arg: 0,
        },
    );

    unsafe extern "C" fn trampoline<F: FnOnce() -> i32>(raw: *mut c_void) -> i32 {
        // SAFETY: `raw` points to the caller's stack-local `Option<F>` for this single call.
        let slot = unsafe { &mut *raw.cast::<Option<F>>() };
        let Some(f) = slot.take() else {
            return FablexStatus::ErrInternal.as_i32();
        };
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
            .unwrap_or(FablexStatus::ErrInternal.as_i32())
    }

    let mut slot = Some(func);
    let start = Instant::now();

    #[cfg(windows)]
    let rc = {
        let owned_mod_c;
        let mod_c = match mod_id_c {
            Some(c) => c,
            None => {
                owned_mod_c = sanitize_cstr(mod_id);
                owned_mod_c.as_c_str()
            }
        };
        let owned_site_c;
        let site_c_ref = match site_c {
            Some(c) => c,
            None => {
                owned_site_c = sanitize_cstr(site);
                owned_site_c.as_c_str()
            }
        };
        let raw_slot = (&mut slot as *mut Option<F>).cast::<c_void>();
        if sledgehammer_guards() {
            // SAFETY: `trampoline::<F>` runs once against stack-local `slot` under SEH.
            unsafe { sledgehammer_seh::call_ptr1(mod_c, site_c_ref, trampoline::<F>, raw_slot) }
        } else {
            // SAFETY: `trampoline::<F>` runs once against stack-local `slot` under SEH.
            unsafe {
                fablex_seh_call_ptr1(
                    mod_c.as_ptr(),
                    site_c_ref.as_ptr(),
                    Some(trampoline::<F>),
                    raw_slot,
                )
            }
        }
    };

    #[cfg(not(windows))]
    let rc = {
        let _ = (mod_id_c, site_c);
        let raw_slot = (&mut slot as *mut Option<F>).cast::<c_void>();
        // SAFETY: `trampoline::<F>` runs once against stack-local `slot` inside `catch_unwind`.
        unsafe { trampoline::<F>(raw_slot) }
    };

    let elapsed = start.elapsed();
    if let Some(tracker) = perf {
        tracker.record_call(mod_id, site, elapsed);
    }
    rc
}

/// Converts an arbitrary UTF-8 string into a NUL-free [`CString`] for SEH attribution.
pub(crate) fn sanitize_cstr(s: &str) -> CString {
    if let Ok(c) = CString::new(s) {
        return c;
    }
    let clean: String = s
        .chars()
        .map(|ch| if ch == '\0' { '?' } else { ch })
        .collect();
    CString::new(clean).unwrap_or_else(|_| CString::new("native").expect("static cstr"))
}

#[derive(Debug, Default, Clone)]
struct NativeModPerf {
    /// Nanoseconds spent across all host-to-plugin calls for this mod during the current frame.
    frame_accum_ns: u64,
    avg_us: f64,
    last_us: f64,
    peak_us: f64,
    runs: u64,
    slowest_call_us: f64,
    slowest_site: String,
    slow_runs: u32,
    warned: bool,
}

/// Per-native-plugin frame and call-site performance tracker (`#291`).
#[derive(Debug)]
pub struct NativePerfTracker {
    mods: Mutex<BTreeMap<String, NativeModPerf>>,
    slow_threshold_us: AtomicU64,
    slow_runs_before_warn: AtomicU32,
}

impl Default for NativePerfTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl NativePerfTracker {
    /// Creates an empty tracker with default slow-mod warning thresholds.
    #[must_use]
    pub fn new() -> Self {
        Self {
            mods: Mutex::new(BTreeMap::new()),
            slow_threshold_us: AtomicU64::new(DEFAULT_NATIVE_SLOW_MOD_US),
            slow_runs_before_warn: AtomicU32::new(DEFAULT_NATIVE_SLOW_RUNS_BEFORE_WARN),
        }
    }

    /// Configures the slow-mod warning threshold (`Duration::ZERO` disables `FX-W413`).
    pub fn set_slow_threshold(&self, threshold: Duration) {
        let us = threshold.as_micros().min(u128::from(u64::MAX)) as u64;
        self.slow_threshold_us.store(us, Ordering::Release);
    }

    /// Configures how many consecutive slow frames trigger `FX-W413`.
    pub fn set_slow_runs_before_warn(&self, runs: u32) {
        self.slow_runs_before_warn
            .store(runs.max(1), Ordering::Release);
    }

    /// Ensures `mod_id` appears in `perf` even before its first slow call.
    pub fn register_mod(&self, mod_id: &str) {
        let mut guard = self.mods.lock().unwrap_or_else(|e| e.into_inner());
        guard.entry(mod_id.to_owned()).or_default();
    }

    /// Removes `mod_id` when unloaded.
    pub fn remove_mod(&self, mod_id: &str) {
        let mut guard = self.mods.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(mod_id);
    }

    /// Records the wall time of a single host-to-native call at `site`.
    pub fn record_call(&self, mod_id: &str, site: &str, elapsed: Duration) {
        let ns = elapsed.as_nanos().min(u128::from(u64::MAX)) as u64;
        let us = ns as f64 / 1_000.0;
        let mut guard = self.mods.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.entry(mod_id.to_owned()).or_default();
        entry.frame_accum_ns = entry.frame_accum_ns.saturating_add(ns);
        if us >= entry.slowest_call_us {
            entry.slowest_call_us = us;
            if entry.slowest_site != site {
                entry.slowest_site.clear();
                entry.slowest_site.push_str(site);
            }
        }
    }

    /// Closes out one frame for `mod_id`, updating avg/last/peak and returning `Some(avg_ms)`
    /// once when the plugin has stayed above the slow-mod threshold (`FX-W413`, warn only).
    pub fn finish_frame_for_mod(&self, mod_id: &str) -> Option<f64> {
        let threshold_us = self.slow_threshold_us.load(Ordering::Acquire);
        let needed = self.slow_runs_before_warn.load(Ordering::Acquire);
        let mut guard = self.mods.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.entry(mod_id.to_owned()).or_default();
        let frame_ns = entry.frame_accum_ns;
        entry.frame_accum_ns = 0;

        let sample_us = frame_ns as f64 / 1_000.0;
        entry.runs = entry.runs.saturating_add(1);
        entry.last_us = sample_us;
        if sample_us > entry.peak_us {
            entry.peak_us = sample_us;
        }
        entry.avg_us = if entry.runs == 1 {
            sample_us
        } else {
            entry.avg_us * (1.0 - AVG_WEIGHT) + sample_us * AVG_WEIGHT
        };

        if threshold_us > 0 && entry.avg_us > threshold_us as f64 {
            entry.slow_runs = entry.slow_runs.saturating_add(1);
            if !entry.warned && entry.slow_runs >= needed {
                entry.warned = true;
                return Some(entry.avg_us / 1_000.0);
            }
        } else {
            entry.slow_runs = 0;
        }
        None
    }

    /// Returns a snapshot of every tracked native plugin for the console's `perf` command.
    #[must_use]
    pub fn snapshot(&self) -> Vec<NativePerfEntry> {
        let guard = self.mods.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .iter()
            .map(|(mod_id, st)| NativePerfEntry {
                mod_id: mod_id.clone(),
                avg_ms: st.avg_us / 1_000.0,
                last_ms: st.last_us / 1_000.0,
                peak_ms: st.peak_us / 1_000.0,
                runs: st.runs,
                slowest_call_ms: st.slowest_call_us / 1_000.0,
                slowest_site: st.slowest_site.clone(),
            })
            .collect()
    }
}

/// One queued callback from `FablexHostApi::run_on_frame_thread` (`#292`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct QueuedFrameTask {
    pub callback: unsafe extern "C" fn(*mut c_void),
    pub user_data: usize,
}

/// One queued off-frame `emit_event` payload (`#292`).
#[derive(Debug, Clone)]
pub(crate) struct QueuedEvent {
    pub topic: String,
    pub payload: serde_json::Value,
}

/// Thread-safe queue decoupled from the runtime lock for `run_on_frame_thread` callbacks
/// and off-frame `emit_event` calls (`#292`).
#[derive(Debug)]
pub struct NativeFrameQueue {
    frame_thread: RwLock<Option<ThreadId>>,
    active_mods: Mutex<BTreeSet<String>>,
    tasks: Mutex<BTreeMap<String, VecDeque<QueuedFrameTask>>>,
    events: Mutex<VecDeque<QueuedEvent>>,
    max_tasks_per_mod: AtomicU32,
}

impl Default for NativeFrameQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl NativeFrameQueue {
    /// Creates an empty queue, recording the current thread as the initial frame thread.
    #[must_use]
    pub fn new() -> Self {
        Self {
            frame_thread: RwLock::new(Some(std::thread::current().id())),
            active_mods: Mutex::new(BTreeSet::new()),
            tasks: Mutex::new(BTreeMap::new()),
            events: Mutex::new(VecDeque::new()),
            max_tasks_per_mod: AtomicU32::new(DEFAULT_MAX_FRAME_TASKS_PER_MOD as u32),
        }
    }

    /// Updates the recorded frame thread ID (called on each tick and at Stage 1 boot).
    pub fn set_frame_thread(&self, id: ThreadId) {
        let mut guard = self.frame_thread.write().unwrap_or_else(|e| e.into_inner());
        *guard = Some(id);
    }

    /// Returns `true` when the calling thread is FableExt's recorded frame thread.
    #[must_use]
    pub fn is_frame_thread(&self) -> bool {
        let guard = self.frame_thread.read().unwrap_or_else(|e| e.into_inner());
        *guard == Some(std::thread::current().id())
    }

    /// Overrides the per-mod task queue cap (for tests).
    pub fn set_max_tasks_per_mod(&self, cap: usize) {
        self.max_tasks_per_mod
            .store(cap.clamp(1, u32::MAX as usize) as u32, Ordering::Release);
    }

    /// Marks `mod_id` eligible to enqueue frame-thread tasks.
    pub fn mark_mod_active(&self, mod_id: &str) {
        self.active_mods
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(mod_id.to_owned());
    }

    /// Marks `mod_id` inactive and discards all of its queued tasks without running them.
    pub fn drop_mod(&self, mod_id: &str) {
        self.active_mods
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(mod_id);
        self.tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(mod_id);
    }

    /// Discards every queued task and event without running them (used on shutdown).
    pub fn clear_all(&self) {
        self.active_mods
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.tasks.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// Enqueues a callback for `mod_id` to run at the start of the next tick.
    pub fn enqueue_task(
        &self,
        mod_id: &str,
        callback: FablexFrameTaskFn,
        user_data: *mut c_void,
    ) -> FablexStatus {
        let Some(cb) = callback else {
            return FablexStatus::ErrInvalidArg;
        };
        if mod_id.is_empty() {
            return FablexStatus::ErrInvalidArg;
        }
        {
            let active = self.active_mods.lock().unwrap_or_else(|e| e.into_inner());
            if !active.contains(mod_id) {
                return FablexStatus::ErrNotFound;
            }
        }
        let cap = self.max_tasks_per_mod.load(Ordering::Acquire) as usize;
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        let queue = tasks.entry(mod_id.to_owned()).or_default();
        if queue.len() >= cap {
            return FablexStatus::ErrQuotaExceeded;
        }
        queue.push_back(QueuedFrameTask {
            callback: cb,
            user_data: user_data as usize,
        });
        FablexStatus::Ok
    }

    /// Drains the current batch of queued tasks for `mod_id` in FIFO order.
    pub(crate) fn drain_tasks_for_mod(&self, mod_id: &str) -> Vec<QueuedFrameTask> {
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        let Some(queue) = tasks.get_mut(mod_id) else {
            return Vec::new();
        };
        queue.drain(..).collect()
    }

    /// Enqueues an off-frame `emit_event` for delivery at the start of the next frame tick.
    pub fn enqueue_event(&self, topic: String, payload: serde_json::Value) -> FablexStatus {
        let mut events = self.events.lock().unwrap_or_else(|e| e.into_inner());
        if events.len() >= DEFAULT_MAX_QUEUED_EVENTS {
            return FablexStatus::ErrQuotaExceeded;
        }
        events.push_back(QueuedEvent { topic, payload });
        FablexStatus::Ok
    }

    /// Drains all queued off-frame events in FIFO order.
    pub(crate) fn drain_events(&self) -> Vec<QueuedEvent> {
        let mut events = self.events.lock().unwrap_or_else(|e| e.into_inner());
        events.drain(..).collect()
    }
}

/// Shared runtime support attached to [`crate::native_loader::NativeHostContext`].
#[derive(Debug, Clone)]
pub struct NativeRuntimeSupport {
    /// Per-plugin frame and call-site performance tracker (`#291`).
    pub perf: Arc<NativePerfTracker>,
    /// Separate-lock queue for `run_on_frame_thread` and off-frame `emit_event` (`#292`).
    pub frame_queue: Arc<NativeFrameQueue>,
}

impl Default for NativeRuntimeSupport {
    fn default() -> Self {
        Self {
            perf: Arc::new(NativePerfTracker::new()),
            frame_queue: Arc::new(NativeFrameQueue::new()),
        }
    }
}
