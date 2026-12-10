//! Crashwatch out-of-process SHM protocol, 250-log lock-free ring buffer, SEH attribution,
//! and zip bundle assembly (`crash_report_<timestamp>.zip`).

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

/// Maximum number of recent structured JSONL log lines retained in the SHM ring buffer.
pub const RING_BUFFER_CAPACITY: usize = 250;

/// Maximum UTF-8 byte length stored in a single ring buffer slot.
pub const RING_SLOT_BYTES: usize = 512;

/// Magic header identifying initialized [`CrashSharedMemory`].
pub const CRASH_SHM_MAGIC: u64 = 0x4641_424C_4558_4357;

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
}

/// Single fixed-size entry inside the lock-free shared-memory 250-log ring buffer.
#[repr(C)]
#[derive(Debug)]
pub struct LogRingSlot {
    /// Sequence number written after payload bytes stabilize.
    pub seq: AtomicU32,
    /// Valid byte count within `data`.
    pub len: AtomicU32,
    /// UTF-8 JSONL bytes (without trailing newline).
    pub data: [u8; RING_SLOT_BYTES],
}

impl LogRingSlot {
    const fn zeroed() -> Self {
        Self {
            seq: AtomicU32::new(0),
            len: AtomicU32::new(0),
            data: [0; RING_SLOT_BYTES],
        }
    }
}

