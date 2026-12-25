//! Day-1 Recon Mode telemetry, `recon_report.json` export, and automated triage engine.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::pe_imports::PeImportEntry;
use crate::unwatched_files::{UnwatchedFileCalls, UnwatchedFiles, UnwatchedFunction};
use crate::vfs::VfsOverrideTable;

/// Current `recon_report.json` schema version.
pub const RECON_REPORT_SCHEMA_VERSION: u32 = 1;

const fn default_schema_version() -> u32 {
    RECON_REPORT_SCHEMA_VERSION
}

/// Event categories captured by [`ReconLogger`] into `FableExtMods/_runtime/logs/recon.log`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconEvent {
    /// Milliseconds since Unix epoch when recorded.
    pub timestamp_ms: u64,
    /// Category (`host`, `pe_imports`, `module`, `streamline`, `dxgi`, `vfs`, `directstorage`, `unwatched_file`, `encrypted_archive`, `signature`).
    pub category: String,
    /// Detailed event description.
    pub detail: String,
}

/// Automated Day-1 runtime and packaging triage decision computed from [`ReconReport`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconTriageDecision {
    /// Recommended proxy DLL filename (`"version.dll"` default, or `"winhttp.dll"` fallback).
    #[serde(default)]
    pub recommended_proxy: String,
    /// Recommended VFS hooking strategy (`"internal_forzatech_mount"`, `"post_decryption_loader"`, or `"os_create_file_w_fallback"`).
    #[serde(default)]
    pub recommended_vfs_strategy: String,
    /// Overlay compatibility warnings (e.g., NVIDIA Streamline `sl.interposer.dll`, HDR10/scRGB swapchains).
    #[serde(default)]
    pub overlay_warnings: Vec<String>,
    /// Actionable Day-1 engineering notes covering Steam, DirectStorage IoRing, and archive counts.
    #[serde(default)]
    pub notes: Vec<String>,
}

/// Summary snapshot of observations gathered during a Recon Mode session (`recon_report.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconReport {
    /// Report schema version (defaults to `1`).
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Whether Recon Mode was active when captured.
    pub recon_enabled: bool,
    /// Host executable filename (e.g., `"Fable.exe"`), when known.
    #[serde(default)]
    pub host_executable: Option<String>,
    /// Loaded process modules observed.
    pub modules: Vec<String>,
    /// Static PE32+ import entries parsed from the host executable.
    #[serde(default)]
    pub pe_imports: Vec<PeImportEntry>,
    /// True if NVIDIA Streamline (`sl.interposer.dll`) was detected in process memory or imports.
    pub streamline_detected: bool,
    /// True if Microsoft DirectStorage (`dstorage.dll` / `dstoragecore.dll` / `OpenFile`) was detected.
    #[serde(default)]
    pub directstorage_detected: bool,
    /// True if Steamworks (`steam_api64.dll` / `steam_api.dll`) was detected in modules or imports.
    #[serde(default)]
    pub steam_api_detected: bool,
    /// True if encrypted archives (TFIT / ZIP method 22) were observed.
    #[serde(default)]
    pub encrypted_archives_detected: bool,
    /// Observed swapchain formats / color space notes.
    pub dxgi_events: Vec<String>,
    /// Observed VFS open paths / redirects.
    pub vfs_events: Vec<String>,
    /// Observed `IDStorageFactory::OpenFile` paths / redirects.
    #[serde(default)]
    pub directstorage_events: Vec<String>,
    /// Calls to file functions that FableExt does not redirect. A function that could not be
    /// watched is missing here.
    #[serde(default)]
    pub unwatched_file_calls: Vec<UnwatchedFileCalls>,
    /// Observed signature scan outcomes.
    pub signature_hits: Vec<String>,
    /// Automated Day-1 triage decision derived from the report observations.
    #[serde(default)]
    pub triage: ReconTriageDecision,
}

impl Default for ReconReport {
    fn default() -> Self {
        Self {
            schema_version: RECON_REPORT_SCHEMA_VERSION,
            recon_enabled: false,
            host_executable: None,
            modules: Vec::new(),
            pe_imports: Vec::new(),
            streamline_detected: false,
            directstorage_detected: false,
            steam_api_detected: false,
            encrypted_archives_detected: false,
            dxgi_events: Vec::new(),
            vfs_events: Vec::new(),
            directstorage_events: Vec::new(),
            unwatched_file_calls: Vec::new(),
            signature_hits: Vec::new(),
            triage: ReconTriageDecision::default(),
        }
    }
}

