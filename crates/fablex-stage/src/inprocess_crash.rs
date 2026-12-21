//! Built-in allocation-free in-process crash reporter (`crash_report_<timestamp>.zip`).
//!
//! When the optional out-of-process watcher (`fablex-crashwatch.exe`) is not installed —
//! for example in the DLL-only player runtime — or exits unexpectedly, `fablex_core.dll`
//! falls back to this module inside the crash exception filter.
//!
//! # Crash-path guarantees
//!
//! Everything invoked on the crash path is strictly **allocation-free**, **lock-free**, and
//! **panic-free**:
//! - Output buffers are pre-allocated once at Stage 0 inside [`InProcessCrashState`] (or sit
//!   in small fixed-size stack buffers).
//! - The archive is written as a standard uncompressed (method `0`, STORED) ZIP with IEEE
//!   802.3 CRC-32 checksums, readable by `zip::ZipArchive`, Python `zipfile`, Windows
//!   Explorer, `fablex doctor`, `mo2-plugin`, and the web log reader.
//! - Because no `crash.dmp` memory dump is captured in-process, the generated zip is tiny
//!   and safe to share without stripping memory dumps. Installing the optional Diagnostics &
//!   Crash Watcher package automatically upgrades to full out-of-process minidumps.

use std::fmt::Write as _;
use std::sync::atomic::{fence, AtomicU32, AtomicU8, Ordering};

use crate::crash_protocol::{LogRingSlot, RING_SLOT_BYTES, SNAPSHOT_LIST_BYTES};

/// Maximum number of recent JSONL lines retained in the in-process fallback ring buffer.
pub const INPROC_LOG_CAPACITY: usize = 64;

/// Maximum number of stack frames resolved in-process.
pub const INPROC_STACK_FRAMES: usize = 16;

/// Maximum UTF-8 bytes in a single formatted stack frame label (`module.dll+0xOFFSET`).
pub const INPROC_FRAME_LABEL_BYTES: usize = 160;

/// Maximum UTF-8 bytes in the pre-allocated text buffer used to format `SUMMARY.txt`,
/// `attribution.json`, or `recent_logs.jsonl` without heap allocation.
const TEXT_STAGE_BYTES: usize = 32_768;

/// Maximum UTF-16 code units stored for the pre-encoded crash reports directory path.
#[cfg_attr(not(windows), allow(dead_code))]
const CRASH_DIR_U16_CAP: usize = 512;

/// Ring-slot busy marker (matches [`crate::crash_protocol`]).
const SLOT_BUSY: u32 = u32::MAX;

/// Maximum entries written into one stored crash ZIP.
const MAX_ZIP_ENTRIES: usize = 10;

/// Maximum filename length for one ZIP entry.
const MAX_ENTRY_NAME_BYTES: usize = 48;

/// Stack-allocated UTF-8 string buffer (allocation-free `fmt::Write`).
#[derive(Clone, Copy)]
pub struct FixedBuf<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> std::fmt::Debug for FixedBuf<N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("FixedBuf").field(&self.as_str()).finish()
    }
}

impl<const N: usize> Default for FixedBuf<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> FixedBuf<N> {
    /// Creates an empty fixed-capacity UTF-8 buffer.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            buf: [0; N],
            len: 0,
        }
    }

    /// Resets the buffer length to zero.
    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// Returns the written bytes as a UTF-8 slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        // `push_str` only copies whole UTF-8 scalar values.
        std::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }

    /// Returns the written bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    /// Appends as many whole UTF-8 characters from `s` as fit in the remaining space.
    pub fn push_str(&mut self, s: &str) {
        let room = N.saturating_sub(self.len);
        let piece = truncate_utf8(s, room);
        self.buf[self.len..self.len + piece.len()].copy_from_slice(piece.as_bytes());
        self.len += piece.len();
    }

    /// Appends a quoted JSON string with proper escaping.
    pub fn push_json_str(&mut self, s: &str) {
        self.push_str("\"");
        for ch in s.chars() {
            match ch {
                '"' => self.push_str("\\\""),
                '\\' => self.push_str("\\\\"),
                '\n' => self.push_str("\\n"),
                '\r' => self.push_str("\\r"),
                '\t' => self.push_str("\\t"),
                c if (c as u32) < 0x20 => {
                    let _ = write!(self, "\\u{:04x}", c as u32);
                }
                c => {
                    let mut tmp = [0u8; 4];
                    self.push_str(c.encode_utf8(&mut tmp));
                }
            }
        }
        self.push_str("\"");
    }
}

impl<const N: usize> std::fmt::Write for FixedBuf<N> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.push_str(s);
        Ok(())
    }
}

/// Formatted stack frame label (`module.dll+0xOFFSET` or raw hex address).
pub type StackFrameLabel = FixedBuf<INPROC_FRAME_LABEL_BYTES>;

/// Crash metadata passed to the allocation-free in-process report writer.
#[derive(Debug)]
pub struct InProcessFault<'a> {
    /// Diagnostic code (`"FX-E405"`).
    pub error_code: &'a str,
    /// Attributed mod identifier, or `"unknown"`.
    pub mod_id: &'a str,
    /// Lifecycle callback site, or `"unhandled"`.
    pub callback_site: &'a str,
    /// Raw Windows SEH exception code (`0xC0000005`, etc.).
    pub exception_code: u32,
    /// Faulting instruction pointer.
    pub exception_address: u64,
    /// Faulting OS thread ID.
    pub thread_id: u32,
    /// Basename + offset of the faulting module (`"my_mod.dll+0x1234"`), or `"unknown"`.
    pub faulting_module: &'a str,
    /// Captured stack frames (basename + offset, never full local paths).
    pub frames: &'a [StackFrameLabel],
}

