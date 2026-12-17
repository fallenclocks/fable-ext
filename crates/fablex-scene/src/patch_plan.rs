//! Target-agnostic patch planning layer (`fablex.patch-plan/1`, work order `F-12`).
//!
//! Splits planning from applying so one plan can be checked offline, cached on disk with
//! zero bytes of game data, attached to bug reports, and applied to `.bxml`
//! ([`DataDocument`]), `.str` string tables, and `.slt` SQLite databases through a single
//! [`PatchTarget`] trait and the shared phase-ordered value law
//! ([`fablex_bridge_api::value_pipeline::resolve`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use fablex_bridge_api::value_pipeline::{
    resolve as resolve_phased_value, FixedTrace, Op as ValueOp, Phase as ValuePhase,
    PhasedContribution, ValueDomain,
};
use fablex_bridge_api::VPath;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::data_doc::{
    coerce_json_value, data_node_from_patch_json, parse_numeric_operand, DataDocument, DataNode,
    NumericOperand, TypedValue, ValueType,
};
use crate::diagnostics::{Diagnostic, ErrorCode, Severity};
use crate::patch::{
    AttrEqualsGuard, ModPatch, OnMissing, PatchApplyResult, PatchOpKind, ProvenanceStep,
    ProvenanceTrace, WhenGuard,
};
use crate::selector::{get_node_by_indices, get_node_by_indices_mut, KeyedPath};

/// Schema identifier for serialized [`PatchPlan`] documents.
pub const PATCH_PLAN_SCHEMA: &str = "fablex.patch-plan/1";

/// Concrete cell address inside a [`PatchTarget`] returned by [`PatchTarget::select`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CellRef {
    /// Target-specific canonical identifier of the selected cell (used to merge two
    /// different selectors that resolve to the same physical cell at bind time).
    pub key: String,
    /// Optional DOM node path (used by [`DataDocument`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub node_path: Vec<usize>,
    /// Attribute or column name (`""` for node-only targets).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub attr: String,
}

impl CellRef {
    /// Builds a cell reference for a [`DataDocument`] node attribute.
    #[must_use]
    pub fn document_attr(node_path: Vec<usize>, attr: impl Into<String>) -> Self {
        let attr = attr.into();
        let path_str = node_path
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(".");
        Self {
            key: format!("doc:{path_str}/@{attr}"),
            node_path,
            attr,
        }
    }

    /// Builds a generic keyed cell reference (used by `.str` tables, `.slt` rows, etc.).
    #[must_use]
    pub fn keyed(key: impl Into<String>, attr: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            node_path: Vec::new(),
            attr: attr.into(),
        }
    }
}

/// Error returned by [`PatchTarget::select`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SelectError {
    /// Selector syntax or shape is unsupported by this target kind.
    #[error("unsupported selector '{selector}': {reason}")]
    Unsupported {
        /// Original selector text.
        selector: String,
        /// Human-readable reason.
        reason: String,
    },
}

/// Error returned by [`PatchTarget::write`] or [`PatchTarget::structural`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WriteError {
    /// Target refused a value whose type is incompatible with the destination cell (`FX-E202`).
    #[error("type mismatch on '{target}': {reason}")]
    TypeMismatch {
        /// Target cell or path.
        target: String,
        /// Detailed explanation.
        reason: String,
    },
    /// Structural operation cannot be represented by this target kind.
    #[error("unsupported structural op '{op}' on '{target}': {reason}")]
    UnsupportedOp {
        /// Operation kind name.
        op: String,
        /// Target selector.
        target: String,
        /// Detailed explanation.
        reason: String,
    },
    /// Destination no longer exists or cannot be modified.
    #[error("write failed on '{target}': {reason}")]
    Failed {
        /// Target selector or cell key.
        target: String,
        /// Detailed explanation.
        reason: String,
    },
}

/// Outcome of executing one [`PlannedStructuralOp`] on a [`PatchTarget`].
#[derive(Debug, Clone, PartialEq)]
pub enum StructuralOutcome {
    /// Completed in Pass 1 with `matched` affected targets and a provenance transform label.
    Applied {
        /// Number of elements matched before applying the structural change.
        matched: usize,
        /// Provenance transform string (empty if nothing should be recorded).
        transform: String,
        /// Optional newly created node key (for `FX-E207` duplicate-key detection).
        appended_key: Option<(String, String)>,
        /// True when a subtree was removed (recorded for `FX-E216`).
        removed_subtree: bool,
    },
    /// `upsert` matched existing element(s) whose attributes should resolve as `merge_attrs`
    /// in Pass 2 (Rule 8).
    ExistingUpsert {
        /// Number of existing elements matched before Pass 2 attribute resolution.
        matched_count: usize,
        /// Target-specific `(cell, attr_name, value)` contributions to merge in Pass 2.
        cell_updates: Vec<(CellRef, String, TypedValue)>,
    },
    /// Operation matched zero targets and was not applied (`on_missing` handled by planner).
    NoMatch,
}

/// Pass 1 structural operation recorded inside a [`PatchPlan`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedStructuralOp {
    /// Owning mod ID.
    pub mod_id: String,
    /// Position of the mod in the solved load order.
    pub load_index: u32,
    /// Structural operation kind (`append`, `prepend`, `insert_before`, `insert_after`, `upsert`, `remove`).
    pub op: PatchOpKind,
    /// Target element selector.
    pub selector: KeyedPath,
    /// Mod-authored node payload (for insert/upsert ops).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<serde_json::Value>,
    /// Expected match count (`0` means any non-zero count).
    #[serde(default = "default_expect_matches")]
    pub expect_matches: usize,
    /// Behavior when zero targets match.
    #[serde(default)]
    pub on_missing: OnMissing,
    /// Whether this operation claims exclusive ownership (`FX-E209`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exclusive: bool,
    /// Optional `when` guard (evaluated against target when `attr_equals` is present).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<WhenGuard>,
    /// Optional author comment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// Optional source file location for diagnostics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_location: Option<String>,
}

const fn default_expect_matches() -> usize {
    1
}

/// Phase-classified cell operand stored inside a [`PlannedContribution`].
///
/// Serializes cleanly matching Appendix B.4 (`{"override": {...}}`, `{"add": 10}`,
/// `{"multiply": 1.2}`, `{"clamp": {"min": ..., "max": ...}}`, `{"remove": true}`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlannedOp {
    /// `set`, `set_if_default`, or `merge_attrs` attribute override.
    Override {
        /// Mod-authored scalar or vec3 JSON value.
        value: serde_json::Value,
        /// Priority (higher wins; default `0`).
        #[serde(default)]
        priority: i32,
        /// `true` for `set_if_default` weak overrides.
        #[serde(default)]
        weak: bool,
    },
    /// Attribute removal (`remove` targeting `/@attr`).
    Remove,
    /// Flat additive delta (scalar or vec3 JSON).
    Add(serde_json::Value),
    /// Multiplicative factor (scalar or vec3 JSON).
    Multiply(serde_json::Value),
    /// Range clamp.
    Clamp {
        /// Optional lower bound.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<f64>,
        /// Optional upper bound.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<f64>,
    },
}

impl PlannedOp {
    /// Returns the original [`PatchOpKind`] label corresponding to this operand.
    #[must_use]
    pub const fn default_op_kind(&self) -> PatchOpKind {
        match self {
            Self::Override { weak: true, .. } => PatchOpKind::SetIfDefault,
            Self::Override { weak: false, .. } => PatchOpKind::Set,
            Self::Remove => PatchOpKind::Remove,
            Self::Add(_) => PatchOpKind::Add,
            Self::Multiply(_) => PatchOpKind::Multiply,
            Self::Clamp { .. } => PatchOpKind::Clamp,
        }
    }
}

/// Single mod contribution to one selector cell inside a [`PatchPlan`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedContribution {
    /// Owning mod ID.
    pub mod_id: String,
    /// Position in load order (read only for override tie-breaking).
    pub load_index: u32,
    /// Sequence number preserving intra-mod ordering for same-mod overrides.
    #[serde(default)]
    pub op_seq: u32,
    /// Original patch op kind (distinguishes `merge_attrs` vs `set` in provenance).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_op: Option<PatchOpKind>,
    /// Phase-classified operand.
    pub op: PlannedOp,
    /// Optional explicit type annotation (`FX-E202`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_type: Option<ValueType>,
    /// Expected match count (`0` means any non-zero count).
    #[serde(default = "default_expect_matches")]
    pub expect_matches: usize,
    /// Behavior when zero targets match.
    #[serde(default)]
    pub on_missing: OnMissing,
    /// Exclusive ownership claim (`FX-E209`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exclusive: bool,
    /// Optional `when` guard (kept when `attr_equals` needs target state).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<WhenGuard>,
    /// Optional author comment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// Optional source file location for diagnostics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_location: Option<String>,
}

