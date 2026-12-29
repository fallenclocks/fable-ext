//! `fablex addrlib`: validate, scan and regenerate the address library ID table.
//!
//! `scan` and `regen` read a game EXE from local disk. Their outputs contain only ID
//! names, RVAs and signature indices, never bytes from the EXE.

mod evidence;
mod merge;
mod preview;
mod readiness;

use std::fmt::Write as _;
use std::path::Path;
use std::process::ExitCode;

use fablex_addrlib::testing::{sample_game, sample_table_json};
use std::collections::BTreeMap;

use fablex_addrlib::{
    catalog, discover, patch, regenerate, registered, resolve, Accept, ApplyPolicy, BuildEntry,
    CodeState, IdEntry, IdKind, IdTable, NewBuild, PatchOptions, PeImage, ResolveOptions,
    ResolvedSource, Rva, Signature,
};
use sha2::{Digest, Sha256};

use crate::cli::{AddrlibArgs, AddrlibCommand};

/// Exit code for `regen` when at least one ID is broken.
pub const EXIT_BROKEN_IDS: u8 = 2;

/// What `find --self-check --json` prints.
#[derive(serde::Serialize)]
struct SelfCheckOutput<'a> {
    #[serde(flatten)]
    report: &'a discover::SelfCheckReport,
    /// The code is packed or encrypted on disk, whatever else the check found.
    code_unreadable: bool,
}

/// Schema identifier for Appendix B.10 canary reports (`§8.4`, `F-82`).
pub const CANARY_REPORT_SCHEMA: &str = "fablex.canary-report/1";

/// Required check IDs that every passing canary report must include (`§8.4`, Appendix B.10).
pub const REQUIRED_CANARY_CHECKS: &[&str] = &[
    "ids.resolve_all",
    "hero.health.read",
    "gold.adjust_round_trip",
    "vfs.override_served",
];

/// One check row inside a [`CanaryReport`] (Appendix B.10).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CanaryCheck {
    /// Stable check identifier (e.g. `"ids.resolve_all"`).
    pub id: String,
    /// Whether this check passed.
    pub passed: bool,
    /// Optional human-readable detail (e.g. `"212 of 212"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Appendix B.10 canary report (`fablex.canary-report/1`). Contains zero game data.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CanaryReport {
    /// Must equal [`CANARY_REPORT_SCHEMA`].
    pub schema: String,
    /// Lowercase 64-hex SHA-256 of the verified game executable.
    pub exe_sha256: String,
    /// Lowercase `"sha256:<64hex>"` digest of the exact `fablex-ids.json` file bytes.
    pub table_digest: String,
    /// Overall pass/fail verdict.
    pub passed: bool,
    /// Individual check outcomes.
    pub checks: Vec<CanaryCheck>,
}

/// Verifies a [`CanaryReport`] against `table_path` and optional `expected_exe_sha256`.
pub fn verify_canary_report(
    table_path: &Path,
    report_path: &Path,
    expected_exe_sha256: Option<&str>,
) -> Result<CanaryReport, String> {
    let table_bytes = read(table_path)?;
    let table = parse_table(table_path, &table_bytes)?;
    verify_snapshot(
        table_path,
        &table,
        &table_bytes,
        report_path,
        expected_exe_sha256,
    )
}

fn parse_table(path: &Path, bytes: &[u8]) -> Result<IdTable, String> {
    let text = std::str::from_utf8(bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    IdTable::from_json(text).map_err(|e| format!("{}: {e}", path.display()))
}

fn verify_snapshot(
    table_path: &Path,
    table: &IdTable,
    table_bytes: &[u8],
    report_path: &Path,
    expected_exe_sha256: Option<&str>,
) -> Result<CanaryReport, String> {
    let report_bytes = read(report_path)?;
    verify_report_bytes(
        table_path,
        table,
        table_bytes,
        &report_bytes,
        expected_exe_sha256,
    )
}

fn verify_report_bytes(
    table_path: &Path,
    table: &IdTable,
    table_bytes: &[u8],
    report_bytes: &[u8],
    expected_exe_sha256: Option<&str>,
) -> Result<CanaryReport, String> {
    let actual_table_digest = format!("sha256:{}", sha256_hex(table_bytes));
    let report: CanaryReport = serde_json::from_slice(report_bytes)
        .map_err(|e| format!("invalid canary report JSON: {e}"))?;

    if report.schema != CANARY_REPORT_SCHEMA {
        return Err(format!(
            "unsupported canary report schema '{}' (expected '{CANARY_REPORT_SCHEMA}')",
            report.schema
        ));
    }
    if report.table_digest != actual_table_digest {
        return Err(format!(
            "canary report table_digest mismatch: report has '{}', table '{}' has '{actual_table_digest}'",
            report.table_digest,
            table_path.display()
        ));
    }
    if !fablex_addrlib::table::is_valid_sha256(&report.exe_sha256) {
        return Err(format!(
            "canary report exe_sha256 '{}' is not a valid lowercase 64-hex SHA-256",
            report.exe_sha256
        ));
    }
    if let Some(expected) = expected_exe_sha256 {
        if !report.exe_sha256.eq_ignore_ascii_case(expected) {
            return Err(format!(
                "canary report exe_sha256 '{}' does not match required build '{expected}'",
                report.exe_sha256
            ));
        }
    }
    if !table.builds.contains_key(&report.exe_sha256) {
        return Err(format!(
            "canary report exe_sha256 '{}' is not listed in '{}'",
            report.exe_sha256,
            table_path.display()
        ));
    }
    if !report.passed {
        return Err("canary report has passed=false".to_owned());
    }
    for req_id in REQUIRED_CANARY_CHECKS {
        let Some(check) = report.checks.iter().find(|c| c.id == *req_id) else {
            return Err(format!(
                "canary report is missing required check '{req_id}'"
            ));
        };
        if !check.passed {
            return Err(format!(
                "canary check '{req_id}' failed{}",
                check
                    .detail
                    .as_deref()
                    .map(|d| format!(": {d}"))
                    .unwrap_or_default()
            ));
        }
    }
    if let Some(failed) = report.checks.iter().find(|c| !c.passed) {
        return Err(format!("canary check '{}' failed", failed.id));
    }
    Ok(report)
}

/// Lowercase hex SHA-256 of `bytes`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("failed to read {}: {e}", path.display()))
}

