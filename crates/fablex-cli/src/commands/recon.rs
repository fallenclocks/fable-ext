//! `fablex recon` — analyzes Day-1 Recon Mode telemetry (`recon_report.json`, `recon.log`,
//! or a `FableExtMods/` / logs directory) and performs offline PE32+ binary Day-1 triage.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::cli::ReconArgs;

/// Current `recon_report.json` schema version (matches `forzatech-bridge`).
pub const RECON_REPORT_SCHEMA_VERSION: u32 = 1;

const IMAGE_DOS_SIGNATURE: u16 = 0x5A4D;
const IMAGE_NT_SIGNATURE: u32 = 0x0000_4550;
const IMAGE_NT_OPTIONAL_HDR32_MAGIC: u16 = 0x010B;
const IMAGE_NT_OPTIONAL_HDR64_MAGIC: u16 = 0x020B;
const IMAGE_ORDINAL_FLAG32: u32 = 0x8000_0000;
const IMAGE_ORDINAL_FLAG64: u64 = 0x8000_0000_0000_0000;

const MAX_PE_HEADER_OFFSET: usize = 0x0100_0000;
const MAX_SECTIONS: usize = 1024;
const MAX_IMPORT_DESCRIPTORS: usize = 2048;
const MAX_THUNKS_PER_DLL: usize = 16_384;
const MAX_SYMBOL_NAME_LEN: usize = 1024;

const fn default_schema_version() -> u32 {
    RECON_REPORT_SCHEMA_VERSION
}

/// Source format detected by `fablex recon`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconSourceMode {
    /// Structured JSON report (`recon_report.json`).
    ReconReportJson,
    /// Offline static PE32+ import analysis (`.exe` / `.dll`).
    Pe64Offline,
    /// Text fallback log (`recon.log`).
    ReconLog,
}

impl ReconSourceMode {
    /// Returns the canonical mode identifier string (`recon_report.json`, `pe64_offline`, or `recon_log`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReconReportJson => "recon_report.json",
            Self::Pe64Offline => "pe64_offline",
            Self::ReconLog => "recon_log",
        }
    }
}

/// Single imported DLL entry extracted from a PE32+ Import Directory (`DataDirectory[1]`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeImportEntry {
    /// Imported module filename (e.g., `"dstorage.dll"`, `"version.dll"`).
    pub dll: String,
    /// Imported symbol names (or `"#<ordinal>"` for ordinal imports).
    pub functions: Vec<String>,
}

/// Parsed PE/PE32+ import table metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeImportTable {
    /// `true` when Optional Header magic is PE32+ (`0x20B`); `false` for PE32 (`0x10B`).
    pub is_pe64: bool,
    /// COFF `Machine` identifier (e.g., `0x8664` for AMD64 / x86-64).
    pub machine: u16,
    /// Imported DLL entries in descriptor order.
    pub imports: Vec<PeImportEntry>,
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

/// The calls to one file function that FableExt does not redirect.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnwatchedFileCalls {
    /// The name that Windows gives the function.
    pub function: String,
    /// All calls, except those for files in `FableExtMods`.
    pub calls: u64,
    /// Calls for a path in the game folder, where mods can replace files.
    pub in_game_folder: u64,
    /// Calls for a file that a loaded mod replaces. The game saw its own file instead.
    pub replaced_by_mod: u64,
    /// The first different paths in the game folder.
    pub first_paths: Vec<UnwatchedPath>,
}

/// A path in the game folder that an unwatched function was called with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnwatchedPath {
    /// The path as the game gave it.
    pub path: String,
    /// Whether a loaded mod replaced this file in one of the calls.
    pub replaced_by_mod: bool,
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
    /// True if NVIDIA Streamline (`sl.interposer.dll`) was detected in process memory or imports,
    /// or lies beside the EXE.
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

/// Executes `fablex recon <input> [--json]`.
pub fn execute(args: &ReconArgs) -> Result<(), String> {
    if args.assets {
        let s = crate::commands::survey::survey(&args.input, args.modelbin_samples)?;
        let md = crate::commands::survey::to_markdown(&s);
        if let Some(path) = &args.report_md {
            std::fs::write(path, &md)
                .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
        }
        if args.json {
            let out = serde_json::to_string_pretty(&s)
                .map_err(|e| format!("failed to serialize the survey: {e}"))?;
            println!("{out}");
        } else {
            println!("{md}");
        }
        return Ok(());
    }
    let (resolved_path, mode, report) = load_recon_report(&args.input)?;

    if args.json {
        let out = serde_json::to_string_pretty(&report)
            .map_err(|e| format!("failed to serialize recon report JSON: {e}"))?;
        println!("{out}");
    } else {
        print_recon_human(&resolved_path, mode, &report);
    }

    Ok(())
}

