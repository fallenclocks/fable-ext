//! World-change files (`world/*.json`, `fablex.spatial-delta/1`): the format, its checks, and the
//! rules that combine the files of several mods.
//!
//! FableExt uses this crate to load and check mods. It is MIT so that editors and other tools can
//! read, write and merge the same files with the same rules, without linking the runtime.
//!
//! Multiple mods can edit the same region without shipping monolithic binary level files:
//! - `add` entries across mods combine deterministically under `<mod_id>:<name>` namespaces.
//! - `hide` entries on `fable:<name>` base-game objects compose idempotently.
//! - `move` overrides resolve deterministically by `(priority, load_index)`, reporting
//!   [`SpatialIssueKind::MoveOverride`] when two mods reposition the same object.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;

use fablex_sdk::validate_mod_id;
use serde::{Deserialize, Serialize};

/// Canonical workspace crate name for `fablex-spatial`.
pub const CRATE_NAME: &str = "fablex-spatial";

/// Direct internal workspace dependencies locked for `fablex-spatial`.
pub const WORKSPACE_DEPS: &[&str] = &[fablex_sdk::CRATE_NAME];

/// Subfolder inside a mod directory scanned for spatial delta documents (`<mod_id>/world/*.json`).
pub const WORLD_DIR: &str = "world";

/// Locked format identifier for v1 spatial deltas.
pub const SPATIAL_DELTA_SCHEMA: &str = "fablex.spatial-delta/1";

/// Maximum entries per `add`, `hide`, or `move` array (matches `schemas/spatial_delta.schema.json`).
pub const MAX_SPATIAL_OPS_PER_KIND: usize = 4_096;

/// What kind of problem a [`SpatialIssue`] reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SpatialIssueKind {
    /// The file can't be read, isn't valid JSON, or breaks the format's rules.
    InvalidDocument,
    /// Two `add` entries use the same object ID.
    DuplicateId,
    /// An entry refers to an undeclared or inactive mod, or to an object no mod adds.
    UnresolvedReference,
    /// Two mods move the same object. Informational: one of them wins.
    MoveOverride,
}

impl SpatialIssueKind {
    /// Whether the file or entry was left out of the merge because of this problem.
    #[must_use]
    pub const fn is_error(self) -> bool {
        !matches!(self, Self::MoveOverride)
    }
}

/// One problem found while reading or merging world-change files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpatialIssue {
    /// Kind of problem.
    pub kind: SpatialIssueKind,
    /// What happened.
    pub what: String,
    /// Mods involved.
    pub mods: Vec<String>,
    /// Why it is a problem.
    pub why: String,
    /// How the mod author can fix it.
    pub how_to_fix: String,
    /// Source file, when known.
    pub location: Option<String>,
}

impl SpatialIssue {
    fn new(
        kind: SpatialIssueKind,
        what: impl Into<String>,
        mods: Vec<String>,
        why: impl Into<String>,
        how_to_fix: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            what: what.into(),
            mods,
            why: why.into(),
            how_to_fix: how_to_fix.into(),
            location: None,
        }
    }

    fn with_location(mut self, location: impl Into<String>) -> Self {
        self.location = Some(location.into());
        self
    }
}

impl fmt::Display for SpatialIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.what, self.why)
    }
}

impl std::error::Error for SpatialIssue {}

/// 3D transform (`position`, optional Euler `rotation_deg`, optional `scale`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpatialTransform {
    /// World/region XYZ coordinates.
    pub position: [f64; 3],
    /// Optional Euler rotation in degrees (`[pitch, yaw, roll]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation_deg: Option<[f64; 3]>,
    /// Optional XYZ scale multiplier (defaults to `[1.0, 1.0, 1.0]` at apply time).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<[f64; 3]>,
}