fn load_table(path: &Path) -> Result<IdTable, String> {
    IdTable::load(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn write_text(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    std::fs::write(path, text).map_err(|e| format!("failed to write {}: {e}", path.display()))
}

/// The DLL that `file` is, as the ID table names it, or `None` for an EXE.
pub(super) fn module_of(file: &Path) -> Option<String> {
    let name = file.file_name()?.to_str()?.to_lowercase();
    fablex_addrlib::table::is_valid_module_name(&name).then_some(name)
}

/// [`table_for`] for a command that needs IDs: an error when the table has none in the DLL.
fn table_with_ids_for(table: &IdTable, file: &Path) -> Result<IdTable, String> {
    let part = table_for(table.clone(), file);
    match module_of(file) {
        Some(module) if part.ids.is_empty() => {
            let modules: Vec<&str> = table.modules().into_iter().collect();
            Err(format!(
                "the table has no IDs in {module}. DLLs it names: {}",
                if modules.is_empty() {
                    "none".to_owned()
                } else {
                    modules.join(", ")
                }
            ))
        }
        _ => Ok(part),
    }
}

/// The table to use with `file`: all of it for an EXE, and the DLL's part for a DLL.
pub(super) fn table_for(table: IdTable, file: &Path) -> IdTable {
    match module_of(file) {
        None => table,
        Some(module) => table.part(&module),
    }
}

/// Writes `changed`, made from [`table_for`] with `file`, back into `table`, read from `path`.
fn write_back(path: &Path, table: &IdTable, file: &Path, changed: IdTable) -> Result<(), String> {
    let whole = match module_of(file) {
        None => changed,
        Some(module) => table
            .with_part(&module, changed)
            .map_err(|e| e.to_string())?,
    };
    write_text(path, &whole.to_json().map_err(|e| e.to_string())?)
}

/// Runs `fablex addrlib`.
pub fn execute(args: &AddrlibArgs) -> Result<ExitCode, String> {
    match &args.command {
        AddrlibCommand::PreviewReview {
            table,
            exe,
            bundle,
            selection,
            review,
        } => {
            let candidate = preview::convert(
                load_table(table)?,
                &read(exe)?,
                &read(bundle)?,
                &read(selection)?,
                &read(review)?,
            )?;
            print_json(&candidate)?;
            Ok(ExitCode::SUCCESS)
        }
        AddrlibCommand::RecordEvidence {
            table,
            exe,
            report,
            trials,
            reviewed_semantics,
            out,
        } => {
            evidence::record(table, exe, report, trials, *reviewed_semantics, out)?;
            Ok(ExitCode::SUCCESS)
        }
        AddrlibCommand::VerifyRelease {
            table,
            canaries,
            evidence,
        } => {
            evidence::verify(table, canaries, evidence)?;
            Ok(ExitCode::SUCCESS)
        }
        AddrlibCommand::Readiness {
            table,
            exe,
            report,
            json,
        } => readiness::run(table, exe.as_deref(), report.as_deref(), *json),
        AddrlibCommand::Validate { table, exe } => {
            let whole = load_table(table)?;
            if let Some(exe_path) = exe {
                let t = table_with_ids_for(&whole, exe_path)?;
                let bytes = read(exe_path)?;
                let image = PeImage::from_file_bytes(&bytes).map_err(|e| e.to_string())?;
                let sha = sha256_hex(&bytes);
                let build = t.builds.get(&sha).ok_or("No exact build for this EXE. Run addrlib scan and review addrlib regen before validating offsets.")?;
                if build.offsets.is_empty() && t.ids.values().any(|e| e.module.is_none()) {
                    return Err("No recorded offsets for this EXE. Review sync-preview or addrlib regen first.".into());
                }
                let mut bad_rows = Vec::new();
                for (id, rva) in &build.offsets {
                    if let Some(entry) = t.ids.get(id) {
                        if let Err(why) = entry.kind.check(&image, *rva) {
                            bad_rows.push(format!("{id} ({rva}): {why}"));
                        }
                    }
                }
                if !bad_rows.is_empty() {
                    return Err(format!(
                        "{} listed offset(s) failed PE validation on {}:\n  {}",
                        bad_rows.len(),
                        exe_path.display(),
                        bad_rows.join("\n  ")
                    ));
                }
                println!(
                    "{}: {} recorded offsets checked",
                    module_of(exe_path).as_deref().unwrap_or("the EXE"),
                    build.offsets.len()
                );
            }
            println!(
                "OK: {} IDs, {} known builds, table v{}",
                whole.ids.len(),
                whole.builds.len(),
                whole.table_version
            );
            for module in whole.modules() {
                let part = whole.part(module);
                println!(
                    "  in {module}: {} IDs, {} known builds",
                    part.ids.len(),
                    part.builds.len()
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        AddrlibCommand::Scan { table, exe, json } => {
            let t = table_with_ids_for(&load_table(table)?, exe)?;
            let bytes = read(exe)?;
            let image = PeImage::from_file_bytes(&bytes).map_err(|e| e.to_string())?;
            let sha = sha256_hex(&bytes);
            let res = resolve(&t, &sha, &image, &ResolveOptions::default());
            if *json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&res).map_err(|e| e.to_string())?
                );
            } else {
                println!("{}", res.build_label());
                for (id, r) in &res.resolved {
                    println!("  ok      {id} = {} ({:?})", r.rva, r.source);
                }
                for (id, f) in &res.failed {
                    println!("  FAILED  {id}: {}", f.summary());
                }
                println!(
                    "{} resolved, {} failed",
                    res.resolved.len(),
                    res.failed.len()
                );
            }
            Ok(if res.failed.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(EXIT_BROKEN_IDS)
            })
        }
        AddrlibCommand::Regen {
            table,
            exe,
            steam_build_id,
            exe_version,
            write,
            report_md,
            report_json,
        } => {
            let whole = load_table(table)?;
            let t = table_with_ids_for(&whole, exe)?;
            let bytes = read(exe)?;
            let image = PeImage::from_file_bytes(&bytes).map_err(|e| e.to_string())?;
            let build = NewBuild {
                exe_sha256: sha256_hex(&bytes),
                exe_version: exe_version.clone(),
                steam_build_id: *steam_build_id,
            };
            let (updated, report) = regenerate(&t, &build, &image)?;
            let md = report.to_markdown();
            println!("{md}");
            if let Some(path) = report_md {
                write_text(path, &md)?;
            }
            if let Some(path) = report_json {
                let json = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
                write_text(path, &(json + "\n"))?;
            }
            if *write {
                write_back(table, &whole, exe, updated)?;
            }
            Ok(if report.has_broken() {
                ExitCode::from(EXIT_BROKEN_IDS)
            } else {
                ExitCode::SUCCESS
            })
        }
        AddrlibCommand::Merge {
            table,
            from,
            exe,
            write,
        } => {
            if module_of(exe).is_some() {
                return Err("merge takes the game's EXE, not a DLL".to_owned());
            }
            let bytes = read(exe)?;
            let image = PeImage::from_file_bytes(&bytes).map_err(|e| e.to_string())?;
            let (merged, report) = merge::merge(
                &load_table(table)?,
                &load_table(from)?,
                &sha256_hex(&bytes),
                &image,
            )?;
            for (what, ids) in [
                ("new", &report.added),
                ("found on this build", &report.found),
                ("the same in both", &report.agreed),
            ] {
                println!("{} {what}", ids.len());
                for id in ids {
                    println!("  {id}");
                }
            }
            println!("{} refused", report.refused.len());
            for (id, why) in &report.refused {
                println!("  {id}: {why}");
            }
            if *write {
                write_text(table, &merged.to_json().map_err(|e| e.to_string())?)?;
                println!("wrote {}", table.display());
            }
            Ok(if report.refused.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(EXIT_BROKEN_IDS)
            })
        }
        AddrlibCommand::StandinTable { exe, dlls, out } => {
            let bytes = read(exe)?;
            let (mut table, mut summary) = standin_table(&bytes)?;
            for dll in dlls {
                match read(dll).and_then(|bytes| add_dll_ids(&table, dll, &bytes)) {
                    Ok((with_dll, note)) => {
                        table = with_dll;
                        summary.push_str(&note);
                        break;
                    }
                    Err(e) => eprintln!("skipped {}: {e}", dll.display()),
                }
            }
            write_text(out, &table.to_json().map_err(|e| e.to_string())?)?;
            println!("wrote {} ({summary})", out.display());
            Ok(ExitCode::SUCCESS)
        }
        AddrlibCommand::Find { .. } => find(&args.command),
        AddrlibCommand::Patch { .. } => patch_cmd(&args.command),
        AddrlibCommand::Drill {
            old_exe,
            new_exe,
            samples,
            json,
            table_out,
        } => {
            let old_bytes = read(old_exe)?;
            let new_bytes = read(new_exe)?;
            let old = PeImage::from_file_bytes(&old_bytes).map_err(|e| e.to_string())?;
            let new = PeImage::from_file_bytes(&new_bytes).map_err(|e| e.to_string())?;
            if let Some(path) = table_out {
                let table = fablex_addrlib::patch::drill_table(&old, *samples);
                let build = NewBuild {
                    exe_sha256: sha256_hex(&old_bytes),
                    exe_version: String::new(),
                    steam_build_id: None,
                };
                let (table, _) = regenerate(&table, &build, &old)?;
                write_text(path, &table.to_json().map_err(|e| e.to_string())?)?;
                eprintln!(
                    "wrote {} ({} rehearsal IDs on the old build; LOCAL ONLY: it holds game strings and bytes)",
                    path.display(),
                    table.ids.len()
                );
            }
            let report = fablex_addrlib::patch::drill(&old, &new, *samples);
            if *json {
                print_json(&report)?;
            } else {
                println!(
                    "functions: {} old, {} new\nsampled {}, true location known for {} ({} moved)",
                    report.functions.0,
                    report.functions.1,
                    report.sampled,
                    report.with_truth,
                    report.moved
                );
                let print_scores = |full: &patch::DrillScore, bytes_only: &patch::DrillScore| {
                    for (name, s) in [("all evidence", full), ("bytes only", bytes_only)] {
                        println!(
                            "{name:>12}: high {} (right {}), best candidate right {}, right one listed {}, nothing found {}",
                            s.high, s.high_correct, s.top1_correct, s.in_candidates, s.no_candidate
                        );
                    }
                };
                print_scores(&report.full, &report.bytes_only);
                let group = &report.without_string;
                if group.known == 0 {
                    println!(
                        "functions without a unique string: NOT CHECKED (no caller or vtable led to one whose new location is known)"
                    );
                } else {
                    println!(
                        "functions without a unique string: true location known for {}, sampled {} ({} changed, {} moved)",
                        group.known, group.sampled, group.changed, group.moved
                    );
                    print_scores(&group.full, &group.bytes_only);
                }
                println!(
                    "{}",
                    if report.passed {
                        "PASS (every high-confidence answer was right)"
                    } else {
                        "FAIL"
                    }
                );
            }
            Ok(if report.passed {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(EXIT_BROKEN_IDS)
            })
        }
        AddrlibCommand::Manifest { table, out } => {
            let t = load_table(table)?;
            let builds: Vec<serde_json::Value> = t
                .builds
                .iter()
                .map(|(sha, b)| {
                    serde_json::json!({
                        "exe_sha256": sha,
                        "exe_version": b.exe_version,
                        "steam_build_id": b.steam_build_id,
                        "ids_resolved": b.offsets.len(),
                        "ids_total": t.ids.len(),
                    })
                })
                .collect();
            let manifest = serde_json::json!({
                "schema": "fablex.supported-builds/1",
                "game": t.game,
                "table_version": t.table_version,
                "table_fingerprint": t.fingerprint(),
                "builds": builds,
            });
            let text = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())? + "\n";
            write_text(out, &text)?;
            println!(
                "wrote {} ({} builds, table v{})",
                out.display(),
                t.builds.len(),
                t.table_version
            );
            Ok(ExitCode::SUCCESS)
        }
        AddrlibCommand::VerifyCanary {
            table,
            report,
            exe_sha256,
            json,
        } => {
            let verified = verify_canary_report(table, report, exe_sha256.as_deref())?;
            if *json {
                print_json(&serde_json::json!({
                    "ok": true,
                    "schema": verified.schema,
                    "exe_sha256": verified.exe_sha256,
                    "table_digest": verified.table_digest,
                    "checks": verified.checks.len(),
                }))?;
            } else {
                println!(
                    "OK: canary report verified ({} checks, build {}, digest {})",
                    verified.checks.len(),
                    &verified.exe_sha256[..12],
                    &verified.table_digest[..19],
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        AddrlibCommand::VerifySig {
            table,
            sig,
            pubkey,
            json,
        } => {
            let sig_path = sig
                .clone()
                .unwrap_or_else(|| fablex_addrlib::signature_path_for(table));
            let mut keys = fablex_addrlib::configured_trusted_keys();
            if let Some(hex) = pubkey {
                let parsed = fablex_addrlib::parse_ed25519_pubkey_hex(hex)?;
                if !keys.contains(&parsed) {
                    keys.push(parsed);
                }
            }
            let status = fablex_addrlib::verify_table_signature_with_path(table, &sig_path, &keys);
            let ok = status.is_verified();
            let (fingerprint, error) = match &status {
                fablex_addrlib::SignatureStatus::Verified { key_fingerprint } => {
                    (Some(key_fingerprint.clone()), None)
                }
                fablex_addrlib::SignatureStatus::Invalid(msg) => (None, Some(msg.clone())),
                fablex_addrlib::SignatureStatus::Unsigned => (
                    None,
                    Some(format!("signature file not found: {}", sig_path.display())),
                ),
                fablex_addrlib::SignatureStatus::UnverifiedNoTrustedKeys => (
                    None,
                    Some("no trusted Ed25519 public keys configured (pass --pubkey or set FABLEX_ADDRLIB_PUBKEYS)".to_owned()),
                ),
            };
            if *json {
                print_json(&serde_json::json!({
                    "schema": "fablex.addrlib-signature/1",
                    "ok": ok,
                    "status": status.tag(),
                    "table": table.display().to_string(),
                    "signature": sig_path.display().to_string(),
                    "key_fingerprint": fingerprint,
                    "error": error,
                }))?;
            } else if ok {
                println!(
                    "OK: Ed25519 signature verified for {} (key {})",
                    table.display(),
                    fingerprint.as_deref().unwrap_or("unknown")
                );
            } else {
                eprintln!(
                    "FAIL: {} ({})",
                    error.as_deref().unwrap_or("signature verification failed"),
                    status.tag()
                );
            }
            Ok(if ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        AddrlibCommand::Sample {
            out,
            variant,
            pair: true,
        } => {
            let _ = variant;
            let p = fablex_addrlib::testing::patch_pair();
            std::fs::create_dir_all(out)
                .map_err(|e| format!("failed to create {}: {e}", out.display()))?;
            for (name, bytes) in [("patch_old.exe", &p.old), ("patch_new.exe", &p.new)] {
                let path = out.join(name);
                std::fs::write(&path, bytes)
                    .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
            }
            let table = out.join("fablex-ids.json");
            write_text(&table, &p.table_json)?;
            println!(
                "wrote patch_old.exe, patch_new.exe and fablex-ids.json in {}",
                out.display()
            );
            Ok(ExitCode::SUCCESS)
        }
        AddrlibCommand::Sample { out, variant, .. } => {
            let game = match variant {
                0 => sample_game(0, false, false),
                1 => sample_game(0x40, false, false),
                2 => sample_game(0x40, false, true),
                other => return Err(format!("unknown sample variant {other} (expected 0-2)")),
            };
            std::fs::create_dir_all(out)
                .map_err(|e| format!("failed to create {}: {e}", out.display()))?;
            let exe = out.join(format!("sample_game_v{variant}.exe"));
            std::fs::write(&exe, game.builder.build_file())
                .map_err(|e| format!("failed to write {}: {e}", exe.display()))?;
            let table = out.join("fablex-ids.json");
            if !table.exists() {
                write_text(&table, sample_table_json())?;
            }
            println!("wrote {} and {}", exe.display(), table.display());
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn parse_accept(text: &str) -> Result<(String, Accept), String> {
    let (id, pick) = text
        .split_once('=')
        .ok_or_else(|| format!("--accept '{text}': expected ID=#N or ID=0xRVA"))?;
    let pick = pick.trim();
    let accept = if let Some(n) = pick.strip_prefix('#') {
        let n: usize = n
            .parse()
            .map_err(|_| format!("--accept '{text}': '{n}' is not a candidate number"))?;
        if n == 0 {
            return Err(format!("--accept '{text}': candidates are numbered from 1"));
        }
        Accept::Candidate(n)
    } else {
        Accept::Function(parse_rva(pick)?)
    };
    Ok((id.trim().to_owned(), accept))
}

fn patch_cmd(cmd: &AddrlibCommand) -> Result<ExitCode, String> {
    let AddrlibCommand::Patch {
        table,
        exe,
        old_exe,
        steam_build_id,
        exe_version,
        apply,
        accept,
        write,
        report_json,
        report_md,
    } = cmd
    else {
        unreachable!("patch_cmd() is only called for AddrlibCommand::Patch");
    };
    let whole = load_table(table)?;
    let t = table_with_ids_for(&whole, exe)?;
    // Reports are written even in a dry run. Reject a report aimed at the input.
    let source = table.canonicalize().map_err(|e| e.to_string())?;
    for path in [report_md, report_json].into_iter().flatten() {
        if path.canonicalize().is_ok_and(|p| p == source) {
            return Err("choose a report path different from --table".into());
        }
    }
    let bytes = read(exe)?;
    let image = PeImage::from_file_bytes(&bytes).map_err(|e| e.to_string())?;
    let old_bytes = old_exe.as_deref().map(read).transpose()?;
    let old_image = old_bytes
        .as_deref()
        .map(PeImage::from_file_bytes)
        .transpose()
        .map_err(|e| format!("--old-exe: {e}"))?;
    let build = NewBuild {
        exe_sha256: sha256_hex(&bytes),
        exe_version: exe_version.clone(),
        steam_build_id: *steam_build_id,
    };
    let options = PatchOptions {
        apply: if apply == "none" {
            ApplyPolicy::None
        } else {
            ApplyPolicy::High
        },
        accept: accept
            .iter()
            .map(|a| parse_accept(a))
            .collect::<Result<_, _>>()?,
    };
    let (updated, report) = patch(&t, &build, &image, old_image.as_ref(), &options)?;
    let md = report.to_markdown();
    println!("{md}");
    if let Some(path) = report_md {
        write_text(path, &md)?;
    }
    if let Some(path) = report_json {
        let json = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
        write_text(path, &(json + "\n"))?;
    }
    if *write {
        write_back(table, &whole, exe, updated)?;
    }
    Ok(if report.needs_attention == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(EXIT_BROKEN_IDS)
    })
}

fn parse_rva(text: &str) -> Result<Rva, String> {
    let t = text.trim();
    let hex = t
        .strip_prefix("0x")
        .or_else(|| t.strip_prefix("0X"))
        .unwrap_or(t);
    u32::from_str_radix(hex, 16)
        .map(Rva)
        .map_err(|_| format!("'{text}' is not a hex RVA"))
}

fn print_json(value: &impl serde::Serialize) -> Result<(), String> {
    println!(
        "{}",
        serde_json::to_string_pretty(value).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn print_hits(hits: &[discover::StringHit]) {
    for h in hits {
        let uniq = if h.unique { "" } else { " (not unique)" };
        println!("{}  \"{}\"{uniq}", h.rva, h.text.escape_debug());
        if h.refs.is_empty() {
            println!("    no lea references");
        }
        for r in &h.refs {
            match r.function {
                Some(f) => println!("    lea at {}  in function {f}", r.insn),
                None => println!(
                    "    lea at {}  (no unwind data: leaf or unknown function)",
                    r.insn
                ),
            }
        }
    }
}

/// Writes a `field_offset` ID with `signatures` into `table_path`.
fn emit_field_into(
    table_path: &Path,
    module: Option<&str>,
    id: &str,
    description: &str,
    owner: &str,
    value_type: fablex_bridge_api::ValueType,
    signatures: Vec<fablex_addrlib::Signature>,
) -> Result<(), String> {
    let count = signatures.len();
    if !fablex_addrlib::table::is_valid_id_name(id) {
        return Err(format!(
            "'{id}' is not a valid ID name (lowercase dotted, like character.health)"
        ));
    }
    let mut table = if table_path.exists() {
        load_table(table_path)?
    } else {
        IdTable::new("fable")
    };
    let previous = table.ids.insert(
        id.to_owned(),
        IdEntry {
            module: module.map(str::to_owned),
            kind: IdKind::FieldOffset,
            tier: None,
            description: description.to_owned(),
            signatures,
            path_arg: None,
            field: Some(fablex_addrlib::FieldSpec {
                owner: discover::decorate_type_name(owner),
                value_type,
            }),
            prototype: None,
            success_return: None,
        },
    );
    table.validate().map_err(|e| e.to_string())?;
    write_text(table_path, &table.to_json().map_err(|e| e.to_string())?)?;
    println!(
        "{} field {id} in {} ({count} signature{}). Run `fablex addrlib regen` on it to record this build's offset.",
        if previous.is_some() {
            "replaced"
        } else {
            "added"
        },
        table_path.display(),
        if count == 1 { "" } else { "s" }
    );
    if count == 1 {
        println!(
            "If mods can write this field, it needs a second signature before release: run this again with --also <another instruction that reads it>."
        );
    }
    Ok(())
}

/// The instruction whose displacement a `field_disp` signature reads.
fn field_instruction(image: &PeImage<'_>, sig: &Signature) -> Option<Rva> {
    let Signature::FieldDisp { offset, .. } = sig else {
        return None;
    };
    let at = sig.code_anchor(image)?.ok()?;
    at.0.checked_add_signed(*offset).map(Rva)
}

fn print_proposals(proposals: &[discover::Proposal], notes: &[String]) -> Result<(), String> {
    for p in proposals {
        println!(
            "  {}  ({})",
            serde_json::to_string(&p.signature).map_err(|e| e.to_string())?,
            p.note
        );
    }
    for n in notes {
        println!("  note: {n}");
    }
    Ok(())
}

/// `find --globals`: the writable globals that one function uses.
fn list_globals(image: &PeImage<'_>, at: Rva, json: bool) -> Result<ExitCode, String> {
    if !image.is_code(u64::from(at.0)) {
        return Err(format!("{at} is not in a code section"));
    }
    let function = image.function_start(at.0).unwrap_or_else(|| {
        eprintln!("warning: no unwind data covers {at}; treating it as the function start");
        at
    });
    let globals = discover::globals_used_by(image, function);
    if json {
        print_json(&serde_json::json!({ "function": function, "globals": globals }))?;
    } else {
        println!("function {function}");
        for g in &globals {
            println!(
                "  {}  uses global {}{}",
                g.insn,
                g.global,
                if g.loads_pointer {
                    "  (loads 8 bytes, as for a pointer)"
                } else {
                    ""
                }
            );
        }
        if globals.is_empty() {
            println!("  uses no writable global directly; try a function that it calls");
        } else {
            println!("run again with --data <global> for its signatures");
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Writes `proposals` into `table_path` as `id` (creating the table if needed).
fn emit_into(
    table_path: &Path,
    module: Option<&str>,
    kind: IdKind,
    id: &str,
    description: &str,
    proposals: &[discover::Proposal],
) -> Result<(), String> {
    if !fablex_addrlib::table::is_valid_id_name(id) {
        return Err(format!(
            "'{id}' is not a valid ID name (lowercase dotted, like game.world_ready)"
        ));
    }
    if proposals.is_empty() {
        return Err("no working signature to write".to_owned());
    }
    let mut table = if table_path.exists() {
        load_table(table_path)?
    } else {
        IdTable::new("fable")
    };
    // Keep metadata someone already worked out for this ID. What describes a function's
    // arguments and result makes no sense on an ID that is now something else.
    let old = table.ids.get(id);
    let previous_tier = old.and_then(|e| e.tier);
    let same_kind = old.filter(|e| e.kind == kind);
    let previous_path_arg = same_kind.and_then(|e| e.path_arg);
    let previous_prototype = same_kind.and_then(|e| e.prototype.clone());
    let previous_success_return = same_kind.and_then(|e| e.success_return);
    let previous = table.ids.insert(
        id.to_owned(),
        IdEntry {
            module: module.map(str::to_owned),
            kind,
            tier: previous_tier,
            description: description.to_owned(),
            signatures: proposals.iter().map(|p| p.signature.clone()).collect(),
            path_arg: previous_path_arg,
            field: None,
            prototype: previous_prototype,
            success_return: previous_success_return,
        },
    );
    table.validate().map_err(|e| e.to_string())?;
    write_text(table_path, &table.to_json().map_err(|e| e.to_string())?)?;
    println!(
        "{} {id} in {} ({} signature{}). Run `fablex addrlib regen` on it to record this build's offset.",
        if previous.is_some() { "replaced" } else { "added" },
        table_path.display(),
        proposals.len(),
        if proposals.len() == 1 { "" } else { "s" }
    );
    Ok(())
}

#[allow(clippy::too_many_lines)]
fn find(cmd: &AddrlibCommand) -> Result<ExitCode, String> {
    let AddrlibCommand::Find {
        exe,
        grep,
        string,
        name,
        rva,
        data,
        globals,
        rtti,
        self_check,
        field,
        also,
        owner,
        field_type,
        anchors,
        limit,
        slots,
        emit_id,
        description,
        into,
        json,
    } = cmd
    else {
        unreachable!("find() is only called for AddrlibCommand::Find");
    };
    let bytes = read(exe)?;
    let image = PeImage::from_file_bytes(&bytes).map_err(|e| e.to_string())?;
    if image.runtime_function_count() == 0 && !*json {
        eprintln!("warning: the EXE has no exception directory, so function starts are unknown");
    }

    if let Some(samples) = self_check {
        let report = discover::self_check(&image, *samples);
        // Texts and patterns can still be unique in a program whose code is closed.
        let code_unreadable = matches!(image.code_state(), CodeState::Unreadable { .. });
        if *json {
            print_json(&SelfCheckOutput {
                report: &report,
                code_unreadable,
            })?;
        } else {
            if code_unreadable {
                println!("The code is packed or encrypted on disk: its functions cannot be read.");
            }
            println!(
                "functions with unwind data: {}\nstrings: {}\ncandidate anchors: {}",
                report.runtime_functions, report.strings, report.candidates
            );
            println!(
                "sampled {}: string_ref ok {}, pattern ok {}, covered {}",
                report.sampled, report.string_ref_ok, report.pattern_ok, report.covered
            );
            if !report.pattern_lengths.is_empty() {
                let l = &report.pattern_lengths;
                println!(
                    "pattern length: shortest {}, median {}, longest {} bytes",
                    l[0],
                    l[l.len() / 2],
                    l[l.len() - 1]
                );
            }
            for (why, n) in &report.failures {
                println!("  {n} x {why}");
            }
            println!("{}", if report.passed() { "PASS" } else { "FAIL" });
        }
        return Ok(if report.passed() {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(EXIT_BROKEN_IDS)
        });
    }

    if let Some(text) = grep {
        let hits = discover::grep_strings(&image, text, *limit);
        if *json {
            print_json(&hits)?;
        } else {
            print_hits(&hits);
            println!("{} strings contain \"{text}\"", hits.len());
        }
        return Ok(ExitCode::SUCCESS);
    }

    if let Some(name) = rtti {
        let listing = discover::list_vtable(&image, name, *slots)?;
        if *json {
            print_json(&listing)?;
        } else {
            println!("{} vtable at {}", listing.type_name, listing.vtable);
            for (i, f) in listing.slots.iter().enumerate() {
                println!("  [{i}] {f}");
            }
            println!(
                "Use {{ \"kind\": \"vtable_slot\", \"type_name\": \"{}\", \"slot\": N }} in the ID table.",
                listing.type_name
            );
        }
        return Ok(ExitCode::SUCCESS);
    }

    if let Some(text) = globals {
        return list_globals(&image, parse_rva(text)?, *json);
    }

    if let Some(text) = data {
        let global = parse_rva(text)?;
        let (proposals, notes) = discover::propose_data_signatures(&image, global);
        if *json {
            print_json(&serde_json::json!({
                "global": global,
                "proposals": proposals,
                "notes": notes,
            }))?;
        } else {
            println!("global {global}");
            print_proposals(&proposals, &notes)?;
        }
        if proposals.is_empty() {
            return Ok(ExitCode::from(EXIT_BROKEN_IDS));
        }
        if let (Some(id), Some(path)) = (emit_id, into) {
            emit_into(
                path,
                module_of(exe).as_deref(),
                IdKind::Data,
                id,
                description,
                &proposals,
            )?;
        }
        return Ok(ExitCode::SUCCESS);
    }

    if let (Some(offset), Some(text)) = (field, rva) {
        let insn = parse_rva(text)?;
        let offset = parse_rva(offset)?.0;
        let mut instructions = vec![insn];
        // Without --also this looks for a second reader in the same function.
        let (found, mut notes) = discover::propose_field_signatures(&image, insn, offset, &[])?;
        let mut found = found.into_iter().map(|p| p.signature);
        let mut signatures: Vec<Signature> = found.by_ref().take(1).collect();
        if also.is_empty() {
            if let Some((other, sig)) =
                found.find_map(|sig| Some((field_instruction(&image, &sig)?, sig)))
            {
                notes.push(format!(
                    "the second signature is from {other}, in the same function: check that it reads the same field. One from another function (--also) is a better check"
                ));
                instructions.push(other);
                signatures.push(sig);
            }
        } else {
            notes.retain(|n| n == discover::LOOKALIKE_NOTE);
        }
        for text in also {
            let other = parse_rva(text)?;
            let sig = discover::propose_field_signature(&image, other, offset)
                .map_err(|e| format!("--also {other}: {e}"))?;
            if instructions.contains(&other) || signatures.contains(&sig) {
                return Err(format!(
                    "--also {other} repeats an instruction or signature: pick another instruction that reads the field"
                ));
            }
            instructions.push(other);
            signatures.push(sig);
        }
        if *json {
            let more: Vec<_> = instructions[1..]
                .iter()
                .zip(&signatures[1..])
                .map(|(insn, sig)| serde_json::json!({ "instruction": insn, "signature": sig }))
                .collect();
            print_json(&serde_json::json!({
                "instruction": insn,
                "offset": Rva(offset),
                "signature": signatures[0],
                "also": more,
                "notes": notes,
            }))?;
        } else {
            for (insn, sig) in instructions.iter().zip(&signatures) {
                println!("instruction {insn} reads field +0x{offset:X}");
                println!(
                    "  {}",
                    serde_json::to_string(sig).map_err(|e| e.to_string())?
                );
            }
            for n in &notes {
                println!("  note: {n}");
            }
        }
        if let (Some(id), Some(path)) = (emit_id, into) {
            let owner = owner
                .as_deref()
                .ok_or("--emit-id with --field needs --owner <type>")?;
            let ty = field_type
                .as_deref()
                .ok_or("--emit-id with --field needs --type <value type>")?;
            let value_type = fablex_bridge_api::ValueType::parse(ty)
                .ok_or_else(|| format!("unknown --type '{ty}' (i8..u64, f32, f64, bool, ptr)"))?;
            let module = module_of(exe);
            emit_field_into(
                path,
                module.as_deref(),
                id,
                description,
                owner,
                value_type,
                signatures,
            )?;
        }
        return Ok(ExitCode::SUCCESS);
    }

    // --string, --name or --rva: pick one function, then propose signatures for it.
    let catalog = catalog::harvest(&image);
    let mut anchor_hits = Vec::new();
    let function = if let Some(text) = string {
        let hit = discover::find_string(&image, text)
            .ok_or_else(|| format!("\"{text}\" is not in the EXE's data sections"))?;
        let functions: std::collections::BTreeSet<Rva> =
            hit.refs.iter().filter_map(|r| r.function).collect();
        if functions.len() != 1 {
            if *json {
                print_json(&hit)?;
            } else {
                print_hits(std::slice::from_ref(&hit));
                println!(
                    "{} functions reference it: pick one and run again with --rva",
                    functions.len()
                );
            }
            return Ok(ExitCode::from(EXIT_BROKEN_IDS));
        }
        anchor_hits.push(hit);
        functions.into_iter().next().unwrap_or(Rva(0))
    } else if let Some(name) = name {
        let functions = registered::functions_named(&catalog, name);
        match functions.as_slice() {
            [] => return Err(format!("no list in the EXE registers \"{name}\"")),
            [only] => *only,
            many => {
                if *json {
                    print_json(&serde_json::json!({ "name": name, "functions": many }))?;
                } else {
                    println!("\"{name}\" is registered for {} functions:", many.len());
                    for f in many {
                        println!("  {f}");
                    }
                    println!("pick one and run again with --rva");
                }
                return Ok(ExitCode::from(EXIT_BROKEN_IDS));
            }
        }
    } else if let Some(text) = rva {
        let at = parse_rva(text)?;
        image.function_start(at.0).unwrap_or_else(|| {
            eprintln!("warning: no unwind data covers {at}; treating it as the function start");
            at
        })
    } else {
        return Err(
            "give one of --grep, --string, --name, --rva, --data, --globals, --rtti or --self-check"
                .to_owned(),
        );
    };
    for a in anchors {
        match discover::find_string(&image, a) {
            Some(hit) => anchor_hits.push(hit),
            None => eprintln!("warning: anchor \"{a}\" is not in the EXE"),
        }
    }
    let (others, notes) = discover::propose_signatures(&image, function, &anchor_hits);
    let mut proposals: Vec<_> = registered::propose_registered(&image, &catalog, &[function])
        .into_iter()
        .flatten()
        .take(1)
        .collect();
    proposals.extend(others);
    if *json {
        print_json(&serde_json::json!({
            "function": function,
            "proposals": proposals,
            "notes": notes,
        }))?;
    } else {
        println!("function {function}");
        print_proposals(&proposals, &notes)?;
    }
    if let (Some(id), Some(path)) = (emit_id, into) {
        emit_into(
            path,
            module_of(exe).as_deref(),
            IdKind::Function,
            id,
            description,
            &proposals,
        )?;
    }
    Ok(if proposals.is_empty() {
        ExitCode::from(EXIT_BROKEN_IDS)
    } else {
        ExitCode::SUCCESS
    })
}

/// Stand-in ID resolved from the table's stored offset.
pub const STANDIN_OFFSET_ID: &str = "selftest.entry_by_offset";
/// Stand-in ID resolved by signature scan only.
pub const STANDIN_SIGNATURE_ID: &str = "selftest.entry_by_signature";
/// Stand-in ID in a DLL of the game, resolved from the table's stored offset.
pub const STANDIN_DLL_OFFSET_ID: &str = "selftest.dll_entry_by_offset";
/// Stand-in ID in a DLL of the game, resolved by signature scan only.
pub const STANDIN_DLL_SIGNATURE_ID: &str = "selftest.dll_entry_by_signature";

/// Stand-in ID of a function in the EXE that only returns 1 (absent when there is none).
pub const STANDIN_CALL_ID: &str = "selftest.returns_one";

/// `mov eax, 1; ret`: takes nothing, touches nothing, returns 1.
const RETURNS_ONE: [u8; 6] = [0xB8, 1, 0, 0, 0, 0xC3];
/// How many `mov eax, 1; ret` functions to try for one with a unique signature.
const MAX_CALL_CANDIDATES: usize = 8;

/// Finds functions that only return 1, so the self-test can call one with no effect on
/// the game. Each must start on a 16-byte boundary and sit between `int3` padding, and
/// the exception directory must not place it inside another function.
fn harmless_functions(image: &PeImage<'_>) -> Vec<Rva> {
    let mut found = Vec::new();
    for (section, bytes) in image.code_sections() {
        // Sections are page-aligned, so offset and address share their low 4 bits.
        for at in (16..bytes.len()).step_by(16) {
            let end = at + RETURNS_ONE.len();
            if bytes[at - 1] != 0xCC
                || bytes.get(at..end) != Some(&RETURNS_ONE[..])
                || bytes.get(end) != Some(&0xCC)
            {
                continue;
            }
            let Some(rva) = u32::try_from(at)
                .ok()
                .and_then(|at| section.virtual_address.checked_add(at))
            else {
                continue;
            };
            if image
                .function_start(rva)
                .is_some_and(|start| start != Rva(rva))
            {
                continue;
            }
            found.push(Rva(rva));
            if found.len() == MAX_CALL_CANDIDATES {
                return found;
            }
        }
    }
    found
}

/// Adds [`STANDIN_CALL_ID`] to a stand-in table when the EXE has a function that only
/// returns 1 and a pattern that finds it. Returns whether it did.
fn add_call_id(table: &mut IdTable, sha: &str, image: &PeImage<'_>) -> Result<bool, String> {
    for rva in harmless_functions(image) {
        // Reaches into the next function, because the function alone is rarely unique.
        let Some(code) = image.read(rva, 64) else {
            continue;
        };
        let sig: Signature = serde_json::from_value(serde_json::json!({
            "kind": "pattern",
            "pattern": pattern_for(code),
        }))
        .map_err(|e| format!("pattern: {e}"))?;
        let mut probe = IdTable::new("selftest-standin");
        probe.ids.insert(
            STANDIN_CALL_ID.to_owned(),
            IdEntry {
                module: None,
                kind: IdKind::Function,
                tier: None,
                description: "Function in the stand-in game that only returns 1".to_owned(),
                signatures: vec![sig],
                path_arg: None,
                field: None,
                prototype: Some(fablex_addrlib::FunctionPrototype::four_ints()),
                success_return: None,
            },
        );
        let res = resolve(&probe, sha, image, &ResolveOptions::default());
        if res.resolved.get(STANDIN_CALL_ID).map(|r| r.rva) != Some(rva) {
            continue;
        }
        table.ids.append(&mut probe.ids);
        if let Some(build) = table.builds.get_mut(sha) {
            build.offsets.insert(STANDIN_CALL_ID.to_owned(), rva);
        }
        table.validate().map_err(|e| e.to_string())?;
        return Ok(true);
    }
    Ok(false)
}

/// Reads `AddressOfEntryPoint` from a PE32+ file.
fn entry_point_rva(bytes: &[u8]) -> Result<u32, String> {
    let u32_at = |at: usize| -> Option<u32> {
        bytes
            .get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let e_lfanew = u32_at(0x3C).ok_or("not a PE file")? as usize;
    if u32_at(e_lfanew) != Some(0x0000_4550) {
        return Err("not a PE file (no PE signature)".to_owned());
    }
    // PE signature (4) + COFF header (20) + AddressOfEntryPoint at optional header +16.
    let rva = u32_at(e_lfanew + 4 + 20 + 16).ok_or("truncated optional header")?;
    if rva == 0 {
        return Err("EXE has no entry point".to_owned());
    }
    Ok(rva)
}

/// IDA-style pattern for `code`, wildcarding the rel32 of `call`/`jmp` (E8/E9).
fn pattern_for(code: &[u8]) -> String {
    let mut parts = Vec::with_capacity(code.len());
    let mut i = 0;
    while i < code.len() {
        parts.push(format!("{:02X}", code[i]));
        if matches!(code[i], 0xE8 | 0xE9) && i + 4 < code.len() {
            parts.extend(std::iter::repeat_n("??".to_owned(), 4));
            i += 5;
        } else {
            i += 1;
        }
    }
    parts.join(" ")
}

/// Builds the stand-in table for an EXE.
///
/// Returns the table and a summary without any bytes from the EXE.
pub fn standin_table(bytes: &[u8]) -> Result<(IdTable, String), String> {
    let (mut table, len) = entry_table(bytes, STANDIN_OFFSET_ID, STANDIN_SIGNATURE_ID)?;
    let image = PeImage::from_file_bytes(bytes).map_err(|e| e.to_string())?;
    let sha = sha256_hex(bytes);
    let callable = if add_call_id(&mut table, &sha, &image)? {
        "found a harmless function to call"
    } else {
        "no harmless function to call"
    };
    let summary = format!(
        "entry point pattern of {len} bytes resolves uniquely; {callable}; build {}",
        sha.get(..12).unwrap_or(&sha)
    );
    Ok((table, summary))
}

/// Adds the entry point of `dll`, a DLL of the game, to a stand-in table. Returns the new
/// table and a note for the summary.
fn add_dll_ids(table: &IdTable, dll: &Path, bytes: &[u8]) -> Result<(IdTable, String), String> {
    let name = dll
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("not a file name")?
        .to_lowercase();
    let (part, len) = entry_table(bytes, STANDIN_DLL_OFFSET_ID, STANDIN_DLL_SIGNATURE_ID)?;
    let table = table.with_part(&name, part).map_err(|e| e.to_string())?;
    table.validate().map_err(|e| e.to_string())?;
    Ok((table, format!("; {name}: pattern of {len} bytes")))
}

/// A table with the entry point of one file as `offset_id` and `signature_id`: the shortest
/// pattern (16 to 96 bytes) that resolves uniquely back to it. Also returns its length.
fn entry_table(
    bytes: &[u8],
    offset_id: &str,
    signature_id: &str,
) -> Result<(IdTable, usize), String> {
    let image = PeImage::from_file_bytes(bytes).map_err(|e| e.to_string())?;
    let entry = entry_point_rva(bytes)?;
    if !image.is_code(u64::from(entry)) {
        return Err("entry point is not in an executable section".to_owned());
    }
    let sha = sha256_hex(bytes);
    let mut last_err = String::from("no candidate pattern");
    for len in (16..=96).step_by(8) {
        let Some(code) = image.read(Rva(entry), len) else {
            break;
        };
        let pattern = pattern_for(code);
        let sig: Signature = serde_json::from_value(serde_json::json!({
            "kind": "pattern",
            "pattern": pattern,
        }))
        .map_err(|e| format!("pattern: {e}"))?;
        let entry_def = |description: &str| IdEntry {
            module: None,
            kind: IdKind::Function,
            tier: None,
            description: description.to_owned(),
            signatures: vec![sig.clone()],
            path_arg: None,
            field: None,
            prototype: Some(fablex_addrlib::FunctionPrototype::four_ints()),
            success_return: None,
        };
        let mut table = IdTable::new("selftest-standin");
        table.ids.insert(
            offset_id.to_owned(),
            entry_def("Stand-in game entry point (stored offset)"),
        );
        table.ids.insert(
            signature_id.to_owned(),
            entry_def("Stand-in game entry point (signature only)"),
        );
        table.builds.insert(
            sha.clone(),
            BuildEntry {
                exe_version: String::new(),
                steam_build_id: None,
                offsets: BTreeMap::from([(offset_id.to_owned(), Rva(entry))]),
                held: std::collections::BTreeSet::new(),
            },
        );
        table.validate().map_err(|e| e.to_string())?;
        let res = resolve(&table, &sha, &image, &ResolveOptions::default());
        let by_sig = res.resolved.get(signature_id);
        match by_sig {
            Some(r) if r.rva == Rva(entry) && matches!(r.source, ResolvedSource::Scan { .. }) => {
                return Ok((table, len));
            }
            Some(_) => last_err = format!("{len}-byte pattern resolved elsewhere"),
            None => {
                last_err = res
                    .failed
                    .get(signature_id)
                    .map_or_else(|| "not resolved".to_owned(), |f| f.summary());
            }
        }
    }
    Err(format!(
        "could not build a unique entry-point signature: {last_err}"
    ))
}

#[cfg(test)]
mod standin_tests {
    use super::*;
    use fablex_addrlib::testing::{section_rva, Blob, PeBuilder, SCN_CODE};

    fn exe_with_entry(code: &[u8], at: usize) -> Vec<u8> {
        let mut blob = Blob::code(section_rva(0), 0x400);
        let _ = blob.put(at, code);
        let mut file = PeBuilder::new()
            .section(".text", SCN_CODE, blob.bytes.clone())
            .build_file();
        let e_lfanew = u32::from_le_bytes([file[0x3C], file[0x3D], file[0x3E], file[0x3F]]);
        let at_ep = e_lfanew as usize + 24 + 16;
        let rva = section_rva(0) + at as u32;
        file[at_ep..at_ep + 4].copy_from_slice(&rva.to_le_bytes());
        file
    }

    #[test]
    fn pattern_wildcards_call_and_jmp_operands() {
        let p = pattern_for(&[0x48, 0x83, 0xEC, 0x28, 0xE8, 1, 2, 3, 4, 0x90]);
        assert_eq!(p, "48 83 EC 28 E8 ?? ?? ?? ?? 90");
    }

    #[test]
    fn standin_table_resolves_entry_by_offset_and_signature() {
        let stub: Vec<u8> = (0u8..48)
            .map(|i| i.wrapping_mul(37).wrapping_add(11))
            .collect();
        let exe = exe_with_entry(&stub, 0x80);
        let (table, summary) = standin_table(&exe).unwrap();
        assert!(
            !summary.contains("0B"),
            "summary must not leak bytes: {summary}"
        );
        let image = PeImage::from_file_bytes(&exe).unwrap();
        let res = resolve(
            &table,
            &sha256_hex(&exe),
            &image,
            &ResolveOptions::default(),
        );
        let off = &res.resolved[STANDIN_OFFSET_ID];
        assert_eq!(off.rva, Rva(section_rva(0) + 0x80));
        assert!(matches!(off.source, ResolvedSource::Table));
        assert!(matches!(
            res.resolved[STANDIN_SIGNATURE_ID].source,
            ResolvedSource::Scan { .. }
        ));
    }

    #[test]
    fn standin_table_adds_the_entry_point_of_a_dll() {
        let code = |step: u8| -> Vec<u8> {
            (0u8..48)
                .map(|i| i.wrapping_mul(step).wrapping_add(11))
                .collect()
        };
        let (table, _) = standin_table(&exe_with_entry(&code(37), 0x80)).unwrap();
        let dll = exe_with_entry(&code(41), 0x100);
        let (table, note) = add_dll_ids(&table, Path::new("dir/Game-Core.DLL"), &dll).unwrap();
        assert!(note.contains("game-core.dll"), "{note}");
        assert!(
            table.ids.contains_key(STANDIN_OFFSET_ID),
            "the EXE's IDs stay"
        );
        let res = resolve(
            &table.part("game-core.dll"),
            &sha256_hex(&dll),
            &PeImage::from_file_bytes(&dll).unwrap(),
            &ResolveOptions::default(),
        );
        for id in [STANDIN_DLL_OFFSET_ID, STANDIN_DLL_SIGNATURE_ID] {
            assert_eq!(res.resolved[id].rva, Rva(section_rva(0) + 0x100), "{id}");
        }
        assert!(add_dll_ids(&table, Path::new("x.dll"), b"no PE file").is_err());
    }

    /// An EXE with the entry point at 0x80 and each `(offset, bytes)` in `.text`.
    fn exe_with(parts: &[(usize, &[u8])]) -> Vec<u8> {
        let stub: Vec<u8> = (0u8..48)
            .map(|i| i.wrapping_mul(37).wrapping_add(11))
            .collect();
        let mut blob = Blob::code(section_rva(0), 0x400);
        blob.bytes.fill(0xCC);
        let _ = blob.put(0x80, &stub);
        for (at, bytes) in parts {
            let _ = blob.put(*at, bytes);
        }
        let mut file = PeBuilder::new()
            .section(".text", SCN_CODE, blob.bytes.clone())
            .build_file();
        let e_lfanew = u32::from_le_bytes([file[0x3C], file[0x3D], file[0x3E], file[0x3F]]);
        let at_ep = e_lfanew as usize + 24 + 16;
        file[at_ep..at_ep + 4].copy_from_slice(&(section_rva(0) + 0x80).to_le_bytes());
        file
    }

    #[test]
    fn standin_table_adds_a_function_that_only_returns_one() {
        // Two of them: the first is followed by the same bytes as a decoy, so only the
        // second has a unique signature.
        let exe = exe_with(&[
            (0x100, &RETURNS_ONE),
            (0x180, &RETURNS_ONE),
            (0x200, &RETURNS_ONE),
            (0x210, &[0x48, 0x89, 0x5C, 0x24, 0x08, 0x57, 0xC3]),
        ]);
        let (table, summary) = standin_table(&exe).unwrap();
        assert!(summary.contains("found a harmless function"), "{summary}");
        let image = PeImage::from_file_bytes(&exe).unwrap();
        let res = resolve(
            &table,
            &sha256_hex(&exe),
            &image,
            &ResolveOptions::default(),
        );
        assert_eq!(
            res.resolved[STANDIN_CALL_ID].rva,
            Rva(section_rva(0) + 0x200)
        );
    }

    #[test]
    fn code_that_only_looks_like_it_returns_one_is_not_offered() {
        for (why, parts) in [
            ("not aligned", vec![(0x108, &RETURNS_ONE[..])]),
            (
                "falls through from other code",
                vec![(0x10F, &[0x90][..]), (0x110, &RETURNS_ONE[..])],
            ),
            ("returns 2", vec![(0x100, &[0xB8, 2, 0, 0, 0, 0xC3][..])]),
            (
                "goes on after the return",
                vec![(0x100, &[0xB8, 1, 0, 0, 0, 0xC3, 0x90][..])],
            ),
        ] {
            let (table, summary) = standin_table(&exe_with(&parts)).unwrap();
            assert!(!table.ids.contains_key(STANDIN_CALL_ID), "{why}");
            assert!(summary.contains("no harmless function"), "{why}: {summary}");
        }
    }

    #[test]
    fn rejects_non_pe() {
        assert!(standin_table(b"not a pe").is_err());
    }
}
