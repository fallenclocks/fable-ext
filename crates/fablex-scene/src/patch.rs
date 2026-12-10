//! Keyed-path declarative patch engine, conditional `when` guards, conflict matrix
//! (`FX-E201`–`FX-E216`), and [`ProvenanceTrace`] history (`fablex inspect --trace`).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;

use fablex_bridge_api::VPath;
use serde::{Deserialize, Serialize};

use crate::data_doc::{
    apply_add, apply_clamp, apply_multiply, attr_map_from_patch_json, coerce_json_value,
    data_node_from_patch_json, is_numeric_or_vec3_json, is_scalar_or_vec3_json,
    parse_numeric_operand, DataDocument, DataNode, TypedValue, ValueType,
};
use crate::diagnostics::{Diagnostic, ErrorCode, Severity};
use crate::manifest::is_canonical_uint;
use crate::selector::{get_node_by_indices, get_node_by_indices_mut, KeyedPath};
use fablex_sdk::validate_mod_id;

/// Locked patch file schema version (`1`).
pub const PATCH_SCHEMA_VERSION: u32 = 1;

/// All 11 composable patch algebra operations defined in `schemas/patch.schema.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatchOpKind {
    /// Overwrites an attribute (Last-Writer-Wins if multiple mods `set`).
    Set,
    /// Adds a numeric or `Vec3` delta to an attribute (auto-composes).
    Add,
    /// Multiplies a numeric or `Vec3` attribute by a factor (auto-composes).
    Multiply,
    /// Clamps a numeric or `Vec3` attribute to `[min, max]` (auto-composes).
    Clamp,
    /// Appends a child [`DataNode`] to matched element(s).
    Append,
    /// Prepends a child [`DataNode`] to matched element(s).
    Prepend,
    /// Inserts a sibling [`DataNode`] immediately before matched element(s).
    InsertBefore,
    /// Inserts a sibling [`DataNode`] immediately after matched element(s).
    InsertAfter,
    /// Updates matched node(s) in place, or appends under parent if missing.
    Upsert,
    /// Merges an attribute map into matched element(s).
    MergeAttrs,
    /// Removes matched element(s) or attribute(s) (`FX-E216` if later mod targets removed subtree).
    Remove,
}

impl PatchOpKind {
    /// Returns the canonical snake_case operation name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Set => "set",
            Self::Add => "add",
            Self::Multiply => "multiply",
            Self::Clamp => "clamp",
            Self::Append => "append",
            Self::Prepend => "prepend",
            Self::InsertBefore => "insert_before",
            Self::InsertAfter => "insert_after",
            Self::Upsert => "upsert",
            Self::MergeAttrs => "merge_attrs",
            Self::Remove => "remove",
        }
    }
}

impl fmt::Display for PatchOpKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Behavior when a selector matches zero targets (`FX-E214`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnMissing {
    /// Emit an error-severity `FX-E214` diagnostic (default).
    #[default]
    Error,
    /// Emit a warning-severity `FX-E214` diagnostic.
    Warn,
    /// Skip silently with zero diagnostics.
    Skip,
}

/// Single `mod_id` or non-empty unique list of `mod_id`s in `when` guards.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ModIdOrList {
    /// Single `mod_id`.
    Single(String),
    /// Non-empty unique list of `mod_id`s.
    List(Vec<String>),
}

impl ModIdOrList {
    fn as_slice_vec(&self) -> Vec<&str> {
        match self {
            Self::Single(s) => vec![s.as_str()],
            Self::List(v) => v.iter().map(String::as_str).collect(),
        }
    }

    fn validate(&self, field: &str) -> Result<(), String> {
        match self {
            Self::Single(id) => {
                validate_mod_id(id).map_err(|e| format!("{field}: invalid mod_id '{id}': {e}"))
            }
            Self::List(ids) => {
                if ids.is_empty() {
                    return Err(format!("{field}: mod_id array must not be empty"));
                }
                let mut seen = BTreeSet::new();
                for id in ids {
                    validate_mod_id(id)
                        .map_err(|e| format!("{field}: invalid mod_id '{id}': {e}"))?;
                    if !seen.insert(id.as_str()) {
                        return Err(format!("{field}: duplicate mod_id '{id}'"));
                    }
                }
                Ok(())
            }
        }
    }
}

/// Attribute equality condition inside [`WhenGuard`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttrEqualsGuard {
    /// Attribute-keyed selector ending with `/@attr`.
    pub path: KeyedPath,
    /// Expected scalar or `vec3` value.
    pub value: serde_json::Value,
}

/// Recursive conditional execution guard matching `schemas/patch.schema.json` (`whenGuard`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WhenGuard {
    /// True when the named mod(s) are active in the resolved load order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mod_loaded: Option<ModIdOrList>,
    /// True when the named mod(s) are absent/disabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mod_not_loaded: Option<ModIdOrList>,
    /// True when active game build version >= this version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_gte: Option<String>,
    /// True when the attribute selected by `path` currently equals `value`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attr_equals: Option<AttrEqualsGuard>,
    /// Logical conjunction (`AND`) of child guards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub all: Option<Vec<WhenGuard>>,
    /// Logical disjunction (`OR`) of child guards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub any: Option<Vec<WhenGuard>>,
    /// Logical negation (`NOT`) of a child guard.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not: Option<Box<WhenGuard>>,
}

impl WhenGuard {
    /// Validates structural constraints against `schemas/patch.schema.json`.
    pub fn validate(&self) -> Result<(), String> {
        let count = usize::from(self.mod_loaded.is_some())
            + usize::from(self.mod_not_loaded.is_some())
            + usize::from(self.build_gte.is_some())
            + usize::from(self.attr_equals.is_some())
            + usize::from(self.all.is_some())
            + usize::from(self.any.is_some())
            + usize::from(self.not.is_some());

        if count == 0 {
            return Err("when guard object must contain at least one condition".to_owned());
        }
        if let Some(ref ml) = self.mod_loaded {
            ml.validate("when.mod_loaded")?;
        }
        if let Some(ref mnl) = self.mod_not_loaded {
            mnl.validate("when.mod_not_loaded")?;
        }
        if let Some(ref b) = self.build_gte {
            parse_build_version_parts(b)?;
        }
        if let Some(ref eq) = self.attr_equals {
            if eq.path.target_attr().is_none() {
                return Err(format!(
                    "when.attr_equals.path '{}' must select an attribute (/@attr)",
                    eq.path
                ));
            }
            if !is_scalar_or_vec3_json(&eq.value) {
                return Err("when.attr_equals.value must be a scalar or vec3".to_owned());
            }
        }
        if let Some(ref all) = self.all {
            if all.is_empty() {
                return Err("when.all must contain at least one guard".to_owned());
            }
            for child in all {
                child.validate()?;
            }
        }
        if let Some(ref any) = self.any {
            if any.is_empty() {
                return Err("when.any must contain at least one guard".to_owned());
            }
            for child in any {
                child.validate()?;
            }
        }
        if let Some(ref not) = self.not {
            not.validate()?;
        }
        Ok(())
    }

    fn eval_symbolic(
        &self,
        loaded_mods: &BTreeSet<String>,
        game_build: Option<&str>,
    ) -> GuardTruth {
        self.eval_internal(loaded_mods, game_build, None)
    }

    fn eval_against_doc(
        &self,
        loaded_mods: &BTreeSet<String>,
        game_build: Option<&str>,
        doc: &DataDocument,
    ) -> GuardTruth {
        self.eval_internal(loaded_mods, game_build, Some(doc))
    }

