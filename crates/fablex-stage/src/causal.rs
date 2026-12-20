//! Causal Fault Summary (`causal.json`, schema `fablex.causal-summary/1`) and Windows
//! cross-process shared-memory breadcrumb backing (`F-52`).
//!
//! Both the FableExt runtime and the Sledgehammer runtime install the same shared-memory
//! [`BreadcrumbRegion`] at Stage 0. After a crash, `fablex-crashwatch.exe` opens that mapping
//! read-only, validates its size and header fail-closed, snapshots all per-thread rings, and
//! produces `causal.json` for inclusion in `crash_report_<timestamp>.zip`.

use fablex_bridge_api::breadcrumbs::{
    suspects, Boundary, BreadcrumbRegion, Dir, FaultFacts, RingSnapshot, SiteTable, MOD_CORE,
};
use serde::{Deserialize, Serialize};

/// Schema identifier written in `causal.json`.
pub const CAUSAL_SUMMARY_SCHEMA: &str = "fablex.causal-summary/1";

/// Default recency window (2 seconds) for [`fablex_bridge_api::breadcrumbs::Link::Recent`].
pub const DEFAULT_RECENT_WINDOW_US: u64 = 2_000_000;

/// Exact note emitted when no mod was linked to the fault (Section 5.6 Rule 6 / Appendix B.2).
pub const NO_SUSPECT_NOTE: &str = "No mod was active near this crash.";

/// Maximum recent crumbs emitted per thread in `causal.json`.
const MAX_SERIALIZED_CRUMBS_PER_THREAD: usize = 64;

/// Top-level `causal.json` payload (`fablex.causal-summary/1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CausalSummary {
    /// Always [`CAUSAL_SUMMARY_SCHEMA`].
    pub schema: String,
    /// Metadata describing the crashing exception.
    pub fault: CausalFault,
    /// Ranked suspect mods, strongest link first. Empty when no mod was near the crash.
    pub suspects: Vec<CausalSuspect>,
    /// Snapshot of every claimed thread ring (open stack + recent crossings).
    pub threads: Vec<CausalThread>,
    /// Number of threads that ran past the ring capacity without a dedicated ring.
    pub unslotted_threads: u32,
    /// Plain-English note when `suspects` is empty; `null` otherwise.
    pub note: Option<String>,
}

/// Exception details inside `causal.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CausalFault {
    /// Hexadecimal SEH exception code (`"0xC0000005"`).
    pub exception_code: String,
    /// Hexadecimal faulting instruction address (`"0x7FF6A1B2C3D4"`).
    pub address: String,
    /// Basename of the loaded module containing `address`, or `"unknown"`.
    pub module: String,
    /// Faulting OS thread ID.
    pub thread_id: u32,
    /// Runtime frame number at the time of the fault.
    pub frame: u32,
    /// Microseconds since breadcrumb boot at the time of the fault.
    pub t_us: u64,
}

/// One ranked suspect mod entry in `causal.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CausalSuspect {
    /// Mod identifier resolved from the load-order snapshot.
    pub mod_id: String,
    /// Evidence strength (`"guarded"`, `"in_flight"`, `"owns_faulting_module"`, `"recent"`).
    pub link: String,
    /// Boundary kind name when the link came from a crossing.
    pub boundary: Option<String>,
    /// Interned site name when the link came from a crossing.
    pub site: Option<String>,
    /// Microseconds between the crossing and the fault (`0` for non-recent links).
    pub age_us: u64,
}

/// Snapshot of a single thread's breadcrumb ring inside `causal.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CausalThread {
    /// OS thread ID.
    pub thread_id: u32,
    /// Open boundaries on this thread at crash time, outermost first.
    pub open: Vec<CausalOpenBoundary>,
    /// Recent boundary crossings on this thread, newest first.
    pub last: Vec<CausalCrumb>,
}

/// One open boundary frame on a thread's active stack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CausalOpenBoundary {
    /// Lowercase [`Boundary`] name.
    pub boundary: String,
    /// Mod identifier (or `"core"` for [`MOD_CORE`]).
    pub mod_id: String,
    /// Interned site name, if resolved.
    pub site: Option<String>,
}

/// One serialized crumb entry inside [`CausalThread::last`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CausalCrumb {
    /// Thread-local sequence number.
    pub seq: u32,
    /// Lowercase [`Dir`] name (`"enter"`, `"exit"`, `"point"`).
    pub dir: String,
    /// Lowercase [`Boundary`] name.
    pub boundary: String,
    /// Mod identifier (or `"core"` for [`MOD_CORE`]).
    pub mod_id: String,
    /// Interned site name, if resolved.
    pub site: Option<String>,
    /// Frame number when the crossing occurred.
    pub frame: u32,
    /// Microseconds since breadcrumb boot when the crossing occurred.
    pub t_us: u64,
}

/// Inputs extracted by the crash watcher before running [`build_causal_summary`].
#[derive(Debug, Clone)]
pub struct CausalFaultInput {
    /// Raw Windows SEH exception code.
    pub exception_code: u32,
    /// Raw faulting instruction address.
    pub address: u64,
    /// Basename of the faulting module (e.g. `"Fable.exe"`), if known.
    pub module_name: Option<String>,
    /// Full path of the faulting module on disk, used to check mod DLL ownership.
    pub module_path: Option<String>,
    /// Faulting OS thread ID.
    pub thread_id: u32,
    /// Runtime frame number when the crash happened.
    pub frame: u32,
    /// Microseconds since breadcrumb boot at crash time.
    pub t_us: u64,
    /// Mod named by the SEH guard attribution, if any (`None` for unattributed crashes).
    pub guarded_mod_id: Option<String>,
    /// Recent-crossing window in microseconds (defaults to [`DEFAULT_RECENT_WINDOW_US`]).
    pub recent_window_us: u64,
}

