//! Player and external mod-manager headless commands:
//! - `fablex install`
//! - `fablex uninstall`
//! - `fablex update`
//! - `fablex mods <list|enable|disable|order>`
//!
//! All subcommands compile in both the slim player CLI (`--no-default-features`) and the full
//! developer CLI, never make network requests, and expose stable `--json` envelopes so
//! independent mod managers can drive FableExt reliably without re-implementing format or
//! load-order rules.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use fablex_addrlib::installed::select_installed_table;
use fablex_scene::{
    check_mods_dir, LoadOrderEntry, LoadOrderFile, LoadOrderGenerator, ModManifest, ModTrustLevel,
    SceneCheckOptions, LOAD_ORDER_SCHEMA_VERSION,
};
use fablex_sdk::{validate_mod_id, CONFIG_UI_FILE_NAME};
use semver::Version;
use serde::{Deserialize, Serialize};
use zip::ZipArchive;

use crate::cli::{InstallArgs, ModsArgs, ModsCommand, UninstallArgs, UpdateArgs};
use crate::commands::bisect::{
    load_disabled_mods, resolve_mods_dir, save_disabled_mods, write_atomic,
};
use crate::commands::check::collect_files_sorted;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Filename of the canonical load-order IPC snapshot under `FableExtMods/`.
const LOAD_ORDER_FILE_NAME: &str = "fablex_load_order.json";
/// Maximum uncompressed bytes extracted from a single file inside a mod ZIP (`512 MiB`).
const MAX_INSTALL_FILE_BYTES: u64 = 512 * 1024 * 1024;
/// Maximum total files extracted from a single mod archive.
const MAX_INSTALL_FILE_COUNT: usize = 32_768;

fn utc_rfc3339_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
    let sec = rem % 60;
    // Howard Hinnant civil-from-days algorithm (exact proleptic Gregorian calendar).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}Z")
}

fn is_reserved_entry_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with('_')
        || lower.starts_with('.')
        || lower == "licenses"
        || lower == "fallback-winhttp"
        || lower == "fomod"
        || lower == "version.dll"
        || lower == "winhttp.dll"
}

fn is_windows_reserved_segment(seg: &str) -> bool {
    let stem = seg.split('.').next().unwrap_or(seg).to_ascii_lowercase();
    matches!(
        stem.as_str(),
        "con"
            | "prn"
            | "aux"
            | "nul"
            | "com1"
            | "com2"
            | "com3"
            | "com4"
            | "com5"
            | "com6"
            | "com7"
            | "com8"
            | "com9"
            | "lpt1"
            | "lpt2"
            | "lpt3"
            | "lpt4"
            | "lpt5"
            | "lpt6"
            | "lpt7"
            | "lpt8"
            | "lpt9"
    )
}

fn normalize_and_validate_rel(raw: &str) -> Result<String, String> {
    if raw.contains('\0') {
        return Err(format!("path contains NUL byte: '{raw}'"));
    }
    let norm = raw.replace('\\', "/");
    let trimmed = norm.trim_start_matches('/');
    if trimmed.is_empty() {
        return Err("empty archive path".to_owned());
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(format!(
            "archive path contains Windows drive letter: '{raw}'"
        ));
    }
    let mut clean = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(format!("unsafe archive path segment in '{raw}'"));
        }
        if seg.ends_with(' ') || seg.ends_with('.') {
            return Err(format!(
                "archive path segment ends with trailing space or dot: '{raw}'"
            ));
        }
        if is_windows_reserved_segment(seg) {
            return Err(format!(
                "Windows reserved filename in archive path: '{raw}'"
            ));
        }
        clean.push(seg);
    }
    Ok(clean.join("/"))
}

fn is_proxy_or_framework_path(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    if lower == "version.dll"
        || lower == "winhttp.dll"
        || lower.starts_with("fallback-winhttp/")
        || lower.starts_with("_bin/")
        || lower.starts_with("_config/")
        || lower.starts_with("_runtime/")
        || lower.starts_with("_saves/")
    {
        return true;
    }
    if let Some(rest) = lower.strip_prefix("fableextmods/") {
        return rest.starts_with("_bin/")
            || rest.starts_with("_config/")
            || rest.starts_with("_runtime/")
            || rest.starts_with("_saves/");
    }
    false
}

fn unique_temp_dir(parent: &Path, label: &str) -> Result<PathBuf, String> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".fablex-{label}-{pid}-{ts}-{seq}"));
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(format!(
                    "failed to create staging dir '{}': {e}",
                    candidate.display()
                ))
            }
        }
    }
    Err(format!(
        "failed to allocate unique staging dir in '{}'",
        parent.display()
    ))
}

#[derive(Debug, Clone)]
enum FileSource {
    Disk(PathBuf),
    ZipEntry(usize),
}

#[derive(Debug, Clone)]
struct StagedEntry {
    rel: String,
    source: FileSource,
}

#[derive(Debug, Serialize)]
struct InstalledModSummary {
    mod_id: String,
    name: String,
    version: String,
    trust_level: ModTrustLevel,
    file_count: usize,
    replaced: bool,
    destination: String,
}

