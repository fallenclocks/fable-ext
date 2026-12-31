//! `fablex patch-gen` — synthesizes attribute-keyed, zero-`[N]`, schema-validated `.patch.json`
//! files from a `(base, edited)` pair of `.bxml`, `.xml`, `.str`, or JSON `DataDocument` files.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use fablex_bxml::{
    synthesize_bxml_patch, synthesize_data_patch, synthesize_str_patch, NumericDiffMode,
    PatchGenOptions, PatchGenOutcome, TextXml,
};
use fablex_formats::{detect_format, AssetFormat, BxmlDocument, StrTable};
use fablex_scene::{DataDocument, PatchDocument};
use serde::Serialize;

use crate::cli::{PatchGenArgs, PatchNumericMode};
use crate::schemas::{SchemaKind, SchemaSuite};

/// Executes `fablex patch-gen <base> <edited> [--target <vpath>] [-o <out.patch.json>]`.
pub fn execute(args: &PatchGenArgs) -> Result<ExitCode, String> {
    let target = resolve_target_vpath(&args.base, &args.edited, args.target.as_deref())?;
    let mut opts = PatchGenOptions::new(target.clone());
    opts.numeric_mode = match args.numeric {
        PatchNumericMode::Set => NumericDiffMode::Set,
        PatchNumericMode::Add => NumericDiffMode::Add,
        PatchNumericMode::Multiply => NumericDiffMode::Multiply,
    };
    opts.weak = args.weak;
    opts.prefer_upsert = args.prefer_upsert;
    opts.exclusive = args.exclusive;
    opts.description = args.description.clone();
    opts.verify_roundtrip = true;

    let base_bytes = fs::read(&args.base)
        .map_err(|e| format!("failed reading base file '{}': {e}", args.base.display()))?;
    let edited_bytes = fs::read(&args.edited).map_err(|e| {
        format!(
            "failed reading edited file '{}': {e}",
            args.edited.display()
        )
    })?;

    let outcome =
        synthesize_from_pair(&args.base, &base_bytes, &args.edited, &edited_bytes, &opts)?;

    match outcome {
        PatchGenOutcome::NoChanges => {
            if args.json {
                let rep = PatchGenJsonReport {
                    schema: "fablex.patch-gen/1",
                    status: "no_changes",
                    target,
                    operations_count: 0,
                    op_counts: BTreeMap::new(),
                    verified: true,
                    required_capabilities: Vec::new(),
                    output_path: None,
                    patch: None,
                };
                println!(
                    "{}",
                    serde_json::to_string_pretty(&rep).map_err(|e| e.to_string())?
                );
            } else {
                eprintln!(
                    "No semantic differences between '{}' and '{}'; no .patch.json written.",
                    args.base.display(),
                    args.edited.display()
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        PatchGenOutcome::Generated {
            document,
            op_counts,
            verified,
        } => {
            // Double-check against the Draft 2020-12 `schemas/patch.schema.json` validator!
            let patch_val = serde_json::to_value(&document)
                .map_err(|e| format!("failed serializing PatchDocument: {e}"))?;
            let schemas = SchemaSuite::compile()?;
            let schema_errs = schemas.validate(SchemaKind::Patch, &patch_val);
            if !schema_errs.is_empty() {
                return Err(format!(
                    "synthesized patch violated schemas/patch.schema.json: {}",
                    schema_errs.join("; ")
                ));
            }

            let pretty_patch = serde_json::to_string_pretty(&document)
                .map_err(|e| format!("failed formatting PatchDocument JSON: {e}"))?;

            if let Some(ref out_path) = args.out {
                write_text_atomic(out_path, &(pretty_patch.clone() + "\n"))?;
            }

            let req_caps: Vec<String> = document
                .required_patch_capabilities()
                .into_iter()
                .map(str::to_owned)
                .collect();

            if args.json {
                let rep = PatchGenJsonReport {
                    schema: "fablex.patch-gen/1",
                    status: "generated",
                    target,
                    operations_count: document.operations.len(),
                    op_counts,
                    verified,
                    required_capabilities: req_caps,
                    output_path: args.out.as_ref().map(|p| p.display().to_string()),
                    patch: Some(document),
                };
                println!(
                    "{}",
                    serde_json::to_string_pretty(&rep).map_err(|e| e.to_string())?
                );
            } else if let Some(ref out_path) = args.out {
                println!(
                    "Synthesized {} operation(s) for '{}' (verified={}) -> {}",
                    document.operations.len(),
                    target,
                    verified,
                    out_path.display()
                );
                if !req_caps.is_empty() {
                    println!(
                        "  Note: add required_capabilities {:?} to your mod's manifest.json.",
                        req_caps
                    );
                }
            } else {
                println!("{pretty_patch}");
            }

            Ok(ExitCode::SUCCESS)
        }
    }
}

#[derive(Debug, Serialize)]
struct PatchGenJsonReport {
    schema: &'static str,
    status: &'static str,
    target: String,
    operations_count: usize,
    op_counts: BTreeMap<String, usize>,
    verified: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    required_capabilities: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    patch: Option<PatchDocument>,
}

fn resolve_target_vpath(
    base: &Path,
    edited: &Path,
    explicit: Option<&str>,
) -> Result<String, String> {
    if let Some(t) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(t.replace('\\', "/"));
    }
    for candidate in [edited, base] {
        let norm = candidate.to_string_lossy().replace('\\', "/");
        if let Some((_, rel)) = norm.rsplit_once("/assets/") {
            if !rel.is_empty() {
                return Ok(rel.to_owned());
            }
        }
    }
    Err(
        "missing --target <VPATH> (for example `--target Media/Data/Items.bxml`), and could not infer one from an `assets/` path"
            .to_owned(),
    )
}

fn synthesize_from_pair(
    base_path: &Path,
    base_bytes: &[u8],
    edited_path: &Path,
    edited_bytes: &[u8],
    opts: &PatchGenOptions,
) -> Result<PatchGenOutcome, String> {
    let base_ext = base_path.extension().and_then(|e| e.to_str());
    let edited_ext = edited_path.extension().and_then(|e| e.to_str());
    let base_fmt = detect_format(base_bytes, base_ext);
    let edited_fmt = detect_format(edited_bytes, edited_ext);

    if TextXml::is_likely(base_bytes) && TextXml::is_likely(edited_bytes) {
        let read = |path: &Path, bytes: &[u8]| {
            TextXml::parse(bytes)
                .map(|xml| xml.to_data_document())
                .map_err(|e| format!("failed parsing .xml '{}': {e}", path.display()))
        };
        let base = read(base_path, base_bytes)?;
        let edited = read(edited_path, edited_bytes)?;
        return synthesize_data_patch(&base, &edited, opts).map_err(|e| e.to_string());
    }

    match (base_fmt, edited_fmt) {
        (AssetFormat::Bxml, AssetFormat::Bxml) => {
            let b = BxmlDocument::from_bytes(base_bytes)
                .map_err(|e| format!("failed parsing base .bxml '{}': {e}", base_path.display()))?;
            let e = BxmlDocument::from_bytes(edited_bytes).map_err(|err| {
                format!(
                    "failed parsing edited .bxml '{}': {err}",
                    edited_path.display()
                )
            })?;
            synthesize_bxml_patch(&b, &e, opts).map_err(|e| e.to_string())
        }
        (AssetFormat::StrTable, AssetFormat::StrTable) => {
            let b = StrTable::from_bytes(base_bytes)
                .map_err(|e| format!("failed parsing base .str '{}': {e}", base_path.display()))?;
            let e = StrTable::from_bytes(edited_bytes).map_err(|err| {
                format!(
                    "failed parsing edited .str '{}': {err}",
                    edited_path.display()
                )
            })?;
            synthesize_str_patch(&b, &e, opts).map_err(|e| e.to_string())
        }
        _ if base_ext.is_some_and(|e| e.eq_ignore_ascii_case("json"))
            && edited_ext.is_some_and(|e| e.eq_ignore_ascii_case("json")) =>
        {
            let b: DataDocument = serde_json::from_slice(base_bytes).map_err(|e| {
                format!(
                    "failed parsing base DataDocument JSON '{}': {e}",
                    base_path.display()
                )
            })?;
            let e: DataDocument = serde_json::from_slice(edited_bytes).map_err(|err| {
                format!(
                    "failed parsing edited DataDocument JSON '{}': {err}",
                    edited_path.display()
                )
            })?;
            synthesize_data_patch(&b, &e, opts).map_err(|e| e.to_string())
        }
        _ => Err(format!(
            "unsupported or mismatched input formats for patch-gen: base='{}' ({base_fmt:?}), edited='{}' ({edited_fmt:?}); provide a pair of .bxml, .xml, .str, or DataDocument .json files",
            base_path.display(),
            edited_path.display()
        )),
    }
}

fn write_text_atomic(dest: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed creating '{}': {e}", parent.display()))?;
        }
    }
    let tmp = dest.with_extension("patch.json.tmp");
    fs::write(&tmp, content.as_bytes())
        .map_err(|e| format!("failed writing '{}': {e}", tmp.display()))?;
    if fs::rename(&tmp, dest).is_err() {
        let _ = fs::remove_file(dest);
        fs::rename(&tmp, dest).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("failed finalizing '{}': {e}", dest.display())
        })?;
    }
    Ok(())
}