impl SpatialTransform {
    /// Validates that all coordinates are finite IEEE-754 numbers.
    pub fn validate(&self, context: &str) -> Result<(), String> {
        if !self.position.iter().all(|v| v.is_finite()) {
            return Err(format!("{context}.position must contain finite numbers"));
        }
        if let Some(rot) = self.rotation_deg {
            if !rot.iter().all(|v| v.is_finite()) {
                return Err(format!(
                    "{context}.rotation_deg must contain finite numbers"
                ));
            }
        }
        if let Some(scale) = self.scale {
            if !scale.iter().all(|v| v.is_finite()) {
                return Err(format!("{context}.scale must contain finite numbers"));
            }
        }
        Ok(())
    }
}

/// One object added to a region by a mod (`add[]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpatialAddObject {
    /// Namespaced object ID (`<mod_id>:<name>`).
    pub id: String,
    /// Base-game (`fable:<name>`) or dependency (`<dep_mod>:<name>`) template ID.
    pub template: String,
    /// Placement transform.
    pub transform: SpatialTransform,
}

/// One transform override on an existing region object (`move[]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpatialMoveObject {
    /// Target object ID (`fable:<name>` or `<mod_id>:<name>`).
    pub target: String,
    /// Replacement transform.
    pub transform: SpatialTransform,
    /// Explicit tie-break priority (higher wins before load order; default `0`).
    #[serde(default)]
    pub priority: i64,
}

/// Deserialized `world/*.json` document (`fablex.spatial-delta/1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpatialDeltaDocument {
    /// Optional JSON Schema pointer (`$schema`).
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema_url: Option<String>,
    /// Format identifier (must be `"fablex.spatial-delta/1"`).
    pub schema: String,
    /// Logical region identifier (`1..=128` chars matching `^[a-z0-9][a-z0-9_./:-]{0,127}$`).
    pub region: String,
    /// Objects added to this region.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add: Vec<SpatialAddObject>,
    /// Base-game object IDs (`fable:*`) hidden while this mod is active.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hide: Vec<String>,
    /// Transform overrides on existing objects.
    #[serde(rename = "move", default, skip_serializing_if = "Vec::is_empty")]
    pub move_ops: Vec<SpatialMoveObject>,
}

impl SpatialDeltaDocument {
    /// Reads, parses, and validates a spatial delta JSON file for `mod_id`.
    pub fn from_file(path: &Path, mod_id: &str) -> Result<Self, Box<SpatialIssue>> {
        let loc = path.display().to_string();
        let raw = std::fs::read_to_string(path).map_err(|err| {
            SpatialIssue::new(
                SpatialIssueKind::InvalidDocument,
                format!("Failed to read spatial delta '{}'", path.display()),
                vec![mod_id.to_owned()],
                format!("I/O error reading spatial delta file: {err}"),
                "Ensure world/*.json files exist and contain valid UTF-8 JSON.",
            )
            .with_location(loc.clone())
        })?;
        Self::from_json_str(&raw, mod_id, Some(&loc))
    }

    /// Parses and validates a spatial delta JSON string for `mod_id`.
    pub fn from_json_str(
        raw: &str,
        mod_id: &str,
        location: Option<&str>,
    ) -> Result<Self, Box<SpatialIssue>> {
        let value: serde_json::Value = serde_json::from_str(raw).map_err(|err| {
            let mut issue = SpatialIssue::new(
                SpatialIssueKind::InvalidDocument,
                "Malformed JSON in spatial delta file",
                vec![mod_id.to_owned()],
                format!("Spatial delta file is not valid JSON: {err}"),
                "Fix the JSON syntax error in the world/*.json file.",
            );
            if let Some(loc) = location {
                issue = issue.with_location(loc);
            }
            issue
        })?;
        Self::from_json_value(value, mod_id, location)
    }

