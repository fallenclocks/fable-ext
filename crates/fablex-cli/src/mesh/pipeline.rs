//! The glTF side of the mesh compiler: check a glTF file, build a `.modelbin` from it, and
//! export a decoded `.modelbin` back to glTF. `fablex mesh check|build|export` and the Blender
//! add-on (through the CLI) all go through here.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use fablex_scene::{Diagnostic, ErrorCode, Severity};
use forzatech_formats::GrubBundle;
use serde::Serialize;

use super::compare::compare_models;
use super::decode::{decode, DecodeOutcome};
use super::extra_bones::{self, MergeReport, Plan};
use super::gltf_in::{self, IssueLevel};
use super::gltf_out::{self, ExportOptions};
use super::layout::ModelbinLayout;
use super::lint::{lint, LintContext};
use super::model::{MeshModel, ReferenceBody};
use super::sidecar::{self, LoadedSidecar};

/// Tolerance used when a build is decoded again and compared with its input.
pub const VERIFY_TOLERANCE: f32 = 1.0e-4;

/// `true` for `.gltf` and `.glb` paths (any case).
#[must_use]
pub fn is_gltf(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("gltf") || e.eq_ignore_ascii_case("glb"))
}

/// Inputs for checking or building one glTF file.
#[derive(Debug, Clone, Default)]
pub struct GltfInput {
    /// The `.gltf` / `.glb` file.
    pub gltf: PathBuf,
    /// Sidecar to use instead of `<stem>.fablex.json`.
    pub sidecar: Option<PathBuf>,
    /// Target skeleton glTF, overriding the sidecar's `skeleton`.
    pub skeleton: Option<PathBuf>,
    /// Mod folder the mesh belongs to (with `manifest.json`).
    pub mod_dir: Option<PathBuf>,
    /// Body family reference data, overriding the sidecar's `reference`.
    pub reference: Option<PathBuf>,
}

/// Result of checking a glTF file.
#[derive(Debug, Clone)]
pub struct GltfCheck {
    /// The model, with extra bones renamed to their declared ids and materials mapped.
    pub model: MeshModel,
    /// Findings.
    pub diagnostics: Vec<Diagnostic>,
    /// Extra bone plan, when a target skeleton was known.
    pub plan: Option<Plan>,
    /// The sidecar used.
    pub sidecar: LoadedSidecar,
    /// The mod id, when `mod_dir` was given.
    pub mod_id: Option<String>,
    /// Plain-language notes on what was not checked.
    pub notes: Vec<String>,
}

/// Reads `mod_id` from a mod folder's `manifest.json`.
///
/// # Errors
/// Returns a one-line reason when the manifest is missing or has no `mod_id`.
pub fn read_mod_id(mod_dir: &Path) -> Result<String, String> {
    let path = mod_dir.join("manifest.json");
    let text = fs::read_to_string(&path)
        .map_err(|e| format!("failed to read '{}': {e}", path.display()))?;
    let v: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("'{}' is not valid JSON: {e}", path.display()))?;
    v.get("mod_id")
        .and_then(|m| m.as_str())
        .map(str::to_owned)
        .ok_or_else(|| format!("'{}' has no mod_id", path.display()))
}

/// Renames morph targets through a sidecar `morphs` map (glTF name to channel ID).
pub fn rename_morphs(model: &mut MeshModel, map: &std::collections::BTreeMap<String, String>) {
    if map.is_empty() {
        return;
    }
    let rename = |n: &mut String| {
        if let Some(to) = map.get(n.as_str()) {
            n.clone_from(to);
        }
    };
    for n in &mut model.morph_targets {
        rename(n);
    }
    for part in &mut model.meshes {
        for m in &mut part.morphs {
            rename(&mut m.name);
        }
    }
}

/// Morph channel IDs declared by `mod_dir` and every other mod next to it.
#[must_use]
pub fn declared_morph_channels(mods_dir: &Path, mod_dir: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut dirs: Vec<PathBuf> = vec![mod_dir.to_path_buf()];
    if let Ok(entries) = fs::read_dir(mods_dir) {
        dirs.extend(
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.join("manifest.json").is_file()),
        );
    }
    for d in dirs {
        let Ok(text) = fs::read_to_string(d.join(fablex_character::MORPHS_FILE)) else {
            continue;
        };
        if let Ok(f) = serde_json::from_str::<fablex_character::MorphsFile>(&text) {
            out.extend(f.channels.into_iter().map(|c| c.id));
        }
    }
    out
}

