//! `fablex conflicts` — analyzes a `FableExtMods/` directory for conflicts across mods:
//! declared `manifest.conflicts` incompatibilities, VFS file override collisions, exclusive path
//! claims, data-patch cell overlaps, pipeline strong-override collisions, and default keybind
//! collisions.
//!
//! Compiles in both the slim player/mod-manager CLI (`--no-default-features`) and the full
//! developer CLI, and emits a stable `fablex.conflicts/1` JSON envelope when `--json` is passed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use fablex_bridge_api::{keybind_conflicts, VPath};
use fablex_scene::{
    discover_mods_dir, LoadOrderFile, LoadOrderInput, LoadOrderSolver, ModCandidate, PatchDocument,
    PatchOpKind, ResolvedMod, SolveOptions,
};
use serde::Serialize;

use crate::cli::ConflictsArgs;
use crate::commands::bisect::resolve_mods_dir;
use crate::commands::check::{collect_files_sorted, collect_mod_patch_files, mod_default_key_uses};

/// Schema identifier for `fablex conflicts --json`.
pub const CONFLICTS_REPORT_SCHEMA: &str = "fablex.conflicts/1";

/// Summary counts for all detected conflict categories.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ConflictsSummary {
    /// Declared `manifest.conflicts` pairs active at the same time.
    pub manifest_conflicts: usize,
    /// Virtual asset paths provided by two or more mods (last-writer-wins).
    pub vfs_overrides: usize,
    /// Exclusive paths claimed by one mod and overridden or patched by another.
    pub exclusive_path_conflicts: usize,
    /// Patch target/selector pairs touched by multiple mods with conflicting ops (`set`/`remove`/`upsert`).
    pub patch_conflicts: usize,
    /// Patch target/selector pairs touched by multiple mods with purely composable ops (`add`/`multiply`/`clamp`).
    pub patch_composable_overlaps: usize,
    /// Pipeline seams claimed in `pipeline_overrides` by two or more mods.
    pub pipeline_override_collisions: usize,
    /// Default key chords bound by two or more mods or actions.
    pub keybind_collisions: usize,
}

/// One declared `manifest.conflicts` incompatibility between two active mods.
#[derive(Debug, Clone, Serialize)]
pub struct ManifestConflictEntry {
    /// Mod declaring the conflict.
    pub mod_id: String,
    /// Incompatible mod that is also enabled.
    pub conflicts_with: String,
    /// Declared conflicting SemVer range (e.g. `"*"` or `"<2.0.0"`).
    pub version_range: String,
    /// Installed version of `conflicts_with`.
    pub installed_version: String,
}

/// One VFS file provided by multiple mods under `assets/`.
#[derive(Debug, Clone, Serialize)]
pub struct VfsOverrideConflict {
    /// Normalized virtual path.
    pub path: String,
    /// Every mod shipping this path, in effective load order.
    pub mods: Vec<String>,
    /// Last-writer-wins mod whose file is served at runtime.
    pub winner: String,
}

/// One exclusive-path claim violated by another mod.
#[derive(Debug, Clone, Serialize)]
pub struct ExclusivePathConflict {
    /// Virtual path claimed as exclusive.
    pub path: String,
    /// Mod claiming exclusive ownership.
    pub owner: String,
    /// Other mods overriding or patching the path.
    pub violators: Vec<String>,
}