/// All planned contributions targeting one canonical attribute selector.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedCell {
    /// Canonical attribute selector (`Items/Weapon[@id='sword_iron']/@base_price`).
    pub selector: KeyedPath,
    /// Contributions gathered for this selector.
    pub contributions: Vec<PlannedContribution>,
}

/// Target-agnostic, cacheable patch plan (`fablex.patch-plan/1`).
///
/// Holds selectors and mod-authored operands only: zero bytes of game data, so it may be
/// cached on disk and attached to bug reports safely.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PatchPlan {
    /// Schema identifier (`"fablex.patch-plan/1"`).
    pub schema: String,
    /// Normalized virtual path of the patched asset.
    pub target: VPath,
    /// Lowercase hex SHA-256 digest of every contributing patch and load order.
    pub inputs_digest: String,
    /// Pass 1 structural operations in load order.
    pub structural: Vec<PlannedStructuralOp>,
    /// Pass 2 cell contributions grouped by distinct canonical selector in sorted order.
    pub cells: Vec<PlannedCell>,
}

impl PatchPlan {
    /// Returns the raw 32-byte digest decoded from [`Self::inputs_digest`], if valid hex.
    #[must_use]
    pub fn inputs_digest_bytes(&self) -> Option<[u8; 32]> {
        if self.inputs_digest.len() != 64 {
            return None;
        }
        let bytes = self.inputs_digest.as_bytes();
        let mut out = [0u8; 32];
        for (idx, slot) in out.iter_mut().enumerate() {
            let hi = hex_nibble(bytes[idx * 2])?;
            let lo = hex_nibble(bytes[idx * 2 + 1])?;
            *slot = (hi << 4) | lo;
        }
        Some(out)
    }

    /// Applies this plan to any [`PatchTarget`] in two passes:
    /// 1. Pass 1 runs [`Self::structural`] in load order via [`PatchTarget::structural`].
    /// 2. Pass 2 resolves every selector, `when` guard, and base cell value BEFORE performing
    ///    any [`PatchTarget::write`], then resolves each physical cell via the shared
    ///    add-before-multiply value law and commits writes deterministically.
    #[must_use]
    pub fn apply(
        &self,
        target: &mut dyn PatchTarget,
        loaded_mods: &BTreeSet<String>,
        game_build: Option<&str>,
    ) -> PatchApplyResult {
        let mut provenance = ProvenanceTrace::new(self.target.as_str());
        let mut diagnostics = Vec::new();
        let mut removed_subtrees: Vec<(String, KeyedPath)> = Vec::new();
        let mut op_exclusive_claims: Vec<(u32, String, KeyedPath)> = Vec::new();
        let mut op_touches: Vec<(u32, String, KeyedPath)> = Vec::new();
        let mut appended_keys: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();

        // Extra cell contributions produced by Pass 1 `upsert` matching existing nodes (Rule 8).
        struct ExtraCellContrib {
            cell: CellRef,
            canon_key: String,
            display_target: String,
            mod_id: String,
            load_index: u32,
            op_seq: u32,
            value: TypedValue,
            comment: Option<String>,
            loc: Option<String>,
        }
        let mut upsert_contribs: Vec<ExtraCellContrib> = Vec::new();
        let mut seq_counter: u32 = 100_000;

        // ---------------------------------------------------------------------
        // Pass 1: Structural operations in load order.
        // ---------------------------------------------------------------------
        for op in &self.structural {
            let loc = op.source_location.as_deref();
            if let Some(ref guard) = op.when {
                let passes = guard.eval_with_attr_checker(loaded_mods, game_build, &|eq| {
                    target.guard_attr_equals(eq)
                });
                if !passes {
                    continue;
                }
            }

            if !check_not_removed(
                &removed_subtrees,
                &op.mod_id,
                &op.selector,
                self.target.as_str(),
                loc,
                &mut diagnostics,
            ) {
                continue;
            }
            if !check_op_ownership(
                &mut op_exclusive_claims,
                &mut op_touches,
                op.load_index,
                &op.mod_id,
                &op.selector,
                op.exclusive,
                loc,
                &mut diagnostics,
            ) {
                continue;
            }

            match target.structural(op) {
                Ok(StructuralOutcome::Applied {
                    matched,
                    transform,
                    appended_key,
                    removed_subtree,
                }) => {
                    if !check_bounds(
                        matched,
                        op.expect_matches,
                        op.on_missing,
                        &op.mod_id,
                        op.op,
                        &op.selector,
                        self.target.as_str(),
                        loc,
                        &mut diagnostics,
                    ) {
                        continue;
                    }
                    if removed_subtree {
                        removed_subtrees.push((op.mod_id.clone(), op.selector.clone()));
                    }
                    if let Some((parent_key, child_key)) = appended_key {
                        appended_keys
                            .entry(parent_key)
                            .or_default()
                            .push((op.mod_id.clone(), child_key));
                    }
                    if !transform.is_empty() {
                        let canon = op.selector.canonical_key();
                        provenance.push_step(
                            canon,
                            ProvenanceStep {
                                mod_id: op.mod_id.clone(),
                                op: op.op,
                                path: canon.to_owned(),
                                transform,
                                before: None,
                                after: None,
                                comment: op.comment.clone(),
                            },
                        );
                    }
                }
                Ok(StructuralOutcome::ExistingUpsert {
                    matched_count,
                    cell_updates,
                }) => {
                    if !check_bounds(
                        matched_count,
                        op.expect_matches,
                        op.on_missing,
                        &op.mod_id,
                        op.op,
                        &op.selector,
                        self.target.as_str(),
                        loc,
                        &mut diagnostics,
                    ) {
                        continue;
                    }
                    if cell_updates.is_empty() {
                        let canon = op.selector.canonical_key();
                        provenance.push_step(
                            canon,
                            ProvenanceStep {
                                mod_id: op.mod_id.clone(),
                                op: PatchOpKind::Upsert,
                                path: canon.to_owned(),
                                transform: "upsert-update".to_owned(),
                                before: None,
                                after: None,
                                comment: op.comment.clone(),
                            },
                        );
                    } else {
                        for (cell, attr_name, val) in cell_updates {
                            seq_counter = seq_counter.saturating_add(1);
                            let key = format!("{}/@{attr_name}", op.selector.canonical_key());
                            upsert_contribs.push(ExtraCellContrib {
                                cell,
                                canon_key: key.clone(),
                                display_target: key,
                                mod_id: op.mod_id.clone(),
                                load_index: op.load_index,
                                op_seq: seq_counter,
                                value: val,
                                comment: op.comment.clone(),
                                loc: op.source_location.clone(),
                            });
                        }
                    }
                }
                Ok(StructuralOutcome::NoMatch) => {
                    let _ = check_bounds(
                        0,
                        op.expect_matches,
                        op.on_missing,
                        &op.mod_id,
                        op.op,
                        &op.selector,
                        self.target.as_str(),
                        loc,
                        &mut diagnostics,
                    );
                }
                Err(err) => {
                    diagnostics.push(write_err_diag(&op.mod_id, op.op, &op.selector, &err, loc));
                }
            }
        }

        // ---------------------------------------------------------------------
        // Pass 2: Stage ALL selectors, guards, and base reads BEFORE any write.
        // ---------------------------------------------------------------------
        struct StagedCellOp<'a> {
            selector: &'a KeyedPath,
            contrib: &'a PlannedContribution,
            matched_cells: Vec<CellRef>,
        }

        let mut staged: Vec<StagedCellOp<'_>> = Vec::new();
        let mut override_cells: BTreeSet<CellRef> = BTreeSet::new();