/// Pre-allocated atomic state used by the in-process crash fallback on both runtimes.
///
/// Allocated once at Stage 0 via [`Self::new_boxed`]. Every field written during normal
/// execution is atomic so concurrent reads/writes never alias `&mut`. The staging buffers
/// (`text_stage`, `copy_stage`) are only touched by the single crashing thread that wins
/// the one-shot crash guard.
pub struct InProcessCrashState {
    /// Pre-encoded UTF-16 crash reports directory path (without trailing NUL).
    #[cfg_attr(not(windows), allow(dead_code))]
    crash_dir_len: AtomicU32,
    #[cfg_attr(not(windows), allow(dead_code))]
    crash_dir_u16: [AtomicU32; CRASH_DIR_U16_CAP],
    /// Monotonic write sequence for `logs`.
    ring_write_seq: AtomicU32,
    /// Snapshot `load_order.json` bytes.
    load_order_len: AtomicU32,
    load_order_json: [AtomicU8; SNAPSHOT_LIST_BYTES],
    /// Snapshot `mod_graph.json` bytes.
    mod_graph_len: AtomicU32,
    mod_graph_json: [AtomicU8; SNAPSHOT_LIST_BYTES],
    /// Snapshot `domains.json` bytes.
    domains_len: AtomicU32,
    domains_json: [AtomicU8; 8_192],
    /// Snapshot `environment.json` bytes.
    environment_len: AtomicU32,
    environment_json: [AtomicU8; 8_192],
    /// Recent structured JSONL log lines.
    logs: [LogRingSlot; INPROC_LOG_CAPACITY],
    /// Pre-allocated single-writer staging area for formatted text entries (`SUMMARY.txt`,
    /// `attribution.json`, `recent_logs.jsonl`).
    text_stage: [AtomicU8; TEXT_STAGE_BYTES],
    /// Pre-allocated single-writer staging area used to freeze an atomic snapshot before
    /// computing CRC-32 and streaming to disk (guarantees CRC matches written bytes).
    copy_stage: [AtomicU8; SNAPSHOT_LIST_BYTES],
}

impl std::fmt::Debug for InProcessCrashState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InProcessCrashState")
            .field(
                "ring_write_seq",
                &self.ring_write_seq.load(Ordering::Relaxed),
            )
            .field(
                "load_order_len",
                &self.load_order_len.load(Ordering::Relaxed),
            )
            .finish()
    }
}

impl InProcessCrashState {
    /// Allocates and initializes a boxed [`InProcessCrashState`] without placing ~240 KB
    /// on the thread stack.
    #[must_use]
    #[allow(unsafe_code)]
    pub fn new_boxed(crash_reports_dir: &std::path::Path) -> Box<Self> {
        let layout = std::alloc::Layout::new::<Self>();
        // SAFETY: `InProcessCrashState` consists solely of atomic integers/bytes where
        // all-zero is a valid initialized representation.
        let ptr = unsafe { std::alloc::alloc_zeroed(layout).cast::<Self>() };
        if ptr.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        // SAFETY: `ptr` was just allocated with the exact layout of `Self`.
        let boxed = unsafe { Box::from_raw(ptr) };
        boxed.init_in_place(crash_reports_dir);
        boxed
    }

