//! Finds the `world/*.json` files (`fablex.spatial-delta/1`) of the active mods and reports their
//! problems as `FX-E*` diagnostics. The format and the merge rules are in [`fablex_spatial`].

use std::collections::BTreeSet;

use fablex_spatial::{
    merge_spatial_deltas, LocatedSpatialDocument, SpatialMergeScope, SpatialModSource,
};
pub use fablex_spatial::{
    split_spatial_namespaced_id, RegionSpatialPlan, ResolvedSpatialAdd, ResolvedSpatialMove,
    SpatialAddObject, SpatialDeltaDocument, SpatialDeltaRegistry, SpatialIssue, SpatialIssueKind,
    SpatialMoveObject, SpatialTransform, MAX_SPATIAL_OPS_PER_KIND, SPATIAL_DELTA_SCHEMA, WORLD_DIR,
};

use crate::check::collect_files_sorted;
use crate::diagnostics::{Diagnostic, ErrorCode, Severity};
use crate::solver::ResolvedMod;

impl From<SpatialIssue> for Diagnostic {
    fn from(issue: SpatialIssue) -> Self {
        let (code, severity) = match issue.kind {
            SpatialIssueKind::InvalidDocument => (ErrorCode::FxE240, Severity::Error),
            SpatialIssueKind::DuplicateId => (ErrorCode::FxE241, Severity::Error),
            SpatialIssueKind::UnresolvedReference => (ErrorCode::FxE242, Severity::Error),
            SpatialIssueKind::MoveOverride => (ErrorCode::FxE205, Severity::Info),
        };
        let diag = Self::new(
            code,
            severity,
            issue.what,
            issue.mods,
            issue.why,
            issue.how_to_fix,
        );
        match issue.location {
            Some(loc) => diag.with_location(loc),
            None => diag,
        }
    }
}

/// Output of scanning and composing `world/*.json` across resolved mods.
#[derive(Debug, Clone)]
pub struct CollectedSpatialDeltas {
    /// Composed region plans.
    pub registry: SpatialDeltaRegistry,
    /// Schema, duplicate-ID, dependency, or conflict diagnostics.
    pub diagnostics: Vec<Diagnostic>,
}

/// Scans `<mod_dir>/world/*.json` across `ordered_mods` in load order, validates namespaces and
/// cross-mod references, and composes per-region [`RegionSpatialPlan`]s.
#[must_use]
pub fn collect_spatial_deltas(ordered_mods: &[ResolvedMod]) -> CollectedSpatialDeltas {
    merge_mods(ordered_mods, SpatialMergeScope::AllActiveMods)
}

/// Validates one mod's `world/*.json` on its own (`fablex pack`), without its dependencies
/// installed: references to a declared dependency's templates and objects are assumed to
/// resolve, since only a full mods folder (`fablex check`) can verify them.
#[must_use]
pub fn collect_spatial_deltas_for_package(resolved: &ResolvedMod) -> CollectedSpatialDeltas {
    merge_mods(
        std::slice::from_ref(resolved),
        SpatialMergeScope::WithoutDependencies,
    )
}

fn merge_mods(ordered_mods: &[ResolvedMod], scope: SpatialMergeScope) -> CollectedSpatialDeltas {
    let merged = merge_spatial_deltas(ordered_mods.iter().map(read_mod).collect(), scope);
    CollectedSpatialDeltas {
        registry: merged.registry,
        diagnostics: merged.issues.into_iter().map(Diagnostic::from).collect(),
    }
}

