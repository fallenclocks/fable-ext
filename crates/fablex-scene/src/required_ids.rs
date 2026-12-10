//! Narrow failure for address-library IDs: a mod whose `requires_ids` do not all
//! resolve on the running game build is disabled on its own (`FX-E304`), together
//! with any mod that hard-depends on it. Every other mod keeps loading.

use std::collections::BTreeSet;

use crate::diagnostics::{Diagnostic, ErrorCode, Severity};
use crate::solver::ResolvedMod;

/// Result of [`apply_required_ids`].
#[derive(Debug, Clone, Default)]
pub struct RequiredIdsOutcome {
    /// Mods that may load, in their original load order.
    pub kept: Vec<ResolvedMod>,
    /// `mod_id`s that were disabled, in the order they were disabled.
    pub disabled: Vec<String>,
    /// One `FX-E304` warning per disabled mod.
    pub diagnostics: Vec<Diagnostic>,
}

/// Disables mods whose required IDs do not resolve.
///
/// `lookup(id)` returns `Ok(())` when `id` resolved, or `Err(reason)`.
/// `build_label` names the game build and ID table in messages (for example
/// `table v3, build 1a2b3c4d5e6f (unknown)`).
///
/// Mods whose `dependencies` include a disabled mod are disabled too, transitively.
/// Optional dependencies are not affected.
pub fn apply_required_ids<F>(
    mods: Vec<ResolvedMod>,
    lookup: F,
    build_label: &str,
) -> RequiredIdsOutcome
where
    F: Fn(&str) -> Result<(), String>,
{
    let mut outcome = RequiredIdsOutcome::default();
    let mut disabled: BTreeSet<String> = BTreeSet::new();

    for m in &mods {
        let missing: Vec<(String, String)> = m
            .manifest
            .requires_ids
            .iter()
            .filter_map(|id| lookup(id).err().map(|why| (id.clone(), why)))
            .collect();
        if missing.is_empty() {
            continue;
        }
        let names: Vec<&str> = missing.iter().map(|(id, _)| id.as_str()).collect();
        let details: Vec<String> = missing
            .iter()
            .map(|(id, why)| format!("'{id}': {why}"))
            .collect();
        let mut diag = Diagnostic::new(
            ErrorCode::FxE304,
            Severity::Warning,
            format!(
                "Mod '{}' disabled: required ID{} {} did not resolve on this game build",
                m.mod_id,
                if names.len() == 1 { "" } else { "s" },
                names.join(", ")
            ),
            vec![m.mod_id.clone()],
            format!("On {build_label}: {}", details.join("; ")),
            format!(
                "Update FableExt's ID table (fablex-ids.json) for this game build, or update '{}' once its author supports it. Other mods are unaffected.",
                m.mod_id
            ),
        );
        if let Some(dir) = &m.mod_dir {
            diag = diag.with_location(dir.join("manifest.json").display().to_string());
        }
        outcome.diagnostics.push(diag);
        outcome.disabled.push(m.mod_id.clone());
        disabled.insert(m.mod_id.clone());
    }

    // Cascade to hard dependents until nothing changes.
    loop {
        let mut changed = false;
        for m in &mods {
            if disabled.contains(&m.mod_id) {
                continue;
            }
            let Some(dep) = m
                .manifest
                .dependencies
                .keys()
                .find(|dep| disabled.contains(*dep))
            else {
                continue;
            };
            let mut diag = Diagnostic::new(
                ErrorCode::FxE304,
                Severity::Warning,
                format!(
                    "Mod '{}' disabled: its dependency '{dep}' was disabled for a missing address-library ID",
                    m.mod_id
                ),
                vec![m.mod_id.clone(), dep.clone()],
                format!(
                    "'{}' requires '{dep}', which cannot run on {build_label}.",
                    m.mod_id
                ),
                format!("See the FX-E304 entry for '{dep}'."),
            );
            if let Some(dir) = &m.mod_dir {
                diag = diag.with_location(dir.join("manifest.json").display().to_string());
            }
            outcome.diagnostics.push(diag);
            outcome.disabled.push(m.mod_id.clone());
            disabled.insert(m.mod_id.clone());
            changed = true;
        }
        if !changed {
            break;
        }
    }

    outcome.kept = mods
        .into_iter()
        .filter(|m| !disabled.contains(&m.mod_id))
        .collect();
    outcome
}