    fn init_in_place(&self, crash_reports_dir: &std::path::Path) {
        write_atomic_str(&self.load_order_json, &self.load_order_len, "[]");
        write_atomic_str(&self.mod_graph_json, &self.mod_graph_len, "{}");
        write_atomic_str(&self.domains_json, &self.domains_len, "{}");
        write_atomic_str(&self.environment_json, &self.environment_len, "{}");

        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            let mut n = 0usize;
            for unit in crash_reports_dir.as_os_str().encode_wide() {
                if n >= CRASH_DIR_U16_CAP {
                    break;
                }
                self.crash_dir_u16[n].store(u32::from(unit), Ordering::Relaxed);
                n += 1;
            }
            self.crash_dir_len.store(n as u32, Ordering::Release);
        }
        #[cfg(not(windows))]
        {
            let _ = crash_reports_dir;
            self.crash_dir_len.store(0, Ordering::Release);
        }
    }

    /// Updates the four JSON snapshots embedded into in-process crash bundles.
    pub fn update_snapshots(
        &self,
        load_order: &str,
        mod_graph: &str,
        domains: &str,
        environment: &str,
    ) {
        write_atomic_str(&self.load_order_json, &self.load_order_len, load_order);
        write_atomic_str(&self.mod_graph_json, &self.mod_graph_len, mod_graph);
        write_atomic_str(&self.domains_json, &self.domains_len, domains);
        write_atomic_str(&self.environment_json, &self.environment_len, environment);
    }

    /// Appends a JSONL log line into the lock-free ring buffer. Allocation-free.
    pub fn push_log_line(&self, line: &str) {
        let mut seq = self
            .ring_write_seq
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        while seq == 0 || seq == SLOT_BUSY {
            seq = self
                .ring_write_seq
                .fetch_add(1, Ordering::AcqRel)
                .wrapping_add(1);
        }
        let idx = ((seq.wrapping_sub(1)) as usize) % INPROC_LOG_CAPACITY;
        let slot = &self.logs[idx];
        let bytes = truncate_utf8(line.trim(), RING_SLOT_BYTES).as_bytes();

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

    /// Writes a complete uncompressed `crash_report_<timestamp>.zip` into `sink` using only
    /// pre-allocated buffers and bounded stack space (zero heap allocations).
    ///
    /// Returns `true` when every byte of the archive was written cleanly.
    pub fn write_bundle_to_sink<W: RawWriter>(
        &self,
        fault: &InProcessFault<'_>,
        sink: &mut W,
    ) -> bool {
        let mut zip = StoredZipWriter::new(sink);

        // 1. SUMMARY.txt
        let summary_len = self.format_summary_into_stage(fault);
        if !self.add_text_stage_entry(&mut zip, "SUMMARY.txt", summary_len) {
            return false;
        }

        // 2. attribution.json
        let attr_len = self.format_attribution_into_stage(fault);
        if !self.add_text_stage_entry(&mut zip, "attribution.json", attr_len) {
            return false;
        }

        // 3. Snapshots (frozen into copy_stage so CRC-32 always matches written bytes)
        if !self.add_snapshot_entry(
            &mut zip,
            "load_order.json",
            &self.load_order_json,
            &self.load_order_len,
            b"[]",
        ) {
            return false;
        }
        if !self.add_snapshot_entry(
            &mut zip,
            "mod_graph.json",
            &self.mod_graph_json,
            &self.mod_graph_len,
            b"{}",
        ) {
            return false;
        }
        if !self.add_snapshot_entry(
            &mut zip,
            "domains.json",
            &self.domains_json,
            &self.domains_len,
            b"{}",
        ) {
            return false;
        }
        if !self.add_snapshot_entry(
            &mut zip,
            "environment.json",
            &self.environment_json,
            &self.environment_len,
            b"{}",
        ) {
            return false;
        }

        // 4. recent_logs.jsonl
        let logs_len = self.format_recent_logs_into_stage(fault);
        if !self.add_text_stage_entry(&mut zip, "recent_logs.jsonl", logs_len) {
            return false;
        }

        zip.finish()
    }

    fn add_text_stage_entry<W: RawWriter>(
        &self,
        zip: &mut StoredZipWriter<'_, W>,
        name: &str,
        len: usize,
    ) -> bool {
        let len = len.min(TEXT_STAGE_BYTES);
        let crc = crc32_atomic(&self.text_stage, len);
        zip.add_atomic_entry(name, &self.text_stage, len, crc)
    }

    fn add_snapshot_entry<W: RawWriter>(
        &self,
        zip: &mut StoredZipWriter<'_, W>,
        name: &str,
        src: &[AtomicU8],
        src_len: &AtomicU32,
        fallback: &[u8],
    ) -> bool {
        let n = (src_len.load(Ordering::Acquire) as usize)
            .min(src.len())
            .min(SNAPSHOT_LIST_BYTES);
        if n == 0 {
            return zip.add_slice_entry(name, fallback);
        }
        for i in 0..n {
            self.copy_stage[i].store(src[i].load(Ordering::Relaxed), Ordering::Relaxed);
        }
        let crc = crc32_atomic(&self.copy_stage, n);
        zip.add_atomic_entry(name, &self.copy_stage, n, crc)
    }

    fn collect_sorted_log_indices(&self) -> ([(u32, u8); INPROC_LOG_CAPACITY], usize) {
        let mut order = [(0u32, 0u8); INPROC_LOG_CAPACITY];
        let mut count = 0usize;
        for (idx, slot) in self.logs.iter().enumerate() {
            let seq = slot.seq.load(Ordering::Acquire);
            if seq == 0 || seq == SLOT_BUSY {
                continue;
            }
            let len = slot.len.load(Ordering::Relaxed);
            if len == 0 {
                continue;
            }
            order[count] = (seq, idx as u8);
            count += 1;
        }
        // Simple in-place insertion sort on up to 64 entries.
        for i in 1..count {
            let key = order[i];
            let mut j = i;
            while j > 0 && order[j - 1].0 > key.0 {
                order[j] = order[j - 1];
                j -= 1;
            }
            order[j] = key;
        }
        (order, count)
    }

    fn format_summary_into_stage(&self, fault: &InProcessFault<'_>) -> usize {
        let mut w = AtomicStageWriter::new(&self.text_stage);
        let direct_mod =
            (!fault.mod_id.is_empty() && fault.mod_id != "unknown").then_some(fault.mod_id);
        let exc_label = exception_code_label(fault.exception_code);

        let _ = writeln!(w, "FableExt Crash Report Summary");
        let _ = writeln!(w, "=============================");
        let _ = writeln!(w, "FableExt Version:       v{}", env!("CARGO_PKG_VERSION"));
        let _ = writeln!(
            w,
            "Capture Mode:           in-process (built-in; no crash.dmp)"
        );
        if let Some(m) = direct_mod {
            let _ = writeln!(
                w,
                "Most Likely Mod:        {m} (active guarded callback: {})",
                fault.callback_site
            );
        } else {
            let _ = writeln!(
                w,
                "Most Likely Mod:        unknown (no single mod was active at the crash site)"
            );
        }
        let _ = writeln!(
            w,
            "Fault Reason:           {} - 0x{:08X} ({exc_label})",
            fault.error_code, fault.exception_code
        );
        let _ = writeln!(w, "Callback Site:          {}", fault.callback_site);
        let _ = writeln!(
            w,
            "Fault Address / Thread: 0x{:016X} (tid {})",
            fault.exception_address, fault.thread_id
        );
        let _ = writeln!(w, "Faulting Module:        {}", fault.faulting_module);

        if !fault.frames.is_empty() {
            let _ = writeln!(w);
            let _ = writeln!(w, "Stack Trace (module+offset):");
            for (i, frame) in fault.frames.iter().enumerate() {
                let text = frame.as_str();
                if !text.is_empty() {
                    let _ = writeln!(w, "  #{i:02} {text}");
                }
            }
        }

        let (order, count) = self.collect_sorted_log_indices();
        if count > 0 {
            let _ = writeln!(w);
            let _ = writeln!(w, "Recent Runtime Log Entries:");
            let start = count.saturating_sub(5);
            let mut line_buf = [0u8; RING_SLOT_BYTES];
            for &(_, idx) in &order[start..count] {
                let slot = &self.logs[idx as usize];
                let n = read_slot_bytes(slot, &mut line_buf);
                if n > 0 {
                    if let Ok(text) = std::str::from_utf8(&line_buf[..n]) {
                        let _ = writeln!(w, "  {}", text.trim());
                    }
                }
            }
        }

        let _ = writeln!(w);
        let _ = writeln!(w, "NOTES:");
        let _ = writeln!(
            w,
            "  This report was written by FableExt's built-in in-process crash handler."
        );
        let _ = writeln!(
            w,
            "  It contains no crash.dmp memory dump, so it is safe to share in bug reports."
        );
        let _ = writeln!(
            w,
            "  For full out-of-process minidumps (crash.dmp), install the optional"
        );
        let _ = writeln!(
            w,
            "  FableExt Diagnostics & Crash Watcher package from GitHub Releases."
        );
        w.len
    }

    fn format_attribution_into_stage(&self, fault: &InProcessFault<'_>) -> usize {
        let mut w = AtomicStageWriter::new(&self.text_stage);
        w.push_str("{\n  \"error_code\": ");
        w.push_json_str(fault.error_code);
        w.push_str(",\n  \"mod_id\": ");
        w.push_json_str(fault.mod_id);
        w.push_str(",\n  \"callback_site\": ");
        w.push_json_str(fault.callback_site);
        let _ = write!(
            w,
            ",\n  \"exception_code\": \"0x{:08X}\",\n  \"exception_address\": \"0x{:016X}\",\n  \"thread_id\": {},\n  \"faulting_module\": ",
            fault.exception_code, fault.exception_address, fault.thread_id
        );
        w.push_json_str(fault.faulting_module);
        w.push_str(",\n  \"capture_mode\": \"in_process\"\n}\n");
        w.len
    }

    fn format_recent_logs_into_stage(&self, fault: &InProcessFault<'_>) -> usize {
        let mut w = AtomicStageWriter::new(&self.text_stage);
        let (order, count) = self.collect_sorted_log_indices();
        let mut line_buf = [0u8; RING_SLOT_BYTES];
        for &(_, idx) in &order[..count] {
            let slot = &self.logs[idx as usize];
            let n = read_slot_bytes(slot, &mut line_buf);
            if n > 0 {
                if let Ok(text) = std::str::from_utf8(&line_buf[..n]) {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        w.push_str(trimmed);
                        w.push_str("\n");
                    }
                }
            }
        }
        if w.len == 0 {
            w.push_str("{\"code\":");
            w.push_json_str(fault.error_code);
            w.push_str(",\"mod_id\":");
            w.push_json_str(fault.mod_id);
            w.push_str(",\"capture_mode\":\"in_process\"}\n");
        }
        w.len
    }
}