        for cell_plan in &self.cells {
            for contrib in &cell_plan.contributions {
                let loc = contrib.source_location.as_deref();
                if let Some(ref guard) = contrib.when {
                    let passes = guard.eval_with_attr_checker(loaded_mods, game_build, &|eq| {
                        target.guard_attr_equals(eq)
                    });
                    if !passes {
                        continue;
                    }
                }
                if !check_not_removed(
                    &removed_subtrees,
                    &contrib.mod_id,
                    &cell_plan.selector,
                    self.target.as_str(),
                    loc,
                    &mut diagnostics,
                ) {
                    continue;
                }
                if !check_op_ownership(
                    &mut op_exclusive_claims,
                    &mut op_touches,
                    contrib.load_index,
                    &contrib.mod_id,
                    &cell_plan.selector,
                    contrib.exclusive,
                    loc,
                    &mut diagnostics,
                ) {
                    continue;
                }
                let matched_cells = match target.select(&cell_plan.selector) {
                    Ok(cells) => cells,
                    Err(e) => {
                        let mut d = Diagnostic::new(
                            ErrorCode::FxE201,
                            Severity::Error,
                            format!(
                                "Selector '{}' rejected by target '{}'",
                                cell_plan.selector, self.target
                            ),
                            vec![contrib.mod_id.clone()],
                            e.to_string(),
                            "Check that the selector matches the target file format.",
                        );
                        if let Some(l) = loc {
                            d = d.with_location(l);
                        }
                        diagnostics.push(d);
                        continue;
                    }
                };
                if matches!(contrib.op, PlannedOp::Override { .. }) {
                    for c in &matched_cells {
                        override_cells.insert(c.clone());
                    }
                }
                staged.push(StagedCellOp {
                    selector: &cell_plan.selector,
                    contrib,
                    matched_cells,
                });
            }
        }
        for extra in &upsert_contribs {
            override_cells.insert(extra.cell.clone());
        }

        // Snapshot base values for every referenced cell before ANY write runs (Rule 2).
        let mut base_snapshot: BTreeMap<CellRef, Option<TypedValue>> = BTreeMap::new();
        for item in &staged {
            for cell in &item.matched_cells {
                base_snapshot
                    .entry(cell.clone())
                    .or_insert_with(|| target.read(cell));
            }
        }
        for extra in &upsert_contribs {
            base_snapshot
                .entry(extra.cell.clone())
                .or_insert_with(|| target.read(&extra.cell));
        }

        // Group contributions by physical `CellRef` (catches two distinct selectors aliasing
        // the same physical cell at bind time!).
        struct BoundContrib {
            mod_id: String,
            load_index: u32,
            op_seq: u32,
            op_kind: PatchOpKind,
            loc: Option<String>,
            value_type: Option<ValueType>,
            comment: Option<String>,
            op: BoundOp,
        }
        enum BoundOp {
            OverrideJson {
                value: serde_json::Value,
                priority: i32,
                weak: bool,
            },
            OverrideTyped {
                value: TypedValue,
                weak: bool,
            },
            Remove,
            Add(NumericOperand, serde_json::Value),
            Multiply(NumericOperand, serde_json::Value),
            Clamp {
                min: Option<f64>,
                max: Option<f64>,
            },
        }
        struct BoundBucket {
            canon_key: String,
            display_target: String,
            contribs: Vec<BoundContrib>,
        }

        let mut buckets: BTreeMap<CellRef, BoundBucket> = BTreeMap::new();

        for extra in upsert_contribs {
            let bucket = buckets.entry(extra.cell).or_insert_with(|| BoundBucket {
                canon_key: extra.canon_key.clone(),
                display_target: extra.display_target.clone(),
                contribs: Vec::new(),
            });
            bucket.contribs.push(BoundContrib {
                mod_id: extra.mod_id,
                load_index: extra.load_index,
                op_seq: extra.op_seq,
                op_kind: PatchOpKind::Upsert,
                loc: extra.loc,
                value_type: None,
                comment: extra.comment,
                op: BoundOp::OverrideTyped {
                    value: extra.value,
                    weak: false,
                },
            });
        }

        for item in staged {
            let c = item.contrib;
            let op_kind = c.source_op.unwrap_or_else(|| c.op.default_op_kind());
            let loc = c.source_location.as_deref();
            let effective_cells: Vec<CellRef> = if matches!(
                c.op,
                PlannedOp::Add(_)
                    | PlannedOp::Multiply(_)
                    | PlannedOp::Clamp { .. }
                    | PlannedOp::Remove
            ) {
                item.matched_cells
                    .into_iter()
                    .filter(|cell| {
                        base_snapshot.get(cell).is_some_and(Option::is_some)
                            || override_cells.contains(cell)
                    })
                    .collect()
            } else {
                item.matched_cells
            };

            if !check_bounds(
                effective_cells.len(),
                c.expect_matches,
                c.on_missing,
                &c.mod_id,
                op_kind,
                item.selector,
                self.target.as_str(),
                loc,
                &mut diagnostics,
            ) {
                continue;
            }

            let bound_op = match &c.op {
                PlannedOp::Override {
                    value,
                    priority,
                    weak,
                } => BoundOp::OverrideJson {
                    value: value.clone(),
                    priority: *priority,
                    weak: *weak,
                },
                PlannedOp::Remove => BoundOp::Remove,
                PlannedOp::Add(raw) => match parse_numeric_operand(raw) {
                    Ok(num) => BoundOp::Add(num, raw.clone()),
                    Err(e) => {
                        diagnostics.push(make_plan_e202(
                            &c.mod_id,
                            op_kind,
                            item.selector,
                            &e.to_string(),
                            loc,
                        ));
                        continue;
                    }
                },
                PlannedOp::Multiply(raw) => match parse_numeric_operand(raw) {
                    Ok(num) => BoundOp::Multiply(num, raw.clone()),
                    Err(e) => {
                        diagnostics.push(make_plan_e202(
                            &c.mod_id,
                            op_kind,
                            item.selector,
                            &e.to_string(),
                            loc,
                        ));
                        continue;
                    }
                },
                PlannedOp::Clamp { min, max } => BoundOp::Clamp {
                    min: *min,
                    max: *max,
                },
            };

            let canon = item.selector.canonical_key().to_owned();
            for cell in effective_cells {
                let bucket = buckets.entry(cell).or_insert_with(|| BoundBucket {
                    canon_key: canon.clone(),
                    display_target: canon.clone(),
                    contribs: Vec::new(),
                });
                let cloned_op = match &bound_op {
                    BoundOp::OverrideJson {
                        value,
                        priority,
                        weak,
                    } => BoundOp::OverrideJson {
                        value: value.clone(),
                        priority: *priority,
                        weak: *weak,
                    },
                    BoundOp::OverrideTyped { value, weak } => BoundOp::OverrideTyped {
                        value: value.clone(),
                        weak: *weak,
                    },
                    BoundOp::Remove => BoundOp::Remove,
                    BoundOp::Add(n, r) => BoundOp::Add(*n, r.clone()),
                    BoundOp::Multiply(n, r) => BoundOp::Multiply(*n, r.clone()),
                    BoundOp::Clamp { min, max } => BoundOp::Clamp {
                        min: *min,
                        max: *max,
                    },
                };
                bucket.contribs.push(BoundContrib {
                    mod_id: c.mod_id.clone(),
                    load_index: c.load_index,
                    op_seq: c.op_seq,
                    op_kind,
                    loc: c.source_location.clone(),
                    value_type: c.value_type,
                    comment: c.comment.clone(),
                    op: cloned_op,
                });
            }
        }

        // Resolve every cell deterministically and write back through `PatchTarget::write`.
        for (cell, bucket) in buckets {
            let base_val = base_snapshot.get(&cell).cloned().flatten();
            provenance.record_base(&bucket.canon_key, base_val.as_ref());
            let base_type = base_val.as_ref().map(TypedValue::value_type);

            struct ValidOv<'a> {
                mod_id: &'a str,
                load_index: u32,
                op_seq: u32,
                priority: i32,
                weak: bool,
                op_kind: PatchOpKind,
                loc: Option<&'a str>,
                comment: Option<&'a str>,
                value: Option<TypedValue>, // None => Remove
            }

