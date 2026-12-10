//! `fablex mesh info | survey | survey-diff | check`.

use std::fs;
use std::path::Path;
use std::process::ExitCode;

use fablex_scene::{CheckReport, Diagnostic};
use forzatech_formats::{
    extract_zip_entry_from_file, normalize_zip_entry_path, GrubBundle, DEFAULT_MAX_ZIP_ENTRY_BYTES,
};
use serde_json::Value;

use crate::cli::{MeshArgs, MeshCommand};
use crate::mesh::decode::{decode, DecodeOutcome};
use crate::mesh::lint::{case_only_path_collisions, lint, LintContext};
use crate::mesh::model::ReferenceBody;
use crate::mesh::{info, is_modelbin, lint_mod_meshes, survey};

/// Executes `fablex mesh <action>`.
pub fn execute(args: &MeshArgs) -> Result<ExitCode, String> {
    match &args.command {
        MeshCommand::Info { file, entry, json } => {
            run_info(file, entry.as_deref(), *json).map(|()| ExitCode::SUCCESS)
        }
        MeshCommand::Survey {
            dir,
            json,
            out,
            paths,
            all_grub,
            no_archives,
            label,
        } => {
            if !dir.exists() {
                return Err(format!("'{}' does not exist", dir.display()));
            }
            let report = survey::survey_dir(
                dir,
                &survey::SurveyOptions {
                    all_grub: *all_grub,
                    archives: !*no_archives,
                    paths: *paths,
                    label: label.clone(),
                },
            );
            let text = serde_json::to_string_pretty(&report)
                .map_err(|e| format!("failed to serialize survey: {e}"))?;
            if let Some(out) = out {
                fs::write(out, format!("{text}\n"))
                    .map_err(|e| format!("failed to write '{}': {e}", out.display()))?;
            }
            if *json {
                println!("{text}");
            } else {
                print!("{}", survey::render_text(&report));
                if let Some(out) = out {
                    println!("JSON report written to {}", out.display());
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        MeshCommand::SurveyDiff { a, b, json } => {
            let va = read_json(a)?;
            let vb = read_json(b)?;
            let diff = survey::diff_surveys(&va, &vb)?;
            if *json {
                let text = serde_json::to_string_pretty(&diff)
                    .map_err(|e| format!("failed to serialize diff: {e}"))?;
                println!("{text}");
            } else {
                print!("{}", survey::render_diff_text(&diff));
            }
            Ok(ExitCode::SUCCESS)
        }
        MeshCommand::Check {
            path,
            json,
            reference,
            family,
            strict,
        } => run_check(
            path,
            *json,
            reference.as_deref(),
            family.as_deref(),
            *strict,
        ),
    }
}

fn read_json(path: &Path) -> Result<Value, String> {
    let text = fs::read_to_string(path)
        .map_err(|e| format!("failed to read '{}': {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("'{}' is not valid JSON: {e}", path.display()))
}

fn run_info(file: &Path, entry: Option<&str>, json: bool) -> Result<(), String> {
    if !file.is_file() {
        return Err(format!("'{}' does not exist", file.display()));
    }
    let (entry_norm, bytes) = match entry {
        Some(raw) => {
            let norm = normalize_zip_entry_path(raw);
            let bytes = extract_zip_entry_from_file(file, raw, DEFAULT_MAX_ZIP_ENTRY_BYTES)
                .map_err(|e| {
                    format!(
                        "failed to extract entry '{norm}' from '{}': {e}",
                        file.display()
                    )
                })?;
            (Some(norm), bytes)
        }
        None => (
            None,
            fs::read(file).map_err(|e| format!("failed to read '{}': {e}", file.display()))?,
        ),
    };
    let bundle = GrubBundle::parse(&bytes)
        .map_err(|e| format!("'{}' is not a readable model bundle: {e}", file.display()))?;
    let report = info::build_report(&file.display().to_string(), entry_norm.as_deref(), &bundle);
    if json {
        let text = serde_json::to_string_pretty(&report)
            .map_err(|e| format!("failed to serialize mesh info: {e}"))?;
        println!("{text}");
    } else {
        print!("{}", info::render_text(&report));
    }
    Ok(())
}

fn load_reference(path: Option<&Path>) -> Result<Option<ReferenceBody>, String> {
    let Some(path) = path else { return Ok(None) };
    let v = read_json(path)?;
    serde_json::from_value(v).map(Some).map_err(|e| {
        format!(
            "'{}' is not body family reference data: {e}",
            path.display()
        )
    })
}

fn run_check(
    path: &Path,
    json: bool,
    reference: Option<&Path>,
    family: Option<&str>,
    strict: bool,
) -> Result<ExitCode, String> {
    if !path.exists() {
        return Err(format!("'{}' does not exist", path.display()));
    }
    let reference = load_reference(reference)?;
    let mut diagnostics: Vec<Diagnostic> = Vec::new();
    let mut not_decoded = 0usize;
    let mut files = 0usize;

    if path.is_file() {
        files = 1;
        let loc = path.display().to_string();
        let bytes =
            fs::read(path).map_err(|e| format!("failed to read '{}': {e}", path.display()))?;
        let bundle = GrubBundle::parse(&bytes)
            .map_err(|e| format!("'{}' is not a readable model bundle: {e}", path.display()))?;
        let mut ctx = LintContext::new("", &loc);
        ctx.reference_body = reference.as_ref();
        ctx.declared_family = family;
        match decode(&bundle) {
            DecodeOutcome::Decoded(model) => diagnostics.extend(lint(&model, &ctx)),
            DecodeOutcome::NotDecoded { reason } => {
                not_decoded = 1;
                if !json {
                    println!(
                        "{}: not decoded ({reason}); only the bundle was checked.",
                        path.display()
                    );
                }
            }
        }
    } else {
        let mod_dirs: Vec<(String, std::path::PathBuf)> = if path.join("manifest.json").is_file() {
            vec![(dir_name(path), path.to_path_buf())]
        } else {
            let mut v: Vec<_> = fs::read_dir(path)
                .map_err(|e| format!("failed to read '{}': {e}", path.display()))?
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.join("manifest.json").is_file())
                .map(|p| (dir_name(&p), p))
                .collect();
            v.sort();
            v
        };
        if reference.is_some() || family.is_some() {
            return Err("--reference and --family work on a single .modelbin file".to_owned());
        }
        let mut shipped = Vec::new();
        for (mod_id, dir) in &mod_dirs {
            let (paths, nd) = lint_mod_meshes(mod_id, dir, &mut diagnostics);
            files += paths
                .iter()
                .filter(|p| is_modelbin(Path::new(&p.vpath)))
                .count();
            not_decoded += nd;
            shipped.extend(paths);
        }
        diagnostics.extend(case_only_path_collisions(&shipped, &[]));
    }

    let report = CheckReport::from_parts(Vec::new(), diagnostics, strict);
    if json {
        let text = serde_json::to_string_pretty(&report)
            .map_err(|e| format!("failed to serialize report: {e}"))?;
        println!("{text}");
    } else {
        println!(
            "Mesh files: {files} ({not_decoded} not decoded yet, so only path and header checks ran on them)"
        );
        for diag in &report.diagnostics {
            println!("{diag}");
            println!("  why: {}", diag.why);
            println!("  fix: {}", diag.how_to_fix);
        }
        println!(
            "Summary: ok={} | errors={} warnings={} info={}",
            report.ok, report.summary.errors, report.summary.warnings, report.summary.info
        );
    }
    Ok(if report.ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

fn dir_name(p: &Path) -> String {
    p.file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_owned()
}