    /// Parses and validates a [`serde_json::Value`] against `schemas/spatial_delta.schema.json`.
    pub fn from_json_value(
        value: serde_json::Value,
        mod_id: &str,
        location: Option<&str>,
    ) -> Result<Self, Box<SpatialIssue>> {
        let doc: Self = serde_json::from_value(value).map_err(|err| {
            let mut issue = SpatialIssue::new(
                SpatialIssueKind::InvalidDocument,
                "Spatial delta failed schema validation",
                vec![mod_id.to_owned()],
                format!("world/*.json violated spatial_delta.schema.json: {err}"),
                "Match schemas/spatial_delta.schema.json (`schema = \"fablex.spatial-delta/1\"`, `region`, `add`, `hide`, `move`).",
            );
            if let Some(loc) = location {
                issue = issue.with_location(loc);
            }
            issue
        })?;

        if let Err(reason) = doc.validate(mod_id) {
            let mut issue = SpatialIssue::new(
                SpatialIssueKind::InvalidDocument,
                format!("Invalid spatial delta for region '{}'", doc.region),
                vec![mod_id.to_owned()],
                reason,
                "Ensure IDs use lowercase `<mod_id>:<name>` (or `fable:<name>` for base objects) and finite transforms.",
            );
            if let Some(loc) = location {
                issue = issue.with_location(loc);
            }
            return Err(Box::new(issue));
        }
        Ok(doc)
    }

    /// Validates all structural and namespace constraints for `mod_id`.
    pub fn validate(&self, mod_id: &str) -> Result<(), String> {
        if self.schema != SPATIAL_DELTA_SCHEMA {
            return Err(format!(
                "unsupported spatial delta schema '{}' (expected '{SPATIAL_DELTA_SCHEMA}')",
                self.schema
            ));
        }
        if !is_valid_region_id(&self.region) {
            return Err(format!(
                "invalid region identifier '{}' (expected 1..=128 chars matching ^[a-z0-9][a-z0-9_./:-]*$)",
                self.region
            ));
        }
        if self.add.len() > MAX_SPATIAL_OPS_PER_KIND {
            return Err(format!(
                "add lists {} objects (maximum {MAX_SPATIAL_OPS_PER_KIND})",
                self.add.len()
            ));
        }
        if self.hide.len() > MAX_SPATIAL_OPS_PER_KIND {
            return Err(format!(
                "hide lists {} objects (maximum {MAX_SPATIAL_OPS_PER_KIND})",
                self.hide.len()
            ));
        }
        if self.move_ops.len() > MAX_SPATIAL_OPS_PER_KIND {
            return Err(format!(
                "move lists {} objects (maximum {MAX_SPATIAL_OPS_PER_KIND})",
                self.move_ops.len()
            ));
        }

        for (idx, item) in self.add.iter().enumerate() {
            let (ns, _) =
                split_spatial_namespaced_id(&item.id).map_err(|e| format!("add[{idx}].id: {e}"))?;
            if ns != mod_id {
                return Err(format!(
                    "add[{idx}].id '{}' must use owning mod namespace '{mod_id}:<name>'",
                    item.id
                ));
            }
            let _ = split_spatial_namespaced_id(&item.template)
                .map_err(|e| format!("add[{idx}].template: {e}"))?;
            item.transform.validate(&format!("add[{idx}].transform"))?;
        }

        for (idx, target) in self.hide.iter().enumerate() {
            let (ns, _) =
                split_spatial_namespaced_id(target).map_err(|e| format!("hide[{idx}]: {e}"))?;
            if ns != "fable" {
                return Err(format!(
                    "hide[{idx}] ('{target}') must target a base-game object ('fable:<name>')"
                ));
            }
        }

        for (idx, mv) in self.move_ops.iter().enumerate() {
            let _ = split_spatial_namespaced_id(&mv.target)
                .map_err(|e| format!("move[{idx}].target: {e}"))?;
            mv.transform.validate(&format!("move[{idx}].transform"))?;
        }

        Ok(())
    }
}