/// Sink abstraction so the stored-ZIP writer runs identically on Win32 `HANDLE` and in-memory
/// test buffers.
pub trait RawWriter {
    /// Writes every byte of `bytes`, returning `false` on I/O failure.
    fn write_all_bytes(&mut self, bytes: &[u8]) -> bool;
}

impl RawWriter for Vec<u8> {
    fn write_all_bytes(&mut self, bytes: &[u8]) -> bool {
        self.extend_from_slice(bytes);
        true
    }
}

#[derive(Clone, Copy)]
struct ZipEntryRecord {
    name: [u8; MAX_ENTRY_NAME_BYTES],
    name_len: u16,
    crc32: u32,
    size: u32,
    local_offset: u32,
}

impl ZipEntryRecord {
    const fn empty() -> Self {
        Self {
            name: [0; MAX_ENTRY_NAME_BYTES],
            name_len: 0,
            crc32: 0,
            size: 0,
            local_offset: 0,
        }
    }
}

/// Allocation-free uncompressed (STORED, method 0) ZIP archive writer.
struct StoredZipWriter<'a, W: RawWriter> {
    sink: &'a mut W,
    entries: [ZipEntryRecord; MAX_ZIP_ENTRIES],
    entry_count: usize,
    offset: u32,
}

impl<'a, W: RawWriter> StoredZipWriter<'a, W> {
    fn new(sink: &'a mut W) -> Self {
        Self {
            sink,
            entries: [ZipEntryRecord::empty(); MAX_ZIP_ENTRIES],
            entry_count: 0,
            offset: 0,
        }
    }

    fn write_bytes(&mut self, bytes: &[u8]) -> bool {
        if !self.sink.write_all_bytes(bytes) {
            return false;
        }
        self.offset = self.offset.saturating_add(bytes.len() as u32);
        true
    }

    fn start_entry(&mut self, name: &str, size: u32, crc: u32) -> bool {
        let name_bytes = name.as_bytes();
        if self.entry_count >= MAX_ZIP_ENTRIES || name_bytes.len() > MAX_ENTRY_NAME_BYTES {
            return false;
        }
        let local_offset = self.offset;
        let name_len = name_bytes.len() as u16;
        let mut hdr = [0u8; 30];
        hdr[0..4].copy_from_slice(&0x0403_4B50u32.to_le_bytes()); // Local file header signature
        hdr[4..6].copy_from_slice(&20u16.to_le_bytes()); // Version needed: 2.0
        hdr[6..8].copy_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 filename flag
        hdr[8..10].copy_from_slice(&0u16.to_le_bytes()); // Method: 0 (STORED)
        hdr[10..12].copy_from_slice(&0u16.to_le_bytes()); // Mod time
        hdr[12..14].copy_from_slice(&0u16.to_le_bytes()); // Mod date
        hdr[14..18].copy_from_slice(&crc.to_le_bytes());
        hdr[18..22].copy_from_slice(&size.to_le_bytes());
        hdr[22..26].copy_from_slice(&size.to_le_bytes());
        hdr[26..28].copy_from_slice(&name_len.to_le_bytes());
        hdr[28..30].copy_from_slice(&0u16.to_le_bytes()); // Extra field length

        if !self.write_bytes(&hdr) || !self.write_bytes(name_bytes) {
            return false;
        }

        let rec = &mut self.entries[self.entry_count];
        rec.name[..name_bytes.len()].copy_from_slice(name_bytes);
        rec.name_len = name_len;
        rec.crc32 = crc;
        rec.size = size;
        rec.local_offset = local_offset;
        self.entry_count += 1;
        true
    }

    fn add_slice_entry(&mut self, name: &str, data: &[u8]) -> bool {
        let crc = crc32_bytes(data);
        if !self.start_entry(name, data.len() as u32, crc) {
            return false;
        }
        self.write_bytes(data)
    }

    fn add_atomic_entry(&mut self, name: &str, data: &[AtomicU8], len: usize, crc: u32) -> bool {
        let len = len.min(data.len());
        if !self.start_entry(name, len as u32, crc) {
            return false;
        }
        let mut chunk = [0u8; 512];
        let mut pos = 0usize;
        while pos < len {
            let take = (len - pos).min(chunk.len());
            for i in 0..take {
                chunk[i] = data[pos + i].load(Ordering::Relaxed);
            }
            if !self.write_bytes(&chunk[..take]) {
                return false;
            }
            pos += take;
        }
        true
    }

    fn finish(mut self) -> bool {
        let cd_offset = self.offset;
        let count = self.entry_count;
        for idx in 0..count {
            let rec = self.entries[idx];
            let mut hdr = [0u8; 46];
            hdr[0..4].copy_from_slice(&0x0201_4B50u32.to_le_bytes()); // Central directory sig
            hdr[4..6].copy_from_slice(&20u16.to_le_bytes()); // Version made by
            hdr[6..8].copy_from_slice(&20u16.to_le_bytes()); // Version needed
            hdr[8..10].copy_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 flag
            hdr[10..12].copy_from_slice(&0u16.to_le_bytes()); // Method: STORED
            hdr[12..14].copy_from_slice(&0u16.to_le_bytes()); // Mod time
            hdr[14..16].copy_from_slice(&0u16.to_le_bytes()); // Mod date
            hdr[16..20].copy_from_slice(&rec.crc32.to_le_bytes());
            hdr[20..24].copy_from_slice(&rec.size.to_le_bytes());
            hdr[24..28].copy_from_slice(&rec.size.to_le_bytes());
            hdr[28..30].copy_from_slice(&rec.name_len.to_le_bytes());
            hdr[30..32].copy_from_slice(&0u16.to_le_bytes()); // Extra len
            hdr[32..34].copy_from_slice(&0u16.to_le_bytes()); // Comment len
            hdr[34..36].copy_from_slice(&0u16.to_le_bytes()); // Disk number start
            hdr[36..38].copy_from_slice(&0u16.to_le_bytes()); // Internal attrs
            hdr[38..42].copy_from_slice(&0u32.to_le_bytes()); // External attrs
            hdr[42..46].copy_from_slice(&rec.local_offset.to_le_bytes());
            if !self.write_bytes(&hdr) || !self.write_bytes(&rec.name[..rec.name_len as usize]) {
                return false;
            }
        }
        let cd_size = self.offset.saturating_sub(cd_offset);
        let count_u16 = count as u16;
        let mut eocd = [0u8; 22];
        eocd[0..4].copy_from_slice(&0x0605_4B50u32.to_le_bytes()); // EOCD signature
        eocd[4..6].copy_from_slice(&0u16.to_le_bytes()); // Disk number
        eocd[6..8].copy_from_slice(&0u16.to_le_bytes()); // Start disk
        eocd[8..10].copy_from_slice(&count_u16.to_le_bytes()); // Entries on this disk
        eocd[10..12].copy_from_slice(&count_u16.to_le_bytes()); // Total entries
        eocd[12..16].copy_from_slice(&cd_size.to_le_bytes());
        eocd[16..20].copy_from_slice(&cd_offset.to_le_bytes());
        eocd[20..22].copy_from_slice(&0u16.to_le_bytes()); // Comment len
        self.write_bytes(&eocd)
    }
}

