//! Crashwatch out-of-process SHM protocol, 250-log lock-free ring buffer, SEH attribution,
//! and zip bundle assembly (`crash_report_<timestamp>.zip`).
//!
//! # Crash-path rules
//!
//! Everything reachable from the unhandled-exception filter or the SEH guard filter
//! (`record_attribution`, `push_log_line`, `clear_attribution_for_thread`,
//! `attribution_matches`) must be allocation-free, lock-free and take `&self`: the
//! heap may be corrupt, another thread may hold the allocator lock, and several
//! threads may touch the mapping at once. Every byte of [`CrashSharedMemory`] is
//! therefore an atomic, so concurrent writers never form `&mut` aliases.

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{fence, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

/// Maximum number of recent structured JSONL log lines retained in the SHM ring buffer.
pub const RING_BUFFER_CAPACITY: usize = 250;

/// Maximum UTF-8 byte length stored in a single ring buffer slot.
pub const RING_SLOT_BYTES: usize = 512;

/// Bytes reserved for the load-order and mod-graph snapshots in shared memory.
///
/// Compact JSON of a few thousand mods fits; past that, [`fit_json_array`] keeps the JSON
/// valid and records how many entries were left out.
pub const SNAPSHOT_LIST_BYTES: usize = 65_536;

/// Ring-slot `seq` value while a writer owns the slot.
const SLOT_BUSY: u32 = u32::MAX;

/// Magic header identifying initialized [`CrashSharedMemory`].
pub const CRASH_SHM_MAGIC: u64 = 0x4641_424C_4558_4357;

/// [`CrashSharedMemory::watcher_state`]: watcher spawned (or not yet spawned), no handshake yet.
pub const WATCHER_STATE_PENDING: u32 = 0;
/// [`CrashSharedMemory::watcher_state`]: watcher mapped the SHM and is waiting on the trigger event.
pub const WATCHER_STATE_READY: u32 = 1;
/// [`CrashSharedMemory::watcher_state`]: watcher never completed its handshake or exited early.
/// The crash filter will not signal it or wait for it.
pub const WATCHER_STATE_DEAD: u32 = 2;

/// Structured attribution payload recorded under `attribution.json` inside crash bundles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrashAttribution {
    /// Attribution error code (`FX-E405` for native SEH faults).
    pub error_code: String,
    /// Attributed `mod_id` responsible for the native callback (`"ci_faulty_native"`, etc.).
    pub mod_id: String,
    /// Lifecycle callback site (`"on_tick"`, `"fablex_plugin_entry"`, etc.).
    pub callback_site: String,
    /// Hexadecimal Windows SEH exception code (`"0xC0000005"`).
    pub exception_code: String,
    /// Hexadecimal faulting instruction address.
    pub exception_address: String,
    /// Faulting OS thread ID.
    pub thread_id: u32,
}

/// Complete snapshot extracted from shared memory for packing into `crash_report_<timestamp>.zip`.
#[derive(Debug, Clone)]
pub struct CrashBundleData {
    /// SEH attribution metadata.
    pub attribution: CrashAttribution,
    /// Serialized `load_order.json`.
    pub load_order_json: String,
    /// Serialized `mod_graph.json`.
    pub mod_graph_json: String,
    /// Serialized `domains.json`.
    pub domains_json: String,
    /// Serialized `environment.json`.
    pub environment_json: String,
    /// Chronological structured JSONL lines (capped at [`RING_BUFFER_CAPACITY`] = 250).
    pub recent_logs: Vec<String>,
    /// Optional serialized `causal.json` (`fablex.causal-summary/1`, `F-52`).
    pub causal_json: Option<String>,
    /// Optional flight recorder chunks (`chunk_*.jsonl`) collected from `_runtime/flight/` (`F-77`).
    pub flight_chunks: Vec<(String, Vec<u8>)>,
    /// Optional proxy breadcrumb (`_runtime/logs/proxy_boot.txt`, `#276`).
    pub proxy_boot_txt: Option<String>,
    /// Optional last completed Stage 1 summary (`_runtime/logs/last_boot.json`, `#276`).
    pub last_boot_json: Option<String>,
}

/// Single fixed-size entry inside the lock-free shared-memory 250-log ring buffer.
///
/// Seqlock protocol: a writer claims the slot by swapping `seq` to a busy marker with a
/// CAS (so two writers that wrap onto the same slot are serialized), writes `data` and
/// `len`, then publishes the final `seq`. A reader accepts a slot only when it sees the
/// same non-zero `seq` before and after copying the bytes.
#[repr(C)]
#[derive(Debug)]
pub struct LogRingSlot {
    /// Sequence number written after payload bytes stabilize (`0` = empty or being written).
    pub seq: AtomicU32,
    /// Valid byte count within `data`.
    pub len: AtomicU32,
    /// UTF-8 JSONL bytes (without trailing newline).
    pub data: [AtomicU8; RING_SLOT_BYTES],
}

impl LogRingSlot {
    const fn zeroed() -> Self {
        Self {
            seq: AtomicU32::new(0),
            len: AtomicU32::new(0),
            data: [const { AtomicU8::new(0) }; RING_SLOT_BYTES],
        }
    }
}

/// Shared-memory layout exchanged between `fablex_core.dll` and `fablex-crashwatch.exe`.
///
/// All fields are atomics (`AtomicU8` has the same layout as `u8`), so the struct can be
/// shared by reference between threads and across the process boundary.
#[repr(C)]
#[derive(Debug)]
pub struct CrashSharedMemory {
    /// Must match [`CRASH_SHM_MAGIC`].
    pub magic: AtomicU64,
    /// Attributed fault flag (`1` while a guarded native call's fault is still live).
    pub fault_recorded: AtomicU32,
    /// Faulting Windows thread ID (`GetCurrentThreadId()`).
    pub faulting_thread_id: AtomicU32,
    /// Raw Windows SEH `ExceptionCode` (`0xC0000005`, etc.).
    pub exception_code: AtomicU32,
    /// Watcher handshake state (`WATCHER_STATE_*`). Set to READY by `fablex-crashwatch.exe`.
    pub watcher_state: AtomicU32,
    /// Raw Windows fault instruction pointer.
    pub exception_address: AtomicU64,
    /// Address of `EXCEPTION_POINTERS` inside the target process (`ClientPointers = TRUE`).
    pub exception_pointers_addr: AtomicU64,
    /// Monotonic write sequence into [`Self::logs`].
    pub ring_write_seq: AtomicU32,
    /// Length of [`Self::fault_mod_id`].
    pub fault_mod_len: AtomicU32,
    /// Attributed `mod_id` UTF-8 bytes.
    pub fault_mod_id: [AtomicU8; 128],
    /// Length of [`Self::callback_site`].
    pub callback_site_len: AtomicU32,
    /// Callback site (`"on_tick"`, etc.) UTF-8 bytes.
    pub callback_site: [AtomicU8; 128],
    /// Length of [`Self::error_code`].
    pub error_code_len: AtomicU32,
    /// Error code bytes (`"FX-E405"`).
    pub error_code: [AtomicU8; 16],
    /// Snapshot `load_order.json` length.
    pub load_order_len: AtomicU32,
    /// Snapshot `load_order.json` UTF-8 bytes.
    pub load_order_json: [AtomicU8; SNAPSHOT_LIST_BYTES],
    /// Snapshot `mod_graph.json` length.
    pub mod_graph_len: AtomicU32,
    /// Snapshot `mod_graph.json` UTF-8 bytes.
    pub mod_graph_json: [AtomicU8; SNAPSHOT_LIST_BYTES],
    /// Snapshot `domains.json` length.
    pub domains_len: AtomicU32,
    /// Snapshot `domains.json` UTF-8 bytes.
    pub domains_json: [AtomicU8; 8_192],
    /// Snapshot `environment.json` length.
    pub environment_len: AtomicU32,
    /// Snapshot `environment.json` UTF-8 bytes.
    pub environment_json: [AtomicU8; 8_192],
    /// Lock-free 250-entry JSONL ring buffer (`RING_BUFFER_CAPACITY == 250`).
    pub logs: [LogRingSlot; RING_BUFFER_CAPACITY],
}

