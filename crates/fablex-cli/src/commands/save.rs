//! `fablex save` subcommands: `show`, `diff`, `verify`, `park`, `migrate`, `backup`, `restore`, and `recover`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use fablex_scene::{check_mods_dir, SceneCheckOptions};
use fablex_sdk::{
    cosave_path_for_save, hash_file_sha256, CoSaveFolder, CoSaveHeader, CoSaveJournalEntry,
    CoSaveStore, ModMigrationReport, ModMigrationStatus,
};
use serde::Serialize;

use crate::cli::{SaveArgs, SaveCommand};
use crate::commands::bisect::write_atomic;

/// Executes `fablex save <show|diff|verify|park|migrate|backup|restore|recover>`.
pub fn execute(args: &SaveArgs) -> Result<ExitCode, String> {
    match &args.command {
        SaveCommand::Show { file, json } => cmd_show(file, *json),
        SaveCommand::Diff {
            older,
            newer,
            journal,
            json,
        } => cmd_diff(older, newer, *journal, *json),
        SaveCommand::Verify { cosave, save, json } => cmd_verify(cosave, save.as_deref(), *json),
        SaveCommand::Park {
            file, drop, json, ..
        } => cmd_park(file, drop.as_deref(), *json),
        SaveCommand::Migrate {
            file,
            mods,
            dry_run,
            json,
        } => cmd_migrate(file, mods, *dry_run, *json),
        SaveCommand::Backup {
            file,
            out,
            include_save,
            json,
        } => cmd_backup(file, out.as_deref(), *include_save, *json),
        SaveCommand::Restore {
            backup,
            to,
            force,
            json,
        } => cmd_restore(backup, to.as_deref(), *force, *json),
        SaveCommand::Recover {
            save_dir,
            apply,
            json,
        } => cmd_recover(save_dir, *apply, *json),
    }
}

fn hex_bytes(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn hex_opt(opt: Option<[u8; 32]>) -> Option<String> {
    opt.map(|b| hex_bytes(&b))
}

fn preview_value(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text)
            if !text
                .chars()
                .any(|c| c.is_control() && c != '\n' && c != '\t') =>
        {
            if text.len() > 80 {
                let mut end = 80;
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                format!("{}...", &text[..end])
            } else {
                text.to_owned()
            }
        }
        _ => format!("<{} bytes>", bytes.len()),
    }
}

#[derive(Debug, Serialize)]
struct ModSummaryRow {
    mod_id: String,
    global_keys: usize,
    actor_keys: usize,
    total_bytes: usize,
    schema_version: u32,
    last_seen: u64,
    parked: bool,
}

#[derive(Debug, Serialize)]
struct SaveShowReport {
    path: String,
    format_version: u16,
    lineage: String,
    checkpoint: u64,
    written_unix_ms: u64,
    pending: bool,
    has_parked: bool,
    has_journal: bool,
    save_hash: Option<String>,
    replaces: Option<String>,
    game_build: Option<String>,
    global_entries: usize,
    actor_entries: usize,
    journal_entries: usize,
    journal_overflow: u64,
    mods: Vec<ModSummaryRow>,
}

