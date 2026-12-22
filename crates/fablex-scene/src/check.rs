//! High-level scene validation pipeline (`check_mods_dir`) tying together
//! discovery, [`LoadOrderSolver`], [`VfsRegistry`], and [`PatchEngine`].

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use fablex_bridge_api::{DomainId, OverrideSource, VPath};

use crate::content::{check_additive_override, collect_content, scan_new_assets, ContentRegistry};
use crate::data_doc::DataDocument;
use crate::diagnostics::{CheckReport, Diagnostic, ErrorCode, Severity};
use crate::manifest::{ManifestParseOptions, ModManifest};
use crate::patch::{ModPatch, PatchDocument, PatchEngine, ProvenanceTrace};
use crate::quest::{collect_quest_graphs, QuestGraphRegistry};
use crate::solver::{
    discover_with_owners, DiscoveredMods, DiscoveredOwners, LoadOrderInput, LoadOrderSolver,
    ModCandidate, ResolvedMod, SolveOptions,
};
use crate::spatial::{collect_spatial_deltas, SpatialDeltaRegistry};
use crate::vfs::VfsRegistry;

/// Options controlling [`check_mods_dir`] preflight simulation.
#[derive(Debug, Clone, Default)]
pub struct SceneCheckOptions {
    /// Optional explicit path to `fablex_load_order.json`.
    pub load_order_path: Option<PathBuf>,
    /// Optional active game build version / Steam BuildID (`FX-E103` & `when.build_gte`).
    pub game_build: Option<String>,
    /// Optional domain availability matrix (`FX-E109`).
    pub available_domains: Option<BTreeMap<DomainId, bool>>,
    /// Optional live capability flags (`FX-E111`); `None` skips the check.
    pub available_capabilities: Option<BTreeSet<String>>,
    /// Optional pre-decoded base [`DataDocument`]s keyed by normalized `VPath`.
    pub base_documents: BTreeMap<VPath, DataDocument>,
    /// When `true`, warnings fail [`CheckReport::ok`].
    pub strict: bool,
    /// Mods to treat as disabled (see [`crate::SolveOptions::excluded_mods`]).
    pub excluded_mods: BTreeSet<String>,
    /// Base-game item IDs (`fable:*`) when known; `None` accepts any well-formed `fable:`
    /// template in content records.
    pub known_base_items: Option<BTreeSet<String>>,
    /// Player-pinned strong-override winners from `[pipelines.winners]` in `_config/fablex.toml`.
    pub pipeline_winners: BTreeMap<String, String>,
    /// When `true` (runtime boot), unknown manifest fields report `FX-E117` ("may need a newer
    /// FableExt") instead of `FX-E101`. `fablex check` leaves this `false`.
    pub runtime_manifest_mode: bool,
    /// Optional running FableExt version override for `requires_fablex` checks (`None` uses the
    /// compiled crate version).
    pub fablex_version: Option<String>,
    /// Folders of mods that are not installed yet, checked as if they were: each replaces the
    /// installed copy with the same `mod_id`. A default `fablex_load_order.json` is ignored
    /// then, because it cannot list them.
    pub preview_mod_dirs: Vec<PathBuf>,
}

/// Complete scene preflight result returned by [`check_mods_dir`].
#[derive(Debug, Clone)]
pub struct SceneCheckOutcome {
    /// JSON-serializable report envelope matching `fablex check --json`.
    pub report: CheckReport,
    /// Resolved active mods in load order.
    pub resolved_mods: Vec<ResolvedMod>,
    /// Resolved VFS overlay registry.
    pub vfs: VfsRegistry,
    /// Per-target patch provenance traces keyed by target [`VPath`].
    pub traces: BTreeMap<VPath, ProvenanceTrace>,
    /// Patched [`DataDocument`] outputs for targets that had a base document.
    pub patched_documents: BTreeMap<VPath, DataDocument>,
    /// New content records (`content/*.json`) that passed their checks.
    pub content: ContentRegistry,
    /// Composed region-level spatial deltas (`world/*.json`) across active mods.
    pub spatial_deltas: SpatialDeltaRegistry,
    /// Statically verified co-save quest graphs (`quests/*.json`) across active mods.
    pub quest_graphs: QuestGraphRegistry,
}

/// Runs full scene validation (`discover_mods_dir` -> `LoadOrderSolver` -> `VfsRegistry` ->
/// `PatchEngine`) over `mods_dir`, returning a complete [`SceneCheckOutcome`].
#[must_use]
pub fn check_mods_dir(mods_dir: &Path, options: &SceneCheckOptions) -> SceneCheckOutcome {
    check_with_authored_assets(mods_dir, options, |_, _| None)
}