/// Shared-memory layout exchanged between `fablex_core.dll` and `fablex-crashwatch.exe`.
#[repr(C)]
#[derive(Debug)]
pub struct CrashSharedMemory {
    /// Must match [`CRASH_SHM_MAGIC`].
    pub magic: AtomicU64,
    /// Attributed fault flag (`1` when an SEH / unhandled exception fault was captured).
    pub fault_recorded: AtomicU32,
    /// Faulting Windows thread ID (`GetCurrentThreadId()`).
    pub faulting_thread_id: AtomicU32,
    /// Raw Windows SEH `ExceptionCode` (`0xC0000005`, etc.).
    pub exception_code: AtomicU32,
    /// Reserved padding for 8-byte alignment.
    pub _pad: u32,
    /// Raw Windows fault instruction pointer.
    pub exception_address: AtomicU64,
    /// Address of `EXCEPTION_POINTERS` inside the target process (`ClientPointers = TRUE`).
    pub exception_pointers_addr: AtomicU64,
    /// Monotonic write sequence into [`Self::logs`].
    pub ring_write_seq: AtomicU32,
    /// Length of [`Self::fault_mod_id`].
    pub fault_mod_len: AtomicU32,
    /// Attributed `mod_id` UTF-8 bytes.
    pub fault_mod_id: [u8; 128],
    /// Length of [`Self::callback_site`].
    pub callback_site_len: AtomicU32,
    /// Callback site (`"on_tick"`, etc.) UTF-8 bytes.
    pub callback_site: [u8; 128],
    /// Length of [`Self::error_code`].
    pub error_code_len: AtomicU32,
    /// Error code bytes (`"FX-E405"`).
    pub error_code: [u8; 16],
    /// Snapshot `load_order.json` length.
    pub load_order_len: AtomicU32,
    /// Snapshot `load_order.json` UTF-8 bytes.
    pub load_order_json: [u8; 16_384],
    /// Snapshot `mod_graph.json` length.
    pub mod_graph_len: AtomicU32,
    /// Snapshot `mod_graph.json` UTF-8 bytes.
    pub mod_graph_json: [u8; 16_384],
    /// Snapshot `domains.json` length.
    pub domains_len: AtomicU32,
    /// Snapshot `domains.json` UTF-8 bytes.
    pub domains_json: [u8; 8_192],
    /// Snapshot `environment.json` length.
    pub environment_len: AtomicU32,
    /// Snapshot `environment.json` UTF-8 bytes.
    pub environment_json: [u8; 8_192],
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
        // SAFETY: `CrashSharedMemory` is `#[repr(C)]` composed solely of atomics, integers,
        // and byte arrays where all-zeros is a valid initialized representation.
        let ptr = unsafe { std::alloc::alloc_zeroed(layout).cast::<Self>() };
        if ptr.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        let mut boxed = unsafe { Box::from_raw(ptr) };
        boxed.init_in_place();
        boxed
    }

    /// Creates an initialized [`CrashSharedMemory`] instance.
    #[must_use]
    pub fn new() -> Self {
        let mut shm = Self {
            magic: AtomicU64::new(CRASH_SHM_MAGIC),
            fault_recorded: AtomicU32::new(0),
            faulting_thread_id: AtomicU32::new(0),
            exception_code: AtomicU32::new(0),
            _pad: 0,
            exception_address: AtomicU64::new(0),
            exception_pointers_addr: AtomicU64::new(0),
            ring_write_seq: AtomicU32::new(0),
            fault_mod_len: AtomicU32::new(0),
            fault_mod_id: [0; 128],
            callback_site_len: AtomicU32::new(0),
            callback_site: [0; 128],
            error_code_len: AtomicU32::new(0),
            error_code: [0; 16],
            load_order_len: AtomicU32::new(0),
            load_order_json: [0; 16_384],
            mod_graph_len: AtomicU32::new(0),
            mod_graph_json: [0; 16_384],
            domains_len: AtomicU32::new(0),
            domains_json: [0; 8_192],
            environment_len: AtomicU32::new(0),
            environment_json: [0; 8_192],
            logs: [const { LogRingSlot::zeroed() }; RING_BUFFER_CAPACITY],
        };
        shm.init_in_place();
        shm
    }

    /// Initializes an unmapped or zeroed [`CrashSharedMemory`] header cleanly in place
    /// without allocating large temporary arrays on the stack.
    pub fn init_in_place(&mut self) {
        self.fault_recorded.store(0, Ordering::Relaxed);
        self.faulting_thread_id.store(0, Ordering::Relaxed);
        self.exception_code.store(0, Ordering::Relaxed);
        self._pad = 0;
        self.exception_address.store(0, Ordering::Relaxed);
        self.exception_pointers_addr.store(0, Ordering::Relaxed);
        self.ring_write_seq.store(0, Ordering::Relaxed);
        self.fault_mod_len.store(0, Ordering::Relaxed);
        self.callback_site_len.store(0, Ordering::Relaxed);
        self.error_code_len.store(0, Ordering::Relaxed);
        self.load_order_len.store(0, Ordering::Relaxed);
        self.mod_graph_len.store(0, Ordering::Relaxed);
        self.domains_len.store(0, Ordering::Relaxed);
        self.environment_len.store(0, Ordering::Relaxed);
        self.fault_mod_id.fill(0);
        self.callback_site.fill(0);
        self.error_code.fill(0);
        self.load_order_json.fill(0);
        self.mod_graph_json.fill(0);
        self.domains_json.fill(0);
        self.environment_json.fill(0);
        for slot in &mut self.logs {
            slot.seq.store(0, Ordering::Relaxed);
            slot.len.store(0, Ordering::Relaxed);
            slot.data.fill(0);
        }
        write_fixed_bytes(&mut self.error_code, &self.error_code_len, "FX-E405");
        write_fixed_bytes(&mut self.load_order_json, &self.load_order_len, "[]");
        write_fixed_bytes(&mut self.mod_graph_json, &self.mod_graph_len, "{}");
        write_fixed_bytes(&mut self.domains_json, &self.domains_len, "{}");
        write_fixed_bytes(&mut self.environment_json, &self.environment_len, "{}");
        self.magic.store(CRASH_SHM_MAGIC, Ordering::Release);
    }

    /// Appends a single JSONL log line into the 250-entry ring buffer without allocating.
    pub fn push_log_line(&mut self, line: &str) {
        let seq = self.ring_write_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let idx = ((seq - 1) as usize) % RING_BUFFER_CAPACITY;
        let slot = &mut self.logs[idx];
        let trimmed = line.trim();
        let copy_len = trimmed.len().min(RING_SLOT_BYTES);
        slot.data[..copy_len].copy_from_slice(&trimmed.as_bytes()[..copy_len]);
        slot.len.store(copy_len as u32, Ordering::Release);
        slot.seq.store(seq, Ordering::Release);
    }

    /// Reads up to 250 valid JSONL lines in chronological order from the ring buffer.
    #[must_use]
    pub fn read_recent_logs(&self) -> Vec<String> {
        let mut collected: Vec<(u32, String)> = Vec::with_capacity(RING_BUFFER_CAPACITY);
        for slot in &self.logs {
            let seq = slot.seq.load(Ordering::Acquire);
            if seq == 0 {
                continue;
            }
            let len = (slot.len.load(Ordering::Acquire) as usize).min(RING_SLOT_BYTES);
            if len == 0 {
                continue;
            }
            if let Ok(s) = std::str::from_utf8(&slot.data[..len]) {
                collected.push((seq, s.to_string()));
            }
        }
        collected.sort_by_key(|(seq, _)| *seq);
        if collected.len() > RING_BUFFER_CAPACITY {
            let drain_count = collected.len() - RING_BUFFER_CAPACITY;
            collected.drain(0..drain_count);
        }
        collected.into_iter().map(|(_, s)| s).collect()
    }

    /// Updates static JSON snapshots stored inside shared memory.
    pub fn set_snapshots(
        &mut self,
        load_order: &str,
        mod_graph: &str,
        domains: &str,
        environment: &str,
    ) {
        write_fixed_bytes(&mut self.load_order_json, &self.load_order_len, load_order);
        write_fixed_bytes(&mut self.mod_graph_json, &self.mod_graph_len, mod_graph);
        write_fixed_bytes(&mut self.domains_json, &self.domains_len, domains);
        write_fixed_bytes(
            &mut self.environment_json,
            &self.environment_len,
            environment,
        );
    }

    /// Records SEH attribution metadata directly inside shared memory.
    #[allow(clippy::too_many_arguments)]
    pub fn record_attribution(
        &mut self,
        mod_id: &str,
        site: &str,
        error_code: &str,
        exception_code: u32,
        exception_address: u64,
        thread_id: u32,
        exception_pointers_addr: u64,
    ) {
        write_fixed_bytes(&mut self.fault_mod_id, &self.fault_mod_len, mod_id);
        write_fixed_bytes(&mut self.callback_site, &self.callback_site_len, site);
        write_fixed_bytes(&mut self.error_code, &self.error_code_len, error_code);
        self.exception_code.store(exception_code, Ordering::Release);
        self.exception_address
            .store(exception_address, Ordering::Release);
        self.faulting_thread_id.store(thread_id, Ordering::Release);
        if exception_pointers_addr != 0 {
            self.exception_pointers_addr
                .store(exception_pointers_addr, Ordering::Release);
        }
        self.fault_recorded.store(1, Ordering::Release);
        let msg = serde_json::json!({
            "code": error_code,
            "mod_id": mod_id,
            "site": site,
            "exception_code": format!("0x{exception_code:08X}"),
            "exception_address": format!("0x{exception_address:016X}"),
            "thread_id": thread_id,
        })
        .to_string();
        self.push_log_line(&msg);
    }

    /// Converts shared memory state into [`CrashBundleData`].
    #[must_use]
    pub fn to_bundle_data(&self) -> CrashBundleData {
        let mod_id = read_fixed_str(&self.fault_mod_id, &self.fault_mod_len, "unknown");
        let callback_site = read_fixed_str(&self.callback_site, &self.callback_site_len, "unknown");
        let error_code = read_fixed_str(&self.error_code, &self.error_code_len, "FX-E405");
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
            load_order_json: read_fixed_str(&self.load_order_json, &self.load_order_len, "[]"),
            mod_graph_json: read_fixed_str(&self.mod_graph_json, &self.mod_graph_len, "{}"),
            domains_json: read_fixed_str(&self.domains_json, &self.domains_len, "{}"),
            environment_json: read_fixed_str(&self.environment_json, &self.environment_len, "{}"),
            recent_logs: logs,
        }
    }
}