/// Computes a deterministic Day-1 triage recommendation from a [`ReconReport`].
#[must_use]
pub fn compute_triage(report: &ReconReport) -> ReconTriageDecision {
    let exe_imports_version = has_pe_dll(&report.pe_imports, "version.dll");
    let exe_imports_winhttp = has_pe_dll(&report.pe_imports, "winhttp.dll");
    let recommended_proxy = if !exe_imports_version && exe_imports_winhttp {
        "winhttp.dll".to_string()
    } else {
        "version.dll".to_string()
    };

    let has_dstorage_import = has_pe_dll(&report.pe_imports, "dstorage.dll")
        || has_pe_dll(&report.pe_imports, "dstoragecore.dll");
    let has_dstorage_module = report
        .modules
        .iter()
        .any(|m| module_matches(m, "dstorage.dll") || module_matches(m, "dstoragecore.dll"));
    let has_dstorage_archives = report.directstorage_events.iter().any(|ev| {
        let lower = ev.to_ascii_lowercase();
        lower.contains(".zip") || lower.contains(".minizip") || lower.contains(".slt")
    });
    let directstorage_active = report.directstorage_detected
        || has_dstorage_import
        || has_dstorage_module
        || !report.directstorage_events.is_empty()
        || has_dstorage_archives;
    let encrypted_active = report.encrypted_archives_detected;

    let recommended_vfs_strategy = if encrypted_active {
        "post_decryption_loader".to_string()
    } else if directstorage_active {
        "internal_forzatech_mount".to_string()
    } else {
        "os_create_file_w_fallback".to_string()
    };

    let streamline_active = report.streamline_detected
        || has_pe_dll(&report.pe_imports, "sl.interposer.dll")
        || report
            .modules
            .iter()
            .any(|m| module_matches(m, "sl.interposer.dll"));

    let steam_active = report.steam_api_detected
        || has_pe_dll(&report.pe_imports, "steam_api64.dll")
        || has_pe_dll(&report.pe_imports, "steam_api.dll")
        || report
            .modules
            .iter()
            .any(|m| module_matches(m, "steam_api64.dll") || module_matches(m, "steam_api.dll"));

    let mut overlay_warnings = Vec::new();
    if streamline_active {
        overlay_warnings.push(
            "NVIDIA Streamline (sl.interposer.dll) detected: capture swapchain early at CreateSwapChainForHwnd and keep DX12 safe-mode fallback (FX-E310) available."
                .to_string(),
        );
    }
    if report.dxgi_events.iter().any(|ev| is_hdr_dxgi_event(ev)) {
        overlay_warnings.push(
            "HDR10/scRGB swapchain activity observed: use matching PQ/linear ImGui PSO and release RTV backbuffers before ResizeBuffers."
                .to_string(),
        );
    }

    let mut notes = Vec::new();
    if let Some(ref exe) = report.host_executable {
        notes.push(format!(
            "Host executable '{exe}' statically imports {} DLL(s).",
            report.pe_imports.len()
        ));
    }

    if recommended_proxy == "winhttp.dll" {
        notes.push(
            "Host EXE imports winhttp.dll without version.dll; deploy fablex-proxy built with `--features proxy-winhttp` as winhttp.dll."
                .to_string(),
        );
    } else if !report.pe_imports.is_empty() && !exe_imports_version {
        notes.push(
            "Host EXE static IAT omits both version.dll and winhttp.dll; defaulting to version.dll (verify delay-loaded or transitive proxy loading)."
                .to_string(),
        );
    } else {
        notes.push(
            "Primary proxy version.dll selected to avoid collisions with Steam Overlay, ReShade, Special K, and Streamline."
                .to_string(),
        );
    }

    if steam_active {
        notes.push(
            "Steamworks (steam_api64.dll) detected: preserve steam_appid.txt / Steam restart guard under MO2 USVFS."
                .to_string(),
        );
    }

    if directstorage_active {
        notes.push(format!(
            "DirectStorage (dstorage.dll) detected ({} OpenFile event(s)): IoRing reads bypass CreateFileW on streamed containers; prefer internal ForzaTech mount or IDStorageFactory::OpenFile redirection.",
            report.directstorage_events.len()
        ));
    }

    if encrypted_active {
        notes.push(
            "Encrypted archives (TFIT / ZIP method 22) detected: raw file hooks observe ciphertext; use post-decryption loader hooks or loose internal mount overrides."
                .to_string(),
        );
    }

    let (zip_cnt, minizip_cnt, slt_cnt) = count_archive_extensions(
        report
            .directstorage_events
            .iter()
            .chain(report.vfs_events.iter()),
    );
    if zip_cnt + minizip_cnt + slt_cnt > 0 {
        notes.push(format!(
            "Archive paths observed in telemetry: zip={zip_cnt}, minizip={minizip_cnt}, slt={slt_cnt}."
        ));
    }

    notes.extend(unwatched_file_notes(&report.unwatched_file_calls));

    notes.push(format!(
        "Telemetry totals: modules={}, vfs_events={}, directstorage_events={}, dxgi_events={}, signature_hits={}.",
        report.modules.len(),
        report.vfs_events.len(),
        report.directstorage_events.len(),
        report.dxgi_events.len(),
        report.signature_hits.len()
    ));

    ReconTriageDecision {
        recommended_proxy,
        recommended_vfs_strategy,
        overlay_warnings,
        notes,
    }
}

