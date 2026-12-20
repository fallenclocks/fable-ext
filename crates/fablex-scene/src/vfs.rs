//! Virtual asset overlay registry (`VfsRegistry`) enforcing `exclusive_paths`
//! (`FX-E209`), post-patch whole-file override warnings (`FX-E210`), and LWW priority layering.

use std::collections::{BTreeMap, BTreeSet};

use fablex_bridge_api::{OverrideSource, VPath};

use crate::diagnostics::{Diagnostic, ErrorCode, Severity};

/// Single virtual file layer registered in [`VfsRegistry`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VfsLayer {
    /// Owning `mod_id` in ascending priority order.
    pub mod_id: String,
    /// Virtual asset path inside the game tree.
    pub vpath: VPath,
    /// File or memory source serving this override.
    pub source: OverrideSource,
}

/// Priority-ordered virtual filesystem registry tracking loose `assets/` overrides,
/// patched `.bxml` targets, and `manifest.exclusive_paths` ownership.
#[derive(Debug, Default, Clone)]
pub struct VfsRegistry {
    exclusive_owners: BTreeMap<VPath, String>,
    layers: BTreeMap<VPath, Vec<VfsLayer>>,
    patched_by: BTreeMap<VPath, Vec<String>>,
    diagnostics: Vec<Diagnostic>,
}

impl VfsRegistry {
    /// Creates an empty [`VfsRegistry`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers all `exclusive_paths` declared by `mod_id` (`FX-E209` on collisions).
    pub fn register_exclusive_paths(&mut self, mod_id: &str, paths: &[VPath]) {
        for vpath in paths {
            self.claim_exclusive(mod_id, vpath.clone());
        }
    }

    /// Claims exclusive ownership of `vpath` for `mod_id`.
    ///
    /// Emits `FX-E209` if another mod already owns `vpath` exclusively, already mounted
    /// an asset at `vpath`, or already patched `vpath`.
    pub fn claim_exclusive(&mut self, mod_id: &str, vpath: VPath) {
        if let Some(existing_owner) = self.exclusive_owners.get(&vpath) {
            if existing_owner != mod_id {
                self.diagnostics.push(Diagnostic::new(
                    ErrorCode::FxE209,
                    Severity::Error,
                    format!(
                        "Exclusive virtual path '{vpath}' claimed by both '{existing_owner}' and '{mod_id}'"
                    ),
                    vec![existing_owner.clone(), mod_id.to_owned()],
                    format!(
                        "Both '{existing_owner}' and '{mod_id}' declared exclusive ownership over '{vpath}'."
                    ),
                    format!(
                        "Disable one of '{existing_owner}' or '{mod_id}', or remove '{vpath}' from exclusive_paths."
                    ),
                )
                .with_location(vpath.as_str()));
                return;
            }
        }

        if let Some(existing_layers) = self.layers.get(&vpath) {
            for layer in existing_layers {
                if layer.mod_id != mod_id {
                    self.diagnostics.push(Diagnostic::new(
                        ErrorCode::FxE209,
                        Severity::Error,
                        format!(
                            "Exclusive virtual path '{vpath}' owned by '{mod_id}' collides with asset from '{}'",
                            layer.mod_id
                        ),
                        vec![mod_id.to_owned(), layer.mod_id.clone()],
                        format!(
                            "Mod '{mod_id}' claims exclusive_paths ownership over '{vpath}', which is also overridden by '{}'.",
                            layer.mod_id
                        ),
                        format!(
                            "Disable '{}' or remove '{vpath}' from '{mod_id}' exclusive_paths.",
                            layer.mod_id
                        ),
                    )
                    .with_location(vpath.as_str()));
                }
            }
        }

        if let Some(patchers) = self.patched_by.get(&vpath) {
            for patcher in patchers {
                if patcher != mod_id {
                    self.diagnostics.push(Diagnostic::new(
                        ErrorCode::FxE209,
                        Severity::Error,
                        format!(
                            "Exclusive virtual path '{vpath}' owned by '{mod_id}' collides with patch from '{patcher}'"
                        ),
                        vec![mod_id.to_owned(), patcher.clone()],
                        format!(
                            "Mod '{mod_id}' claims exclusive ownership over '{vpath}', which is patched by '{patcher}'."
                        ),
                        format!(
                            "Disable '{patcher}' or remove '{vpath}' from '{mod_id}' exclusive_paths."
                        ),
                    )
                    .with_location(vpath.as_str()));
                }
            }
        }

        self.exclusive_owners.insert(vpath, mod_id.to_owned());
    }