/// `fmt::Write` adapter targeting an atomic staging slice with zero heap allocation.
struct AtomicStageWriter<'a> {
    dst: &'a [AtomicU8],
    len: usize,
}

impl<'a> AtomicStageWriter<'a> {
    fn new(dst: &'a [AtomicU8]) -> Self {
        Self { dst, len: 0 }
    }

    fn push_str(&mut self, s: &str) {
        let room = self.dst.len().saturating_sub(self.len);
        let piece = truncate_utf8(s, room).as_bytes();
        for &b in piece {
            self.dst[self.len].store(b, Ordering::Relaxed);
            self.len += 1;
        }
    }

    fn push_json_str(&mut self, s: &str) {
        self.push_str("\"");
        for ch in s.chars() {
            match ch {
                '"' => self.push_str("\\\""),
                '\\' => self.push_str("\\\\"),
                '\n' => self.push_str("\\n"),
                '\r' => self.push_str("\\r"),
                '\t' => self.push_str("\\t"),
                c if (c as u32) < 0x20 => {
                    let _ = write!(self, "\\u{:04x}", c as u32);
                }
                c => {
                    let mut tmp = [0u8; 4];
                    self.push_str(c.encode_utf8(&mut tmp));
                }
            }
        }
        self.push_str("\"");
    }
}

impl std::fmt::Write for AtomicStageWriter<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.push_str(s);
        Ok(())
    }
}

/// Computes standard IEEE 802.3 CRC-32 over a byte slice.
#[must_use]
pub fn crc32_bytes(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc = crc32_step(crc, b);
    }
    !crc
}

fn crc32_atomic(bytes: &[AtomicU8], len: usize) -> u32 {
    let len = len.min(bytes.len());
    let mut crc = 0xFFFF_FFFFu32;
    for b in &bytes[..len] {
        crc = crc32_step(crc, b.load(Ordering::Relaxed));
    }
    !crc
}

#[inline]
const fn crc32_step(crc: u32, byte: u8) -> u32 {
    let mut c = crc ^ (byte as u32);
    let mut bit = 0;
    while bit < 8 {
        let mask = (c & 1).wrapping_neg();
        c = (c >> 1) ^ (0xEDB8_8320 & mask);
        bit += 1;
    }
    c
}

fn exception_code_label(code: u32) -> &'static str {
    match code {
        0xC000_0005 => "Access Violation (invalid memory read/write)",
        0xC000_00FD => "Stack Overflow",
        0xC000_001D => "Illegal Instruction",
        0xC000_0094 => "Integer Divide by Zero",
        0xC000_0096 => "Privileged Instruction",
        0xC000_0409 => "Fast-Fail / Stack Buffer Overrun",
        0xE06D_7363 => "Unhandled C++ Exception",
        0x0000_0000 => "Unknown / No Exception Code",
        _ => "Unhandled Exception",
    }
}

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

fn write_atomic_str(dst: &[AtomicU8], len_atomic: &AtomicU32, value: &str) {
    let bytes = truncate_utf8(value, dst.len()).as_bytes();
    len_atomic.store(0, Ordering::Release);
    for (d, &b) in dst.iter().zip(bytes) {
        d.store(b, Ordering::Relaxed);
    }
    len_atomic.store(bytes.len() as u32, Ordering::Release);
}

fn read_slot_bytes(slot: &LogRingSlot, out: &mut [u8; RING_SLOT_BYTES]) -> usize {
    let before = slot.seq.load(Ordering::Acquire);
    if before == 0 || before == SLOT_BUSY {
        return 0;
    }
    let len = (slot.len.load(Ordering::Relaxed) as usize).min(RING_SLOT_BYTES);
    for (dst, src) in out.iter_mut().zip(&slot.data[..len]) {
        *dst = src.load(Ordering::Relaxed);
    }
    fence(Ordering::Acquire);
    if slot.seq.load(Ordering::Relaxed) != before {
        return 0;
    }
    len
}

/// Converts a Windows `FILETIME` (100ns ticks since 1601-01-01 UTC) to Unix epoch milliseconds.
#[must_use]
pub const fn filetime_to_unix_ms(low: u32, high: u32) -> u64 {
    const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;
    let ticks = ((high as u64) << 32) | (low as u64);
    ticks.saturating_sub(EPOCH_DIFF_100NS) / 10_000
}

#[cfg(windows)]
pub(crate) mod win_inproc {
    #![allow(unsafe_code)]