            let mut overrides: Vec<ValidOv<'_>> = Vec::new();
            let mut modifiers: Vec<usize> = Vec::new();
            for (idx, bc) in bucket.contribs.iter().enumerate() {
                match &bc.op {
                    BoundOp::OverrideJson {
                        value,
                        priority,
                        weak,
                    } => match coerce_json_value(value, bc.value_type, base_type) {
                        Ok(tv) => overrides.push(ValidOv {
                            mod_id: &bc.mod_id,
                            load_index: bc.load_index,
                            op_seq: bc.op_seq,
                            priority: *priority,
                            weak: *weak,
                            op_kind: bc.op_kind,
                            loc: bc.loc.as_deref(),
                            comment: bc.comment.as_deref(),
                            value: Some(tv),
                        }),
                        Err(e) => diagnostics.push(make_plan_e202_str(
                            &bc.mod_id,
                            bc.op_kind,
                            &bucket.display_target,
                            &e.to_string(),
                            bc.loc.as_deref(),
                        )),
                    },
                    BoundOp::OverrideTyped { value, weak } => overrides.push(ValidOv {
                        mod_id: &bc.mod_id,
                        load_index: bc.load_index,
                        op_seq: bc.op_seq,
                        priority: 0,
                        weak: *weak,
                        op_kind: bc.op_kind,
                        loc: bc.loc.as_deref(),
                        comment: bc.comment.as_deref(),
                        value: Some(value.clone()),
                    }),
                    BoundOp::Remove => overrides.push(ValidOv {
                        mod_id: &bc.mod_id,
                        load_index: bc.load_index,
                        op_seq: bc.op_seq,
                        priority: 0,
                        weak: false,
                        op_kind: bc.op_kind,
                        loc: bc.loc.as_deref(),
                        comment: bc.comment.as_deref(),
                        value: None,
                    }),
                    BoundOp::Add(..) | BoundOp::Multiply(..) | BoundOp::Clamp { .. } => {
                        modifiers.push(idx);
                    }
                }
            }

            let winner_pos = overrides
                .iter()
                .enumerate()
                .max_by_key(|(_, o)| (!o.weak, o.priority, o.load_index, o.op_seq))
                .map(|(i, _)| i);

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
                                "Both '{}' and '{}' override '{}' in '{}'; '{}' wins because it loads later.",
                                o.mod_id, winner.mod_id, bucket.display_target, self.target, winner.mod_id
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

            // Winning override is Remove -> write None and drop numeric ops with FX-E216.
            if let Some(w_idx) = winner_pos {
                let winner = &overrides[w_idx];
                if winner.value.is_none() {
                    if let Err(err) = target.write(&cell, None) {
                        diagnostics.push(write_err_diag_str(
                            winner.mod_id,
                            PatchOpKind::Remove,
                            &bucket.display_target,
                            &err,
                            winner.loc,
                        ));
                        continue;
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
                                vec![winner.mod_id.to_owned(), mc.mod_id.clone()],
                                format!(
                                    "Mod '{}' removed attribute '{}' in '{}', so '{}' cannot apply '{}' (skipped without fabricating a base).",
                                    winner.mod_id, bucket.display_target, self.target, mc.mod_id, mc.op_kind
                                ),
                                "Adjust load order, guard with `when`, or disable one of the conflicting mods.",
                            );
                            if let Some(ref l) = mc.loc {
                                diag = diag.with_location(l);
                            }
                            diagnostics.push(diag);
                        }
                    }
                    continue;
                }
            }

            let winning_tv = winner_pos.and_then(|i| overrides[i].value.as_ref());
            let Some(effective_start) = winning_tv.or(base_val.as_ref()) else {
                continue;
            };
            let mut target_type = effective_start.value_type();
            if target_type == ValueType::I32
                && modifiers
                    .iter()
                    .any(|&i| bucket.contribs[i].value_type == Some(ValueType::F32))
            {
                target_type = ValueType::F32;
            }

            // Non-numeric cell: apply winning override, reject numeric modifiers with FX-E202.
            if !matches!(
                target_type,
                ValueType::I32 | ValueType::F32 | ValueType::Vec3
            ) {
                for &m_idx in &modifiers {
                    let mc = &bucket.contribs[m_idx];
                    diagnostics.push(make_plan_e202_str(
                        &mc.mod_id,
                        mc.op_kind,
                        &bucket.display_target,
                        &format!(
                            "op '{}' cannot operate on non-numeric attribute type '{}'",
                            mc.op_kind, target_type
                        ),
                        mc.loc.as_deref(),
                    ));
                }
                if let Some(w_idx) = winner_pos {
                    let winner = &overrides[w_idx];
                    if let Some(ref tv) = winner.value {
                        if let Err(err) = target.write(&cell, Some(tv.clone())) {
                            diagnostics.push(write_err_diag_str(
                                winner.mod_id,
                                winner.op_kind,
                                &bucket.display_target,
                                &err,
                                winner.loc,
                            ));
                            continue;
                        }
                        let after_str = tv.display_compact();
                        provenance.push_step(
                            &bucket.canon_key,
                            ProvenanceStep {
                                mod_id: winner.mod_id.to_owned(),
                                op: winner.op_kind,
                                path: bucket.canon_key.clone(),
                                transform: format_override_label(
                                    winner.op_kind,
                                    &cell.attr,
                                    &after_str,
                                ),
                                before: base_val.as_ref().map(TypedValue::display_compact),
                                after: Some(after_str),
                                comment: winner.comment.map(str::to_owned),
                            },
                        );
                    }
                }
                continue;
            }

            // Filter type-compatible numeric modifiers.
            let mut valid_modifiers: Vec<usize> = Vec::new();
            for &m_idx in &modifiers {
                let mc = &bucket.contribs[m_idx];
                let ok = match (&mc.op, target_type) {
                    (BoundOp::Add(NumericOperand::Vec3(_), _), ValueType::I32 | ValueType::F32)
                    | (
                        BoundOp::Multiply(NumericOperand::Vec3(_), _),
                        ValueType::I32 | ValueType::F32,
                    ) => {
                        diagnostics.push(make_plan_e202_str(
                            &mc.mod_id,
                            mc.op_kind,
                            &bucket.display_target,
                            &format!(
                                "cannot apply vec3 '{}' operand to scalar '{}' attribute",
                                mc.op_kind, target_type
                            ),
                            mc.loc.as_deref(),
                        ));
                        false
                    }
                    _ => true,
                };
                if ok {
                    valid_modifiers.push(m_idx);
                }
            }

            if target_type == ValueType::Vec3 {
                let base_lanes = match base_val {
                    Some(TypedValue::Vec3(v)) => {
                        [f64::from(v[0]), f64::from(v[1]), f64::from(v[2])]
                    }
                    _ => [0.0, 0.0, 0.0],
                };
                let domain = ValueDomain::float(f64::from(f32::MIN), f64::from(f32::MAX));
                let mut final_lanes = [0.0f32; 3];
                for lane in 0..3 {
                    let mut contribs: Vec<PhasedContribution<'_>> = Vec::new();
                    if let Some(w_idx) = winner_pos {
                        let ov = &overrides[w_idx];
                        if let Some(TypedValue::Vec3(v)) = ov.value {
                            contribs.push(PhasedContribution {
                                owner: ov.mod_id,
                                load_index: ov.op_seq,
                                op: ValueOp::Override {
                                    value: f64::from(v[lane]),
                                    priority: ov.priority,
                                    weak: ov.weak,
                                },
                            });
                        }
                    }
                    for &m_idx in &valid_modifiers {
                        let mc = &bucket.contribs[m_idx];
                        let op = match &mc.op {
                            BoundOp::Add(NumericOperand::Scalar(d), _) => ValueOp::Add(*d),
                            BoundOp::Add(NumericOperand::Vec3(v), _) => {
                                ValueOp::Add(f64::from(v[lane]))
                            }
                            BoundOp::Multiply(NumericOperand::Scalar(f), _) => {
                                ValueOp::Multiply(*f)
                            }
                            BoundOp::Multiply(NumericOperand::Vec3(v), _) => {
                                ValueOp::Multiply(f64::from(v[lane]))
                            }
                            BoundOp::Clamp { min, max } => ValueOp::Clamp {
                                min: *min,
                                max: *max,
                            },
                            _ => continue,
                        };
                        contribs.push(PhasedContribution {
                            owner: &mc.mod_id,
                            load_index: mc.op_seq,
                            op,
                        });
                    }
                    let res = resolve_phased_value(base_lanes[lane], domain, &mut contribs, None);
                    final_lanes[lane] = res.value as f32;
                }
                let final_tv = TypedValue::Vec3(final_lanes);
                if let Err(err) = target.write(&cell, Some(final_tv.clone())) {
                    diagnostics.push(write_err_diag_str(
                        winner_pos
                            .map(|i| overrides[i].mod_id)
                            .unwrap_or(&bucket.contribs[0].mod_id),
                        PatchOpKind::Set,
                        &bucket.display_target,
                        &err,
                        None,
                    ));
                    continue;
                }
                let after_str = final_tv.display_compact();
                if let Some(w_idx) = winner_pos {
                    let ov = &overrides[w_idx];
                    if let Some(ref tv) = ov.value {
                        provenance.push_step(
                            &bucket.canon_key,
                            ProvenanceStep {
                                mod_id: ov.mod_id.to_owned(),
                                op: ov.op_kind,
                                path: bucket.canon_key.clone(),
                                transform: format_override_label(
                                    ov.op_kind,
                                    &cell.attr,
                                    &tv.display_compact(),
                                ),
                                before: base_val.as_ref().map(TypedValue::display_compact),
                                after: Some(after_str.clone()),
                                comment: ov.comment.map(str::to_owned),
                            },
                        );
                    }
                }
                for &m_idx in &valid_modifiers {
                    let mc = &bucket.contribs[m_idx];
                    let label = match &mc.op {
                        BoundOp::Add(_, raw) => format!("+{raw} => {after_str}"),
                        BoundOp::Multiply(_, raw) => format!("*{raw} => {after_str}"),
                        BoundOp::Clamp { min, max } => {
                            format!("clamp({min:?}..={max:?}) => {after_str}")
                        }
                        _ => continue,
                    };
                    provenance.push_step(
                        &bucket.canon_key,
                        ProvenanceStep {
                            mod_id: mc.mod_id.clone(),
                            op: mc.op_kind,
                            path: bucket.canon_key.clone(),
                            transform: label,
                            before: None,
                            after: Some(after_str.clone()),
                            comment: mc.comment.clone(),
                        },
                    );
                }
                continue;
            }

            // Scalar numeric resolution (`I32` or `F32`) via `value_pipeline::resolve`.
            let domain = match target_type {
                ValueType::I32 => ValueDomain::integer(i64::from(i32::MIN), i64::from(i32::MAX)),
                ValueType::F32 => ValueDomain::float(f64::from(f32::MIN), f64::from(f32::MAX)),
                _ => unreachable!(),
            };
            let base_num = match &base_val {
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
                if let Some(ref tv) = o.value {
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
                            priority: o.priority,
                            weak: o.weak,
                        },
                        load_index: o.op_seq,
                        raw_label: format_override_label(
                            o.op_kind,
                            &cell.attr,
                            &tv.display_compact(),
                        ),
                    });
                }
            }
            for &m_idx in &valid_modifiers {
                let mc = &bucket.contribs[m_idx];
                let (op_value, raw_label) = match &mc.op {
                    BoundOp::Add(NumericOperand::Scalar(d), raw) => {
                        (ValueOp::Add(*d), format!("+{raw}"))
                    }
                    BoundOp::Multiply(NumericOperand::Scalar(f), raw) => {
                        (ValueOp::Multiply(*f), format!("*{raw}"))
                    }
                    BoundOp::Clamp { min, max } => (
                        ValueOp::Clamp {
                            min: *min,
                            max: *max,
                        },
                        format!("clamp({min:?}..={max:?})"),
                    ),
                    _ => continue,
                };
                metas.push(StepMeta {
                    mod_id: &mc.mod_id,
                    op_kind: mc.op_kind,
                    comment: mc.comment.as_deref(),
                    op_value,
                    load_index: mc.op_seq,
                    raw_label,
                });
            }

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
            if let Err(err) = target.write(&cell, Some(final_tv)) {
                diagnostics.push(write_err_diag_str(
                    metas.first().map(|m| m.mod_id).unwrap_or("unknown"),
                    PatchOpKind::Set,
                    &bucket.display_target,
                    &err,
                    None,
                ));
                continue;
            }

            let fmt_step_val = |v: f64| -> String {
                match target_type {
                    ValueType::I32 => TypedValue::I32(
                        v.round().clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32,
                    )
                    .display_compact(),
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

        PatchApplyResult {
            document: None,
            provenance,
            diagnostics,
        }
    }

    /// Clones `base_doc`, applies this plan through [`DataDocument`]'s [`PatchTarget`]
    /// implementation, and returns the resulting [`PatchApplyResult`] with `document: Some(...)`.
    #[must_use]
    pub fn apply_to_document(
        &self,
        base_doc: &DataDocument,
        loaded_mods: &BTreeSet<String>,
        game_build: Option<&str>,
    ) -> PatchApplyResult {
        let mut doc = base_doc.clone();
        let mut res = self.apply(&mut doc, loaded_mods, game_build);
        res.document = Some(doc);
        res
    }
}