/// One mod's patch operation on a shared `(target, path)`.
#[derive(Debug, Clone, Serialize)]
pub struct PatchTouch {
    /// Mod authoring the patch operation.
    pub mod_id: String,
    /// Operation kind (`set`, `add`, `multiply`, `remove`, etc.).
    pub op: String,
    /// Source patch filename relative to the mod folder (when available).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

/// One `(target, selector_path)` touched by two or more mods' patches.
#[derive(Debug, Clone, Serialize)]
pub struct PatchOverlapConflict {
    /// Target virtual file path (e.g. `Media/Data/Economy.bxml`).
    pub target: String,
    /// Keyed selector path inside the target document.
    pub path: String,
    /// `"conflict"` when non-commutative ops collide, or `"composable"` when ops stack cleanly.
    pub kind: &'static str,
    /// Participating patch operations in effective load order.
    pub touches: Vec<PatchTouch>,
}

/// Two or more mods declaring strong `pipeline_overrides` on the same seam.
#[derive(Debug, Clone, Serialize)]
pub struct PipelineOverrideConflict {
    /// Value pipeline seam name (e.g. `economy.price`).
    pub seam: String,
    /// Mods declaring a strong override on `seam`, in effective load order.
    pub mods: Vec<String>,
}

/// One owner/action pair participating in a keybind collision.
#[derive(Debug, Clone, Serialize)]
pub struct KeybindOwnerAction {
    /// Owning mod ID (or `"fablex"` for core bindings).
    pub owner: String,
    /// Action/keybind ID.
    pub action: String,
}

/// Two or more default keybinds sharing the same keyboard chord.
#[derive(Debug, Clone, Serialize)]
pub struct KeybindCollision {
    /// Canonical chord string (e.g. `Ctrl+F6`).
    pub chord: String,
    /// Conflicting bindings.
    pub bindings: Vec<KeybindOwnerAction>,
}

/// Full report returned by [`analyze_conflicts`] and serialized by `fablex conflicts --json`.
#[derive(Debug, Clone, Serialize)]
pub struct ConflictsReport {
    /// Envelope schema identifier (`fablex.conflicts/1`).
    pub schema: &'static str,
    /// Resolved `FableExtMods/` directory inspected.
    pub mods_dir: String,
    /// Effective load order of active mods inspected.
    pub load_order: Vec<String>,
    /// Optional `--mod` filter applied to the report.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filter_mod: Option<String>,
    /// `true` when at least one hard or override conflict was found (excludes purely composable patch overlaps).
    pub has_conflicts: bool,
    /// Counts per conflict category.
    pub summary: ConflictsSummary,
    /// Declared `manifest.conflicts` pairs.
    pub manifest_conflicts: Vec<ManifestConflictEntry>,
    /// VFS file override collisions.
    pub vfs_overrides: Vec<VfsOverrideConflict>,
    /// Exclusive path ownership violations.
    pub exclusive_path_conflicts: Vec<ExclusivePathConflict>,
    /// Multi-mod patch cell overlaps (both conflicting and composable).
    pub patch_overlaps: Vec<PatchOverlapConflict>,
    /// Strong `pipeline_overrides` collisions.
    pub pipeline_override_collisions: Vec<PipelineOverrideConflict>,
    /// Default keybind chord collisions.
    pub keybind_collisions: Vec<KeybindCollision>,
}

/// Executes `fablex conflicts`. Returns `Ok(true)` when no conflicts were detected, `Ok(false)`
/// when conflicts exist (useful for CI/manager checks when `--strict` is set; default exits 0
/// unless `--fail-on-conflict` is passed).
pub fn execute(args: &ConflictsArgs) -> Result<bool, String> {
    let mods_dir = resolve_mods_dir(args.mods_dir.as_deref())?;
    let report = analyze_conflicts(
        &mods_dir,
        args.load_order.as_deref(),
        args.mod_id.as_deref(),
    )?;

    if args.json {
        let json = serde_json::to_string_pretty(&report)
            .map_err(|e| format!("failed to serialize conflicts report: {e}"))?;
        println!("{json}");
    } else {
        print_human_report(&report);
    }

    if args.fail_on_conflict && report.has_conflicts {
        Ok(false)
    } else {
        Ok(true)
    }
}

/// Analyzes `mods_dir` for all mod-to-mod conflicts.
pub fn analyze_conflicts(
    mods_dir: &Path,
    load_order_path: Option<&Path>,
    filter_mod: Option<&str>,
) -> Result<ConflictsReport, String> {
    if !mods_dir.is_dir() {
        return Err(format!(
            "mods directory '{}' does not exist or is not a directory",
            mods_dir.display()
        ));
    }

    let discovered = discover_mods_dir(mods_dir).map_err(|d| format!("{d}: {}", d.why))?;
    let default_lo = mods_dir.join("fablex_load_order.json");
    let lo_file = match load_order_path {
        Some(p) => Some(LoadOrderFile::from_file(p).map_err(|d| format!("{d}: {}", d.why))?),
        None if default_lo.is_file() => LoadOrderFile::from_file(&default_lo).ok(),
        None => None,
    };

    let disabled: BTreeSet<String> = lo_file
        .as_ref()
        .map(|f| {
            f.mods
                .iter()
                .filter(|e| !e.enabled)
                .map(|e| e.mod_id.clone())
                .collect()
        })
        .unwrap_or_default();

    let active_candidates: Vec<ModCandidate> = discovered
        .candidates
        .into_iter()
        .filter(|c| !disabled.contains(&c.manifest.mod_id))
        .collect();

    // Try solving canonical load order first; if the solve fails (e.g. because of declared
    // conflicts or cycles), fall back to load-order-file priority / alphabetical order so we can
    // still report every conflict cleanly.
    let solve_opts = SolveOptions {
        load_order: lo_file.clone().map(LoadOrderInput::Parsed),
        ..SolveOptions::default()
    };
    let solved = LoadOrderSolver::solve(&active_candidates, Vec::new(), &solve_opts);

    let mut ordered_mods: Vec<ResolvedMod> = solved.ordered_mods;
    let already_included: BTreeSet<String> =
        ordered_mods.iter().map(|m| m.mod_id.clone()).collect();
    if already_included.len() < active_candidates.len() {
        let mut remaining: Vec<(usize, ModCandidate)> = active_candidates
            .into_iter()
            .filter(|c| !already_included.contains(&c.manifest.mod_id))
            .map(|c| {
                let prio = lo_file
                    .as_ref()
                    .and_then(|f| f.mods.iter().position(|e| e.mod_id == c.manifest.mod_id))
                    .unwrap_or(usize::MAX);
                (prio, c)
            })
            .collect();
        remaining.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.manifest.mod_id.cmp(&b.1.manifest.mod_id))
        });
        let base_prio = ordered_mods.len() as u64;
        for (idx, (_, c)) in remaining.into_iter().enumerate() {
            ordered_mods.push(ResolvedMod {
                mod_id: c.manifest.mod_id.clone(),
                manifest: c.manifest,
                mod_dir: c.mod_dir,
                real_path: None,
                source_mod_name: None,
                priority: base_prio + idx as u64,
            });
        }
    }

    let active_versions: BTreeMap<String, String> = ordered_mods
        .iter()
        .map(|m| (m.mod_id.clone(), m.manifest.version.clone()))
        .collect();
    let load_order: Vec<String> = ordered_mods.iter().map(|m| m.mod_id.clone()).collect();

    // 1. Declared manifest.conflicts
    let mut manifest_conflicts = Vec::new();
    let mut seen_pairs: BTreeSet<(String, String)> = BTreeSet::new();
    for m in &ordered_mods {
        for (other, range_str) in &m.manifest.conflicts {
            let Some(other_ver_str) = active_versions.get(other) else {
                continue;
            };
            let matches = match (
                fablex_scene::parse_strict_semver(other_ver_str),
                fablex_scene::parse_semver_req("conflicts", range_str),
            ) {
                (Ok(ver), Ok(req)) => req.matches(&ver),
                _ => true,
            };
            if matches {
                let pair = if m.mod_id <= *other {
                    (m.mod_id.clone(), other.clone())
                } else {
                    (other.clone(), m.mod_id.clone())
                };
                if seen_pairs.insert(pair) {
                    manifest_conflicts.push(ManifestConflictEntry {
                        mod_id: m.mod_id.clone(),
                        conflicts_with: other.clone(),
                        version_range: range_str.clone(),
                        installed_version: other_ver_str.clone(),
                    });
                }
            }
        }
    }

    // 2. VFS file overrides & 3. Exclusive paths & 4. Patch overlaps & 5. Pipeline overrides & 6. Keybinds
    let mut vfs_providers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut exclusive_owners: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut patch_targets_by_mod: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut patch_cells: BTreeMap<(String, String), Vec<(PatchTouch, PatchOpKind)>> =
        BTreeMap::new();
    let mut pipeline_owners: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut key_uses = Vec::new();

    for m in &ordered_mods {
        for excl in &m.manifest.exclusive_paths {
            exclusive_owners
                .entry(excl.as_str().to_owned())
                .or_default()
                .push(m.mod_id.clone());
        }
        for seam in &m.manifest.pipeline_overrides {
            pipeline_owners
                .entry(seam.clone())
                .or_default()
                .push(m.mod_id.clone());
        }
        key_uses.extend(mod_default_key_uses(
            &m.mod_id,
            &m.manifest,
            m.mod_dir.as_deref(),
        ));

        let Some(ref dir) = m.mod_dir else {
            continue;
        };
        let assets_dir = dir.join("assets");
        if assets_dir.is_dir() {
            for abs_file in collect_files_sorted(&assets_dir) {
                if let Ok(rel) = abs_file.strip_prefix(&assets_dir) {
                    if let Ok(vp) = VPath::from_relative_path(rel) {
                        vfs_providers
                            .entry(vp.as_str().to_owned())
                            .or_default()
                            .push(m.mod_id.clone());
                    }
                }
            }
        }

        for patch_file in collect_mod_patch_files(dir, &m.manifest) {
            let rel_name = patch_file
                .strip_prefix(dir)
                .ok()
                .map(|p| p.to_string_lossy().replace('\\', "/"));
            if let Ok(doc) = PatchDocument::from_file(&patch_file, &m.mod_id) {
                let target_str = doc.target.as_str().to_owned();
                patch_targets_by_mod
                    .entry(target_str.clone())
                    .or_default()
                    .push(m.mod_id.clone());
                for op in &doc.operations {
                    patch_cells
                        .entry((target_str.clone(), op.path.to_string()))
                        .or_default()
                        .push((
                            PatchTouch {
                                mod_id: m.mod_id.clone(),
                                op: op.op.as_str().to_owned(),
                                file: rel_name.clone(),
                            },
                            op.op,
                        ));
                }
            }
        }
    }

    let mut vfs_overrides: Vec<VfsOverrideConflict> = vfs_providers
        .iter()
        .filter(|(_, mods)| mods.len() > 1)
        .map(|(path, mods)| VfsOverrideConflict {
            path: path.clone(),
            winner: mods.last().cloned().unwrap_or_default(),
            mods: mods.clone(),
        })
        .collect();

    let mut exclusive_path_conflicts = Vec::new();
    for (path, owners) in &exclusive_owners {
        let mut all_touchers: BTreeSet<String> = owners.iter().cloned().collect();
        if let Some(providers) = vfs_providers.get(path) {
            all_touchers.extend(providers.iter().cloned());
        }
        if let Some(patchers) = patch_targets_by_mod.get(path) {
            all_touchers.extend(patchers.iter().cloned());
        }
        for owner in owners {
            let violators: Vec<String> = all_touchers
                .iter()
                .filter(|id| *id != owner)
                .cloned()
                .collect();
            if !violators.is_empty() {
                exclusive_path_conflicts.push(ExclusivePathConflict {
                    path: path.clone(),
                    owner: owner.clone(),
                    violators,
                });
            }
        }
    }

    let mut patch_overlaps = Vec::new();
    for ((target, path), entries) in patch_cells {
        let distinct_mods: BTreeSet<&str> =
            entries.iter().map(|(t, _)| t.mod_id.as_str()).collect();
        if distinct_mods.len() < 2 {
            continue;
        }
        let all_composable = entries.iter().all(|(_, kind)| {
            matches!(
                kind,
                PatchOpKind::Add
                    | PatchOpKind::Multiply
                    | PatchOpKind::Clamp
                    | PatchOpKind::SetIfDefault
            )
        });
        let kind = if all_composable {
            "composable"
        } else {
            "conflict"
        };
        let touches: Vec<PatchTouch> = entries.into_iter().map(|(t, _)| t).collect();
        patch_overlaps.push(PatchOverlapConflict {
            target,
            path,
            kind,
            touches,
        });
    }

    let mut pipeline_override_collisions: Vec<PipelineOverrideConflict> = pipeline_owners
        .into_iter()
        .filter(|(_, mods)| mods.len() > 1)
        .map(|(seam, mods)| PipelineOverrideConflict { seam, mods })
        .collect();

    let mut keybind_collisions: Vec<KeybindCollision> = keybind_conflicts(&key_uses)
        .into_iter()
        .map(|group| KeybindCollision {
            chord: group[0].chord.to_string(),
            bindings: group
                .into_iter()
                .map(|u| KeybindOwnerAction {
                    owner: u.owner,
                    action: u.action,
                })
                .collect(),
        })
        .collect();

    if let Some(target_mod) = filter_mod {
        manifest_conflicts.retain(|c| c.mod_id == target_mod || c.conflicts_with == target_mod);
        vfs_overrides.retain(|c| c.mods.iter().any(|m| m == target_mod));
        exclusive_path_conflicts
            .retain(|c| c.owner == target_mod || c.violators.iter().any(|m| m == target_mod));
        patch_overlaps.retain(|c| c.touches.iter().any(|t| t.mod_id == target_mod));
        pipeline_override_collisions.retain(|c| c.mods.iter().any(|m| m == target_mod));
        keybind_collisions.retain(|c| c.bindings.iter().any(|b| b.owner == target_mod));
    }

    let patch_conflicts = patch_overlaps
        .iter()
        .filter(|p| p.kind == "conflict")
        .count();
    let patch_composable_overlaps = patch_overlaps
        .iter()
        .filter(|p| p.kind == "composable")
        .count();

    let summary = ConflictsSummary {
        manifest_conflicts: manifest_conflicts.len(),
        vfs_overrides: vfs_overrides.len(),
        exclusive_path_conflicts: exclusive_path_conflicts.len(),
        patch_conflicts,
        patch_composable_overlaps,
        pipeline_override_collisions: pipeline_override_collisions.len(),
        keybind_collisions: keybind_collisions.len(),
    };

    let has_conflicts = summary.manifest_conflicts > 0
        || summary.vfs_overrides > 0
        || summary.exclusive_path_conflicts > 0
        || summary.patch_conflicts > 0
        || summary.pipeline_override_collisions > 0
        || summary.keybind_collisions > 0;

    Ok(ConflictsReport {
        schema: CONFLICTS_REPORT_SCHEMA,
        mods_dir: mods_dir.display().to_string(),
        load_order,
        filter_mod: filter_mod.map(str::to_owned),
        has_conflicts,
        summary,
        manifest_conflicts,
        vfs_overrides,
        exclusive_path_conflicts,
        patch_overlaps,
        pipeline_override_collisions,
        keybind_collisions,
    })
}