#[derive(Debug, Serialize)]
struct InstallReport {
    schema: &'static str,
    ok: bool,
    dry_run: bool,
    source: String,
    mods_dir: String,
    installed: Vec<InstalledModSummary>,
}

/// Executes `fablex install <source> [--mods-dir <DIR>] [--force] [--dry-run] [--json]`.
pub fn execute_install(args: &InstallArgs) -> Result<ExitCode, String> {
    if !args.source.exists() {
        return Err(format!(
            "mod source '{}' does not exist",
            args.source.display()
        ));
    }
    let mods_dir = resolve_or_create_mods_dir(args.mods_dir.as_deref(), args.dry_run)?;

    let mut zip_archive: Option<ZipArchive<File>> = None;
    let raw_entries: Vec<StagedEntry> = if args.source.is_dir() {
        let mut out = Vec::new();
        for abs in collect_files_sorted(&args.source) {
            let Ok(rel_path) = abs.strip_prefix(&args.source) else {
                continue;
            };
            let mut parts = Vec::new();
            for comp in rel_path.components() {
                let Component::Normal(os) = comp else {
                    return Err(format!("unsupported path '{}'", abs.display()));
                };
                let s = os
                    .to_str()
                    .ok_or_else(|| format!("non-UTF-8 path '{}'", abs.display()))?;
                parts.push(s);
            }
            let rel = normalize_and_validate_rel(&parts.join("/"))?;
            out.push(StagedEntry {
                rel,
                source: FileSource::Disk(abs),
            });
        }
        out
    } else {
        let file = File::open(&args.source)
            .map_err(|e| format!("failed opening archive '{}': {e}", args.source.display()))?;
        let mut archive = ZipArchive::new(file).map_err(|e| {
            format!(
                "'{}' is not a valid ZIP archive: {e}",
                args.source.display()
            )
        })?;
        let mut out = Vec::new();
        let mut seen_ci = BTreeSet::new();
        for idx in 0..archive.len() {
            let entry = archive
                .by_index(idx)
                .map_err(|e| format!("failed reading ZIP entry #{idx}: {e}"))?;
            if entry.is_dir() {
                continue;
            }
            let raw_name = entry
                .name()
                .map_err(|e| format!("invalid ZIP entry name #{idx}: {e}"))?
                .into_owned();
            if entry.size() > MAX_INSTALL_FILE_BYTES {
                return Err(format!(
                    "archive member '{raw_name}' exceeds maximum supported file size ({MAX_INSTALL_FILE_BYTES} bytes)"
                ));
            }
            let rel = normalize_and_validate_rel(&raw_name)?;
            if !seen_ci.insert(rel.to_ascii_lowercase()) {
                return Err(format!(
                    "archive contains case-colliding duplicate entry '{rel}'"
                ));
            }
            out.push(StagedEntry {
                rel,
                source: FileSource::ZipEntry(idx),
            });
            if out.len() > MAX_INSTALL_FILE_COUNT {
                return Err(format!(
                    "archive exceeds maximum supported file count ({MAX_INSTALL_FILE_COUNT})"
                ));
            }
        }
        zip_archive = Some(archive);
        out
    };

    if raw_entries.is_empty() {
        return Err(format!("'{}' contains no files", args.source.display()));
    }

    for entry in &raw_entries {
        if is_proxy_or_framework_path(&entry.rel) {
            return Err(format!(
                "refusing to install '{}': mod packages may not ship proxy DLLs or framework directories (_bin, _config, _runtime, _saves)",
                entry.rel
            ));
        }
    }

    let stripped = unwrap_single_wrapper(&raw_entries);
    let normalized: Vec<StagedEntry> = if stripped
        .iter()
        .all(|e| e.rel.to_ascii_lowercase().starts_with("fableextmods/"))
    {
        stripped
            .into_iter()
            .filter_map(|e| {
                let sub = e.rel.split_once('/').map(|(_, rest)| rest.to_owned())?;
                if sub.is_empty() {
                    None
                } else {
                    Some(StagedEntry {
                        rel: sub,
                        source: e.source,
                    })
                }
            })
            .collect()
    } else {
        stripped
    };

    let mut mods_to_install: BTreeMap<String, Vec<(String, FileSource)>> = BTreeMap::new();

    if let Some(root_mf) = normalized
        .iter()
        .find(|e| e.rel.eq_ignore_ascii_case("manifest.json"))
    {
        let mf_bytes = read_entry_bytes(&root_mf.source, zip_archive.as_mut())?;
        let mf_text = std::str::from_utf8(&mf_bytes)
            .map_err(|e| format!("manifest.json is not valid UTF-8: {e}"))?;
        let fallback_name = args
            .source
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| validate_mod_id(s).is_ok());
        let manifest = ModManifest::from_json_str(mf_text, fallback_name, Some("manifest.json"))
            .map_err(|d| format!("invalid manifest.json: {} ({})", d.what, d.code))?;
        validate_installable_mod_id(&manifest.mod_id)?;
        let bucket = mods_to_install.entry(manifest.mod_id).or_default();
        for e in &normalized {
            if is_proxy_or_framework_path(&e.rel) {
                return Err(format!("refusing to install framework path '{}'", e.rel));
            }
            bucket.push((e.rel.clone(), e.source.clone()));
        }
    } else {
        let mut mod_folders: BTreeMap<String, String> = BTreeMap::new();
        for e in &normalized {
            let parts: Vec<&str> = e.rel.split('/').collect();
            if parts.len() == 2 && parts[1].eq_ignore_ascii_case("manifest.json") {
                let folder = parts[0];
                if is_reserved_entry_name(folder) {
                    return Err(format!(
                        "refusing to install into reserved folder '{folder}'"
                    ));
                }
                let mf_bytes = read_entry_bytes(&e.source, zip_archive.as_mut())?;
                let mf_text = std::str::from_utf8(&mf_bytes)
                    .map_err(|err| format!("{folder}/manifest.json is not valid UTF-8: {err}"))?;
                let loc = format!("{folder}/manifest.json");
                let manifest = ModManifest::from_json_str(mf_text, Some(folder), Some(&loc))
                    .map_err(|d| format!("invalid {loc}: {} ({})", d.what, d.code))?;
                validate_installable_mod_id(&manifest.mod_id)?;
                mod_folders.insert(folder.to_owned(), manifest.mod_id);
            }
        }
        if mod_folders.is_empty() {
            return Err(format!(
                "'{}' does not contain a FableExt manifest.json",
                args.source.display()
            ));
        }
        for e in &normalized {
            if let Some((folder, rest)) = e.rel.split_once('/') {
                if let Some(mod_id) = mod_folders.get(folder) {
                    if !rest.is_empty() {
                        mods_to_install
                            .entry(mod_id.clone())
                            .or_default()
                            .push((rest.to_owned(), e.source.clone()));
                    }
                }
            }
        }
    }

    struct ModInstallPlan {
        manifest: ModManifest,
        files: Vec<(String, FileSource)>,
        replaced: bool,
    }

    let mut plans: Vec<ModInstallPlan> = Vec::new();
    for (mod_id, files) in mods_to_install {
        let mf_entry = files
            .iter()
            .find(|(rel, _)| rel.eq_ignore_ascii_case("manifest.json"))
            .ok_or_else(|| format!("mod '{mod_id}' is missing manifest.json"))?;
        let mf_bytes = read_entry_bytes(&mf_entry.1, zip_archive.as_mut())?;
        let mf_text = std::str::from_utf8(&mf_bytes)
            .map_err(|e| format!("{mod_id}/manifest.json is not valid UTF-8: {e}"))?;
        let loc = format!("{mod_id}/manifest.json");
        let manifest = ModManifest::from_json_str(mf_text, Some(&mod_id), Some(&loc))
            .map_err(|d| format!("invalid manifest for '{mod_id}': {} ({})", d.what, d.code))?;
        let dest = mods_dir.join(&manifest.mod_id);
        let exists = dest.exists();
        if exists && !args.force {
            return Err(format!(
                "mod '{}' is already installed at '{}' (pass --force to replace it)",
                manifest.mod_id,
                dest.display()
            ));
        }
        plans.push(ModInstallPlan {
            manifest,
            files,
            replaced: exists,
        });
    }

    let mut summaries = Vec::with_capacity(plans.len());
    for ModInstallPlan {
        manifest,
        files,
        replaced,
    } in plans
    {
        let dest = mods_dir.join(&manifest.mod_id);
        let trust_level = manifest.trust_level();
        if !args.dry_run {
            let stage_dir = unique_temp_dir(&mods_dir, &format!("install-{}", manifest.mod_id))?;
            let write_result: Result<(), String> = (|| {
                for (rel, src) in &files {
                    let out_path = stage_dir.join(rel);
                    if let Some(parent) = out_path.parent() {
                        fs::create_dir_all(parent)
                            .map_err(|e| format!("failed creating '{}': {e}", parent.display()))?;
                    }
                    let bytes = read_entry_bytes(src, zip_archive.as_mut())?;
                    fs::write(&out_path, bytes)
                        .map_err(|e| format!("failed writing '{}': {e}", out_path.display()))?;
                }
                Ok(())
            })();
            if let Err(err) = write_result {
                let _ = fs::remove_dir_all(&stage_dir);
                return Err(err);
            }

            let backup_old = if dest.exists() {
                let old = unique_temp_dir(&mods_dir, &format!("old-{}", manifest.mod_id))?;
                let _ = fs::remove_dir(&old);
                fs::rename(&dest, &old).map_err(|e| {
                    let _ = fs::remove_dir_all(&stage_dir);
                    format!("failed preparing replacement for '{}': {e}", dest.display())
                })?;
                Some(old)
            } else {
                None
            };

            if let Err(e) = fs::rename(&stage_dir, &dest) {
                if let Some(old) = backup_old {
                    let _ = fs::rename(&old, &dest);
                }
                let _ = fs::remove_dir_all(&stage_dir);
                return Err(format!(
                    "failed installing '{}' to '{}': {e}",
                    manifest.mod_id,
                    dest.display()
                ));
            }
            if let Some(old) = backup_old {
                let _ = fs::remove_dir_all(&old);
            }
        }

        summaries.push(InstalledModSummary {
            mod_id: manifest.mod_id,
            name: manifest.name,
            version: manifest.version,
            trust_level,
            file_count: files.len(),
            replaced,
            destination: dest.display().to_string(),
        });
    }

    let report = InstallReport {
        schema: "fablex.install/1",
        ok: true,
        dry_run: args.dry_run,
        source: args.source.display().to_string(),
        mods_dir: mods_dir.display().to_string(),
        installed: summaries,
    };

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        for m in &report.installed {
            let verb = if args.dry_run {
                if m.replaced {
                    "Would replace"
                } else {
                    "Would install"
                }
            } else if m.replaced {
                "Replaced"
            } else {
                "Installed"
            };
            println!(
                "{verb} '{}' v{} ({}, {} file(s)) -> {}",
                m.mod_id,
                m.version,
                m.trust_level.display_label(),
                m.file_count,
                m.destination
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[derive(Debug, Serialize)]
struct UninstallReport {
    schema: &'static str,
    ok: bool,
    mod_id: String,
    mods_dir: String,
    removed_dir: String,
    purged_config: bool,
    dependents: Vec<String>,
}

/// Executes `fablex uninstall <mod_id> [--mods-dir <DIR>] [--purge-config] [--force] [--json]`.
pub fn execute_uninstall(args: &UninstallArgs) -> Result<ExitCode, String> {
    validate_installable_mod_id(&args.mod_id)?;
    let mods_dir = resolve_mods_dir(args.mods_dir.as_deref())?;
    let target = mods_dir.join(&args.mod_id);
    if !target.is_dir() {
        return Err(format!(
            "mod '{}' is not installed in '{}'",
            args.mod_id,
            mods_dir.display()
        ));
    }

    let (mut disabled, disabled_existed) = load_disabled_mods(&mods_dir);
    let dependents = find_enabled_dependents(&mods_dir, &args.mod_id, &disabled);
    if !dependents.is_empty() && !args.force {
        let report = UninstallReport {
            schema: "fablex.uninstall/1",
            ok: false,
            mod_id: args.mod_id.clone(),
            mods_dir: mods_dir.display().to_string(),
            removed_dir: target.display().to_string(),
            purged_config: false,
            dependents: dependents.clone(),
        };
        if args.json {
            println!(
                "{}",
                serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
            );
            return Ok(ExitCode::from(1));
        }
        return Err(format!(
            "refusing to uninstall '{}': required by enabled mod(s): {} (pass --force to override)",
            args.mod_id,
            dependents.join(", ")
        ));
    }

    fs::remove_dir_all(&target)
        .map_err(|e| format!("failed removing '{}': {e}", target.display()))?;

    if disabled.remove(&args.mod_id) && disabled_existed {
        save_disabled_mods(&mods_dir, &disabled)?;
    }
    let lo_path = mods_dir.join(LOAD_ORDER_FILE_NAME);
    if lo_path.is_file() {
        if let Ok(mut cfg) = LoadOrderFile::from_file(&lo_path) {
            let before = cfg.mods.len();
            cfg.mods.retain(|e| e.mod_id != args.mod_id);
            if cfg.mods.len() != before {
                for (idx, entry) in cfg.mods.iter_mut().enumerate() {
                    entry.priority = idx as u64;
                }
                cfg.generated_by = LoadOrderGenerator::Cli;
                cfg.generated_at = utc_rfc3339_now();
                save_load_order(&lo_path, &cfg)?;
            }
        }
    }

    let mut purged_config = false;
    if args.purge_config {
        let cfg_file = mods_dir
            .join("_config")
            .join(format!("{}.toml", args.mod_id));
        if cfg_file.is_file() {
            fs::remove_file(&cfg_file)
                .map_err(|e| format!("failed removing '{}': {e}", cfg_file.display()))?;
            purged_config = true;
        }
    }

    let report = UninstallReport {
        schema: "fablex.uninstall/1",
        ok: true,
        mod_id: args.mod_id.clone(),
        mods_dir: mods_dir.display().to_string(),
        removed_dir: target.display().to_string(),
        purged_config,
        dependents,
    };

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "Uninstalled '{}' from {}.",
            report.mod_id, report.removed_dir
        );
        if purged_config {
            println!("  Purged _config/{}.toml.", report.mod_id);
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[derive(Debug, Deserialize)]
struct UpdateCatalogFile {
    #[serde(default)]
    id_table_version: Option<u32>,
    #[serde(default)]
    mods: BTreeMap<String, CatalogModEntry>,
}

#[derive(Debug, Deserialize)]
struct CatalogModEntry {
    version: String,
    #[serde(default)]
    download_url: Option<String>,
    #[serde(default)]
    nexus_mod_id: Option<u64>,
}

#[derive(Debug, Serialize)]
struct ModUpdateRow {
    mod_id: String,
    name: String,
    installed_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    available_version: Option<String>,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    nexus_mod_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    homepage: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    download_url: Option<String>,
}

#[derive(Debug, Serialize)]
struct IdTableStatus {
    installed_version: Option<u32>,
    source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    available_version: Option<u32>,
    update_available: bool,
}

#[derive(Debug, Serialize)]
struct UpdateReport {
    schema: &'static str,
    offline: bool,
    mods_dir: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    catalog: Option<String>,
    id_table: IdTableStatus,
    updates_available: usize,
    mods: Vec<ModUpdateRow>,
}

/// Executes offline `fablex update [--mods-dir <DIR>] [--catalog <JSON>] [--json]`.
pub fn execute_update(args: &UpdateArgs) -> Result<ExitCode, String> {
    let mods_dir = resolve_mods_dir(args.mods_dir.as_deref())?;
    let catalog: Option<UpdateCatalogFile> = match &args.catalog {
        Some(path) => {
            let raw = fs::read_to_string(path)
                .map_err(|e| format!("failed reading catalog '{}': {e}", path.display()))?;
            Some(
                serde_json::from_str(&raw)
                    .map_err(|e| format!("invalid catalog JSON '{}': {e}", path.display()))?,
            )
        }
        None => None,
    };

    let bin_dir = mods_dir.join("_bin");
    let selection = select_installed_table(&bin_dir);
    let (installed_table_ver, table_source) = match selection.table() {
        Some((table, src, _)) => (Some(table.table_version), Some(src.file_name().to_owned())),
        None => (None, None),
    };
    let catalog_table_ver = catalog.as_ref().and_then(|c| c.id_table_version);
    let table_update = match (installed_table_ver, catalog_table_ver) {
        (Some(cur), Some(avail)) => avail > cur,
        (None, Some(_)) => true,
        _ => false,
    };

    let installed = scan_installed_manifests(&mods_dir);
    let mut rows = Vec::with_capacity(installed.len());
    let mut updates_available = usize::from(table_update);

    for (mod_id, manifest) in installed {
        let cat_entry = catalog.as_ref().and_then(|c| c.mods.get(&mod_id));
        let (available_version, status, download_url, nexus_id) = match cat_entry {
            Some(entry) => {
                let status = compare_versions(&manifest.version, &entry.version);
                if status == "update_available" {
                    updates_available += 1;
                }
                (
                    Some(entry.version.clone()),
                    status,
                    entry.download_url.clone(),
                    manifest.nexus_mod_id.or(entry.nexus_mod_id),
                )
            }
            None => (
                None,
                if catalog.is_some() {
                    "unlisted"
                } else {
                    "local_only"
                },
                None,
                manifest.nexus_mod_id,
            ),
        };
        rows.push(ModUpdateRow {
            mod_id,
            name: manifest.name,
            installed_version: manifest.version,
            available_version,
            status,
            nexus_mod_id: nexus_id,
            homepage: manifest.homepage,
            download_url,
        });
    }

    let report = UpdateReport {
        schema: "fablex.update/1",
        offline: true,
        mods_dir: mods_dir.display().to_string(),
        catalog: args.catalog.as_ref().map(|p| p.display().to_string()),
        id_table: IdTableStatus {
            installed_version: installed_table_ver,
            source: table_source,
            available_version: catalog_table_ver,
            update_available: table_update,
        },
        updates_available,
        mods: rows,
    };

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        println!("FableExt offline update inventory ({}):", report.mods_dir);
        match report.id_table.installed_version {
            Some(v) => println!(
                "  ID table: revision {v} ({}){}",
                report.id_table.source.as_deref().unwrap_or("unknown"),
                if report.id_table.update_available {
                    format!(
                        " -> update available: revision {}",
                        report.id_table.available_version.unwrap_or(v)
                    )
                } else {
                    String::new()
                }
            ),
            None => println!("  ID table: not installed in _bin/"),
        }
        if report.mods.is_empty() {
            println!("  Mods: (none)");
        } else {
            for m in &report.mods {
                let avail = m
                    .available_version
                    .as_deref()
                    .map(|v| format!(" -> {v}"))
                    .unwrap_or_default();
                let nexus = m
                    .nexus_mod_id
                    .map(|id| format!(" [nexus:{id}]"))
                    .unwrap_or_default();
                println!(
                    "  - {} v{}{avail} ({}){nexus}",
                    m.mod_id, m.installed_version, m.status
                );
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[derive(Debug, Serialize)]
struct ModListEntry {
    mod_id: String,
    name: String,
    version: String,
    enabled: bool,
    load_order_index: Option<usize>,
    trust_level: ModTrustLevel,
    tiers: Vec<&'static str>,
    dependencies: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    nexus_mod_id: Option<u64>,
    has_config_ui: bool,
    content_rating: String,
}

#[derive(Debug, Serialize)]
struct ModsListReport {
    schema: &'static str,
    mods_dir: String,
    total: usize,
    enabled: usize,
    disabled: usize,
    mods: Vec<ModListEntry>,
}

#[derive(Debug, Serialize)]
struct ModToggleReport {
    schema: &'static str,
    ok: bool,
    mod_id: String,
    enabled: bool,
    changed: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    dependent_warnings: Vec<String>,
}

#[derive(Debug, Serialize)]
struct ModsOrderReport {
    schema: &'static str,
    ok: bool,
    path: String,
    exists: bool,
    order: Vec<String>,
}

/// Executes `fablex mods <list|enable|disable|order>`.
pub fn execute_mods(args: &ModsArgs) -> Result<ExitCode, String> {
    match &args.command {
        ModsCommand::List { mods_dir, json } => {
            let dir = resolve_mods_dir(mods_dir.as_deref())?;
            cmd_mods_list(&dir, *json)
        }
        ModsCommand::Enable {
            mod_id,
            mods_dir,
            json,
        } => {
            let dir = resolve_mods_dir(mods_dir.as_deref())?;
            cmd_mods_toggle(&dir, mod_id, true, *json)
        }
        ModsCommand::Disable {
            mod_id,
            mods_dir,
            json,
        } => {
            let dir = resolve_mods_dir(mods_dir.as_deref())?;
            cmd_mods_toggle(&dir, mod_id, false, *json)
        }
        ModsCommand::Order {
            mods_dir,
            set,
            move_mod,
            before,
            after,
            reset,
            json,
        } => {
            let dir = resolve_mods_dir(mods_dir.as_deref())?;
            cmd_mods_order(
                &dir,
                set.as_deref(),
                move_mod.as_deref(),
                before.as_deref(),
                after.as_deref(),
                *reset,
                *json,
            )
        }
    }
}

fn cmd_mods_list(mods_dir: &Path, json: bool) -> Result<ExitCode, String> {
    let (disabled, _) = load_disabled_mods(mods_dir);
    let outcome = check_mods_dir(
        mods_dir,
        &SceneCheckOptions {
            excluded_mods: disabled.clone(),
            ..SceneCheckOptions::default()
        },
    );
    let resolved_pos: BTreeMap<String, usize> = outcome
        .resolved_mods
        .iter()
        .enumerate()
        .map(|(i, m)| (m.mod_id.clone(), i))
        .collect();

    let installed = scan_installed_manifests(mods_dir);
    let mut entries = Vec::with_capacity(installed.len());
    for (mod_id, manifest) in installed {
        let is_enabled = !disabled.contains(&mod_id);
        let load_order_index = resolved_pos.get(&mod_id).copied();
        let mod_path = mods_dir.join(&mod_id);
        let mut tiers = Vec::new();
        if let Some(t) = &manifest.tiers {
            if t.assets || !t.patches.is_empty() {
                tiers.push("asset");
            }
            if !t.scripts.is_empty() {
                tiers.push("script");
            }
            if !t.plugins.is_empty() {
                tiers.push("native");
            }
        }
        if tiers.is_empty() && mod_path.join("scripts/init.lua").is_file() {
            tiers.push("script");
        }
        entries.push(ModListEntry {
            trust_level: manifest.trust_level(),
            has_config_ui: mod_path.join(CONFIG_UI_FILE_NAME).is_file(),
            content_rating: manifest.content_rating.as_str().to_owned(),
            nexus_mod_id: manifest.nexus_mod_id,
            dependencies: manifest.dependencies,
            name: manifest.name,
            version: manifest.version,
            enabled: is_enabled,
            load_order_index,
            tiers,
            mod_id,
        });
    }

    entries.sort_by(|a, b| {
        a.load_order_index
            .unwrap_or(usize::MAX)
            .cmp(&b.load_order_index.unwrap_or(usize::MAX))
            .then_with(|| a.mod_id.cmp(&b.mod_id))
    });

    let enabled_count = entries.iter().filter(|e| e.enabled).count();
    let disabled_count = entries.len().saturating_sub(enabled_count);
    let report = ModsListReport {
        schema: "fablex.mods/1",
        mods_dir: mods_dir.display().to_string(),
        total: entries.len(),
        enabled: enabled_count,
        disabled: disabled_count,
        mods: entries,
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else if report.mods.is_empty() {
        println!("No mods installed in {}.", report.mods_dir);
    } else {
        println!(
            "Mods in {} ({} enabled, {} disabled):",
            report.mods_dir, report.enabled, report.disabled
        );
        for m in &report.mods {
            let idx = m
                .load_order_index
                .map_or_else(|| " --".to_owned(), |i| format!("{:>3}", i + 1));
            let state = if m.enabled { "enabled " } else { "disabled" };
            println!(
                "  [{idx}] [{state}] {} v{} ({}, {})",
                m.mod_id,
                m.version,
                m.trust_level.display_label(),
                if m.tiers.is_empty() {
                    "asset".to_owned()
                } else {
                    m.tiers.join("+")
                }
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_mods_toggle(
    mods_dir: &Path,
    mod_id: &str,
    enable: bool,
    json: bool,
) -> Result<ExitCode, String> {
    validate_installable_mod_id(mod_id)?;
    let target = mods_dir.join(mod_id);
    if !target.join("manifest.json").is_file() {
        return Err(format!(
            "mod '{mod_id}' is not installed in '{}'",
            mods_dir.display()
        ));
    }

    let (mut disabled, _) = load_disabled_mods(mods_dir);
    let dependent_warnings = if !enable {
        find_enabled_dependents(mods_dir, mod_id, &disabled)
    } else {
        Vec::new()
    };
    let changed = if enable {
        disabled.remove(mod_id)
    } else {
        disabled.insert(mod_id.to_owned())
    };
    if changed {
        save_disabled_mods(mods_dir, &disabled)?;
    }

    let report = ModToggleReport {
        schema: "fablex.mods/1",
        ok: true,
        mod_id: mod_id.to_owned(),
        enabled: enable,
        changed,
        dependent_warnings,
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        let state = if enable { "Enabled" } else { "Disabled" };
        if changed {
            println!("{state} '{mod_id}' in _config/disabled_mods.toml.");
        } else {
            println!("'{mod_id}' is already {}.", state.to_ascii_lowercase());
        }
        if !report.dependent_warnings.is_empty() {
            println!(
                "  Warning: enabled mod(s) depend on '{mod_id}': {}",
                report.dependent_warnings.join(", ")
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_mods_order(
    mods_dir: &Path,
    set: Option<&str>,
    move_mod: Option<&str>,
    before: Option<&str>,
    after: Option<&str>,
    reset: bool,
    json: bool,
) -> Result<ExitCode, String> {
    let lo_path = mods_dir.join(LOAD_ORDER_FILE_NAME);
    if reset {
        if lo_path.is_file() {
            fs::remove_file(&lo_path)
                .map_err(|e| format!("failed removing '{}': {e}", lo_path.display()))?;
        }
        let report = ModsOrderReport {
            schema: "fablex.mods/1",
            ok: true,
            path: lo_path.display().to_string(),
            exists: false,
            order: Vec::new(),
        };
        return print_order_report(&report, json);
    }

    let (disabled, _) = load_disabled_mods(mods_dir);
    let mut existing_file = if lo_path.is_file() {
        Some(
            LoadOrderFile::from_file(&lo_path)
                .map_err(|d| format!("failed parsing '{}': {}", lo_path.display(), d.what))?,
        )
    } else {
        None
    };

    let mut order: Vec<String> = if let Some(ref file) = existing_file {
        let mut sorted = file.mods.clone();
        sorted.sort_by_key(|e| e.priority);
        sorted.into_iter().map(|e| e.mod_id).collect()
    } else {
        let outcome = check_mods_dir(
            mods_dir,
            &SceneCheckOptions {
                excluded_mods: disabled.clone(),
                ..SceneCheckOptions::default()
            },
        );
        outcome
            .resolved_mods
            .into_iter()
            .map(|m| m.mod_id)
            .collect()
    };

    let mut mutated = false;
    if let Some(csv) = set {
        let mut next = Vec::new();
        let mut seen = BTreeSet::new();
        for raw in csv.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            validate_installable_mod_id(raw)?;
            if seen.insert(raw.to_owned()) {
                next.push(raw.to_owned());
            }
        }
        order = next;
        mutated = true;
    } else if let Some(target) = move_mod {
        validate_installable_mod_id(target)?;
        let anchor = match (before, after) {
            (Some(b), None) => (b, false),
            (None, Some(a)) => (a, true),
            _ => {
                return Err(
                    "--move requires exactly one of --before <MOD_ID> or --after <MOD_ID>"
                        .to_owned(),
                );
            }
        };
        validate_installable_mod_id(anchor.0)?;
        if target == anchor.0 {
            return Err(format!("cannot move '{target}' relative to itself"));
        }
        order.retain(|id| id != target);
        let pos = order
            .iter()
            .position(|id| id == anchor.0)
            .ok_or_else(|| format!("anchor mod '{}' is not in the load order", anchor.0))?;
        let insert_at = if anchor.1 { pos + 1 } else { pos };
        order.insert(insert_at, target.to_owned());
        mutated = true;
    }

    if mutated {
        let prev_entries: BTreeMap<String, LoadOrderEntry> = existing_file
            .as_ref()
            .map(|f| {
                f.mods
                    .iter()
                    .cloned()
                    .map(|e| (e.mod_id.clone(), e))
                    .collect()
            })
            .unwrap_or_default();
        let entries: Vec<LoadOrderEntry> = order
            .iter()
            .enumerate()
            .map(|(idx, id)| {
                if let Some(mut old) = prev_entries.get(id).cloned() {
                    old.priority = idx as u64;
                    old.enabled = !disabled.contains(id);
                    old
                } else {
                    LoadOrderEntry {
                        mod_id: id.clone(),
                        enabled: !disabled.contains(id),
                        priority: idx as u64,
                        staging_dir: None,
                        real_path: None,
                        source_mod_name: None,
                    }
                }
            })
            .collect();
        let file = LoadOrderFile {
            schema_uri: None,
            schema_version: LOAD_ORDER_SCHEMA_VERSION,
            generated_by: LoadOrderGenerator::Cli,
            generated_at: utc_rfc3339_now(),
            profile: existing_file.as_mut().and_then(|f| f.profile.take()),
            game_root: existing_file.as_mut().and_then(|f| f.game_root.take()),
            mods: entries,
        };
        file.validate()
            .map_err(|e| format!("invalid load-order payload: {e}"))?;
        save_load_order(&lo_path, &file)?;
    }

    let report = ModsOrderReport {
        schema: "fablex.mods/1",
        ok: true,
        path: lo_path.display().to_string(),
        exists: lo_path.is_file(),
        order,
    };
    print_order_report(&report, json)
}

fn print_order_report(report: &ModsOrderReport, json: bool) -> Result<ExitCode, String> {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(report).map_err(|e| e.to_string())?
        );
    } else if report.order.is_empty() {
        println!("Load order ({}): (empty)", report.path);
    } else {
        println!("Load order ({}):", report.path);
        for (i, id) in report.order.iter().enumerate() {
            println!("  {:>3}. {id}", i + 1);
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn save_load_order(path: &Path, cfg: &LoadOrderFile) -> Result<(), String> {
    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| format!("failed serializing load order: {e}"))?;
    write_atomic(path, format!("{json}\n").as_bytes())
}

fn resolve_or_create_mods_dir(explicit: Option<&Path>, dry_run: bool) -> Result<PathBuf, String> {
    if let Some(p) = explicit {
        if !p.exists() && !dry_run {
            fs::create_dir_all(p)
                .map_err(|e| format!("failed creating mods directory '{}': {e}", p.display()))?;
        }
        if p.join("FableExtMods").is_dir()
            && !p
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("FableExtMods"))
        {
            return Ok(p.join("FableExtMods"));
        }
        return Ok(p.to_path_buf());
    }
    resolve_mods_dir(None)
}

fn validate_installable_mod_id(mod_id: &str) -> Result<(), String> {
    if is_reserved_entry_name(mod_id) || is_windows_reserved_segment(mod_id) {
        return Err(format!("refusing reserved mod identifier '{mod_id}'"));
    }
    validate_mod_id(mod_id).map_err(|e| format!("invalid mod_id '{mod_id}': {e}"))
}

fn unwrap_single_wrapper(entries: &[StagedEntry]) -> Vec<StagedEntry> {
    let mut top: BTreeSet<&str> = BTreeSet::new();
    for e in entries {
        if let Some(first) = e.rel.split('/').next() {
            top.insert(first);
        }
    }
    if top.len() == 1 {
        let only = *top.iter().next().unwrap();
        let low = only.to_ascii_lowercase();
        let has_direct_manifest = entries
            .iter()
            .any(|e| e.rel.eq_ignore_ascii_case(&format!("{only}/manifest.json")));
        if low != "fableextmods"
            && !low.starts_with('_')
            && !has_direct_manifest
            && entries.iter().all(|e| e.rel.contains('/'))
        {
            let prefix = format!("{only}/");
            return entries
                .iter()
                .filter_map(|e| {
                    e.rel.strip_prefix(&prefix).map(|rest| StagedEntry {
                        rel: rest.to_owned(),
                        source: e.source.clone(),
                    })
                })
                .collect();
        }
    }
    entries.to_vec()
}

fn read_entry_bytes(
    src: &FileSource,
    archive: Option<&mut ZipArchive<File>>,
) -> Result<Vec<u8>, String> {
    match src {
        FileSource::Disk(path) => {
            fs::read(path).map_err(|e| format!("failed reading '{}': {e}", path.display()))
        }
        FileSource::ZipEntry(idx) => {
            let arc = archive.ok_or_else(|| "internal error: missing ZIP handle".to_owned())?;
            let mut entry = arc
                .by_index(*idx)
                .map_err(|e| format!("failed opening ZIP entry #{idx}: {e}"))?;
            let mut buf = Vec::with_capacity(usize::try_from(entry.size()).unwrap_or(0));
            entry
                .read_to_end(&mut buf)
                .map_err(|e| format!("failed reading ZIP entry #{idx}: {e}"))?;
            Ok(buf)
        }
    }
}

fn scan_installed_manifests(mods_dir: &Path) -> BTreeMap<String, ModManifest> {
    let mut out = BTreeMap::new();
    let Ok(entries) = fs::read_dir(mods_dir) else {
        return out;
    };
    for ent in entries.flatten() {
        let path = ent.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if is_reserved_entry_name(name) {
            continue;
        }
        let mf_path = path.join("manifest.json");
        if !mf_path.is_file() {
            continue;
        }
        if let Ok(mf) = ModManifest::from_file(&mf_path, Some(name)) {
            out.insert(mf.mod_id.clone(), mf);
        }
    }
    out
}

fn find_enabled_dependents(
    mods_dir: &Path,
    target_mod_id: &str,
    disabled: &BTreeSet<String>,
) -> Vec<String> {
    let mut deps = Vec::new();
    for (mod_id, mf) in scan_installed_manifests(mods_dir) {
        if mod_id == target_mod_id || disabled.contains(&mod_id) {
            continue;
        }
        if mf.dependencies.contains_key(target_mod_id) {
            deps.push(mod_id);
        }
    }
    deps
}

fn compare_versions(installed: &str, available: &str) -> &'static str {
    match (Version::parse(installed), Version::parse(available)) {
        (Ok(cur), Ok(avail)) => match avail.cmp(&cur) {
            std::cmp::Ordering::Greater => "update_available",
            std::cmp::Ordering::Equal => "up_to_date",
            std::cmp::Ordering::Less => "newer_than_catalog",
        },
        _ => {
            if installed == available {
                "up_to_date"
            } else {
                "update_available"
            }
        }
    }
}