/// Abstract patchable document/table/database backing [`PatchPlan::apply`].
pub trait PatchTarget {
    /// Resolves `selector` to all matching physical cells without mutating the target.
    fn select(&self, selector: &KeyedPath) -> Result<Vec<CellRef>, SelectError>;

    /// Reads the current value of `cell`, or `None` if absent.
    fn read(&self, cell: &CellRef) -> Option<TypedValue>;

    /// Writes `Some(value)` to `cell`, or deletes it when `None`.
    fn write(&mut self, cell: &CellRef, value: Option<TypedValue>) -> Result<(), WriteError>;

    /// Executes a Pass 1 structural operation on this target.
    fn structural(&mut self, op: &PlannedStructuralOp) -> Result<StructuralOutcome, WriteError>;

    /// Evaluates a `when.attr_equals` predicate against this target's current state.
    fn guard_attr_equals(&self, guard: &AttrEqualsGuard) -> bool {
        let Ok(cells) = self.select(&guard.path) else {
            return false;
        };
        cells.iter().any(|cell| {
            self.read(cell).is_some_and(|existing| {
                coerce_json_value(&guard.value, Some(existing.value_type()), None)
                    .is_ok_and(|target| target == existing)
            })
        })
    }
}

impl PatchTarget for DataDocument {
    fn select(&self, selector: &KeyedPath) -> Result<Vec<CellRef>, SelectError> {
        let Some(attr) = selector.target_attr() else {
            return Err(SelectError::Unsupported {
                selector: selector.as_str().to_owned(),
                reason: "cell selector must end with /@attr".to_owned(),
            });
        };
        let nodes = selector.resolve_node_paths(self);
        Ok(nodes
            .into_iter()
            .map(|np| CellRef::document_attr(np, attr))
            .collect())
    }

    fn read(&self, cell: &CellRef) -> Option<TypedValue> {
        get_node_by_indices(&self.root, &cell.node_path)?
            .attributes
            .get(&cell.attr)
            .cloned()
    }

    fn write(&mut self, cell: &CellRef, value: Option<TypedValue>) -> Result<(), WriteError> {
        let Some(node) = get_node_by_indices_mut(&mut self.root, &cell.node_path) else {
            return Err(WriteError::Failed {
                target: cell.key.clone(),
                reason: "node path no longer exists".to_owned(),
            });
        };
        match value {
            Some(v) => {
                node.attributes.insert(cell.attr.clone(), v);
            }
            None => {
                node.attributes.remove(&cell.attr);
            }
        }
        Ok(())
    }

