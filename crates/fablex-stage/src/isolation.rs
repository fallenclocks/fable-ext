//! Per-mod failure isolation at boot.
//!
//! One broken mod must not take the whole runtime down. [`check_with_isolation`] runs the scene
//! preflight, disables every mod an error is attributed to, and runs it again until it settles.
//! Disabling a mod makes its dependents fail with `FX-E102` on the next pass, so they are
//! disabled too. [`dependents_closure`] does the same walk for failures found later in boot
//! (a native plugin that fails to load, an address-library ID that does not resolve).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use fablex_bxml::check_mods_dir_with_discovery;
use fablex_scene::solver::mods_to_disable;
use fablex_scene::{
    Diagnostic, ErrorCode, ResolvedMod, SceneCheckOptions, SceneCheckOutcome, Severity,
};

/// Why a mod was disabled for this session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisabledMod {
    /// The disabled mod.
    pub mod_id: String,
    /// Error codes that caused it (`FX-E102` for dependents of a disabled mod).
    pub codes: Vec<String>,
    /// First error message, for logs and the overlay.
    pub reason: String,
}

/// Result of [`check_with_isolation`].
#[derive(Debug, Clone)]
pub struct IsolatedScene {
    /// The final preflight outcome, computed with every disabled mod excluded.
    pub outcome: SceneCheckOutcome,
    /// Mods disabled during preflight, in the order they were disabled.
    pub disabled: Vec<DisabledMod>,
    /// Errors not attributed to any mod (for example an unreadable load-order file).
    pub unattributed_errors: Vec<Diagnostic>,
}

/// Runs [`fablex_bxml::check_mods_dir`] repeatedly, excluding the mods each error names, until no new mod
/// needs disabling. Mods already in `base.excluded_mods` stay excluded.
///
/// For conflicts between two mods (`FX-E209`), only the later mod in load order is disabled
/// (see [`mods_to_disable`]).
#[must_use]
pub fn check_with_isolation(mods_dir: &Path, base: &SceneCheckOptions) -> IsolatedScene {
    check_with_discovery(mods_dir, base, |_| {})
}

/// Observe the first preflight scan, before isolation or explicit load-order filtering.
pub(crate) fn check_with_discovery(
    mods_dir: &Path,
    base: &SceneCheckOptions,
    observe: impl FnOnce(fablex_scene::solver::DiscoveredOwners),
) -> IsolatedScene {
    let mut observer = Some(observe);
    let mut options = base.clone();
    options.runtime_manifest_mode = true;
    let mut disabled: Vec<DisabledMod> = Vec::new();
    // Bounded: every pass disables at least one new mod, and there are finitely many.
    let mut passes = 0usize;
    loop {
        passes += 1;
        let outcome = check_mods_dir_with_discovery(mods_dir, &options, |discovered| {
            if let Some(observe) = observer.take() {
                observe(discovered);
            }
        });
        let mut newly: BTreeMap<String, DisabledMod> = BTreeMap::new();
        let unattributed = outcome
            .report
            .diagnostics
            .iter()
            .filter(|d| {
                d.severity == Severity::Error
                    && d.mods.is_empty()
                    && !is_content_record_error(d.code)
            })
            .cloned()
            .collect();
        for found in mods_to_disable(
            &outcome.report.diagnostics,
            &outcome.report.load_order,
            &options.excluded_mods,
        ) {
            let code = found.diagnostic.code.as_str().to_owned();
            newly
                .entry(found.mod_id.clone())
                .and_modify(|d| {
                    if !d.codes.contains(&code) {
                        d.codes.push(code.clone());
                    }
                })
                .or_insert_with(|| DisabledMod {
                    mod_id: found.mod_id,
                    codes: vec![code.clone()],
                    reason: match found.kept {
                        Some(kept) => format!(
                            "{}. '{kept}' loads first, so it stays on",
                            found.diagnostic.what
                        ),
                        None => found.diagnostic.what.clone(),
                    },
                });
        }

        if newly.is_empty() || passes > 256 {
            return IsolatedScene {
                outcome,
                disabled,
                unattributed_errors: unattributed,
            };
        }
        for (id, entry) in newly {
            options.excluded_mods.insert(id);
            disabled.push(entry);
        }
    }
}

/// Content record problems (`FX-E240`..`FX-E242`) drop only the record or file at fault, so
/// they never disable the whole mod; the runtime logs them instead.
#[must_use]
pub fn is_content_record_error(code: ErrorCode) -> bool {
    matches!(
        code,
        ErrorCode::FxE240 | ErrorCode::FxE241 | ErrorCode::FxE242
    )
}