/// A decoded mod asset and an encoder retaining its original container layout.
pub struct AuthoredBase {
    /// Typed base for concrete selector and arithmetic checks.
    pub document: DataDocument,
    /// Encodes a complete successful patch result using the same container.
    pub encode: Box<AuthoredEncoder>,
}

impl std::fmt::Debug for AuthoredBase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthoredBase")
            .field("document", &self.document)
            .finish_non_exhaustive()
    }
}

/// Deterministic writer retaining the decoded asset's metadata for failure diagnosis.
pub type AuthoredEncoder = dyn Fn(&DataDocument) -> Result<Vec<u8>, String>;

/// Checks a scene with an optional codec for mod-authored whole-file winners.
/// Return `None` for unsupported formats. Explicit analysis bases take precedence.
/// Only the winning file is replaced, in place, after successful patching and encoding.
#[must_use]
pub fn check_with_authored_assets(
    mods_dir: &Path,
    options: &SceneCheckOptions,
    decode: impl Fn(&str, &Path) -> Option<Result<AuthoredBase, String>>,
) -> SceneCheckOutcome {
    check_with_discovery(mods_dir, options, decode, |_| {})
}

fn add_preview_mods(
    discovered: &mut DiscoveredMods,
    dirs: &[PathBuf],
    parse_opts: &ManifestParseOptions,
) {
    if dirs.is_empty() {
        return;
    }
    discovered.default_load_order_path = None;
    for dir in dirs {
        let manifest_path = dir.join("manifest.json");
        match ModManifest::from_file_with_options(&manifest_path, None, parse_opts) {
            Ok(manifest) => {
                discovered
                    .candidates
                    .retain(|c| c.manifest.mod_id != manifest.mod_id);
                discovered.candidates.push(ModCandidate {
                    manifest,
                    manifest_path: Some(manifest_path),
                    mod_dir: Some(dir.clone()),
                });
            }
            Err(diag) => discovered.diagnostics.push(diag),
        }
    }
    discovered
        .candidates
        .sort_by(|a, b| a.manifest.mod_id.cmp(&b.manifest.mod_id));
}

