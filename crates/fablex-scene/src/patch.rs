//! Keyed-path declarative patch engine, conditional `when` guards, conflict matrix
//! (`FX-E201`–`FX-E216`), and [`ProvenanceTrace`] history (`fablex inspect --trace`).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;

use fablex_bridge_api::value_pipeline::{
    resolve as resolve_phased_value, FixedTrace, Op as ValueOp, Phase as ValuePhase,
    PhasedContribution, ValueDomain,
};
use fablex_bridge_api::VPath;
use serde::{Deserialize, Serialize};

use crate::data_doc::{
    attr_map_from_patch_json, coerce_json_value, data_node_from_patch_json,
    is_numeric_or_vec3_json, is_scalar_or_vec3_json, parse_numeric_operand, DataDocument, DataNode,
    NumericOperand, TypedValue, ValueType,
};
use crate::diagnostics::{Diagnostic, ErrorCode, Severity};
use crate::manifest::is_canonical_uint;
use crate::selector::{get_node_by_indices, get_node_by_indices_mut, KeyedPath};
use fablex_sdk::validate_mod_id;

/// Locked patch file schema version (`1`).
pub const PATCH_SCHEMA_VERSION: u32 = 1;

/// All 12 composable patch algebra operations defined in `schemas/patch.schema.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatchOpKind {
    /// Overwrites an attribute (strong override; load order breaks ties).
    Set,
    /// Weak override: replaces the base attribute only when no strong override sets the cell
    /// (requires `patch.set_if_default` in `manifest.json` `required_capabilities`).
    SetIfDefault,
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
            Self::SetIfDefault => "set_if_default",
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

/// Mod configuration condition inside [`WhenGuard`] (`when.config`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigGuard {
    /// Dotted key path in the mod's merged TOML config (e.g. `"general.enabled"`).
    pub key: String,
    /// Optional expected scalar or `vec3` value (`==`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equals: Option<serde_json::Value>,
    /// Optional disallowed scalar or `vec3` value (`!=`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_equals: Option<serde_json::Value>,
}

/// Returns `true` when `key` is a valid dotted TOML config path (`^[A-Za-z0-9_-]+(?:\.[A-Za-z0-9_-]+)*$`).
#[must_use]
pub fn is_valid_config_key(key: &str) -> bool {
    if key.is_empty() || key.len() > 256 {
        return false;
    }
    key.split('.').all(|seg| {
        !seg.is_empty()
            && seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    })
}

/// Resolves a dotted key path inside a JSON representation of a mod's merged TOML config.
#[must_use]
pub fn lookup_config_json<'a>(
    config: &'a serde_json::Value,
    key: &str,
) -> Option<&'a serde_json::Value> {
    let mut cur = config;
    for seg in key.split('.') {
        cur = cur.as_object()?.get(seg)?;
    }
    Some(cur)
}

fn json_scalar_eq(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    if a == b {
        return true;
    }
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => (x - y).abs() <= 1e-9,
        _ => match (a.as_array(), b.as_array()) {
            (Some(xs), Some(ys)) if xs.len() == ys.len() => {
                xs.iter().zip(ys.iter()).all(|(x, y)| json_scalar_eq(x, y))
            }
            _ => false,
        },
    }
}

fn json_is_truthy(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::Null => false,
        serde_json::Value::Bool(b) => *b,
        serde_json::Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        serde_json::Value::String(s) => !s.is_empty(),
        serde_json::Value::Array(a) => !a.is_empty(),
        serde_json::Value::Object(o) => !o.is_empty(),
    }
}

impl ConfigGuard {
    /// Validates `when.config` key syntax and value shapes.
    pub fn validate(&self) -> Result<(), String> {
        if !is_valid_config_key(&self.key) {
            return Err(format!(
                "when.config.key '{}' must be a non-empty dotted config path",
                self.key
            ));
        }
        if let Some(ref eq) = self.equals {
            if !is_scalar_or_vec3_json(eq) {
                return Err("when.config.equals must be a scalar or vec3".to_owned());
            }
        }
        if let Some(ref neq) = self.not_equals {
            if !is_scalar_or_vec3_json(neq) {
                return Err("when.config.not_equals must be a scalar or vec3".to_owned());
            }
        }
        Ok(())
    }

    /// Evaluates this config guard against a mod's merged TOML config JSON.
    #[must_use]
    pub fn evaluate(&self, config: Option<&serde_json::Value>) -> bool {
        let actual = config.and_then(|c| lookup_config_json(c, &self.key));
        if self.equals.is_none() && self.not_equals.is_none() {
            return actual.is_some_and(json_is_truthy);
        }
        if let Some(ref expected) = self.equals {
            if !actual.is_some_and(|v| json_scalar_eq(v, expected)) {
                return false;
            }
        }
        if let Some(ref disallowed) = self.not_equals {
            if actual.is_some_and(|v| json_scalar_eq(v, disallowed)) {
                return false;
            }
        }
        true
    }
}