#[derive(Debug, Default)]
struct EventBuffer {
    items: Vec<ReconEvent>,
    flushed_cursor: usize,
}

/// Thread-safe Recon Mode recorder flushing structured lines to `FableExtMods/_runtime/logs/recon.log`
/// and exporting structured `FableExtMods/_runtime/logs/recon_report.json`.
#[derive(Debug)]
pub struct ReconLogger {
    enabled: bool,
    log_path: Option<PathBuf>,
    report_json_path: Option<PathBuf>,
    report: Mutex<ReconReport>,
    events: Mutex<EventBuffer>,
    unwatched_files: UnwatchedFiles,
}

impl Default for ReconLogger {
    fn default() -> Self {
        Self::new(false, None)
    }
}

impl ReconLogger {
    /// Creates a new [`ReconLogger`] targeting `<mods_dir>/_runtime/logs/recon.log`
    /// and `<mods_dir>/_runtime/logs/recon_report.json` when `mods_dir` is set.
    #[must_use]
    pub fn new(enabled: bool, mods_dir: Option<&Path>) -> Self {
        let logs_dir = mods_dir.map(|d| d.join("_runtime").join("logs"));
        let log_path = logs_dir.as_ref().map(|d| d.join("recon.log"));
        let report_json_path = logs_dir.as_ref().map(|d| d.join("recon_report.json"));
        if enabled {
            if let Some(ref dir) = logs_dir {
                let _ = fs::create_dir_all(dir);
            }
        }
        Self {
            enabled,
            log_path,
            report_json_path,
            report: Mutex::new(ReconReport {
                recon_enabled: enabled,
                ..ReconReport::default()
            }),
            events: Mutex::new(EventBuffer::default()),
            unwatched_files: UnwatchedFiles::default(),
        }
    }

    /// Returns `true` when Recon Mode logging is enabled.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Returns the resolved `recon.log` path, if `mods_dir` was configured.
    #[must_use]
    pub fn log_path(&self) -> Option<&Path> {
        self.log_path.as_deref()
    }

    /// Returns the resolved `recon_report.json` path (`<mods_dir>/_runtime/logs/recon_report.json`),
    /// if `mods_dir` was configured.
    #[must_use]
    pub fn report_json_path(&self) -> Option<PathBuf> {
        self.report_json_path.clone()
    }

    /// Records the host executable filename (`Fable.exe`, etc.).
    pub fn record_host_executable(&self, exe_name: &str) {
        {
            let mut rep = self.report.lock().unwrap_or_else(|e| e.into_inner());
            rep.host_executable = Some(exe_name.to_string());
        }
        self.push_event("host", exe_name.to_string());
    }