/// Writes `crash_report_<timestamp>.zip` containing all 7 required artifacts into `crash_dir`.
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

    writer.finish().map_err(io::Error::other)?;
    Ok(zip_path)
}

fn write_fixed_bytes(dst: &mut [u8], len_atomic: &AtomicU32, value: &str) {
    let n = value.len().min(dst.len());
    dst[..n].copy_from_slice(&value.as_bytes()[..n]);
    len_atomic.store(n as u32, Ordering::Release);
}

fn read_fixed_str(src: &[u8], len_atomic: &AtomicU32, fallback: &str) -> String {
    let n = (len_atomic.load(Ordering::Acquire) as usize).min(src.len());
    if n == 0 {
        return fallback.to_string();
    }
    std::str::from_utf8(&src[..n])
        .unwrap_or(fallback)
        .to_string()
}

#[cfg(windows)]
pub(crate) mod win_host {
    #![allow(unsafe_code)]

    use std::ffi::{c_void, CStr, OsString};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::PathBuf;
    use std::process::{Child, Command};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE};
    use windows::Win32::System::Diagnostics::Debug::{
        SetUnhandledExceptionFilter, EXCEPTION_POINTERS,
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
        CreateEventW, GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, SetEvent,
        TerminateProcess, WaitForSingleObject,
    };

    use super::CrashSharedMemory;

    static ACTIVE_SHM_PTR: AtomicUsize = AtomicUsize::new(0);
    static TRIGGER_EVENT_HANDLE: AtomicUsize = AtomicUsize::new(0);
    static DONE_EVENT_HANDLE: AtomicUsize = AtomicUsize::new(0);
    static WATCHER_SPAWNED: AtomicBool = AtomicBool::new(false);

    /// Called from MSVC C `__except` filter in `seh_guard.c`.
    /// Records SEH attribution inside shared memory and leaves propagation to `EXCEPTION_CONTINUE_SEARCH`.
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
        let shm_ptr = ACTIVE_SHM_PTR.load(Ordering::Acquire) as *mut CrashSharedMemory;
        if shm_ptr.is_null() {
            return;
        }
        let mod_str = if mod_id.is_null() {
            "unknown"
        } else {
            unsafe { CStr::from_ptr(mod_id) }
                .to_str()
                .unwrap_or("unknown")
        };
        let site_str = if site.is_null() {
            "unknown"
        } else {
            unsafe { CStr::from_ptr(site) }
                .to_str()
                .unwrap_or("unknown")
        };
        let tid = unsafe { GetCurrentThreadId() };
        let shm = unsafe { &mut *shm_ptr };
        shm.record_attribution(
            mod_str,
            site_str,
            "FX-E405",
            exception_code,
            exception_address as u64,
            tid,
            exception_pointers as u64,
        );
    }

    /// Out-of-process crashwatch session owned by [`crate::runtime`].
    #[derive(Debug)]
    pub struct CrashWatchSession {
        shm_handle: HANDLE,
        shm_view: *mut CrashSharedMemory,
        trigger_event: HANDLE,
        done_event: HANDLE,
        _child: Option<Child>,
    }

    // SAFETY: Handles and mapped SHM view are owned solely by this session and protected by host mutex.
    unsafe impl Send for CrashWatchSession {}
    // SAFETY: Accessed under runtime synchronization.
    unsafe impl Sync for CrashWatchSession {}

    impl CrashWatchSession {
        pub fn start(crash_reports_dir: &std::path::Path) -> Option<Self> {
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
                let _ = unsafe { CloseHandle(shm_handle) };
                return None;
            }
            let shm_view = view.Value.cast::<CrashSharedMemory>();
            unsafe { (&mut *shm_view).init_in_place() };

            let trigger_event =
                unsafe { CreateEventW(None, true, false, PCWSTR::from_raw(trig_wide.as_ptr())) }
                    .ok()?;
            let done_event =
                unsafe { CreateEventW(None, true, false, PCWSTR::from_raw(done_wide.as_ptr())) }
                    .ok()?;

            ACTIVE_SHM_PTR.store(shm_view as usize, Ordering::Release);
            TRIGGER_EVENT_HANDLE.store(trigger_event.0 as usize, Ordering::Release);
            DONE_EVENT_HANDLE.store(done_event.0 as usize, Ordering::Release);

            unsafe { SetUnhandledExceptionFilter(Some(unhandled_exception_filter)) };

            let child = locate_crashwatch_exe().and_then(|exe_path| {
                let _ = std::fs::create_dir_all(crash_reports_dir);
                Command::new(exe_path)
                    .arg("--pid")
                    .arg(pid.to_string())
                    .arg("--shm")
                    .arg(&shm_name)
                    .arg("--trigger-event")
                    .arg(&trig_name)
                    .arg("--done-event")
                    .arg(&done_name)
                    .arg("--crash-dir")
                    .arg(crash_reports_dir)
                    .spawn()
                    .ok()
            });

            WATCHER_SPAWNED.store(child.is_some(), Ordering::Release);

            Some(Self {
                shm_handle,
                shm_view,
                trigger_event,
                done_event,
                _child: child,
            })
        }

        pub fn update_snapshots(
            &self,
            load_order: &str,
            mod_graph: &str,
            domains: &str,
            environment: &str,
        ) {
            if !self.shm_view.is_null() {
                unsafe {
                    (&mut *self.shm_view).set_snapshots(load_order, mod_graph, domains, environment)
                };
            }
        }

        pub fn push_log(&self, line: &str) {
            if !self.shm_view.is_null() {
                unsafe { (&mut *self.shm_view).push_log_line(line) };
            }
        }
    }

    impl Drop for CrashWatchSession {
        fn drop(&mut self) {
            unsafe { SetUnhandledExceptionFilter(None) };
            WATCHER_SPAWNED.store(false, Ordering::Release);
            ACTIVE_SHM_PTR.store(0, Ordering::Release);
            TRIGGER_EVENT_HANDLE.store(0, Ordering::Release);
            DONE_EVENT_HANDLE.store(0, Ordering::Release);
            if !self.shm_view.is_null() {
                let _ = unsafe {
                    UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                        Value: self.shm_view.cast(),
                    })
                };
            }
            let _ = unsafe { CloseHandle(self.done_event) };
            let _ = unsafe { CloseHandle(self.trigger_event) };
            let _ = unsafe { CloseHandle(self.shm_handle) };
        }
    }

    unsafe extern "system" fn unhandled_exception_filter(ep: *const EXCEPTION_POINTERS) -> i32 {
        let shm_ptr = ACTIVE_SHM_PTR.load(Ordering::Acquire) as *mut CrashSharedMemory;
        let mut exit_code: u32 = 1;
        if !shm_ptr.is_null() {
            let shm = unsafe { &mut *shm_ptr };
            if !ep.is_null() {
                let rec = unsafe { &*ep }.ExceptionRecord;
                if !rec.is_null() {
                    let exc = unsafe { &*rec };
                    exit_code = exc.ExceptionCode.0 as u32;
                    if shm.fault_recorded.load(Ordering::Acquire) == 0 {
                        let tid = unsafe { GetCurrentThreadId() };
                        shm.record_attribution(
                            "unknown",
                            "unhandled",
                            "FX-E405",
                            exit_code,
                            exc.ExceptionAddress as u64,
                            tid,
                            ep as u64,
                        );
                    } else {
                        shm.exception_pointers_addr
                            .store(ep as u64, Ordering::Release);
                    }
                }
            }
        }

        if WATCHER_SPAWNED.load(Ordering::Acquire) {
            let trig_raw = TRIGGER_EVENT_HANDLE.load(Ordering::Acquire);
            let done_raw = DONE_EVENT_HANDLE.load(Ordering::Acquire);
            if trig_raw != 0 {
                let _ = unsafe { SetEvent(HANDLE(trig_raw as *mut c_void)) };
            }
            if done_raw != 0 {
                // Wait up to 20s for `fablex-crashwatch.exe` to capture MiniDumpWriteDump & zip bundle.
                let _ = unsafe { WaitForSingleObject(HANDLE(done_raw as *mut c_void), 20_000) };
            }
        }

        // Fail fast with non-zero code rather than lingering in Windows Error Reporting.
        let _ = unsafe { TerminateProcess(GetCurrentProcess(), exit_code.max(1)) };
        0
    }

    fn locate_crashwatch_exe() -> Option<PathBuf> {
        let mut hmod = HMODULE::default();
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