impl Default for CrashSharedMemory {
    fn default() -> Self {
        Self::new()
    }
}

impl CrashSharedMemory {
    /// Creates a heap-allocated, initialized [`CrashSharedMemory`] without placing the
    /// ~180 KB structure on the thread stack (prevents Windows 1 MB test-thread stack overflow).
    #[must_use]
    #[allow(unsafe_code)]
    pub fn new_boxed() -> Box<Self> {
        let layout = std::alloc::Layout::new::<Self>();
        // SAFETY: `CrashSharedMemory` is `#[repr(C)]` composed solely of atomics where
        // all-zeros is a valid initialized representation.
        let ptr = unsafe { std::alloc::alloc_zeroed(layout).cast::<Self>() };
        if ptr.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        // SAFETY: `ptr` was allocated above with the layout of `Self` and is fully initialized.
        let boxed = unsafe { Box::from_raw(ptr) };
        boxed.init_in_place();
        boxed
    }

    /// Creates an initialized [`CrashSharedMemory`] instance (large; prefer [`Self::new_boxed`]).
    #[must_use]
    pub fn new() -> Self {
        let shm = Self {
            magic: AtomicU64::new(0),
            fault_recorded: AtomicU32::new(0),
            faulting_thread_id: AtomicU32::new(0),
            exception_code: AtomicU32::new(0),
            watcher_state: AtomicU32::new(WATCHER_STATE_PENDING),
            exception_address: AtomicU64::new(0),
            exception_pointers_addr: AtomicU64::new(0),
            ring_write_seq: AtomicU32::new(0),
            fault_mod_len: AtomicU32::new(0),
            fault_mod_id: [const { AtomicU8::new(0) }; 128],
            callback_site_len: AtomicU32::new(0),
            callback_site: [const { AtomicU8::new(0) }; 128],
            error_code_len: AtomicU32::new(0),
            error_code: [const { AtomicU8::new(0) }; 16],
            load_order_len: AtomicU32::new(0),
            load_order_json: [const { AtomicU8::new(0) }; SNAPSHOT_LIST_BYTES],
            mod_graph_len: AtomicU32::new(0),
            mod_graph_json: [const { AtomicU8::new(0) }; SNAPSHOT_LIST_BYTES],
            domains_len: AtomicU32::new(0),
            domains_json: [const { AtomicU8::new(0) }; 8_192],
            environment_len: AtomicU32::new(0),
            environment_json: [const { AtomicU8::new(0) }; 8_192],
            logs: [const { LogRingSlot::zeroed() }; RING_BUFFER_CAPACITY],
        };
        shm.init_in_place();
        shm
    }

    /// Initializes an unmapped or zeroed [`CrashSharedMemory`] header in place.
    pub fn init_in_place(&self) {
        self.magic.store(0, Ordering::Release);
        self.fault_recorded.store(0, Ordering::Relaxed);
        self.faulting_thread_id.store(0, Ordering::Relaxed);
        self.exception_code.store(0, Ordering::Relaxed);
        self.watcher_state
            .store(WATCHER_STATE_PENDING, Ordering::Relaxed);
        self.exception_address.store(0, Ordering::Relaxed);
        self.exception_pointers_addr.store(0, Ordering::Relaxed);
        self.ring_write_seq.store(0, Ordering::Relaxed);
        for slot in &self.logs {
            slot.seq.store(0, Ordering::Relaxed);
            slot.len.store(0, Ordering::Relaxed);
        }
        write_fixed(&self.fault_mod_id, &self.fault_mod_len, "");
        write_fixed(&self.callback_site, &self.callback_site_len, "");
        write_fixed(&self.error_code, &self.error_code_len, "FX-E405");
        write_fixed(&self.load_order_json, &self.load_order_len, "[]");
        write_fixed(&self.mod_graph_json, &self.mod_graph_len, "{}");
        write_fixed(&self.domains_json, &self.domains_len, "{}");
        write_fixed(&self.environment_json, &self.environment_len, "{}");
        self.magic.store(CRASH_SHM_MAGIC, Ordering::Release);
    }

    /// Appends a single JSONL log line into the 250-entry ring buffer.
    ///
    /// Allocation-free and lock-free; safe to call from any thread and from crash filters.
    /// Lines longer than [`RING_SLOT_BYTES`] are cut at a UTF-8 character boundary.
    pub fn push_log_line(&self, line: &str) {
        let mut seq = self
            .ring_write_seq
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        while seq == 0 || seq == SLOT_BUSY {
            // `0` (empty) and `SLOT_BUSY` are reserved; skip them on u32 wrap-around.
            seq = self
                .ring_write_seq
                .fetch_add(1, Ordering::AcqRel)
                .wrapping_add(1);
        }
        let idx = ((seq.wrapping_sub(1)) as usize) % RING_BUFFER_CAPACITY;
        let slot = &self.logs[idx];
        let bytes = truncate_utf8(line.trim(), RING_SLOT_BYTES).as_bytes();

        // Claim the slot: two writers can land on the same slot after a wrap-around, so a
        // plain "mark busy" is not enough. Spin briefly, then drop the line rather than
        // block (this runs on crash paths).
        let mut claimed = false;
        for _ in 0..64 {
            let cur = slot.seq.load(Ordering::Acquire);
            if cur != SLOT_BUSY
                && slot
                    .seq
                    .compare_exchange(cur, SLOT_BUSY, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                claimed = true;
                break;
            }
            std::hint::spin_loop();
        }
        if !claimed {
            return;
        }
        fence(Ordering::Release);
        for (dst, &b) in slot.data.iter().zip(bytes) {
            dst.store(b, Ordering::Relaxed);
        }
        slot.len.store(bytes.len() as u32, Ordering::Relaxed);
        slot.seq.store(seq, Ordering::Release);
    }

    /// Reads up to 250 valid JSONL lines in chronological order from the ring buffer.
    ///
    /// Allocates; call from the watcher process or normal code, never from a crash filter.
    #[must_use]
    pub fn read_recent_logs(&self) -> Vec<String> {
        let mut collected: Vec<(u32, String)> = Vec::with_capacity(RING_BUFFER_CAPACITY);
        let mut buf = [0u8; RING_SLOT_BYTES];
        for slot in &self.logs {
            let before = slot.seq.load(Ordering::Acquire);
            if before == 0 || before == SLOT_BUSY {
                continue;
            }
            let len = (slot.len.load(Ordering::Relaxed) as usize).min(RING_SLOT_BYTES);
            for (dst, src) in buf.iter_mut().zip(&slot.data[..len]) {
                *dst = src.load(Ordering::Relaxed);
            }
            fence(Ordering::Acquire);
            if len == 0 || slot.seq.load(Ordering::Relaxed) != before {
                continue;
            }
            if let Ok(s) = std::str::from_utf8(&buf[..len]) {
                collected.push((before, s.to_string()));
            }
        }
        collected.sort_by_key(|(seq, _)| *seq);
        collected.into_iter().map(|(_, s)| s).collect()
    }

    /// Updates static JSON snapshots stored inside shared memory.
    pub fn set_snapshots(
        &self,
        load_order: &str,
        mod_graph: &str,
        domains: &str,
        environment: &str,
    ) {
        write_fixed(&self.load_order_json, &self.load_order_len, load_order);
        write_fixed(&self.mod_graph_json, &self.mod_graph_len, mod_graph);
        write_fixed(&self.domains_json, &self.domains_len, domains);
        write_fixed(&self.environment_json, &self.environment_len, environment);
    }