/// Resolves an input file or directory and produces a [`ReconReport`] with computed triage.
pub fn load_recon_report(input: &Path) -> Result<(PathBuf, ReconSourceMode, ReconReport), String> {
    if !input.exists() {
        return Err(format!("recon input '{}' does not exist", input.display()));
    }

    let resolved_path = if input.is_dir() {
        resolve_recon_in_dir(input)?
    } else if input.is_file() {
        input.to_path_buf()
    } else {
        return Err(format!(
            "recon input '{}' is neither a regular file nor a directory",
            input.display()
        ));
    };

    let bytes = fs::read(&resolved_path)
        .map_err(|e| format!("failed to read '{}': {e}", resolved_path.display()))?;
    if bytes.is_empty() {
        return Err(format!(
            "recon input '{}' is empty",
            resolved_path.display()
        ));
    }

    let ext = resolved_path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);

    let starts_with_json_brace = bytes
        .iter()
        .copied()
        .find(|b| !b.is_ascii_whitespace())
        .is_some_and(|b| b == b'{');

    if ext.as_deref() == Some("json") || starts_with_json_brace {
        let mut report: ReconReport = serde_json::from_slice(&bytes).map_err(|e| {
            format!(
                "failed to parse recon JSON '{}': {e}",
                resolved_path.display()
            )
        })?;
        if report.schema_version != RECON_REPORT_SCHEMA_VERSION {
            return Err(format!(
                "unsupported recon_report.json schema_version {} in '{}' (expected {})",
                report.schema_version,
                resolved_path.display(),
                RECON_REPORT_SCHEMA_VERSION
            ));
        }
        if report.triage.recommended_proxy.is_empty()
            || report.triage.recommended_vfs_strategy.is_empty()
        {
            report.triage = compute_triage(&report);
        }
        return Ok((resolved_path, ReconSourceMode::ReconReportJson, report));
    }

    let looks_like_mz = bytes.len() >= 2 && bytes[0] == b'M' && bytes[1] == b'Z';
    let is_pe_ext = matches!(ext.as_deref(), Some("exe" | "dll"));
    if is_pe_ext || looks_like_mz {
        let table = parse_pe64_imports_from_file_bytes(&bytes).ok_or_else(|| {
            format!(
                "failed to parse PE32+ static imports from '{}': invalid or truncated PE binary",
                resolved_path.display()
            )
        })?;

        let host_executable = resolved_path
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_owned);
        // A game can load Streamline while it runs, so the import table alone does not tell.
        let streamline_detected = has_pe_dll(&table.imports, "sl.interposer.dll")
            || resolved_path.with_file_name("sl.interposer.dll").is_file();
        let directstorage_detected = has_pe_dll(&table.imports, "dstorage.dll")
            || has_pe_dll(&table.imports, "dstoragecore.dll");
        let steam_api_detected = has_pe_dll(&table.imports, "steam_api64.dll")
            || has_pe_dll(&table.imports, "steam_api.dll");

        let mut report = ReconReport {
            schema_version: RECON_REPORT_SCHEMA_VERSION,
            recon_enabled: false,
            host_executable,
            pe_imports: table.imports,
            streamline_detected,
            directstorage_detected,
            steam_api_detected,
            ..ReconReport::default()
        };
        report.triage = compute_triage(&report);
        if !table.is_pe64 {
            report.triage.notes.push(
                "Input binary is 32-bit PE32 (0x10B); Fable targets Windows x64 PE32+ (0x20B)."
                    .to_string(),
            );
        }
        return Ok((resolved_path, ReconSourceMode::Pe64Offline, report));
    }

    let text = std::str::from_utf8(&bytes).map_err(|_| {
        format!(
            "unrecognized binary input '{}': expected recon_report.json, Windows PE executable/DLL, or UTF-8 recon.log",
            resolved_path.display()
        )
    })?;
    let report = parse_recon_log_text(text).ok_or_else(|| {
        format!(
            "unrecognized or empty recon input '{}': expected recon_report.json, Windows PE executable/DLL, or '[timestamp] [category] detail' recon.log lines",
            resolved_path.display()
        )
    })?;

    Ok((resolved_path, ReconSourceMode::ReconLog, report))
}