/// Validates and splits a spatial namespaced ID (`^[a-z0-9][a-z0-9_-]*:[a-z0-9][a-z0-9_./-]*$`, `<= 128` bytes).
pub fn split_spatial_namespaced_id(raw: &str) -> Result<(&str, &str), String> {
    if raw.is_empty() || raw.len() > 128 {
        return Err(format!(
            "identifier '{raw}' must be between 1 and 128 ASCII characters"
        ));
    }
    let Some((ns, name)) = raw.split_once(':') else {
        return Err(format!(
            "identifier '{raw}' must be '<namespace>:<name>' (for example 'fable:oak_01')"
        ));
    };
    let ns_bytes = ns.as_bytes();
    let valid_ns = !ns_bytes.is_empty()
        && (ns_bytes[0].is_ascii_lowercase() || ns_bytes[0].is_ascii_digit())
        && ns_bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'));
    if !valid_ns {
        return Err(format!("invalid namespace '{ns}' in '{raw}'"));
    }
    if ns != "fable" && validate_mod_id(ns).is_err() {
        return Err(format!(
            "namespace '{ns}' in '{raw}' must be 'fable' or a valid mod_id (2..=64 chars)"
        ));
    }
    let name_bytes = name.as_bytes();
    let valid_name = !name_bytes.is_empty()
        && (name_bytes[0].is_ascii_lowercase() || name_bytes[0].is_ascii_digit())
        && name_bytes.iter().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'/' | b'-')
        });
    if !valid_name {
        return Err(format!("invalid object name '{name}' in '{raw}'"));
    }
    Ok((ns, name))
}

fn is_valid_region_id(region: &str) -> bool {
    let bytes = region.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 128
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes.iter().all(|b| {
            b.is_ascii_lowercase()
                || b.is_ascii_digit()
                || matches!(b, b'_' | b'.' | b'/' | b':' | b'-')
        })
}

/// Resolved added object in a [`RegionSpatialPlan`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedSpatialAdd {
    /// Added object ID (`<mod_id>:<name>`).
    pub id: String,
    /// Owning mod ID.
    pub owner_mod: String,
    /// Source template ID (`fable:*` or `<dep_mod>:*`).
    pub template: String,
    /// Placement transform.
    pub transform: SpatialTransform,
    /// Source file location for diagnostics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_location: Option<String>,
}

/// Winning `move` override in a [`RegionSpatialPlan`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedSpatialMove {
    /// Target object ID.
    pub target: String,
    /// Winning mod ID.
    pub winner_mod: String,
    /// Winning priority.
    pub priority: i64,
    /// Winning mod load-order index.
    pub load_index: usize,
    /// Winning replacement transform.
    pub transform: SpatialTransform,
    /// Earlier/lower-priority mods overridden on this target.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overridden_mods: Vec<String>,
}

/// Composed spatial delta plan for a single world region across all active mods.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RegionSpatialPlan {
    /// Region identifier.
    pub region: String,
    /// Composed added objects keyed by `<mod_id>:<name>`.
    pub added: BTreeMap<String, ResolvedSpatialAdd>,
    /// Idempotent set of hidden base-game object IDs (`fable:*`).
    pub hidden: BTreeSet<String>,
    /// Mods that requested hiding each base-game object ID.
    pub hidden_by: BTreeMap<String, Vec<String>>,
    /// Winning `move` transform overrides keyed by target object ID.
    pub moved: BTreeMap<String, ResolvedSpatialMove>,
}

/// Registry of composed [`RegionSpatialPlan`]s across all active mods in load order.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SpatialDeltaRegistry {
    regions: BTreeMap<String, RegionSpatialPlan>,
    document_count: usize,
}

impl SpatialDeltaRegistry {
    /// Returns all composed region plans keyed by region ID.
    #[must_use]
    pub fn regions(&self) -> &BTreeMap<String, RegionSpatialPlan> {
        &self.regions
    }

    /// Looks up the composed plan for `region`, if any mod edited it.
    #[must_use]
    pub fn region(&self, region: &str) -> Option<&RegionSpatialPlan> {
        self.regions.get(region)
    }

    /// Total number of validated `world/*.json` documents merged into this registry.
    #[must_use]
    pub fn document_count(&self) -> usize {
        self.document_count
    }

    /// Returns `true` when no spatial delta documents were loaded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.regions.is_empty()
    }

    /// Total count of added objects across all regions.
    #[must_use]
    pub fn total_added(&self) -> usize {
        self.regions.values().map(|r| r.added.len()).sum()
    }

    /// Total count of hidden base objects across all regions.
    #[must_use]
    pub fn total_hidden(&self) -> usize {
        self.regions.values().map(|r| r.hidden.len()).sum()
    }

    /// Total count of moved objects across all regions.
    #[must_use]
    pub fn total_moved(&self) -> usize {
        self.regions.values().map(|r| r.moved.len()).sum()
    }
}