    /// Records SEH attribution metadata directly inside shared memory.
    ///
    /// Allocation-free: the log line is formatted into a stack buffer.
    #[allow(clippy::too_many_arguments)]
    pub fn record_attribution(
        &self,
        mod_id: &str,
        site: &str,
        error_code: &str,
        exception_code: u32,
        exception_address: u64,
        thread_id: u32,
        exception_pointers_addr: u64,
    ) {
        // Hide the previous attribution while the new one is being written.
        self.fault_recorded.store(0, Ordering::Release);
        write_fixed(&self.fault_mod_id, &self.fault_mod_len, mod_id);
        write_fixed(&self.callback_site, &self.callback_site_len, site);
        write_fixed(&self.error_code, &self.error_code_len, error_code);
        self.exception_code.store(exception_code, Ordering::Release);
        self.exception_address
            .store(exception_address, Ordering::Release);
        self.faulting_thread_id.store(thread_id, Ordering::Release);
        self.exception_pointers_addr
            .store(exception_pointers_addr, Ordering::Release);
        self.fault_recorded.store(1, Ordering::Release);

        let mut line = StackLine::new();
        let _ = line.write_str("{\"code\":");
        line.json_str(error_code);
        let _ = line.write_str(",\"mod_id\":");
        line.json_str(mod_id);
        let _ = line.write_str(",\"site\":");
        line.json_str(site);
        let _ = write!(
            line,
            ",\"exception_code\":\"0x{exception_code:08X}\",\"exception_address\":\"0x{exception_address:016X}\",\"thread_id\":{thread_id}}}"
        );
        self.push_log_line(line.as_str());
    }

    /// Returns `true` when a live attribution matches this exception on this thread.
    ///
    /// The unhandled-exception filter uses this to tell "a guarded mod call faulted and
    /// nothing caught it" apart from "some earlier mod fault was handled by the game and
    /// this is an unrelated crash".
    #[must_use]
    pub fn attribution_matches(&self, thread_id: u32, exception_code: u32, address: u64) -> bool {
        self.fault_recorded.load(Ordering::Acquire) == 1
            && self.faulting_thread_id.load(Ordering::Acquire) == thread_id
            && self.exception_code.load(Ordering::Acquire) == exception_code
            && self.exception_address.load(Ordering::Acquire) == address
    }