fn print_human_report(report: &ConflictsReport) {
    println!(
        "Conflict report for {} ({} active mod(s))",
        report.mods_dir,
        report.load_order.len()
    );
    if let Some(ref filter) = report.filter_mod {
        println!("Filtered to mod: {filter}");
    }
    if !report.has_conflicts && report.summary.patch_composable_overlaps == 0 {
        println!("No conflicts found.");
        return;
    }

    if !report.manifest_conflicts.is_empty() {
        println!(
            "\nDeclared manifest conflicts ({}):",
            report.manifest_conflicts.len()
        );
        for c in &report.manifest_conflicts {
            println!(
                "  {} conflicts with {} {} (installed {})",
                c.mod_id, c.conflicts_with, c.version_range, c.installed_version
            );
        }
    }
    if !report.exclusive_path_conflicts.is_empty() {
        println!(
            "\nExclusive path conflicts ({}):",
            report.exclusive_path_conflicts.len()
        );
        for c in &report.exclusive_path_conflicts {
            println!(
                "  {} (exclusive to {}): touched by {}",
                c.path,
                c.owner,
                c.violators.join(", ")
            );
        }
    }
    if !report.vfs_overrides.is_empty() {
        println!("\nVFS file overrides ({}):", report.vfs_overrides.len());
        for c in &report.vfs_overrides {
            println!(
                "  {} -> winner: {} (all: {})",
                c.path,
                c.winner,
                c.mods.join(", ")
            );
        }
    }
    if !report.patch_overlaps.is_empty() {
        println!("\nPatch overlaps ({}):", report.patch_overlaps.len());
        for c in &report.patch_overlaps {
            let desc: Vec<String> = c
                .touches
                .iter()
                .map(|t| format!("{}[{}]", t.mod_id, t.op))
                .collect();
            println!(
                "  [{}] {} :: {} -> {}",
                c.kind,
                c.target,
                c.path,
                desc.join(" -> ")
            );
        }
    }
    if !report.pipeline_override_collisions.is_empty() {
        println!(
            "\nPipeline strong-override collisions ({}):",
            report.pipeline_override_collisions.len()
        );
        for c in &report.pipeline_override_collisions {
            println!("  {} -> {}", c.seam, c.mods.join(", "));
        }
    }
    if !report.keybind_collisions.is_empty() {
        println!(
            "\nDefault keybind collisions ({}):",
            report.keybind_collisions.len()
        );
        for c in &report.keybind_collisions {
            let owners: Vec<String> = c
                .bindings
                .iter()
                .map(|b| format!("{}:{}", b.owner, b.action))
                .collect();
            println!("  {} -> {}", c.chord, owners.join(", "));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn write(path: &Path, content: &str) {
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p).unwrap();
        }
        std::fs::write(path, content).unwrap();
    }

    #[test]
    fn detects_manifest_vfs_patch_pipeline_and_keybind_conflicts() {
        let dir = PathBuf::from(format!(
            "{}/fablex_conflicts_test_{}",
            std::env::temp_dir().display(),
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        write(
            &dir.join("mod_a/manifest.json"),
            r#"{
              "schema_version": 1,
              "mod_id": "mod_a",
              "name": "Mod A",
              "version": "1.0.0",
              "conflicts": { "mod_b": "*" },
              "exclusive_paths": ["Media/Data/Hero.bxml"],
              "pipeline_overrides": ["economy.price"],
              "keybinds": [{ "id": "open_menu", "label": "Open", "default_key": "F6" }],
              "tiers": { "assets": true, "patches": ["patches/p.patch.json"] }
            }"#,
        );
        write(&dir.join("mod_a/assets/Media/Data/Hero.bxml"), "a");
        write(
            &dir.join("mod_a/patches/p.patch.json"),
            r#"{
              "schema_version": 1,
              "target": "Media/Data/Economy.bxml",
              "operations": [
                { "op": "set", "path": "Shop/@price", "value": 100, "value_type": "i32" },
                { "op": "add", "path": "Shop/@tax", "value": 5, "value_type": "i32" }
              ]
            }"#,
        );

        write(
            &dir.join("mod_b/manifest.json"),
            r#"{
              "schema_version": 1,
              "mod_id": "mod_b",
              "name": "Mod B",
              "version": "1.0.0",
              "pipeline_overrides": ["economy.price"],
              "keybinds": [{ "id": "toggle_hud", "label": "HUD", "default_key": "F6" }],
              "tiers": { "assets": true, "patches": ["patches/p.patch.json"] }
            }"#,
        );
        write(&dir.join("mod_b/assets/Media/Data/Hero.bxml"), "b");
        write(
            &dir.join("mod_b/patches/p.patch.json"),
            r#"{
              "schema_version": 1,
              "target": "Media/Data/Economy.bxml",
              "operations": [
                { "op": "set", "path": "Shop/@price", "value": 200, "value_type": "i32" },
                { "op": "multiply", "path": "Shop/@tax", "value": 1.5, "value_type": "f32" }
              ]
            }"#,
        );

        let report = analyze_conflicts(&dir, None, None).expect("analyze succeeds");
        assert!(report.has_conflicts);
        assert_eq!(report.summary.manifest_conflicts, 1);
        assert_eq!(report.summary.vfs_overrides, 1);
        assert_eq!(report.summary.exclusive_path_conflicts, 1);
        assert_eq!(report.summary.patch_conflicts, 1);
        assert_eq!(report.summary.patch_composable_overlaps, 1);
        assert_eq!(report.summary.pipeline_override_collisions, 1);
        assert_eq!(report.summary.keybind_collisions, 1);

        let filtered = analyze_conflicts(&dir, None, Some("nonexistent")).expect("filter");
        assert!(!filtered.has_conflicts);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