    fn eval_internal(
        &self,
        loaded_mods: &BTreeSet<String>,
        game_build: Option<&str>,
        doc: Option<&DataDocument>,
    ) -> GuardTruth {
        let mut acc = GuardTruth::True;

        if let Some(ref ml) = self.mod_loaded {
            let t = ml
                .as_slice_vec()
                .into_iter()
                .all(|id| loaded_mods.contains(id));
            acc = acc.and(GuardTruth::from_bool(t));
        }
        if let Some(ref mnl) = self.mod_not_loaded {
            let t = mnl
                .as_slice_vec()
                .into_iter()
                .all(|id| !loaded_mods.contains(id));
            acc = acc.and(GuardTruth::from_bool(t));
        }
        if let Some(ref min_build) = self.build_gte {
            let b_truth = match game_build {
                Some(active) => match (
                    parse_build_version_parts(active),
                    parse_build_version_parts(min_build),
                ) {
                    (Ok(a), Ok(b)) => GuardTruth::from_bool(a >= b),
                    _ => GuardTruth::False,
                },
                None => GuardTruth::Unknown,
            };
            acc = acc.and(b_truth);
        }
        if let Some(ref eq) = self.attr_equals {
            let attr_truth = match doc {
                Some(d) => match eq.path.target_attr() {
                    Some(attr_name) => {
                        let matched_nodes = eq.path.resolve_node_paths(d);
                        let is_match = matched_nodes.iter().any(|idx_path| {
                            get_node_by_indices(&d.root, idx_path)
                                .and_then(|n| n.attributes.get(attr_name))
                                .is_some_and(|existing| {
                                    coerce_json_value(&eq.value, Some(existing.value_type()), None)
                                        .is_ok_and(|target| &target == existing)
                                })
                        });
                        GuardTruth::from_bool(is_match)
                    }
                    None => GuardTruth::False,
                },
                None => GuardTruth::Unknown,
            };
            acc = acc.and(attr_truth);
        }
        if let Some(ref all) = self.all {
            let mut sub = GuardTruth::True;
            for g in all {
                sub = sub.and(g.eval_internal(loaded_mods, game_build, doc));
            }
            acc = acc.and(sub);
        }
        if let Some(ref any) = self.any {
            let mut sub = GuardTruth::False;
            for g in any {
                sub = sub.or(g.eval_internal(loaded_mods, game_build, doc));
            }
            acc = acc.and(sub);
        }
        if let Some(ref not) = self.not {
            acc = acc.and(not.eval_internal(loaded_mods, game_build, doc).not());
        }

        acc
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GuardTruth {
    True,
    False,
    Unknown,
}

impl GuardTruth {
    const fn from_bool(b: bool) -> Self {
        if b {
            Self::True
        } else {
            Self::False
        }
    }

    const fn and(self, other: Self) -> Self {
        match (self, other) {
            (Self::False, _) | (_, Self::False) => Self::False,
            (Self::True, Self::True) => Self::True,
            _ => Self::Unknown,
        }
    }

    const fn or(self, other: Self) -> Self {
        match (self, other) {
            (Self::True, _) | (_, Self::True) => Self::True,
            (Self::False, Self::False) => Self::False,
            _ => Self::Unknown,
        }
    }

    const fn not(self) -> Self {
        match self {
            Self::True => Self::False,
            Self::False => Self::True,
            Self::Unknown => Self::Unknown,
        }
    }

    const fn may_execute(self) -> bool {
        !matches!(self, Self::False)
    }
}

/// Single composable patch operation inside a [`PatchDocument`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchOperation {
    /// Operation verb (`set`, `add`, `multiply`, `clamp`, `append`, `prepend`, `insert_before`,
    /// `insert_after`, `upsert`, `merge_attrs`, `remove`).
    pub op: PatchOpKind,
    /// Attribute-keyed selector path (`FX-E201` if positional `[N]`).
    pub path: KeyedPath,
    /// Operation payload (shape depends on `op`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<serde_json::Value>,
    /// Inclusive lower bound (valid only for `clamp`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    /// Inclusive upper bound (valid only for `clamp`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    /// Optional explicit ForzaTech field type hint (`FX-E202`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_type: Option<ValueType>,
    /// Expected target match count (default `1`).
    #[serde(default = "default_expect_matches")]
    pub expect_matches: usize,
    /// Must be `true` to permit >1 matches without emitting `FX-E215`.
    #[serde(default)]
    pub allow_multi_match: bool,
    /// Behavior when zero targets match (`error` | `warn` | `skip`).
    #[serde(default)]
    pub on_missing: OnMissing,
    /// When `true`, claims exclusive ownership over the target field/node (`FX-E209`).
    #[serde(default)]
    pub exclusive: bool,
    /// Optional conditional guard.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<WhenGuard>,
    /// Optional author comment included in `ProvenanceTrace`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

const fn default_expect_matches() -> usize {
    1
}

impl PatchOperation {
    /// Validates operation invariants against `schemas/patch.schema.json` (`FX-E201`) and
    /// static explicit `value_type` coercion (`FX-E202`).
    pub fn validate(&self) -> Result<(), (ErrorCode, String)> {
        if let Some(ref c) = self.comment {
            if c.chars().count() > 1024 {
                return Err((
                    ErrorCode::FxE201,
                    "operation comment exceeds 1024 Unicode characters".to_owned(),
                ));
            }
        }
        if let Some(ref w) = self.when {
            w.validate().map_err(|e| (ErrorCode::FxE201, e))?;
        }

        match self.op {
            PatchOpKind::Set => {
                if self.min.is_some() || self.max.is_some() {
                    return Err((
                        ErrorCode::FxE201,
                        "op 'set' must not specify 'min' or 'max'".to_owned(),
                    ));
                }
                let Some(ref val) = self.value else {
                    return Err((
                        ErrorCode::FxE201,
                        "op 'set' requires a scalar or vec3 'value'".to_owned(),
                    ));
                };
                if !is_scalar_or_vec3_json(val) {
                    return Err((
                        ErrorCode::FxE201,
                        "op 'set' value must be a scalar or 3-element numeric array".to_owned(),
                    ));
                }
                if self.path.target_attr().is_none() {
                    return Err((
                        ErrorCode::FxE201,
                        format!(
                            "op 'set' path '{}' must target an attribute (/@attr)",
                            self.path
                        ),
                    ));
                }
                if let Some(vt) = self.value_type {
                    coerce_json_value(val, Some(vt), None)
                        .map_err(|e| (ErrorCode::FxE202, e.to_string()))?;
                }
            }
            PatchOpKind::Add | PatchOpKind::Multiply => {
                if self.min.is_some() || self.max.is_some() {
                    return Err((
                        ErrorCode::FxE201,
                        format!("op '{}' must not specify 'min' or 'max'", self.op),
                    ));
                }
                let Some(ref val) = self.value else {
                    return Err((
                        ErrorCode::FxE201,
                        format!("op '{}' requires a numeric or vec3 'value'", self.op),
                    ));
                };
                if !is_numeric_or_vec3_json(val) {
                    return Err((
                        ErrorCode::FxE201,
                        format!("op '{}' value must be a finite number or vec3", self.op),
                    ));
                }
                if self.path.target_attr().is_none() {
                    return Err((
                        ErrorCode::FxE201,
                        format!(
                            "op '{}' path '{}' must target an attribute (/@attr)",
                            self.op, self.path
                        ),
                    ));
                }
                parse_numeric_operand(val).map_err(|e| (ErrorCode::FxE202, e.to_string()))?;
                if matches!(
                    self.value_type,
                    Some(ValueType::Bool | ValueType::String | ValueType::Hash)
                ) {
                    return Err((
                        ErrorCode::FxE202,
                        format!(
                            "op '{}' cannot operate on non-numeric value_type '{}'",
                            self.op,
                            self.value_type.expect("checked above")
                        ),
                    ));
                }
            }
            PatchOpKind::Clamp => {
                if self.value.is_some() {
                    return Err((
                        ErrorCode::FxE201,
                        "op 'clamp' must not specify 'value'".to_owned(),
                    ));
                }
                if self.min.is_none() && self.max.is_none() {
                    return Err((
                        ErrorCode::FxE201,
                        "op 'clamp' requires at least one of 'min' or 'max'".to_owned(),
                    ));
                }
                if let Some(lo) = self.min {
                    if !lo.is_finite() {
                        return Err((ErrorCode::FxE201, "clamp 'min' must be finite".to_owned()));
                    }
                }
                if let Some(hi) = self.max {
                    if !hi.is_finite() {
                        return Err((ErrorCode::FxE201, "clamp 'max' must be finite".to_owned()));
                    }
                }
                if let (Some(lo), Some(hi)) = (self.min, self.max) {
                    if lo > hi {
                        return Err((
                            ErrorCode::FxE201,
                            format!("clamp 'min' ({lo}) must be <= 'max' ({hi})"),
                        ));
                    }
                }
                if self.path.target_attr().is_none() {
                    return Err((
                        ErrorCode::FxE201,
                        format!(
                            "op 'clamp' path '{}' must target an attribute (/@attr)",
                            self.path
                        ),
                    ));
                }
                if matches!(
                    self.value_type,
                    Some(ValueType::Bool | ValueType::String | ValueType::Hash)
                ) {
                    return Err((
                        ErrorCode::FxE202,
                        format!(
                            "op 'clamp' cannot operate on non-numeric value_type '{}'",
                            self.value_type.expect("checked above")
                        ),
                    ));
                }
            }
            PatchOpKind::Append
            | PatchOpKind::Prepend
            | PatchOpKind::InsertBefore
            | PatchOpKind::InsertAfter
            | PatchOpKind::Upsert => {
                if self.min.is_some() || self.max.is_some() {
                    return Err((
                        ErrorCode::FxE201,
                        format!("op '{}' must not specify 'min' or 'max'", self.op),
                    ));
                }
                if self.path.target_attr().is_some() {
                    return Err((
                        ErrorCode::FxE201,
                        format!(
                            "op '{}' path '{}' must target an element node, not an attribute",
                            self.op, self.path
                        ),
                    ));
                }
                let Some(ref val) = self.value else {
                    return Err((
                        ErrorCode::FxE201,
                        format!("op '{}' requires a dataNode 'value'", self.op),
                    ));
                };
                data_node_from_patch_json(val).map_err(|e| (ErrorCode::FxE201, e))?;
            }
            PatchOpKind::MergeAttrs => {
                if self.min.is_some() || self.max.is_some() {
                    return Err((
                        ErrorCode::FxE201,
                        "op 'merge_attrs' must not specify 'min' or 'max'".to_owned(),
                    ));
                }
                if self.path.target_attr().is_some() {
                    return Err((
                        ErrorCode::FxE201,
                        format!(
                            "op 'merge_attrs' path '{}' must target an element node, not an attribute",
                            self.path
                        ),
                    ));
                }
                let Some(ref val) = self.value else {
                    return Err((
                        ErrorCode::FxE201,
                        "op 'merge_attrs' requires a non-empty attrMap 'value'".to_owned(),
                    ));
                };
                attr_map_from_patch_json(val).map_err(|e| (ErrorCode::FxE201, e))?;
            }
            PatchOpKind::Remove => {
                if self.value.is_some() || self.min.is_some() || self.max.is_some() {
                    return Err((
                        ErrorCode::FxE201,
                        "op 'remove' must not specify 'value', 'min', or 'max'".to_owned(),
                    ));
                }
            }
        }

        Ok(())
    }
}

/// Deserialized `*.patch.json` document conforming to `schemas/patch.schema.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchDocument {
    /// Patch schema version (locked to `1`).
    pub schema_version: u32,
    /// Normalized relative virtual path of the target data file.
    pub target: VPath,
    /// Ordered non-empty list of patch operations.
    pub operations: Vec<PatchOperation>,
    /// When `true`, claims exclusive patch ownership of `target` (`FX-E209`).
    #[serde(default)]
    pub exclusive: bool,
    /// Optional human-readable description (`<= 2048` chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl PatchDocument {
    /// Reads, parses, and validates a `*.patch.json` file from disk (`FX-E201` / `FX-E202`).
    #[allow(clippy::result_large_err)]
    pub fn from_file(path: &Path, mod_id: &str) -> Result<Self, Diagnostic> {
        let loc = path.display().to_string();
        let raw = std::fs::read_to_string(path).map_err(|err| {
            Diagnostic::new(
                ErrorCode::FxE201,
                Severity::Error,
                format!("Failed to read patch file '{}'", path.display()),
                vec![mod_id.to_owned()],
                format!("I/O error reading patch file: {err}"),
                "Ensure the patch file exists and contains valid UTF-8 JSON.",
            )
            .with_location(loc.clone())
        })?;
        Self::from_json_str(&raw, mod_id, Some(&loc))
    }

    /// Parses and validates a `*.patch.json` string (`FX-E201` / `FX-E202`).
    #[allow(clippy::result_large_err)]
    pub fn from_json_str(
        raw: &str,
        mod_id: &str,
        location: Option<&str>,
    ) -> Result<Self, Diagnostic> {
        let value: serde_json::Value = serde_json::from_str(raw).map_err(|err| {
            let mut diag = Diagnostic::new(
                ErrorCode::FxE201,
                Severity::Error,
                "Malformed JSON in patch file",
                vec![mod_id.to_owned()],
                format!("Patch file is not valid JSON: {err}"),
                "Fix the JSON syntax error in the .patch.json file.",
            );
            if let Some(loc) = location {
                diag = diag.with_location(loc);
            }
            diag
        })?;
        Self::from_json_value(value, mod_id, location)
    }

    /// Parses and validates a [`serde_json::Value`] against `schemas/patch.schema.json`.
    #[allow(clippy::result_large_err)]
    pub fn from_json_value(
        value: serde_json::Value,
        mod_id: &str,
        location: Option<&str>,
    ) -> Result<Self, Diagnostic> {
        let doc: Self = serde_json::from_value(value).map_err(|err| {
            let mut diag = Diagnostic::new(
                ErrorCode::FxE201,
                Severity::Error,
                "Patch document failed schema validation",
                vec![mod_id.to_owned()],
                format!("Patch JSON violated schemas/patch.schema.json: {err}"),
                "Use attribute-keyed selectors ([@id='...']) instead of positional [N] indices and match patch.schema.json.",
            );
            if let Some(loc) = location {
                diag = diag.with_location(loc);
            }
            diag
        })?;

        if let Err((code, reason)) = doc.validate() {
            let what = if code == ErrorCode::FxE202 {
                "Patch operation failed typed coercion validation"
            } else {
                "Patch document failed semantic schema validation"
            };
            let mut diag = Diagnostic::new(
                code,
                Severity::Error,
                what,
                vec![mod_id.to_owned()],
                reason,
                "Correct the patch operation path, value, or value_type in the .patch.json file.",
            );
            if let Some(loc) = location {
                diag = diag.with_location(loc);
            }
            return Err(diag);
        }

        Ok(doc)
    }

    /// Validates all fields and operations against `schemas/patch.schema.json`.
    pub fn validate(&self) -> Result<(), (ErrorCode, String)> {
        if self.schema_version != PATCH_SCHEMA_VERSION {
            return Err((
                ErrorCode::FxE201,
                format!(
                    "unsupported patch schema_version {} (expected {PATCH_SCHEMA_VERSION})",
                    self.schema_version
                ),
            ));
        }
        if self.operations.is_empty() {
            return Err((
                ErrorCode::FxE201,
                "patch document 'operations' must contain at least one operation".to_owned(),
            ));
        }
        if let Some(ref desc) = self.description {
            if desc.chars().count() > 2048 {
                return Err((
                    ErrorCode::FxE201,
                    "patch description exceeds 2048 Unicode characters".to_owned(),
                ));
            }
        }
        for op in &self.operations {
            op.validate()?;
        }
        Ok(())
    }
}

/// Pair associating an ordered [`PatchDocument`] with its owning `mod_id` and source location.
#[derive(Debug, Clone)]
pub struct ModPatch {
    /// Owning mod identifier.
    pub mod_id: String,
    /// Optional path to the `.patch.json` file for diagnostics.
    pub source_location: Option<String>,
    /// Validated patch document.
    pub document: PatchDocument,
}

/// Single step recorded in a [`ProvenanceTrace`] chain (`base -> mod_a(*1.2) -> mod_b(+10)`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceStep {
    /// Mod identifier that applied this transformation.
    pub mod_id: String,
    /// Patch operation kind applied.
    pub op: PatchOpKind,
    /// Canonical selector path affected.
    pub path: String,
    /// Concise transformation summary (e.g., `"*1.2"`, `"+10"`, `"set 40"`).
    pub transform: String,
    /// Value prior to this step (when applicable).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// Value after this step (when applicable).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    /// Optional author comment from the patch operation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

/// Full per-target transformation provenance chain produced by [`PatchEngine`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceTrace {
    /// Virtual path of the patched document.
    pub target: String,
    /// Initial base values observed before patches ran, keyed by canonical path.
    pub base_values: BTreeMap<String, String>,
    /// Ordered transformation steps keyed by canonical selector path.
    pub chains: BTreeMap<String, Vec<ProvenanceStep>>,
}