    use std::ffi::c_void;
    use std::fmt::Write as _;
    use std::path::Path;
    use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, GENERIC_WRITE, HANDLE, HMODULE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, WriteFile, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ,
    };
    use windows::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace;
    use windows::Win32::System::LibraryLoader::{
        GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
        GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    };
    use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;

    use super::{
        filetime_to_unix_ms, FixedBuf, InProcessCrashState, InProcessFault, RawWriter,
        StackFrameLabel, CRASH_DIR_U16_CAP, INPROC_STACK_FRAMES,
    };
    use crate::crash_protocol::CrashSharedMemory;

    /// Maximum number of in-process reports written during one session (prevents disk spam
    /// if a game catches and repeats a fault in a loop).
    const MAX_REPORTS_PER_SESSION: u32 = 4;

    /// Pointer to the active [`InProcessCrashState`] owned by [`InProcessCrashSession`].
    static ACTIVE_INPROC_PTR: AtomicUsize = AtomicUsize::new(0);
    /// Non-blocking single-writer guard protecting the pre-allocated staging buffers.
    static WRITING_IN_PROGRESS: AtomicU32 = AtomicU32::new(0);
    /// Number of in-process reports written in this session.
    static REPORTS_WRITTEN: AtomicU32 = AtomicU32::new(0);
    /// Last fault `(tid, code, addr)` written so repeated passes for the same exception dedup.
    static LAST_FAULT_TID: AtomicU32 = AtomicU32::new(0);
    static LAST_FAULT_CODE: AtomicU32 = AtomicU32::new(0);
    static LAST_FAULT_ADDR: AtomicU64 = AtomicU64::new(0);

    /// Owns the pre-allocated [`InProcessCrashState`] for the lifetime of a `CrashWatch`.
    #[derive(Debug)]
    pub(crate) struct InProcessCrashSession {
        state: Box<InProcessCrashState>,
    }

    impl InProcessCrashSession {
        pub(crate) fn start(crash_reports_dir: &Path) -> Self {
            let _ = std::fs::create_dir_all(crash_reports_dir);
            let state = InProcessCrashState::new_boxed(crash_reports_dir);
            let ptr = core::ptr::from_ref(state.as_ref()) as usize;
            WRITING_IN_PROGRESS.store(0, Ordering::Release);
            REPORTS_WRITTEN.store(0, Ordering::Release);
            LAST_FAULT_TID.store(0, Ordering::Release);
            LAST_FAULT_CODE.store(0, Ordering::Release);
            LAST_FAULT_ADDR.store(0, Ordering::Release);
            ACTIVE_INPROC_PTR.store(ptr, Ordering::Release);
            Self { state }
        }

        pub(crate) fn update_snapshots(
            &self,
            load_order: &str,
            mod_graph: &str,
            domains: &str,
            environment: &str,
        ) {
            self.state
                .update_snapshots(load_order, mod_graph, domains, environment);
        }

        pub(crate) fn push_log(&self, line: &str) {
            self.state.push_log_line(line);
        }
    }

    impl Drop for InProcessCrashSession {
        fn drop(&mut self) {
            let self_ptr = core::ptr::from_ref(self.state.as_ref()) as usize;
            let _ = ACTIVE_INPROC_PTR.compare_exchange(
                self_ptr,
                0,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            WRITING_IN_PROGRESS.store(0, Ordering::Release);
            REPORTS_WRITTEN.store(0, Ordering::Release);
            LAST_FAULT_TID.store(0, Ordering::Release);
            LAST_FAULT_CODE.store(0, Ordering::Release);
            LAST_FAULT_ADDR.store(0, Ordering::Release);
        }
    }

    /// Clears the last-fault deduplication key if the process survived a guarded fault.
    pub(crate) fn rearm_after_recovery() {
        LAST_FAULT_TID.store(0, Ordering::Release);
        LAST_FAULT_CODE.store(0, Ordering::Release);
        LAST_FAULT_ADDR.store(0, Ordering::Release);
    }

    fn active_state() -> Option<&'static InProcessCrashState> {
        let ptr = ACTIVE_INPROC_PTR.load(Ordering::Acquire) as *const InProcessCrashState;
        // SAFETY: Non-null only while `InProcessCrashSession` keeps the boxed state alive;
        // `Drop` clears `ACTIVE_INPROC_PTR` before freeing.
        unsafe { ptr.as_ref() }
    }

    /// Allocation-free fallback called by the `fablex` runtime when `fablex-crashwatch.exe`
    /// is absent or dead.
    pub(crate) fn capture_from_fablex_shm(shm: &CrashSharedMemory) {
        let mut mod_buf = FixedBuf::<128>::new();
        let mut site_buf = FixedBuf::<128>::new();
        let mut code_buf = FixedBuf::<16>::new();

        let live = shm.fault_recorded.load(Ordering::Acquire) == 1;
        if live {
            copy_atomic_fixed(
                &shm.fault_mod_id,
                &shm.fault_mod_len,
                "unknown",
                &mut mod_buf,
            );
            copy_atomic_fixed(
                &shm.callback_site,
                &shm.callback_site_len,
                "unknown",
                &mut site_buf,
            );
        } else {
            mod_buf.push_str("unknown");
            site_buf.push_str("unhandled");
        }
        copy_atomic_fixed(
            &shm.error_code,
            &shm.error_code_len,
            "FX-E405",
            &mut code_buf,
        );

        let exc_code = shm.exception_code.load(Ordering::Acquire);
        let exc_addr = shm.exception_address.load(Ordering::Acquire);
        let tid = shm.faulting_thread_id.load(Ordering::Acquire);

        write_fault_report(
            code_buf.as_str(),
            mod_buf.as_str(),
            site_buf.as_str(),
            exc_code,
            exc_addr,
            tid,
        );
    }

    /// Allocation-free fallback called by the `sledgehammer` runtime when no external
    /// `fablex-crashwatch.exe` was spawned.
    pub(crate) fn capture_sledgehammer_fault(
        mod_id: &str,
        site: &str,
        error_code: &str,
        exception_code: u32,
        exception_address: u64,
        thread_id: u32,
    ) {
        write_fault_report(
            error_code,
            mod_id,
            site,
            exception_code,
            exception_address,
            thread_id,
        );
    }

    fn write_fault_report(
        error_code: &str,
        mod_id: &str,
        callback_site: &str,
        exception_code: u32,
        exception_address: u64,
        thread_id: u32,
    ) {
        if WRITING_IN_PROGRESS.swap(1, Ordering::AcqRel) != 0 {
            return;
        }
        if REPORTS_WRITTEN.load(Ordering::Acquire) >= MAX_REPORTS_PER_SESSION
            || (LAST_FAULT_TID.load(Ordering::Acquire) == thread_id
                && LAST_FAULT_CODE.load(Ordering::Acquire) == exception_code
                && LAST_FAULT_ADDR.load(Ordering::Acquire) == exception_address
                && exception_code != 0)
        {
            WRITING_IN_PROGRESS.store(0, Ordering::Release);
            return;
        }

        let Some(state) = active_state() else {
            WRITING_IN_PROGRESS.store(0, Ordering::Release);
            return;
        };

        LAST_FAULT_TID.store(thread_id, Ordering::Release);
        LAST_FAULT_CODE.store(exception_code, Ordering::Release);
        LAST_FAULT_ADDR.store(exception_address, Ordering::Release);

        let mut faulting_mod = StackFrameLabel::new();
        resolve_addr_label(exception_address, &mut faulting_mod);

        // Skip stack walking on stack overflow (0xC00000FD) to preserve remaining guard space.
        let mut frame_labels = [StackFrameLabel::new(); INPROC_STACK_FRAMES];
        let mut frame_count = 0usize;
        if exception_code != 0xC000_00FD {
            let mut raw = [core::ptr::null_mut::<c_void>(); INPROC_STACK_FRAMES];
            // SAFETY: `raw` is a valid writable stack slice.
            let captured = unsafe { RtlCaptureStackBackTrace(0, &mut raw, None) } as usize;
            for &ptr in raw.iter().take(captured.min(INPROC_STACK_FRAMES)) {
                if ptr.is_null() {
                    continue;
                }
                resolve_addr_label(ptr as usize as u64, &mut frame_labels[frame_count]);
                frame_count += 1;
            }
        }

        let fault = InProcessFault {
            error_code,
            mod_id,
            callback_site,
            exception_code,
            exception_address,
            thread_id,
            faulting_module: faulting_mod.as_str(),
            frames: &frame_labels[..frame_count],
        };

        if let Some(handle) = open_crash_zip_file(state) {
            let mut sink = WinHandleWriter { handle };
            if state.write_bundle_to_sink(&fault, &mut sink) {
                REPORTS_WRITTEN.fetch_add(1, Ordering::AcqRel);
            }
            // SAFETY: Closing our freshly created file handle.
            let _ = unsafe { CloseHandle(handle) };
        }
        WRITING_IN_PROGRESS.store(0, Ordering::Release);
    }

    struct WinHandleWriter {
        handle: HANDLE,
    }

    impl RawWriter for WinHandleWriter {
        fn write_all_bytes(&mut self, bytes: &[u8]) -> bool {
            let mut pos = 0usize;
            while pos < bytes.len() {
                let mut written = 0u32;
                // SAFETY: `self.handle` is a valid writable file handle; slice is valid.
                if unsafe { WriteFile(self.handle, Some(&bytes[pos..]), Some(&mut written), None) }
                    .is_err()
                    || written == 0
                {
                    return false;
                }
                pos += written as usize;
            }
            true
        }
    }

    fn open_crash_zip_file(state: &InProcessCrashState) -> Option<HANDLE> {
        let dir_len = (state.crash_dir_len.load(Ordering::Acquire) as usize).min(CRASH_DIR_U16_CAP);
        if dir_len == 0 {
            return None;
        }
        let mut path = [0u16; CRASH_DIR_U16_CAP + 64];
        for (dst, slot) in path.iter_mut().zip(&state.crash_dir_u16[..dir_len]) {
            *dst = slot.load(Ordering::Relaxed) as u16;
        }
        let mut pos = dir_len;
        if path[pos - 1] != b'\\' as u16 && path[pos - 1] != b'/' as u16 {
            path[pos] = b'\\' as u16;
            pos += 1;
        }

        // SAFETY: No preconditions.
        let ft = unsafe { GetSystemTimeAsFileTime() };
        let ts_ms = filetime_to_unix_ms(ft.dwLowDateTime, ft.dwHighDateTime);
        let mut name = FixedBuf::<48>::new();
        let _ = write!(name, "crash_report_{ts_ms}.zip");
        for &b in name.as_bytes() {
            if pos + 1 >= path.len() {
                return None;
            }
            path[pos] = u16::from(b);
            pos += 1;
        }
        path[pos] = 0;

        // SAFETY: `path` is NUL-terminated UTF-16.
        unsafe {
            CreateFileW(
                PCWSTR::from_raw(path.as_ptr()),
                GENERIC_WRITE.0,
                FILE_SHARE_READ,
                None,
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .ok()
    }

    fn resolve_addr_label(addr: u64, out: &mut StackFrameLabel) {
        out.clear();
        if addr == 0 {
            out.push_str("unknown");
            return;
        }
        let mut hmod = HMODULE::default();
        // SAFETY: Querying module ownership by address without changing refcount.
        let found = unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                    | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                PCWSTR::from_raw(addr as usize as *const u16),
                &mut hmod,
            )
        }
        .is_ok();
        if !found || hmod.is_invalid() {
            let _ = write!(out, "0x{addr:016X}");
            return;
        }
        let mut wbuf = [0u16; 260];
        // SAFETY: `hmod` is a valid loaded module handle and `wbuf` is writable.
        let n = unsafe { GetModuleFileNameW(Some(hmod), &mut wbuf) } as usize;
        if n == 0 {
            let _ = write!(out, "0x{addr:016X}");
            return;
        }
        let slice = &wbuf[..n.min(wbuf.len())];
        // Keep only the filename basename so user/install paths are never written.
        let base_start = slice
            .iter()
            .rposition(|&c| c == b'\\' as u16 || c == b'/' as u16)
            .map_or(0, |i| i + 1);
        for &unit in &slice[base_start..] {
            let ascii = if (0x20..=0x7E).contains(&unit) {
                unit as u8 as char
            } else {
                '?'
            };
            let mut ch = [0u8; 4];
            out.push_str(ascii.encode_utf8(&mut ch));
        }
        let base_addr = hmod.0 as usize as u64;
        let offset = addr.saturating_sub(base_addr);
        let _ = write!(out, "+0x{offset:X}");
    }

    fn copy_atomic_fixed<const N: usize>(
        src: &[std::sync::atomic::AtomicU8],
        len_atomic: &AtomicU32,
        fallback: &str,
        out: &mut FixedBuf<N>,
    ) {
        let n = (len_atomic.load(Ordering::Acquire) as usize)
            .min(src.len())
            .min(N);
        if n == 0 {
            out.push_str(fallback);
            return;
        }
        let mut tmp = [0u8; 128];
        let take = n.min(tmp.len());
        for (dst, s) in tmp[..take].iter_mut().zip(&src[..take]) {
            *dst = s.load(Ordering::Relaxed);
        }
        if let Ok(s) = std::str::from_utf8(&tmp[..take]) {
            out.push_str(s);
        } else {
            out.push_str(fallback);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read};
    use std::path::Path;

    use super::*;

    #[test]
    fn crc32_matches_standard_check_value() {
        assert_eq!(crc32_bytes(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32_bytes(b""), 0x0000_0000);
    }

    #[test]
    fn filetime_conversion_matches_unix_epoch_and_known_date() {
        // 1970-01-01T00:00:00Z = 116444736000000000
        let epoch = 116_444_736_000_000_000u64;
        assert_eq!(filetime_to_unix_ms(epoch as u32, (epoch >> 32) as u32), 0);
        // 12345 ms past epoch
        let later = epoch + 12_345 * 10_000;
        assert_eq!(
            filetime_to_unix_ms(later as u32, (later >> 32) as u32),
            12_345
        );
    }

    #[test]
    fn inprocess_bundle_is_valid_zip_with_expected_entries_and_no_dmp() {
        let state = InProcessCrashState::new_boxed(Path::new("/tmp/crash_reports"));
        state.update_snapshots(
            r#"["mod_alpha","mod_beta"]"#,
            r#"{"nodes":["mod_alpha","mod_beta"]}"#,
            r#"{"vfs":true}"#,
            r#"{"fablex_version":"0.1.0","runtime":"fablex"}"#,
        );
        state.push_log_line(r#"{"code":"FX-I001","msg":"stage0"}"#);
        state.push_log_line(r#"{"code":"FX-E405","mod_id":"mod_beta"}"#);

        let mut f0 = StackFrameLabel::new();
        f0.push_str("mod_beta.dll+0x1A2B");
        let mut f1 = StackFrameLabel::new();
        f1.push_str("fablex_core.dll+0x4400");
        let frames = [f0, f1];

        let fault = InProcessFault {
            error_code: "FX-E405",
            mod_id: "mod_beta",
            callback_site: "on_tick",
            exception_code: 0xC000_0005,
            exception_address: 0x0000_7FF6_1234_5678,
            thread_id: 4242,
            faulting_module: "mod_beta.dll+0x1A2B",
            frames: &frames,
        };

        let mut zip_bytes = Vec::new();
        assert!(state.write_bundle_to_sink(&fault, &mut zip_bytes));

        let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes)).expect("valid stored zip");
        let mut names = Vec::new();
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).expect("entry");
            let name = entry.name().expect("valid entry name").into_owned();
            let mut body = String::new();
            entry.read_to_string(&mut body).expect("utf-8 entry");
            assert!(!body.is_empty(), "entry {name} must be non-empty");
            names.push(name);
        }
        assert_eq!(
            names,
            vec![
                "SUMMARY.txt",
                "attribution.json",
                "load_order.json",
                "mod_graph.json",
                "domains.json",
                "environment.json",
                "recent_logs.jsonl",
            ]
        );
        assert!(!names.iter().any(|n| n.ends_with(".dmp")));

        let mut summary = String::new();
        archive
            .by_name("SUMMARY.txt")
            .unwrap()
            .read_to_string(&mut summary)
            .unwrap();
        assert!(
            summary.contains("Most Likely Mod:        mod_beta (active guarded callback: on_tick)")
        );
        assert!(summary.contains("0xC0000005 (Access Violation"));
        assert!(summary.contains("Faulting Module:        mod_beta.dll+0x1A2B"));
        assert!(summary.contains("#00 mod_beta.dll+0x1A2B"));
        assert!(summary.contains("#01 fablex_core.dll+0x4400"));
        assert!(summary.contains("in-process (built-in; no crash.dmp)"));

        let mut attr_raw = String::new();
        archive
            .by_name("attribution.json")
            .unwrap()
            .read_to_string(&mut attr_raw)
            .unwrap();
        let attr: serde_json::Value =
            serde_json::from_str(&attr_raw).expect("valid attribution json");
        assert_eq!(attr["error_code"], "FX-E405");
        assert_eq!(attr["mod_id"], "mod_beta");
        assert_eq!(attr["callback_site"], "on_tick");
        assert_eq!(attr["exception_code"], "0xC0000005");
        assert_eq!(attr["exception_address"], "0x00007FF612345678");
        assert_eq!(attr["thread_id"], 4242);
        assert_eq!(attr["faulting_module"], "mod_beta.dll+0x1A2B");
        assert_eq!(attr["capture_mode"], "in_process");

        let mut logs = String::new();
        archive
            .by_name("recent_logs.jsonl")
            .unwrap()
            .read_to_string(&mut logs)
            .unwrap();
        let lines: Vec<&str> = logs.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("FX-I001"));
        assert!(lines[1].contains("FX-E405"));
    }

    #[test]
    fn inprocess_bundle_escapes_json_special_chars_and_handles_empty_logs() {
        let state = InProcessCrashState::new_boxed(Path::new("/tmp/empty"));
        let fault = InProcessFault {
            error_code: "FX-E405",
            mod_id: "bad\"mod\\name\n",
            callback_site: "site\t\"x\"",
            exception_code: 0xC000_00FD,
            exception_address: 0xDEAD_BEEF,
            thread_id: 7,
            faulting_module: "unknown",
            frames: &[],
        };
        let mut zip_bytes = Vec::new();
        assert!(state.write_bundle_to_sink(&fault, &mut zip_bytes));

        let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes)).expect("valid stored zip");
        let mut attr_raw = String::new();
        archive
            .by_name("attribution.json")
            .unwrap()
            .read_to_string(&mut attr_raw)
            .unwrap();
        let attr: serde_json::Value = serde_json::from_str(&attr_raw).expect("escaped json");
        assert_eq!(attr["mod_id"], "bad\"mod\\name\n");
        assert_eq!(attr["callback_site"], "site\t\"x\"");

        let mut logs = String::new();
        archive
            .by_name("recent_logs.jsonl")
            .unwrap()
            .read_to_string(&mut logs)
            .unwrap();
        let fallback_line: serde_json::Value =
            serde_json::from_str(logs.trim()).expect("valid fallback jsonl");
        assert_eq!(fallback_line["code"], "FX-E405");
        assert_eq!(fallback_line["capture_mode"], "in_process");
    }

    #[test]
    fn ring_buffer_wraparound_keeps_newest_lines_in_chronological_order() {
        let state = InProcessCrashState::new_boxed(Path::new("/tmp/wrap"));
        for i in 0..(INPROC_LOG_CAPACITY + 10) {
            state.push_log_line(&format!(r#"{{"seq":{i}}}"#));
        }
        let fault = InProcessFault {
            error_code: "FX-E405",
            mod_id: "unknown",
            callback_site: "unhandled",
            exception_code: 0xC000_0005,
            exception_address: 0x1000,
            thread_id: 1,
            faulting_module: "Fable.exe+0x1000",
            frames: &[],
        };
        let mut zip_bytes = Vec::new();
        assert!(state.write_bundle_to_sink(&fault, &mut zip_bytes));

        let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes)).expect("valid stored zip");
        let mut logs = String::new();
        archive
            .by_name("recent_logs.jsonl")
            .unwrap()
            .read_to_string(&mut logs)
            .unwrap();
        let lines: Vec<&str> = logs.lines().collect();
        assert_eq!(lines.len(), INPROC_LOG_CAPACITY);
        assert_eq!(lines[0], r#"{"seq":10}"#);
        assert_eq!(
            lines[INPROC_LOG_CAPACITY - 1],
            format!(r#"{{"seq":{}}}"#, INPROC_LOG_CAPACITY + 9)
        );
    }
}