/// As [`check_with_authored_assets`], exposing discovery before load-order filtering.
/// The observer runs once when discovery succeeds, including for an empty directory.
#[must_use]
pub fn check_with_discovery(
    mods_dir: &Path,
    options: &SceneCheckOptions,
    decode: impl Fn(&str, &Path) -> Option<Result<AuthoredBase, String>>,
    observe: impl FnOnce(DiscoveredOwners),
) -> SceneCheckOutcome {
    let parse_opts = ManifestParseOptions {
        runtime_mode: options.runtime_manifest_mode,
        fablex_version: options.fablex_version.clone(),
    };
    let mut owners = DiscoveredOwners::default();
    let mut discovered = match discover_with_owners(mods_dir, &parse_opts, &mut owners) {
        Ok(d) => d,
        Err(diag) => {
            return SceneCheckOutcome {
                report: CheckReport::from_parts(Vec::new(), vec![diag], options.strict),
                resolved_mods: Vec::new(),
                vfs: VfsRegistry::new(),
                traces: BTreeMap::new(),
                patched_documents: BTreeMap::new(),
                content: ContentRegistry::default(),
                spatial_deltas: SpatialDeltaRegistry::default(),
                quest_graphs: QuestGraphRegistry::default(),
            };
        }
    };

    observe(owners);
    add_preview_mods(&mut discovered, &options.preview_mod_dirs, &parse_opts);
    let lo_input = options
        .load_order_path
        .clone()
        .or(discovered.default_load_order_path.clone())
        .map(LoadOrderInput::File);

    let solve_opts = SolveOptions {
        load_order: lo_input,
        game_build: options.game_build.clone(),
        available_domains: options.available_domains.clone(),
        available_capabilities: options.available_capabilities.clone(),
        excluded_mods: options.excluded_mods.clone(),
    };

    let solved =
        LoadOrderSolver::solve(&discovered.candidates, discovered.diagnostics, &solve_opts);
    let mut diagnostics = solved.diagnostics;
    let loaded_mods: BTreeSet<String> = solved.load_order_ids.iter().cloned().collect();

    let mut vfs = VfsRegistry::new();
    let mut patches_by_target: BTreeMap<VPath, Vec<ModPatch>> = BTreeMap::new();

    // New files first: their namespace decides which assets/ files may land under it.
    let (new_files, new_file_sources, new_file_diags) = scan_new_assets(&solved.ordered_mods);
    diagnostics.extend(new_file_diags);
    let load_rank: BTreeMap<&str, usize> = solved
        .ordered_mods
        .iter()
        .enumerate()
        .map(|(i, m)| (m.mod_id.as_str(), i))
        .collect();

    for resolved in &solved.ordered_mods {
        vfs.register_exclusive_paths(&resolved.mod_id, &resolved.manifest.exclusive_paths);

        for (owner, vp, abs) in &new_file_sources {
            if owner == &resolved.mod_id {
                vfs.mount_asset(owner, vp.clone(), OverrideSource::FilePath(abs.clone()));
            }
        }

        if let Some(ref mod_dir) = resolved.mod_dir {
            // Collect loose assets/ overrides in deterministic relative order.
            let assets_dir = mod_dir.join("assets");
            if assets_dir.is_dir() {
                let asset_files = collect_files_sorted(&assets_dir);
                for abs_file in asset_files {
                    if let Ok(rel) = abs_file.strip_prefix(&assets_dir) {
                        match VPath::from_relative_path(rel) {
                            Ok(vp) => {
                                if !check_additive_override(
                                    &resolved.mod_id,
                                    &vp,
                                    &new_files,
                                    &load_rank,
                                    &mut diagnostics,
                                ) {
                                    continue;
                                }
                                vfs.mount_asset(
                                    &resolved.mod_id,
                                    vp,
                                    OverrideSource::FilePath(abs_file),
                                );
                            }
                            Err(err) => {
                                diagnostics.push(
                                    Diagnostic::new(
                                        ErrorCode::FxE201,
                                        Severity::Error,
                                        format!(
                                            "Invalid virtual asset path '{}' in '{}'",
                                            rel.display(),
                                            resolved.mod_id
                                        ),
                                        vec![resolved.mod_id.clone()],
                                        err.to_string(),
                                        "Ensure asset paths inside assets/ contain valid relative forward-slash segments.",
                                    )
                                    .with_location(abs_file.display().to_string()),
                                );
                            }
                        }
                    }
                }
            }

            // Discover *.patch.json from patches/ plus any extra entries declared in manifest.tiers.patches.
            let mut patch_files: BTreeSet<PathBuf> = BTreeSet::new();
            let patches_dir = mod_dir.join("patches");
            if patches_dir.is_dir() {
                for p in collect_files_sorted(&patches_dir) {
                    if p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.ends_with(".patch.json"))
                    {
                        patch_files.insert(p);
                    }
                }
            }
            if let Some(ref tiers) = resolved.manifest.tiers {
                for rel_vp in &tiers.patches {
                    patch_files.insert(mod_dir.join(rel_vp.as_str()));
                }
            }

            let mod_config =
                crate::patch::load_mod_config_json(mods_dir, mod_dir, &resolved.mod_id);
            for pfile in patch_files {
                match PatchDocument::from_file(&pfile, &resolved.mod_id) {
                    Ok(raw_doc) => {
                        for cap in raw_doc.required_patch_capabilities() {
                            if !resolved
                                .manifest
                                .required_capabilities
                                .iter()
                                .any(|c| c == cap)
                            {
                                diagnostics.push(
                                    Diagnostic::new(
                                        ErrorCode::FxE111,
                                        Severity::Error,
                                        format!(
                                            "Mod '{}' uses a patch operation requiring capability '{cap}' without declaring it in manifest.json",
                                            resolved.mod_id
                                        ),
                                        vec![resolved.mod_id.clone()],
                                        format!(
                                            "Patch '{}' uses an operation guarded by capability '{cap}', which must be listed in manifest.json `required_capabilities` so older FableExt builds disable the mod cleanly.",
                                            pfile.display()
                                        ),
                                        format!(
                                            "Add \"{cap}\" to `required_capabilities` in manifest.json."
                                        ),
                                    )
                                    .with_location(pfile.display().to_string()),
                                );
                            }
                        }
                        let (bound_doc, cfg_errors) = raw_doc.bind_config(mod_config.as_ref());
                        for (code, msg) in cfg_errors {
                            diagnostics.push(
                                Diagnostic::new(
                                    code,
                                    Severity::Error,
                                    "Config-driven patch binding failed type validation",
                                    vec![resolved.mod_id.clone()],
                                    msg,
                                    "Update the mod's _config/<mod_id>.toml value to match the patch operation's expected type.",
                                )
                                .with_location(pfile.display().to_string()),
                            );
                        }
                        let Some(doc) = bound_doc else {
                            continue;
                        };
                        vfs.record_patch_target(&resolved.mod_id, doc.target.clone());
                        patches_by_target
                            .entry(doc.target.clone())
                            .or_default()
                            .push(ModPatch {
                                mod_id: resolved.mod_id.clone(),
                                source_location: Some(pfile.display().to_string()),
                                document: doc,
                            });
                    }
                    Err(diag) => {
                        diagnostics.push(diag);
                    }
                }
            }
        }
    }

    diagnostics.extend(vfs.take_diagnostics());

    let content = collect_content(
        &solved.ordered_mods,
        &new_files,
        options.known_base_items.as_ref(),
    );
    diagnostics.extend(content.diagnostics);

    let spatial = collect_spatial_deltas(&solved.ordered_mods);
    diagnostics.extend(spatial.diagnostics);

    let quests = collect_quest_graphs(&solved.ordered_mods);
    diagnostics.extend(quests.diagnostics);

    // Check declared `pipeline_overrides` collisions across active mods (Rule 8: FX-W250 / FX-I251).
    let mut seam_declarers: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for resolved in &solved.ordered_mods {
        for seam in &resolved.manifest.pipeline_overrides {
            seam_declarers
                .entry(seam.as_str())
                .or_default()
                .push(resolved.mod_id.as_str());
        }
    }
    for (seam, mods) in seam_declarers {
        if mods.len() < 2 {
            continue;
        }
        let mod_list: Vec<String> = mods.iter().map(|m| (*m).to_owned()).collect();
        let names = mods.join(", ");
        if let Some(pinned) = options.pipeline_winners.get(seam) {
            if mods.contains(&pinned.as_str()) {
                diagnostics.push(Diagnostic::new(
                    ErrorCode::FxI251,
                    Severity::Info,
                    format!(
                        "Pipeline override on '{seam}' pinned to '{pinned}' (shadowing other declarers: {names})"
                    ),
                    mod_list,
                    format!(
                        "Multiple active mods ({names}) declare an override on '{seam}', and [pipelines.winners] pins '{pinned}' as the winner."
                    ),
                    "Change or remove the entry under [pipelines.winners] in _config/fablex.toml to pick a different winner.",
                ));
                continue;
            }
        }
        let later = mods.last().copied().unwrap_or("");
        diagnostics.push(Diagnostic::new(
            ErrorCode::FxW250,
            Severity::Warning,
            format!("Multiple mods declare a pipeline override on '{seam}': {names}"),
            mod_list,
            format!(
                "Mods {names} all list '{seam}' in manifest.json `pipeline_overrides`. When equal-priority overrides collide at runtime, '{later}' wins by load order."
            ),
            format!(
                "Pin your preferred winner under [pipelines.winners] in FableExtMods/_config/fablex.toml (e.g. \"{seam}\" = \"{later}\"), or prefer add/multiply over override."
            ),
        ));
    }

    let mut traces = BTreeMap::new();
    let mut patched_documents = BTreeMap::new();

    for (target_vpath, mod_patches) in &patches_by_target {
        let target_start = diagnostics.len();
        let explicit = options.base_documents.get(target_vpath);
        let mut patches = mod_patches.as_slice();
        let mut authored = None;
        if let (None, Some(layer)) = (explicit, vfs.resolve(target_vpath)) {
            let rank = load_rank[layer.mod_id.as_str()];
            let first = patches.partition_point(|p| load_rank[p.mod_id.as_str()] < rank);
            if let (Some(_), OverrideSource::FilePath(path)) = (patches.get(first), &layer.source) {
                if let Some(decoded) = decode(target_vpath.as_str(), path) {
                    // A rejected base gets no concrete pass, so retain every exclusive
                    // conflict. Otherwise the concrete suffix reports its own claims.
                    let rejected = decoded.is_err();
                    if first > 0 || rejected {
                        let all = PatchEngine::simulate_without_base(
                            target_vpath,
                            mod_patches,
                            &loaded_mods,
                            options.game_build.as_deref(),
                        );
                        diagnostics.extend(all.diagnostics.into_iter().filter(|d| {
                            d.code == ErrorCode::FxE209
                                && (rejected
                                    || d.mods.iter().any(|id| load_rank[id.as_str()] < rank))
                        }));
                    }
                    match decoded {
                        Ok(base) => {
                            authored = Some(base);
                            patches = &patches[first..];
                        }
                        Err(reason) => {
                            diagnostics.push(
                                Diagnostic::new(
                                    ErrorCode::FxE203,
                                    Severity::Error,
                                    format!("Cannot decode authored asset '{target_vpath}'"),
                                    vec![layer.mod_id.clone()],
                                    reason,
                                    "Repair or remove the invalid whole-file asset.",
                                )
                                .with_location(path.display().to_string()),
                            );
                            continue;
                        }
                    }
                }
            }
        }
        let base = explicit.or_else(|| authored.as_ref().map(|a| &a.document));
        let result = if let Some(base_doc) = base {
            PatchEngine::apply_to_document(
                target_vpath,
                base_doc,
                patches,
                &loaded_mods,
                options.game_build.as_deref(),
            )
        } else {
            PatchEngine::simulate_without_base(
                target_vpath,
                mod_patches,
                &loaded_mods,
                options.game_build.as_deref(),
            )
        };
        diagnostics.extend(result.diagnostics);
        let failed = diagnostics[target_start..]
            .iter()
            .any(|d| d.severity == Severity::Error);
        traces.insert(target_vpath.clone(), result.provenance);
        if let Some(patched) = result.document {
            if let Some(authored) = authored {
                // Skipped or idempotent operations must leave the file byte-for-byte intact.
                if failed || patched == authored.document {
                    continue;
                }
                match (authored.encode)(&patched) {
                    Ok(bytes) => {
                        if let Some(layer) = vfs.resolve_mut(target_vpath) {
                            layer.source = OverrideSource::in_memory(bytes);
                        }
                    }
                    Err(reason) => {
                        diagnostics.push(Diagnostic::new(
                            ErrorCode::FxE203,
                            Severity::Error,
                            format!("Cannot encode patched asset '{target_vpath}'"),
                            failing_writer(
                                target_vpath,
                                &authored,
                                patches,
                                &loaded_mods,
                                options.game_build.as_deref(),
                                &reason,
                            ),
                            reason,
                            "Review patch values and the target format's limits.",
                        ));
                        continue;
                    }
                }
            }
            patched_documents.insert(target_vpath.clone(), patched);
        }
    }

    let report = CheckReport::from_parts(solved.load_order_ids, diagnostics, options.strict)
        .with_content_ratings(
            solved
                .ordered_mods
                .iter()
                .map(|m| (m.mod_id.as_str(), m.manifest.content_rating)),
        )
        .with_trust_levels(
            solved
                .ordered_mods
                .iter()
                .map(|m| (m.mod_id.as_str(), m.manifest.trust_level())),
        );
    SceneCheckOutcome {
        report,
        resolved_mods: solved.ordered_mods,
        vfs,
        traces,
        patched_documents,
        content: content.registry,
        spatial_deltas: spatial.registry,
        quest_graphs: quests.registry,
    }
}