impl ProvenanceTrace {
    /// Creates an empty provenance trace for `target`.
    #[must_use]
    pub fn new(target: impl Into<String>) -> Self {
        Self {
            target: target.into(),
            base_values: BTreeMap::new(),
            chains: BTreeMap::new(),
        }
    }

    fn record_base(&mut self, key: &str, val: Option<&TypedValue>) {
        if !self.base_values.contains_key(key) {
            if let Some(v) = val {
                self.base_values.insert(key.to_owned(), v.display_compact());
            }
        }
    }

    fn push_step(&mut self, key: &str, step: ProvenanceStep) {
        self.chains.entry(key.to_owned()).or_default().push(step);
    }

    /// Formats a single canonical target's provenance chain (`base(25) -> mod_a(*1.2) -> mod_b(+10)`).
    #[must_use]
    pub fn format_chain(&self, canonical_path: &str) -> String {
        let mut parts = Vec::new();
        if let Some(base) = self.base_values.get(canonical_path) {
            parts.push(format!("base({base})"));
        } else {
            parts.push("base".to_owned());
        }
        if let Some(steps) = self.chains.get(canonical_path) {
            for step in steps {
                let mut seg = format!("{}({})", step.mod_id, step.transform);
                if let Some(ref comment) = step.comment {
                    seg.push_str(&format!(" [\"{comment}\"]"));
                }
                parts.push(seg);
            }
        }
        parts.join(" -> ")
    }