/// A validated document and where it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct LocatedSpatialDocument {
    /// Source file, repeated in issues and in [`ResolvedSpatialAdd::source_location`].
    pub location: String,
    /// The document.
    pub document: SpatialDeltaDocument,
}

/// One active mod handed to [`merge_spatial_deltas`].
#[derive(Debug, Clone, PartialEq)]
pub struct SpatialModSource {
    /// Mod ID.
    pub mod_id: String,
    /// Required and optional dependencies the mod declares.
    pub declared_dependencies: BTreeSet<String>,
    /// The mod's world-change files in a stable order. A file that failed to load stays in the
    /// list as its issue, so that issues come out in file order.
    pub documents: Vec<Result<LocatedSpatialDocument, Box<SpatialIssue>>>,
}

/// Which mods [`merge_spatial_deltas`] can see.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpatialMergeScope {
    /// Every active mod is present, so every reference is checked.
    AllActiveMods,
    /// Dependencies may be missing: references to a declared dependency are assumed to resolve.
    WithoutDependencies,
}

/// Output of [`merge_spatial_deltas`].
#[derive(Debug, Clone, PartialEq)]
pub struct MergedSpatialDeltas {
    /// Composed region plans.
    pub registry: SpatialDeltaRegistry,
    /// Problems found, in file order; those about `move` entries come last.
    pub issues: Vec<SpatialIssue>,
}