/// Bone names of a target skeleton glTF.
///
/// # Errors
/// Returns a one-line reason when the file cannot be read or has no skeleton.
pub fn read_skeleton_names(path: &Path) -> Result<Vec<String>, String> {
    let import = gltf_in::read_path(path)?;
    let sk = import
        .model
        .skeleton
        .ok_or_else(|| format!("'{}' has no skeleton", path.display()))?;
    Ok(sk.bones.into_iter().map(|b| b.name).collect())
}

fn load_reference(path: &Path) -> Result<ReferenceBody, String> {
    let text = fs::read_to_string(path)
        .map_err(|e| format!("failed to read '{}': {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| {
        format!(
            "'{}' is not body family reference data: {e}",
            path.display()
        )
    })
}

/// Checks one glTF file: conventions, extra bones and every mesh lint rule.
///
/// # Errors
/// Returns a one-line reason when an input file cannot be read at all.
#[allow(clippy::too_many_lines)]
pub fn check_gltf(input: &GltfInput) -> Result<GltfCheck, String> {
    let loc = input.gltf.display().to_string();
    let sidecar = sidecar::load(&input.gltf, input.sidecar.as_deref())?;
    let import = gltf_in::read_path(&input.gltf)?;
    let mut model = import.model;
    let mut notes = Vec::new();

    let mod_id = match &input.mod_dir {
        Some(dir) => Some(read_mod_id(dir)?),
        None => None,
    };
    let mods = mod_id
        .as_deref()
        .map(|m| vec![m.to_owned()])
        .unwrap_or_default();
    let mk = |code: ErrorCode,
              sev: Severity,
              object: Option<&str>,
              what: String,
              why: String,
              how: &str| {
        let location = match object {
            Some(o) => format!("{loc}#{o}"),
            None => loc.clone(),
        };
        Diagnostic::new(code, sev, what, mods.clone(), why, how.to_owned()).with_location(location)
    };

    let mut diagnostics = Vec::new();
    for issue in &import.issues {
        let sev = match issue.level {
            IssueLevel::Error => Severity::Error,
            IssueLevel::Warning => Severity::Warning,
        };
        let what = match &issue.object {
            Some(o) => format!("'{o}': {}", issue.what),
            None => issue.what.clone(),
        };
        diagnostics.push(mk(
            ErrorCode::FxE235,
            sev,
            issue.object.as_deref(),
            what,
            "The mesh compiler cannot turn this into a game mesh as it is.".to_owned(),
            &issue.how,
        ));
    }

    // Map glTF material names to game materials.
    for m in &mut model.materials {
        if let Some(game) = sidecar.data.materials.get(&m.name) {
            m.name.clone_from(game);
        }
    }

    // Morph targets: rename through the sidecar, then check each is driven by a channel.
    rename_morphs(&mut model, &sidecar.data.morphs);
    let mut morph_diags = Vec::new();
    if !model.morph_targets.is_empty() {
        let channels: Option<BTreeSet<String>> = input
            .mod_dir
            .as_deref()
            .map(|dir| declared_morph_channels(dir.parent().unwrap_or(dir), dir));
        for target in &model.morph_targets {
            let linked = match &channels {
                Some(c) => c.contains(target),
                None => fablex_character::ids::split_namespaced(target).is_ok(),
            };
            if linked {
                continue;
            }
            let why = if channels.is_some() {
                format!("No installed mod declares a morph channel named '{target}', so nothing will drive this shape in game. It is kept in the mesh.")
            } else {
                format!("'{target}' is not named like a morph channel (`<mod_id>:<name>`), so nothing will drive this shape in game. It is kept in the mesh.")
            };
            morph_diags.push(mk(
                ErrorCode::FxE235,
                Severity::Warning,
                Some(target),
                format!("Morph target '{target}' is not linked to a morph channel"),
                why,
                "Name the shape key after a channel declared in a mod's character/morphs.json (for example `my_mod:muscle`), or map it in the sidecar's `morphs`.",
            ));
        }
        if channels.is_none() {
            notes.push(
                "No mod folder given (--mod), so morph targets were only checked for channel-shaped names, not against declared channels."
                    .to_owned(),
            );
        }
    }

    // Target skeleton.
    let skeleton_path = input
        .skeleton
        .clone()
        .or_else(|| sidecar.data.skeleton.as_ref().map(|s| sidecar.resolve(s)));
    let reference_path = input
        .reference
        .clone()
        .or_else(|| sidecar.data.reference.as_ref().map(|s| sidecar.resolve(s)));
    let reference = match &reference_path {
        Some(p) => Some(load_reference(p)?),
        None => None,
    };
    let target: Option<Vec<String>> = match &skeleton_path {
        Some(p) => Some(read_skeleton_names(p)?),
        None => reference.as_ref().map(|r| r.bones.clone()),
    };

    let elsewhere: BTreeSet<String> = match &input.mod_dir {
        Some(dir) => dir
            .parent()
            .map(|parent| extra_bones::declared_in_mods(parent, Some(dir)))
            .unwrap_or_default(),
        None => BTreeSet::new(),
    };

    let mut extra_ok: BTreeSet<String> = elsewhere.clone();
    let plan = match &target {
        Some(t) => {
            let plan = extra_bones::plan(
                &model,
                t,
                mod_id.as_deref().unwrap_or(extra_bones::UNKNOWN_MOD),
                &elsewhere,
            );
            for p in &plan.problems {
                let sev = if p.skinned {
                    Severity::Error
                } else {
                    Severity::Warning
                };
                diagnostics.push(mk(
                    ErrorCode::FxE234,
                    sev,
                    Some(&p.bone),
                    p.what.clone(),
                    if p.skinned {
                        "Vertices are weighted to it, and the game would not move them.".to_owned()
                    } else {
                        "No vertex uses it yet, so this is only a warning.".to_owned()
                    },
                    &p.how,
                ));
                // Reported once, as FX-E234, not again as FX-E220.
                extra_ok.insert(p.bone.clone());
            }
            extra_bones::apply_renames(&mut model, &plan);
            extra_ok.extend(plan.declare.iter().map(|d| d.id.clone()));
            Some(plan)
        }
        None => {
            if model.skeleton.is_some() {
                notes.push(
                    "No target skeleton given (sidecar `skeleton` or --skeleton), so bones were not checked against the character and extra bones were not planned."
                        .to_owned(),
                );
            }
            None
        }
    };

    let mut ctx = LintContext::new(mod_id.as_deref().unwrap_or(""), &loc);
    ctx.target_skeleton = target.as_deref();
    ctx.extra_bones = Some(&extra_ok);
    ctx.declared_family = sidecar.data.family.as_deref();
    ctx.reference_body = reference.as_ref();
    if let Some(m) = sidecar.data.max_influences {
        ctx.default_max_influences = m;
    }
    diagnostics.extend(lint(&model, &ctx));
    diagnostics.extend(morph_diags);

    Ok(GltfCheck {
        model,
        diagnostics,
        plan,
        sidecar,
        mod_id,
        notes,
    })
}