    /// Clears a live attribution recorded on `thread_id`.
    ///
    /// Called when a guarded native call returns or is unwound by an outer handler, so a
    /// fault that the game recovered from is never blamed for a later, unrelated crash.
    /// Returns `true` if an attribution was cleared. Allocation-free.
    pub fn clear_attribution_for_thread(&self, thread_id: u32) -> bool {
        if self.fault_recorded.load(Ordering::Acquire) != 1
            || self.faulting_thread_id.load(Ordering::Acquire) != thread_id
        {
            return false;
        }
        if self
            .fault_recorded
            .compare_exchange(1, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        self.exception_pointers_addr.store(0, Ordering::Release);
        let mut line = StackLine::new();
        let _ = write!(
            line,
            "{{\"code\":\"FX-W405\",\"msg\":\"guarded native fault was handled outside the mod; attribution cleared\",\"thread_id\":{thread_id}}}"
        );
        self.push_log_line(line.as_str());
        true
    }

    /// Converts shared memory state into [`CrashBundleData`] (allocates; watcher side only).
    #[must_use]
    pub fn to_bundle_data(&self) -> CrashBundleData {
        let live = self.fault_recorded.load(Ordering::Acquire) == 1;
        let (mod_id, callback_site) = if live {
            (
                read_fixed(&self.fault_mod_id, &self.fault_mod_len, "unknown"),
                read_fixed(&self.callback_site, &self.callback_site_len, "unknown"),
            )
        } else {
            ("unknown".to_string(), "unhandled".to_string())
        };
        let error_code = read_fixed(&self.error_code, &self.error_code_len, "FX-E405");
        let exc_code = self.exception_code.load(Ordering::Acquire);
        let exc_addr = self.exception_address.load(Ordering::Acquire);
        let tid = self.faulting_thread_id.load(Ordering::Acquire);

        let attribution = CrashAttribution {
            error_code: error_code.clone(),
            mod_id: mod_id.clone(),
            callback_site: callback_site.clone(),
            exception_code: format!("0x{exc_code:08X}"),
            exception_address: format!("0x{exc_addr:016X}"),
            thread_id: tid,
        };

        let mut logs = self.read_recent_logs();
        if logs.is_empty() {
            logs.push(
                serde_json::json!({
                    "code": error_code,
                    "mod_id": mod_id,
                    "site": callback_site,
                    "exception_code": format!("0x{exc_code:08X}"),
                })
                .to_string(),
            );
        }

        CrashBundleData {
            attribution,
            load_order_json: read_fixed(&self.load_order_json, &self.load_order_len, "[]"),
            mod_graph_json: read_fixed(&self.mod_graph_json, &self.mod_graph_len, "{}"),
            domains_json: read_fixed(&self.domains_json, &self.domains_len, "{}"),
            environment_json: read_fixed(&self.environment_json, &self.environment_len, "{}"),
            recent_logs: logs,
            causal_json: None,
            flight_chunks: Vec::new(),
            proxy_boot_txt: None,
            last_boot_json: None,
        }
    }
}

/// Fixed-size, stack-allocated line buffer used on crash paths (never allocates).
struct StackLine {
    buf: [u8; RING_SLOT_BYTES],
    len: usize,
}

impl StackLine {
    const fn new() -> Self {
        Self {
            buf: [0; RING_SLOT_BYTES],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        // `write_str` only ever appends whole UTF-8 characters.
        std::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }

    /// Appends `s` as a quoted JSON string, escaping quotes, backslashes and controls.
    fn json_str(&mut self, s: &str) {
        let _ = self.write_char('"');
        for c in s.chars() {
            let _ = match c {
                '"' => self.write_str("\\\""),
                '\\' => self.write_str("\\\\"),
                c if (c as u32) < 0x20 => write!(self, "\\u{:04x}", c as u32),
                c => self.write_char(c),
            };
        }
        let _ = self.write_char('"');
    }
}

impl std::fmt::Write for StackLine {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let room = RING_SLOT_BYTES - self.len;
        let piece = truncate_utf8(s, room);
        self.buf[self.len..self.len + piece.len()].copy_from_slice(piece.as_bytes());
        self.len += piece.len();
        if piece.len() == s.len() {
            Ok(())
        } else {
            Err(std::fmt::Error)
        }
    }
}

/// Serializes `items` as a compact JSON array of at most `max_bytes` bytes.
///
/// When everything does not fit, it keeps as many leading items as fit and ends the array
/// with `{"truncated":true,"total":N,"shown":K}`, so the snapshot stays valid JSON and the
/// crash report still says how many mods there were. Cutting a string at a byte limit
/// instead would leave invalid JSON that crash tools cannot read.
#[must_use]
pub fn fit_json_array(items: &[serde_json::Value], max_bytes: usize) -> String {
    let encoded: Vec<String> = items
        .iter()
        .map(|v| serde_json::to_string(v).unwrap_or_else(|_| "null".to_owned()))
        .collect();
    let full = 2 + encoded.iter().map(String::len).sum::<usize>() + encoded.len().saturating_sub(1);
    if full <= max_bytes {
        return format!("[{}]", encoded.join(","));
    }
    let total = encoded.len();
    // Reserve room for the marker with the largest `shown` it could carry.
    let marker_room = format!(r#",{{"truncated":true,"total":{total},"shown":{total}}}"#).len();
    let mut out = String::from("[");
    let mut shown = 0usize;
    for item in &encoded {
        let sep = usize::from(shown > 0);
        if out.len() + sep + item.len() + marker_room + 1 > max_bytes {
            break;
        }
        if sep == 1 {
            out.push(',');
        }
        out.push_str(item);
        shown += 1;
    }
    if shown > 0 {
        out.push(',');
    }
    out.push_str(&format!(
        r#"{{"truncated":true,"total":{total},"shown":{shown}}}]"#
    ));
    if out.len() > max_bytes {
        return "[]".to_owned();
    }
    out
}

/// Returns the longest prefix of `s` that fits in `max` bytes without splitting a character.
fn truncate_utf8(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn write_fixed(dst: &[AtomicU8], len_atomic: &AtomicU32, value: &str) {
    let bytes = truncate_utf8(value, dst.len()).as_bytes();
    len_atomic.store(0, Ordering::Release);
    for (d, &b) in dst.iter().zip(bytes) {
        d.store(b, Ordering::Relaxed);
    }
    len_atomic.store(bytes.len() as u32, Ordering::Release);
}

fn read_fixed(src: &[AtomicU8], len_atomic: &AtomicU32, fallback: &str) -> String {
    let n = (len_atomic.load(Ordering::Acquire) as usize).min(src.len());
    if n == 0 {
        return fallback.to_string();
    }
    let bytes: Vec<u8> = src[..n].iter().map(|b| b.load(Ordering::Relaxed)).collect();
    String::from_utf8(bytes).unwrap_or_else(|_| fallback.to_string())
}

/// Human-readable description for common Windows SEH exception codes.
fn exception_code_label(code_hex: &str) -> &'static str {
    match code_hex.trim().to_ascii_uppercase().as_str() {
        "0XC0000005" => "Access Violation (invalid memory read/write)",
        "0XC00000FD" => "Stack Overflow",
        "0XC000001D" => "Illegal Instruction",
        "0XC0000094" => "Integer Divide by Zero",
        "0XC0000096" => "Privileged Instruction",
        "0XC0000409" => "Fast-Fail / Stack Buffer Overrun",
        "0XE06D7363" => "Unhandled C++ Exception",
        "0X00000000" => "Unknown / No Exception Code",
        _ => "Unhandled Exception",
    }
}

/// Formats a plain-English `SUMMARY.txt` for the root of `crash_report_<timestamp>.zip`
/// (shared by both the legacy and Sledgehammer crashwatch runtimes, AUD-06).
#[must_use]
pub fn format_crash_summary_txt(
    attribution: &CrashAttribution,
    causal_json: Option<&str>,
    environment_json: &str,
    flight_chunks: &[(String, Vec<u8>)],
    recent_logs: &[String],
) -> String {
    let env_val = serde_json::from_str::<serde_json::Value>(environment_json).ok();
    let version = env_val
        .as_ref()
        .and_then(|v| v.get("fablex_version").and_then(|s| s.as_str()))
        .unwrap_or(env!("CARGO_PKG_VERSION"));
    let commit = env_val
        .as_ref()
        .and_then(|v| v.get("fablex_commit").and_then(|s| s.as_str()))
        .map(str::to_owned)
        .or_else(crate::boot_state::build_commit_hash)
        .unwrap_or_else(|| "unknown".to_owned());

    let causal_val =
        causal_json.and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok());
    let suspects: Vec<(String, String, Option<String>, Option<String>)> = causal_val
        .as_ref()
        .and_then(|v| v.get("suspects").and_then(|s| s.as_array()))
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let mod_id = item.get("mod_id")?.as_str()?.to_owned();
                    let link = item
                        .get("link")
                        .and_then(|x| x.as_str())
                        .unwrap_or("unknown")
                        .to_owned();
                    let boundary = item
                        .get("boundary")
                        .and_then(|x| x.as_str())
                        .map(str::to_owned);
                    let site = item.get("site").and_then(|x| x.as_str()).map(str::to_owned);
                    Some((mod_id, link, boundary, site))
                })
                .collect()
        })
        .unwrap_or_default();

    let direct_mod = (!attribution.mod_id.is_empty() && attribution.mod_id != "unknown")
        .then_some(attribution.mod_id.as_str());
    let primary_suspect = direct_mod
        .map(|m| {
            format!(
                "{m} (active guarded callback: {})",
                attribution.callback_site
            )
        })
        .or_else(|| {
            suspects.first().map(|(m, link, boundary, site)| {
                let mut detail = format!("{m} ({link}");
                if let Some(b) = boundary {
                    detail.push_str(", ");
                    detail.push_str(b);
                }
                if let Some(s) = site {
                    detail.push_str(": ");
                    detail.push_str(s);
                }
                detail.push(')');
                detail
            })
        })
        .unwrap_or_else(|| "unknown (no single mod was active at the crash site)".to_owned());

    let exc_label = exception_code_label(&attribution.exception_code);

    let mut out = String::new();
    let _ = writeln!(out, "FableExt Crash Report Summary");
    let _ = writeln!(out, "=============================");
    let _ = writeln!(out, "FableExt Version:       v{version} (commit {commit})");
    let _ = writeln!(out, "Most Likely Mod:        {primary_suspect}");
    let _ = writeln!(
        out,
        "Fault Reason:           {} - {} ({})",
        attribution.error_code, attribution.exception_code, exc_label
    );
    let _ = writeln!(out, "Callback Site:          {}", attribution.callback_site);
    let _ = writeln!(
        out,
        "Fault Address / Thread: {} (tid {})",
        attribution.exception_address, attribution.thread_id
    );

    if !suspects.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "Ranked Causal Suspects (from causal.json):");
        for (idx, (mod_id, link, boundary, site)) in suspects.iter().take(5).enumerate() {
            let _ = write!(out, "  {}. {mod_id} [{link}]", idx + 1);
            if let Some(b) = boundary {
                let _ = write!(out, " boundary={b}");
            }
            if let Some(s) = site {
                let _ = write!(out, " site={s}");
            }
            let _ = writeln!(out);
        }
    }

    // Recent flight-recorder breadcrumbs (newest chunk first, up to 5 recent lines).
    let mut breadcrumbs: Vec<String> = Vec::new();
    for (_, bytes) in flight_chunks.iter().rev() {
        if let Ok(text) = std::str::from_utf8(bytes) {
            for line in text.lines().rev() {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    breadcrumbs.push(trimmed.to_owned());
                    if breadcrumbs.len() >= 5 {
                        break;
                    }
                }
            }
        }
        if breadcrumbs.len() >= 5 {
            break;
        }
    }
    breadcrumbs.reverse();

    if !breadcrumbs.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "Recent Flight-Recorder Breadcrumbs:");
        for line in &breadcrumbs {
            let _ = writeln!(out, "  {line}");
        }
    } else if !recent_logs.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "Recent Runtime Log Entries:");
        let tail_start = recent_logs.len().saturating_sub(5);
        for line in &recent_logs[tail_start..] {
            let _ = writeln!(out, "  {}", line.trim());
        }
    }

    let _ = writeln!(out);
    let _ = writeln!(out, "PRIVACY REMINDER:");
    let _ = writeln!(
        out,
        "  Before posting this crash_report_*.zip publicly (GitHub, Nexus Mods, Discord),"
    );
    let _ = writeln!(
        out,
        "  DELETE `crash.dmp` from the ZIP archive. `crash.dmp` is a Windows memory dump"
    );
    let _ = writeln!(
        out,
        "  and may contain local paths or process memory. You can also run"
    );
    let _ = writeln!(
        out,
        "  `fablex doctor --bundle` to build a privacy-safe diagnostic ZIP automatically."
    );
    out
}