    fn structural(&mut self, op: &PlannedStructuralOp) -> Result<StructuralOutcome, WriteError> {
        match op.op {
            PatchOpKind::Upsert => {
                let raw = op.value.as_ref().ok_or_else(|| WriteError::Failed {
                    target: op.selector.as_str().to_owned(),
                    reason: "upsert missing node value".to_owned(),
                })?;
                let new_node = data_node_from_patch_json(raw).map_err(|e| WriteError::Failed {
                    target: op.selector.as_str().to_owned(),
                    reason: e.to_string(),
                })?;
                let existing = op.selector.resolve_node_paths(self);
                if existing.is_empty() {
                    let Some(parent_path) = op.selector.parent_node_path() else {
                        return Ok(StructuralOutcome::NoMatch);
                    };
                    let parents = parent_path.resolve_node_paths(self);
                    if parents.is_empty() {
                        return Ok(StructuralOutcome::NoMatch);
                    }
                    let count = parents.len();
                    for p in &parents {
                        if let Some(parent) = get_node_by_indices_mut(&mut self.root, p) {
                            parent.children.push(new_node.clone());
                        }
                    }
                    let appended_key = node_identity_key(&new_node)
                        .map(|k| (parent_path.canonical_key().to_owned(), k));
                    Ok(StructuralOutcome::Applied {
                        matched: count,
                        transform: format!("upsert-insert <{}>", new_node.tag),
                        appended_key,
                        removed_subtree: false,
                    })
                } else {
                    for p in &existing {
                        if let Some(node) = get_node_by_indices_mut(&mut self.root, p) {
                            node.tag = new_node.tag.clone();
                            if !new_node.children.is_empty() {
                                node.children = new_node.children.clone();
                            }
                        }
                    }
                    let mut cell_updates = Vec::new();
                    for np in &existing {
                        for (attr_name, val) in &new_node.attributes {
                            cell_updates.push((
                                CellRef::document_attr(np.clone(), attr_name.clone()),
                                attr_name.clone(),
                                val.clone(),
                            ));
                        }
                    }
                    Ok(StructuralOutcome::ExistingUpsert {
                        matched_count: existing.len(),
                        cell_updates,
                    })
                }
            }
            PatchOpKind::Append | PatchOpKind::Prepend => {
                let raw = op.value.as_ref().ok_or_else(|| WriteError::Failed {
                    target: op.selector.as_str().to_owned(),
                    reason: format!("{} missing node value", op.op),
                })?;
                let new_node = data_node_from_patch_json(raw).map_err(|e| WriteError::Failed {
                    target: op.selector.as_str().to_owned(),
                    reason: e.to_string(),
                })?;
                let matches = op.selector.resolve_node_paths(self);
                if matches.is_empty() {
                    return Ok(StructuralOutcome::NoMatch);
                }
                let count = matches.len();
                for p in &matches {
                    if let Some(parent) = get_node_by_indices_mut(&mut self.root, p) {
                        if op.op == PatchOpKind::Append {
                            parent.children.push(new_node.clone());
                        } else {
                            parent.children.insert(0, new_node.clone());
                        }
                    }
                }
                let appended_key = node_identity_key(&new_node)
                    .map(|k| (op.selector.canonical_key().to_owned(), k));
                Ok(StructuralOutcome::Applied {
                    matched: count,
                    transform: format!("{} <{}>", op.op, new_node.tag),
                    appended_key,
                    removed_subtree: false,
                })
            }
            PatchOpKind::InsertBefore | PatchOpKind::InsertAfter => {
                let raw = op.value.as_ref().ok_or_else(|| WriteError::Failed {
                    target: op.selector.as_str().to_owned(),
                    reason: format!("{} missing node value", op.op),
                })?;
                let new_node = data_node_from_patch_json(raw).map_err(|e| WriteError::Failed {
                    target: op.selector.as_str().to_owned(),
                    reason: e.to_string(),
                })?;
                let mut matches = op.selector.resolve_node_paths(self);
                if matches.is_empty() {
                    return Ok(StructuralOutcome::NoMatch);
                }
                let count = matches.len();
                matches.sort_by(|a, b| b.cmp(a));
                for p in &matches {
                    if let Some((&child_idx, parent_path)) = p.split_last() {
                        if let Some(parent) = get_node_by_indices_mut(&mut self.root, parent_path) {
                            let idx = if op.op == PatchOpKind::InsertBefore {
                                child_idx
                            } else {
                                child_idx + 1
                            };
                            parent
                                .children
                                .insert(idx.min(parent.children.len()), new_node.clone());
                        }
                    }
                }
                Ok(StructuralOutcome::Applied {
                    matched: count,
                    transform: format!("{} <{}>", op.op, new_node.tag),
                    appended_key: None,
                    removed_subtree: false,
                })
            }
            PatchOpKind::Remove => {
                let mut matches = op.selector.resolve_node_paths(self);
                if matches.is_empty() {
                    return Ok(StructuralOutcome::NoMatch);
                }
                let count = matches.len();
                matches.sort_by(|a, b| b.cmp(a));
                for p in &matches {
                    if let Some((&child_idx, parent_path)) = p.split_last() {
                        if let Some(parent) = get_node_by_indices_mut(&mut self.root, parent_path) {
                            if child_idx < parent.children.len() {
                                parent.children.remove(child_idx);
                            }
                        }
                    }
                }
                Ok(StructuralOutcome::Applied {
                    matched: count,
                    transform: "remove".to_owned(),
                    appended_key: None,
                    removed_subtree: true,
                })
            }
            other => Err(WriteError::UnsupportedOp {
                op: other.to_string(),
                target: op.selector.as_str().to_owned(),
                reason: "not a structural operation".to_owned(),
            }),
        }
    }
}