    /// Records static PE32+ import entries and auto-updates Streamline, DirectStorage, and Steam flags.
    pub fn record_pe_imports(&self, imports: Vec<PeImportEntry>) {
        let dll_count = imports.len();
        let has_sl = has_pe_dll(&imports, "sl.interposer.dll");
        let has_ds =
            has_pe_dll(&imports, "dstorage.dll") || has_pe_dll(&imports, "dstoragecore.dll");
        let has_steam =
            has_pe_dll(&imports, "steam_api64.dll") || has_pe_dll(&imports, "steam_api.dll");

        let newly_sl = {
            let mut rep = self.report.lock().unwrap_or_else(|e| e.into_inner());
            let prev_sl = rep.streamline_detected;
            rep.pe_imports = imports;
            if has_sl {
                rep.streamline_detected = true;
            }
            if has_ds {
                rep.directstorage_detected = true;
            }
            if has_steam {
                rep.steam_api_detected = true;
            }
            has_sl && !prev_sl
        };

        if newly_sl {
            self.push_event(
                "streamline",
                "detected sl.interposer.dll in host PE imports".to_string(),
            );
        }
        self.push_event(
            "pe_imports",
            format!(
                "parsed {dll_count} imported DLL(s) (directstorage={has_ds}, steam={has_steam}, streamline={has_sl})"
            ),
        );
    }

    /// Records a loaded module observation.
    pub fn record_module(&self, module_name: &str) {
        let is_sl = module_matches(module_name, "sl.interposer.dll");
        let is_ds = module_matches(module_name, "dstorage.dll")
            || module_matches(module_name, "dstoragecore.dll");
        let is_steam = module_matches(module_name, "steam_api64.dll")
            || module_matches(module_name, "steam_api.dll");
        {
            let mut rep = self.report.lock().unwrap_or_else(|e| e.into_inner());
            if !rep.modules.iter().any(|m| m == module_name) {
                rep.modules.push(module_name.to_string());
            }
            if is_sl {
                rep.streamline_detected = true;
            }
            if is_ds {
                rep.directstorage_detected = true;
            }
            if is_steam {
                rep.steam_api_detected = true;
            }
        }
        if is_sl {
            self.push_event("streamline", format!("detected {module_name}"));
        }
        self.push_event("module", module_name.to_string());
    }

    /// Records a DXGI swapchain creation, format resize, or color-space transition.
    pub fn record_dxgi(&self, detail: impl Into<String>) {
        let detail = detail.into();
        {
            let mut rep = self.report.lock().unwrap_or_else(|e| e.into_inner());
            rep.dxgi_events.push(detail.clone());
        }
        self.push_event("dxgi", detail);
    }

    /// Records a VFS file open or redirect event purely in memory (zero file I/O inside
    /// `CreateFileW` / DirectStorage hooks per USVFS hook safety rules).
    pub fn record_vfs(&self, detail: impl Into<String>) {
        let detail = detail.into();
        let timestamp_ms = now_timestamp_ms();
        {
            let mut rep = self.report.lock().unwrap_or_else(|e| e.into_inner());
            if rep.vfs_events.len() < 512 {
                rep.vfs_events.push(detail.clone());
            }
        }
        let mut buf = self.events.lock().unwrap_or_else(|e| e.into_inner());
        if buf.items.len() < 2048 {
            buf.items.push(ReconEvent {
                timestamp_ms,
                category: "vfs".to_string(),
                detail,
            });
        }
    }

    /// Records a DirectStorage `IDStorageFactory::OpenFile` observation purely in memory
    /// (zero file I/O inside hook detours) and sets `directstorage_detected = true`.
    pub fn record_directstorage(&self, detail: impl Into<String>) {
        let detail = detail.into();
        let timestamp_ms = now_timestamp_ms();
        {
            let mut rep = self.report.lock().unwrap_or_else(|e| e.into_inner());
            rep.directstorage_detected = true;
            if rep.directstorage_events.len() < 512 {
                rep.directstorage_events.push(detail.clone());
            }
        }
        let mut buf = self.events.lock().unwrap_or_else(|e| e.into_inner());
        if buf.items.len() < 2048 {
            buf.items.push(ReconEvent {
                timestamp_ms,
                category: "directstorage".to_string(),
                detail,
            });
        }
    }

    /// From now on, the report lists `function`, also when the game never calls it.
    pub fn watch_file_function(&self, function: UnwatchedFunction) {
        self.unwatched_files.set_hooked(function);
    }