/// Writes `crash_report_<timestamp>.zip` containing `SUMMARY.txt` and all required artifacts into `crash_dir`.
pub fn pack_crash_report_zip(
    crash_dir: &Path,
    crash_dmp_bytes: &[u8],
    data: &CrashBundleData,
) -> io::Result<PathBuf> {
    fs::create_dir_all(crash_dir)?;
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let zip_path = crash_dir.join(format!("crash_report_{ts_ms}.zip"));
    let file = File::create(&zip_path)?;
    let mut writer = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    let summary_txt = format_crash_summary_txt(
        &data.attribution,
        data.causal_json.as_deref(),
        &data.environment_json,
        &data.flight_chunks,
        &data.recent_logs,
    );
    writer
        .start_file("SUMMARY.txt", opts)
        .map_err(io::Error::other)?;
    writer.write_all(summary_txt.as_bytes())?;

    writer
        .start_file("crash.dmp", opts)
        .map_err(io::Error::other)?;
    writer.write_all(crash_dmp_bytes)?;

    let attr_json = serde_json::to_string_pretty(&data.attribution).map_err(io::Error::other)?;
    writer
        .start_file("attribution.json", opts)
        .map_err(io::Error::other)?;
    writer.write_all(attr_json.as_bytes())?;

    writer
        .start_file("load_order.json", opts)
        .map_err(io::Error::other)?;
    writer.write_all(data.load_order_json.as_bytes())?;

    writer
        .start_file("mod_graph.json", opts)
        .map_err(io::Error::other)?;
    writer.write_all(data.mod_graph_json.as_bytes())?;

    writer
        .start_file("domains.json", opts)
        .map_err(io::Error::other)?;
    writer.write_all(data.domains_json.as_bytes())?;

    writer
        .start_file("environment.json", opts)
        .map_err(io::Error::other)?;
    writer.write_all(data.environment_json.as_bytes())?;

    let mut jsonl = String::new();
    let count = data.recent_logs.len().min(RING_BUFFER_CAPACITY);
    let start = data.recent_logs.len().saturating_sub(count);
    for line in &data.recent_logs[start..] {
        jsonl.push_str(line.trim());
        jsonl.push('\n');
    }
    if jsonl.is_empty() {
        jsonl.push_str(
            &serde_json::json!({
                "code": data.attribution.error_code,
                "mod_id": data.attribution.mod_id,
            })
            .to_string(),
        );
        jsonl.push('\n');
    }
    writer
        .start_file("recent_logs.jsonl", opts)
        .map_err(io::Error::other)?;
    writer.write_all(jsonl.as_bytes())?;

    if let Some(ref causal_json) = data.causal_json {
        writer
            .start_file("causal.json", opts)
            .map_err(io::Error::other)?;
        writer.write_all(causal_json.as_bytes())?;
    }

    if let Some(ref proxy_boot) = data.proxy_boot_txt {
        writer
            .start_file("proxy_boot.txt", opts)
            .map_err(io::Error::other)?;
        writer.write_all(proxy_boot.as_bytes())?;
    }

    if let Some(ref last_boot) = data.last_boot_json {
        writer
            .start_file("last_boot.json", opts)
            .map_err(io::Error::other)?;
        writer.write_all(last_boot.as_bytes())?;
    }

    for (chunk_name, chunk_bytes) in &data.flight_chunks {
        let clean = Path::new(chunk_name)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("chunk.jsonl");
        writer
            .start_file(format!("flight/{clean}"), opts)
            .map_err(io::Error::other)?;
        writer.write_all(chunk_bytes)?;
    }

    writer.finish().map_err(io::Error::other)?;
    Ok(zip_path)
}

#[cfg(windows)]
pub(crate) mod win_host {
    #![allow(unsafe_code)]