/// What a build wrote.
#[derive(Debug, Clone, Serialize)]
pub struct BuildOutcome {
    /// Output `.modelbin`.
    pub output: String,
    /// Layout id.
    pub layout: String,
    /// `false` for test layouts.
    pub loads_in_game: bool,
    /// Bytes written.
    pub bytes: usize,
    /// Parts, bones and morph targets written.
    pub parts: usize,
    /// Bones written.
    pub bones: usize,
    /// Morph targets written.
    pub morph_targets: usize,
    /// Extra bones file written, when `--mod` was given and a skeleton was known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extra_bones_file: Option<String>,
    /// Extra bone ids this mesh declares.
    pub extra_bones: Vec<String>,
    /// Ids added to the file.
    pub extra_bones_added: Vec<String>,
    /// Ids whose parent or rest pose changed.
    pub extra_bones_changed: Vec<String>,
    /// Ids removed because nothing uses them any more.
    pub extra_bones_removed: Vec<String>,
}

/// Where the build goes: `out`, or `<mod>/assets/<sidecar target>`. Also returns the asset path
/// relative to the mod folder, used in `used_by`.
///
/// # Errors
/// Returns a one-line reason when neither is given.
pub fn output_path(
    out: Option<&Path>,
    mod_dir: Option<&Path>,
    sidecar: &LoadedSidecar,
) -> Result<(PathBuf, String), String> {
    let rel_target = sidecar
        .data
        .target
        .as_ref()
        .map(|t| format!("assets/{}", t.replace('\\', "/").trim_start_matches('/')));
    if let Some(out) = out {
        let rel = match (mod_dir, &rel_target) {
            (Some(m), _) => out.strip_prefix(m).map_or_else(
                |_| out.display().to_string(),
                |r| r.to_string_lossy().replace('\\', "/"),
            ),
            (None, Some(t)) => t.clone(),
            (None, None) => out.display().to_string(),
        };
        return Ok((out.to_path_buf(), rel));
    }
    match (mod_dir, rel_target) {
        (Some(m), Some(t)) => {
            if t.split('/').any(|c| c == "..") {
                return Err(format!(
                    "sidecar target '{t}' must stay inside the mod folder"
                ));
            }
            Ok((m.join(&t), t))
        }
        (Some(_), None) => Err(
            "the sidecar has no `target` (the game path this mesh replaces); set it or pass --out"
                .to_owned(),
        ),
        (None, _) => {
            Err("say where to write the mesh: --out <file> or --mod <mod folder>".to_owned())
        }
    }
}

