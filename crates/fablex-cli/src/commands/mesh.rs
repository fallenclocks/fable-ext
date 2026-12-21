//! `fablex mesh info | survey | survey-diff | check | build | export | layouts | sample`.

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
use crate::mesh::gltf_out::ExportOptions;
use crate::mesh::layout::{self, ModelbinLayout};
use crate::mesh::lint::{case_only_path_collisions, lint, LintContext};
use crate::mesh::model::ReferenceBody;
use crate::mesh::pipeline::{self, GltfInput};
use crate::mesh::{info, is_modelbin, lint_mod_meshes, sample, survey};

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
            sidecar,
            skeleton,
            mod_dir,
        } => {
            if pipeline::is_gltf(path) {
                if family.is_some() {
                    return Err("for glTF files, set the family in the sidecar".to_owned());
                }
                let input = GltfInput {
                    gltf: path.clone(),
                    sidecar: sidecar.clone(),
                    skeleton: skeleton.clone(),
                    mod_dir: mod_dir.clone(),
                    reference: reference.clone(),
                };
                return run_check_gltf(&input, *json, *strict);
            }
            if sidecar.is_some() || skeleton.is_some() || mod_dir.is_some() {
                return Err(
                    "--sidecar, --skeleton and --mod work on .gltf and .glb files".to_owned(),
                );
            }
            run_check(
                path,
                *json,
                reference.as_deref(),
                family.as_deref(),
                *strict,
            )
        }
        MeshCommand::Build {
            gltf,
            out,
            mod_dir,
            sidecar,
            skeleton,
            layout,
            strict,
            json,
        } => {
            let input = GltfInput {
                gltf: gltf.clone(),
                sidecar: sidecar.clone(),
                skeleton: skeleton.clone(),
                mod_dir: mod_dir.clone(),
                reference: None,
            };
            run_build(&input, out.as_deref(), layout.as_deref(), *strict, *json)
        }
        MeshCommand::Export {
            file,
            entry,
            out,
            skeleton_only,
            json,
        } => run_export(file, entry.as_deref(), out, *skeleton_only, *json)
            .map(|()| ExitCode::SUCCESS),
        MeshCommand::Layouts { json } => {
            if *json {
                let v: Vec<Value> = layout::LAYOUTS
                    .iter()
                    .map(|l| {
                        serde_json::json!({
                            "id": l.id(),
                            "summary": l.summary(),
                            "loads_in_game": l.loads_in_game(),
                        })
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            } else {
                for l in layout::LAYOUTS {
                    println!("{:<14} {}", l.id(), l.summary());
                }
                if layout::default_game_layout().is_none() {
                    println!("No game layout is known yet: it is added once the game's format is mapped.");
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        MeshCommand::Sample { dir } => run_sample(dir).map(|()| ExitCode::SUCCESS),
    }
}

fn print_report(report: &CheckReport, notes: &[String]) {
    for note in notes {
        println!("note: {note}");
    }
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

fn run_check_gltf(input: &GltfInput, json: bool, strict: bool) -> Result<ExitCode, String> {
    if !input.gltf.is_file() {
        return Err(format!("'{}' does not exist", input.gltf.display()));
    }
    let check = pipeline::check_gltf(input)?;
    let report = CheckReport::from_parts(Vec::new(), check.diagnostics.clone(), strict);
    if json {
        let text = serde_json::to_string_pretty(&report)
            .map_err(|e| format!("failed to serialize report: {e}"))?;
        println!("{text}");
    } else {
        let m = &check.model;
        println!(
            "{}: {} parts, {} bones, {} morph targets",
            input.gltf.display(),
            m.meshes.len(),
            m.skeleton.as_ref().map_or(0, |s| s.bones.len()),
            m.morph_targets.len()
        );
        if let Some(plan) = &check.plan {
            for d in &plan.declare {
                println!("extra bone: {} (parent {})", d.id, d.parent);
            }
        }
        print_report(&report, &check.notes);
    }
    Ok(if report.ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

fn pick_layout(id: Option<&str>) -> Result<&'static dyn ModelbinLayout, String> {
    match id {
        Some(id) => layout::find(id).ok_or_else(|| {
            let ids: Vec<&str> = layout::LAYOUTS.iter().map(|l| l.id()).collect();
            format!("unknown layout '{id}' (known: {})", ids.join(", "))
        }),
        None => layout::default_game_layout().ok_or_else(|| {
            "no game layout is known yet, so fablex cannot write a mesh the game loads. \
             To try the whole pipeline, pass --layout synthetic-v1 (a test layout the game cannot load)."
                .to_owned()
        }),
    }
}

fn run_build(
    input: &GltfInput,
    out: Option<&Path>,
    layout_id: Option<&str>,
    strict: bool,
    json: bool,
) -> Result<ExitCode, String> {
    if !input.gltf.is_file() {
        return Err(format!("'{}' does not exist", input.gltf.display()));
    }
    let layout = pick_layout(layout_id)?;
    let check = pipeline::check_gltf(input)?;
    let report = CheckReport::from_parts(Vec::new(), check.diagnostics.clone(), strict);
    let built = if report.ok {
        let (out_path, asset) =
            pipeline::output_path(out, input.mod_dir.as_deref(), &check.sidecar)?;
        Some(pipeline::build(
            &check,
            layout,
            &out_path,
            &asset,
            input.mod_dir.as_deref(),
        )?)
    } else {
        None
    };
    if json {
        let v = serde_json::json!({ "check": report, "build": built });
        println!(
            "{}",
            serde_json::to_string_pretty(&v).map_err(|e| format!("failed to serialize: {e}"))?
        );
    } else {
        print_report(&report, &check.notes);
        match &built {
            Some(b) => {
                println!(
                    "Built {} ({} bytes, layout {}): {} parts, {} bones, {} morph targets. Read back and matched.",
                    b.output, b.bytes, b.layout, b.parts, b.bones, b.morph_targets
                );
                if !b.loads_in_game {
                    println!(
                        "note: {} is a test layout. The game cannot load this file.",
                        b.layout
                    );
                }
                if let Some(f) = &b.extra_bones_file {
                    println!(
                        "Extra bones in {f}: {} declared by this mesh ({} added, {} changed, {} removed).",
                        b.extra_bones.len(),
                        b.extra_bones_added.len(),
                        b.extra_bones_changed.len(),
                        b.extra_bones_removed.len()
                    );
                }
            }
            None => println!("Nothing was written: fix the errors above and build again."),
        }
    }
    Ok(if built.is_some() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

fn read_input(file: &Path, entry: Option<&str>) -> Result<Vec<u8>, String> {
    if !file.is_file() {
        return Err(format!("'{}' does not exist", file.display()));
    }
    match entry {
        Some(raw) => {
            extract_zip_entry_from_file(file, raw, DEFAULT_MAX_ZIP_ENTRY_BYTES).map_err(|e| {
                format!(
                    "failed to extract entry '{}' from '{}': {e}",
                    normalize_zip_entry_path(raw),
                    file.display()
                )
            })
        }
        None => fs::read(file).map_err(|e| format!("failed to read '{}': {e}", file.display())),
    }
}

fn run_export(
    file: &Path,
    entry: Option<&str>,
    out: &Path,
    skeleton_only: bool,
    json: bool,
) -> Result<(), String> {
    let bytes = read_input(file, entry)?;
    let bundle = GrubBundle::parse(&bytes)
        .map_err(|e| format!("'{}' is not a readable model bundle: {e}", file.display()))?;
    let model = match decode(&bundle) {
        DecodeOutcome::Decoded(m) => m,
        DecodeOutcome::NotDecoded { reason } => {
            return Err(format!(
                "'{}' cannot be exported yet: {reason}. Run `fablex mesh survey` on the game folder and share the report to help add a decoder.",
                file.display()
            ))
        }
    };
    if skeleton_only && model.skeleton.is_none() {
        return Err(format!("'{}' has no skeleton", file.display()));
    }
    pipeline::write_gltf(&model, out, ExportOptions { skeleton_only })?;
    let bones = model.skeleton.as_ref().map_or(0, |s| s.bones.len());
    if json {
        let payload = serde_json::json!({
            "schema": "fablex.mesh-export/1",
            "ok": true,
            "input": file.display().to_string(),
            "entry": entry,
            "out": out.display().to_string(),
            "skeleton_only": skeleton_only,
            "parts": if skeleton_only { 0 } else { model.meshes.len() },
            "bones": bones,
            "morph_targets": if skeleton_only { 0 } else { model.morph_targets.len() },
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
        );
    } else {
        if skeleton_only {
            println!("Wrote {} ({bones} bones).", out.display());
        } else {
            println!(
                "Wrote {} ({} parts, {bones} bones, {} morph targets).",
                out.display(),
                model.meshes.len(),
                model.morph_targets.len()
            );
        }
        println!("Keep it on this machine: exported game meshes must not be shared or shipped.");
    }
    Ok(())
}

fn run_sample(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("failed to create '{}': {e}", dir.display()))?;
    let model = sample::model();
    let bytes = pipeline::write_verified(&model, &layout::synthetic::SyntheticV1)?;
    let mb = dir.join("sample_body.modelbin");
    fs::write(&mb, bytes).map_err(|e| format!("failed to write '{}': {e}", mb.display()))?;
    let rf = dir.join("sample_body.reference.json");
    let text = serde_json::to_string_pretty(&sample::reference())
        .map_err(|e| format!("failed to serialize: {e}"))?;
    fs::write(&rf, format!("{text}\n"))
        .map_err(|e| format!("failed to write '{}': {e}", rf.display()))?;
    println!("Wrote {} and {}.", mb.display(), rf.display());
    println!(
        "Next: fablex mesh export {} --skeleton-only -o {}",
        mb.display(),
        dir.join("sample_skeleton.glb").display()
    );
    Ok(())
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