    use std::ffi::{c_void, CStr, OsString};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::io::AsRawHandle;
    use std::path::PathBuf;
    use std::process::{Child, Command};
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE, WAIT_OBJECT_0};
    use windows::Win32::System::Diagnostics::Debug::{
        SetUnhandledExceptionFilter, EXCEPTION_POINTERS, LPTOP_LEVEL_EXCEPTION_FILTER,
    };
    use windows::Win32::System::LibraryLoader::{
        GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
        GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    };
    use windows::Win32::System::Memory::{
        CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_ALL_ACCESS,
        MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
    };
    use windows::Win32::System::Threading::{
        CreateEventW, GetCurrentProcessId, GetCurrentThreadId, SetEvent, WaitForSingleObject,
    };

    use super::{
        CrashSharedMemory, WATCHER_STATE_DEAD, WATCHER_STATE_PENDING, WATCHER_STATE_READY,
    };

    /// `EXCEPTION_CONTINUE_SEARCH`: let the next filter / WER handle the crash.
    const EXCEPTION_CONTINUE_SEARCH: i32 = 0;
    /// How long the filter waits for a not-yet-ready watcher to finish its handshake
    /// (covers a cold start where antivirus scans the freshly spawned watcher).
    const HANDSHAKE_GRACE_MS: u32 = 10_000;
    /// Poll interval while waiting on the watcher.
    const POLL_MS: u32 = 50;
    /// How long the filter waits for the watcher to write the dump and bundle.
    const DUMP_WAIT_MS: u32 = 20_000;

    static ACTIVE_SHM_PTR: AtomicUsize = AtomicUsize::new(0);
    static TRIGGER_EVENT_HANDLE: AtomicUsize = AtomicUsize::new(0);
    static DONE_EVENT_HANDLE: AtomicUsize = AtomicUsize::new(0);
    /// Raw process handle of the spawned watcher (owned by the session's `Child`).
    static WATCHER_PROCESS_HANDLE: AtomicUsize = AtomicUsize::new(0);
    /// Filter that was installed before ours; we chain to it instead of terminating.
    static PREVIOUS_FILTER: AtomicUsize = AtomicUsize::new(0);
    /// Set by the first thread that enters the filter; later crashing threads only chain.
    static FILTER_ENTERED: AtomicU32 = AtomicU32::new(0);
    /// Set once a dump was requested for the current crash (from a guard or the filter).
    static DUMP_TAKEN: AtomicU32 = AtomicU32::new(0);

    fn active_shm() -> Option<&'static CrashSharedMemory> {
        let ptr = ACTIVE_SHM_PTR.load(Ordering::Acquire) as *const CrashSharedMemory;
        // SAFETY: Non-null only while the session's mapped view is alive; all fields are
        // atomics, so a shared reference is sound across threads.
        unsafe { ptr.as_ref() }
    }

    /// Called from the C `__except` filter in `seh_guard.c` while the first-pass search
    /// walks a guarded native call. Records attribution and lets the search continue.
    /// Allocation-free and lock-free.
    ///
    /// # Safety
    ///
    /// `mod_id` and `site`, when non-null, must point to valid NUL-terminated C strings.
    #[no_mangle]
    pub unsafe extern "C" fn fablex_record_seh_fault(
        mod_id: *const core::ffi::c_char,
        site: *const core::ffi::c_char,
        exception_code: u32,
        exception_address: usize,
        exception_pointers: *mut c_void,
    ) {
        let Some(shm) = active_shm() else {
            return;
        };
        let mod_str = if mod_id.is_null() {
            "unknown"
        } else {
            // SAFETY: Caller guarantees a valid NUL-terminated string.
            unsafe { CStr::from_ptr(mod_id) }
                .to_str()
                .unwrap_or("unknown")
        };
        let site_str = if site.is_null() {
            "unknown"
        } else {
            // SAFETY: Caller guarantees a valid NUL-terminated string.
            unsafe { CStr::from_ptr(site) }
                .to_str()
                .unwrap_or("unknown")
        };
        // SAFETY: No preconditions.
        let tid = unsafe { GetCurrentThreadId() };
        if shm.attribution_matches(tid, exception_code, exception_address as u64) {
            // An inner guarded call on this thread already claimed this fault; keep the
            // innermost (most specific) attribution.
            return;
        }
        shm.record_attribution(
            mod_str,
            site_str,
            "FX-E405",
            exception_code,
            exception_address as u64,
            tid,
            exception_pointers as u64,
        );
        // Nothing inside the mod handled this, and the guard never recovers, so the fault
        // is about to reach the game's own handlers. Games with their own crash reporter
        // (Cyberpunk: a __try around its render loop) catch it there and never reach the
        // unhandled-exception filter, so take the dump now, while the context is intact.
        if is_fatal_code(exception_code) {
            crate::runtime_log::flush_crash_best_effort();
            capture_dump(shm);
        }
    }

    /// Exception codes that end the process unless someone recovers: NTSTATUS errors and
    /// C++ exceptions. Informational codes (debug strings, thread names) are not crashes.
    pub(crate) fn is_fatal_code(code: u32) -> bool {
        const MSVC_CPP_EXCEPTION: u32 = 0xE06D_7363;
        code >= 0xC000_0000 || code == MSVC_CPP_EXCEPTION
    }

    /// Signals the watcher and waits for the dump, or falls back to the built-in
    /// allocation-free in-process crash reporter when no external watcher is running.
    fn capture_dump(shm: &CrashSharedMemory) {
        if DUMP_TAKEN.swap(1, Ordering::AcqRel) != 0 {
            return;
        }
        // Signal even while the watcher is PENDING: the trigger is manual-reset, so a
        // slow-starting watcher still sees it once its handshake completes.
        let trig_raw = TRIGGER_EVENT_HANDLE.load(Ordering::Acquire);
        let done_raw = DONE_EVENT_HANDLE.load(Ordering::Acquire);
        let watcher_alive = shm.watcher_state.load(Ordering::Acquire) != WATCHER_STATE_DEAD
            && WATCHER_PROCESS_HANDLE.load(Ordering::Acquire) != 0;
        if watcher_alive && trig_raw != 0 && done_raw != 0 {
            // SAFETY: Signalling our own event handle.
            unsafe {
                let _ = SetEvent(HANDLE(trig_raw as *mut c_void));
            }
            wait_for_dump(shm, done_raw);
        } else {
            crate::inprocess_crash::win_inproc::capture_from_fablex_shm(shm);
        }
    }

    /// Called from the C `__finally` block in `seh_guard.c` when a guarded call returns
    /// normally or is unwound by an outer handler. Clears this thread's attribution.
    #[no_mangle]
    pub extern "C" fn fablex_clear_seh_fault() {
        if let Some(shm) = active_shm() {
            // SAFETY: No preconditions.
            let tid = unsafe { GetCurrentThreadId() };
            if shm.clear_attribution_for_thread(tid) {
                DUMP_TAKEN.store(0, Ordering::Release);
                crate::inprocess_crash::win_inproc::rearm_after_recovery();
            }
        }
    }

    /// Out-of-process crashwatch session owned by [`crate::runtime`].
    #[derive(Debug)]
    pub struct CrashWatchSession {
        shm_handle: HANDLE,
        shm_view: *mut CrashSharedMemory,
        trigger_event: HANDLE,
        done_event: HANDLE,
        child: Option<Child>,
    }

    // SAFETY: Handles and the mapped SHM view are owned solely by this session; the view is
    // only accessed through `&CrashSharedMemory`, whose fields are all atomics.
    unsafe impl Send for CrashWatchSession {}
    // SAFETY: See above; no interior non-atomic state.
    unsafe impl Sync for CrashWatchSession {}

    impl CrashWatchSession {
        pub fn start(
            crash_reports_dir: &std::path::Path,
            breadcrumbs_name: Option<&str>,
        ) -> Option<Self> {
            // SAFETY: No preconditions.
            let pid = unsafe { GetCurrentProcessId() };
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let shm_name = format!("Local\\FableExtCrashShm_{pid}_{nonce}");
            let trig_name = format!("Local\\FableExtCrashTrig_{pid}_{nonce}");
            let done_name = format!("Local\\FableExtCrashDone_{pid}_{nonce}");

            let shm_wide = to_wide_null(&shm_name);
            let trig_wide = to_wide_null(&trig_name);
            let done_wide = to_wide_null(&done_name);

            use windows::Win32::Foundation::INVALID_HANDLE_VALUE;
            let shm_size = core::mem::size_of::<CrashSharedMemory>() as u32;
            // SAFETY: Creating a pagefile-backed named mapping; name is NUL-terminated.
            let shm_handle = unsafe {
                CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    None,
                    PAGE_READWRITE,
                    0,
                    shm_size,
                    PCWSTR::from_raw(shm_wide.as_ptr()),
                )
            }
            .ok()?;

            // SAFETY: Mapping the full section we just created.
            let view = unsafe {
                MapViewOfFile(
                    shm_handle,
                    FILE_MAP_ALL_ACCESS,
                    0,
                    0,
                    core::mem::size_of::<CrashSharedMemory>(),
                )
            };
            if view.Value.is_null() {
                // SAFETY: Closing the handle created above.
                let _ = unsafe { CloseHandle(shm_handle) };
                return None;
            }
            let shm_view = view.Value.cast::<CrashSharedMemory>();
            // SAFETY: Fresh zeroed mapping sized for `CrashSharedMemory`; all-zero is valid.
            unsafe { (*shm_view).init_in_place() };

            let close_all = |events: &[HANDLE]| {
                for h in events {
                    // SAFETY: Each handle was created above.
                    let _ = unsafe { CloseHandle(*h) };
                }
                // SAFETY: Unmapping/closing the view and section created above.
                unsafe {
                    let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: view.Value });
                    let _ = CloseHandle(shm_handle);
                }
            };

            // SAFETY: Named manual-reset events; names are NUL-terminated.
            let Ok(trigger_event) =
                (unsafe { CreateEventW(None, true, false, PCWSTR::from_raw(trig_wide.as_ptr())) })
            else {
                close_all(&[]);
                return None;
            };
            // SAFETY: As above.
            let Ok(done_event) =
                (unsafe { CreateEventW(None, true, false, PCWSTR::from_raw(done_wide.as_ptr())) })
            else {
                close_all(&[trigger_event]);
                return None;
            };

            let child = locate_crashwatch_exe().and_then(|exe_path| {
                let _ = std::fs::create_dir_all(crash_reports_dir);
                let mut cmd = Command::new(exe_path);
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt as _;
                    // The watcher is a console program: no window over the game.
                    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                    cmd.creation_flags(CREATE_NO_WINDOW);
                }
                cmd.arg("--pid")
                    .arg(pid.to_string())
                    .arg("--shm")
                    .arg(&shm_name)
                    .arg("--trigger-event")
                    .arg(&trig_name)
                    .arg("--done-event")
                    .arg(&done_name)
                    .arg("--crash-dir")
                    .arg(crash_reports_dir);
                if let Some(bc_name) = breadcrumbs_name {
                    cmd.arg("--breadcrumbs").arg(bc_name);
                }
                cmd.spawn().ok()
            });

            // SAFETY: The view stays mapped until `Drop`, which clears this pointer first.
            let shm = unsafe { &*shm_view };
            match &child {
                Some(c) => {
                    WATCHER_PROCESS_HANDLE.store(c.as_raw_handle() as usize, Ordering::Release)
                }
                None => {
                    shm.watcher_state
                        .store(WATCHER_STATE_DEAD, Ordering::Release);
                    shm.push_log_line(
                        r#"{"code":"FX-W406","msg":"fablex-crashwatch.exe not found; built-in in-process crash reporting active (no crash.dmp)"}"#,
                    );
                }
            }

            ACTIVE_SHM_PTR.store(shm_view as usize, Ordering::Release);
            TRIGGER_EVENT_HANDLE.store(trigger_event.0 as usize, Ordering::Release);
            DONE_EVENT_HANDLE.store(done_event.0 as usize, Ordering::Release);
            FILTER_ENTERED.store(0, Ordering::Release);
            DUMP_TAKEN.store(0, Ordering::Release);

            // SAFETY: Installing our top-level filter; remember the previous one to chain to.
            let previous = unsafe { SetUnhandledExceptionFilter(Some(unhandled_exception_filter)) };
            PREVIOUS_FILTER.store(filter_addr(previous), Ordering::Release);

            Some(Self {
                shm_handle,
                shm_view,
                trigger_event,
                done_event,
                child,
            })
        }

        fn shm(&self) -> Option<&CrashSharedMemory> {
            // SAFETY: The view is mapped for the lifetime of `self`; fields are atomics.
            unsafe { self.shm_view.as_ref() }
        }

        pub fn update_snapshots(
            &self,
            load_order: &str,
            mod_graph: &str,
            domains: &str,
            environment: &str,
        ) {
            if let Some(shm) = self.shm() {
                shm.set_snapshots(load_order, mod_graph, domains, environment);
            }
        }

        pub fn push_log(&self, line: &str) {
            if let Some(shm) = self.shm() {
                shm.push_log_line(line);
            }
        }

        /// Puts our unhandled-exception filter back on top if the game replaced it, and
        /// chains to the game's filter from then on. Games install their own crash
        /// handler after Stage 0 (Cyberpunk's freezes the process with its reporter), so
        /// this runs from the frame tick. Returns `true` when it took the slot back.
        pub fn reassert_filter(&self) -> bool {
            let ours = unhandled_exception_filter as *const () as usize;
            // SAFETY: Installing our own filter; the OS returns the current one.
            let current = filter_addr(unsafe {
                SetUnhandledExceptionFilter(Some(unhandled_exception_filter))
            });
            if current == ours {
                return false;
            }
            // Someone installed over us: chain to them. Their filter chains to whatever it
            // replaced (ours, or the one we chained to), so nothing is lost.
            PREVIOUS_FILTER.store(current, Ordering::Release);
            true
        }

        /// Returns `true` once the watcher has completed its handshake and is still running.
        /// Marks the watcher dead (and returns `false`) if it has exited.
        #[allow(dead_code)]
        pub fn watcher_alive(&self) -> bool {
            self.shm().is_some_and(watcher_ready_now)
        }
    }

    impl Drop for CrashWatchSession {
        fn drop(&mut self) {
            // Restore the previous filter, unless someone replaced ours after we installed it.
            let previous = PREVIOUS_FILTER.load(Ordering::Acquire);
            // SAFETY: Re-installing a filter pointer previously returned by the OS (or none).
            let current = unsafe { SetUnhandledExceptionFilter(filter_from_addr(previous)) };
            let ours = unhandled_exception_filter as *const () as usize;
            if filter_addr(current) == ours {
                PREVIOUS_FILTER.store(0, Ordering::Release);
            } else {
                // Someone installed over us and may still chain to our filter: put theirs
                // back and keep PREVIOUS_FILTER so our (now inert) filter still chains on.
                // SAFETY: Re-installing the filter the OS just returned.
                let _ = unsafe { SetUnhandledExceptionFilter(current) };
            }

            ACTIVE_SHM_PTR.store(0, Ordering::Release);
            TRIGGER_EVENT_HANDLE.store(0, Ordering::Release);
            DONE_EVENT_HANDLE.store(0, Ordering::Release);
            WATCHER_PROCESS_HANDLE.store(0, Ordering::Release);
            if !self.shm_view.is_null() {
                // SAFETY: Unmapping the view created in `start`.
                let _ = unsafe {
                    UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                        Value: self.shm_view.cast(),
                    })
                };
                self.shm_view = core::ptr::null_mut();
            }
            // SAFETY: Closing handles created in `start`.
            unsafe {
                let _ = CloseHandle(self.done_event);
                let _ = CloseHandle(self.trigger_event);
                let _ = CloseHandle(self.shm_handle);
            }
            // The watcher sees our process handle signal and exits on its own.
            drop(self.child.take());
        }
    }

    fn filter_addr(f: LPTOP_LEVEL_EXCEPTION_FILTER) -> usize {
        f.map(|f| f as usize).unwrap_or(0)
    }

    fn filter_from_addr(addr: usize) -> LPTOP_LEVEL_EXCEPTION_FILTER {
        if addr == 0 {
            return None;
        }
        // SAFETY: `addr` came from `filter_addr` on a value the OS returned, so it is a
        // valid `LPTOP_LEVEL_EXCEPTION_FILTER` function pointer.
        Some(unsafe {
            core::mem::transmute::<usize, unsafe extern "system" fn(*const EXCEPTION_POINTERS) -> i32>(
                addr,
            )
        })
    }

    /// Non-blocking watcher liveness check. Marks the watcher dead if its process exited.
    fn watcher_ready_now(shm: &CrashSharedMemory) -> bool {
        let raw = WATCHER_PROCESS_HANDLE.load(Ordering::Acquire);
        if raw == 0 {
            shm.watcher_state
                .store(WATCHER_STATE_DEAD, Ordering::Release);
            return false;
        }
        // SAFETY: Zero-timeout wait on the watcher's process handle, owned by the session.
        if unsafe { WaitForSingleObject(HANDLE(raw as *mut c_void), 0) } == WAIT_OBJECT_0 {
            shm.watcher_state
                .store(WATCHER_STATE_DEAD, Ordering::Release);
            return false;
        }
        shm.watcher_state.load(Ordering::Acquire) == WATCHER_STATE_READY
    }

    /// Filter-side wait for the dump. The trigger was already set, so a watcher that is
    /// still starting (for example while antivirus scans the fresh exe) finds it as soon as
    /// its handshake completes. Waits until the dump is done, the watcher exits, the
    /// handshake grace runs out while still PENDING, or the dump timeout passes once READY.
    fn wait_for_dump(shm: &CrashSharedMemory, done_raw: usize) {
        let done = HANDLE(done_raw as *mut c_void);
        let mut pending_waited = 0u32;
        let mut ready_waited = 0u32;
        loop {
            // SAFETY: Short bounded wait on our own manual-reset event.
            if unsafe { WaitForSingleObject(done, POLL_MS) } == WAIT_OBJECT_0 {
                return;
            }
            if watcher_ready_now(shm) {
                ready_waited += POLL_MS;
                if ready_waited >= DUMP_WAIT_MS {
                    return;
                }
                continue;
            }
            match shm.watcher_state.load(Ordering::Acquire) {
                WATCHER_STATE_PENDING if pending_waited < HANDSHAKE_GRACE_MS => {
                    pending_waited += POLL_MS;
                }
                _ => {
                    shm.watcher_state
                        .store(WATCHER_STATE_DEAD, Ordering::Release);
                    return;
                }
            }
        }
    }

    /// Wait used by a second crashing thread while the first one is still in the filter:
    /// waits while the watcher is PENDING or READY, bounded by the grace plus dump time.
    fn wait_for_other_thread_dump(done_raw: usize) {
        let done = HANDLE(done_raw as *mut c_void);
        let mut waited = 0u32;
        while waited < HANDSHAKE_GRACE_MS + DUMP_WAIT_MS {
            let state = active_shm()
                .map(|shm| shm.watcher_state.load(Ordering::Acquire))
                .unwrap_or(WATCHER_STATE_DEAD);
            if state != WATCHER_STATE_PENDING && state != WATCHER_STATE_READY {
                return;
            }
            // SAFETY: Short bounded wait on our own manual-reset event.
            if unsafe { WaitForSingleObject(done, POLL_MS) } == WAIT_OBJECT_0 {
                return;
            }
            waited += POLL_MS;
        }
    }

    fn chain_previous(ep: *const EXCEPTION_POINTERS) -> i32 {
        let prev = PREVIOUS_FILTER.load(Ordering::Acquire);
        if prev == 0 || prev == unhandled_exception_filter as *const () as usize {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        match filter_from_addr(prev) {
            // SAFETY: Calling the filter that was installed before ours, with the same pointers.
            Some(f) => unsafe { f(ep) },
            None => EXCEPTION_CONTINUE_SEARCH,
        }
    }

    /// Top-level unhandled-exception filter.
    ///
    /// Allocation-free and lock-free: records (or confirms) attribution in the SHM, signals
    /// the watcher only if its handshake succeeded, waits for the dump, then chains to the
    /// previous filter. It never terminates the process itself, so the game's own crash
    /// reporter and WER still run.
    unsafe extern "system" fn unhandled_exception_filter(ep: *const EXCEPTION_POINTERS) -> i32 {
        if FILTER_ENTERED.swap(1, Ordering::AcqRel) != 0 {
            // A second thread crashed while the first is dumping: let that dump finish first.
            let done_raw = DONE_EVENT_HANDLE.load(Ordering::Acquire);
            if done_raw != 0 {
                wait_for_other_thread_dump(done_raw);
            }
            return chain_previous(ep);
        }

        if let Some(shm) = active_shm() {
            // SAFETY: `ep` comes from the OS and is valid for the duration of the filter.
            let rec = unsafe { ep.as_ref() }.and_then(|p| unsafe { p.ExceptionRecord.as_ref() });
            if let Some(exc) = rec {
                let code = exc.ExceptionCode.0 as u32;
                let addr = exc.ExceptionAddress as u64;
                // SAFETY: No preconditions.
                let tid = unsafe { GetCurrentThreadId() };
                if shm.attribution_matches(tid, code, addr) {
                    shm.exception_pointers_addr
                        .store(ep as u64, Ordering::Release);
                } else {
                    shm.record_attribution(
                        "unknown",
                        "unhandled",
                        "FX-E405",
                        code,
                        addr,
                        tid,
                        ep as u64,
                    );
                    // Not a guarded mod call: report it as unattributed.
                    shm.fault_recorded.store(0, Ordering::Release);
                }
            }

            crate::runtime_log::flush_crash_best_effort();
            capture_dump(shm);
        }

        let result = chain_previous(ep);
        // If the process survives (a chained filter returned CONTINUE_EXECUTION, or the
        // game called UnhandledExceptionFilter from its own handler), re-arm for the next crash.
        FILTER_ENTERED.store(0, Ordering::Release);
        DUMP_TAKEN.store(0, Ordering::Release);
        crate::inprocess_crash::win_inproc::rearm_after_recovery();
        result
    }

    pub(crate) fn locate_crashwatch_exe() -> Option<PathBuf> {
        let mut hmod = HMODULE::default();
        // SAFETY: Querying our own module by an address inside it, without changing refcount.
        if unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                    | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                PCWSTR::from_raw(locate_crashwatch_exe as *const () as *const u16),
                &mut hmod,
            )
        }
        .is_ok()
        {
            let mut buf = vec![0u16; 32_768];
            // SAFETY: `buf` is writable UTF-16 storage.
            let n = unsafe { GetModuleFileNameW(Some(hmod), &mut buf) };
            if n > 0 {
                let dll_path = PathBuf::from(OsString::from_wide(&buf[..n as usize]));
                if let Some(dir) = dll_path.parent() {
                    let sibling = dir.join("fablex-crashwatch.exe");
                    if sibling.is_file() {
                        return Some(sibling);
                    }
                }
            }
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let staged = dir
                    .join("FableExtMods")
                    .join("_bin")
                    .join("fablex-crashwatch.exe");
                if staged.is_file() {
                    return Some(staged);
                }
                let direct = dir.join("fablex-crashwatch.exe");
                if direct.is_file() {
                    return Some(direct);
                }
            }
        }
        None
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        let mut wide: Vec<u16> = std::ffi::OsStr::new(s).encode_wide().collect();
        wide.push(0);
        wide
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn fit_json_array_keeps_valid_json_and_counts_what_was_cut() {
        let items: Vec<serde_json::Value> = (0..5_000)
            .map(|i| serde_json::json!(format!("some_long_mod_name_{i:05}")))
            .collect();
        let small = super::fit_json_array(&items[..3], 1_024);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&small).unwrap(),
            serde_json::json!([
                "some_long_mod_name_00000",
                "some_long_mod_name_00001",
                "some_long_mod_name_00002"
            ])
        );

        let cut = super::fit_json_array(&items, super::SNAPSHOT_LIST_BYTES);
        assert!(cut.len() <= super::SNAPSHOT_LIST_BYTES);
        let parsed: Vec<serde_json::Value> = serde_json::from_str(&cut).unwrap();
        let marker = parsed.last().unwrap();
        assert_eq!(marker["truncated"], true);
        assert_eq!(marker["total"], 5_000);
        let shown = marker["shown"].as_u64().unwrap() as usize;
        assert_eq!(shown, parsed.len() - 1);
        assert!(shown > 2_000, "only {shown} mod ids fit in 64 KiB");
    }

    use super::*;
    use std::sync::Arc;

    #[test]
    fn attribution_clears_when_guarded_call_returns_on_same_thread_only() {
        let shm = CrashSharedMemory::new_boxed();
        shm.record_attribution("mod_a", "on_tick", "FX-E405", 0xC000_0005, 0x1234, 7, 0x10);
        assert!(shm.attribution_matches(7, 0xC000_0005, 0x1234));
        assert!(!shm.attribution_matches(8, 0xC000_0005, 0x1234));
        assert!(!shm.attribution_matches(7, 0xC000_0005, 0x9999));

        // Another thread returning from its own guarded call must not clear it.
        assert!(!shm.clear_attribution_for_thread(8));
        assert!(shm.attribution_matches(7, 0xC000_0005, 0x1234));

        assert!(shm.clear_attribution_for_thread(7));
        assert!(!shm.attribution_matches(7, 0xC000_0005, 0x1234));
        let bundle = shm.to_bundle_data();
        assert_eq!(bundle.attribution.mod_id, "unknown");
        assert!(bundle.recent_logs.iter().any(|l| l.contains("FX-W405")));
    }

    #[test]
    fn record_attribution_writes_valid_escaped_json() {
        let shm = CrashSharedMemory::new_boxed();
        shm.record_attribution("we\"ird\\mod\n", "site", "FX-E405", 1, 2, 3, 0);
        let logs = shm.read_recent_logs();
        let v: serde_json::Value = serde_json::from_str(logs.last().unwrap()).unwrap();
        assert_eq!(v["mod_id"], "we\"ird\\mod\n");
        assert_eq!(v["exception_code"], "0x00000001");
        assert_eq!(v["thread_id"], 3);
    }

    #[test]
    fn long_lines_are_cut_on_a_char_boundary() {
        let shm = CrashSharedMemory::new_boxed();
        let line = "é".repeat(RING_SLOT_BYTES); // 2 bytes per char
        shm.push_log_line(&line);
        let logs = shm.read_recent_logs();
        assert_eq!(logs.len(), 1);
        assert!(logs[0].len() <= RING_SLOT_BYTES);
        assert!(logs[0].chars().all(|c| c == 'é'));
    }

    #[test]
    fn concurrent_writers_never_produce_torn_lines() {
        let shm: Arc<CrashSharedMemory> = Arc::from(CrashSharedMemory::new_boxed());
        let threads: Vec<_> = (0..8)
            .map(|t| {
                let shm = Arc::clone(&shm);
                std::thread::spawn(move || {
                    for i in 0..2_000 {
                        let line =
                            format!("{{\"t\":{t},\"i\":{i},\"pad\":\"{}\"}}", "x".repeat(t * 40));
                        shm.push_log_line(&line);
                    }
                })
            })
            .collect();
        // Read concurrently while writers run.
        for _ in 0..50 {
            for l in shm.read_recent_logs() {
                serde_json::from_str::<serde_json::Value>(&l).expect("torn line surfaced");
            }
        }
        for t in threads {
            t.join().unwrap();
        }
        let logs = shm.read_recent_logs();
        assert_eq!(logs.len(), RING_BUFFER_CAPACITY);
        for l in logs {
            serde_json::from_str::<serde_json::Value>(&l).unwrap();
        }
    }

    #[test]
    fn shm_layout_is_stable_for_the_watcher() {
        // The watcher maps the same struct; `watcher_state` reuses the old padding slot.
        assert_eq!(std::mem::offset_of!(CrashSharedMemory, watcher_state), 20);
        assert_eq!(
            std::mem::offset_of!(CrashSharedMemory, exception_address),
            24
        );
        assert_eq!(std::mem::size_of::<AtomicU8>(), 1);
    }
}