/// Reads one mod's `world/*.json` files, sorted by path.
fn read_mod(resolved: &ResolvedMod) -> SpatialModSource {
    let declared_dependencies: BTreeSet<String> = resolved
        .manifest
        .dependencies
        .keys()
        .chain(resolved.manifest.optional_dependencies.keys())
        .cloned()
        .collect();
    let world_dir = resolved
        .mod_dir
        .as_ref()
        .map(|dir| dir.join(WORLD_DIR))
        .filter(|dir| dir.is_dir());
    let documents = world_dir
        .map(|dir| collect_files_sorted(&dir))
        .unwrap_or_default()
        .into_iter()
        .filter(|file| file.extension().and_then(|e| e.to_str()) == Some("json"))
        .map(|file| {
            SpatialDeltaDocument::from_file(&file, &resolved.mod_id).map(|document| {
                LocatedSpatialDocument {
                    location: file.display().to_string(),
                    document,
                }
            })
        })
        .collect();
    SpatialModSource {
        mod_id: resolved.mod_id.clone(),
        declared_dependencies,
        documents,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::ModManifest;
    use serde_json::json;
    use std::path::Path;
    use tempfile::tempdir;

    fn make_resolved(dir: &Path, mod_id: &str, deps: &[&str]) -> ResolvedMod {
        let dep_map: serde_json::Map<String, serde_json::Value> =
            deps.iter().map(|d| ((*d).to_owned(), json!("*"))).collect();
        let mf = ModManifest::from_json_value(
            json!({
                "schema_version": 1,
                "mod_id": mod_id,
                "name": mod_id,
                "version": "1.0.0",
                "dependencies": dep_map
            }),
            Some(mod_id),
            None,
        )
        .unwrap();
        ResolvedMod {
            mod_id: mod_id.to_owned(),
            manifest: mf,
            mod_dir: Some(dir.to_path_buf()),
            real_path: None,
            source_mod_name: None,
            priority: 0,
        }
    }

    #[test]
    fn composes_adds_idempotent_hides_and_priority_moves_across_mods() {
        let tmp = tempdir().unwrap();
        let mod_a = tmp.path().join("lantern_pack");
        let mod_b = tmp.path().join("market_overhaul");
        std::fs::create_dir_all(mod_a.join("world")).unwrap();
        std::fs::create_dir_all(mod_b.join("world")).unwrap();

        std::fs::write(
            mod_a.join("world/bowerstone.json"),
            json!({
                "schema": "fablex.spatial-delta/1",
                "region": "bowerstone_market",
                "add": [
                    {
                        "id": "lantern_pack:bridge_post",
                        "template": "fable:street_lantern_iron",
                        "transform": { "position": [120.0, 14.0, -30.0] }
                    }
                ],
                "hide": ["fable:broken_cart_02"],
                "move": [
                    {
                        "target": "fable:market_stall_04",
                        "priority": 10,
                        "transform": { "position": [10.0, 0.0, 20.0] }
                    }
                ]
            })
            .to_string(),
        )
        .unwrap();

        std::fs::write(
            mod_b.join("world/bowerstone.json"),
            json!({
                "schema": "fablex.spatial-delta/1",
                "region": "bowerstone_market",
                "add": [
                    {
                        "id": "market_overhaul:extra_lantern",
                        "template": "lantern_pack:bridge_post",
                        "transform": { "position": [125.0, 14.0, -30.0] }
                    }
                ],
                "hide": ["fable:broken_cart_02"],
                "move": [
                    {
                        "target": "fable:market_stall_04",
                        "priority": 0,
                        "transform": { "position": [99.0, 0.0, 99.0] }
                    }
                ]
            })
            .to_string(),
        )
        .unwrap();

        let mods = vec![
            make_resolved(&mod_a, "lantern_pack", &[]),
            make_resolved(&mod_b, "market_overhaul", &["lantern_pack"]),
        ];
        let collected = collect_spatial_deltas(&mods);
        assert!(
            collected
                .diagnostics
                .iter()
                .all(|d| d.severity != Severity::Error),
            "unexpected errors: {:?}",
            collected.diagnostics
        );
        let plan = collected.registry.region("bowerstone_market").unwrap();
        assert_eq!(plan.added.len(), 2);
        assert_eq!(plan.hidden.len(), 1);
        assert_eq!(plan.hidden_by["fable:broken_cart_02"].len(), 2);
        let stall = &plan.moved["fable:market_stall_04"];
        assert_eq!(stall.winner_mod, "lantern_pack", "priority 10 beats 0");
        assert_eq!(stall.transform.position, [10.0, 0.0, 20.0]);
        assert_eq!(stall.overridden_mods, vec!["market_overhaul"]);
    }
}