/// Result of partially evaluating `when.config` clauses against a mod's merged config.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ConfigFold {
    AlwaysTrue,
    AlwaysFalse,
    Residual(Box<WhenGuard>),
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
    /// True when the mod's merged TOML config setting satisfies `key`/`equals`/`not_equals`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<ConfigGuard>,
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
            + usize::from(self.config.is_some())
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
        if let Some(ref cfg) = self.config {
            cfg.validate()?;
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

    pub(crate) fn fold_config(&self, config: Option<&serde_json::Value>) -> ConfigFold {
        if let Some(ref cfg) = self.config {
            if !cfg.evaluate(config) {
                return ConfigFold::AlwaysFalse;
            }
        }
        let mut residual = self.clone();
        residual.config = None;

        if let Some(ref children) = self.all {
            let mut kept = Vec::new();
            for child in children {
                match child.fold_config(config) {
                    ConfigFold::AlwaysFalse => return ConfigFold::AlwaysFalse,
                    ConfigFold::AlwaysTrue => {}
                    ConfigFold::Residual(r) => kept.push(*r),
                }
            }
            residual.all = (!kept.is_empty()).then_some(kept);
        }

        if let Some(ref children) = self.any {
            let mut kept = Vec::new();
            let mut satisfied = false;
            for child in children {
                match child.fold_config(config) {
                    ConfigFold::AlwaysTrue => {
                        satisfied = true;
                        break;
                    }
                    ConfigFold::AlwaysFalse => {}
                    ConfigFold::Residual(r) => kept.push(*r),
                }
            }
            if satisfied {
                residual.any = None;
            } else if kept.is_empty() {
                return ConfigFold::AlwaysFalse;
            } else {
                residual.any = Some(kept);
            }
        }

        if let Some(ref inner) = self.not {
            match inner.fold_config(config) {
                ConfigFold::AlwaysTrue => return ConfigFold::AlwaysFalse,
                ConfigFold::AlwaysFalse => residual.not = None,
                ConfigFold::Residual(r) => residual.not = Some(r),
            }
        }

        let has_remaining = residual.mod_loaded.is_some()
            || residual.mod_not_loaded.is_some()
            || residual.build_gte.is_some()
            || residual.attr_equals.is_some()
            || residual.all.is_some()
            || residual.any.is_some()
            || residual.not.is_some();

        if has_remaining {
            ConfigFold::Residual(Box::new(residual))
        } else {
            ConfigFold::AlwaysTrue
        }
    }

    pub(crate) fn eval_symbolic(
        &self,
        loaded_mods: &BTreeSet<String>,
        game_build: Option<&str>,
    ) -> GuardTruth {
        self.eval_internal(loaded_mods, game_build, None)
    }

    pub(crate) fn eval_with_attr_checker(
        &self,
        loaded_mods: &BTreeSet<String>,
        game_build: Option<&str>,
        attr_matches: &dyn Fn(&AttrEqualsGuard) -> bool,
    ) -> bool {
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
            acc = acc.and(GuardTruth::from_bool(attr_matches(eq)));
        }
        if self.config.is_some() {
            acc = acc.and(GuardTruth::Unknown);
        }
        if let Some(ref all) = self.all {
            let mut sub = GuardTruth::True;
            for g in all {
                sub = sub.and(GuardTruth::from_bool(g.eval_with_attr_checker(
                    loaded_mods,
                    game_build,
                    attr_matches,
                )));
            }
            acc = acc.and(sub);
        }
        if let Some(ref any) = self.any {
            let mut sub = GuardTruth::False;
            for g in any {
                sub = sub.or(GuardTruth::from_bool(g.eval_with_attr_checker(
                    loaded_mods,
                    game_build,
                    attr_matches,
                )));
            }
            acc = acc.and(sub);
        }
        if let Some(ref neg) = self.not {
            let inner = neg.eval_with_attr_checker(loaded_mods, game_build, attr_matches);
            acc = acc.and(GuardTruth::from_bool(!inner));
        }
        acc.may_execute()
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
        if self.config.is_some() {
            acc = acc.and(GuardTruth::Unknown);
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
pub(crate) enum GuardTruth {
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

    pub(crate) const fn may_execute(self) -> bool {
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
    /// Operation payload (shape depends on `op`). When `value_from_config` is also set, acts as
    /// the static fallback default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<serde_json::Value>,
    /// Optional dotted key in this mod's merged TOML config overriding `value` for `set`,
    /// `set_if_default`, `add`, or `multiply`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_from_config: Option<String>,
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
        if let Some(ref key) = self.value_from_config {
            if !is_valid_config_key(key) {
                return Err((
                    ErrorCode::FxE201,
                    format!("value_from_config '{key}' must be a valid dotted config key"),
                ));
            }
            if !matches!(
                self.op,
                PatchOpKind::Set
                    | PatchOpKind::SetIfDefault
                    | PatchOpKind::Add
                    | PatchOpKind::Multiply
            ) {
                return Err((
                    ErrorCode::FxE201,
                    format!(
                        "op '{}' does not support 'value_from_config' (only set, set_if_default, add, multiply)",
                        self.op
                    ),
                ));
            }
        }

        match self.op {
            PatchOpKind::Set | PatchOpKind::SetIfDefault => {
                if self.min.is_some() || self.max.is_some() {
                    return Err((
                        ErrorCode::FxE201,
                        format!("op '{}' must not specify 'min' or 'max'", self.op),
                    ));
                }
                let Some(ref val) = self.value else {
                    return Err((
                        ErrorCode::FxE201,
                        format!("op '{}' requires a scalar or vec3 'value'", self.op),
                    ));
                };
                if !is_scalar_or_vec3_json(val) {
                    return Err((
                        ErrorCode::FxE201,
                        format!(
                            "op '{}' value must be a scalar or 3-element numeric array",
                            self.op
                        ),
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
    /// Optional JSON Schema URI for editor IntelliSense.
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema_uri: Option<String>,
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

/// Loads a mod's merged `config.defaults.toml` + `<mods_dir>/_config/<mod_id>.toml` as JSON
/// for Tier-1 config-driven patch evaluation (`when.config`, `value_from_config`).
#[must_use]
pub fn load_mod_config_json(
    mods_dir: &Path,
    mod_dir: &Path,
    mod_id: &str,
) -> Option<serde_json::Value> {
    if !mod_dir.join("config.defaults.toml").is_file() {
        return None;
    }
    fablex_sdk::load_mod_config::<serde_json::Value>(mod_dir, &mods_dir.join("_config"), mod_id)
        .ok()
}

impl PatchDocument {
    /// Evaluates `when.config` guards and resolves `value_from_config` bindings against `config`
    /// (the mod's merged TOML config).
    ///
    /// Returns `(Some(bound_doc), warnings)` when at least one operation remains enabled, or
    /// `(None, warnings)` when all operations were gated off by `when.config`. Invalid override
    /// types in the user's config fall back to the static `value` and report `FX-E202` errors.
    #[must_use]
    pub fn bind_config(
        &self,
        config: Option<&serde_json::Value>,
    ) -> (Option<Self>, Vec<(ErrorCode, String)>) {
        let mut errors = Vec::new();
        let mut out_ops = Vec::with_capacity(self.operations.len());
        for op in &self.operations {
            let mut op = op.clone();
            if let Some(ref guard) = op.when {
                match guard.fold_config(config) {
                    ConfigFold::AlwaysFalse => continue,
                    ConfigFold::AlwaysTrue => op.when = None,
                    ConfigFold::Residual(r) => op.when = Some(*r),
                }
            }
            if let Some(ref cfg_key) = op.value_from_config {
                if let Some(cfg_val) = config.and_then(|c| lookup_config_json(c, cfg_key)) {
                    let mut candidate = op.clone();
                    candidate.value = Some(cfg_val.clone());
                    match candidate.validate() {
                        Ok(()) => {
                            op.value = Some(cfg_val.clone());
                            let tag = format!("[config:{cfg_key}={cfg_val}]");
                            op.comment = Some(match op.comment {
                                Some(ref prev) if !prev.is_empty() => format!("{prev} {tag}"),
                                _ => tag,
                            });
                        }
                        Err((code, msg)) => {
                            errors.push((
                                code,
                                format!("config key '{cfg_key}' for op '{}': {msg}", op.op),
                            ));
                        }
                    }
                }
            }
            out_ops.push(op);
        }
        if out_ops.is_empty() {
            return (None, errors);
        }
        let mut doc = self.clone();
        doc.operations = out_ops;
        (Some(doc), errors)
    }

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
            let err_str = err.to_string();
            let newer_hint = err_str.contains("unknown variant") || err_str.contains("unknown field");
            let why = if newer_hint {
                format!(
                    "Patch JSON uses an unknown operation or field ({err_str}); this patch file may have been made for a newer version of FableExt."
                )
            } else {
                format!("Patch JSON violated schemas/patch.schema.json: {err_str}")
            };
            let fix = if newer_hint {
                "Update FableExt if this mod targets a newer version, or fix the operation/field name to match schemas/patch.schema.json."
            } else if !err_str.contains("selector") {
                "Correct that field in the .patch.json file to match patch.schema.json."
            } else {
                "Use attribute-keyed selectors ([@id='...']) instead of positional [N] indices and match patch.schema.json."
            };
            let mut diag = Diagnostic::new(
                ErrorCode::FxE201,
                Severity::Error,
                "Patch document failed schema validation",
                vec![mod_id.to_owned()],
                why,
                fix,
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

    /// Returns the set of `patch.*` capability names required by operations in this document
    /// (for example `"patch.set_if_default"` when `set_if_default` is used).
    #[must_use]
    pub fn required_patch_capabilities(&self) -> BTreeSet<&'static str> {
        let mut caps = BTreeSet::new();
        for op in &self.operations {
            if op.op == PatchOpKind::SetIfDefault {
                caps.insert("patch.set_if_default");
            }
        }
        caps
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

    pub(crate) fn record_base(&mut self, key: &str, val: Option<&TypedValue>) {
        if !self.base_values.contains_key(key) {
            if let Some(v) = val {
                self.base_values.insert(key.to_owned(), v.display_compact());
            }
        }
    }

    pub(crate) fn push_step(&mut self, key: &str, step: ProvenanceStep) {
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
    op_exclusive_claims: Vec<(usize, String, KeyedPath)>,
    op_touches: Vec<(usize, String, KeyedPath)>,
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
        load_index: usize,
        mod_id: &str,
        op: &PatchOperation,
        loc: Option<&str>,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> bool {
        // 1. Check against prior exclusive op claims by another mod.
        for (_, owner, claim_path) in &self.op_exclusive_claims {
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

        // 2. If this op is exclusive, check against earlier-or-equal load-order touches by another mod.
        if op.exclusive {
            for (earlier_idx, earlier, prev_path) in &self.op_touches {
                if *earlier_idx <= load_index && earlier != mod_id && op.path.overlaps(prev_path) {
                    diagnostics.push(make_e209(
                        earlier,
                        mod_id,
                        op.path.as_str(),
                        &format!("exclusive=true claimed after '{earlier}' touched '{prev_path}'"),
                        loc,
                    ));
                    self.op_exclusive_claims
                        .push((load_index, mod_id.to_owned(), op.path.clone()));
                    return false;
                }
            }
            self.op_exclusive_claims
                .push((load_index, mod_id.to_owned(), op.path.clone()));
        }

        self.op_touches
            .push((load_index, mod_id.to_owned(), op.path.clone()));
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
///
/// Applies patches in two passes (§5.2):
/// 1. **Pass 1 (Structural):** `append`, `prepend`, `insert_before`, `insert_after`,
///    element `remove`, and creating `upsert` run in load order.
/// 2. **Pass 2 (Attributes):** every selector and `when` guard runs against the Pass 1
///    document snapshot with untouched attribute values, and each `(node, attribute)` cell
///    is resolved by the phased value law (`BaseOverride -> Additive -> Multiplicative ->
///    Clamp`, via [`fablex_bridge_api::value_pipeline::resolve`]).
#[derive(Debug, Default, Clone, Copy)]
pub struct PatchEngine;

impl PatchEngine {
    /// Compiles a target-agnostic [`crate::patch_plan::PatchPlan`] (`fablex.patch-plan/1`)
    /// containing only selectors and mod-authored operands (zero game data), ready to cache
    /// on disk or apply to any [`crate::patch_plan::PatchTarget`] (`.bxml`, `.str`, `.slt`).
    #[must_use]
    pub fn plan(
        target_vpath: &VPath,
        patches: &[ModPatch],
        loaded_mods: &BTreeSet<String>,
        game_build: Option<&str>,
    ) -> (crate::patch_plan::PatchPlan, Vec<Diagnostic>) {
        crate::patch_plan::build_patch_plan(target_vpath, patches, loaded_mods, game_build)
    }

    /// Applies ordered `patches` onto a concrete `base_doc` in two passes (structural then
    /// phase-ordered attribute resolution), tracking conflicts (`FX-E202`, `FX-E205`,
    /// `FX-E209`, `FX-E214`, `FX-E215`, `FX-E216`) and building phase-ordered
    /// [`ProvenanceTrace`]s.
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

        // Validate documents and check file-level exclusivity once in load order.
        let mut accepted: Vec<(usize, &ModPatch)> = Vec::new();
        for (p_idx, patch) in patches.iter().enumerate() {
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
            accepted.push((p_idx, patch));
        }

        // ---------------------------------------------------------------------
        // Pass 1: Structural operations in load order.
        // ---------------------------------------------------------------------
        let mut handled_in_pass1: BTreeSet<(usize, usize)> = BTreeSet::new();
        let mut existing_upserts: BTreeSet<(usize, usize)> = BTreeSet::new();

        for &(p_idx, patch) in &accepted {
            let loc = patch.source_location.as_deref();
            for (op_idx, op) in patch.document.operations.iter().enumerate() {
                let is_structural = match op.op {
                    PatchOpKind::Append
                    | PatchOpKind::Prepend
                    | PatchOpKind::InsertBefore
                    | PatchOpKind::InsertAfter
                    | PatchOpKind::Upsert => true,
                    PatchOpKind::Remove => op.path.target_attr().is_none(),
                    PatchOpKind::Set
                    | PatchOpKind::SetIfDefault
                    | PatchOpKind::Add
                    | PatchOpKind::Multiply
                    | PatchOpKind::Clamp
                    | PatchOpKind::MergeAttrs => false,
                };
                if !is_structural {
                    continue;
                }

                if let Some(ref guard) = op.when {
                    if !guard
                        .eval_against_doc(loaded_mods, game_build, &doc)
                        .may_execute()
                    {
                        handled_in_pass1.insert((p_idx, op_idx));
                        continue;
                    }
                }

                if !tracker.check_removed_subtree(&patch.mod_id, op, loc, &mut diagnostics) {
                    handled_in_pass1.insert((p_idx, op_idx));
                    continue;
                }

                if !tracker.check_and_record_op_ownership(
                    p_idx,
                    &patch.mod_id,
                    op,
                    loc,
                    &mut diagnostics,
                ) {
                    handled_in_pass1.insert((p_idx, op_idx));
                    continue;
                }

                if op.op == PatchOpKind::Upsert {
                    let existing_matches = op.path.resolve_node_paths(&doc);
                    if existing_matches.is_empty() {
                        apply_creating_upsert_pass1(
                            &mut doc,
                            &patch.mod_id,
                            op,
                            loc,
                            &tracker,
                            &mut provenance,
                            &mut diagnostics,
                        );
                        handled_in_pass1.insert((p_idx, op_idx));
                    } else {
                        let match_count = existing_matches.len();
                        if !check_match_bounds(
                            match_count,
                            &patch.mod_id,
                            op,
                            tracker.target_vpath.as_str(),
                            loc,
                            &mut diagnostics,
                        ) {
                            handled_in_pass1.insert((p_idx, op_idx));
                            continue;
                        }
                        let new_node =
                            data_node_from_patch_json(op.value.as_ref().expect("validated"))
                                .expect("validated");
                        for path in &existing_matches {
                            if let Some(node) = get_node_by_indices_mut(&mut doc.root, path) {
                                node.tag = new_node.tag.clone();
                                if !new_node.children.is_empty() {
                                    node.children = new_node.children.clone();
                                }
                            }
                        }
                        if new_node.attributes.is_empty() {
                            let canon = op.path.canonical_key();
                            provenance.push_step(
                                canon,
                                ProvenanceStep {
                                    mod_id: patch.mod_id.clone(),
                                    op: PatchOpKind::Upsert,
                                    path: canon.to_owned(),
                                    transform: format!("upsert-update <{}>", new_node.tag),
                                    before: None,
                                    after: None,
                                    comment: op.comment.clone(),
                                },
                            );
                            handled_in_pass1.insert((p_idx, op_idx));
                        } else {
                            // Attributes of an existing-node upsert resolve as merge_attrs in Pass 2 (Rule 8).
                            existing_upserts.insert((p_idx, op_idx));
                        }
                    }
                    continue;
                }

                apply_structural_op_pass1(
                    &mut doc,
                    &patch.mod_id,
                    op,
                    loc,
                    &mut tracker,
                    &mut provenance,
                    &mut diagnostics,
                );
                handled_in_pass1.insert((p_idx, op_idx));
            }
        }

        // ---------------------------------------------------------------------
        // Pass 2: Attribute operations evaluated against frozen Pass 1 snapshot.
        // ---------------------------------------------------------------------
        let snapshot = doc.clone();

        struct StagedAttrOp<'a> {
            mod_id: &'a str,
            load_index: u32,
            op_seq: u32,
            op: &'a PatchOperation,
            loc: Option<&'a str>,
            matched_nodes: Vec<Vec<usize>>,
        }

        let mut staged: Vec<StagedAttrOp<'_>> = Vec::new();
        let mut override_target_cells: BTreeSet<(Vec<usize>, String)> = BTreeSet::new();
        let mut op_seq: u32 = 0;

        for &(p_idx, patch) in &accepted {
            let loc = patch.source_location.as_deref();
            for (op_idx, op) in patch.document.operations.iter().enumerate() {
                if handled_in_pass1.contains(&(p_idx, op_idx)) {
                    continue;
                }
                let from_existing_upsert = existing_upserts.contains(&(p_idx, op_idx));

                if !from_existing_upsert {
                    if let Some(ref guard) = op.when {
                        if !guard
                            .eval_against_doc(loaded_mods, game_build, &snapshot)
                            .may_execute()
                        {
                            continue;
                        }
                    }

                    // Check against ALL Pass 1 node removals -> FX-E216 in either load order (Rule 5).
                    if !tracker.check_removed_subtree(&patch.mod_id, op, loc, &mut diagnostics) {
                        continue;
                    }

                    if !tracker.check_and_record_op_ownership(
                        p_idx,
                        &patch.mod_id,
                        op,
                        loc,
                        &mut diagnostics,
                    ) {
                        continue;
                    }
                }

                let matched_nodes = op.path.resolve_node_paths(&snapshot);

                // Record which (node, attr) cells will receive an override in Pass 2 so
                // arithmetic/remove ops on newly introduced attributes still find them.
                match op.op {
                    PatchOpKind::Set | PatchOpKind::SetIfDefault => {
                        if let Some(attr) = op.path.target_attr() {
                            for np in &matched_nodes {
                                override_target_cells.insert((np.clone(), attr.to_owned()));
                            }
                        }
                    }
                    PatchOpKind::MergeAttrs => {
                        if let Some(ref raw) = op.value {
                            if let Ok(map) = attr_map_from_patch_json(raw) {
                                for np in &matched_nodes {
                                    for k in map.keys() {
                                        override_target_cells.insert((np.clone(), k.clone()));
                                    }
                                }
                            }
                        }
                    }
                    PatchOpKind::Upsert => {
                        if let Some(ref raw) = op.value {
                            if let Ok(node) = data_node_from_patch_json(raw) {
                                for np in &matched_nodes {
                                    for k in node.attributes.keys() {
                                        override_target_cells.insert((np.clone(), k.clone()));
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }

                op_seq = op_seq.saturating_add(1);
                staged.push(StagedAttrOp {
                    mod_id: &patch.mod_id,
                    load_index: p_idx as u32,
                    op_seq,
                    op,
                    loc,
                    matched_nodes,
                });
            }
        }

        // Gather cell contributions after checking match bounds on the Pass 1 snapshot.
        let mut cells: BTreeMap<(Vec<usize>, String), CellBucket<'_>> = BTreeMap::new();

        for item in staged {
            let op = item.op;
            let effective_matches: Vec<Vec<usize>> = if let Some(attr_name) = op.path.target_attr()
            {
                if matches!(
                    op.op,
                    PatchOpKind::Add
                        | PatchOpKind::Multiply
                        | PatchOpKind::Clamp
                        | PatchOpKind::Remove
                ) {
                    item.matched_nodes
                        .into_iter()
                        .filter(|p| {
                            get_node_by_indices(&snapshot.root, p)
                                .is_some_and(|n| n.attributes.contains_key(attr_name))
                                || override_target_cells
                                    .contains(&(p.clone(), attr_name.to_owned()))
                        })
                        .collect()
                } else {
                    item.matched_nodes
                }
            } else {
                item.matched_nodes
            };

            if !check_match_bounds(
                effective_matches.len(),
                item.mod_id,
                op,
                tracker.target_vpath.as_str(),
                item.loc,
                &mut diagnostics,
            ) {
                continue;
            }

            let canon = op.path.canonical_key().to_owned();
            match op.op {
                PatchOpKind::Set | PatchOpKind::SetIfDefault => {
                    let attr = op.path.target_attr().expect("validated");
                    let raw = op.value.as_ref().expect("validated").clone();
                    let weak = op.op == PatchOpKind::SetIfDefault;
                    for np in effective_matches {
                        let bucket = cells
                            .entry((np, attr.to_owned()))
                            .or_insert_with(|| CellBucket::new(&canon, op.path.as_str()));
                        bucket.contribs.push(CellContrib {
                            mod_id: item.mod_id,
                            load_index: item.load_index,
                            op_seq: item.op_seq,
                            op_kind: op.op,
                            op_ref: op,
                            loc: item.loc,
                            value_type: op.value_type,
                            comment: op.comment.as_deref(),
                            payload: CellPayload::Override {
                                raw: raw.clone(),
                                weak,
                            },
                        });
                    }
                }
                PatchOpKind::MergeAttrs => {
                    let map = attr_map_from_patch_json(op.value.as_ref().expect("validated"))
                        .expect("validated");
                    for np in effective_matches {
                        for (k, raw_v) in &map {
                            let attr_key = format!("{canon}/@{k}");
                            let bucket = cells
                                .entry((np.clone(), k.clone()))
                                .or_insert_with(|| CellBucket::new(&attr_key, &attr_key));
                            bucket.contribs.push(CellContrib {
                                mod_id: item.mod_id,
                                load_index: item.load_index,
                                op_seq: item.op_seq,
                                op_kind: PatchOpKind::MergeAttrs,
                                op_ref: op,
                                loc: item.loc,
                                value_type: None,
                                comment: op.comment.as_deref(),
                                payload: CellPayload::Override {
                                    raw: raw_v.clone(),
                                    weak: false,
                                },
                            });
                        }
                    }
                }
                PatchOpKind::Upsert => {
                    let node = data_node_from_patch_json(op.value.as_ref().expect("validated"))
                        .expect("validated");
                    for np in effective_matches {
                        for (k, typed_v) in &node.attributes {
                            let attr_key = format!("{canon}/@{k}");
                            let bucket = cells
                                .entry((np.clone(), k.clone()))
                                .or_insert_with(|| CellBucket::new(&attr_key, &attr_key));
                            bucket.contribs.push(CellContrib {
                                mod_id: item.mod_id,
                                load_index: item.load_index,
                                op_seq: item.op_seq,
                                op_kind: PatchOpKind::Upsert,
                                op_ref: op,
                                loc: item.loc,
                                value_type: Some(typed_v.value_type()),
                                comment: op.comment.as_deref(),
                                payload: CellPayload::TypedOverride {
                                    value: typed_v.clone(),
                                    weak: false,
                                },
                            });
                        }
                    }
                }
                PatchOpKind::Remove => {
                    let attr = op.path.target_attr().expect("attribute remove in pass 2");
                    for np in effective_matches {
                        let bucket = cells
                            .entry((np, attr.to_owned()))
                            .or_insert_with(|| CellBucket::new(&canon, op.path.as_str()));
                        bucket.contribs.push(CellContrib {
                            mod_id: item.mod_id,
                            load_index: item.load_index,
                            op_seq: item.op_seq,
                            op_kind: PatchOpKind::Remove,
                            op_ref: op,
                            loc: item.loc,
                            value_type: None,
                            comment: op.comment.as_deref(),
                            payload: CellPayload::RemoveAttr,
                        });
                    }
                }
                PatchOpKind::Add => {
                    let attr = op.path.target_attr().expect("validated");
                    let raw = op.value.as_ref().expect("validated");
                    let operand = match parse_numeric_operand(raw) {
                        Ok(v) => v,
                        Err(e) => {
                            diagnostics.push(make_e202(item.mod_id, op, &e.to_string(), item.loc));
                            continue;
                        }
                    };
                    for np in effective_matches {
                        let bucket = cells
                            .entry((np, attr.to_owned()))
                            .or_insert_with(|| CellBucket::new(&canon, op.path.as_str()));
                        bucket.contribs.push(CellContrib {
                            mod_id: item.mod_id,
                            load_index: item.load_index,
                            op_seq: item.op_seq,
                            op_kind: PatchOpKind::Add,
                            op_ref: op,
                            loc: item.loc,
                            value_type: op.value_type,
                            comment: op.comment.as_deref(),
                            payload: CellPayload::Add(operand, raw.clone()),
                        });
                    }
                }
                PatchOpKind::Multiply => {
                    let attr = op.path.target_attr().expect("validated");
                    let raw = op.value.as_ref().expect("validated");
                    let operand = match parse_numeric_operand(raw) {
                        Ok(v) => v,
                        Err(e) => {
                            diagnostics.push(make_e202(item.mod_id, op, &e.to_string(), item.loc));
                            continue;
                        }
                    };
                    for np in effective_matches {
                        let bucket = cells
                            .entry((np, attr.to_owned()))
                            .or_insert_with(|| CellBucket::new(&canon, op.path.as_str()));
                        bucket.contribs.push(CellContrib {
                            mod_id: item.mod_id,
                            load_index: item.load_index,
                            op_seq: item.op_seq,
                            op_kind: PatchOpKind::Multiply,
                            op_ref: op,
                            loc: item.loc,
                            value_type: op.value_type,
                            comment: op.comment.as_deref(),
                            payload: CellPayload::Multiply(operand, raw.clone()),
                        });
                    }
                }
                PatchOpKind::Clamp => {
                    let attr = op.path.target_attr().expect("validated");
                    for np in effective_matches {
                        let bucket = cells
                            .entry((np, attr.to_owned()))
                            .or_insert_with(|| CellBucket::new(&canon, op.path.as_str()));
                        bucket.contribs.push(CellContrib {
                            mod_id: item.mod_id,
                            load_index: item.load_index,
                            op_seq: item.op_seq,
                            op_kind: PatchOpKind::Clamp,
                            op_ref: op,
                            loc: item.loc,
                            value_type: op.value_type,
                            comment: op.comment.as_deref(),
                            payload: CellPayload::Clamp {
                                min: op.min,
                                max: op.max,
                            },
                        });
                    }
                }
                PatchOpKind::Append
                | PatchOpKind::Prepend
                | PatchOpKind::InsertBefore
                | PatchOpKind::InsertAfter => unreachable!("handled in pass 1"),
            }
        }

        // Resolve every cell through the phased value law.
        for ((node_path, attr_name), bucket) in cells {
            let base_val = get_node_by_indices(&snapshot.root, &node_path)
                .and_then(|n| n.attributes.get(&attr_name).cloned());
            resolve_cell(
                &mut doc,
                &node_path,
                &attr_name,
                base_val,
                bucket,
                target_vpath.as_str(),
                &mut provenance,
                &mut diagnostics,
            );
        }

        PatchApplyResult {
            document: Some(doc),
            provenance,
            diagnostics,
        }
    }

    /// Simulates ordered `patches` symbolically when no base `.bxml` file is present on disk
    /// (used by `fablex check` to verify `FX-E201`, `FX-E202`, `FX-E205`, `FX-E209`, `FX-E216`,
    /// and record phase-ordered symbolic provenance).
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

        let mut accepted: Vec<&ModPatch> = Vec::new();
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
            accepted.push(patch);
        }

        // Pass 1: Structural operations.
        for (p_idx, patch) in accepted.iter().enumerate() {
            let loc = patch.source_location.as_deref();
            for op in &patch.document.operations {
                let is_structural = match op.op {
                    PatchOpKind::Append
                    | PatchOpKind::Prepend
                    | PatchOpKind::InsertBefore
                    | PatchOpKind::InsertAfter
                    | PatchOpKind::Upsert => true,
                    PatchOpKind::Remove => op.path.target_attr().is_none(),
                    PatchOpKind::Set
                    | PatchOpKind::SetIfDefault
                    | PatchOpKind::Add
                    | PatchOpKind::Multiply
                    | PatchOpKind::Clamp
                    | PatchOpKind::MergeAttrs => false,
                };
                if !is_structural {
                    continue;
                }
                if let Some(ref guard) = op.when {
                    if !guard.eval_symbolic(loaded_mods, game_build).may_execute() {
                        continue;
                    }
                }
                if !tracker.check_removed_subtree(&patch.mod_id, op, loc, &mut diagnostics) {
                    continue;
                }
                if !tracker.check_and_record_op_ownership(
                    p_idx,
                    &patch.mod_id,
                    op,
                    loc,
                    &mut diagnostics,
                ) {
                    continue;
                }

                let canon = op.path.canonical_key().to_owned();
                if op.op == PatchOpKind::Remove {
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
                } else if let Some(ref val) = op.value {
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
        }

        // Pass 2: Attribute operations (with phase-ordered symbolic provenance).
        let mut sym_steps: BTreeMap<String, Vec<(u8, usize, ProvenanceStep)>> = BTreeMap::new();
        let mut seq = 0usize;

        for (p_idx, patch) in accepted.iter().enumerate() {
            let loc = patch.source_location.as_deref();
            for op in &patch.document.operations {
                let is_attr = match op.op {
                    PatchOpKind::Set
                    | PatchOpKind::SetIfDefault
                    | PatchOpKind::Add
                    | PatchOpKind::Multiply
                    | PatchOpKind::Clamp
                    | PatchOpKind::MergeAttrs => true,
                    PatchOpKind::Remove => op.path.target_attr().is_some(),
                    PatchOpKind::Append
                    | PatchOpKind::Prepend
                    | PatchOpKind::InsertBefore
                    | PatchOpKind::InsertAfter
                    | PatchOpKind::Upsert => false,
                };
                if !is_attr {
                    continue;
                }
                if let Some(ref guard) = op.when {
                    if !guard.eval_symbolic(loaded_mods, game_build).may_execute() {
                        continue;
                    }
                }
                if !tracker.check_removed_subtree(&patch.mod_id, op, loc, &mut diagnostics) {
                    continue;
                }
                if !tracker.check_and_record_op_ownership(
                    p_idx,
                    &patch.mod_id,
                    op,
                    loc,
                    &mut diagnostics,
                ) {
                    continue;
                }

                let canon = op.path.canonical_key().to_owned();
                seq += 1;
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
                        sym_steps.entry(canon.clone()).or_default().push((
                            ValuePhase::BaseOverride as u8,
                            seq,
                            ProvenanceStep {
                                mod_id: patch.mod_id.clone(),
                                op: op.op,
                                path: canon,
                                transform: desc,
                                before: None,
                                after: op.value.as_ref().map(ToString::to_string),
                                comment: op.comment.clone(),
                            },
                        ));
                    }
                    PatchOpKind::SetIfDefault => {
                        let desc = op
                            .value
                            .as_ref()
                            .map(|v| format!("set_if_default {v}"))
                            .unwrap_or_else(|| "set_if_default".to_owned());
                        sym_steps.entry(canon.clone()).or_default().push((
                            ValuePhase::BaseOverride as u8,
                            seq,
                            ProvenanceStep {
                                mod_id: patch.mod_id.clone(),
                                op: op.op,
                                path: canon,
                                transform: desc,
                                before: None,
                                after: op.value.as_ref().map(ToString::to_string),
                                comment: op.comment.clone(),
                            },
                        ));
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
                                    sym_steps.entry(attr_key.clone()).or_default().push((
                                        ValuePhase::BaseOverride as u8,
                                        seq,
                                        ProvenanceStep {
                                            mod_id: patch.mod_id.clone(),
                                            op: PatchOpKind::MergeAttrs,
                                            path: attr_key,
                                            transform: format!("merge @{k}={v}"),
                                            before: None,
                                            after: Some(v.to_string()),
                                            comment: op.comment.clone(),
                                        },
                                    ));
                                }
                            }
                        }
                    }
                    PatchOpKind::Remove => {
                        tracker.record_set_or_merge_lww(
                            &patch.mod_id,
                            &canon,
                            op.path.as_str(),
                            loc,
                            &mut diagnostics,
                        );
                        sym_steps.entry(canon.clone()).or_default().push((
                            ValuePhase::BaseOverride as u8,
                            seq,
                            ProvenanceStep {
                                mod_id: patch.mod_id.clone(),
                                op: PatchOpKind::Remove,
                                path: canon,
                                transform: "remove".to_owned(),
                                before: None,
                                after: None,
                                comment: op.comment.clone(),
                            },
                        ));
                    }
                    PatchOpKind::Add | PatchOpKind::Multiply | PatchOpKind::Clamp => {
                        let (phase, transform) = match op.op {
                            PatchOpKind::Add => (
                                ValuePhase::Additive as u8,
                                format!(
                                    "+{}",
                                    op.value
                                        .as_ref()
                                        .map(ToString::to_string)
                                        .unwrap_or_default()
                                ),
                            ),
                            PatchOpKind::Multiply => (
                                ValuePhase::Multiplicative as u8,
                                format!(
                                    "*{}",
                                    op.value
                                        .as_ref()
                                        .map(ToString::to_string)
                                        .unwrap_or_default()
                                ),
                            ),
                            PatchOpKind::Clamp => (
                                ValuePhase::Clamp as u8,
                                format!("clamp({:?}..={:?})", op.min, op.max),
                            ),
                            _ => unreachable!(),
                        };
                        sym_steps.entry(canon.clone()).or_default().push((
                            phase,
                            seq,
                            ProvenanceStep {
                                mod_id: patch.mod_id.clone(),
                                op: op.op,
                                path: canon,
                                transform,
                                before: None,
                                after: None,
                                comment: op.comment.clone(),
                            },
                        ));
                    }
                    _ => {}
                }
            }
        }

        for (key, mut list) in sym_steps {
            list.sort_by_key(|(phase, s, _)| (*phase, *s));
            for (_, _, step) in list {
                provenance.push_step(&key, step);
            }
        }

        PatchApplyResult {
            document: None,
            provenance,
            diagnostics,
        }
    }
}

enum CellPayload {
    Override { raw: serde_json::Value, weak: bool },
    TypedOverride { value: TypedValue, weak: bool },
    RemoveAttr,
    Add(NumericOperand, serde_json::Value),
    Multiply(NumericOperand, serde_json::Value),
    Clamp { min: Option<f64>, max: Option<f64> },
}

struct CellContrib<'a> {
    mod_id: &'a str,
    load_index: u32,
    op_seq: u32,
    op_kind: PatchOpKind,
    op_ref: &'a PatchOperation,
    loc: Option<&'a str>,
    value_type: Option<ValueType>,
    comment: Option<&'a str>,
    payload: CellPayload,
}

struct CellBucket<'a> {
    canon_key: String,
    display_target: String,
    contribs: Vec<CellContrib<'a>>,
}

impl<'a> CellBucket<'a> {
    fn new(canon_key: &str, display_target: &str) -> Self {
        Self {
            canon_key: canon_key.to_owned(),
            display_target: display_target.to_owned(),
            contribs: Vec::new(),
        }
    }
}

enum CoercedOverride {
    Value(TypedValue),
    Absent,
}

struct ValidOverride<'a> {
    mod_id: &'a str,
    load_index: u32,
    op_seq: u32,
    weak: bool,
    op_kind: PatchOpKind,
    loc: Option<&'a str>,
    comment: Option<&'a str>,
    outcome: CoercedOverride,
}

impl ValidOverride<'_> {
    fn vec3_lanes(&self) -> Option<[f32; 3]> {
        match self.outcome {
            CoercedOverride::Value(TypedValue::Vec3(v)) => Some(v),
            _ => None,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_cell(
    doc: &mut DataDocument,
    node_path: &[usize],
    attr_name: &str,
    base_val: Option<TypedValue>,
    bucket: CellBucket<'_>,
    target_vpath: &str,
    provenance: &mut ProvenanceTrace,
    diagnostics: &mut Vec<Diagnostic>,
) {
    provenance.record_base(&bucket.canon_key, base_val.as_ref());
    let base_type = base_val.as_ref().map(TypedValue::value_type);

    let mut overrides: Vec<ValidOverride<'_>> = Vec::new();
    let mut modifiers: Vec<usize> = Vec::new();

    for (idx, c) in bucket.contribs.iter().enumerate() {
        match &c.payload {
            CellPayload::Override { raw, weak } => {
                match coerce_json_value(raw, c.value_type, base_type) {
                    Ok(tv) => overrides.push(ValidOverride {
                        mod_id: c.mod_id,
                        load_index: c.load_index,
                        op_seq: c.op_seq,
                        weak: *weak,
                        op_kind: c.op_kind,
                        loc: c.loc,
                        comment: c.comment,
                        outcome: CoercedOverride::Value(tv),
                    }),
                    Err(e) => {
                        diagnostics.push(make_e202(c.mod_id, c.op_ref, &e.to_string(), c.loc));
                    }
                }
            }
            CellPayload::TypedOverride { value, weak } => {
                overrides.push(ValidOverride {
                    mod_id: c.mod_id,
                    load_index: c.load_index,
                    op_seq: c.op_seq,
                    weak: *weak,
                    op_kind: c.op_kind,
                    loc: c.loc,
                    comment: c.comment,
                    outcome: CoercedOverride::Value(value.clone()),
                });
            }
            CellPayload::RemoveAttr => {
                overrides.push(ValidOverride {
                    mod_id: c.mod_id,
                    load_index: c.load_index,
                    op_seq: c.op_seq,
                    weak: false,
                    op_kind: c.op_kind,
                    loc: c.loc,
                    comment: c.comment,
                    outcome: CoercedOverride::Absent,
                });
            }
            CellPayload::Add(..) | CellPayload::Multiply(..) | CellPayload::Clamp { .. } => {
                modifiers.push(idx);
            }
        }
    }

    // Pick winning override: strong beats weak, then later (load_index, op_seq) wins.
    let winner_pos = overrides
        .iter()
        .enumerate()
        .max_by_key(|(_, o)| (!o.weak, o.load_index, o.op_seq))
        .map(|(i, _)| i);

    // Emit FX-E205 (Info) for distinct rival mods whose equal-strength override lost to winner.
    if let Some(w_idx) = winner_pos {
        let winner = &overrides[w_idx];
        let mut reported_rivals: BTreeSet<&str> = BTreeSet::new();
        for o in &overrides {
            if o.weak == winner.weak
                && o.mod_id != winner.mod_id
                && reported_rivals.insert(o.mod_id)
            {
                let mut diag = Diagnostic::new(
                    ErrorCode::FxE205,
                    Severity::Info,
                    format!(
                        "Last-Writer-Wins override on '{}': '{}' overrides '{}'",
                        bucket.display_target, winner.mod_id, o.mod_id
                    ),
                    vec![o.mod_id.to_owned(), winner.mod_id.to_owned()],
                    format!(
                        "Both '{}' and '{}' override '{}' in '{target_vpath}'; '{}' wins because it loads later.",
                        o.mod_id, winner.mod_id, bucket.display_target, winner.mod_id
                    ),
                    format!(
                        "No action required if '{}' should take precedence; otherwise adjust load-order priority or use composable add/multiply patches.",
                        winner.mod_id
                    ),
                );
                if let Some(l) = winner.loc {
                    diag = diag.with_location(l);
                }
                diagnostics.push(diag);
            }
        }
    }

    // Case 1: Winning override is `remove` -> attribute becomes absent; drop numeric ops cleanly.
    if let Some(w_idx) = winner_pos {
        let winner = &overrides[w_idx];
        if matches!(winner.outcome, CoercedOverride::Absent) {
            if let Some(node) = get_node_by_indices_mut(&mut doc.root, node_path) {
                node.attributes.remove(attr_name);
            }
            provenance.push_step(
                &bucket.canon_key,
                ProvenanceStep {
                    mod_id: winner.mod_id.to_owned(),
                    op: PatchOpKind::Remove,
                    path: bucket.canon_key.clone(),
                    transform: "remove".to_owned(),
                    before: base_val.as_ref().map(TypedValue::display_compact),
                    after: None,
                    comment: winner.comment.map(str::to_owned),
                },
            );
            for &m_idx in &modifiers {
                let mc = &bucket.contribs[m_idx];
                if mc.mod_id != winner.mod_id {
                    let mut diag = Diagnostic::new(
                        ErrorCode::FxE216,
                        Severity::Warning,
                        format!(
                            "Numeric op '{}' in '{}' dropped because '{}' removed '{}'",
                            mc.op_kind, mc.mod_id, winner.mod_id, bucket.display_target
                        ),
                        vec![winner.mod_id.to_owned(), mc.mod_id.to_owned()],
                        format!(
                            "Mod '{}' removed attribute '{}' in '{target_vpath}', so '{}' cannot apply '{}' (skipped without fabricating a base).",
                            winner.mod_id, bucket.display_target, mc.mod_id, mc.op_kind
                        ),
                        "Adjust load order, guard with `when`, or disable one of the conflicting mods.",
                    );
                    if let Some(l) = mc.loc {
                        diag = diag.with_location(l);
                    }
                    diagnostics.push(diag);
                }
            }
            return;
        }
    }

    // Determine effective starting value (winning override or base) and target type.
    let winning_tv: Option<&TypedValue> = winner_pos.and_then(|i| match &overrides[i].outcome {
        CoercedOverride::Value(v) => Some(v),
        CoercedOverride::Absent => None,
    });
    let Some(effective_start) = winning_tv.or(base_val.as_ref()) else {
        // Every override failed coercion and there was no base attribute.
        return;
    };

    let mut target_type = effective_start.value_type();
    if target_type == ValueType::I32
        && modifiers
            .iter()
            .any(|&i| bucket.contribs[i].value_type == Some(ValueType::F32))
    {
        target_type = ValueType::F32;
    }

    // Case 2: Non-numeric cell accepts only overrides; numeric ops emit FX-E202.
    if matches!(
        target_type,
        ValueType::Bool | ValueType::String | ValueType::Hash
    ) {
        if let Some(w_idx) = winner_pos {
            let winner = &overrides[w_idx];
            if let CoercedOverride::Value(ref tv) = winner.outcome {
                let after_str = tv.display_compact();
                if let Some(node) = get_node_by_indices_mut(&mut doc.root, node_path) {
                    node.attributes.insert(attr_name.to_owned(), tv.clone());
                }
                let transform = override_transform(winner.op_kind, attr_name, &after_str);
                provenance.push_step(
                    &bucket.canon_key,
                    ProvenanceStep {
                        mod_id: winner.mod_id.to_owned(),
                        op: winner.op_kind,
                        path: bucket.canon_key.clone(),
                        transform,
                        before: base_val.as_ref().map(TypedValue::display_compact),
                        after: Some(after_str),
                        comment: winner.comment.map(str::to_owned),
                    },
                );
            }
        }
        for &m_idx in &modifiers {
            let mc = &bucket.contribs[m_idx];
            diagnostics.push(make_e202(
                mc.mod_id,
                mc.op_ref,
                &format!(
                    "cannot apply numeric '{}' to non-numeric attribute of type {target_type}",
                    mc.op_kind
                ),
                mc.loc,
            ));
        }
        return;
    }

    // Case 3: Numeric cell (`I32`, `F32`, or `Vec3`) resolved via `value_pipeline::resolve`.
    let mut valid_modifiers: Vec<usize> = Vec::with_capacity(modifiers.len());
    for m_idx in modifiers {
        let mc = &bucket.contribs[m_idx];
        if let Some(h) = mc.value_type {
            let compat = h == target_type
                || (h == ValueType::F32 && target_type == ValueType::I32)
                || (h == ValueType::I32
                    && target_type == ValueType::F32
                    && base_type == Some(ValueType::I32));
            if !compat {
                diagnostics.push(make_e202(
                    mc.mod_id,
                    mc.op_ref,
                    &format!(
                        "field has type {target_type}, incompatible with explicit value_type {h}"
                    ),
                    mc.loc,
                ));
                continue;
            }
        }
        match &mc.payload {
            CellPayload::Add(NumericOperand::Vec3(_), _)
            | CellPayload::Multiply(NumericOperand::Vec3(_), _)
                if target_type != ValueType::Vec3 =>
            {
                diagnostics.push(make_e202(
                    mc.mod_id,
                    mc.op_ref,
                    &format!(
                        "cannot apply vec3 operand '{}' to scalar attribute of type {target_type}",
                        mc.op_kind
                    ),
                    mc.loc,
                ));
                continue;
            }
            CellPayload::Add(NumericOperand::Scalar(d), _)
                if target_type == ValueType::I32
                    && mc.value_type == Some(ValueType::I32)
                    && d.fract() != 0.0 =>
            {
                diagnostics.push(make_e202(
                    mc.mod_id,
                    mc.op_ref,
                    &format!("cannot add non-integral delta {d} to i32 attribute"),
                    mc.loc,
                ));
                continue;
            }
            _ => {}
        }
        valid_modifiers.push(m_idx);
    }

    if target_type == ValueType::Vec3 {
        resolve_vec3_cell(
            doc,
            node_path,
            attr_name,
            base_val.as_ref(),
            winner_pos.map(|i| &overrides[i]),
            &valid_modifiers,
            &bucket,
            provenance,
        );
        return;
    }

    // Scalar numeric cell (`I32` or `F32`).
    let domain = match target_type {
        ValueType::I32 => ValueDomain::integer(i32::MIN as i64, i32::MAX as i64),
        ValueType::F32 => ValueDomain::float(f64::from(f32::MIN), f64::from(f32::MAX)),
        _ => unreachable!(),
    };
    let base_num = match base_val.as_ref() {
        Some(TypedValue::I32(i)) => f64::from(*i),
        Some(TypedValue::F32(f)) => f64::from(*f),
        _ => 0.0,
    };

    struct StepMeta<'a> {
        mod_id: &'a str,
        op_kind: PatchOpKind,
        comment: Option<&'a str>,
        op_value: ValueOp,
        load_index: u32,
        raw_label: String,
    }

    let mut metas: Vec<StepMeta<'_>> = Vec::new();
    for o in &overrides {
        if let CoercedOverride::Value(ref tv) = o.outcome {
            let num = match tv {
                TypedValue::I32(i) => f64::from(*i),
                TypedValue::F32(f) => f64::from(*f),
                _ => continue,
            };
            metas.push(StepMeta {
                mod_id: o.mod_id,
                op_kind: o.op_kind,
                comment: o.comment,
                op_value: ValueOp::Override {
                    value: num,
                    priority: 0,
                    weak: o.weak,
                },
                load_index: o.op_seq,
                raw_label: override_transform(o.op_kind, attr_name, &tv.display_compact()),
            });
        }
    }
    for &m_idx in &valid_modifiers {
        let mc = &bucket.contribs[m_idx];
        let (op_value, raw_label) = match &mc.payload {
            CellPayload::Add(NumericOperand::Scalar(d), raw) => {
                (ValueOp::Add(*d), format!("+{raw}"))
            }
            CellPayload::Multiply(NumericOperand::Scalar(f), raw) => {
                (ValueOp::Multiply(*f), format!("*{raw}"))
            }
            CellPayload::Clamp { min, max } => (
                ValueOp::Clamp {
                    min: *min,
                    max: *max,
                },
                format!("clamp({min:?}..={max:?})"),
            ),
            _ => continue,
        };
        metas.push(StepMeta {
            mod_id: mc.mod_id,
            op_kind: mc.op_kind,
            comment: mc.comment,
            op_value,
            load_index: mc.op_seq,
            raw_label,
        });
    }

    // Pre-sort `metas` in the exact canonical order that `resolve_phased_value` uses,
    // so `trace.steps()` indices line up 1-to-1 with `metas` even for duplicate ops.
    metas.sort_by(|a, b| {
        a.mod_id
            .cmp(b.mod_id)
            .then_with(|| canonical_op_key(a.op_value).cmp(&canonical_op_key(b.op_value)))
            .then_with(|| a.load_index.cmp(&b.load_index))
    });

    let mut phased: Vec<PhasedContribution<'_>> = metas
        .iter()
        .map(|m| PhasedContribution {
            owner: m.mod_id,
            load_index: m.load_index,
            op: m.op_value,
        })
        .collect();

    let mut trace = FixedTrace::<64>::default();
    let res = resolve_phased_value(base_num, domain, &mut phased, Some(&mut trace));

    let final_tv = match target_type {
        ValueType::I32 => TypedValue::I32(res.value as i32),
        ValueType::F32 => TypedValue::F32(res.value as f32),
        _ => unreachable!(),
    };
    if let Some(node) = get_node_by_indices_mut(&mut doc.root, node_path) {
        node.attributes
            .insert(attr_name.to_owned(), final_tv.clone());
    }

    // Record phase-ordered provenance steps.
    let fmt_step_val = |v: f64| -> String {
        match target_type {
            ValueType::I32 => {
                TypedValue::I32(v.round().clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32)
                    .display_compact()
            }
            ValueType::F32 => TypedValue::F32(v as f32).display_compact(),
            _ => v.to_string(),
        }
    };

    let mut prev_str = base_val.as_ref().map(TypedValue::display_compact);
    for &(step_idx, applied, value_after) in trace.steps() {
        let meta = &metas[usize::from(step_idx)];
        if !applied && meta.op_value.phase() == ValuePhase::BaseOverride {
            continue;
        }
        let after_str = fmt_step_val(value_after);
        let transform = match meta.op_value {
            ValueOp::Override { .. } => meta.raw_label.clone(),
            _ => format!("{} => {after_str}", meta.raw_label),
        };
        provenance.push_step(
            &bucket.canon_key,
            ProvenanceStep {
                mod_id: meta.mod_id.to_owned(),
                op: meta.op_kind,
                path: bucket.canon_key.clone(),
                transform,
                before: prev_str.clone(),
                after: Some(after_str.clone()),
                comment: meta.comment.map(str::to_owned),
            },
        );
        prev_str = Some(after_str);
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_vec3_cell(
    doc: &mut DataDocument,
    node_path: &[usize],
    attr_name: &str,
    base_val: Option<&TypedValue>,
    winning_override: Option<&ValidOverride<'_>>,
    valid_modifiers: &[usize],
    bucket: &CellBucket<'_>,
    provenance: &mut ProvenanceTrace,
) {
    let base_lanes = match base_val {
        Some(TypedValue::Vec3(v)) => [f64::from(v[0]), f64::from(v[1]), f64::from(v[2])],
        _ => [0.0, 0.0, 0.0],
    };
    let domain = ValueDomain::float(f64::from(f32::MIN), f64::from(f32::MAX));
    let mut final_lanes = [0.0f32; 3];

    for lane in 0..3 {
        let mut contribs: Vec<PhasedContribution<'_>> = Vec::new();
        if let Some(ov) = winning_override {
            if let Some(v) = ov.vec3_lanes() {
                contribs.push(PhasedContribution {
                    owner: ov.mod_id,
                    load_index: ov.op_seq,
                    op: ValueOp::Override {
                        value: f64::from(v[lane]),
                        priority: 0,
                        weak: ov.weak,
                    },
                });
            }
        }
        for &m_idx in valid_modifiers {
            let mc = &bucket.contribs[m_idx];
            let op = match &mc.payload {
                CellPayload::Add(NumericOperand::Scalar(d), _) => ValueOp::Add(*d),
                CellPayload::Add(NumericOperand::Vec3(v), _) => ValueOp::Add(f64::from(v[lane])),
                CellPayload::Multiply(NumericOperand::Scalar(f), _) => ValueOp::Multiply(*f),
                CellPayload::Multiply(NumericOperand::Vec3(v), _) => {
                    ValueOp::Multiply(f64::from(v[lane]))
                }
                CellPayload::Clamp { min, max } => ValueOp::Clamp {
                    min: *min,
                    max: *max,
                },
                _ => continue,
            };
            contribs.push(PhasedContribution {
                owner: mc.mod_id,
                load_index: mc.op_seq,
                op,
            });
        }
        let r = resolve_phased_value(base_lanes[lane], domain, &mut contribs, None);
        final_lanes[lane] = r.value as f32;
    }

    let final_tv = TypedValue::Vec3(final_lanes);
    if let Some(node) = get_node_by_indices_mut(&mut doc.root, node_path) {
        node.attributes
            .insert(attr_name.to_owned(), final_tv.clone());
    }

    // Record provenance steps in phase order (BaseOverride -> Additive -> Multiplicative -> Clamp).
    let after_str = final_tv.display_compact();
    let mut prev = base_val.map(TypedValue::display_compact);
    if let Some(ov) = winning_override {
        let ov_str = ov
            .vec3_lanes()
            .map(|v| TypedValue::Vec3(v).display_compact())
            .unwrap_or_else(|| after_str.clone());
        provenance.push_step(
            &bucket.canon_key,
            ProvenanceStep {
                mod_id: ov.mod_id.to_owned(),
                op: ov.op_kind,
                path: bucket.canon_key.clone(),
                transform: override_transform(ov.op_kind, attr_name, &ov_str),
                before: prev.clone(),
                after: Some(ov_str.clone()),
                comment: ov.comment.map(str::to_owned),
            },
        );
        prev = Some(ov_str);
    }

    let mut ordered_mods: Vec<&CellContrib<'_>> = valid_modifiers
        .iter()
        .map(|&i| &bucket.contribs[i])
        .collect();
    ordered_mods.sort_by(|a, b| {
        payload_phase(&a.payload)
            .cmp(&payload_phase(&b.payload))
            .then_with(|| a.mod_id.cmp(b.mod_id))
            .then_with(|| a.op_seq.cmp(&b.op_seq))
    });
    for mc in ordered_mods {
        let label = match &mc.payload {
            CellPayload::Add(_, raw) => format!("+{raw} => {after_str}"),
            CellPayload::Multiply(_, raw) => format!("*{raw} => {after_str}"),
            CellPayload::Clamp { min, max } => format!("clamp({min:?}..={max:?}) => {after_str}"),
            _ => continue,
        };
        provenance.push_step(
            &bucket.canon_key,
            ProvenanceStep {
                mod_id: mc.mod_id.to_owned(),
                op: mc.op_kind,
                path: bucket.canon_key.clone(),
                transform: label,
                before: prev.clone(),
                after: Some(after_str.clone()),
                comment: mc.comment.map(str::to_owned),
            },
        );
    }
}

fn payload_phase(p: &CellPayload) -> u8 {
    match p {
        CellPayload::Override { .. }
        | CellPayload::TypedOverride { .. }
        | CellPayload::RemoveAttr => ValuePhase::BaseOverride as u8,
        CellPayload::Add(..) => ValuePhase::Additive as u8,
        CellPayload::Multiply(..) => ValuePhase::Multiplicative as u8,
        CellPayload::Clamp { .. } => ValuePhase::Clamp as u8,
    }
}

fn canonical_op_key(op: ValueOp) -> (u8, u64, u64) {
    match op {
        ValueOp::Override {
            value,
            priority,
            weak,
        } => (
            ValuePhase::BaseOverride as u8,
            (u64::from(!weak) << 32) | u64::from(priority as u32),
            value.to_bits(),
        ),
        ValueOp::Add(v) => (ValuePhase::Additive as u8, v.to_bits(), 0),
        ValueOp::Multiply(v) => (ValuePhase::Multiplicative as u8, v.to_bits(), 0),
        ValueOp::Clamp { min, max } => (
            ValuePhase::Clamp as u8,
            min.map_or(u64::MAX, f64::to_bits),
            max.map_or(u64::MAX, f64::to_bits),
        ),
    }
}

fn override_transform(op: PatchOpKind, attr_name: &str, after_str: &str) -> String {
    match op {
        PatchOpKind::SetIfDefault => format!("set_if_default {after_str}"),
        PatchOpKind::MergeAttrs => format!("merge @{attr_name}={after_str}"),
        PatchOpKind::Upsert => format!("upsert @{attr_name}={after_str}"),
        _ => format!("={after_str}"),
    }
}

fn check_match_bounds(
    match_count: usize,
    mod_id: &str,
    op: &PatchOperation,
    target_vpath: &str,
    loc: Option<&str>,
    diagnostics: &mut Vec<Diagnostic>,
) -> bool {
    if match_count == 0 {
        if op.expect_matches > 0 {
            emit_missing_match_diag(mod_id, op, target_vpath, loc, diagnostics);
        }
        return false;
    }
    if (match_count > 1 && !op.allow_multi_match)
        || (op.expect_matches > 1 && match_count != op.expect_matches)
    {
        if match_count < op.expect_matches {
            emit_missing_match_diag(mod_id, op, target_vpath, loc, diagnostics);
        } else {
            diagnostics.push(make_e215(mod_id, op, match_count, target_vpath, loc));
        }
        return false;
    }
    true
}

fn apply_creating_upsert_pass1(
    doc: &mut DataDocument,
    mod_id: &str,
    op: &PatchOperation,
    loc: Option<&str>,
    tracker: &TargetConflictTracker,
    provenance: &mut ProvenanceTrace,
    diagnostics: &mut Vec<Diagnostic>,
) {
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
    if op.expect_matches > 0 {
        emit_missing_match_diag(mod_id, op, tracker.target_vpath.as_str(), loc, diagnostics);
    }
}

fn apply_structural_op_pass1(
    doc: &mut DataDocument,
    mod_id: &str,
    op: &PatchOperation,
    loc: Option<&str>,
    tracker: &mut TargetConflictTracker,
    provenance: &mut ProvenanceTrace,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let effective_matches = op.path.resolve_node_paths(doc);
    if !check_match_bounds(
        effective_matches.len(),
        mod_id,
        op,
        tracker.target_vpath.as_str(),
        loc,
        diagnostics,
    ) {
        return;
    }

    let canon = op.path.canonical_key().to_owned();
    match op.op {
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
        PatchOpKind::Remove => {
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
        _ => unreachable!("non-structural op in pass 1"),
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