/// Writes `model` with `layout`, decodes the bytes again and compares them with the input.
///
/// # Errors
/// Returns a one-line reason when writing fails or the written file does not read back the same.
pub fn write_verified(model: &MeshModel, layout: &dyn ModelbinLayout) -> Result<Vec<u8>, String> {
    let bytes = layout.write(model)?;
    let bundle = GrubBundle::parse(&bytes).map_err(|e| {
        format!(
            "the {} writer produced an unreadable bundle: {e}",
            layout.id()
        )
    })?;
    match decode(&bundle) {
        DecodeOutcome::Decoded(back) => {
            let diffs = compare_models(model, &back, VERIFY_TOLERANCE);
            if !diffs.is_empty() {
                return Err(format!(
                    "the {} file does not read back the same: {}",
                    layout.id(),
                    diffs.join("; ")
                ));
            }
        }
        DecodeOutcome::NotDecoded { reason } => {
            return Err(format!(
                "the {} file could not be read back: {reason}",
                layout.id()
            ))
        }
    }
    Ok(bytes)
}

/// Builds a checked model into `out`, and merges extra bone declarations into the mod.
///
/// # Errors
/// Returns a one-line reason on I/O failure or when the written file does not read back the same.
pub fn build(
    check: &GltfCheck,
    layout: &dyn ModelbinLayout,
    out: &Path,
    asset: &str,
    mod_dir: Option<&Path>,
) -> Result<BuildOutcome, String> {
    let bytes = write_verified(&check.model, layout)?;
    if let Some(dir) = out.parent() {
        if !dir.as_os_str().is_empty() {
            fs::create_dir_all(dir)
                .map_err(|e| format!("failed to create '{}': {e}", dir.display()))?;
        }
    }
    fs::write(out, &bytes).map_err(|e| format!("failed to write '{}': {e}", out.display()))?;

    let mut outcome = BuildOutcome {
        output: out.display().to_string(),
        layout: layout.id().to_owned(),
        loads_in_game: layout.loads_in_game(),
        bytes: bytes.len(),
        parts: check.model.meshes.len(),
        bones: check.model.skeleton.as_ref().map_or(0, |s| s.bones.len()),
        morph_targets: check.model.morph_targets.len(),
        extra_bones_file: None,
        extra_bones: Vec::new(),
        extra_bones_added: Vec::new(),
        extra_bones_changed: Vec::new(),
        extra_bones_removed: Vec::new(),
    };
    if let (Some(dir), Some(plan)) = (mod_dir, &check.plan) {
        let mut file = extra_bones::load(dir)?;
        let MergeReport {
            added,
            changed,
            removed,
        } = extra_bones::merge(&mut file, plan, asset);
        let touched = !added.is_empty() || !changed.is_empty() || !removed.is_empty();
        if touched || extra_bones::file_path(dir).is_file() {
            let path = extra_bones::save(dir, &file)?;
            outcome.extra_bones_file = Some(path.display().to_string());
        }
        outcome.extra_bones = plan.declare.iter().map(|d| d.id.clone()).collect();
        outcome.extra_bones_added = added;
        outcome.extra_bones_changed = changed;
        outcome.extra_bones_removed = removed;
    }
    Ok(outcome)
}

/// Writes `model` as glTF: `.gltf` (text, embedded buffer) or anything else as `.glb`.
///
/// # Errors
/// Returns a one-line reason on I/O failure or when the model cannot be written.
pub fn write_gltf(model: &MeshModel, out: &Path, opts: ExportOptions) -> Result<(), String> {
    let text = out
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("gltf"));
    if let Some(dir) = out.parent() {
        if !dir.as_os_str().is_empty() {
            fs::create_dir_all(dir)
                .map_err(|e| format!("failed to create '{}': {e}", dir.display()))?;
        }
    }
    if text {
        let s = gltf_out::to_gltf_embedded(model, opts)?;
        fs::write(out, s)
    } else {
        let b = gltf_out::to_glb(model, opts)?;
        fs::write(out, b)
    }
    .map_err(|e| format!("failed to write '{}': {e}", out.display()))
}
