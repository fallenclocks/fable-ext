//! Background co-save persistence queue (`#294`) and slow-write measurement (`#291`).
//!
//! The frame thread runs `on_save` / `SaveWrite` and serializes the co-save bytes in memory,
//! then hands `(sidecar_path, bytes)` to a dedicated background writer thread so atomic write,
//! `sync_all()`, and rename never stall a frame.
//!
//! Guarantees:
//! - Writes for the same save path stay ordered; a newer co-save replaces an older write that
//!   has not started yet.
//! - A load arriving while a write is queued or in-flight reads the newest bytes directly from
//!   memory (never a half-written or older file on disk).
//! - Shutdown and process exit (`#272`) flush pending writes up to [`DEFAULT_COSAVE_FLUSH_TIMEOUT`].
//! - Failed writes log `FX-W060` and leave any previous co-save on disk intact.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use fablex_sdk::CoSaveStore;

/// Maximum time shutdown and `ExitProcess` wait for queued co-saves to hit disk.
pub const DEFAULT_COSAVE_FLUSH_TIMEOUT: Duration = Duration::from_secs(5);

/// Writes slower than a quarter of a 60 fps frame (4 ms) emit a `fablex-timing` log line (`#291`, `#294`).
pub const SLOW_COSAVE_WRITE_THRESHOLD: Duration = Duration::from_millis(4);

/// Timing and size recorded for the most recent completed co-save write (for self-test & diagnostics).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CosaveWriteTiming {
    /// Serialized co-save byte count.
    pub size_bytes: usize,
    /// Wall-clock duration of the write/sync/rename in milliseconds.
    pub elapsed_ms: f64,
    /// `true` when the write succeeded.
    pub ok: bool,
}

struct PendingCosaveJob {
    mods_dir: PathBuf,
    sidecar: PathBuf,
    bytes: Vec<u8>,
    pending_to_remove: Option<PathBuf>,
    seq: u64,
}

#[derive(Default)]
struct WriterState {
    /// Queue order of distinct sidecar paths awaiting disk write.
    order: VecDeque<PathBuf>,
    /// Latest queued job per sidecar path (newer replaces waiting older job).
    pending: HashMap<PathBuf, PendingCosaveJob>,
    /// Currently executing disk write `(sidecar, bytes, seq)`.
    in_flight: Option<(PathBuf, Vec<u8>, u64)>,
    next_seq: u64,
    completed_seq: u64,
    writes_completed: u64,
    last_timing: Option<CosaveWriteTiming>,
    test_write_delay: Duration,
    shutdown: bool,
}

struct Shared {
    state: Mutex<WriterState>,
    cv: Condvar,
}

/// Asynchronous co-save writer owned by `LiveRuntime`.
pub struct CosaveWriteQueue {
    shared: Arc<Shared>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for CosaveWriteQueue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        f.debug_struct("CosaveWriteQueue")
            .field("pending", &st.pending.len())
            .field("in_flight", &st.in_flight.is_some())
            .field("writes_completed", &st.writes_completed)
            .finish()
    }
}

impl Default for CosaveWriteQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl CosaveWriteQueue {
    /// Starts a new background co-save writer thread.
    #[must_use]
    pub fn new() -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(WriterState::default()),
            cv: Condvar::new(),
        });
        let worker_shared = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name("fablex-cosave-writer".to_owned())
            .spawn(move || writer_loop(&worker_shared))
            .ok();
        Self {
            shared,
            worker: Mutex::new(handle),
        }
    }

    /// Enqueues serialized co-save `bytes` for `sidecar`. Never blocks on disk I/O.
    ///
    /// If an earlier write for the same `sidecar` has not started yet, its bytes are replaced
    /// in place so rapid saves coalesce cleanly while preserving per-path order.
    pub fn enqueue(
        &self,
        mods_dir: PathBuf,
        sidecar: PathBuf,
        bytes: Vec<u8>,
        pending_to_remove: Option<PathBuf>,
    ) {
        let mut st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        st.next_seq = st.next_seq.saturating_add(1);
        let seq = st.next_seq;
        if let Some(existing) = st.pending.get_mut(&sidecar) {
            existing.bytes = bytes;
            existing.mods_dir = mods_dir;
            if pending_to_remove.is_some() {
                existing.pending_to_remove = pending_to_remove;
            }
            existing.seq = seq;
        } else {
            st.order.push_back(sidecar.clone());
            st.pending.insert(
                sidecar.clone(),
                PendingCosaveJob {
                    mods_dir,
                    sidecar,
                    bytes,
                    pending_to_remove,
                    seq,
                },
            );
        }
        self.shared.cv.notify_all();
    }

    /// Returns the newest in-memory bytes for `sidecar` if a write is waiting or in flight,
    /// so a load never reads a stale or half-written file on disk.
    #[must_use]
    pub fn latest_in_memory_bytes(&self, sidecar: &Path) -> Option<Vec<u8>> {
        let st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(job) = st.pending.get(sidecar) {
            return Some(job.bytes.clone());
        }
        if let Some((ref path, ref bytes, _)) = st.in_flight {
            if path == sidecar {
                return Some(bytes.clone());
            }
        }
        None
    }

    /// Returns all pending or in-flight `(sidecar_path, bytes)` entries located in `dir`
    /// (excluding `exclude`), so sibling co-save re-pairing sees recent async saves.
    #[must_use]
    pub fn pending_in_dir(&self, dir: &Path, exclude: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut map: HashMap<PathBuf, Vec<u8>> = HashMap::new();
        if let Some((ref path, ref bytes, _)) = st.in_flight {
            if path != exclude && path.parent() == Some(dir) {
                map.insert(path.clone(), bytes.clone());
            }
        }
        for (path, job) in &st.pending {
            if path != exclude && path.parent() == Some(dir) {
                map.insert(path.clone(), job.bytes.clone());
            }
        }
        let mut out: Vec<(PathBuf, Vec<u8>)> = map.into_iter().collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Waits up to `timeout` until all queued and in-flight writes have finished.
    /// Returns `true` when drained, `false` if the timeout elapsed first.
    pub fn flush_all(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        while !st.pending.is_empty() || st.in_flight.is_some() {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            if remaining.is_zero() {
                return false;
            }
            let (guard, wait_res) = self
                .shared
                .cv
                .wait_timeout(st, remaining)
                .unwrap_or_else(|e| e.into_inner());
            st = guard;
            if wait_res.timed_out() && (!st.pending.is_empty() || st.in_flight.is_some()) {
                return false;
            }
        }
        true
    }

    /// Flushes pending writes up to `timeout`, then signals the background thread to stop
    /// and joins it if it finishes cleanly.
    pub fn shutdown(&self, timeout: Duration) -> bool {
        let drained = self.flush_all(timeout);
        {
            let mut st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            st.shutdown = true;
            self.shared.cv.notify_all();
        }
        if drained {
            if let Some(handle) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
                let _ = handle.join();
            }
        }
        drained
    }

    /// Returns the timing of the most recent completed disk write, if any.
    #[must_use]
    pub fn last_timing(&self) -> Option<CosaveWriteTiming> {
        self.shared
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_timing
    }

    /// Total disk writes finished so far (for diagnostics and tests).
    #[must_use]
    pub fn writes_completed(&self) -> u64 {
        self.shared
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .writes_completed
    }

    /// Injects an artificial disk write delay on the background writer thread (test seam, `#294`).
    pub fn set_test_write_delay(&self, delay: Duration) {
        self.shared
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .test_write_delay = delay;
    }
}