// Only on encode failure. Bisect adjacent prefixes with different outcomes, using the
// same decoded base and phase ordering. A skipped or idempotent contribution cannot
// introduce the error. Superseded writes can make failures non-monotonic, so verify
// the complete composition without the suspect before blaming a mod. If ambiguous,
// leave the error unattributed and keep the original asset. O(log n) extra replays.
fn failing_writer(
    target: &VPath,
    base: &AuthoredBase,
    patches: &[ModPatch],
    loaded: &BTreeSet<String>,
    build: Option<&str>,
    reason: &str,
) -> Option<String> {
    let replay = |subset: &[ModPatch]| {
        let result = PatchEngine::apply_to_document(target, &base.document, subset, loaded, build);
        if result
            .diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
        {
            return None;
        }
        Some((base.encode)(&result.document?).map(|_| ()))
    };
    (base.encode)(&base.document).map(|_| ()).ok()?;
    let (mut good, mut bad) = (0, patches.len());
    while bad - good > 1 {
        let mid = good + (bad - good) / 2;
        match replay(&patches[..mid])? {
            Ok(()) => good = mid,
            Err(err) if err == reason => bad = mid,
            Err(_) => return None,
        }
    }
    let suspect = &patches.get(good)?.mod_id;
    let remaining: Vec<_> = patches
        .iter()
        .filter(|p| p.mod_id != *suspect)
        .cloned()
        .collect();
    replay(&remaining)?.ok()?;
    Some(suspect.clone())
}

pub(crate) fn collect_files_sorted(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            // Never follow links or junctions: a mod could point one outside its folder
            // (or at its own parent, looping forever).
            let Ok(ft) = entry.file_type() else { continue };
            let p = entry.path();
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file() {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}