/// Combines the world-change files of `mods` into one plan per region.
///
/// `mods` is in load order and lists every active mod, including those without world-change
/// files, because other mods may refer to them.
#[must_use]
pub fn merge_spatial_deltas(
    mods: Vec<SpatialModSource>,
    scope: SpatialMergeScope,
) -> MergedSpatialDeltas {
    let standalone = scope == SpatialMergeScope::WithoutDependencies;
    let mut registry = SpatialDeltaRegistry::default();
    let mut issues = Vec::new();
    let present_mods: BTreeSet<String> = mods.iter().map(|m| m.mod_id.clone()).collect();
    let mut loaded_ids = present_mods.clone();
    if standalone {
        for m in &mods {
            loaded_ids.extend(m.declared_dependencies.iter().cloned());
        }
    }
    let mut global_added_owners: BTreeMap<String, (String, String)> = BTreeMap::new();

    struct PendingMove {
        mod_id: String,
        load_index: usize,
        region: String,
        mv: SpatialMoveObject,
        loc: String,
        declared_deps: BTreeSet<String>,
    }
    let mut pending_moves: Vec<PendingMove> = Vec::new();

    for (load_index, source) in mods.into_iter().enumerate() {
        let declared_deps = source.declared_dependencies;
        for loaded in source.documents {
            let LocatedSpatialDocument {
                location: loc,
                document: doc,
            } = match loaded {
                Ok(d) => d,
                Err(issue) => {
                    issues.push(*issue);
                    continue;
                }
            };
            registry.document_count += 1;

            let plan = registry
                .regions
                .entry(doc.region.clone())
                .or_insert_with(|| RegionSpatialPlan {
                    region: doc.region.clone(),
                    ..RegionSpatialPlan::default()
                });

            for add in doc.add {
                if let Some((prev_mod, prev_region)) = global_added_owners.get(&add.id) {
                    issues.push(
                        SpatialIssue::new(
                            SpatialIssueKind::DuplicateId,
                            format!("Duplicate spatial object ID '{}'", add.id),
                            vec![source.mod_id.clone()],
                            format!(
                                "Spatial object '{}' was already defined by '{}' in region '{prev_region}'.",
                                add.id, prev_mod
                            ),
                            "Give each added spatial object a unique `<mod_id>:<name>` identifier.",
                        )
                        .with_location(loc.clone()),
                    );
                    continue;
                }

                if let Ok((tpl_ns, _)) = split_spatial_namespaced_id(&add.template) {
                    if tpl_ns != "fable"
                        && tpl_ns != source.mod_id
                        && (!declared_deps.contains(tpl_ns) || !loaded_ids.contains(tpl_ns))
                    {
                        issues.push(
                            SpatialIssue::new(
                                SpatialIssueKind::UnresolvedReference,
                                format!(
                                    "Spatial object '{}' uses template '{}' from undeclared or inactive mod '{tpl_ns}'",
                                    add.id, add.template
                                ),
                                vec![source.mod_id.clone()],
                                format!(
                                    "Mod '{}' instantiates template '{}', which belongs to '{tpl_ns}', without an active dependency on '{tpl_ns}'.",
                                    source.mod_id, add.template
                                ),
                                format!(
                                    "Add '{tpl_ns}' to `dependencies` (or `optional_dependencies`) in manifest.json."
                                ),
                            )
                            .with_location(loc.clone()),
                        );
                        continue;
                    }
                }

                global_added_owners
                    .insert(add.id.clone(), (source.mod_id.clone(), doc.region.clone()));
                plan.added.insert(
                    add.id.clone(),
                    ResolvedSpatialAdd {
                        id: add.id,
                        owner_mod: source.mod_id.clone(),
                        template: add.template,
                        transform: add.transform,
                        source_location: Some(loc.clone()),
                    },
                );
            }

            for hidden_id in doc.hide {
                plan.hidden.insert(hidden_id.clone());
                let list = plan.hidden_by.entry(hidden_id).or_default();
                if !list.contains(&source.mod_id) {
                    list.push(source.mod_id.clone());
                }
            }

            for mv in doc.move_ops {
                pending_moves.push(PendingMove {
                    mod_id: source.mod_id.clone(),
                    load_index,
                    region: doc.region.clone(),
                    mv,
                    loc: loc.clone(),
                    declared_deps: declared_deps.clone(),
                });
            }
        }
    }

    // Second pass: resolve `move` operations after all `add` IDs across mods are known.
    for pm in pending_moves {
        if let Ok((target_ns, _)) = split_spatial_namespaced_id(&pm.mv.target) {
            if target_ns != "fable"
                && target_ns != pm.mod_id
                && (!pm.declared_deps.contains(target_ns) || !loaded_ids.contains(target_ns))
            {
                issues.push(
                    SpatialIssue::new(
                        SpatialIssueKind::UnresolvedReference,
                        format!(
                            "Spatial move in '{}' targets '{}' from undeclared or inactive mod '{target_ns}'",
                            pm.mod_id, pm.mv.target
                        ),
                        vec![pm.mod_id.clone()],
                        format!(
                            "Mod '{}' moves '{}', owned by '{target_ns}', without an active dependency on '{target_ns}'.",
                            pm.mod_id, pm.mv.target
                        ),
                        format!(
                            "Add '{target_ns}' to `dependencies` (or `optional_dependencies`) in manifest.json."
                        ),
                    )
                    .with_location(pm.loc.clone()),
                );
                continue;
            }
            // Standalone packaging can't see a dependency's added objects: only objects of the
            // mods actually present are checked.
            let can_verify_target = !standalone || present_mods.contains(target_ns);
            if target_ns != "fable"
                && can_verify_target
                && !global_added_owners.contains_key(&pm.mv.target)
            {
                issues.push(
                    SpatialIssue::new(
                        SpatialIssueKind::UnresolvedReference,
                        format!(
                            "Spatial move in '{}' targets unknown mod object '{}'",
                            pm.mod_id, pm.mv.target
                        ),
                        vec![pm.mod_id.clone()],
                        format!("No active spatial delta adds object '{}'.", pm.mv.target),
                        "Verify the target `<mod_id>:<name>` object ID exists in `add`.",
                    )
                    .with_location(pm.loc.clone()),
                );
                continue;
            }
        }

        let plan = registry
            .regions
            .entry(pm.region.clone())
            .or_insert_with(|| RegionSpatialPlan {
                region: pm.region.clone(),
                ..RegionSpatialPlan::default()
            });

        match plan.moved.get_mut(&pm.mv.target) {
            None => {
                plan.moved.insert(
                    pm.mv.target.clone(),
                    ResolvedSpatialMove {
                        target: pm.mv.target,
                        winner_mod: pm.mod_id,
                        priority: pm.mv.priority,
                        load_index: pm.load_index,
                        transform: pm.mv.transform,
                        overridden_mods: Vec::new(),
                    },
                );
            }
            Some(existing) => {
                let incoming_wins =
                    (pm.mv.priority, pm.load_index) >= (existing.priority, existing.load_index);
                if incoming_wins {
                    let prev_winner = existing.winner_mod.clone();
                    if prev_winner != pm.mod_id && !existing.overridden_mods.contains(&prev_winner)
                    {
                        existing.overridden_mods.push(prev_winner.clone());
                    }
                    if prev_winner != pm.mod_id {
                        issues.push(
                            SpatialIssue::new(
                                SpatialIssueKind::MoveOverride,
                                format!(
                                    "Spatial move override on '{}' in '{}': '{}' overrides '{}'",
                                    pm.mv.target, pm.region, pm.mod_id, prev_winner
                                ),
                                vec![prev_winner.clone(), pm.mod_id.clone()],
                                format!(
                                    "Both '{}' and '{}' move '{}' in region '{}'; '{}' wins by (priority={}, load_index={}).",
                                    prev_winner, pm.mod_id, pm.mv.target, pm.region, pm.mod_id, pm.mv.priority, pm.load_index
                                ),
                                "Adjust `priority` on the `move` entry or reorder load priority if the other placement should win.",
                            )
                            .with_location(pm.loc.clone()),
                        );
                    }
                    existing.winner_mod = pm.mod_id;
                    existing.priority = pm.mv.priority;
                    existing.load_index = pm.load_index;
                    existing.transform = pm.mv.transform;
                } else if existing.winner_mod != pm.mod_id {
                    if !existing.overridden_mods.contains(&pm.mod_id) {
                        existing.overridden_mods.push(pm.mod_id.clone());
                    }
                    issues.push(
                        SpatialIssue::new(
                            SpatialIssueKind::MoveOverride,
                            format!(
                                "Spatial move override on '{}' in '{}': '{}' keeps higher priority over '{}'",
                                pm.mv.target, pm.region, existing.winner_mod, pm.mod_id
                            ),
                            vec![pm.mod_id, existing.winner_mod.clone()],
                            format!(
                                "Higher-priority move from '{}' (priority={}) beats later move from '{}' (priority={}).",
                                existing.winner_mod, existing.priority, existing.overridden_mods.last().unwrap_or(&String::new()), pm.mv.priority
                            ),
                            "Raise `priority` on the later `move` entry if it should take precedence.",
                        )
                        .with_location(pm.loc),
                    );
                }
            }
        }
    }

    MergedSpatialDeltas { registry, issues }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn source(mod_id: &str, deps: &[&str], docs: &[Value]) -> SpatialModSource {
        SpatialModSource {
            mod_id: mod_id.to_owned(),
            declared_dependencies: deps.iter().map(|d| (*d).to_owned()).collect(),
            documents: docs
                .iter()
                .enumerate()
                .map(|(idx, doc)| {
                    let location = format!("{mod_id}/world/{idx}.json");
                    SpatialDeltaDocument::from_json_value(doc.clone(), mod_id, Some(&location))
                        .map(|document| LocatedSpatialDocument { location, document })
                })
                .collect(),
        }
    }

    fn add(id: &str, template: &str) -> Value {
        json!({
            "schema": SPATIAL_DELTA_SCHEMA,
            "region": "bowerstone",
            "add": [{ "id": id, "template": template, "transform": { "position": [1.0, 2.0, 3.0] } }]
        })
    }

    fn move_to(target: &str, x: f64, priority: i64) -> Value {
        json!({
            "schema": SPATIAL_DELTA_SCHEMA,
            "region": "bowerstone",
            "move": [{ "target": target, "priority": priority, "transform": { "position": [x, 0.0, 0.0] } }]
        })
    }

    fn kinds(merged: &MergedSpatialDeltas) -> Vec<SpatialIssueKind> {
        merged.issues.iter().map(|i| i.kind).collect()
    }

    #[test]
    fn a_written_document_reads_back_the_same() {
        let doc = SpatialDeltaDocument {
            schema_url: None,
            schema: SPATIAL_DELTA_SCHEMA.to_owned(),
            region: "bowerstone".to_owned(),
            add: vec![SpatialAddObject {
                id: "lamps:post".to_owned(),
                template: "fable:lantern".to_owned(),
                transform: SpatialTransform {
                    position: [0.1, -20.5, 1e6],
                    rotation_deg: Some([0.0, 90.0, 0.0]),
                    scale: None,
                },
            }],
            hide: vec!["fable:cart".to_owned()],
            move_ops: Vec::new(),
        };
        let text = serde_json::to_string(&doc).unwrap();
        assert_eq!(
            SpatialDeltaDocument::from_json_str(&text, "lamps", None).unwrap(),
            doc
        );
    }

    #[test]
    fn at_equal_priority_the_later_mod_wins_a_move() {
        let merged = merge_spatial_deltas(
            vec![
                source("first", &[], &[move_to("fable:stall", 1.0, 0)]),
                source("second", &[], &[move_to("fable:stall", 2.0, 0)]),
            ],
            SpatialMergeScope::AllActiveMods,
        );
        let stall = &merged.registry.region("bowerstone").unwrap().moved["fable:stall"];
        assert_eq!(stall.winner_mod, "second");
        assert_eq!(stall.transform.position[0], 2.0);
        assert_eq!(stall.overridden_mods, ["first"]);
        assert_eq!(kinds(&merged), [SpatialIssueKind::MoveOverride]);
        assert!(!merged.issues[0].kind.is_error());
    }

    #[test]
    fn a_bad_file_becomes_an_issue_and_the_others_still_merge() {
        let wrong_namespace = add("other_mod:post", "fable:lantern");
        let merged = merge_spatial_deltas(
            vec![source(
                "lamps",
                &[],
                &[
                    wrong_namespace,
                    add("lamps:post", "fable:lantern"),
                    add("lamps:post", "fable:lantern"),
                ],
            )],
            SpatialMergeScope::AllActiveMods,
        );
        assert_eq!(
            kinds(&merged),
            [
                SpatialIssueKind::InvalidDocument,
                SpatialIssueKind::DuplicateId
            ]
        );
        assert_eq!(
            merged.issues[0].location.as_deref(),
            Some("lamps/world/0.json")
        );
        assert_eq!(merged.registry.document_count(), 2);
        assert_eq!(merged.registry.total_added(), 1);
    }

    #[test]
    fn references_need_a_declared_and_active_dependency() {
        let user = |deps: &[&str]| {
            source(
                "town",
                deps,
                &[
                    add("town:post", "lamps:post"),
                    move_to("lamps:post", 5.0, 0),
                ],
            )
        };
        let lamps = source("lamps", &[], &[add("lamps:post", "fable:lantern")]);
        let unresolved = [SpatialIssueKind::UnresolvedReference; 2];

        let all = SpatialMergeScope::AllActiveMods;
        let merged = merge_spatial_deltas(vec![lamps.clone(), user(&["lamps"])], all);
        assert_eq!(kinds(&merged), []);
        assert_eq!(merged.registry.total_moved(), 1);
        // Active but not declared, then declared but not active.
        let merged = merge_spatial_deltas(vec![lamps, user(&[])], all);
        assert_eq!(kinds(&merged), unresolved);
        let merged = merge_spatial_deltas(vec![user(&["lamps"])], all);
        assert_eq!(kinds(&merged), unresolved);

        // Checking a mod on its own trusts what it declares, and nothing else.
        let alone = SpatialMergeScope::WithoutDependencies;
        assert_eq!(
            kinds(&merge_spatial_deltas(vec![user(&["lamps"])], alone)),
            []
        );
        assert_eq!(
            kinds(&merge_spatial_deltas(vec![user(&[])], alone)),
            unresolved
        );
    }
}
