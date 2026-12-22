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
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use fablex_addrlib::installed::select_installed_table;
use fablex_scene::{
    check_mods_dir, LoadOrderEntry, LoadOrderFile, LoadOrderGenerator, ModTrustLevel,
    SceneCheckOptions, LOAD_ORDER_SCHEMA_VERSION,
};
use fablex_sdk::CONFIG_UI_FILE_NAME;
use semver::Version;
use serde::{Deserialize, Serialize};

use crate::cli::{InstallArgs, ModsArgs, ModsCommand, UninstallArgs, UpdateArgs};
use crate::commands::bisect::{load_disabled_mods, resolve_mods_dir, write_atomic};
use crate::mod_library::{
    delete_folder, find_enabled_dependents, list_installed, refuse_while_game_runs, remove_mod,
    scan_installed_manifests, set_mod_enabled, validate_installable_mod_id, IdTablePlan,
    InstallPlan, ModState, ModSwitch,
};

/// Filename of the canonical load-order IPC snapshot under `FableExtMods/`.
pub(crate) const LOAD_ORDER_FILE_NAME: &str = "fablex_load_order.json";

pub(crate) fn utc_rfc3339_now() -> String {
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
    /// What the check of the new mod together with the installed ones found.
    problems: Vec<InstallProblem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    id_table: Option<InstalledTableSummary>,
}

#[derive(Debug, Serialize)]
struct InstallProblem {
    code: String,
    message: String,
    fix: String,
}

#[derive(Debug, Serialize)]
struct InstalledTableSummary {
    table_version: u32,
    destination: String,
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
    if !args.dry_run {
        refuse_while_game_runs(&mods_dir)?;
    }
    if let Some(table) = IdTablePlan::read(&args.source, &mods_dir)? {
        return install_id_table(args, &mods_dir, &table);
    }
    let plan = InstallPlan::read(&args.source, &mods_dir)?;
    if let Some(m) = plan
        .mods()
        .iter()
        .find(|m| m.existing.is_some() && !args.force)
    {
        return Err(format!(
            "mod '{}' is already installed at '{}' (pass --force to replace it)",
            m.manifest.mod_id,
            m.destination.display()
        ));
    }
    let (mods, problems) = if args.dry_run {
        (plan.mods().to_vec(), Vec::new())
    } else {
        let staged = plan.stage()?;
        let problems = staged.preview();
        (staged.commit(&delete_folder)?, problems)
    };
    let summaries = mods
        .into_iter()
        .map(|m| InstalledModSummary {
            trust_level: m.manifest.trust_level(),
            mod_id: m.manifest.mod_id,
            name: m.manifest.name,
            version: m.manifest.version,
            file_count: m.file_count,
            replaced: m.existing.is_some(),
            destination: m.destination.display().to_string(),
        })
        .collect();
    let problems: Vec<InstallProblem> = problems
        .into_iter()
        .map(|d| InstallProblem {
            code: d.code.as_str().to_owned(),
            message: d.what,
            fix: d.how_to_fix,
        })
        .collect();

    let report = InstallReport {
        schema: "fablex.install/1",
        ok: true,
        dry_run: args.dry_run,
        source: args.source.display().to_string(),
        mods_dir: mods_dir.display().to_string(),
        installed: summaries,
        problems,
        id_table: None,
    };
    print_install_report(args, &report)
}

fn install_id_table(
    args: &InstallArgs,
    mods_dir: &Path,
    table: &IdTablePlan,
) -> Result<ExitCode, String> {
    if !args.dry_run {
        table.commit()?;
    }
    let report = InstallReport {
        schema: "fablex.install/1",
        ok: true,
        dry_run: args.dry_run,
        source: args.source.display().to_string(),
        mods_dir: mods_dir.display().to_string(),
        installed: Vec::new(),
        problems: Vec::new(),
        id_table: Some(InstalledTableSummary {
            table_version: table.table_version,
            destination: table.destination.display().to_string(),
        }),
    };
    print_install_report(args, &report)
}

fn print_install_report(args: &InstallArgs, report: &InstallReport) -> Result<ExitCode, String> {
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(report).map_err(|e| e.to_string())?
        );
    } else {
        if let Some(t) = &report.id_table {
            let verb = if args.dry_run {
                "Would install"
            } else {
                "Installed"
            };
            println!("{verb} ID table {} -> {}", t.table_version, t.destination);
        }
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
        for p in &report.problems {
            println!("  {}: {}", p.code, p.message);
            println!("    {}", p.fix);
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
    refuse_while_game_runs(&mods_dir)?;

    let (disabled, _) = load_disabled_mods(&mods_dir);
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

    remove_mod(&mods_dir, &args.mod_id, &delete_folder)?;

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
    /// `on`, `off`, `off_in_manager`, `not_in_load_order`, `blocked` or `unreadable`.
    state: &'static str,
    /// Why a mod that is not switched off does not load, with its `FX-` code.
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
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

    let mut states: BTreeMap<String, ModState> = list_installed(mods_dir)
        .into_iter()
        .map(|m| (m.mod_id, m.state))
        .collect();
    let installed = scan_installed_manifests(mods_dir);
    let mut entries = Vec::with_capacity(installed.len());
    for (mod_id, manifest) in installed {
        let is_enabled = !disabled.contains(&mod_id);
        let load_order_index = resolved_pos.get(&mod_id).copied();
        let (state, reason) = match states.remove(&mod_id) {
            Some(ModState::On) => ("on", None),
            Some(ModState::Off) => ("off", None),
            Some(ModState::OffInManager) => (
                "off_in_manager",
                Some(format!("switched off in {LOAD_ORDER_FILE_NAME}")),
            ),
            Some(ModState::NotInLoadOrder) => (
                "not_in_load_order",
                Some(format!("{LOAD_ORDER_FILE_NAME} does not list it")),
            ),
            Some(ModState::Blocked { code, reason }) => {
                ("blocked", Some(format!("{code}: {reason}")))
            }
            None => ("unreadable", None),
        };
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
            state,
            reason,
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
            if let Some(reason) = &m.reason {
                println!("        does not load: {reason}");
            }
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

    let ModSwitch {
        changed,
        dependents: dependent_warnings,
    } = set_mod_enabled(mods_dir, mod_id, enable)?;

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

pub(crate) fn save_load_order(path: &Path, cfg: &LoadOrderFile) -> Result<(), String> {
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