/// Compiles `patches` targeting `target_vpath` into a cacheable [`PatchPlan`].
pub(crate) fn build_patch_plan(
    target_vpath: &VPath,
    patches: &[ModPatch],
    loaded_mods: &BTreeSet<String>,
    game_build: Option<&str>,
) -> (PatchPlan, Vec<Diagnostic>) {
    let mut diagnostics = Vec::new();
    let mut structural: Vec<PlannedStructuralOp> = Vec::new();
    let mut cell_map: BTreeMap<String, (KeyedPath, Vec<PlannedContribution>)> = BTreeMap::new();

    // Digest inputs deterministically (target + mod load order + canonical patch JSON).
    let mut hasher = Sha256::new();
    hasher.update(PATCH_PLAN_SCHEMA.as_bytes());
    hasher.update(b"\0");
    hasher.update(target_vpath.as_str().as_bytes());
    hasher.update(b"\0");

    let mut file_exclusive_owner: Option<String> = None;
    let mut file_patchers: BTreeSet<String> = BTreeSet::new();
    let mut op_seq: u32 = 0;

    for (p_idx, patch) in patches.iter().enumerate() {
        let loc = patch.source_location.as_deref();
        if let Some(ref owner) = file_exclusive_owner {
            if owner != &patch.mod_id {
                diagnostics.push(make_plan_e209(
                    owner,
                    &patch.mod_id,
                    target_vpath.as_str(),
                    "patch file marked exclusive=true",
                    loc,
                ));
                continue;
            }
        }
        if patch.document.exclusive {
            if let Some(earlier) = file_patchers
                .iter()
                .find(|m| m.as_str() != patch.mod_id)
                .cloned()
            {
                diagnostics.push(make_plan_e209(
                    &earlier,
                    &patch.mod_id,
                    target_vpath.as_str(),
                    "exclusive=true patch conflicts with earlier mod patching the same file",
                    loc,
                ));
                file_exclusive_owner = Some(patch.mod_id.clone());
                continue;
            }
            file_exclusive_owner = Some(patch.mod_id.clone());
        }
        file_patchers.insert(patch.mod_id.clone());

        hasher.update((p_idx as u32).to_le_bytes());
        hasher.update(patch.mod_id.as_bytes());
        hasher.update(b"\0");
        if let Ok(bytes) = serde_json::to_vec(&patch.document) {
            hasher.update((bytes.len() as u64).to_le_bytes());
            hasher.update(&bytes);
        }

        for op in &patch.document.operations {
            // Static guard pruning when the guard is already provably false without target state.
            if let Some(ref guard) = op.when {
                if !guard.eval_symbolic(loaded_mods, game_build).may_execute() {
                    continue;
                }
            }

            let is_structural = match op.op {
                PatchOpKind::Append
                | PatchOpKind::Prepend
                | PatchOpKind::InsertBefore
                | PatchOpKind::InsertAfter
                | PatchOpKind::Upsert => true,
                PatchOpKind::Remove => op.path.target_attr().is_none(),
                _ => false,
            };

            if is_structural {
                structural.push(PlannedStructuralOp {
                    mod_id: patch.mod_id.clone(),
                    load_index: p_idx as u32,
                    op: op.op,
                    selector: op.path.clone(),
                    value: op.value.clone(),
                    expect_matches: op.expect_matches,
                    on_missing: op.on_missing,
                    exclusive: op.exclusive,
                    when: op.when.clone(),
                    comment: op.comment.clone(),
                    source_location: patch.source_location.clone(),
                });
                continue;
            }

            // Expand `merge_attrs` into per-attribute strong overrides on `<path>/@<attr>`.
            if op.op == PatchOpKind::MergeAttrs {
                if let Some(ref raw) = op.value {
                    if let Some(obj) = raw.as_object() {
                        for (attr_name, attr_val) in obj {
                            let full_raw = format!("{}/@{attr_name}", op.path.canonical_key());
                            let Ok(attr_path) = KeyedPath::parse(&full_raw) else {
                                continue;
                            };
                            op_seq = op_seq.saturating_add(1);
                            let key = attr_path.canonical_key().to_owned();
                            let entry = cell_map
                                .entry(key)
                                .or_insert_with(|| (attr_path, Vec::new()));
                            entry.1.push(PlannedContribution {
                                mod_id: patch.mod_id.clone(),
                                load_index: p_idx as u32,
                                op_seq,
                                source_op: Some(PatchOpKind::MergeAttrs),
                                op: PlannedOp::Override {
                                    value: attr_val.clone(),
                                    priority: 0,
                                    weak: false,
                                },
                                value_type: op.value_type,
                                expect_matches: op.expect_matches,
                                on_missing: op.on_missing,
                                exclusive: op.exclusive,
                                when: op.when.clone(),
                                comment: op.comment.clone(),
                                source_location: patch.source_location.clone(),
                            });
                        }
                    }
                }
                continue;
            }

            let planned_op = match op.op {
                PatchOpKind::Set => PlannedOp::Override {
                    value: op.value.clone().unwrap_or(serde_json::Value::Null),
                    priority: 0,
                    weak: false,
                },
                PatchOpKind::SetIfDefault => PlannedOp::Override {
                    value: op.value.clone().unwrap_or(serde_json::Value::Null),
                    priority: 0,
                    weak: true,
                },
                PatchOpKind::Remove => PlannedOp::Remove,
                PatchOpKind::Add => {
                    PlannedOp::Add(op.value.clone().unwrap_or(serde_json::Value::Null))
                }
                PatchOpKind::Multiply => {
                    PlannedOp::Multiply(op.value.clone().unwrap_or(serde_json::Value::Null))
                }
                PatchOpKind::Clamp => PlannedOp::Clamp {
                    min: op.min,
                    max: op.max,
                },
                _ => continue,
            };

            op_seq = op_seq.saturating_add(1);
            let key = op.path.canonical_key().to_owned();
            let entry = cell_map
                .entry(key)
                .or_insert_with(|| (op.path.clone(), Vec::new()));
            entry.1.push(PlannedContribution {
                mod_id: patch.mod_id.clone(),
                load_index: p_idx as u32,
                op_seq,
                source_op: Some(op.op),
                op: planned_op,
                value_type: op.value_type,
                expect_matches: op.expect_matches,
                on_missing: op.on_missing,
                exclusive: op.exclusive,
                when: op.when.clone(),
                comment: op.comment.clone(),
                source_location: patch.source_location.clone(),
            });
        }
    }

    let digest = hasher.finalize();
    let mut digest_hex = String::with_capacity(64);
    for b in digest {
        let _ = fmt::Write::write_fmt(&mut digest_hex, format_args!("{b:02x}"));
    }

    let cells = cell_map
        .into_values()
        .map(|(selector, contributions)| PlannedCell {
            selector,
            contributions,
        })
        .collect();

    (
        PatchPlan {
            schema: PATCH_PLAN_SCHEMA.to_owned(),
            target: target_vpath.clone(),
            inputs_digest: digest_hex,
            structural,
            cells,
        },
        diagnostics,
    )
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn node_identity_key(node: &DataNode) -> Option<String> {
    for attr in ["id", "name", "key"] {
        if let Some(val) = node.attributes.get(attr) {
            return Some(format!("{}[@{attr}='{}']", node.tag, val.display_compact()));
        }
    }
    None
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

fn format_override_label(op_kind: PatchOpKind, attr_name: &str, after_str: &str) -> String {
    match op_kind {
        PatchOpKind::MergeAttrs => format!("merge_attrs({attr_name}={after_str})"),
        PatchOpKind::Upsert => format!("upsert({attr_name}={after_str})"),
        PatchOpKind::SetIfDefault => format!("set_if_default({after_str})"),
        _ => format!("={after_str}"),
    }
}

fn check_not_removed(
    removed_subtrees: &[(String, KeyedPath)],
    mod_id: &str,
    path: &KeyedPath,
    target_vpath: &str,
    loc: Option<&str>,
    diagnostics: &mut Vec<Diagnostic>,
) -> bool {
    for (remover, removed_path) in removed_subtrees {
        if remover != mod_id && path.is_same_or_descendant_of(removed_path) {
            let mut diag = Diagnostic::new(
                ErrorCode::FxE216,
                Severity::Warning,
                format!("Patch in '{mod_id}' targets '{path}' removed earlier by '{remover}'"),
                vec![remover.clone(), mod_id.to_owned()],
                format!(
                    "Mod '{remover}' removed subtree '{removed_path}' from '{target_vpath}', so mod '{mod_id}' cannot patch '{path}' (skipped cleanly)."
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

#[allow(clippy::too_many_arguments)]
fn check_op_ownership(
    exclusive_claims: &mut Vec<(u32, String, KeyedPath)>,
    touches: &mut Vec<(u32, String, KeyedPath)>,
    load_index: u32,
    mod_id: &str,
    path: &KeyedPath,
    exclusive: bool,
    loc: Option<&str>,
    diagnostics: &mut Vec<Diagnostic>,
) -> bool {
    for (_, owner, claim_path) in exclusive_claims.iter() {
        if owner != mod_id && path.overlaps(claim_path) {
            diagnostics.push(make_plan_e209(
                owner,
                mod_id,
                path.as_str(),
                &format!("operation exclusive=true on '{claim_path}'"),
                loc,
            ));
            return false;
        }
    }
    if exclusive {
        for (earlier_idx, earlier, prev_path) in touches.iter() {
            if *earlier_idx <= load_index && earlier != mod_id && path.overlaps(prev_path) {
                diagnostics.push(make_plan_e209(
                    earlier,
                    mod_id,
                    path.as_str(),
                    &format!("exclusive=true claimed after '{earlier}' touched '{prev_path}'"),
                    loc,
                ));
                exclusive_claims.push((load_index, mod_id.to_owned(), path.clone()));
                return false;
            }
        }
        exclusive_claims.push((load_index, mod_id.to_owned(), path.clone()));
    }
    touches.push((load_index, mod_id.to_owned(), path.clone()));
    true
}

#[allow(clippy::too_many_arguments)]
fn check_bounds(
    matched: usize,
    expect_matches: usize,
    on_missing: OnMissing,
    mod_id: &str,
    op_kind: PatchOpKind,
    path: &KeyedPath,
    target_vpath: &str,
    loc: Option<&str>,
    diagnostics: &mut Vec<Diagnostic>,
) -> bool {
    if matched == 0 {
        match on_missing {
            OnMissing::Skip => return false,
            OnMissing::Warn | OnMissing::Error => {
                let sev = if on_missing == OnMissing::Warn {
                    Severity::Warning
                } else {
                    Severity::Error
                };
                let mut diag = Diagnostic::new(
                    ErrorCode::FxE214,
                    sev,
                    format!("Patch op '{op_kind}' in '{mod_id}' matched zero targets at '{path}'"),
                    vec![mod_id.to_owned()],
                    format!("Selector '{path}' in '{target_vpath}' matched 0 targets."),
                    "Verify the selector path or set `on_missing: \"skip\"` if optional.",
                );
                if let Some(l) = loc {
                    diag = diag.with_location(l);
                }
                diagnostics.push(diag);
                return false;
            }
        }
    }
    if expect_matches > 0 && matched != expect_matches {
        let mut diag = Diagnostic::new(
            ErrorCode::FxE215,
            Severity::Error,
            format!(
                "Patch op '{op_kind}' in '{mod_id}' matched {matched} targets, expected {expect_matches}"
            ),
            vec![mod_id.to_owned()],
            format!(
                "Selector '{path}' in '{target_vpath}' matched {matched} targets instead of expected {expect_matches}."
            ),
            "Tighten the selector predicate or set `expect_matches: 0` to allow multiple matches.",
        );
        if let Some(l) = loc {
            diag = diag.with_location(l);
        }
        diagnostics.push(diag);
        return false;
    }
    true
}

fn make_plan_e209(
    owner: &str,
    challenger: &str,
    target: &str,
    reason: &str,
    loc: Option<&str>,
) -> Diagnostic {
    let mut diag = Diagnostic::new(
        ErrorCode::FxE209,
        Severity::Error,
        format!("Exclusive patch conflict on '{target}' between '{owner}' and '{challenger}'"),
        vec![owner.to_owned(), challenger.to_owned()],
        format!("Mod '{challenger}' conflicts with '{owner}' on '{target}': {reason}."),
        "Disable one of the conflicting mods or remove the exclusive claim.",
    );
    if let Some(l) = loc {
        diag = diag.with_location(l);
    }
    diag
}

fn make_plan_e202(
    mod_id: &str,
    op_kind: PatchOpKind,
    path: &KeyedPath,
    reason: &str,
    loc: Option<&str>,
) -> Diagnostic {
    make_plan_e202_str(mod_id, op_kind, path.as_str(), reason, loc)
}

fn make_plan_e202_str(
    mod_id: &str,
    op_kind: PatchOpKind,
    target: &str,
    reason: &str,
    loc: Option<&str>,
) -> Diagnostic {
    let mut diag = Diagnostic::new(
        ErrorCode::FxE202,
        Severity::Error,
        format!("Type mismatch for '{op_kind}' in '{mod_id}' at '{target}'"),
        vec![mod_id.to_owned()],
        reason.to_owned(),
        "Ensure the patch operand matches the target attribute type.",
    );
    if let Some(l) = loc {
        diag = diag.with_location(l);
    }
    diag
}

fn write_err_diag(
    mod_id: &str,
    op_kind: PatchOpKind,
    path: &KeyedPath,
    err: &WriteError,
    loc: Option<&str>,
) -> Diagnostic {
    write_err_diag_str(mod_id, op_kind, path.as_str(), err, loc)
}

fn write_err_diag_str(
    mod_id: &str,
    op_kind: PatchOpKind,
    target: &str,
    err: &WriteError,
    loc: Option<&str>,
) -> Diagnostic {
    let code = match err {
        WriteError::TypeMismatch { .. } => ErrorCode::FxE202,
        WriteError::UnsupportedOp { .. } | WriteError::Failed { .. } => ErrorCode::FxE201,
    };
    let mut diag = Diagnostic::new(
        code,
        Severity::Error,
        format!("Patch op '{op_kind}' in '{mod_id}' failed at '{target}'"),
        vec![mod_id.to_owned()],
        err.to_string(),
        "Check that the patch operation is valid for this target type.",
    );
    if let Some(l) = loc {
        diag = diag.with_location(l);
    }
    diag
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::patch::{PatchDocument, PatchEngine};

    fn sample_doc() -> DataDocument {
        let sword = DataNode::new("Weapon")
            .with_attr("id", TypedValue::String("sword_iron".into()))
            .with_attr("base_price", TypedValue::I32(25))
            .with_attr("weight", TypedValue::F32(4.0))
            .with_attr("label", TypedValue::String("Original Game Label".into()))
            .with_attr("offset", TypedValue::Vec3([1.0, 2.0, 3.0]));

        let root = DataNode::new("Items").with_child(sword);
        DataDocument::new(root)
    }

    fn mod_patch(mod_id: &str, ops: serde_json::Value) -> ModPatch {
        let doc = PatchDocument::from_json_value(
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": ops,
            }),
            mod_id,
            None,
        )
        .unwrap();
        ModPatch {
            mod_id: mod_id.to_owned(),
            document: doc,
            source_location: None,
        }
    }

    #[test]
    fn plan_round_trip_and_apply_matches_direct_patch_engine() {
        let target = VPath::new("Media/Data/Items.bxml").unwrap();
        let base = sample_doc();
        let patches = vec![
            mod_patch(
                "starter_gear",
                json!([
                    { "op": "set_if_default", "path": "Items/Weapon[@id='sword_iron']/@base_price", "value": 30 },
                    { "op": "add", "path": "Items/Weapon[@id='sword_iron']/@base_price", "value": 10 },
                    { "op": "add", "path": "Items/Weapon[@id='sword_iron']/@offset", "value": [1.0, 0.5, -1.0] }
                ]),
            ),
            mod_patch(
                "economy_mod",
                json!([
                    { "op": "multiply", "path": "Items/Weapon[@id='sword_iron']/@base_price", "value": 1.2 },
                    { "op": "clamp", "path": "Items/Weapon[@id='sword_iron']/@base_price", "min": 10, "max": 60 },
                    { "op": "set", "path": "Items/Weapon[@id='sword_iron']/@label", "value": "Fine Iron Sword" },
                    { "op": "append", "path": "Items", "value": { "tag": "Weapon", "attrs": { "id": "dagger", "base_price": 15 } } }
                ]),
            ),
        ];
        let loaded: BTreeSet<String> = ["starter_gear", "economy_mod"]
            .into_iter()
            .map(str::to_owned)
            .collect();

        let direct = PatchEngine::apply_to_document(&target, &base, &patches, &loaded, None);
        let (plan, plan_diags) = PatchEngine::plan(&target, &patches, &loaded, None);
        assert!(plan_diags.is_empty(), "{plan_diags:?}");
        assert_eq!(plan.schema, PATCH_PLAN_SCHEMA);
        assert!(plan.inputs_digest_bytes().is_some());

        // Plan serializes cleanly to JSON (zero game bytes) and round-trips losslessly.
        let json_str = serde_json::to_string_pretty(&plan).unwrap();
        assert!(
            !json_str.contains("Original Game Label"),
            "plan must contain no game bytes"
        );
        let reparsed: PatchPlan = serde_json::from_str(&json_str).unwrap();
        assert_eq!(reparsed, plan);

        let via_plan = reparsed.apply_to_document(&base, &loaded, None);
        assert_eq!(via_plan.document, direct.document);
        assert_eq!(
            via_plan
                .diagnostics
                .iter()
                .map(|d| d.code)
                .collect::<Vec<_>>(),
            direct
                .diagnostics
                .iter()
                .map(|d| d.code)
                .collect::<Vec<_>>()
        );
        // (30 + 10) * 1.2 = 48
        let doc = via_plan.document.unwrap();
        assert_eq!(
            doc.root.children[0].attributes.get("base_price"),
            Some(&TypedValue::I32(48))
        );
        assert_eq!(
            doc.root.children[0].attributes.get("label"),
            Some(&TypedValue::String("Fine Iron Sword".into()))
        );
        assert_eq!(doc.root.children.len(), 2);
    }

    #[test]
    fn plan_and_apply_matches_direct_on_conflicts_upserts_and_guards() {
        let target = VPath::new("Media/Data/Items.bxml").unwrap();
        let base = sample_doc();
        let patches = vec![
            mod_patch(
                "mod_a",
                json!([
                    { "op": "set", "path": "Items/Weapon[@id='sword_iron']/@base_price", "value": 20 },
                    { "op": "add", "path": "Items/Weapon[@id='sword_iron']/@label", "value": 5 },
                    { "op": "upsert", "path": "Items/Weapon[@id='sword_iron']", "value": { "tag": "Weapon", "attrs": { "weight": 3.5 } } }
                ]),
            ),
            mod_patch(
                "mod_b",
                json!([
                    {
                        "op": "set",
                        "path": "Items/Weapon[@id='sword_iron']/@base_price",
                        "value": 50,
                        "when": { "attr_equals": { "path": "Items/Weapon[@id='sword_iron']/@base_price", "value": 25 } }
                    }
                ]),
            ),
        ];
        let loaded: BTreeSet<String> = ["mod_a", "mod_b"].into_iter().map(str::to_owned).collect();

        let direct = PatchEngine::apply_to_document(&target, &base, &patches, &loaded, None);
        let (plan, _) = PatchEngine::plan(&target, &patches, &loaded, None);
        let via_plan = plan.apply_to_document(&base, &loaded, None);

        assert_eq!(via_plan.document, direct.document);
        let direct_codes: BTreeSet<ErrorCode> = direct.diagnostics.iter().map(|d| d.code).collect();
        let plan_codes: BTreeSet<ErrorCode> = via_plan.diagnostics.iter().map(|d| d.code).collect();
        assert_eq!(plan_codes, direct_codes);
        assert!(plan_codes.contains(&ErrorCode::FxE202));
        assert!(plan_codes.contains(&ErrorCode::FxE205));
    }
}