    /// Mounts a whole-file virtual `assets/` override from `mod_id` in load order.
    ///
    /// - Emits `FX-E209` if another mod claims `exclusive_paths` on `vpath`.
    /// - Emits `FX-E210` (warning) if an earlier mod already patched `vpath`.
    pub fn mount_asset(&mut self, mod_id: &str, vpath: VPath, source: OverrideSource) {
        if let Some(owner) = self.exclusive_owners.get(&vpath) {
            if owner != mod_id {
                self.diagnostics.push(
                    Diagnostic::new(
                        ErrorCode::FxE209,
                        Severity::Error,
                        format!(
                            "Virtual asset override '{vpath}' from '{mod_id}' collides with exclusive owner '{owner}'"
                        ),
                        vec![owner.clone(), mod_id.to_owned()],
                        format!(
                            "Mod '{owner}' declared exclusive ownership of '{vpath}' via exclusive_paths, preventing '{mod_id}' from overriding it."
                        ),
                        format!(
                            "Disable one of '{owner}' or '{mod_id}', or remove the conflicting file at '{vpath}'."
                        ),
                    )
                    .with_location(vpath.as_str()),
                );
                return;
            }
        }

        if let Some(prior_patchers) = self.patched_by.get(&vpath) {
            let distinct_earlier: BTreeSet<&str> = prior_patchers
                .iter()
                .map(String::as_str)
                .filter(|m| *m != mod_id)
                .collect();
            for patch_mod in distinct_earlier {
                self.diagnostics.push(
                    Diagnostic::new(
                        ErrorCode::FxE210,
                        Severity::Warning,
                        format!(
                            "Whole-file asset override '{vpath}' in '{mod_id}' discards earlier patches from '{patch_mod}'"
                        ),
                        vec![patch_mod.to_owned(), mod_id.to_owned()],
                        format!(
                            "'{patch_mod}' loads earlier and patches '{vpath}', but '{mod_id}' loads later and replaces '{vpath}' wholesale under assets/."
                        ),
                        format!(
                            "Place '{mod_id}' before '{patch_mod}' in load order so patches layer on top of the replacement asset, or convert '{mod_id}' to a .patch.json."
                        ),
                    )
                    .with_location(vpath.as_str()),
                );
            }
        }

        self.layers
            .entry(vpath.clone())
            .or_default()
            .push(VfsLayer {
                mod_id: mod_id.to_owned(),
                vpath,
                source,
            });
    }

    /// Records that `mod_id` applies a `.patch.json` targeting `vpath`.
    ///
    /// Layers cleanly over any earlier whole-file `assets/` overrides (zero `FX-E210`),
    /// while checking `exclusive_paths` ownership (`FX-E209`).
    pub fn record_patch_target(&mut self, mod_id: &str, vpath: VPath) {
        if let Some(owner) = self.exclusive_owners.get(&vpath) {
            if owner != mod_id {
                self.diagnostics.push(
                    Diagnostic::new(
                        ErrorCode::FxE209,
                        Severity::Error,
                        format!(
                            "Patch from '{mod_id}' targets '{vpath}' owned exclusively by '{owner}'"
                        ),
                        vec![owner.clone(), mod_id.to_owned()],
                        format!(
                            "Mod '{owner}' claims exclusive ownership over '{vpath}' via exclusive_paths."
                        ),
                        format!(
                            "Disable one of '{owner}' or '{mod_id}' or remove '{vpath}' from exclusive_paths."
                        ),
                    )
                    .with_location(vpath.as_str()),
                );
                return;
            }
        }

        let entry = self.patched_by.entry(vpath).or_default();
        if !entry.iter().any(|m| m == mod_id) {
            entry.push(mod_id.to_owned());
        }
    }

    /// Resolves the highest-priority (Last-Writer-Wins) active layer for `vpath`.
    #[must_use]
    pub fn resolve(&self, vpath: &VPath) -> Option<&VfsLayer> {
        self.layers.get(vpath).and_then(|stack| stack.last())
    }

    pub(crate) fn resolve_mut(&mut self, vpath: &VPath) -> Option<&mut VfsLayer> {
        self.layers.get_mut(vpath)?.last_mut()
    }

    /// Returns all active winning [`VfsLayer`] entries across every mounted virtual path.
    #[must_use]
    pub fn active_overrides(&self) -> Vec<&VfsLayer> {
        self.layers
            .values()
            .filter_map(|stack| stack.last())
            .collect()
    }

    /// Returns all layers mounted for `vpath` from lowest to highest priority.
    #[must_use]
    pub fn layers_for(&self, vpath: &VPath) -> &[VfsLayer] {
        self.layers.get(vpath).map_or(&[], Vec::as_slice)
    }

    /// Returns all structured diagnostics collected by this [`VfsRegistry`].
    #[must_use]
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// Consumes the diagnostics collected by this [`VfsRegistry`].
    pub fn take_diagnostics(&mut self) -> Vec<Diagnostic> {
        std::mem::take(&mut self.diagnostics)
    }
}