    /// Counts a call to a file function that FableExt does not redirect, purely in memory.
    pub fn record_unwatched_file(
        &self,
        function: UnwatchedFunction,
        path: &[u16],
        vfs: &VfsOverrideTable,
    ) {
        if !self.unwatched_files.count(function, path, vfs) {
            return;
        }
        let mut buf = self.events.lock().unwrap_or_else(|e| e.into_inner());
        if buf.items.len() < 2048 {
            buf.items.push(ReconEvent {
                timestamp_ms: now_timestamp_ms(),
                category: "unwatched_file".to_string(),
                detail: format!("{} {}", function.name(), String::from_utf16_lossy(path)),
            });
        }
    }

    /// Records observation of encrypted archives (e.g., TFIT `.slt` or ZIP method 22).
    pub fn record_encrypted_archive(&self, detail: impl Into<String>) {
        let detail = detail.into();
        {
            let mut rep = self.report.lock().unwrap_or_else(|e| e.into_inner());
            rep.encrypted_archives_detected = true;
        }
        self.push_event("encrypted_archive", detail);
    }

    /// Flushes buffered in-memory VFS and DirectStorage recon observations to `recon.log`
    /// safely outside file hooks without duplicating previously flushed entries.
    pub fn flush_vfs_events(&self) {
        if !self.enabled {
            return;
        }
        let Some(ref p) = self.log_path else {
            return;
        };
        let snapshot: Vec<ReconEvent> = {
            let mut buf = self.events.lock().unwrap_or_else(|e| e.into_inner());
            let start = buf.flushed_cursor.min(buf.items.len());
            let drained = buf.items[start..]
                .iter()
                .filter(|e| {
                    matches!(
                        e.category.as_str(),
                        "vfs" | "directstorage" | "unwatched_file"
                    )
                })
                .cloned()
                .collect();
            buf.flushed_cursor = buf.items.len();
            drained
        };
        if snapshot.is_empty() {
            return;
        }
        if let Some(parent) = p.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(p) {
            for ev in snapshot {
                let _ = writeln!(f, "[{}] [{}] {}", ev.timestamp_ms, ev.category, ev.detail);
            }
        }
    }

    /// Records a signature scan attempt/result.
    pub fn record_signature(&self, detail: impl Into<String>) {
        let detail = detail.into();
        {
            let mut rep = self.report.lock().unwrap_or_else(|e| e.into_inner());
            rep.signature_hits.push(detail.clone());
        }
        self.push_event("signature", detail);
    }

    /// Returns a cloned snapshot of the current [`ReconReport`] with up-to-date [`ReconTriageDecision`].
    #[must_use]
    pub fn snapshot_report(&self) -> ReconReport {
        let mut rep = self
            .report
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        rep.unwatched_file_calls = self.unwatched_files.report();
        rep.triage = compute_triage(&rep);
        rep
    }

    /// Flushes buffered `vfs` + `directstorage` events to `recon.log` and writes pretty JSON to
    /// `<mods_dir>/_runtime/logs/recon_report.json` when Recon Mode is enabled and `mods_dir` is set.
    pub fn write_report_json(&self) -> std::io::Result<Option<PathBuf>> {
        if !self.enabled {
            return Ok(None);
        }
        let Some(ref path) = self.report_json_path else {
            return Ok(None);
        };

        self.flush_vfs_events();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }

        let report = self.snapshot_report();
        let mut json = serde_json::to_string_pretty(&report)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        json.push('\n');

        let tmp_path = path.with_extension("json.tmp");
        fs::write(&tmp_path, json.as_bytes())?;
        if fs::rename(&tmp_path, path).is_err() {
            let _ = fs::remove_file(&tmp_path);
            fs::write(path, json.as_bytes())?;
        }
        Ok(Some(path.clone()))
    }

    /// Returns all captured [`ReconEvent`] items in chronological order.
    #[must_use]
    pub fn events(&self) -> Vec<ReconEvent> {
        self.events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .items
            .clone()
    }

    fn push_event(&self, category: &str, detail: String) {
        let timestamp_ms = now_timestamp_ms();
        let ev = ReconEvent {
            timestamp_ms,
            category: category.to_string(),
            detail: detail.clone(),
        };
        {
            let mut buf = self.events.lock().unwrap_or_else(|e| e.into_inner());
            if buf.items.len() < 2048 {
                buf.items.push(ev);
            }
        }
        if !self.enabled {
            return;
        }
        if let Some(ref p) = self.log_path {
            if let Some(parent) = p.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(p) {
                let _ = writeln!(f, "[{timestamp_ms}] [{category}] {detail}");
            }
        }
    }
}

