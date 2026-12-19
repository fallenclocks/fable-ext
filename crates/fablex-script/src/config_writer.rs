//! Debounced background writer for per-mod user config overrides (`#290`).
//!
//! `fablex.config.set` updates in-memory config immediately and enqueues the mod's diff here
//! without touching the disk on the frame thread. A lazily-spawned background thread flushes
//! each mod's override at most once per debounce interval (~1 second by default) using atomic
//! temp-file + rename. Pending writes are flushed synchronously before `fablex.config.reload`,
//! hot reload, shutdown, and process exit (`#272`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use fablex_sdk::save_user_config_override;
use serde_json::Value as JsonValue;

/// Default minimum spacing between disk writes for the same mod (`#290`).
pub const DEFAULT_CONFIG_DEBOUNCE: Duration = Duration::from_secs(1);

/// Settings write duration above which a timing line is logged (`#291`).
pub const SLOW_SETTINGS_WRITE_THRESHOLD: Duration = Duration::from_millis(5);

type LogFn = Arc<dyn Fn(&str, &'static str, String) + Send + Sync>;

#[derive(Debug, Clone)]
struct PendingWrite {
    dir: PathBuf,
    mod_id: String,
    diff: JsonValue,
    due_at: Instant,
}

struct QueueState {
    pending: BTreeMap<String, PendingWrite>,
    failed_warned: BTreeSet<String>,
    debounce: Duration,
    writes_completed: u64,
    shutting_down: bool,
}

struct WriterInner {
    state: Mutex<QueueState>,
    cv: Condvar,
    log: LogFn,
}

impl WriterInner {
    fn perform_write(&self, item: &PendingWrite) {
        let started = Instant::now();
        match save_user_config_override(&item.dir, &item.mod_id, &item.diff) {
            Ok(()) => {
                let elapsed = started.elapsed();
                {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.failed_warned.remove(&item.mod_id);
                    st.writes_completed = st.writes_completed.saturating_add(1);
                }
                if elapsed >= SLOW_SETTINGS_WRITE_THRESHOLD {
                    let ms = elapsed.as_secs_f64() * 1000.0;
                    (self.log)(
                        "fablex-timing",
                        "info",
                        format!(
                            "Slow settings write for mod '{}': took {:.2} ms",
                            item.mod_id, ms
                        ),
                    );
                }
            }
            Err(err) => {
                let should_warn = {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.failed_warned.insert(item.mod_id.clone())
                };
                if should_warn {
                    (self.log)(
                        &item.mod_id,
                        "warn",
                        format!(
                            "FX-W414: could not save settings for mod '{}': {err} (value kept in memory; will retry on the next change)",
                            item.mod_id
                        ),
                    );
                }
            }
        }
    }
}

/// Coalescing background settings writer owned by `HostShared`.
pub(crate) struct ConfigWriteQueue {
    inner: Arc<WriterInner>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl ConfigWriteQueue {
    pub fn new(log: LogFn) -> Self {
        Self {
            inner: Arc::new(WriterInner {
                state: Mutex::new(QueueState {
                    pending: BTreeMap::new(),
                    failed_warned: BTreeSet::new(),
                    debounce: DEFAULT_CONFIG_DEBOUNCE,
                    writes_completed: 0,
                    shutting_down: false,
                }),
                cv: Condvar::new(),
                log,
            }),
            worker: Mutex::new(None),
        }
    }

    /// Configures the minimum interval between background disk writes for one mod (tests).
    pub fn set_debounce(&self, debounce: Duration) {
        let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.debounce = debounce;
        self.inner.cv.notify_one();
    }

    /// Total successful override file writes performed so far (tests).
    pub fn writes_completed(&self) -> u64 {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .writes_completed
    }

    /// Records the latest override diff for `mod_id` without touching disk.
    pub fn enqueue(&self, dir: &Path, mod_id: &str, diff: JsonValue) {
        {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            if let Some(existing) = st.pending.get_mut(mod_id) {
                existing.dir = dir.to_path_buf();
                existing.diff = diff;
                // Keep the existing `due_at` so continuous per-frame writes still flush roughly
                // once per debounce interval instead of being postponed indefinitely.
            } else {
                let due_at = now + st.debounce;
                st.pending.insert(
                    mod_id.to_owned(),
                    PendingWrite {
                        dir: dir.to_path_buf(),
                        mod_id: mod_id.to_owned(),
                        diff,
                        due_at,
                    },
                );
            }
            self.inner.cv.notify_one();
        }
        self.ensure_worker_started();
    }

    /// Synchronously writes any pending override for `mod_id` (used before reload reads disk).
    pub fn flush_mod(&self, mod_id: &str) {
        let item = self
            .inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending
            .remove(mod_id);
        if let Some(item) = item {
            self.inner.perform_write(&item);
        }
    }

    /// Synchronously writes all pending overrides (shutdown, process exit).
    pub fn flush_all(&self) {
        let items: Vec<PendingWrite> = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut st.pending).into_values().collect()
        };
        for item in items {
            self.inner.perform_write(&item);
        }
    }

    /// Flushes all pending overrides and stops the background writer thread.
    pub fn shutdown(&self) {
        self.flush_all();
        {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.shutting_down = true;
            self.inner.cv.notify_all();
        }
        if let Some(handle) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
        // Flush once more in case anything raced before the worker exited.
        self.flush_all();
    }

    fn ensure_worker_started(&self) {
        let mut guard = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_some() {
            return;
        }
        let inner = Arc::clone(&self.inner);
        if let Ok(handle) = thread::Builder::new()
            .name("fablex-config-writer".to_owned())
            .spawn(move || worker_loop(&inner))
        {
            *guard = Some(handle);
        }
    }
}

impl Drop for ConfigWriteQueue {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn worker_loop(inner: &WriterInner) {
    loop {
        let ready: Vec<PendingWrite> = {
            let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if st.shutting_down {
                    let remaining: Vec<PendingWrite> =
                        std::mem::take(&mut st.pending).into_values().collect();
                    drop(st);
                    for item in remaining {
                        inner.perform_write(&item);
                    }
                    return;
                }
                let now = Instant::now();
                let mut due_keys = Vec::new();
                let mut earliest: Option<Instant> = None;
                for (k, v) in &st.pending {
                    if v.due_at <= now {
                        due_keys.push(k.clone());
                    } else {
                        earliest = Some(earliest.map_or(v.due_at, |cur| cur.min(v.due_at)));
                    }
                }
                if !due_keys.is_empty() {
                    let mut out = Vec::with_capacity(due_keys.len());
                    for k in due_keys {
                        if let Some(item) = st.pending.remove(&k) {
                            out.push(item);
                        }
                    }
                    break out;
                }
                if let Some(next_at) = earliest {
                    let wait = next_at.saturating_duration_since(now);
                    let (guard, _) = inner
                        .cv
                        .wait_timeout(st, wait)
                        .unwrap_or_else(|e| e.into_inner());
                    st = guard;
                } else {
                    st = inner.cv.wait(st).unwrap_or_else(|e| e.into_inner());
                }
            }
        };
        for item in ready {
            inner.perform_write(&item);
        }
    }
}