    /// Formats all provenance chains across this document into a deterministic human-readable report.
    #[must_use]
    pub fn format_report(&self) -> String {
        if self.chains.is_empty() {
            return format!("Provenance trace for {}: (no modifications)", self.target);
        }
        let mut lines = vec![format!("Provenance trace for {}:", self.target)];
        for path in self.chains.keys() {
            lines.push(format!("  {path}: {}", self.format_chain(path)));
        }
        lines.join("\n")
    }
}

impl fmt::Display for ProvenanceTrace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format_report())
    }
}

/// Output of applying or simulating patches for a target document.
#[derive(Debug, Clone)]
pub struct PatchApplyResult {
    /// Modified [`DataDocument`] (populated when a base document was supplied).
    pub document: Option<DataDocument>,
    /// Per-target [`ProvenanceTrace`].
    pub provenance: ProvenanceTrace,
    /// Structured conflict, coercion, missing-match, or removed-subtree diagnostics.
    pub diagnostics: Vec<Diagnostic>,
}

/// Stateful per-target conflict & ownership tracker shared between concrete DOM application
/// and symbolic preflight simulation.
struct TargetConflictTracker {
    target_vpath: VPath,
    file_exclusive_owner: Option<String>,
    file_patchers: BTreeSet<String>,
    op_exclusive_claims: Vec<(String, KeyedPath)>,
    op_touches: Vec<(String, KeyedPath)>,
    last_set_writers: BTreeMap<String, String>,
    removed_subtrees: Vec<(String, KeyedPath)>,
    appended_keys: BTreeMap<String, Vec<(String, String)>>,
}

impl TargetConflictTracker {
    fn new(target_vpath: VPath) -> Self {
        Self {
            target_vpath,
            file_exclusive_owner: None,
            file_patchers: BTreeSet::new(),
            op_exclusive_claims: Vec::new(),
            op_touches: Vec::new(),
            last_set_writers: BTreeMap::new(),
            removed_subtrees: Vec::new(),
            appended_keys: BTreeMap::new(),
        }
    }