fn cmd_show(file: &Path, json: bool) -> Result<ExitCode, String> {
    let header = CoSaveStore::read_header_from_file(file)
        .map_err(|e| format!("failed to read co-save header '{}': {e}", file.display()))?;
    let store = CoSaveStore::load_from_file(file)
        .map_err(|e| format!("failed to load co-save '{}': {e}", file.display()))?;

    let mut all_mods: BTreeSet<String> = store.mods_with_data();
    all_mods.extend(store.mod_ledger().keys().cloned());

    let mut mods = Vec::with_capacity(all_mods.len());
    for mod_id in all_mods {
        let prefix = format!("{mod_id}:");
        let global_keys = store
            .entries()
            .keys()
            .filter(|k| k.starts_with(&prefix))
            .count();
        let actor_keys = store
            .actor_entries()
            .keys()
            .filter(|(_, m, _)| m == &mod_id)
            .count();
        let ledger = store.mod_ledger().get(&mod_id).copied().unwrap_or_default();
        mods.push(ModSummaryRow {
            total_bytes: store.mod_total_bytes(&mod_id),
            mod_id,
            global_keys,
            actor_keys,
            schema_version: ledger.schema_version,
            last_seen: ledger.last_seen,
            parked: ledger.parked,
        });
    }

    let game_build = (header.game_build != [0u8; 32]).then(|| hex_bytes(&header.game_build));
    let report = SaveShowReport {
        path: file.display().to_string(),
        format_version: header.version,
        lineage: format!("{:032x}", header.lineage),
        checkpoint: header.checkpoint,
        written_unix_ms: header.written_unix_ms,
        pending: header.is_pending(),
        has_parked: header.has_parked(),
        has_journal: header.has_journal(),
        save_hash: hex_opt(header.save_hash),
        replaces: hex_opt(header.replaces),
        game_build,
        global_entries: store.len(),
        actor_entries: store.actor_entry_count(),
        journal_entries: store.journal().len(),
        journal_overflow: store.journal_overflow(),
        mods,
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        println!("Co-save: {}", report.path);
        println!(
            "  Format: FXCS v{}  Lineage: {}  Checkpoint: {}",
            report.format_version, report.lineage, report.checkpoint
        );
        println!(
            "  State: pending={} parked={} journal={} ({} entries, {} overflow)",
            report.pending,
            report.has_parked,
            report.has_journal,
            report.journal_entries,
            report.journal_overflow
        );
        if let Some(ref h) = report.save_hash {
            println!("  Save SHA-256: {h}");
        }
        println!(
            "  Entries: {} global, {} per-actor across {} mod(s)",
            report.global_entries,
            report.actor_entries,
            report.mods.len()
        );
        for m in &report.mods {
            let parked_tag = if m.parked { " [PARKED]" } else { "" };
            println!(
                "    - {} (schema v{}, {} global, {} actor, {} bytes, last_seen={}){}",
                m.mod_id,
                m.schema_version,
                m.global_keys,
                m.actor_keys,
                m.total_bytes,
                m.last_seen,
                parked_tag
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum DiffKind {
    Added,
    Removed,
    Changed,
}

#[derive(Debug, Serialize)]
struct KeyDiffEntry {
    key: String,
    kind: DiffKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    old_size: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    new_size: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    old_preview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    new_preview: Option<String>,
}

#[derive(Debug, Serialize)]
struct ModDiffGroup {
    mod_id: String,
    changes: Vec<KeyDiffEntry>,
}

#[derive(Debug, Serialize)]
struct SaveDiffReport {
    mode: &'static str,
    older: String,
    newer: String,
    mods: Vec<ModDiffGroup>,
    #[serde(skip_serializing_if = "Option::is_none")]
    journal: Option<Vec<CoSaveJournalEntry>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    journal_overflow: Option<u64>,
}

fn collect_mod_keys(store: &CoSaveStore) -> BTreeMap<String, BTreeMap<String, Vec<u8>>> {
    let mut by_mod: BTreeMap<String, BTreeMap<String, Vec<u8>>> = BTreeMap::new();
    for (full_key, val) in store.entries() {
        if let Some((mod_id, slug)) = full_key.split_once(':') {
            by_mod
                .entry(mod_id.to_owned())
                .or_default()
                .insert(slug.to_owned(), val.clone());
        }
    }
    for ((actor, mod_id, slug), val) in store.actor_entries() {
        by_mod
            .entry(mod_id.clone())
            .or_default()
            .insert(format!("actor:{actor}/{slug}"), val.clone());
    }
    by_mod
}

fn cmd_diff(
    older: &Path,
    newer: &Path,
    force_journal: bool,
    json: bool,
) -> Result<ExitCode, String> {
    let newer_store = CoSaveStore::load_from_file(newer)
        .map_err(|e| format!("failed to load newer co-save '{}': {e}", newer.display()))?;

    // F-24: when the older file is missing (or --journal is requested), show the newer file's
    // embedded bounded change journal.
    if force_journal || !older.exists() {
        let entries = newer_store.journal().to_vec();
        let overflow = newer_store.journal_overflow();
        let report = SaveDiffReport {
            mode: "journal",
            older: older.display().to_string(),
            newer: newer.display().to_string(),
            mods: Vec::new(),
            journal: Some(entries.clone()),
            journal_overflow: Some(overflow),
        };
        if json {
            println!(
                "{}",
                serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
            );
        } else {
            println!(
                "Change journal for {} ({} entries, {} overflow):",
                newer.display(),
                entries.len(),
                overflow
            );
            if entries.is_empty() {
                println!("  (journal is empty)");
            } else {
                for e in &entries {
                    println!(
                        "  [frame {}] {} {} {} ({} bytes)",
                        e.frame,
                        e.mod_id,
                        e.op.as_str(),
                        e.key,
                        e.size
                    );
                }
            }
        }
        return Ok(ExitCode::SUCCESS);
    }

    let older_store = CoSaveStore::load_from_file(older)
        .map_err(|e| format!("failed to load older co-save '{}': {e}", older.display()))?;
    let old_map = collect_mod_keys(&older_store);
    let new_map = collect_mod_keys(&newer_store);

    let mut all_mods: BTreeSet<&str> = BTreeSet::new();
    all_mods.extend(old_map.keys().map(String::as_str));
    all_mods.extend(new_map.keys().map(String::as_str));

    let mut groups = Vec::new();
    for mod_id in all_mods {
        let old_keys = old_map.get(mod_id);
        let new_keys = new_map.get(mod_id);
        let mut key_set: BTreeSet<&str> = BTreeSet::new();
        if let Some(m) = old_keys {
            key_set.extend(m.keys().map(String::as_str));
        }
        if let Some(m) = new_keys {
            key_set.extend(m.keys().map(String::as_str));
        }
        let mut changes = Vec::new();
        for key in key_set {
            let ov = old_keys.and_then(|m| m.get(key));
            let nv = new_keys.and_then(|m| m.get(key));
            match (ov, nv) {
                (None, Some(n)) => changes.push(KeyDiffEntry {
                    key: key.to_owned(),
                    kind: DiffKind::Added,
                    old_size: None,
                    new_size: Some(n.len()),
                    old_preview: None,
                    new_preview: Some(preview_value(n)),
                }),
                (Some(o), None) => changes.push(KeyDiffEntry {
                    key: key.to_owned(),
                    kind: DiffKind::Removed,
                    old_size: Some(o.len()),
                    new_size: None,
                    old_preview: Some(preview_value(o)),
                    new_preview: None,
                }),
                (Some(o), Some(n)) if o != n => changes.push(KeyDiffEntry {
                    key: key.to_owned(),
                    kind: DiffKind::Changed,
                    old_size: Some(o.len()),
                    new_size: Some(n.len()),
                    old_preview: Some(preview_value(o)),
                    new_preview: Some(preview_value(n)),
                }),
                _ => {}
            }
        }
        if !changes.is_empty() {
            groups.push(ModDiffGroup {
                mod_id: mod_id.to_owned(),
                changes,
            });
        }
    }

    let report = SaveDiffReport {
        mode: "diff",
        older: older.display().to_string(),
        newer: newer.display().to_string(),
        mods: groups,
        journal: None,
        journal_overflow: None,
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else if report.mods.is_empty() {
        println!(
            "No key differences between {} and {}.",
            older.display(),
            newer.display()
        );
    } else {
        println!("Diff {} -> {}:", older.display(), newer.display());
        for grp in &report.mods {
            println!("  Mod '{}':", grp.mod_id);
            for ch in &grp.changes {
                match ch.kind {
                    DiffKind::Added => println!(
                        "    + {} ({} bytes: {})",
                        ch.key,
                        ch.new_size.unwrap_or(0),
                        ch.new_preview.as_deref().unwrap_or("")
                    ),
                    DiffKind::Removed => println!(
                        "    - {} ({} bytes: {})",
                        ch.key,
                        ch.old_size.unwrap_or(0),
                        ch.old_preview.as_deref().unwrap_or("")
                    ),
                    DiffKind::Changed => println!(
                        "    ~ {} ({} -> {} bytes: {} -> {})",
                        ch.key,
                        ch.old_size.unwrap_or(0),
                        ch.new_size.unwrap_or(0),
                        ch.old_preview.as_deref().unwrap_or(""),
                        ch.new_preview.as_deref().unwrap_or("")
                    ),
                }
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[derive(Debug, Serialize)]
struct SaveVerifyReport {
    cosave: String,
    ok: bool,
    format_version: Option<u16>,
    header_crc_ok: bool,
    body_crc_ok: bool,
    pairing_status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_save_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    actual_save_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

fn cmd_verify(cosave: &Path, save: Option<&Path>, json: bool) -> Result<ExitCode, String> {
    let header_res = CoSaveStore::read_header_from_file(cosave);
    let header: CoSaveHeader = match header_res {
        Ok(h) => h,
        Err(err) => {
            let report = SaveVerifyReport {
                cosave: cosave.display().to_string(),
                ok: false,
                format_version: None,
                header_crc_ok: false,
                body_crc_ok: false,
                pairing_status: "invalid_header",
                expected_save_hash: None,
                actual_save_hash: None,
                error: Some(err.to_string()),
            };
            print_verify(&report, json)?;
            return Ok(ExitCode::from(1));
        }
    };

    if let Err(err) = CoSaveStore::load_from_file(cosave) {
        let report = SaveVerifyReport {
            cosave: cosave.display().to_string(),
            ok: false,
            format_version: Some(header.version),
            header_crc_ok: true,
            body_crc_ok: false,
            pairing_status: "invalid_body",
            expected_save_hash: hex_opt(header.save_hash),
            actual_save_hash: None,
            error: Some(err.to_string()),
        };
        print_verify(&report, json)?;
        return Ok(ExitCode::from(1));
    }

    let (ok, pairing_status, actual_save_hash, error) = match save {
        None => (
            true,
            if header.is_pending() {
                "pending"
            } else if header.save_hash.is_some() {
                "bound_not_checked"
            } else {
                "unbound"
            },
            None,
            None,
        ),
        Some(save_path) => match hash_file_sha256(save_path) {
            Err(err) => (
                false,
                "save_unreadable",
                None,
                Some(format!("failed to hash '{}': {err}", save_path.display())),
            ),
            Ok(actual) => {
                let actual_hex = hex_bytes(&actual);
                match header.save_hash {
                    Some(expected) if expected == actual => {
                        (true, "paired", Some(actual_hex), None)
                    }
                    Some(_) => (
                        false,
                        "hash_mismatch",
                        Some(actual_hex),
                        Some("game save SHA-256 does not match co-save header".to_owned()),
                    ),
                    None if header.is_pending() => (
                        false,
                        "pending",
                        Some(actual_hex),
                        Some("co-save is marked pending and has no bound save hash".to_owned()),
                    ),
                    None => (
                        false,
                        "unbound",
                        Some(actual_hex),
                        Some("co-save header has no bound save hash".to_owned()),
                    ),
                }
            }
        },
    };

    let report = SaveVerifyReport {
        cosave: cosave.display().to_string(),
        ok,
        format_version: Some(header.version),
        header_crc_ok: true,
        body_crc_ok: true,
        pairing_status,
        expected_save_hash: hex_opt(header.save_hash),
        actual_save_hash,
        error,
    };
    print_verify(&report, json)?;
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

fn print_verify(report: &SaveVerifyReport, json: bool) -> Result<(), String> {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(report).map_err(|e| e.to_string())?
        );
    } else {
        let verdict = if report.ok { "OK" } else { "FAIL" };
        println!(
            "[{verdict}] {} (FXCS v{}, header_crc={}, body_crc={}, pairing={})",
            report.cosave,
            report.format_version.unwrap_or(0),
            report.header_crc_ok,
            report.body_crc_ok,
            report.pairing_status
        );
        if let Some(ref err) = report.error {
            println!("  Error: {err}");
        }
    }
    Ok(())
}

#[derive(Debug, Serialize)]
struct ParkedModRow {
    mod_id: String,
    schema_version: u32,
    last_seen: u64,
    total_bytes: usize,
}

#[derive(Debug, Serialize)]
struct SaveParkReport {
    path: String,
    parked: Vec<ParkedModRow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dropped_mod: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dropped_entries: Option<usize>,
}

fn cmd_park(file: &Path, drop_mod: Option<&str>, json: bool) -> Result<ExitCode, String> {
    let mut store = CoSaveStore::load_from_file(file)
        .map_err(|e| format!("failed to load co-save '{}': {e}", file.display()))?;

    let (dropped_mod, dropped_entries) = if let Some(target_mod) = drop_mod {
        if !store.is_mod_parked(target_mod) {
            return Err(format!(
                "mod '{target_mod}' is not marked parked in '{}'",
                file.display()
            ));
        }
        let removed = store.drop_mod_data(target_mod);
        store
            .save_to_file(file)
            .map_err(|e| format!("failed to save updated co-save '{}': {e}", file.display()))?;
        (Some(target_mod.to_owned()), Some(removed))
    } else {
        (None, None)
    };

    let parked: Vec<ParkedModRow> = store
        .mod_ledger()
        .iter()
        .filter(|(_, e)| e.parked)
        .map(|(m, e)| ParkedModRow {
            total_bytes: store.mod_total_bytes(m),
            mod_id: m.clone(),
            schema_version: e.schema_version,
            last_seen: e.last_seen,
        })
        .collect();

    let report = SaveParkReport {
        path: file.display().to_string(),
        parked,
        dropped_mod,
        dropped_entries,
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        if let Some(ref dropped) = report.dropped_mod {
            println!(
                "Dropped parked mod '{}' ({} entries) from {}.",
                dropped,
                report.dropped_entries.unwrap_or(0),
                report.path
            );
        }
        if report.parked.is_empty() {
            println!("No parked mods in {}.", report.path);
        } else {
            println!("Parked mods in {}:", report.path);
            for p in &report.parked {
                println!(
                    "  - {} (schema v{}, {} bytes, last_seen={})",
                    p.mod_id, p.schema_version, p.total_bytes, p.last_seen
                );
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[derive(Debug, Serialize)]
struct SaveMigrateErrorRow {
    mod_id: String,
    error: String,
}

#[derive(Debug, Serialize)]
struct SaveMigrateReport {
    schema: &'static str,
    cosave: String,
    mods_dir: String,
    dry_run: bool,
    ok: bool,
    migrated_mods: usize,
    reports: Vec<ModMigrationReport>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    errors: Vec<SaveMigrateErrorRow>,
}

/// The co-save to work on: `file` itself, or the co-save of the game save `file` in the
/// installation at `mods_dir` (or beside the save, where test versions kept it).
fn resolve_cosave_target(file: &Path, mods_dir: &Path) -> PathBuf {
    let is_cosave = file
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(fablex_sdk::COSAVE_EXTENSION));
    if is_cosave {
        return file.to_path_buf();
    }
    let beside = || Some(cosave_path_for_save(file)).filter(|path| path.is_file());
    CoSaveFolder::new(mods_dir)
        .find(file)
        .or_else(beside)
        .unwrap_or_else(|| file.to_path_buf())
}

fn cmd_migrate(
    file: &Path,
    mods_dir: &Path,
    dry_run: bool,
    json: bool,
) -> Result<ExitCode, String> {
    let cosave_path = resolve_cosave_target(file, mods_dir);
    let original = CoSaveStore::load_from_file(&cosave_path)
        .map_err(|e| format!("failed to load co-save '{}': {e}", cosave_path.display()))?;
    // Player-disabled mods don't run, so their data is not migrated (the runtime would not either).
    let (player_disabled, _) = super::bisect::load_disabled_mods(mods_dir);
    let outcome = check_mods_dir(
        mods_dir,
        &SceneCheckOptions {
            excluded_mods: player_disabled,
            ..SceneCheckOptions::default()
        },
    );

    let mut working = original;
    let mut reports = Vec::new();
    let mut errors = Vec::new();
    let mut migrated_mods = 0usize;

    for resolved in &outcome.resolved_mods {
        let target_schema = resolved.manifest.cosave.map_or(1, |c| c.schema.max(1));
        // Same rule as the runtime: only mods that declare `cosave.migrations` are migrated
        // here. A mod with `cosave.schema > 1` and no steps upgrades its data in its own code.
        if resolved.manifest.cosave_migrations.is_empty() || target_schema <= 1 {
            continue;
        }
        match working.migrate_mod_schema(
            &resolved.mod_id,
            target_schema,
            &resolved.manifest.cosave_migrations,
        ) {
            Ok(rep) => {
                if rep.status == ModMigrationStatus::Migrated {
                    migrated_mods += 1;
                }
                reports.push(rep);
            }
            Err(err) => {
                errors.push(SaveMigrateErrorRow {
                    mod_id: resolved.mod_id.clone(),
                    error: err.to_string(),
                });
            }
        }
    }

    let ok = errors.is_empty();
    if ok && !dry_run && migrated_mods > 0 {
        working.save_to_file(&cosave_path).map_err(|e| {
            format!(
                "failed writing migrated co-save '{}': {e}",
                cosave_path.display()
            )
        })?;
    }

    let report = SaveMigrateReport {
        schema: "fablex.save-migrate/1",
        cosave: cosave_path.display().to_string(),
        mods_dir: mods_dir.display().to_string(),
        dry_run,
        ok,
        migrated_mods,
        reports,
        errors,
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else if !report.ok {
        println!(
            "[FAIL] Co-save migration aborted for {} (no changes written):",
            report.cosave
        );
        for e in &report.errors {
            println!("  - {}: {}", e.mod_id, e.error);
        }
    } else {
        println!(
            "[OK] {}{} ({} mod(s) migrated)",
            report.cosave,
            if dry_run { " [dry-run]" } else { "" },
            report.migrated_mods
        );
        for r in &report.reports {
            if r.status == ModMigrationStatus::Migrated {
                println!(
                    "  - {}: v{} -> v{} ({} step(s), {} entries changed)",
                    r.mod_id, r.from_schema, r.to_schema, r.steps_applied, r.entries_changed
                );
            }
        }
    }

    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

fn unix_secs_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn paired_save_for_cosave(cosave: &Path) -> Option<PathBuf> {
    if let Some(save) = CoSaveFolder::save_of(cosave) {
        return Some(save);
    }
    let name = cosave.file_name()?.to_str()?;
    let lower = name.to_ascii_lowercase();
    let suffix = format!(".{}", fablex_sdk::COSAVE_EXTENSION);
    if lower.ends_with(&suffix) && name.len() > suffix.len() {
        let stem = &name[..name.len() - suffix.len()];
        Some(cosave.with_file_name(stem))
    } else {
        None
    }
}

fn infer_restore_destination(backup: &Path) -> Result<PathBuf, String> {
    let name = backup
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("cannot infer destination from '{}'", backup.display()))?;
    let lower = name.to_ascii_lowercase();
    if let Some((prefix_len, _)) = lower
        .rsplit_once(".fablex.bak.")
        .filter(|(_, suffix)| !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()))
        .map(|(head, tail)| (head.len(), tail))
    {
        let restored_name = format!("{}.{}", &name[..prefix_len], fablex_sdk::COSAVE_EXTENSION);
        return Ok(backup.with_file_name(restored_name));
    }
    if lower.ends_with(".fablex.bak") {
        let head_len = name.len() - ".bak".len();
        return Ok(backup.with_file_name(&name[..head_len]));
    }
    Err(format!(
        "cannot infer destination .fablex path from '{}' (pass --to <PATH>)",
        backup.display()
    ))
}

#[derive(Debug, Serialize)]
struct SaveBackupReport {
    schema: &'static str,
    ok: bool,
    source: String,
    backup: String,
    bytes: usize,
    sha256: String,
    format_version: u16,
    checkpoint: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    paired_save_backup: Option<String>,
}

fn cmd_backup(
    file: &Path,
    out: Option<&Path>,
    include_save: bool,
    json: bool,
) -> Result<ExitCode, String> {
    let cosave_path = resolve_cosave_target(file, Path::new("FableExtMods"));
    let header = CoSaveStore::read_header_from_file(&cosave_path).map_err(|e| {
        format!(
            "refusing to back up invalid co-save '{}': {e}",
            cosave_path.display()
        )
    })?;
    let _ = CoSaveStore::load_from_file(&cosave_path).map_err(|e| {
        format!(
            "refusing to back up corrupt co-save '{}': {e}",
            cosave_path.display()
        )
    })?;

    let bytes = fs::read(&cosave_path)
        .map_err(|e| format!("failed reading '{}': {e}", cosave_path.display()))?;
    let digest = hash_file_sha256(&cosave_path)
        .map_err(|e| format!("failed hashing '{}': {e}", cosave_path.display()))?;
    let ts = unix_secs_now();

    let dest = match out {
        Some(p) if p.is_dir() => {
            let fname = cosave_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("save.fablex");
            p.join(format!("{fname}.bak.{ts}"))
        }
        Some(p) => p.to_path_buf(),
        None => {
            let fname = cosave_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("save.fablex");
            cosave_path.with_file_name(format!("{fname}.bak.{ts}"))
        }
    };
    if let Some(parent) = dest.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed creating '{}': {e}", parent.display()))?;
    }
    write_atomic(&dest, &bytes)?;

    let mut paired_save_backup = None;
    if include_save {
        if let Some(save_path) = paired_save_for_cosave(&cosave_path).filter(|p| p.is_file()) {
            let save_bytes = fs::read(&save_path)
                .map_err(|e| format!("failed reading save '{}': {e}", save_path.display()))?;
            let save_name = save_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("save");
            let save_dest = dest
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."))
                .join(format!("{save_name}.bak.{ts}"));
            write_atomic(&save_dest, &save_bytes)?;
            paired_save_backup = Some(save_dest.display().to_string());
        }
    }

    let report = SaveBackupReport {
        schema: "fablex.save-backup/1",
        ok: true,
        source: cosave_path.display().to_string(),
        backup: dest.display().to_string(),
        bytes: bytes.len(),
        sha256: hex_bytes(&digest),
        format_version: header.version,
        checkpoint: header.checkpoint,
        paired_save_backup,
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "[OK] Backed up {} -> {} ({} bytes, FXCS v{}, checkpoint {})",
            report.source, report.backup, report.bytes, report.format_version, report.checkpoint
        );
        if let Some(ref sb) = report.paired_save_backup {
            println!("  Paired game save backup: {sb}");
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[derive(Debug, Serialize)]
struct SaveRestoreReport {
    schema: &'static str,
    ok: bool,
    backup: String,
    restored_to: String,
    format_version: u16,
    checkpoint: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    previous_backup: Option<String>,
    save_hash_status: &'static str,
}

fn cmd_restore(
    backup: &Path,
    to: Option<&Path>,
    force: bool,
    json: bool,
) -> Result<ExitCode, String> {
    let header = CoSaveStore::read_header_from_file(backup)
        .map_err(|e| format!("backup '{}' has an invalid header: {e}", backup.display()))?;
    let _ = CoSaveStore::load_from_file(backup).map_err(|e| {
        format!(
            "backup '{}' failed body CRC validation: {e}",
            backup.display()
        )
    })?;

    let dest = match to {
        Some(p) => p.to_path_buf(),
        None => infer_restore_destination(backup)?,
    };

    let save_hash_status = if let Some(save_path) =
        paired_save_for_cosave(&dest).filter(|p| p.is_file())
    {
        match (header.save_hash, hash_file_sha256(&save_path)) {
            (Some(expected), Ok(actual)) if expected == actual => "matched",
            (Some(_), Ok(_)) => {
                if !force {
                    return Err(format!(
                        "backup '{}' is bound to a different save hash than '{}' (pass --force to restore anyway)",
                        backup.display(),
                        save_path.display()
                    ));
                }
                "mismatched_forced"
            }
            (None, _) => "unbound",
            (Some(_), Err(_)) => "save_unreadable",
        }
    } else {
        "no_paired_save"
    };

    let bytes =
        fs::read(backup).map_err(|e| format!("failed reading '{}': {e}", backup.display()))?;
    if let Some(parent) = dest.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed creating '{}': {e}", parent.display()))?;
    }

    let previous_backup = if dest.is_file() && dest != backup {
        let prev_bytes = fs::read(&dest)
            .map_err(|e| format!("failed reading existing '{}': {e}", dest.display()))?;
        let ts = unix_secs_now();
        let fname = dest
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("save.fablex");
        let safety_path = dest.with_file_name(format!("{fname}.bak.{ts}"));
        write_atomic(&safety_path, &prev_bytes)?;
        Some(safety_path.display().to_string())
    } else {
        None
    };

    write_atomic(&dest, &bytes)?;

    let report = SaveRestoreReport {
        schema: "fablex.save-restore/1",
        ok: true,
        backup: backup.display().to_string(),
        restored_to: dest.display().to_string(),
        format_version: header.version,
        checkpoint: header.checkpoint,
        previous_backup,
        save_hash_status,
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "[OK] Restored {} -> {} (FXCS v{}, checkpoint {}, save_hash={})",
            report.backup,
            report.restored_to,
            report.format_version,
            report.checkpoint,
            report.save_hash_status
        );
        if let Some(ref prev) = report.previous_backup {
            println!("  Preserved previous file at: {prev}");
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[derive(Debug, Serialize)]
struct RecoverAction {
    kind: &'static str,
    target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    applied: bool,
    detail: String,
}

#[derive(Debug, Serialize)]
struct RecoverSlotSummary {
    cosave: String,
    status: &'static str,
    valid_backups: Vec<String>,
}

#[derive(Debug, Serialize)]
struct SaveRecoverReport {
    schema: &'static str,
    save_dir: String,
    apply: bool,
    ok: bool,
    slots: Vec<RecoverSlotSummary>,
    actions: Vec<RecoverAction>,
}

fn parse_rolling_backup_base(file_name: &str) -> Option<String> {
    let lower = file_name.to_ascii_lowercase();
    if let Some((head, tail)) = lower.rsplit_once(".fablex.bak.") {
        if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) {
            let orig_head = &file_name[..head.len()];
            return Some(format!("{orig_head}.{}", fablex_sdk::COSAVE_EXTENSION));
        }
    }
    if lower.ends_with(".fablex.bak") {
        let head_len = file_name.len() - ".bak".len();
        return Some(file_name[..head_len].to_owned());
    }
    None
}

fn cmd_recover(save_dir: &Path, apply: bool, json: bool) -> Result<ExitCode, String> {
    if !save_dir.is_dir() {
        return Err(format!(
            "save directory '{}' does not exist or is not a directory",
            save_dir.display()
        ));
    }

    let mut backups_by_cosave: BTreeMap<PathBuf, Vec<(u64, u64, PathBuf)>> = BTreeMap::new();
    let mut cosaves_seen: BTreeSet<PathBuf> = BTreeSet::new();
    let mut stale_tmps: Vec<PathBuf> = Vec::new();
    let mut pending_files: Vec<PathBuf> = Vec::new();

    let mut entries = Vec::new();
    for entry in fs::read_dir(save_dir)
        .map_err(|e| format!("failed reading '{}': {e}", save_dir.display()))?
        .flatten()
    {
        let path = entry.path();
        if path.is_dir() {
            // `FableExtMods/_saves` has a folder for each folder with game saves.
            entries.extend(
                fs::read_dir(&path)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| e.path()),
            );
        } else {
            entries.push(path);
        }
    }
    entries.retain(|path| path.is_file());
    entries.sort();

    for path in entries {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if let Some(base) = parse_rolling_backup_base(name) {
            let base = path.with_file_name(base);
            cosaves_seen.insert(base.clone());
            if let Ok(hdr) = CoSaveStore::read_header_from_file(&path) {
                if CoSaveStore::load_from_file(&path).is_ok() {
                    backups_by_cosave.entry(base).or_default().push((
                        hdr.written_unix_ms,
                        hdr.checkpoint,
                        path,
                    ));
                }
            }
        } else if lower.ends_with(".fablex") {
            cosaves_seen.insert(path);
        } else if lower.ends_with(".fablex.tmp") {
            stale_tmps.push(path);
        } else if lower.ends_with(".fablex.pending") {
            pending_files.push(path);
        }
    }

    let mut slots = Vec::new();
    let mut actions = Vec::new();

    for cosave_path in cosaves_seen {
        let cosave_name = cosave_path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        let mut candidates = backups_by_cosave.remove(&cosave_path).unwrap_or_default();
        // Sort newest-first by written_unix_ms, then checkpoint, then path.
        candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        let valid_backups: Vec<String> = candidates
            .iter()
            .map(|(_, _, p)| p.display().to_string())
            .collect();

        let (status, needs_restore) = if !cosave_path.is_file() {
            ("missing_primary", !candidates.is_empty())
        } else if CoSaveStore::read_header_from_file(&cosave_path).is_ok()
            && CoSaveStore::load_from_file(&cosave_path).is_ok()
        {
            ("healthy", false)
        } else {
            ("corrupt_primary", true)
        };

        if needs_restore {
            if let Some((_, _, newest_bak)) = candidates.first() {
                let mut did_apply = false;
                if apply {
                    if cosave_path.is_file() {
                        let corrupt_dest =
                            fablex_sdk::numbered_backup_names(&cosave_path, "fablex.corrupt")
                                .find(|name| fs::symlink_metadata(name).is_err())
                                .ok_or("no free backup name")?;
                        fs::rename(&cosave_path, &corrupt_dest).map_err(|e| {
                            format!("failed to keep '{}': {e}", cosave_path.display())
                        })?;
                    }
                    let data = fs::read(newest_bak).map_err(|e| {
                        format!("failed reading backup '{}': {e}", newest_bak.display())
                    })?;
                    write_atomic(&cosave_path, &data)?;
                    did_apply = true;
                }
                actions.push(RecoverAction {
                    kind: "restore_from_backup",
                    target: cosave_path.display().to_string(),
                    source: Some(newest_bak.display().to_string()),
                    applied: did_apply,
                    detail: format!(
                        "{status}: restore newest valid rolling backup '{}'",
                        newest_bak.display()
                    ),
                });
            } else {
                actions.push(RecoverAction {
                    kind: "unrecoverable",
                    target: cosave_path.display().to_string(),
                    source: None,
                    applied: false,
                    detail: format!(
                        "{status}: no valid .fablex.bak.<N> rolling backup found for '{cosave_name}'"
                    ),
                });
            }
        }

        slots.push(RecoverSlotSummary {
            cosave: cosave_path.display().to_string(),
            status,
            valid_backups,
        });
    }

    for tmp in stale_tmps {
        let mut did_apply = false;
        if apply {
            fs::remove_file(&tmp)
                .map_err(|e| format!("failed removing stale temp '{}': {e}", tmp.display()))?;
            did_apply = true;
        }
        actions.push(RecoverAction {
            kind: "remove_stale_tmp",
            target: tmp.display().to_string(),
            source: None,
            applied: did_apply,
            detail: "Leftover temporary co-save write artifact".to_owned(),
        });
    }

    for pending in pending_files {
        let valid = CoSaveStore::read_header_from_file(&pending).is_ok()
            && CoSaveStore::load_from_file(&pending).is_ok();
        actions.push(RecoverAction {
            kind: if valid {
                "pending_present"
            } else {
                "pending_corrupt"
            },
            target: pending.display().to_string(),
            source: None,
            applied: false,
            detail: if valid {
                "Valid pending co-save waiting for runtime adoption on next save load".to_owned()
            } else {
                "Corrupt pending co-save file".to_owned()
            },
        });
    }

    let ok = !actions.iter().any(|a| a.kind == "unrecoverable");
    let report = SaveRecoverReport {
        schema: "fablex.save-recover/1",
        save_dir: save_dir.display().to_string(),
        apply,
        ok,
        slots,
        actions,
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "Co-save recovery scan ({}, apply={}): {} slot(s), {} action(s)",
            report.save_dir,
            report.apply,
            report.slots.len(),
            report.actions.len()
        );
        for slot in &report.slots {
            println!(
                "  - {} [{}] ({} valid backup(s))",
                slot.cosave,
                slot.status,
                slot.valid_backups.len()
            );
        }
        for act in &report.actions {
            let tag = if act.applied { "APPLIED" } else { "PLANNED" };
            println!("  [{tag}] {}: {} ({})", act.kind, act.target, act.detail);
        }
        if !apply && !report.actions.is_empty() {
            println!("Re-run with --apply to execute safe recovery actions.");
        }
    }

    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}