/// Parses `load_order.json` (`["mod_a", "mod_b", ...]`) into ordered mod IDs, ignoring any
/// trailing `{"truncated": true, ...}` marker produced by [`crate::crash_protocol::fit_json_array`].
#[must_use]
pub fn parse_load_order_names(load_order_json: &str) -> Vec<String> {
    let Ok(serde_json::Value::Array(items)) = serde_json::from_str(load_order_json) else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter_map(|v| match v {
            serde_json::Value::String(s) => Some(s),
            _ => None,
        })
        .collect()
}

/// Extracts `"mods_dir"` from `environment.json`, if present.
#[must_use]
pub fn parse_mods_dir(environment_json: &str) -> Option<String> {
    let val: serde_json::Value = serde_json::from_str(environment_json).ok()?;
    val.get("mods_dir")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Resolves a faulting module path (e.g. `C:\...\FableExtMods\oakvale_armory\bin\mod.dll`)
/// to the owning mod's index in `load_order`, if the module was shipped inside a mod directory.
#[must_use]
pub fn match_module_path_to_mod_ix(
    module_path: &str,
    mods_dir: Option<&str>,
    load_order: &[String],
) -> Option<u16> {
    if module_path.is_empty() || load_order.is_empty() {
        return None;
    }
    let norm_path = normalize_win_path(module_path);

    if let Some(dir) = mods_dir {
        let mut norm_dir = normalize_win_path(dir);
        while norm_dir.ends_with('\\') {
            norm_dir.pop();
        }
        if !norm_dir.is_empty() {
            let prefix = format!("{norm_dir}\\");
            if let Some(rest) = norm_path.strip_prefix(&prefix) {
                if let Some(folder) = rest.split('\\').next() {
                    if let Some(ix) = find_mod_ix_ci(load_order, folder) {
                        return Some(ix);
                    }
                }
            }
        }
    }

    // Fallback: look for a segment immediately following `fableextmods`.
    let parts: Vec<&str> = norm_path.split('\\').collect();
    for pair in parts.windows(2) {
        if pair[0] == "fableextmods" {
            if let Some(ix) = find_mod_ix_ci(load_order, pair[1]) {
                return Some(ix);
            }
        }
    }
    None
}

fn normalize_win_path(raw: &str) -> String {
    let stripped = raw
        .strip_prefix(r"\\?\")
        .or_else(|| raw.strip_prefix(r"\??\"))
        .unwrap_or(raw);
    stripped.replace('/', "\\").to_ascii_lowercase()
}

fn find_mod_ix_ci(load_order: &[String], candidate: &str) -> Option<u16> {
    load_order
        .iter()
        .position(|id| id.eq_ignore_ascii_case(candidate))
        .and_then(|pos| u16::try_from(pos).ok())
        .filter(|&ix| ix != MOD_CORE)
}

fn resolve_mod_name(mod_ix: u16, load_order: &[String]) -> String {
    if mod_ix == MOD_CORE {
        return "core".to_owned();
    }
    load_order
        .get(usize::from(mod_ix))
        .cloned()
        .unwrap_or_else(|| format!("mod#{mod_ix}"))
}

fn boundary_name(raw: u8) -> String {
    Boundary::from_u8(raw)
        .map(|b| b.as_str().to_owned())
        .unwrap_or_else(|| format!("unknown({raw})"))
}

fn dir_name(raw: u8) -> String {
    Dir::from_u8(raw)
        .map(|d| d.as_str().to_owned())
        .unwrap_or_else(|| format!("unknown({raw})"))
}

/// Builds a [`CausalSummary`] (`fablex.causal-summary/1`) from a snapshotted [`BreadcrumbRegion`].
#[must_use]
pub fn build_causal_summary(
    input: &CausalFaultInput,
    rings: &[RingSnapshot],
    sites: &SiteTable,
    unslotted_threads: u32,
    load_order: &[String],
    mods_dir: Option<&str>,
) -> CausalSummary {
    let guarded = input
        .guarded_mod_id
        .as_deref()
        .filter(|m| !m.is_empty() && !m.eq_ignore_ascii_case("unknown"))
        .and_then(|m| find_mod_ix_ci(load_order, m));

    let module_owner = input
        .module_path
        .as_deref()
        .and_then(|p| match_module_path_to_mod_ix(p, mods_dir, load_order));

    let facts = FaultFacts {
        tid: input.thread_id,
        t_us: input.t_us,
        guarded,
        module_owner,
        recent_window_us: input.recent_window_us,
    };

    let ranked = suspects(&facts, rings);
    let suspect_entries: Vec<CausalSuspect> = ranked
        .into_iter()
        .map(|s| CausalSuspect {
            mod_id: resolve_mod_name(s.mod_ix, load_order),
            link: s.link.as_str().to_owned(),
            boundary: Boundary::from_u8(s.boundary).map(|b| b.as_str().to_owned()),
            site: sites.resolve(s.site),
            age_us: s.age_us,
        })
        .collect();

    let note = suspect_entries
        .is_empty()
        .then(|| NO_SUSPECT_NOTE.to_owned());

    let threads: Vec<CausalThread> = rings
        .iter()
        .map(|ring| CausalThread {
            thread_id: ring.tid,
            open: ring
                .active
                .iter()
                .map(|&(boundary, mod_ix, site)| CausalOpenBoundary {
                    boundary: boundary_name(boundary),
                    mod_id: resolve_mod_name(mod_ix, load_order),
                    site: sites.resolve(site),
                })
                .collect(),
            last: ring
                .crumbs
                .iter()
                .take(MAX_SERIALIZED_CRUMBS_PER_THREAD)
                .map(|c| CausalCrumb {
                    seq: c.seq,
                    dir: dir_name(c.dir),
                    boundary: boundary_name(c.boundary),
                    mod_id: resolve_mod_name(c.mod_ix, load_order),
                    site: sites.resolve(c.site),
                    frame: c.frame,
                    t_us: c.t_us,
                })
                .collect(),
        })
        .collect();

    let module = input
        .module_name
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown")
        .to_owned();

    CausalSummary {
        schema: CAUSAL_SUMMARY_SCHEMA.to_owned(),
        fault: CausalFault {
            exception_code: format!("0x{:08X}", input.exception_code),
            address: format!("0x{:X}", input.address),
            module,
            thread_id: input.thread_id,
            frame: input.frame,
            t_us: input.t_us,
        },
        suspects: suspect_entries,
        threads,
        unslotted_threads,
        note,
    }
}

/// Builds a [`CausalSummary`] directly from an in-memory [`BreadcrumbRegion`].
#[must_use]
pub fn build_causal_summary_from_region(
    input: &CausalFaultInput,
    region: &BreadcrumbRegion,
    load_order: &[String],
    mods_dir: Option<&str>,
) -> CausalSummary {
    let rings = region.arena.snapshot();
    let unslotted = region
        .arena
        .unslotted
        .load(std::sync::atomic::Ordering::Acquire);
    build_causal_summary(
        input,
        &rings,
        &region.sites,
        unslotted,
        load_order,
        mods_dir,
    )
}

/// Cross-process Windows shared-memory mapping for [`BreadcrumbRegion`].
#[cfg(windows)]
pub mod win_shm {
    #![allow(unsafe_code)]

    use std::ffi::{OsStr, OsString};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::Path;
    use std::sync::atomic::Ordering;
    use std::sync::Arc;

    use fablex_bridge_api::breadcrumbs::{
        clear_global, install_global, Arena, BreadcrumbBacking, BreadcrumbRegion, SiteTable,
    };
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE, INVALID_HANDLE_VALUE};
    use windows::Win32::System::Memory::{
        CreateFileMappingW, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, VirtualQuery,
        FILE_MAP_ALL_ACCESS, FILE_MAP_READ, MEMORY_BASIC_INFORMATION, MEMORY_MAPPED_VIEW_ADDRESS,
        PAGE_READWRITE,
    };
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    use windows::Win32::System::ProcessStatus::{
        EnumProcessModulesEx, GetModuleFileNameExW, GetModuleInformation, LIST_MODULES_ALL,
        MODULEINFO,
    };
    use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};

    use super::{
        build_causal_summary, parse_load_order_names, parse_mods_dir, CausalFaultInput,
        DEFAULT_RECENT_WINDOW_US,
    };

    /// Kernel object prefix for FableExt breadcrumb mappings (`Local\FableExtBreadcrumbs_<pid>...`).
    pub const BREADCRUMB_SHM_PREFIX: &str = r"Local\FableExtBreadcrumbs";

    /// Deterministic fallback mapping name keyed only by host PID (used when a watcher wasn't
    /// given `--breadcrumbs <name>` explicitly, e.g. on Sledgehammer sessions).
    #[must_use]
    pub fn default_pid_mapping_name(pid: u32) -> String {
        format!("{BREADCRUMB_SHM_PREFIX}_{pid}")
    }

    /// Unique session mapping name for the current PID and nonce.
    #[must_use]
    pub fn session_mapping_name(pid: u32, nonce: u128) -> String {
        format!("{BREADCRUMB_SHM_PREFIX}_{pid}_{nonce}")
    }

    fn qpc_now() -> u64 {
        let mut ticks = 0i64;
        // SAFETY: Output pointer is valid stack memory.
        let _ = unsafe { QueryPerformanceCounter(&mut ticks) };
        ticks.max(0) as u64
    }

    fn qpc_freq() -> u64 {
        let mut freq = 0i64;
        // SAFETY: Output pointer is valid stack memory.
        let _ = unsafe { QueryPerformanceFrequency(&mut freq) };
        freq.max(1) as u64
    }

    fn elapsed_us_qpc(now_qpc: u64, boot_qpc: u64, freq: u64) -> u64 {
        if freq == 0 {
            return 0;
        }
        let delta = now_qpc.saturating_sub(boot_qpc);
        u64::try_from(u128::from(delta) * 1_000_000 / u128::from(freq)).unwrap_or(u64::MAX)
    }

    fn page_aligned_region_size() -> usize {
        const PAGE: usize = 4096;
        (core::mem::size_of::<BreadcrumbRegion>() + (PAGE - 1)) & !(PAGE - 1)
    }

    /// Shared-memory view implementing [`BreadcrumbBacking`]. Kept alive via `Arc` so active
    /// [`fablex_bridge_api::breadcrumbs::CrumbGuard`] instances never observe an unmapped view.
    struct WinBreadcrumbMapping {
        handle: HANDLE,
        view: *mut BreadcrumbRegion,
        boot_qpc: u64,
        qpc_freq: u64,
    }

    impl std::fmt::Debug for WinBreadcrumbMapping {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("WinBreadcrumbMapping")
                .field("boot_qpc", &self.boot_qpc)
                .field("qpc_freq", &self.qpc_freq)
                .finish_non_exhaustive()
        }
    }

    // SAFETY: All fields of `BreadcrumbRegion` are atomics and the view lives until `Drop`.
    unsafe impl Send for WinBreadcrumbMapping {}
    // SAFETY: See above.
    unsafe impl Sync for WinBreadcrumbMapping {}

    impl BreadcrumbBacking for WinBreadcrumbMapping {
        fn arena(&self) -> &Arena {
            // SAFETY: Mapping is valid for the lifetime of `self`; fields are atomics.
            unsafe { &(*self.view).arena }
        }

        fn sites(&self) -> &SiteTable {
            // SAFETY: Mapping is valid for the lifetime of `self`; fields are atomics.
            unsafe { &(*self.view).sites }
        }

        fn current_tid(&self) -> Option<u32> {
            // SAFETY: No preconditions.
            Some(unsafe { GetCurrentThreadId() })
        }

        fn now_us(&self) -> u64 {
            elapsed_us_qpc(qpc_now(), self.boot_qpc, self.qpc_freq)
        }

        fn current_frame(&self) -> u32 {
            // SAFETY: Mapping is valid for the lifetime of `self`; field is atomic.
            unsafe { (*self.view).current_frame.load(Ordering::Relaxed) }
        }

        fn set_current_frame(&self, frame: u32) {
            // SAFETY: Mapping is valid for the lifetime of `self`; field is atomic.
            unsafe { (*self.view).current_frame.store(frame, Ordering::Release) };
        }
    }

    impl Drop for WinBreadcrumbMapping {
        fn drop(&mut self) {
            if !self.view.is_null() {
                // SAFETY: Unmapping the view created in `WinBreadcrumbSession::start`.
                let _ = unsafe {
                    UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                        Value: self.view.cast(),
                    })
                };
                self.view = core::ptr::null_mut();
            }
            // SAFETY: Closing the section handle created in `WinBreadcrumbSession::start`.
            let _ = unsafe { CloseHandle(self.handle) };
        }
    }

    /// Host-side owner of the Stage 0 breadcrumb shared-memory mapping.
    #[derive(Debug)]
    pub struct WinBreadcrumbSession {
        name: String,
        mapping: Arc<WinBreadcrumbMapping>,
    }

    impl WinBreadcrumbSession {
        /// Creates a named breadcrumb shared-memory mapping for `name` and installs it as the
        /// process-wide breadcrumb backing.
        #[must_use]
        pub fn start_named(name: String) -> Option<Self> {
            let wide = to_wide_null(&name);
            let total_size = core::mem::size_of::<BreadcrumbRegion>();
            let high = ((total_size as u64) >> 32) as u32;
            let low = (total_size as u64 & 0xFFFF_FFFF) as u32;
            // SAFETY: Pagefile-backed named mapping; `wide` is NUL-terminated.
            let handle = unsafe {
                CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    None,
                    PAGE_READWRITE,
                    high,
                    low,
                    PCWSTR::from_raw(wide.as_ptr()),
                )
            }
            .ok()?;

            // SAFETY: Mapping the entire section we just created.
            let view = unsafe { MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, total_size) };
            if view.Value.is_null() {
                // SAFETY: Closing handle created above.
                let _ = unsafe { CloseHandle(handle) };
                return None;
            }

            let region_ptr = view.Value.cast::<BreadcrumbRegion>();
            let boot_qpc = qpc_now();
            let freq = qpc_freq();
            // SAFETY: Fresh zero-initialized mapping sized for `BreadcrumbRegion`; all fields are
            // atomics and all-zero is a valid representation.
            unsafe {
                let region = &*region_ptr;
                region.arena.init_header();
                region.boot_qpc.store(boot_qpc, Ordering::Release);
                region.qpc_freq.store(freq, Ordering::Release);
            }

            let mapping = Arc::new(WinBreadcrumbMapping {
                handle,
                view: region_ptr,
                boot_qpc,
                qpc_freq: freq,
            });
            install_global(Arc::clone(&mapping) as Arc<dyn BreadcrumbBacking>);
            Some(Self { name, mapping })
        }

        /// Starts a breadcrumb mapping using the PID-keyed default name (suitable for both
        /// FableExt and Sledgehammer sessions).
        #[must_use]
        pub fn start_for_current_pid() -> Option<Self> {
            // SAFETY: No preconditions.
            let pid = unsafe { GetCurrentProcessId() };
            Self::start_named(default_pid_mapping_name(pid))
        }

        /// Kernel object name to pass via `--breadcrumbs <name>`.
        #[must_use]
        pub fn mapping_name(&self) -> &str {
            &self.name
        }

        /// Exposes the installed backing (primarily for tests).
        #[must_use]
        pub fn backing(&self) -> Arc<dyn BreadcrumbBacking> {
            Arc::clone(&self.mapping) as Arc<dyn BreadcrumbBacking>
        }
    }

    impl Drop for WinBreadcrumbSession {
        fn drop(&mut self) {
            if let Some(current) = fablex_bridge_api::breadcrumbs::global() {
                let cur_ptr = (current.arena() as *const Arena) as usize;
                let my_ptr = (self.mapping.arena() as *const Arena) as usize;
                if cur_ptr == my_ptr {
                    clear_global();
                }
            }
        }
    }

    /// Queries `host_proc` for the loaded module containing `address`, returning
    /// `(basename, full_path)` if found.
    #[must_use]
    pub fn resolve_faulting_module(host_proc: HANDLE, address: u64) -> Option<(String, String)> {
        if address == 0 {
            return None;
        }
        let mut needed: u32 = 0;
        let mut modules = vec![HMODULE::default(); 512];
        // SAFETY: `modules` is writable and `needed` receives required byte count.
        let ok = unsafe {
            EnumProcessModulesEx(
                host_proc,
                modules.as_mut_ptr(),
                (modules.len() * core::mem::size_of::<HMODULE>()) as u32,
                &mut needed,
                LIST_MODULES_ALL,
            )
        };
        if ok.is_err() {
            return None;
        }
        let count = (needed as usize / core::mem::size_of::<HMODULE>()).min(modules.len());
        if needed as usize > modules.len() * core::mem::size_of::<HMODULE>() {
            let full_count = needed as usize / core::mem::size_of::<HMODULE>();
            modules.resize(full_count, HMODULE::default());
            let _ = unsafe {
                EnumProcessModulesEx(
                    host_proc,
                    modules.as_mut_ptr(),
                    (modules.len() * core::mem::size_of::<HMODULE>()) as u32,
                    &mut needed,
                    LIST_MODULES_ALL,
                )
            };
        }
        let actual_count = (needed as usize / core::mem::size_of::<HMODULE>())
            .min(modules.len())
            .max(count);

        for &hmod in &modules[..actual_count] {
            let mut info = MODULEINFO::default();
            // SAFETY: Valid process handle and module handle enumerated above.
            if unsafe {
                GetModuleInformation(
                    host_proc,
                    hmod,
                    &mut info,
                    core::mem::size_of::<MODULEINFO>() as u32,
                )
            }
            .is_err()
            {
                continue;
            }
            let base = info.lpBaseOfDll as u64;
            let end = base.saturating_add(u64::from(info.SizeOfImage));
            if address >= base && address < end {
                let mut path_buf = vec![0u16; 32_768];
                // SAFETY: Valid process/module handles and writable UTF-16 buffer.
                let n = unsafe { GetModuleFileNameExW(Some(host_proc), Some(hmod), &mut path_buf) };
                if n > 0 {
                    let full = OsString::from_wide(&path_buf[..n as usize])
                        .to_string_lossy()
                        .into_owned();
                    let basename = Path::new(&full)
                        .file_name()
                        .map(|f| f.to_string_lossy().into_owned())
                        .unwrap_or_else(|| full.clone());
                    return Some((basename, full));
                }
            }
        }
        None
    }

    /// Watcher-side helper: opens the named breadcrumb mapping read-only, validates its size and
    /// header fail-closed, snapshots the rings, and returns pretty-printed `causal.json`.
    ///
    /// Returns `None` (with a diagnostic on stderr when a size/version mismatch occurs) if the
    /// mapping is absent or incompatible.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn build_causal_json_from_mapping(
        host_proc: HANDLE,
        mapping_name: &str,
        exception_code: u32,
        exception_address: u64,
        thread_id: u32,
        guarded_mod_id: Option<&str>,
        load_order_json: &str,
        environment_json: &str,
    ) -> Option<String> {
        let wide = to_wide_null(mapping_name);
        // SAFETY: Opening named mapping read-only; `wide` is NUL-terminated.
        let map =
            unsafe { OpenFileMappingW(FILE_MAP_READ.0, false, PCWSTR::from_raw(wide.as_ptr())) }
                .ok()?;

        // Passing 0 maps the full section so `VirtualQuery` reports the section's actual size.
        // SAFETY: Valid mapping handle opened read-only.
        let view = unsafe { MapViewOfFile(map, FILE_MAP_READ, 0, 0, 0) };
        if view.Value.is_null() {
            // SAFETY: Closing handle opened above.
            let _ = unsafe { CloseHandle(map) };
            return None;
        }

        let mut mbi = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: Querying the view we just mapped.
        let queried = unsafe {
            VirtualQuery(
                Some(view.Value),
                &mut mbi,
                core::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        let expected_min = core::mem::size_of::<BreadcrumbRegion>();
        let expected_aligned = page_aligned_region_size();
        if queried == 0 || mbi.RegionSize < expected_min || mbi.RegionSize != expected_aligned {
            eprintln!(
                "fablex-crashwatch: breadcrumb mapping '{}' has unexpected size {} (expected {} / aligned {}); omitting causal.json",
                mapping_name, mbi.RegionSize, expected_min, expected_aligned
            );
            // SAFETY: Unmapping/closing resources acquired above.
            unsafe {
                let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: view.Value });
                let _ = CloseHandle(map);
            }
            return None;
        }

        // SAFETY: Size verified above and every field of `BreadcrumbRegion` is atomic.
        let region = unsafe { &*view.Value.cast::<BreadcrumbRegion>() };
        if !region.arena.header_compatible() {
            eprintln!(
                "fablex-crashwatch: breadcrumb mapping '{}' has incompatible header magic/version; omitting causal.json",
                mapping_name
            );
            // SAFETY: Unmapping/closing resources acquired above.
            unsafe {
                let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: view.Value });
                let _ = CloseHandle(map);
            }
            return None;
        }

        let rings = region.arena.snapshot();
        let unslotted = region.arena.unslotted.load(Ordering::Acquire);
        let frame = region.current_frame.load(Ordering::Acquire);
        let boot_qpc = region.boot_qpc.load(Ordering::Acquire);
        let freq = region.qpc_freq.load(Ordering::Acquire);
        let fault_t_us = if freq != 0 {
            elapsed_us_qpc(qpc_now(), boot_qpc, freq)
        } else {
            rings
                .iter()
                .flat_map(|r| r.crumbs.iter().map(|c| c.t_us))
                .max()
                .unwrap_or(0)
        };

        let load_order = parse_load_order_names(load_order_json);
        let mods_dir = parse_mods_dir(environment_json);
        let module_info = resolve_faulting_module(host_proc, exception_address);
        let input = CausalFaultInput {
            exception_code,
            address: exception_address,
            module_name: module_info.as_ref().map(|(base, _)| base.clone()),
            module_path: module_info.map(|(_, full)| full),
            thread_id,
            frame,
            t_us: fault_t_us,
            guarded_mod_id: guarded_mod_id.map(str::to_owned),
            recent_window_us: DEFAULT_RECENT_WINDOW_US,
        };
        let summary = build_causal_summary(
            &input,
            &rings,
            &region.sites,
            unslotted,
            &load_order,
            mods_dir.as_deref(),
        );

        // SAFETY: Unmapping/closing resources acquired above.
        unsafe {
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: view.Value });
            let _ = CloseHandle(map);
        }

        serde_json::to_string_pretty(&summary).ok()
    }

    /// Pre-pack hook for the Sledgehammer crashwatch runtime (`F-54`, `S-12`): reads the
    /// host's PID-keyed breadcrumb mapping and writes `causal.json` into `ctx.bundle_dir`
    /// so Sledgehammer-runtime bundles match FableExt's `fablex.causal-summary/1` schema.
    pub fn attach_causal_to_sledgehammer_bundle(
        ctx: &mut sledgehammer_seh::crashwatch::watcher::BundleContext<'_>,
    ) {
        let mapping_name = default_pid_mapping_name(ctx.args.pid);
        attach_causal_to_sledgehammer_bundle_from_mapping(ctx, &mapping_name);
    }

    /// Same as [`attach_causal_to_sledgehammer_bundle`], reading from an explicit mapping
    /// name (useful for isolated tests).
    pub fn attach_causal_to_sledgehammer_bundle_from_mapping(
        ctx: &mut sledgehammer_seh::crashwatch::watcher::BundleContext<'_>,
        mapping_name: &str,
    ) {
        let load_order_json = ctx
            .bundle
            .snapshots
            .iter()
            .find(|(name, _)| name == "load_order.json")
            .map(|(_, body)| body.as_str())
            .unwrap_or("[]");
        let environment_json = ctx
            .bundle
            .snapshots
            .iter()
            .find(|(name, _)| name == "environment.json")
            .map(|(_, body)| body.as_str())
            .unwrap_or("{}");
        let guarded = (!ctx.bundle.attribution.owner.is_empty()
            && ctx.bundle.attribution.owner != "unknown")
            .then_some(ctx.bundle.attribution.owner.as_str());
        let host_proc = HANDLE(ctx.host_process as *mut core::ffi::c_void);
        let causal_json = build_causal_json_from_mapping(
            host_proc,
            mapping_name,
            ctx.exception_code,
            ctx.exception_address,
            ctx.thread_id,
            guarded,
            load_order_json,
            environment_json,
        );
        if let Some(ref json) = causal_json {
            let _ = std::fs::write(ctx.bundle_dir.join("causal.json"), json);
        }
        let mut flight_chunks: Vec<(String, Vec<u8>)> = Vec::new();
        if let Some(runtime_dir) = ctx.args.crash_dir.parent() {
            flight_chunks = crate::flight_recorder::collect_flight_chunks(runtime_dir);
            if !flight_chunks.is_empty() {
                let flight_dir = ctx.bundle_dir.join("flight");
                let _ = std::fs::create_dir_all(&flight_dir);
                for (chunk_name, chunk_bytes) in &flight_chunks {
                    let clean = std::path::Path::new(chunk_name)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("chunk.jsonl");
                    let _ = std::fs::write(flight_dir.join(clean), chunk_bytes);
                }
            }
            let logs_dir = runtime_dir.join("logs");
            for file_name in ["proxy_boot.txt", "last_boot.json"] {
                if let Ok(bytes) = std::fs::read(logs_dir.join(file_name)) {
                    let _ = std::fs::write(ctx.bundle_dir.join(file_name), bytes);
                }
            }
        }
        let attribution = crate::crash_protocol::CrashAttribution {
            error_code: crate::crashwatch_session::fx_status_label(ctx.bundle.attribution.status)
                .to_owned(),
            mod_id: ctx.bundle.attribution.owner.clone(),
            callback_site: ctx.bundle.attribution.site.clone(),
            exception_code: ctx.bundle.attribution.exception_code.clone(),
            exception_address: ctx.bundle.attribution.exception_address.clone(),
            thread_id: ctx.bundle.attribution.thread_id,
        };
        let summary_txt = crate::crash_protocol::format_crash_summary_txt(
            &attribution,
            causal_json.as_deref(),
            environment_json,
            &flight_chunks,
            &ctx.bundle.recent_logs,
        );
        let _ = std::fs::write(ctx.bundle_dir.join("SUMMARY.txt"), summary_txt);
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        let mut wide: Vec<u16> = OsStr::new(s).encode_wide().collect();
        wide.push(0);
        wide
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fablex_bridge_api::breadcrumbs::{BreadcrumbBacking, CrumbGuard, Mark};
    use std::sync::Arc;

    #[test]
    fn causal_summary_matches_appendix_b2_and_ranks_suspects() {
        let region: Arc<BreadcrumbRegion> = Arc::new(BreadcrumbRegion::default());
        let spawn_site = region.sites.intern("SpawnItem");
        let price_site = region.sites.intern("economy.price");

        // Mod 1 (better_shops) ran a pipeline handler 412ms before the crash.
        let r_other = region.arena.claim(9125).unwrap();
        region.arena.enter(
            r_other,
            Boundary::PipelineHandler,
            Mark {
                mod_ix: 1,
                site: price_site,
                frame: 48_180,
                t_us: 803_100_000,
                arg: 2,
            },
        );
        region.arena.exit(
            r_other,
            Boundary::PipelineHandler,
            Mark {
                mod_ix: 1,
                site: price_site,
                frame: 48_180,
                t_us: 803_100_044,
                arg: 2,
            },
        );

        // Mod 0 (oakvale_armory) is in flight on the faulting thread 9124.
        let _guard = CrumbGuard::enter_on(
            Arc::clone(&region) as Arc<dyn BreadcrumbBacking>,
            Some(9124),
            Boundary::Actuator,
            Mark {
                mod_ix: 0,
                site: spawn_site,
                frame: 48_211,
                t_us: 803_512_001,
                arg: 0,
            },
        );

        let load_order = parse_load_order_names(r#"["oakvale_armory","better_shops"]"#);
        let input = CausalFaultInput {
            exception_code: 0xC000_0005,
            address: 0x7FF6_A1B2_C3D4,
            module_name: Some("Fable.exe".to_owned()),
            module_path: Some(r"C:\Games\Fable\Fable.exe".to_owned()),
            thread_id: 9124,
            frame: 48_211,
            t_us: 803_512_044,
            guarded_mod_id: None,
            recent_window_us: DEFAULT_RECENT_WINDOW_US,
        };

        let summary = build_causal_summary_from_region(
            &input,
            &region,
            &load_order,
            Some(r"C:\Games\Fable\FableExtMods"),
        );

        assert_eq!(summary.schema, CAUSAL_SUMMARY_SCHEMA);
        assert_eq!(summary.fault.exception_code, "0xC0000005");
        assert_eq!(summary.fault.address, "0x7FF6A1B2C3D4");
        assert_eq!(summary.fault.module, "Fable.exe");
        assert_eq!(summary.fault.thread_id, 9124);
        assert_eq!(summary.fault.frame, 48_211);
        assert_eq!(summary.note, None);
        assert_eq!(summary.suspects.len(), 2);
        assert_eq!(summary.suspects[0].mod_id, "oakvale_armory");
        assert_eq!(summary.suspects[0].link, "in_flight");
        assert_eq!(summary.suspects[0].boundary.as_deref(), Some("actuator"));
        assert_eq!(summary.suspects[0].site.as_deref(), Some("SpawnItem"));
        assert_eq!(summary.suspects[1].mod_id, "better_shops");
        assert_eq!(summary.suspects[1].link, "recent");
        assert_eq!(
            summary.suspects[1].boundary.as_deref(),
            Some("pipeline_handler")
        );
        assert_eq!(summary.suspects[1].site.as_deref(), Some("economy.price"));
        assert_eq!(summary.suspects[1].age_us, 412_000);
    }

    #[test]
    fn empty_suspects_sets_plain_note_without_guessing() {
        let region = BreadcrumbRegion::default();
        let load_order = vec!["oakvale_armory".to_owned()];
        let input = CausalFaultInput {
            exception_code: 0xC000_0005,
            address: 0x1000,
            module_name: Some("Fable.exe".to_owned()),
            module_path: Some(r"C:\Games\Fable\Fable.exe".to_owned()),
            thread_id: 77,
            frame: 100,
            t_us: 90_000_000,
            guarded_mod_id: None,
            recent_window_us: DEFAULT_RECENT_WINDOW_US,
        };
        let summary = build_causal_summary_from_region(&input, &region, &load_order, None);
        assert!(summary.suspects.is_empty());
        assert_eq!(summary.note.as_deref(), Some(NO_SUSPECT_NOTE));
    }

    #[test]
    fn module_path_matches_owning_mod_case_insensitively() {
        let load_order = vec!["oakvale_armory".to_owned(), "better_shops".to_owned()];
        assert_eq!(
            match_module_path_to_mod_ix(
                r"\\?\C:\Games\Fable\FableExtMods\Better_Shops\bin\shops.dll",
                Some(r"C:\Games\Fable\FableExtMods"),
                &load_order,
            ),
            Some(1)
        );
        assert_eq!(
            match_module_path_to_mod_ix(
                r"C:\Games\Fable\Fable.exe",
                Some(r"C:\Games\Fable\FableExtMods"),
                &load_order,
            ),
            None
        );
    }

    #[cfg(windows)]
    #[test]
    #[allow(unsafe_code)]
    fn windows_shared_memory_mapping_round_trips_in_flight_suspect_and_rejects_wrong_size() {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows::Win32::System::Memory::{CreateFileMappingW, PAGE_READWRITE};
        use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentThreadId};

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let name = format!(r"Local\FableExtBreadcrumbsTest_{nonce}");
        let session = win_shm::WinBreadcrumbSession::start_named(name.clone())
            .expect("create breadcrumb mapping");
        let backing = session.backing();
        backing.set_current_frame(42);
        let site = backing.sites().intern("on_tick");
        let _guard = CrumbGuard::enter_on(
            Arc::clone(&backing),
            None,
            Boundary::NativeCallback,
            Mark {
                mod_ix: 0,
                site,
                frame: 42,
                t_us: backing.now_us(),
                arg: 0,
            },
        );

        let tid = unsafe { GetCurrentThreadId() };
        let proc_handle = unsafe { GetCurrentProcess() };
        let json_str = win_shm::build_causal_json_from_mapping(
            proc_handle,
            &name,
            0xC000_0005,
            windows_shared_memory_mapping_round_trips_in_flight_suspect_and_rejects_wrong_size
                as *const () as u64,
            tid,
            None,
            r#"["test_faulty_mod"]"#,
            r#"{"mods_dir":"C:\\Mods"}"#,
        )
        .expect("causal.json generated from Windows SHM");

        let parsed: CausalSummary = serde_json::from_str(&json_str).expect("valid causal json");
        assert_eq!(parsed.schema, CAUSAL_SUMMARY_SCHEMA);
        assert_eq!(parsed.fault.thread_id, tid);
        assert_eq!(parsed.fault.frame, 42);
        assert_eq!(parsed.suspects.len(), 1);
        assert_eq!(parsed.suspects[0].mod_id, "test_faulty_mod");
        assert_eq!(parsed.suspects[0].link, "in_flight");
        assert_eq!(
            parsed.suspects[0].boundary.as_deref(),
            Some("native_callback")
        );
        assert_eq!(parsed.suspects[0].site.as_deref(), Some("on_tick"));

        // Mismatched mapping size must fail closed and return None (Section 5.6 Rule 3).
        let bad_name = format!(r"Local\FableExtBreadcrumbsBadSize_{nonce}");
        let mut wide: Vec<u16> = bad_name.encode_utf16().collect();
        wide.push(0);
        let bad_map = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                None,
                PAGE_READWRITE,
                0,
                4096,
                PCWSTR::from_raw(wide.as_ptr()),
            )
        }
        .expect("create undersized mapping");
        let rejected = win_shm::build_causal_json_from_mapping(
            proc_handle,
            &bad_name,
            0xC000_0005,
            0,
            tid,
            None,
            r#"["test_faulty_mod"]"#,
            "{}",
        );
        let _ = unsafe { CloseHandle(bad_map) };
        assert!(rejected.is_none(), "undersized mapping must fail closed");
    }

    #[cfg(windows)]
    #[allow(unsafe_code)]
    #[test]
    fn sledgehammer_bundle_hook_writes_identical_causal_json_into_zip() {
        use std::io::Read as _;
        use windows::Win32::System::Threading::{
            GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId,
        };

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let name = format!(r"Local\FableExtBreadcrumbsShHookTest_{nonce}");
        let session = win_shm::WinBreadcrumbSession::start_named(name.clone())
            .expect("create breadcrumb mapping");
        let backing = session.backing();
        backing.set_current_frame(77);
        let site = backing.sites().intern("on_save");
        let _guard = CrumbGuard::enter_on(
            Arc::clone(&backing),
            None,
            Boundary::LuaCallback,
            Mark {
                mod_ix: 1,
                site,
                frame: 77,
                t_us: backing.now_us(),
                arg: 0,
            },
        );

        let tid = unsafe { GetCurrentThreadId() };
        let pid = unsafe { GetCurrentProcessId() };
        let proc_handle = unsafe { GetCurrentProcess() };
        let staging = tempfile::tempdir().expect("staging dir");
        let crash_dir = tempfile::tempdir().expect("crash dir");

        let mut sh_bundle = sledgehammer_seh::crashwatch::CrashBundleData {
            attribution: sledgehammer_seh::crashwatch::CrashAttribution {
                status: sledgehammer_seh::crashwatch::CrashStatus::UnhandledFault,
                code: "FX-E405".to_owned(),
                owner: "unknown".to_owned(),
                site: "unhandled".to_owned(),
                exception_code: "0xC0000005".to_owned(),
                exception_address: "0x140001000".to_owned(),
                thread_id: tid,
            },
            snapshots: vec![
                (
                    "load_order.json".to_owned(),
                    r#"["mod.alpha","mod.beta"]"#.to_owned(),
                ),
                (
                    "environment.json".to_owned(),
                    r#"{"mods_dir":"C:\\Mods"}"#.to_owned(),
                ),
            ],
            recent_logs: Vec::new(),
        };
        let args = sledgehammer_seh::crashwatch::watcher::Args {
            pid,
            shm_name: "Local\\FableExtShCrashShm_test".to_owned(),
            trigger_event: "Local\\trig".to_owned(),
            done_event: "Local\\done".to_owned(),
            crash_dir: crash_dir.path().to_path_buf(),
        };
        let mut ctx = sledgehammer_seh::crashwatch::watcher::BundleContext {
            args: &args,
            host_process: proc_handle.0 as usize,
            exception_code: 0xC000_0005,
            exception_address: 0x0001_4000_1000,
            thread_id: tid,
            bundle: &mut sh_bundle,
            bundle_dir: staging.path(),
        };

        win_shm::attach_causal_to_sledgehammer_bundle_from_mapping(&mut ctx, &name);

        let zip_path = sledgehammer_seh::crashwatch::pack_crash_report_zip_with_dir(
            crash_dir.path(),
            b"MDMP_TEST",
            &sh_bundle,
            Some(staging.path()),
        )
        .expect("pack sledgehammer crash report zip");

        let file = std::fs::File::open(&zip_path).expect("open zip");
        let mut archive = zip::ZipArchive::new(file).expect("read zip");
        let mut causal_str = String::new();
        archive
            .by_name("causal.json")
            .expect("causal.json present in sledgehammer runtime zip")
            .read_to_string(&mut causal_str)
            .expect("read causal.json");

        let parsed: CausalSummary = serde_json::from_str(&causal_str).expect("valid causal.json");
        assert_eq!(parsed.schema, CAUSAL_SUMMARY_SCHEMA);
        assert_eq!(parsed.fault.thread_id, tid);
        assert_eq!(parsed.fault.frame, 77);
        assert_eq!(parsed.suspects.len(), 1);
        assert_eq!(parsed.suspects[0].mod_id, "mod.beta");
        assert_eq!(parsed.suspects[0].link, "in_flight");
        assert_eq!(parsed.suspects[0].boundary.as_deref(), Some("lua_callback"));
        assert_eq!(parsed.suspects[0].site.as_deref(), Some("on_save"));

        let mut summary_str = String::new();
        archive
            .by_name("SUMMARY.txt")
            .expect("SUMMARY.txt present in sledgehammer runtime zip")
            .read_to_string(&mut summary_str)
            .expect("read SUMMARY.txt");
        assert!(summary_str.contains("mod.beta"), "{summary_str}");
        assert!(summary_str.contains("crash.dmp"), "{summary_str}");
    }
}