fn unwatched_file_notes(all: &[UnwatchedFileCalls]) -> impl Iterator<Item = String> + '_ {
    all.iter().filter(|c| c.in_game_folder > 0).map(|c| {
        let effect = if c.function == "CreateFile2" {
            "opens the game's own file, not the mod's"
        } else {
            "sees the game's own file, so a larger file from a mod may be cut short"
        };
        format!(
            "{} is not redirected: {} of {} calls were for a path in the game folder, {} for a file that a loaded mod replaces. Such a call {effect}. If unwatched_file_calls lists game assets, FableExt needs a redirect for it.",
            c.function, c.in_game_folder, c.calls, c.replaced_by_mod
        )
    })
}

fn now_timestamp_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn has_pe_dll(imports: &[PeImportEntry], dll: &str) -> bool {
    imports
        .iter()
        .any(|entry| entry.dll.eq_ignore_ascii_case(dll))
}

fn module_matches(module_name: &str, target_dll: &str) -> bool {
    module_name
        .to_ascii_lowercase()
        .contains(&target_dll.to_ascii_lowercase())
}

/// A 10-bit backbuffer (`format=24`) alone does not count: games use it for SDR too.
fn is_hdr_dxgi_event(ev: &str) -> bool {
    let lower = ev.to_ascii_lowercase();
    if lower.contains("hdr10") || lower.contains("scrgb") || lower.contains("r16g16b16a16") {
        return true;
    }
    lower
        .split_whitespace()
        .any(|tok| matches!(tok, "format=10" | "colorspace=1" | "colorspace=12"))
}