/// Returns `failed` plus every resolved mod that depends on it, directly or transitively
/// (required dependencies only; optional dependencies degrade on their own).
#[must_use]
pub fn dependents_closure(failed: &str, resolved: &[ResolvedMod]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    out.insert(failed.to_owned());
    loop {
        let before = out.len();
        for m in resolved {
            if out.contains(&m.mod_id) {
                continue;
            }
            if m.manifest
                .dependencies
                .keys()
                .any(|dep| out.contains(dep.as_str()))
            {
                out.insert(m.mod_id.clone());
            }
        }
        if out.len() == before {
            return out;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn write_mod(root: &Path, id: &str, extra: serde_json::Value) {
        let dir = root.join(id);
        fs::create_dir_all(&dir).unwrap();
        let mut manifest = serde_json::json!({
            "schema_version": 1,
            "mod_id": id,
            "name": id,
            "version": "1.0.0",
            "author": "Test",
            "abi_version": format!("{}.{}", fablex_abi::FABLEX_ABI_MAJOR, fablex_abi::FABLEX_ABI_MINOR),
        });
        if let (Some(obj), Some(extra)) = (manifest.as_object_mut(), extra.as_object()) {
            for (k, v) in extra {
                obj.insert(k.clone(), v.clone());
            }
        }
        fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
    }

    #[test]
    fn bad_build_range_disables_mod_and_dependents_only() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_mod(root, "healthy", serde_json::json!({}));
        write_mod(
            root,
            "needs_future_build",
            serde_json::json!({ "game_build_range": ">=9.0.0" }),
        );
        write_mod(
            root,
            "addon",
            serde_json::json!({ "dependencies": { "needs_future_build": ">=1.0.0" } }),
        );
        write_mod(
            root,
            "addon_of_addon",
            serde_json::json!({ "dependencies": { "addon": ">=1.0.0" } }),
        );

        let result = check_with_isolation(
            root,
            &SceneCheckOptions {
                game_build: Some("1.0.0".to_owned()),
                ..SceneCheckOptions::default()
            },
        );
        let ids: Vec<&str> = result.disabled.iter().map(|d| d.mod_id.as_str()).collect();
        assert_eq!(ids, vec!["needs_future_build", "addon", "addon_of_addon"]);
        assert_eq!(result.disabled[0].codes, vec!["FX-E103".to_owned()]);
        assert_eq!(result.disabled[1].codes, vec!["FX-E102".to_owned()]);
        assert_eq!(result.outcome.report.load_order, vec!["healthy".to_owned()]);
        assert!(result.unattributed_errors.is_empty());
    }

    #[test]
    fn broken_manifest_does_not_block_other_mods() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_mod(root, "healthy", serde_json::json!({}));
        fs::create_dir_all(root.join("broken")).unwrap();
        fs::write(root.join("broken/manifest.json"), "{ not json").unwrap();

        let result = check_with_isolation(root, &SceneCheckOptions::default());
        assert_eq!(result.outcome.report.load_order, vec!["healthy".to_owned()]);
    }

    fn order(root: &Path, ids: &[&str]) {
        let mods: Vec<_> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| serde_json::json!({ "mod_id": id, "enabled": true, "priority": i }))
            .collect();
        let file = serde_json::json!({
            "schema_version": 1,
            "generated_by": "cli",
            "generated_at": "2026-01-01T00:00:00Z",
            "mods": mods,
        });
        fs::write(root.join("fablex_load_order.json"), file.to_string()).unwrap();
    }

    fn run(root: &Path) -> (Vec<String>, Vec<DisabledMod>) {
        let result = check_with_isolation(root, &SceneCheckOptions::default());
        assert!(result.unattributed_errors.is_empty());
        (result.outcome.report.load_order, result.disabled)
    }

    #[test]
    fn a_declared_conflict_disables_only_the_later_mod() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_mod(
            root,
            "mod_a",
            serde_json::json!({ "conflicts": { "mod_b": "*" } }),
        );
        write_mod(root, "mod_b", serde_json::json!({}));
        write_mod(root, "other", serde_json::json!({}));

        let (loaded, disabled) = run(root);
        assert_eq!(loaded, ["mod_a", "other"]);
        assert_eq!(disabled.len(), 1);
        assert_eq!(disabled[0].codes, ["FX-E209"]);
        assert!(disabled[0].reason.contains("'mod_a' loads first"));

        // The load order decides, not which mod declares the conflict.
        order(root, &["mod_b", "mod_a", "other"]);
        let (loaded, disabled) = run(root);
        assert_eq!(loaded, ["mod_b", "other"]);
        assert_eq!(disabled[0].mod_id, "mod_a");
    }

    #[test]
    fn a_mod_is_not_disabled_because_of_one_that_does_not_load() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        // `mod_a` rules out `mod_b`, so nothing is in the way of `mod_c`. `mod_d` needs `mod_b`, so `mod_e` can load too.
        write_mod(
            root,
            "mod_a",
            serde_json::json!({ "conflicts": { "mod_b": "*" } }),
        );
        write_mod(
            root,
            "mod_b",
            serde_json::json!({ "conflicts": { "mod_c": "*" } }),
        );
        write_mod(root, "mod_c", serde_json::json!({}));
        write_mod(
            root,
            "mod_d",
            serde_json::json!({ "dependencies": { "mod_b": "*" }, "conflicts": { "mod_e": "*" } }),
        );
        write_mod(root, "mod_e", serde_json::json!({}));
        let (loaded, disabled) = run(root);
        assert_eq!(loaded, ["mod_a", "mod_c", "mod_e"]);
        assert_eq!(disabled.len(), 2, "{disabled:?}");
    }
}