impl Drop for CosaveWriteQueue {
    fn drop(&mut self) {
        let _ = self.shutdown(DEFAULT_COSAVE_FLUSH_TIMEOUT);
    }
}

fn writer_loop(shared: &Shared) {
    loop {
        let (job, delay) = {
            let mut st = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(path) = st.order.pop_front() {
                    if let Some(job) = st.pending.remove(&path) {
                        st.in_flight = Some((job.sidecar.clone(), job.bytes.clone(), job.seq));
                        let delay = st.test_write_delay;
                        break (job, delay);
                    }
                    continue;
                }
                if st.shutdown {
                    return;
                }
                st = shared.cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        };

        let start = Instant::now();
        if !delay.is_zero() {
            std::thread::sleep(delay);
        }
        let size_bytes = job.bytes.len();
        let res = CoSaveStore::write_bytes_to_file(&job.sidecar, &job.bytes);
        let elapsed = start.elapsed();
        let elapsed_ms = elapsed.as_secs_f64() * 1_000.0;

        match res {
            Ok(()) => {
                if let Some(ref pending_path) = job.pending_to_remove {
                    let _ = fs::remove_file(pending_path);
                }
                let line = serde_json::json!({
                    "code": "FX-I030",
                    "level": "info",
                    "component": "fablex-cosave",
                    "message": "Co-save written",
                    "path": job.sidecar.to_string_lossy(),
                    "size_bytes": size_bytes,
                    "elapsed_ms": elapsed_ms,
                })
                .to_string();
                crate::runtime_log::enqueue_json(&job.mods_dir, &line);

                if elapsed >= SLOW_COSAVE_WRITE_THRESHOLD {
                    let timing = serde_json::json!({
                        "level": "info",
                        "component": "fablex-timing",
                        "step": "cosave.write",
                        "path": job.sidecar.to_string_lossy(),
                        "size_bytes": size_bytes,
                        "elapsed_ms": elapsed_ms,
                        "message": format!("Slow co-save write ({size_bytes} bytes in {elapsed_ms:.2} ms)"),
                    })
                    .to_string();
                    crate::runtime_log::enqueue_json(&job.mods_dir, &timing);
                }
            }
            Err(ref err) => {
                let line = serde_json::json!({
                    "code": "FX-W060",
                    "level": "warn",
                    "component": "fablex-cosave",
                    "message": format!("Co-save write failed (previous co-save left intact): {err}"),
                    "path": job.sidecar.to_string_lossy(),
                    "size_bytes": size_bytes,
                    "elapsed_ms": elapsed_ms,
                })
                .to_string();
                crate::runtime_log::enqueue_json(&job.mods_dir, &line);
            }
        }

        {
            let mut st = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            st.in_flight = None;
            st.completed_seq = st.completed_seq.max(job.seq);
            st.writes_completed = st.writes_completed.saturating_add(1);
            st.last_timing = Some(CosaveWriteTiming {
                size_bytes,
                elapsed_ms,
                ok: res.is_ok(),
            });
            shared.cv.notify_all();
        }
    }
}