fn count_archive_extensions<'a>(events: impl Iterator<Item = &'a String>) -> (usize, usize, usize) {
    let mut zip = 0usize;
    let mut minizip = 0usize;
    let mut slt = 0usize;
    for ev in events {
        let lower = ev.to_ascii_lowercase();
        if lower.contains(".minizip") {
            minizip += 1;
        } else if lower.contains(".zip") {
            zip += 1;
        }
        if lower.contains(".slt") {
            slt += 1;
        }
    }
    (zip, minizip, slt)
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    fn imp(dll: &str) -> PeImportEntry {
        PeImportEntry {
            dll: dll.to_string(),
            functions: vec!["Stub".to_string()],
        }
    }

    #[test]
    fn triage_decision_matrix_selects_expected_strategies_and_warnings() {
        // 1. Plain fallback: neither DirectStorage nor encrypted archives
        let plain = ReconReport {
            host_executable: Some("PlainGame.exe".to_string()),
            pe_imports: vec![imp("version.dll"), imp("d3d12.dll")],
            ..ReconReport::default()
        };
        let t_plain = compute_triage(&plain);
        assert_eq!(t_plain.recommended_proxy, "version.dll");
        assert_eq!(
            t_plain.recommended_vfs_strategy,
            "os_create_file_w_fallback"
        );
        assert!(t_plain.overlay_warnings.is_empty());

        // 2. DirectStorage detected + winhttp fallback + Streamline + HDR10
        let ds = ReconReport {
            host_executable: Some("Fable.exe".to_string()),
            pe_imports: vec![
                imp("winhttp.dll"),
                imp("dstorage.dll"),
                imp("sl.interposer.dll"),
                imp("steam_api64.dll"),
            ],
            directstorage_detected: true,
            streamline_detected: true,
            steam_api_detected: true,
            dxgi_events: vec!["ResizeBuffers completed format=24 mode=Hdr10".to_string()],
            directstorage_events: vec!["IDStorageFactory::OpenFile Media\\data.minizip".to_string()],
            ..ReconReport::default()
        };
        let t_ds = compute_triage(&ds);
        assert_eq!(t_ds.recommended_proxy, "winhttp.dll");
        assert_eq!(t_ds.recommended_vfs_strategy, "internal_forzatech_mount");
        assert_eq!(t_ds.overlay_warnings.len(), 2);
        assert!(t_ds
            .overlay_warnings
            .iter()
            .any(|w| w.contains("sl.interposer.dll")));
        assert!(t_ds
            .overlay_warnings
            .iter()
            .any(|w| w.contains("HDR10/scRGB")));
        assert!(t_ds.notes.iter().any(|n| n.contains("steam_api64.dll")));
        assert!(t_ds.notes.iter().any(|n| n.contains("minizip=1")));

        // 10-bit SDR, as Unreal games present it, is not HDR.
        assert!(!is_hdr_dxgi_event(
            "CreateSwapChainForHwnd format=24 mode=Sdr8 size=2560x1440"
        ));
        assert!(is_hdr_dxgi_event(
            "SetColorSpace1 sc=0x1 hwnd=0x1 colorspace=12"
        ));

        // 3. TFIT / method-22 encrypted archives -> post_decryption_loader
        let enc = ReconReport {
            host_executable: Some("Fable.exe".to_string()),
            pe_imports: vec![imp("version.dll"), imp("dstorage.dll")],
            directstorage_detected: true,
            encrypted_archives_detected: true,
            ..ReconReport::default()
        };
        let t_enc = compute_triage(&enc);
        assert_eq!(t_enc.recommended_proxy, "version.dll");
        assert_eq!(t_enc.recommended_vfs_strategy, "post_decryption_loader");
    }

    #[test]
    fn recon_report_json_round_trip_and_flushes_without_duplicates() {
        let tmp = tempdir().unwrap();
        let recon = ReconLogger::new(true, Some(tmp.path()));
        recon.record_host_executable("Fable.exe");
        recon.record_pe_imports(vec![
            imp("version.dll"),
            imp("dstorage.dll"),
            imp("steam_api64.dll"),
        ]);
        recon.record_vfs(r"CreateFileW open C:\Games\Fable\Media\data.slt");
        recon
            .record_directstorage(r"IDStorageFactory::OpenFile C:\Games\Fable\Media\world.minizip");
        recon.record_dxgi("SetColorSpace1 colorspace=12");

        let json_path = recon
            .write_report_json()
            .unwrap()
            .expect("recon_report.json written when enabled");
        assert_eq!(
            json_path,
            tmp.path().join("_runtime/logs/recon_report.json")
        );

        let raw_json = fs::read_to_string(&json_path).unwrap();
        let decoded: ReconReport = serde_json::from_str(&raw_json).unwrap();
        assert_eq!(decoded.schema_version, 1);
        assert!(decoded.recon_enabled);
        assert_eq!(decoded.host_executable.as_deref(), Some("Fable.exe"));
        assert!(decoded.directstorage_detected);
        assert!(decoded.steam_api_detected);
        assert_eq!(decoded.triage.recommended_proxy, "version.dll");
        assert_eq!(
            decoded.triage.recommended_vfs_strategy,
            "internal_forzatech_mount"
        );
        assert_eq!(decoded.directstorage_events.len(), 1);
        assert_eq!(decoded.vfs_events.len(), 1);

        // Calling write_report_json again should not duplicate already-flushed VFS/DirectStorage lines in recon.log
        let _ = recon.write_report_json().unwrap();
        let log_raw = fs::read_to_string(recon.log_path().unwrap()).unwrap();
        assert_eq!(log_raw.matches("IDStorageFactory::OpenFile").count(), 1);
        assert_eq!(log_raw.matches("CreateFileW open").count(), 1);
    }

    #[test]
    fn recon_report_deserializes_legacy_json_using_serde_defaults() {
        let legacy = r#"{
            "recon_enabled": true,
            "modules": ["d3d12.dll"],
            "streamline_detected": false,
            "dxgi_events": [],
            "vfs_events": [],
            "signature_hits": []
        }"#;
        let parsed: ReconReport = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.schema_version, 1);
        assert!(parsed.host_executable.is_none());
        assert!(parsed.pe_imports.is_empty());
        assert!(!parsed.directstorage_detected);
        assert!(!parsed.steam_api_detected);
        assert!(!parsed.encrypted_archives_detected);
        assert!(parsed.directstorage_events.is_empty());
    }
}
