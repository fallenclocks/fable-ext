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
/// For conflicts between two mods (`FX-E209`), only the later mod in load order is disabled,
/// since the earlier one made the claim first.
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
        let mut unattributed = Vec::new();

        for diag in outcome
            .report
            .diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
        {
            if is_content_record_error(diag.code) {
                continue;
            }
            let culprits = culprits_for(diag, &outcome.report.load_order);
            if culprits.is_empty() {
                unattributed.push(diag.clone());
                continue;
            }
            for id in culprits {
                if options.excluded_mods.contains(&id) {
                    continue;
                }
                newly
                    .entry(id.clone())
                    .and_modify(|d| {
                        let code = diag.code.as_str().to_owned();
                        if !d.codes.contains(&code) {
                            d.codes.push(code);
                        }
                    })
                    .or_insert_with(|| DisabledMod {
                        mod_id: id,
                        codes: vec![diag.code.as_str().to_owned()],
                        reason: diag.what.clone(),
                    });
            }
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

fn culprits_for(diag: &Diagnostic, load_order: &[String]) -> Vec<String> {
    if diag.mods.is_empty() || is_content_record_error(diag.code) {
        return Vec::new();
    }
    if diag.code == ErrorCode::FxE209 && diag.mods.len() > 1 {
        let latest = diag
            .mods
            .iter()
            .filter_map(|m| load_order.iter().position(|l| l == m).map(|pos| (pos, m)))
            .max_by_key(|(pos, _)| *pos)
            .map(|(_, m)| m.clone());
        if let Some(m) = latest {
            return vec![m];
        }
    }
    diag.mods.clone()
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

    #[test]
    fn exclusive_conflict_disables_only_the_later_mod() {
        let diag = Diagnostic::new(
            ErrorCode::FxE209,
            Severity::Error,
            "conflict",
            vec!["late".to_owned(), "early".to_owned()],
            "why",
            "fix",
        );
        let order = vec!["early".to_owned(), "late".to_owned()];
        assert_eq!(culprits_for(&diag, &order), vec!["late".to_owned()]);
        let other = Diagnostic::new(
            ErrorCode::FxE104,
            Severity::Error,
            "cycle",
            vec!["a".to_owned(), "b".to_owned()],
            "why",
            "fix",
        );
        assert_eq!(culprits_for(&other, &order).len(), 2);
    }
}