fn resolve_recon_in_dir(dir: &Path) -> Result<PathBuf, String> {
    let candidates = [
        dir.join("_runtime").join("logs").join("recon_report.json"),
        dir.join("recon_report.json"),
        dir.join("_runtime").join("logs").join("recon.log"),
        dir.join("recon.log"),
    ];
    for candidate in &candidates {
        if candidate.is_file() {
            return Ok(candidate.clone());
        }
    }
    Err(format!(
        "no recon_report.json or recon.log found under '{}' (checked _runtime/logs/recon_report.json, recon_report.json, _runtime/logs/recon.log, recon.log)",
        dir.display()
    ))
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

fn parse_recon_log_text(text: &str) -> Option<ReconReport> {
    let mut report = ReconReport {
        recon_enabled: true,
        ..ReconReport::default()
    };
    let mut matched_lines = 0usize;

    for raw_line in text.lines() {
        let Some((_ts, category, detail)) = parse_recon_log_line(raw_line) else {
            continue;
        };
        matched_lines += 1;
        match category {
            "host" => {
                if !detail.is_empty() {
                    report.host_executable = Some(detail.to_string());
                }
            }
            "pe_imports" => {
                if detail.contains("directstorage=true") {
                    report.directstorage_detected = true;
                }
                if detail.contains("steam=true") {
                    report.steam_api_detected = true;
                }
                if detail.contains("streamline=true") {
                    report.streamline_detected = true;
                }
            }
            "module" => {
                if !detail.is_empty() && !report.modules.iter().any(|m| m == detail) {
                    report.modules.push(detail.to_string());
                }
                if module_matches(detail, "sl.interposer.dll") {
                    report.streamline_detected = true;
                }
                if module_matches(detail, "dstorage.dll")
                    || module_matches(detail, "dstoragecore.dll")
                {
                    report.directstorage_detected = true;
                }
                if module_matches(detail, "steam_api64.dll")
                    || module_matches(detail, "steam_api.dll")
                {
                    report.steam_api_detected = true;
                }
            }
            "streamline" => {
                report.streamline_detected = true;
            }
            "dxgi" => {
                if !detail.is_empty() {
                    report.dxgi_events.push(detail.to_string());
                }
            }
            "vfs" => {
                if !detail.is_empty() && report.vfs_events.len() < 512 {
                    report.vfs_events.push(detail.to_string());
                }
            }
            "directstorage" => {
                report.directstorage_detected = true;
                if !detail.is_empty() && report.directstorage_events.len() < 512 {
                    report.directstorage_events.push(detail.to_string());
                }
            }
            "unwatched_file" => add_unwatched_path(&mut report, detail),
            "encrypted_archive" => {
                report.encrypted_archives_detected = true;
            }
            "signature" if !detail.is_empty() => {
                report.signature_hits.push(detail.to_string());
            }
            _ => {}
        }
    }

    if matched_lines == 0 {
        return None;
    }

    report.triage = compute_triage(&report);
    Some(report)
}

/// Counts a path from `recon.log`, which has only the first call for each of the first paths.
fn add_unwatched_path(report: &mut ReconReport, detail: &str) {
    let Some((function, path)) = detail.split_once(' ') else {
        return;
    };
    let all = &mut report.unwatched_file_calls;
    let known = all.iter().position(|c| c.function == function);
    let index = known.unwrap_or_else(|| {
        all.push(UnwatchedFileCalls {
            function: function.to_owned(),
            ..UnwatchedFileCalls::default()
        });
        all.len() - 1
    });
    let entry = &mut all[index];
    entry.calls += 1;
    entry.in_game_folder += 1;
    entry.first_paths.push(UnwatchedPath {
        path: path.to_owned(),
        replaced_by_mod: false,
    });
}

fn parse_recon_log_line(line: &str) -> Option<(u64, &str, &str)> {
    let trimmed = line.trim();
    let rest = trimmed.strip_prefix('[')?;
    let ts_end = rest.find(']')?;
    let ts: u64 = rest[..ts_end].trim().parse().ok()?;
    let after_ts = rest[ts_end + 1..].trim_start();
    let cat_rest = after_ts.strip_prefix('[')?;
    let cat_end = cat_rest.find(']')?;
    let category = cat_rest[..cat_end].trim();
    if category.is_empty() {
        return None;
    }
    let detail = cat_rest[cat_end + 1..].trim();
    Some((ts, category, detail))
}

fn print_recon_human(source_path: &Path, mode: ReconSourceMode, report: &ReconReport) {
    println!("Source: {} (mode={})", source_path.display(), mode.as_str());
    println!(
        "Host Executable: {}",
        report.host_executable.as_deref().unwrap_or("<unknown>")
    );
    println!(
        "Detected Subsystems: Streamline={} | DirectStorage={} | Steam API={} | Encrypted Archives={}",
        report.streamline_detected,
        report.directstorage_detected,
        report.steam_api_detected,
        report.encrypted_archives_detected
    );
    println!();
    println!("Day-1 Triage Recommendation:");
    println!("  Recommended Proxy: {}", report.triage.recommended_proxy);
    println!(
        "  Recommended VFS Strategy: {}",
        report.triage.recommended_vfs_strategy
    );
    if report.triage.overlay_warnings.is_empty() {
        println!("  Overlay Warnings: (none)");
    } else {
        println!(
            "  Overlay Warnings ({}):",
            report.triage.overlay_warnings.len()
        );
        for warn in &report.triage.overlay_warnings {
            println!("    - {warn}");
        }
    }
    if report.triage.notes.is_empty() {
        println!("  Notes: (none)");
    } else {
        println!("  Notes ({}):", report.triage.notes.len());
        for note in &report.triage.notes {
            println!("    - {note}");
        }
    }
    println!();
    println!(
        "Observation Counts: pe_imports={} | modules={} | dxgi_events={} | vfs_events={} | directstorage_events={} | signature_hits={}",
        report.pe_imports.len(),
        report.modules.len(),
        report.dxgi_events.len(),
        report.vfs_events.len(),
        report.directstorage_events.len(),
        report.signature_hits.len()
    );
    for calls in &report.unwatched_file_calls {
        println!(
            "Not redirected: {} calls={} in_game_folder={} replaced_by_mod={}",
            calls.function, calls.calls, calls.in_game_folder, calls.replaced_by_mod
        );
        for first in &calls.first_paths {
            let mark = if first.replaced_by_mod {
                " (a loaded mod replaces it)"
            } else {
                ""
            };
            println!("    - {}{mark}", first.path);
        }
    }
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

fn is_hdr_dxgi_event(ev: &str) -> bool {
    let lower = ev.to_ascii_lowercase();
    if lower.contains("hdr10")
        || lower.contains("scrgb")
        || lower.contains("r10g10b10a2")
        || lower.contains("r16g16b16a16")
    {
        return true;
    }
    lower.split_whitespace().any(|tok| {
        matches!(
            tok,
            "format=10" | "format=24" | "colorspace=1" | "colorspace=12"
        )
    })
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

#[derive(Debug, Clone, Copy)]
struct PeSection {
    virtual_size: u32,
    virtual_address: u32,
    size_of_raw_data: u32,
    pointer_to_raw_data: u32,
}

#[derive(Debug)]
struct PeFileView<'a> {
    bytes: &'a [u8],
    sections: Vec<PeSection>,
}

impl<'a> PeFileView<'a> {
    fn rva_to_slice(&self, rva: u32, min_len: usize) -> Option<&'a [u8]> {
        for sec in &self.sections {
            if sec.size_of_raw_data == 0 || rva < sec.virtual_address {
                continue;
            }
            let delta = rva - sec.virtual_address;
            let virtual_span = if sec.virtual_size == 0 {
                sec.size_of_raw_data
            } else {
                sec.virtual_size.max(sec.size_of_raw_data)
            };
            if delta >= virtual_span || delta >= sec.size_of_raw_data {
                continue;
            }
            let raw_start = sec.pointer_to_raw_data as usize;
            let file_off = raw_start.checked_add(delta as usize)?;
            let sec_end = raw_start
                .checked_add(sec.size_of_raw_data as usize)?
                .min(self.bytes.len());
            if file_off.checked_add(min_len)? <= sec_end {
                return self.bytes.get(file_off..sec_end);
            }
        }
        None
    }

    fn read_u32_at_rva(&self, rva: u32) -> Option<u32> {
        let slice = self.rva_to_slice(rva, 4)?;
        read_u32(slice, 0)
    }

    fn read_u64_at_rva(&self, rva: u32) -> Option<u64> {
        let slice = self.rva_to_slice(rva, 8)?;
        read_u64(slice, 0)
    }

    fn read_cstr_at_rva(&self, rva: u32, max_len: usize) -> Option<String> {
        let slice = self.rva_to_slice(rva, 1)?;
        let limit = slice.len().min(max_len);
        let nul_pos = slice[..limit].iter().position(|&b| b == 0)?;
        let raw = &slice[..nul_pos];
        if raw.iter().any(|&b| b < 0x20 || b == 0x7F) {
            return None;
        }
        Some(String::from_utf8_lossy(raw).into_owned())
    }
}

struct ParsedHeaders {
    is_pe64: bool,
    machine: u16,
    num_sections: usize,
    import_rva: u32,
    sec_table_off: usize,
}

fn parse_headers(data: &[u8]) -> Option<ParsedHeaders> {
    if data.len() < 0x40 {
        return None;
    }
    if read_u16(data, 0)? != IMAGE_DOS_SIGNATURE {
        return None;
    }
    let e_lfanew = read_u32(data, 0x3C)? as usize;
    if !(0x40..=MAX_PE_HEADER_OFFSET).contains(&e_lfanew) {
        return None;
    }
    if e_lfanew.checked_add(24)? > data.len() {
        return None;
    }
    if read_u32(data, e_lfanew)? != IMAGE_NT_SIGNATURE {
        return None;
    }

    let coff_off = e_lfanew.checked_add(4)?;
    let machine = read_u16(data, coff_off)?;
    let num_sections = read_u16(data, coff_off.checked_add(2)?)? as usize;
    let opt_size = read_u16(data, coff_off.checked_add(16)?)? as usize;

    if num_sections > MAX_SECTIONS {
        return None;
    }

    let opt_off = coff_off.checked_add(20)?;
    let sec_table_off = opt_off.checked_add(opt_size)?;
    if sec_table_off > data.len() {
        return None;
    }

    let sec_table_bytes = num_sections.checked_mul(40)?;
    if sec_table_off.checked_add(sec_table_bytes)? > data.len() {
        return None;
    }

    let magic = read_u16(data, opt_off)?;
    let (is_pe64, import_rva) = match magic {
        IMAGE_NT_OPTIONAL_HDR64_MAGIC => {
            if opt_size < 112 {
                return None;
            }
            let num_dirs = read_u32(data, opt_off + 108)? as usize;
            let import_rva = if opt_size >= 128 && (num_dirs == 0 || num_dirs >= 2) {
                read_u32(data, opt_off + 120)?
            } else {
                0
            };
            (true, import_rva)
        }
        IMAGE_NT_OPTIONAL_HDR32_MAGIC => {
            if opt_size < 96 {
                return None;
            }
            let num_dirs = read_u32(data, opt_off + 92)? as usize;
            let import_rva = if opt_size >= 112 && (num_dirs == 0 || num_dirs >= 2) {
                read_u32(data, opt_off + 104)?
            } else {
                0
            };
            (false, import_rva)
        }
        _ => return None,
    };

    Some(ParsedHeaders {
        is_pe64,
        machine,
        num_sections,
        import_rva,
        sec_table_off,
    })
}

/// Parses PE32+ static imports from raw on-disk executable/DLL bytes by mapping RVAs through PE
/// section headers (`[VirtualAddress, PointerToRawData, SizeOfRawData]`).
///
/// Returns `None` on truncated, malformed, or non-PE inputs without panicking.
#[must_use]
pub fn parse_pe64_imports_from_file_bytes(data: &[u8]) -> Option<PeImportTable> {
    let hdr = parse_headers(data)?;

    if hdr.import_rva == 0 {
        return Some(PeImportTable {
            is_pe64: hdr.is_pe64,
            machine: hdr.machine,
            imports: Vec::new(),
        });
    }

    let mut sections = Vec::with_capacity(hdr.num_sections);
    for idx in 0..hdr.num_sections {
        let off = hdr.sec_table_off + idx * 40;
        let virtual_size = read_u32(data, off + 8)?;
        let virtual_address = read_u32(data, off + 12)?;
        let size_of_raw_data = read_u32(data, off + 16)?;
        let pointer_to_raw_data = read_u32(data, off + 20)?;
        sections.push(PeSection {
            virtual_size,
            virtual_address,
            size_of_raw_data,
            pointer_to_raw_data,
        });
    }
    let view = PeFileView {
        bytes: data,
        sections,
    };

    let mut imports = Vec::new();
    for desc_idx in 0..MAX_IMPORT_DESCRIPTORS {
        let desc_offset = u32::try_from(desc_idx.checked_mul(20)?).ok()?;
        let desc_rva = hdr.import_rva.checked_add(desc_offset)?;
        let desc = view.rva_to_slice(desc_rva, 20)?;

        let orig_first_thunk = read_u32(desc, 0)?;
        let name_rva = read_u32(desc, 12)?;
        let first_thunk = read_u32(desc, 16)?;

        if orig_first_thunk == 0 && name_rva == 0 && first_thunk == 0 {
            break;
        }
        if name_rva == 0 {
            return None;
        }

        let dll = view.read_cstr_at_rva(name_rva, MAX_SYMBOL_NAME_LEN)?;
        if dll.is_empty() {
            return None;
        }

        let thunk_base_rva = if orig_first_thunk != 0 {
            orig_first_thunk
        } else {
            first_thunk
        };

        let mut functions = Vec::new();
        if thunk_base_rva != 0 {
            for thunk_idx in 0..MAX_THUNKS_PER_DLL {
                if hdr.is_pe64 {
                    let entry_off = u32::try_from(thunk_idx.checked_mul(8)?).ok()?;
                    let entry_rva = thunk_base_rva.checked_add(entry_off)?;
                    let thunk = view.read_u64_at_rva(entry_rva)?;
                    if thunk == 0 {
                        break;
                    }
                    if (thunk & IMAGE_ORDINAL_FLAG64) != 0 {
                        functions.push(format!("#{}", thunk & 0xFFFF));
                    } else {
                        if thunk > u64::from(u32::MAX) {
                            return None;
                        }
                        let hint_name_rva = (thunk as u32) & 0x7FFF_FFFF;
                        let name_ptr_rva = hint_name_rva.checked_add(2)?;
                        let sym = view.read_cstr_at_rva(name_ptr_rva, MAX_SYMBOL_NAME_LEN)?;
                        if sym.is_empty() {
                            return None;
                        }
                        functions.push(sym);
                    }
                } else {
                    let entry_off = u32::try_from(thunk_idx.checked_mul(4)?).ok()?;
                    let entry_rva = thunk_base_rva.checked_add(entry_off)?;
                    let thunk = view.read_u32_at_rva(entry_rva)?;
                    if thunk == 0 {
                        break;
                    }
                    if (thunk & IMAGE_ORDINAL_FLAG32) != 0 {
                        functions.push(format!("#{}", thunk & 0xFFFF));
                    } else {
                        let hint_name_rva = thunk & 0x7FFF_FFFF;
                        let name_ptr_rva = hint_name_rva.checked_add(2)?;
                        let sym = view.read_cstr_at_rva(name_ptr_rva, MAX_SYMBOL_NAME_LEN)?;
                        if sym.is_empty() {
                            return None;
                        }
                        functions.push(sym);
                    }
                }
            }
        }

        imports.push(PeImportEntry { dll, functions });
    }

    Some(PeImportTable {
        is_pe64: hdr.is_pe64,
        machine: hdr.machine,
        imports,
    })
}

fn read_u16(data: &[u8], offset: usize) -> Option<u16> {
    let end = offset.checked_add(2)?;
    let bytes: [u8; 2] = data.get(offset..end)?.try_into().ok()?;
    Some(u16::from_le_bytes(bytes))
}

fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let bytes: [u8; 4] = data.get(offset..end)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn read_u64(data: &[u8], offset: usize) -> Option<u64> {
    let end = offset.checked_add(8)?;
    let bytes: [u8; 8] = data.get(offset..end)?.try_into().ok()?;
    Some(u64::from_le_bytes(bytes))
}