    fn check_file_exclusivity(
        &mut self,
        mod_id: &str,
        file_exclusive: bool,
        loc: Option<&str>,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> bool {
        if let Some(ref owner) = self.file_exclusive_owner {
            if owner != mod_id {
                diagnostics.push(make_e209(
                    owner,
                    mod_id,
                    self.target_vpath.as_str(),
                    "patch file marked exclusive=true",
                    loc,
                ));
                return false;
            }
        }
        if file_exclusive {
            if let Some(earlier) = self
                .file_patchers
                .iter()
                .find(|m| m.as_str() != mod_id)
                .cloned()
            {
                diagnostics.push(make_e209(
                    &earlier,
                    mod_id,
                    self.target_vpath.as_str(),
                    "exclusive=true patch conflicts with earlier mod patching the same file",
                    loc,
                ));
                self.file_exclusive_owner = Some(mod_id.to_owned());
                return false;
            }
            self.file_exclusive_owner = Some(mod_id.to_owned());
        }
        self.file_patchers.insert(mod_id.to_owned());
        true
    }

    fn check_removed_subtree(
        &self,
        mod_id: &str,
        op: &PatchOperation,
        loc: Option<&str>,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> bool {
        for (remover, removed_path) in &self.removed_subtrees {
            if remover != mod_id && op.path.is_same_or_descendant_of(removed_path) {
                let mut diag = Diagnostic::new(
                    ErrorCode::FxE216,
                    Severity::Warning,
                    format!(
                        "Patch in '{mod_id}' targets '{}' removed earlier by '{remover}'",
                        op.path
                    ),
                    vec![remover.clone(), mod_id.to_owned()],
                    format!(
                        "Mod '{remover}' removed subtree '{}' from '{}', so mod '{mod_id}' cannot patch '{}' (skipped cleanly).",
                        removed_path, self.target_vpath, op.path
                    ),
                    format!(
                        "Adjust load order, guard '{mod_id}' with `when`, or disable the conflicting change between '{remover}' and '{mod_id}'."
                    ),
                );
                if let Some(l) = loc {
                    diag = diag.with_location(l);
                }
                diagnostics.push(diag);
                return false;
            }
        }
        true
    }

    fn check_and_record_op_ownership(
        &mut self,
        mod_id: &str,
        op: &PatchOperation,
        loc: Option<&str>,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> bool {
        // 1. Check against prior exclusive op claims by another mod.
        for (owner, claim_path) in &self.op_exclusive_claims {
            if owner != mod_id && op.path.overlaps(claim_path) {
                diagnostics.push(make_e209(
                    owner,
                    mod_id,
                    op.path.as_str(),
                    &format!("operation exclusive=true on '{claim_path}'"),
                    loc,
                ));
                return false;
            }
        }

        // 2. If this op is exclusive, check against prior touches by another mod.
        if op.exclusive {
            for (earlier, prev_path) in &self.op_touches {
                if earlier != mod_id && op.path.overlaps(prev_path) {
                    diagnostics.push(make_e209(
                        earlier,
                        mod_id,
                        op.path.as_str(),
                        &format!("exclusive=true claimed after '{earlier}' touched '{prev_path}'"),
                        loc,
                    ));
                    self.op_exclusive_claims
                        .push((mod_id.to_owned(), op.path.clone()));
                    return false;
                }
            }
            self.op_exclusive_claims
                .push((mod_id.to_owned(), op.path.clone()));
        }

        self.op_touches.push((mod_id.to_owned(), op.path.clone()));
        true
    }

    fn record_set_or_merge_lww(
        &mut self,
        mod_id: &str,
        canonical_attr_key: &str,
        display_target: &str,
        loc: Option<&str>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        if let Some(prev_mod) = self.last_set_writers.get(canonical_attr_key) {
            if prev_mod != mod_id {
                let mut diag = Diagnostic::new(
                    ErrorCode::FxE205,
                    Severity::Info,
                    format!(
                        "Last-Writer-Wins override on '{display_target}': '{mod_id}' overrides '{prev_mod}'"
                    ),
                    vec![prev_mod.clone(), mod_id.to_owned()],
                    format!(
                        "Both '{prev_mod}' and '{mod_id}' set '{display_target}' in '{}'; '{mod_id}' wins because it loads later.",
                        self.target_vpath
                    ),
                    format!(
                        "No action required if '{mod_id}' should take precedence; otherwise adjust load-order priority or use composable add/multiply patches."
                    ),
                );
                if let Some(l) = loc {
                    diag = diag.with_location(l);
                }
                diagnostics.push(diag);
            }
        }
        self.last_set_writers
            .insert(canonical_attr_key.to_owned(), mod_id.to_owned());
    }

    fn record_remove(&mut self, mod_id: &str, path: KeyedPath) {
        self.removed_subtrees.push((mod_id.to_owned(), path));
    }

    fn record_append(&mut self, parent_key: &str, mod_id: &str, node: &DataNode) {
        if let Some(key_attr) = ["id", "slug", "name", "key"]
            .iter()
            .find_map(|k| node.attributes.get(*k).map(|v| format!("{k}={v}")))
        {
            self.appended_keys
                .entry(parent_key.to_owned())
                .or_default()
                .push((mod_id.to_owned(), key_attr));
        }
    }
}

/// Composable keyed-path patch engine and conflict analyzer (`fablex-scene`).
#[derive(Debug, Default, Clone, Copy)]
pub struct PatchEngine;

impl PatchEngine {
    /// Applies ordered `patches` onto a concrete `base_doc`, tracking conflicts (`FX-E202`,
    /// `FX-E205`, `FX-E209`, `FX-E214`, `FX-E215`, `FX-E216`) and building full [`ProvenanceTrace`].
    #[must_use]
    pub fn apply_to_document(
        target_vpath: &VPath,
        base_doc: &DataDocument,
        patches: &[ModPatch],
        loaded_mods: &BTreeSet<String>,
        game_build: Option<&str>,
    ) -> PatchApplyResult {
        let mut doc = base_doc.clone();
        let mut provenance = ProvenanceTrace::new(target_vpath.as_str());
        let mut diagnostics = Vec::new();
        let mut tracker = TargetConflictTracker::new(target_vpath.clone());

        for patch in patches {
            let loc = patch.source_location.as_deref();
            if let Err((code, msg)) = patch.document.validate() {
                let mut diag = Diagnostic::new(
                    code,
                    Severity::Error,
                    "Invalid patch document skipped during application",
                    vec![patch.mod_id.clone()],
                    msg,
                    "Fix the invalid patch document and re-run `fablex check`.",
                );
                if let Some(l) = loc {
                    diag = diag.with_location(l);
                }
                diagnostics.push(diag);
                continue;
            }

            if !tracker.check_file_exclusivity(
                &patch.mod_id,
                patch.document.exclusive,
                loc,
                &mut diagnostics,
            ) {
                continue;
            }

            for op in &patch.document.operations {
                if let Some(ref guard) = op.when {
                    if !guard
                        .eval_against_doc(loaded_mods, game_build, &doc)
                        .may_execute()
                    {
                        continue;
                    }
                }

                if !tracker.check_removed_subtree(&patch.mod_id, op, loc, &mut diagnostics) {
                    continue;
                }

                if !tracker.check_and_record_op_ownership(&patch.mod_id, op, loc, &mut diagnostics)
                {
                    continue;
                }

                apply_single_op_to_doc(
                    &mut doc,
                    &patch.mod_id,
                    op,
                    loc,
                    &mut tracker,
                    &mut provenance,
                    &mut diagnostics,
                );
            }
        }

        PatchApplyResult {
            document: Some(doc),
            provenance,
            diagnostics,
        }
    }

    /// Simulates ordered `patches` symbolically when no base `.bxml` file is present on disk
    /// (used by `fablex check` to verify `FX-E201`, `FX-E202`, `FX-E205`, `FX-E209`, `FX-E216`,
    /// and record symbolic provenance).
    #[must_use]
    pub fn simulate_without_base(
        target_vpath: &VPath,
        patches: &[ModPatch],
        loaded_mods: &BTreeSet<String>,
        game_build: Option<&str>,
    ) -> PatchApplyResult {
        let mut provenance = ProvenanceTrace::new(target_vpath.as_str());
        let mut diagnostics = Vec::new();
        let mut tracker = TargetConflictTracker::new(target_vpath.clone());

        for patch in patches {
            let loc = patch.source_location.as_deref();
            if let Err((code, msg)) = patch.document.validate() {
                let mut diag = Diagnostic::new(
                    code,
                    Severity::Error,
                    "Invalid patch document",
                    vec![patch.mod_id.clone()],
                    msg,
                    "Fix the invalid patch document according to schemas/patch.schema.json.",
                );
                if let Some(l) = loc {
                    diag = diag.with_location(l);
                }
                diagnostics.push(diag);
                continue;
            }

            if !tracker.check_file_exclusivity(
                &patch.mod_id,
                patch.document.exclusive,
                loc,
                &mut diagnostics,
            ) {
                continue;
            }

            for op in &patch.document.operations {
                if let Some(ref guard) = op.when {
                    if !guard.eval_symbolic(loaded_mods, game_build).may_execute() {
                        continue;
                    }
                }

                if !tracker.check_removed_subtree(&patch.mod_id, op, loc, &mut diagnostics) {
                    continue;
                }

                if !tracker.check_and_record_op_ownership(&patch.mod_id, op, loc, &mut diagnostics)
                {
                    continue;
                }

                let canon = op.path.canonical_key().to_owned();
                match op.op {
                    PatchOpKind::Set => {
                        tracker.record_set_or_merge_lww(
                            &patch.mod_id,
                            &canon,
                            op.path.as_str(),
                            loc,
                            &mut diagnostics,
                        );
                        let desc = op
                            .value
                            .as_ref()
                            .map(|v| format!("set {v}"))
                            .unwrap_or_else(|| "set".to_owned());
                        provenance.push_step(
                            &canon,
                            ProvenanceStep {
                                mod_id: patch.mod_id.clone(),
                                op: op.op,
                                path: canon.clone(),
                                transform: desc,
                                before: None,
                                after: op.value.as_ref().map(ToString::to_string),
                                comment: op.comment.clone(),
                            },
                        );
                    }
                    PatchOpKind::MergeAttrs => {
                        if let Some(ref val) = op.value {
                            if let Ok(map) = attr_map_from_patch_json(val) {
                                for (k, v) in map {
                                    let attr_key = format!("{canon}/@{k}");
                                    tracker.record_set_or_merge_lww(
                                        &patch.mod_id,
                                        &attr_key,
                                        &attr_key,
                                        loc,
                                        &mut diagnostics,
                                    );
                                    provenance.push_step(
                                        &attr_key,
                                        ProvenanceStep {
                                            mod_id: patch.mod_id.clone(),
                                            op: PatchOpKind::MergeAttrs,
                                            path: attr_key.clone(),
                                            transform: format!("merge @{k}={v}"),
                                            before: None,
                                            after: Some(v.to_string()),
                                            comment: op.comment.clone(),
                                        },
                                    );
                                }
                            }
                        }
                    }
                    PatchOpKind::Remove => {
                        tracker.record_remove(&patch.mod_id, op.path.clone());
                        provenance.push_step(
                            &canon,
                            ProvenanceStep {
                                mod_id: patch.mod_id.clone(),
                                op: PatchOpKind::Remove,
                                path: canon.clone(),
                                transform: "remove".to_owned(),
                                before: None,
                                after: None,
                                comment: op.comment.clone(),
                            },
                        );
                    }
                    PatchOpKind::Append
                    | PatchOpKind::Prepend
                    | PatchOpKind::InsertBefore
                    | PatchOpKind::InsertAfter
                    | PatchOpKind::Upsert => {
                        if let Some(ref val) = op.value {
                            if let Ok(node) = data_node_from_patch_json(val) {
                                if op.op == PatchOpKind::Append {
                                    tracker.record_append(&canon, &patch.mod_id, &node);
                                }
                                provenance.push_step(
                                    &canon,
                                    ProvenanceStep {
                                        mod_id: patch.mod_id.clone(),
                                        op: op.op,
                                        path: canon.clone(),
                                        transform: format!("{} <{}>", op.op, node.tag),
                                        before: None,
                                        after: None,
                                        comment: op.comment.clone(),
                                    },
                                );
                            }
                        }
                    }
                    PatchOpKind::Add | PatchOpKind::Multiply | PatchOpKind::Clamp => {
                        let transform = match op.op {
                            PatchOpKind::Add => format!(
                                "+{}",
                                op.value
                                    .as_ref()
                                    .map(ToString::to_string)
                                    .unwrap_or_default()
                            ),
                            PatchOpKind::Multiply => format!(
                                "*{}",
                                op.value
                                    .as_ref()
                                    .map(ToString::to_string)
                                    .unwrap_or_default()
                            ),
                            PatchOpKind::Clamp => format!("clamp({:?}..={:?})", op.min, op.max),
                            _ => unreachable!(),
                        };
                        provenance.push_step(
                            &canon,
                            ProvenanceStep {
                                mod_id: patch.mod_id.clone(),
                                op: op.op,
                                path: canon.clone(),
                                transform,
                                before: None,
                                after: None,
                                comment: op.comment.clone(),
                            },
                        );
                    }
                }
            }
        }

        PatchApplyResult {
            document: None,
            provenance,
            diagnostics,
        }
    }
}

fn apply_single_op_to_doc(
    doc: &mut DataDocument,
    mod_id: &str,
    op: &PatchOperation,
    loc: Option<&str>,
    tracker: &mut TargetConflictTracker,
    provenance: &mut ProvenanceTrace,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let matched_node_paths = op.path.resolve_node_paths(doc);

    // Determine effective match count: for arithmetic/remove on `@attr`, count only nodes that have `@attr`.
    let effective_matches: Vec<Vec<usize>> = if let Some(attr_name) = op.path.target_attr() {
        if matches!(
            op.op,
            PatchOpKind::Add | PatchOpKind::Multiply | PatchOpKind::Clamp | PatchOpKind::Remove
        ) {
            matched_node_paths
                .into_iter()
                .filter(|p| {
                    get_node_by_indices(&doc.root, p)
                        .is_some_and(|n| n.attributes.contains_key(attr_name))
                })
                .collect()
        } else {
            matched_node_paths
        }
    } else {
        matched_node_paths
    };

    let match_count = effective_matches.len();

    // Upsert falls back to inserting under parent if leaf selector matched zero nodes.
    if op.op == PatchOpKind::Upsert && match_count == 0 {
        if let Some(parent_path) = op.path.parent_node_path() {
            let parent_matches = parent_path.resolve_node_paths(doc);
            if parent_matches.len() > 1 && !op.allow_multi_match {
                diagnostics.push(make_e215(
                    mod_id,
                    op,
                    parent_matches.len(),
                    tracker.target_vpath.as_str(),
                    loc,
                ));
                return;
            }
            if !parent_matches.is_empty() {
                if let Some(ref raw_node) = op.value {
                    if let Ok(new_node) = data_node_from_patch_json(raw_node) {
                        for p in &parent_matches {
                            if let Some(parent) = get_node_by_indices_mut(&mut doc.root, p) {
                                parent.children.push(new_node.clone());
                            }
                        }
                        let canon = op.path.canonical_key();
                        provenance.push_step(
                            canon,
                            ProvenanceStep {
                                mod_id: mod_id.to_owned(),
                                op: PatchOpKind::Upsert,
                                path: canon.to_owned(),
                                transform: format!("upsert-insert <{}>", new_node.tag),
                                before: None,
                                after: None,
                                comment: op.comment.clone(),
                            },
                        );
                        return;
                    }
                }
            }
        }
    }

    if match_count == 0 {
        if op.expect_matches > 0 {
            emit_missing_match_diag(mod_id, op, tracker.target_vpath.as_str(), loc, diagnostics);
        }
        return;
    }

    if (match_count > 1 && !op.allow_multi_match)
        || (op.expect_matches > 1 && match_count != op.expect_matches)
    {
        if match_count < op.expect_matches {
            emit_missing_match_diag(mod_id, op, tracker.target_vpath.as_str(), loc, diagnostics);
        } else {
            diagnostics.push(make_e215(
                mod_id,
                op,
                match_count,
                tracker.target_vpath.as_str(),
                loc,
            ));
        }
        return;
    }

    let canon = op.path.canonical_key().to_owned();
    match op.op {
        PatchOpKind::Set => {
            let attr_name = op.path.target_attr().expect("validated above");
            let raw_val = op.value.as_ref().expect("validated above");
            tracker.record_set_or_merge_lww(mod_id, &canon, op.path.as_str(), loc, diagnostics);
            for path in &effective_matches {
                let Some(node) = get_node_by_indices_mut(&mut doc.root, path) else {
                    continue;
                };
                let existing = node.attributes.get(attr_name).cloned();
                provenance.record_base(&canon, existing.as_ref());
                let existing_type = existing.as_ref().map(TypedValue::value_type);
                match coerce_json_value(raw_val, op.value_type, existing_type) {
                    Ok(new_val) => {
                        let after_str = new_val.display_compact();
                        node.attributes.insert(attr_name.to_owned(), new_val);
                        provenance.push_step(
                            &canon,
                            ProvenanceStep {
                                mod_id: mod_id.to_owned(),
                                op: PatchOpKind::Set,
                                path: canon.clone(),
                                transform: format!("={after_str}"),
                                before: existing.as_ref().map(TypedValue::display_compact),
                                after: Some(after_str),
                                comment: op.comment.clone(),
                            },
                        );
                    }
                    Err(e) => {
                        diagnostics.push(make_e202(mod_id, op, &e.to_string(), loc));
                    }
                }
            }
        }
        PatchOpKind::Add => {
            let attr_name = op.path.target_attr().expect("validated above");
            let raw_val = op.value.as_ref().expect("validated above");
            let operand = match parse_numeric_operand(raw_val) {
                Ok(v) => v,
                Err(e) => {
                    diagnostics.push(make_e202(mod_id, op, &e.to_string(), loc));
                    return;
                }
            };
            for path in &effective_matches {
                let Some(node) = get_node_by_indices_mut(&mut doc.root, path) else {
                    continue;
                };
                let Some(existing) = node.attributes.get(attr_name).cloned() else {
                    continue;
                };
                provenance.record_base(&canon, Some(&existing));
                match apply_add(&existing, operand, op.value_type) {
                    Ok(new_val) => {
                        let after_str = new_val.display_compact();
                        node.attributes.insert(attr_name.to_owned(), new_val);
                        provenance.push_step(
                            &canon,
                            ProvenanceStep {
                                mod_id: mod_id.to_owned(),
                                op: PatchOpKind::Add,
                                path: canon.clone(),
                                transform: format!("+{raw_val} => {after_str}"),
                                before: Some(existing.display_compact()),
                                after: Some(after_str),
                                comment: op.comment.clone(),
                            },
                        );
                    }
                    Err(e) => diagnostics.push(make_e202(mod_id, op, &e.to_string(), loc)),
                }
            }
        }
        PatchOpKind::Multiply => {
            let attr_name = op.path.target_attr().expect("validated above");
            let raw_val = op.value.as_ref().expect("validated above");
            let operand = match parse_numeric_operand(raw_val) {
                Ok(v) => v,
                Err(e) => {
                    diagnostics.push(make_e202(mod_id, op, &e.to_string(), loc));
                    return;
                }
            };
            for path in &effective_matches {
                let Some(node) = get_node_by_indices_mut(&mut doc.root, path) else {
                    continue;
                };
                let Some(existing) = node.attributes.get(attr_name).cloned() else {
                    continue;
                };
                provenance.record_base(&canon, Some(&existing));
                match apply_multiply(&existing, operand, op.value_type) {
                    Ok(new_val) => {
                        let after_str = new_val.display_compact();
                        node.attributes.insert(attr_name.to_owned(), new_val);
                        provenance.push_step(
                            &canon,
                            ProvenanceStep {
                                mod_id: mod_id.to_owned(),
                                op: PatchOpKind::Multiply,
                                path: canon.clone(),
                                transform: format!("*{raw_val} => {after_str}"),
                                before: Some(existing.display_compact()),
                                after: Some(after_str),
                                comment: op.comment.clone(),
                            },
                        );
                    }
                    Err(e) => diagnostics.push(make_e202(mod_id, op, &e.to_string(), loc)),
                }
            }
        }
        PatchOpKind::Clamp => {
            let attr_name = op.path.target_attr().expect("validated above");
            for path in &effective_matches {
                let Some(node) = get_node_by_indices_mut(&mut doc.root, path) else {
                    continue;
                };
                let Some(existing) = node.attributes.get(attr_name).cloned() else {
                    continue;
                };
                provenance.record_base(&canon, Some(&existing));
                match apply_clamp(&existing, op.min, op.max) {
                    Ok(new_val) => {
                        let after_str = new_val.display_compact();
                        node.attributes.insert(attr_name.to_owned(), new_val);
                        provenance.push_step(
                            &canon,
                            ProvenanceStep {
                                mod_id: mod_id.to_owned(),
                                op: PatchOpKind::Clamp,
                                path: canon.clone(),
                                transform: format!(
                                    "clamp({:?}..={:?}) => {after_str}",
                                    op.min, op.max
                                ),
                                before: Some(existing.display_compact()),
                                after: Some(after_str),
                                comment: op.comment.clone(),
                            },
                        );
                    }
                    Err(e) => diagnostics.push(make_e202(mod_id, op, &e.to_string(), loc)),
                }
            }
        }
        PatchOpKind::Append => {
            let new_node = data_node_from_patch_json(op.value.as_ref().expect("validated"))
                .expect("validated");
            tracker.record_append(&canon, mod_id, &new_node);
            for path in &effective_matches {
                if let Some(node) = get_node_by_indices_mut(&mut doc.root, path) {
                    node.children.push(new_node.clone());
                }
            }
            provenance.push_step(
                &canon,
                ProvenanceStep {
                    mod_id: mod_id.to_owned(),
                    op: PatchOpKind::Append,
                    path: canon.clone(),
                    transform: format!("append <{}>", new_node.tag),
                    before: None,
                    after: None,
                    comment: op.comment.clone(),
                },
            );
        }
        PatchOpKind::Prepend => {
            let new_node = data_node_from_patch_json(op.value.as_ref().expect("validated"))
                .expect("validated");
            for path in &effective_matches {
                if let Some(node) = get_node_by_indices_mut(&mut doc.root, path) {
                    node.children.insert(0, new_node.clone());
                }
            }
            provenance.push_step(
                &canon,
                ProvenanceStep {
                    mod_id: mod_id.to_owned(),
                    op: PatchOpKind::Prepend,
                    path: canon.clone(),
                    transform: format!("prepend <{}>", new_node.tag),
                    before: None,
                    after: None,
                    comment: op.comment.clone(),
                },
            );
        }
        PatchOpKind::InsertBefore | PatchOpKind::InsertAfter => {
            let new_node = data_node_from_patch_json(op.value.as_ref().expect("validated"))
                .expect("validated");
            // Insert in reverse index order so earlier child indices remain valid across siblings.
            let mut sorted_paths = effective_matches;
            sorted_paths.sort();
            sorted_paths.reverse();
            for path in sorted_paths {
                let Some((&child_idx, parent_path)) = path.split_last() else {
                    let mut diag = Diagnostic::new(
                        ErrorCode::FxE201,
                        Severity::Error,
                        format!("Cannot execute '{}' relative to document root", op.op),
                        vec![mod_id.to_owned()],
                        "Root node has no parent sibling list for insert_before/insert_after.",
                        "Target a child element inside the document root.",
                    );
                    if let Some(l) = loc {
                        diag = diag.with_location(l);
                    }
                    diagnostics.push(diag);
                    return;
                };
                if let Some(parent) = get_node_by_indices_mut(&mut doc.root, parent_path) {
                    let insert_idx = if op.op == PatchOpKind::InsertBefore {
                        child_idx
                    } else {
                        child_idx + 1
                    };
                    if insert_idx <= parent.children.len() {
                        parent.children.insert(insert_idx, new_node.clone());
                    }
                }
            }
            provenance.push_step(
                &canon,
                ProvenanceStep {
                    mod_id: mod_id.to_owned(),
                    op: op.op,
                    path: canon.clone(),
                    transform: format!("{} <{}>", op.op, new_node.tag),
                    before: None,
                    after: None,
                    comment: op.comment.clone(),
                },
            );
        }
        PatchOpKind::Upsert => {
            let new_node = data_node_from_patch_json(op.value.as_ref().expect("validated"))
                .expect("validated");
            for path in &effective_matches {
                if let Some(node) = get_node_by_indices_mut(&mut doc.root, path) {
                    node.tag = new_node.tag.clone();
                    for (k, v) in &new_node.attributes {
                        node.attributes.insert(k.clone(), v.clone());
                    }
                    if !new_node.children.is_empty() {
                        node.children = new_node.children.clone();
                    }
                }
            }
            provenance.push_step(
                &canon,
                ProvenanceStep {
                    mod_id: mod_id.to_owned(),
                    op: PatchOpKind::Upsert,
                    path: canon.clone(),
                    transform: format!("upsert-update <{}>", new_node.tag),
                    before: None,
                    after: None,
                    comment: op.comment.clone(),
                },
            );
        }
        PatchOpKind::MergeAttrs => {
            let map =
                attr_map_from_patch_json(op.value.as_ref().expect("validated")).expect("validated");
            for path in &effective_matches {
                let Some(node) = get_node_by_indices_mut(&mut doc.root, path) else {
                    continue;
                };
                for (k, raw_v) in &map {
                    let attr_key = format!("{canon}/@{k}");
                    tracker.record_set_or_merge_lww(mod_id, &attr_key, &attr_key, loc, diagnostics);
                    let existing = node.attributes.get(k).cloned();
                    provenance.record_base(&attr_key, existing.as_ref());
                    let existing_type = existing.as_ref().map(TypedValue::value_type);
                    match coerce_json_value(raw_v, None, existing_type) {
                        Ok(typed) => {
                            let after_str = typed.display_compact();
                            node.attributes.insert(k.clone(), typed);
                            provenance.push_step(
                                &attr_key,
                                ProvenanceStep {
                                    mod_id: mod_id.to_owned(),
                                    op: PatchOpKind::MergeAttrs,
                                    path: attr_key.clone(),
                                    transform: format!("merge @{k}={after_str}"),
                                    before: existing.as_ref().map(TypedValue::display_compact),
                                    after: Some(after_str),
                                    comment: op.comment.clone(),
                                },
                            );
                        }
                        Err(e) => diagnostics.push(make_e202(mod_id, op, &e.to_string(), loc)),
                    }
                }
            }
        }
        PatchOpKind::Remove => {
            if let Some(attr_name) = op.path.target_attr() {
                for path in &effective_matches {
                    if let Some(node) = get_node_by_indices_mut(&mut doc.root, path) {
                        let prev = node.attributes.remove(attr_name);
                        provenance.record_base(&canon, prev.as_ref());
                    }
                }
            } else {
                let mut sorted_paths = effective_matches;
                sorted_paths.sort();
                sorted_paths.reverse();
                for path in sorted_paths {
                    let Some((&child_idx, parent_path)) = path.split_last() else {
                        let mut diag = Diagnostic::new(
                            ErrorCode::FxE201,
                            Severity::Error,
                            "Cannot remove document root element",
                            vec![mod_id.to_owned()],
                            "Op 'remove' cannot delete the document's root element.",
                            "Target a child element or attribute below the root.",
                        );
                        if let Some(l) = loc {
                            diag = diag.with_location(l);
                        }
                        diagnostics.push(diag);
                        return;
                    };
                    if let Some(parent) = get_node_by_indices_mut(&mut doc.root, parent_path) {
                        if child_idx < parent.children.len() {
                            parent.children.remove(child_idx);
                        }
                    }
                }
            }
            tracker.record_remove(mod_id, op.path.clone());
            provenance.push_step(
                &canon,
                ProvenanceStep {
                    mod_id: mod_id.to_owned(),
                    op: PatchOpKind::Remove,
                    path: canon.clone(),
                    transform: "remove".to_owned(),
                    before: None,
                    after: None,
                    comment: op.comment.clone(),
                },
            );
        }
    }
}

fn emit_missing_match_diag(
    mod_id: &str,
    op: &PatchOperation,
    target_vpath: &str,
    loc: Option<&str>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let severity = match op.on_missing {
        OnMissing::Error => Severity::Error,
        OnMissing::Warn => Severity::Warning,
        OnMissing::Skip => return,
    };
    let mut diag = Diagnostic::new(
        ErrorCode::FxE214,
        severity,
        format!("Selector '{}' matched zero targets in '{target_vpath}'", op.path),
        vec![mod_id.to_owned()],
        format!(
            "Operation '{}' expected {} match(es) on '{}', but found 0 in '{target_vpath}'.",
            op.op, op.expect_matches, op.path
        ),
        "Verify the element tags and @attribute predicates against the current game data, or set on_missing=\"warn\"|\"skip\".",
    );
    if let Some(l) = loc {
        diag = diag.with_location(l);
    }
    diagnostics.push(diag);
}

fn make_e215(
    mod_id: &str,
    op: &PatchOperation,
    actual: usize,
    target_vpath: &str,
    loc: Option<&str>,
) -> Diagnostic {
    let mut diag = Diagnostic::new(
        ErrorCode::FxE215,
        Severity::Error,
        format!(
            "Selector '{}' unexpectedly matched {actual} targets in '{target_vpath}'",
            op.path
        ),
        vec![mod_id.to_owned()],
        format!(
            "Operation '{}' expected {} match(es) with allow_multi_match={}, but matched {actual}.",
            op.op, op.expect_matches, op.allow_multi_match
        ),
        "Narrow the keyed selector with additional @attr='val' predicates, or set \"allow_multi_match\": true if bulk mutation is intended.",
    );
    if let Some(l) = loc {
        diag = diag.with_location(l);
    }
    diag
}

fn make_e202(mod_id: &str, op: &PatchOperation, reason: &str, loc: Option<&str>) -> Diagnostic {
    let mut diag = Diagnostic::new(
        ErrorCode::FxE202,
        Severity::Error,
        format!("Typed coercion error in '{}' on '{}'", op.op, op.path),
        vec![mod_id.to_owned()],
        reason.to_owned(),
        "Provide a value compatible with the target ForzaTech binary field type (i32, f32, bool, vec3, string, or hash).",
    );
    if let Some(l) = loc {
        diag = diag.with_location(l);
    }
    diag
}

fn make_e209(
    first_mod: &str,
    second_mod: &str,
    target: &str,
    detail: &str,
    loc: Option<&str>,
) -> Diagnostic {
    let mut diag = Diagnostic::new(
        ErrorCode::FxE209,
        Severity::Error,
        format!("Exclusive patch ownership collision on '{target}' between '{first_mod}' and '{second_mod}'"),
        vec![first_mod.to_owned(), second_mod.to_owned()],
        format!("Exclusive ownership conflict on '{target}': {detail}."),
        format!(
            "Disable one of '{first_mod}' or '{second_mod}', or remove exclusive=true if merging is safe."
        ),
    );
    if let Some(l) = loc {
        diag = diag.with_location(l);
    }
    diag
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct BuildVersionParts {
    numeric: [u64; 4],
}

fn parse_build_version_parts(raw: &str) -> Result<BuildVersionParts, String> {
    let len = raw.chars().count();
    if len == 0 || len > 64 {
        return Err(format!("build version '{raw}' must be 1..=64 chars"));
    }
    let core = raw.split('-').next().unwrap_or(raw);
    let segs: Vec<&str> = core.split('.').collect();
    if segs.is_empty() || segs.len() > 4 {
        return Err(format!(
            "build version '{raw}' must have between 1 and 4 numeric segments"
        ));
    }
    let mut numeric = [0u64; 4];
    for (idx, seg) in segs.iter().enumerate() {
        if !is_canonical_uint(seg) {
            return Err(format!(
                "build version '{raw}' segment '{seg}' must be an integer without leading zeros"
            ));
        }
        numeric[idx] = seg
            .parse::<u64>()
            .map_err(|e| format!("build version segment '{seg}' overflow: {e}"))?;
    }
    Ok(BuildVersionParts { numeric })
}
