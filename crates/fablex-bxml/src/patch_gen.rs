//! Automated attribute-keyed `.patch.json` synthesizer (`fablex patch-gen`) for `.bxml` and `.str`.
//!
//! Converts a `(base, edited)` pair of structured game data files into a clean, schema-compliant
//! [`PatchDocument`] using **zero positional `[N]` indices**:
//! - Automatically selects minimal unique `@attr='value'` predicate keys across sibling nodes.
//! - Supports `set`, `set_if_default` (`--weak`), composable `add` / `multiply` numeric modes,
//!   `append` / `upsert` (`--prefer-upsert`), and element/attribute `remove`.
//! - Self-verifies every generated [`PatchDocument`] by replaying it through [`PatchEngine`] onto
//!   `base` and confirming the patched output matches `edited` with zero error diagnostics.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use fablex_scene::{
    AttrPredicate, DataDocument, DataNode, KeyedPath, ModPatch, OnMissing, PatchDocument,
    PatchEngine, PatchOpKind, PatchOperation, PathSegment, Severity, TypedValue, ValueType,
    PATCH_SCHEMA_VERSION,
};
use forzatech_formats::{BxmlDocument, FormatError, StrTable};
use serde_json::{json, Map, Number, Value};

use crate::bxml_to_data_document;
use crate::str_target::StrTableTarget;

const PRIORITY_KEY_ATTRS: &[&str] = &["id", "slug", "name", "key", "type", "slot", "tag", "index"];

/// Strategy used when synthesizing changes on numeric (`i32`, `f32`, `vec3`) attributes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum NumericDiffMode {
    /// Emit `set` (or `set_if_default` when `weak = true`).
    #[default]
    Set,
    /// Emit composable `add` (`edited - base`) on numeric attributes that existed in `base`.
    Add,
    /// Emit composable `multiply` (`edited / base`) when `base != 0` and round-trip accurate,
    /// falling back to `set` when non-exact or `base == 0`.
    Multiply,
}

impl NumericDiffMode {
    /// Canonical lowercase name (`"set"`, `"add"`, `"multiply"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Set => "set",
            Self::Add => "add",
            Self::Multiply => "multiply",
        }
    }
}

impl fmt::Display for NumericDiffMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Configuration options controlling `.patch.json` synthesis.
#[derive(Debug, Clone)]
pub struct PatchGenOptions {
    /// Target virtual path written into `PatchDocument.target` (e.g. `Media/Data/Items.bxml`).
    pub target: String,
    /// Strategy for numeric attribute diffs (`set`, `add`, or `multiply`).
    pub numeric_mode: NumericDiffMode,
    /// Emit `set_if_default` instead of `set` for attribute overrides.
    pub weak: bool,
    /// Emit `upsert` instead of `append` for newly added keyed elements.
    pub prefer_upsert: bool,
    /// Mark the generated `PatchDocument` as `exclusive: true`.
    pub exclusive: bool,
    /// Optional `description` field written into the `PatchDocument`.
    pub description: Option<String>,
    /// Replay the synthesized `PatchDocument` onto `base` via `PatchEngine` to guarantee
    /// round-trip equivalence (default `true`).
    pub verify_roundtrip: bool,
}

impl PatchGenOptions {
    /// Creates default options targeting `target` with `verify_roundtrip = true`.
    #[must_use]
    pub fn new(target: impl Into<String>) -> Self {
        Self {
            target: target.into(),
            numeric_mode: NumericDiffMode::Set,
            weak: false,
            prefer_upsert: false,
            exclusive: false,
            description: None,
            verify_roundtrip: true,
        }
    }
}

/// Result returned when `base` and `edited` differ (or `NoChanges` when identical).
#[derive(Debug, Clone, PartialEq)]
pub enum PatchGenOutcome {
    /// `base` and `edited` contain identical logical data (`0` operations required).
    NoChanges,
    /// Synthesized and validated [`PatchDocument`] transforming `base` into `edited`.
    Generated {
        /// Generated `schemas/patch.schema.json`-compliant document.
        document: PatchDocument,
        /// Breakdown of operation counts by [`PatchOpKind`].
        op_counts: BTreeMap<String, usize>,
        /// Whether round-trip replay verification ran and succeeded.
        verified: bool,
    },
}

/// Errors returned during automated `.patch.json` synthesis.
#[derive(Debug)]
pub enum PatchGenError {
    /// Underlying `.bxml` / `.str` conversion failure.
    Format(FormatError),
    /// Invalid target virtual path (`VPath`).
    InvalidTarget {
        /// Raw target string supplied in [`PatchGenOptions`].
        target: String,
        /// Validation failure message.
        reason: String,
    },
    /// Root element tag changed between `base` and `edited` (cannot be expressed as an in-place patch).
    RootTagChanged {
        /// Root tag in `base`.
        base_tag: String,
        /// Root tag in `edited`.
        edited_tag: String,
    },
    /// Sibling elements shared identical tags and attributes, making positional-free disambiguation impossible.
    AmbiguousSibling {
        /// Parent selector path.
        parent_path: String,
        /// Ambiguous child tag.
        tag: String,
    },
    /// `.str` entry lacked a string key (`LSB2` hash-only entry without reverse key).
    UnkeyedStrEntry {
        /// Raw 64-bit FNV/hash of the unkeyed entry.
        key_hash: u64,
    },
    /// Matched sibling elements were reordered; patches can insert and remove elements but
    /// cannot move them.
    SiblingOrderChanged {
        /// Parent selector path whose children were reordered.
        parent_path: String,
    },
    /// Generated patch failed schema validation or round-trip replay check.
    VerificationFailed {
        /// Explanation of what diverged.
        reason: String,
    },
}

impl From<FormatError> for PatchGenError {
    fn from(value: FormatError) -> Self {
        Self::Format(value)
    }
}

impl fmt::Display for PatchGenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Format(err) => write!(f, "format conversion error: {err}"),
            Self::InvalidTarget { target, reason } => {
                write!(f, "invalid patch target VPath '{target}': {reason}")
            }
            Self::RootTagChanged {
                base_tag,
                edited_tag,
            } => write!(
                f,
                "root element tag changed from '<{base_tag}>' to '<{edited_tag}>' (use a VFS asset override instead)"
            ),
            Self::AmbiguousSibling { parent_path, tag } => write!(
                f,
                "cannot uniquely address duplicate sibling '<{tag}>' under '{parent_path}' without positional [N] indexing"
            ),
            Self::UnkeyedStrEntry { key_hash } => write!(
                f,
                ".str entry with hash 0x{key_hash:016x} has no string key name (keyed selector requires '@id')"
            ),
            Self::SiblingOrderChanged { parent_path } => write!(
                f,
                "children of '{parent_path}' were reordered; a patch cannot move existing elements; keep the original order or ship a full asset override"
            ),
            Self::VerificationFailed { reason } => {
                write!(f, "synthesized patch failed self-verification: {reason}")
            }
        }
    }
}

impl std::error::Error for PatchGenError {}

/// Synthesizes an attribute-keyed [`PatchDocument`] from `(base, edited)` `.bxml` documents.
pub fn synthesize_bxml_patch(
    base: &BxmlDocument,
    edited: &BxmlDocument,
    options: &PatchGenOptions,
) -> Result<PatchGenOutcome, PatchGenError> {
    let base_data = bxml_to_data_document(base)?;
    let edited_data = bxml_to_data_document(edited)?;
    synthesize_data_patch(&base_data, &edited_data, options)
}

/// Synthesizes an attribute-keyed [`PatchDocument`] from `(base, edited)` [`DataDocument`]s.
pub fn synthesize_data_patch(
    base: &DataDocument,
    edited: &DataDocument,
    options: &PatchGenOptions,
) -> Result<PatchGenOutcome, PatchGenError> {
    // Validate target VPath upfront even when `base == edited`.
    let _ = parse_validated_target_doc(&options.target)?;

    if base.root == edited.root {
        return Ok(PatchGenOutcome::NoChanges);
    }
    if base.root.tag != edited.root.tag {
        return Err(PatchGenError::RootTagChanged {
            base_tag: base.root.tag.clone(),
            edited_tag: edited.root.tag.clone(),
        });
    }

    let mut ops = Vec::new();
    let root_seg = PathSegment {
        tag: base.root.tag.clone(),
        predicates: Vec::new(),
    };
    diff_node_pair(&base.root, &edited.root, &[root_seg], options, &mut ops)?;

    if ops.is_empty() {
        return Ok(PatchGenOutcome::NoChanges);
    }

    finalize_and_verify_data_patch(base, edited, ops, options)
}

/// Synthesizes an attribute-keyed [`PatchDocument`] from `(base, edited)` `.str` localization tables.
pub fn synthesize_str_patch(
    base: &StrTable,
    edited: &StrTable,
    options: &PatchGenOptions,
) -> Result<PatchGenOutcome, PatchGenError> {
    let probe = parse_validated_target_doc(&options.target)?;

    let mut base_map: BTreeMap<&str, &str> = BTreeMap::new();
    for entry in &base.entries {
        let key = entry.key.as_deref().ok_or(PatchGenError::UnkeyedStrEntry {
            key_hash: entry.key_hash,
        })?;
        base_map.insert(key, entry.value.as_str());
    }

    let mut ops: Vec<PatchOperation> = Vec::new();

    // 1. Removals first for entries absent from `edited`.
    let present_in_edited: BTreeSet<&str> = edited
        .entries
        .iter()
        .map(|e| {
            e.key.as_deref().ok_or(PatchGenError::UnkeyedStrEntry {
                key_hash: e.key_hash,
            })
        })
        .collect::<Result<BTreeSet<&str>, _>>()?;

    for &bkey in base_map.keys() {
        if !present_in_edited.contains(bkey) {
            let path = build_str_entry_path(bkey, false)?;
            ops.push(make_basic_op(PatchOpKind::Remove, path, None, None));
        }
    }

    // 2. Updates and additions in `edited` table order.
    for entry in &edited.entries {
        let key = entry.key.as_deref().ok_or(PatchGenError::UnkeyedStrEntry {
            key_hash: entry.key_hash,
        })?;
        match base_map.get(key) {
            Some(&old_text) if old_text == entry.value => {}
            Some(_) => {
                let op_kind = if options.weak {
                    PatchOpKind::SetIfDefault
                } else {
                    PatchOpKind::Set
                };
                let path = build_str_entry_path(key, true)?;
                ops.push(make_basic_op(
                    op_kind,
                    path,
                    Some(Value::String(entry.value.clone())),
                    None,
                ));
            }
            None => {
                if options.prefer_upsert {
                    let path = build_str_entry_path(key, false)?;
                    ops.push(make_basic_op(
                        PatchOpKind::Upsert,
                        path,
                        Some(json!({
                            "tag": "String",
                            "attrs": { "text": entry.value }
                        })),
                        None,
                    ));
                } else {
                    let container = KeyedPath::parse("Strings")
                        .map_err(|reason| PatchGenError::VerificationFailed { reason })?;
                    ops.push(make_basic_op(
                        PatchOpKind::Append,
                        container,
                        Some(json!({
                            "tag": "String",
                            "attrs": {
                                "id": key,
                                "text": entry.value
                            }
                        })),
                        None,
                    ));
                }
            }
        }
    }

    if ops.is_empty() {
        return Ok(PatchGenOutcome::NoChanges);
    }

    let doc = PatchDocument {
        schema_uri: None,
        schema_version: PATCH_SCHEMA_VERSION,
        target: probe.target,
        operations: ops,
        exclusive: options.exclusive,
        description: options.description.clone(),
    };
    doc.validate()
        .map_err(|(_, reason)| PatchGenError::VerificationFailed { reason })?;

    let mut verified = false;
    if options.verify_roundtrip {
        let mut working = base.clone();
        let loaded: BTreeSet<String> = ["patch_gen_verify".to_owned()].into_iter().collect();
        let patches = vec![ModPatch {
            mod_id: "patch_gen_verify".to_owned(),
            source_location: None,
            document: doc.clone(),
        }];
        let (plan, plan_diags) = PatchEngine::plan(&doc.target, &patches, &loaded, None);
        if let Some(err_d) = plan_diags.iter().find(|d| d.severity == Severity::Error) {
            return Err(PatchGenError::VerificationFailed {
                reason: format!("{}: {}", err_d.code, err_d.why),
            });
        }
        let apply_res = {
            let mut adapter = StrTableTarget::new(&mut working);
            plan.apply(&mut adapter, &loaded, None)
        };
        if let Some(err_d) = apply_res
            .diagnostics
            .iter()
            .find(|d| d.severity == Severity::Error)
        {
            return Err(PatchGenError::VerificationFailed {
                reason: format!("{}: {}", err_d.code, err_d.why),
            });
        }
        let working_map: BTreeMap<Option<&str>, &str> = working
            .entries
            .iter()
            .map(|e| (e.key.as_deref(), e.value.as_str()))
            .collect();
        let edited_map: BTreeMap<Option<&str>, &str> = edited
            .entries
            .iter()
            .map(|e| (e.key.as_deref(), e.value.as_str()))
            .collect();
        if working_map != edited_map {
            return Err(PatchGenError::VerificationFailed {
                reason: "patched .str entries did not match edited .str table".to_owned(),
            });
        }
        verified = true;
    }

    let op_counts = count_ops(&doc);
    Ok(PatchGenOutcome::Generated {
        document: doc,
        op_counts,
        verified,
    })
}

fn parse_validated_target_doc(raw_target: &str) -> Result<PatchDocument, PatchGenError> {
    PatchDocument::from_json_value(
        json!({
            "schema_version": PATCH_SCHEMA_VERSION,
            "target": raw_target,
            "operations": [
                {
                    "op": "remove",
                    "path": "Root/@_probe"
                }
            ]
        }),
        "patch_gen",
        None,
    )
    .map_err(|diag| PatchGenError::InvalidTarget {
        target: raw_target.to_owned(),
        reason: diag.why,
    })
}

fn build_str_entry_path(key: &str, with_text_attr: bool) -> Result<KeyedPath, PatchGenError> {
    let seg = PathSegment {
        tag: "String".to_owned(),
        predicates: vec![AttrPredicate {
            attr: "id".to_owned(),
            value: key.to_owned(),
        }],
    };
    let mut raw = seg.canonical_string();
    if with_text_attr {
        raw.push_str("/@text");
    }
    KeyedPath::parse(&raw).map_err(|reason| PatchGenError::VerificationFailed { reason })
}

fn diff_node_pair(
    base: &DataNode,
    edited: &DataNode,
    node_segments: &[PathSegment],
    options: &PatchGenOptions,
    ops: &mut Vec<PatchOperation>,
) -> Result<(), PatchGenError> {
    // 1. Attribute diffs on this matched element (`remove`, `set`/`set_if_default`/`add`/`multiply`).
    for base_attr in base.attributes.keys() {
        if !edited.attributes.contains_key(base_attr) {
            let attr_path = segments_to_keyed_path(node_segments, Some(base_attr))?;
            ops.push(make_basic_op(PatchOpKind::Remove, attr_path, None, None));
        }
    }

    for (attr_name, edited_val) in &edited.attributes {
        let existing = base.attributes.get(attr_name);
        if existing == Some(edited_val) {
            continue;
        }
        let attr_path = segments_to_keyed_path(node_segments, Some(attr_name))?;
        let op = build_attr_diff_op(attr_path, existing, edited_val, options);
        ops.push(op);
    }

    // 2. Child element diffs: match children between `base.children` and `edited.children` by
    // `(tag, primary_identity)` rather than fragile positional index.
    let base_identities: Vec<ChildIdentity> = base
        .children
        .iter()
        .map(|c| derive_child_identity(c, &base.children))
        .collect();
    let edited_identities: Vec<ChildIdentity> = edited
        .children
        .iter()
        .map(|c| derive_child_identity(c, &edited.children))
        .collect();

    let mut matched_base_to_edited: Vec<Option<usize>> = vec![None; base.children.len()];
    let mut matched_edited_to_base: Vec<Option<usize>> = vec![None; edited.children.len()];

    // Pass A: exact unique key match (`id`/`slug`/`name`/`key` or priority key).
    for (e_idx, e_id) in edited_identities.iter().enumerate() {
        if let Some(ref preds) = e_id.primary_key {
            if let Some((b_idx, _)) = base_identities.iter().enumerate().find(|(bi, b_id)| {
                matched_base_to_edited[*bi].is_none()
                    && b_id.tag == e_id.tag
                    && b_id.primary_key.as_ref() == Some(preds)
            }) {
                matched_base_to_edited[b_idx] = Some(e_idx);
                matched_edited_to_base[e_idx] = Some(b_idx);
            }
        }
    }

    // Pass B: unique shared-attribute signature match (e.g. `TierBonus[@material='iron' and @rank=2]`).
    let parent_path_str = segments_to_string(node_segments);
    for (e_idx, e_child) in edited.children.iter().enumerate() {
        if matched_edited_to_base[e_idx].is_some() {
            continue;
        }
        for (b_idx, b_child) in base.children.iter().enumerate() {
            if matched_base_to_edited[b_idx].is_some() || b_child.tag != e_child.tag {
                continue;
            }
            let shared_preds = shared_unchanged_predicates(b_child, e_child);
            if shared_preds.is_empty() {
                continue;
            }
            let seg = PathSegment {
                tag: e_child.tag.clone(),
                predicates: shared_preds,
            };
            let matching_base: Vec<usize> = base
                .children
                .iter()
                .enumerate()
                .filter(|(bi, bc)| matched_base_to_edited[*bi].is_none() && seg.matches_node(bc))
                .map(|(bi, _)| bi)
                .collect();
            let matching_edited: Vec<usize> = edited
                .children
                .iter()
                .enumerate()
                .filter(|(ei, ec)| matched_edited_to_base[*ei].is_none() && seg.matches_node(ec))
                .map(|(ei, _)| ei)
                .collect();
            if matching_base.as_slice() == [b_idx] && matching_edited.as_slice() == [e_idx] {
                matched_base_to_edited[b_idx] = Some(e_idx);
                matched_edited_to_base[e_idx] = Some(b_idx);
                break;
            }
        }
    }

    // Pass C: single unkeyed container tag match (e.g. `<Weapons>`, `<Stats>`, `<Config>`).
    // Elements that carry a key (`id`, `name`, ...) are never paired with a different key here:
    // a removed `<Weapon id='bow'>` and an added `<Weapon id='katana'>` are a remove plus an add,
    // not an in-place rename.
    for (e_idx, e_child) in edited.children.iter().enumerate() {
        if matched_edited_to_base[e_idx].is_some() || edited_identities[e_idx].primary_key.is_some()
        {
            continue;
        }
        let same_tag_in_base: Vec<usize> = base
            .children
            .iter()
            .enumerate()
            .filter(|(bi, bc)| {
                matched_base_to_edited[*bi].is_none()
                    && bc.tag == e_child.tag
                    && base_identities[*bi].primary_key.is_none()
            })
            .map(|(bi, _)| bi)
            .collect();
        let same_tag_in_edited_unmatched = edited
            .children
            .iter()
            .enumerate()
            .filter(|(ei, ec)| matched_edited_to_base[*ei].is_none() && ec.tag == e_child.tag)
            .count();
        if same_tag_in_base.len() == 1 && same_tag_in_edited_unmatched == 1 {
            let b_idx = same_tag_in_base[0];
            matched_base_to_edited[b_idx] = Some(e_idx);
            matched_edited_to_base[e_idx] = Some(b_idx);
        }
    }

    // Emit `remove` for unmatched base children.
    for (b_idx, b_child) in base.children.iter().enumerate() {
        if matched_base_to_edited[b_idx].is_some() {
            continue;
        }
        let preds = unique_predicates_among_siblings(
            b_child,
            b_idx,
            &base.children,
            None,
            &parent_path_str,
        )?;
        let mut child_segs = node_segments.to_vec();
        child_segs.push(PathSegment {
            tag: b_child.tag.clone(),
            predicates: preds,
        });
        let child_path = segments_to_keyed_path(&child_segs, None)?;
        ops.push(make_basic_op(PatchOpKind::Remove, child_path, None, None));
    }

    // Track surviving + newly appended siblings after Pass 1 structural ops so all Pass 2
    // attribute selectors remain unique against the exact Pass 1 document snapshot!
    let mut surviving_siblings: Vec<DataNode> = base
        .children
        .iter()
        .enumerate()
        .filter(|(bi, _)| matched_base_to_edited[*bi].is_some())
        .map(|(_, c)| c.clone())
        .collect();
    let surviving_base_indices: Vec<usize> = (0..base.children.len())
        .filter(|bi| matched_base_to_edited[*bi].is_some())
        .collect();

    // Patches can insert and remove siblings but cannot move them. If the matched children
    // appear in a different relative order in `edited`, no patch reproduces that order: refuse
    // instead of silently emitting a patch that leaves the old order in place.
    let matched_order: Vec<usize> = matched_edited_to_base.iter().flatten().copied().collect();
    if matched_order.windows(2).any(|w| w[0] > w[1]) {
        return Err(PatchGenError::SiblingOrderChanged {
            parent_path: parent_path_str,
        });
    }

    // Insert all newly added children (in `edited` order) before Pass 2 so Pass 2 selectors for
    // matched nodes are guaranteed not to collide with newly added nodes. A new child that has a
    // matched sibling after it is placed with `insert_before` that sibling, so its position in
    // the patched document matches `edited`; trailing new children are appended (or upserted).
    let mut staged_matched: Vec<(usize, usize)> = Vec::new();
    for (e_idx, e_child) in edited.children.iter().enumerate() {
        if let Some(b_idx) = matched_edited_to_base[e_idx] {
            staged_matched.push((b_idx, e_idx));
            continue;
        }
        let serialized = data_node_to_patch_json(e_child);
        let next_anchor = matched_edited_to_base[e_idx + 1..]
            .iter()
            .flatten()
            .next()
            .copied();
        if let Some(anchor_b_idx) = next_anchor {
            let anchor = &base.children[anchor_b_idx];
            let anchor_pos = surviving_base_indices
                .iter()
                .position(|&x| x == anchor_b_idx)
                .expect("matched base index is in surviving_base_indices");
            let preds = unique_predicates_among_siblings(
                anchor,
                anchor_pos,
                &surviving_siblings,
                None,
                &parent_path_str,
            )?;
            let mut anchor_segs = node_segments.to_vec();
            anchor_segs.push(PathSegment {
                tag: anchor.tag.clone(),
                predicates: preds,
            });
            let anchor_path = segments_to_keyed_path(&anchor_segs, None)?;
            ops.push(make_basic_op(
                PatchOpKind::InsertBefore,
                anchor_path,
                Some(serialized),
                None,
            ));
            surviving_siblings.push(e_child.clone());
            continue;
        }
        if options.prefer_upsert {
            if let Some(key_pred) = primary_single_predicate(e_child) {
                let already_collides = surviving_siblings.iter().any(|sib| {
                    sib.tag == e_child.tag
                        && sib
                            .attributes
                            .get(&key_pred.attr)
                            .is_some_and(|v| v.matches_predicate(&key_pred.value))
                });
                if !already_collides {
                    let mut child_segs = node_segments.to_vec();
                    child_segs.push(PathSegment {
                        tag: e_child.tag.clone(),
                        predicates: vec![key_pred],
                    });
                    let upsert_path = segments_to_keyed_path(&child_segs, None)?;
                    ops.push(make_basic_op(
                        PatchOpKind::Upsert,
                        upsert_path,
                        Some(serialized),
                        None,
                    ));
                    surviving_siblings.push(e_child.clone());
                    continue;
                }
            }
        }
        let parent_path = segments_to_keyed_path(node_segments, None)?;
        ops.push(make_basic_op(
            PatchOpKind::Append,
            parent_path,
            Some(serialized),
            None,
        ));
        surviving_siblings.push(e_child.clone());
    }

    // Now recurse into matched pairs using predicates unique across `surviving_siblings`.
    for (b_idx, e_idx) in staged_matched {
        let b_child = &base.children[b_idx];
        let e_child = &edited.children[e_idx];
        if b_child == e_child {
            continue;
        }
        let surv_pos = surviving_base_indices
            .iter()
            .position(|&x| x == b_idx)
            .expect("matched base index is in surviving_base_indices");
        let preds = unique_predicates_among_siblings(
            b_child,
            surv_pos,
            &surviving_siblings,
            Some(e_child),
            &parent_path_str,
        )?;
        let mut child_segs = node_segments.to_vec();
        child_segs.push(PathSegment {
            tag: b_child.tag.clone(),
            predicates: preds,
        });
        diff_node_pair(b_child, e_child, &child_segs, options, ops)?;
    }

    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ChildIdentity {
    tag: String,
    primary_key: Option<AttrPredicate>,
}

fn derive_child_identity(node: &DataNode, siblings: &[DataNode]) -> ChildIdentity {
    for &key_name in PRIORITY_KEY_ATTRS {
        if let Some(val) = node.attributes.get(key_name) {
            if let Some(text) = predicate_literal(val) {
                let pred = AttrPredicate {
                    attr: key_name.to_owned(),
                    value: text,
                };
                let matches = siblings
                    .iter()
                    .filter(|s| {
                        s.tag == node.tag
                            && s.attributes
                                .get(&pred.attr)
                                .is_some_and(|v| v.matches_predicate(&pred.value))
                    })
                    .count();
                if matches == 1 {
                    return ChildIdentity {
                        tag: node.tag.clone(),
                        primary_key: Some(pred),
                    };
                }
            }
        }
    }
    ChildIdentity {
        tag: node.tag.clone(),
        primary_key: None,
    }
}

fn primary_single_predicate(node: &DataNode) -> Option<AttrPredicate> {
    for &key_name in PRIORITY_KEY_ATTRS {
        if let Some(val) = node.attributes.get(key_name) {
            if let Some(text) = predicate_literal(val) {
                return Some(AttrPredicate {
                    attr: key_name.to_owned(),
                    value: text,
                });
            }
        }
    }
    None
}

fn predicate_literal(val: &TypedValue) -> Option<String> {
    if matches!(val, TypedValue::Vec3(_)) {
        return None;
    }
    let text = val.to_attr_string()?;
    if text.bytes().any(|b| b <= 0x1F || b == 0x7F) || (text.contains('\'') && text.contains('"')) {
        return None;
    }
    Some(text)
}

fn unique_predicates_among_siblings(
    target: &DataNode,
    target_idx: usize,
    siblings: &[DataNode],
    edited_peer: Option<&DataNode>,
    parent_path: &str,
) -> Result<Vec<AttrPredicate>, PatchGenError> {
    let same_tag_indices: Vec<usize> = siblings
        .iter()
        .enumerate()
        .filter(|(_, s)| s.tag == target.tag)
        .map(|(i, _)| i)
        .collect();

    if same_tag_indices.len() <= 1 {
        for &k in &["id", "slug", "name", "key"] {
            if let Some(val) = target.attributes.get(k).and_then(predicate_literal) {
                return Ok(vec![AttrPredicate {
                    attr: k.to_owned(),
                    value: val,
                }]);
            }
        }
        return Ok(Vec::new());
    }

    let mut all_preds: Vec<(AttrPredicate, bool)> = Vec::new();
    let mut seen_attrs: BTreeSet<&str> = BTreeSet::new();
    let is_unchanged = |attr: &str, tv: &TypedValue| -> bool {
        edited_peer.is_none_or(|ep| ep.attributes.get(attr) == Some(tv))
    };

    for &prio in PRIORITY_KEY_ATTRS {
        if let Some(tv) = target.attributes.get(prio) {
            if let Some(val) = predicate_literal(tv) {
                seen_attrs.insert(prio);
                all_preds.push((
                    AttrPredicate {
                        attr: prio.to_owned(),
                        value: val,
                    },
                    is_unchanged(prio, tv),
                ));
            }
        }
    }
    for (attr, tv) in &target.attributes {
        if !seen_attrs.contains(attr.as_str()) && !matches!(tv, TypedValue::F32(_)) {
            if let Some(val) = predicate_literal(tv) {
                seen_attrs.insert(attr.as_str());
                all_preds.push((
                    AttrPredicate {
                        attr: attr.clone(),
                        value: val,
                    },
                    is_unchanged(attr, tv),
                ));
            }
        }
    }
    for (attr, tv) in &target.attributes {
        if !seen_attrs.contains(attr.as_str()) {
            if let Some(val) = predicate_literal(tv) {
                all_preds.push((
                    AttrPredicate {
                        attr: attr.clone(),
                        value: val,
                    },
                    is_unchanged(attr, tv),
                ));
            }
        }
    }

    let matches_only_target = |preds: &[AttrPredicate]| -> bool {
        let seg = PathSegment {
            tag: target.tag.clone(),
            predicates: preds.to_vec(),
        };
        same_tag_indices
            .iter()
            .filter(|&&i| seg.matches_node(&siblings[i]))
            .eq(std::iter::once(&target_idx))
    };

    let search_pool = |pool: &[AttrPredicate]| -> Option<Vec<AttrPredicate>> {
        for pred in pool {
            if matches_only_target(std::slice::from_ref(pred)) {
                return Some(vec![pred.clone()]);
            }
        }
        for i in 0..pool.len() {
            for j in (i + 1)..pool.len() {
                let pair = [pool[i].clone(), pool[j].clone()];
                if matches_only_target(&pair) {
                    return Some(pair.to_vec());
                }
            }
        }
        if !pool.is_empty() && matches_only_target(pool) {
            return Some(pool.to_vec());
        }
        None
    };

    // Prefer selectors constructed purely from unchanged attributes so game patches or
    // upstream mods that tweak the modified field do not break the selector.
    if edited_peer.is_some() {
        let unchanged_pool: Vec<AttrPredicate> = all_preds
            .iter()
            .filter(|(_, unch)| *unch)
            .map(|(p, _)| p.clone())
            .collect();
        if let Some(found) = search_pool(&unchanged_pool) {
            return Ok(found);
        }
    }

    let full_pool: Vec<AttrPredicate> = all_preds.into_iter().map(|(p, _)| p).collect();
    if let Some(found) = search_pool(&full_pool) {
        return Ok(found);
    }

    Err(PatchGenError::AmbiguousSibling {
        parent_path: parent_path.to_owned(),
        tag: target.tag.clone(),
    })
}

fn shared_unchanged_predicates(base_node: &DataNode, edited_node: &DataNode) -> Vec<AttrPredicate> {
    let mut preds = Vec::new();
    for (k, bv) in &base_node.attributes {
        if edited_node.attributes.get(k) == Some(bv) {
            if let Some(lit) = predicate_literal(bv) {
                preds.push(AttrPredicate {
                    attr: k.clone(),
                    value: lit,
                });
            }
        }
    }
    preds
}

fn build_attr_diff_op(
    path: KeyedPath,
    base_val: Option<&TypedValue>,
    edited_val: &TypedValue,
    options: &PatchGenOptions,
) -> PatchOperation {
    let default_set_kind = if options.weak {
        PatchOpKind::SetIfDefault
    } else {
        PatchOpKind::Set
    };

    if let Some(base) = base_val {
        match (options.numeric_mode, base, edited_val) {
            (NumericDiffMode::Add, TypedValue::I32(b), TypedValue::I32(e)) => {
                let delta = i64::from(*e) - i64::from(*b);
                return make_basic_op(
                    PatchOpKind::Add,
                    path,
                    Some(json!(delta)),
                    Some(ValueType::I32),
                );
            }
            (NumericDiffMode::Add, TypedValue::F32(b), TypedValue::F32(e)) => {
                let delta = f64::from(*e) - f64::from(*b);
                if let Some(n) = Number::from_f64(round_f64_clean(delta)) {
                    if ((f64::from(*b) + n.as_f64().unwrap_or(delta)) as f32 - *e).abs() <= 1e-6 {
                        return make_basic_op(
                            PatchOpKind::Add,
                            path,
                            Some(Value::Number(n)),
                            Some(ValueType::F32),
                        );
                    }
                }
            }
            (NumericDiffMode::Add, TypedValue::Vec3(b), TypedValue::Vec3(e)) => {
                let d0 = round_f64_clean(f64::from(e[0]) - f64::from(b[0]));
                let d1 = round_f64_clean(f64::from(e[1]) - f64::from(b[1]));
                let d2 = round_f64_clean(f64::from(e[2]) - f64::from(b[2]));
                if ((f64::from(b[0]) + d0) as f32 - e[0]).abs() <= 1e-6
                    && ((f64::from(b[1]) + d1) as f32 - e[1]).abs() <= 1e-6
                    && ((f64::from(b[2]) + d2) as f32 - e[2]).abs() <= 1e-6
                {
                    return make_basic_op(
                        PatchOpKind::Add,
                        path,
                        Some(json!([d0, d1, d2])),
                        Some(ValueType::Vec3),
                    );
                }
            }
            (NumericDiffMode::Multiply, TypedValue::I32(b), TypedValue::I32(e)) if *b != 0 => {
                let factor = round_f64_clean(f64::from(*e) / f64::from(*b));
                let replayed = (f64::from(*b) * factor).round();
                if replayed >= f64::from(i32::MIN)
                    && replayed <= f64::from(i32::MAX)
                    && (replayed as i32) == *e
                {
                    if let Some(n) = Number::from_f64(factor) {
                        return make_basic_op(
                            PatchOpKind::Multiply,
                            path,
                            Some(Value::Number(n)),
                            Some(ValueType::I32),
                        );
                    }
                }
            }
            (NumericDiffMode::Multiply, TypedValue::F32(b), TypedValue::F32(e))
                if b.abs() > f32::EPSILON =>
            {
                let factor = round_f64_clean(f64::from(*e) / f64::from(*b));
                if ((f64::from(*b) * factor) as f32 - *e).abs() <= 1e-6 {
                    if let Some(n) = Number::from_f64(factor) {
                        return make_basic_op(
                            PatchOpKind::Multiply,
                            path,
                            Some(Value::Number(n)),
                            Some(ValueType::F32),
                        );
                    }
                }
            }
            (NumericDiffMode::Multiply, TypedValue::Vec3(b), TypedValue::Vec3(e))
                if b.iter().all(|lane| lane.abs() > f32::EPSILON) =>
            {
                let f0 = round_f64_clean(f64::from(e[0]) / f64::from(b[0]));
                let f1 = round_f64_clean(f64::from(e[1]) / f64::from(b[1]));
                let f2 = round_f64_clean(f64::from(e[2]) / f64::from(b[2]));
                if ((f64::from(b[0]) * f0) as f32 - e[0]).abs() <= 1e-6
                    && ((f64::from(b[1]) * f1) as f32 - e[1]).abs() <= 1e-6
                    && ((f64::from(b[2]) * f2) as f32 - e[2]).abs() <= 1e-6
                {
                    return make_basic_op(
                        PatchOpKind::Multiply,
                        path,
                        Some(json!([f0, f1, f2])),
                        Some(ValueType::Vec3),
                    );
                }
            }
            _ => {}
        }
    }

    make_basic_op(
        default_set_kind,
        path,
        Some(typed_value_to_patch_json(edited_val)),
        Some(edited_val.value_type()),
    )
}

fn round_f64_clean(v: f64) -> f64 {
    let scaled = (v * 1_000_000.0).round() / 1_000_000.0;
    if (v - scaled).abs() <= 1e-9 {
        scaled
    } else {
        v
    }
}

fn typed_value_to_patch_json(tv: &TypedValue) -> Value {
    match tv {
        TypedValue::I32(i) => Value::Number(Number::from(*i)),
        TypedValue::F32(f) => Number::from_f64(round_f64_clean(f64::from(*f)))
            .map(Value::Number)
            .unwrap_or_else(|| json!(0.0)),
        TypedValue::Bool(b) => Value::Bool(*b),
        TypedValue::String(s) => Value::String(s.clone()),
        TypedValue::Hash(h) => Value::String(format!("0x{h:016x}")),
        TypedValue::Vec3([x, y, z]) => json!([
            round_f64_clean(f64::from(*x)),
            round_f64_clean(f64::from(*y)),
            round_f64_clean(f64::from(*z)),
        ]),
    }
}

fn data_node_to_patch_json(node: &DataNode) -> Value {
    let mut obj = Map::new();
    obj.insert("tag".to_owned(), Value::String(node.tag.clone()));
    if !node.attributes.is_empty() {
        let mut attrs = Map::new();
        for (k, v) in &node.attributes {
            attrs.insert(k.clone(), typed_value_to_patch_json(v));
        }
        obj.insert("attrs".to_owned(), Value::Object(attrs));
    }
    if !node.children.is_empty() {
        let children: Vec<Value> = node.children.iter().map(data_node_to_patch_json).collect();
        obj.insert("children".to_owned(), Value::Array(children));
    }
    Value::Object(obj)
}

fn segments_to_string(segments: &[PathSegment]) -> String {
    segments
        .iter()
        .map(PathSegment::canonical_string)
        .collect::<Vec<_>>()
        .join("/")
}

fn segments_to_keyed_path(
    segments: &[PathSegment],
    attr: Option<&str>,
) -> Result<KeyedPath, PatchGenError> {
    let mut raw = segments_to_string(segments);
    if let Some(a) = attr {
        raw.push_str("/@");
        raw.push_str(a);
    }
    KeyedPath::parse(&raw).map_err(|reason| PatchGenError::VerificationFailed { reason })
}

fn make_basic_op(
    op: PatchOpKind,
    path: KeyedPath,
    value: Option<Value>,
    value_type: Option<ValueType>,
) -> PatchOperation {
    PatchOperation {
        op,
        path,
        value,
        value_from_config: None,
        min: None,
        max: None,
        value_type,
        expect_matches: 1,
        allow_multi_match: false,
        on_missing: OnMissing::Error,
        exclusive: false,
        when: None,
        comment: None,
    }
}

fn finalize_and_verify_data_patch(
    base: &DataDocument,
    edited: &DataDocument,
    operations: Vec<PatchOperation>,
    options: &PatchGenOptions,
) -> Result<PatchGenOutcome, PatchGenError> {
    let probe = parse_validated_target_doc(&options.target)?;
    let doc = PatchDocument {
        schema_uri: None,
        schema_version: PATCH_SCHEMA_VERSION,
        target: probe.target,
        operations,
        exclusive: options.exclusive,
        description: options.description.clone(),
    };
    doc.validate()
        .map_err(|(_, reason)| PatchGenError::VerificationFailed { reason })?;

    let mut verified = false;
    if options.verify_roundtrip {
        let loaded: BTreeSet<String> = ["patch_gen_verify".to_owned()].into_iter().collect();
        let patches = vec![ModPatch {
            mod_id: "patch_gen_verify".to_owned(),
            source_location: None,
            document: doc.clone(),
        }];
        let res = PatchEngine::apply_to_document(&doc.target, base, &patches, &loaded, None);
        if let Some(err_d) = res
            .diagnostics
            .iter()
            .find(|d| d.severity == Severity::Error)
        {
            return Err(PatchGenError::VerificationFailed {
                reason: format!("{}: {}", err_d.code, err_d.why),
            });
        }
        let Some(patched_doc) = res.document else {
            return Err(PatchGenError::VerificationFailed {
                reason: "PatchEngine returned no output document".to_owned(),
            });
        };
        if !nodes_semantically_equal(&patched_doc.root, &edited.root) {
            return Err(PatchGenError::VerificationFailed {
                reason: "replayed DataDocument differed from edited document".to_owned(),
            });
        }
        verified = true;
    }

    let op_counts = count_ops(&doc);
    Ok(PatchGenOutcome::Generated {
        document: doc,
        op_counts,
        verified,
    })
}

/// Compares two nodes including the order of their children (sibling order is meaningful in
/// game data, so a patch that leaves siblings in a different order is not a faithful replay).
fn nodes_semantically_equal(a: &DataNode, b: &DataNode) -> bool {
    a.tag == b.tag
        && a.attributes == b.attributes
        && a.children.len() == b.children.len()
        && a.children
            .iter()
            .zip(&b.children)
            .all(|(ac, bc)| nodes_semantically_equal(ac, bc))
}

fn count_ops(doc: &PatchDocument) -> BTreeMap<String, usize> {
    let mut map = BTreeMap::new();
    for op in &doc.operations {
        *map.entry(op.op.as_str().to_owned()).or_insert(0) += 1;
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use forzatech_formats::{BxmlNode, StrEntry, StrFormatKind};

    fn sample_base_bxml() -> BxmlDocument {
        BxmlDocument::new(
            BxmlNode::new("Items")
                .with_child(
                    BxmlNode::new("Weapon")
                        .with_attr("id", "sword_iron")
                        .with_attr("damage", "25")
                        .with_attr("speed", "1.25")
                        .with_attr("legacy_tag", "drop_me"),
                )
                .with_child(
                    BxmlNode::new("Weapon")
                        .with_attr("id", "bow_oak")
                        .with_attr("damage", "18"),
                )
                .with_child(
                    BxmlNode::new("TierBonus")
                        .with_attr("material", "iron")
                        .with_attr("rank", "1")
                        .with_attr("mult", "1.0"),
                )
                .with_child(
                    BxmlNode::new("TierBonus")
                        .with_attr("material", "iron")
                        .with_attr("rank", "2")
                        .with_attr("mult", "1.2"),
                )
                .with_child(
                    BxmlNode::new("TierBonus")
                        .with_attr("material", "steel")
                        .with_attr("rank", "2")
                        .with_attr("mult", "1.4"),
                ),
        )
    }

    #[test]
    fn synthesizes_and_self_verifies_bxml_patches_across_set_add_multiply_and_upsert() {
        let base = sample_base_bxml();
        let edited = BxmlDocument::new(
            BxmlNode::new("Items")
                .with_child(
                    BxmlNode::new("Weapon")
                        .with_attr("id", "sword_iron")
                        .with_attr("damage", "50")
                        .with_attr("speed", "1.5")
                        .with_attr("rarity", "rare"),
                )
                .with_child(
                    BxmlNode::new("TierBonus")
                        .with_attr("material", "iron")
                        .with_attr("rank", "1")
                        .with_attr("mult", "1.0"),
                )
                .with_child(
                    BxmlNode::new("TierBonus")
                        .with_attr("material", "iron")
                        .with_attr("rank", "2")
                        .with_attr("mult", "1.8"),
                )
                .with_child(
                    BxmlNode::new("TierBonus")
                        .with_attr("material", "steel")
                        .with_attr("rank", "2")
                        .with_attr("mult", "1.4"),
                )
                .with_child(
                    BxmlNode::new("Weapon")
                        .with_attr("id", "katana_master")
                        .with_attr("damage", "75"),
                ),
        );

        for mode in [
            NumericDiffMode::Set,
            NumericDiffMode::Add,
            NumericDiffMode::Multiply,
        ] {
            let mut opts = PatchGenOptions::new("Media/Data/Items.bxml");
            opts.numeric_mode = mode;
            opts.prefer_upsert = true;
            opts.weak = mode == NumericDiffMode::Set;

            let outcome = synthesize_bxml_patch(&base, &edited, &opts).unwrap();
            let PatchGenOutcome::Generated {
                document, verified, ..
            } = outcome
            else {
                panic!("expected Generated for mode {mode:?}");
            };
            assert!(verified);
            for op in &document.operations {
                assert!(
                    !op.path.as_str().contains("[0]") && !op.path.as_str().contains("[1]"),
                    "unexpected positional path: {}",
                    op.path
                );
            }
            assert!(
                document
                    .operations
                    .iter()
                    .any(|o| o.path.as_str().contains("TierBonus[")
                        && o.path.as_str().contains("and"))
            );
        }
    }

    #[test]
    fn synthesizes_and_self_verifies_str_localization_patch() {
        let base = StrTable {
            dialect: StrFormatKind::FstrUtf8,
            version: 1,
            entries: vec![
                StrEntry {
                    key_hash: fablex_scene::fnv1a64("UI_TITLE"),
                    key: Some("UI_TITLE".into()),
                    value: "Fable".into(),
                },
                StrEntry {
                    key_hash: fablex_scene::fnv1a64("OLD_TIP"),
                    key: Some("OLD_TIP".into()),
                    value: "Unused".into(),
                },
            ],
        };
        let edited = StrTable {
            dialect: StrFormatKind::FstrUtf8,
            version: 1,
            entries: vec![
                StrEntry {
                    key_hash: fablex_scene::fnv1a64("UI_TITLE"),
                    key: Some("UI_TITLE".into()),
                    value: "Fable: Heroes of Albion".into(),
                },
                StrEntry {
                    key_hash: fablex_scene::fnv1a64("NEW_QUEST"),
                    key: Some("NEW_QUEST".into()),
                    value: "Find the Guild Seal".into(),
                },
            ],
        };

        let mut opts = PatchGenOptions::new("Media/Text/en-US.str");
        opts.prefer_upsert = true;
        let outcome = synthesize_str_patch(&base, &edited, &opts).unwrap();
        let PatchGenOutcome::Generated {
            document, verified, ..
        } = outcome
        else {
            panic!("expected Generated");
        };
        assert!(verified);
        assert_eq!(document.operations.len(), 3);
    }

    #[test]
    fn identical_documents_produce_no_changes_and_invalid_target_errors() {
        let base = sample_base_bxml();
        let opts = PatchGenOptions::new("Media/Data/Items.bxml");
        assert_eq!(
            synthesize_bxml_patch(&base, &base, &opts).unwrap(),
            PatchGenOutcome::NoChanges
        );

        let bad_opts = PatchGenOptions::new("../escape/Items.bxml");
        assert!(matches!(
            synthesize_bxml_patch(&base, &base, &bad_opts),
            Err(PatchGenError::InvalidTarget { .. })
        ));
    }

    fn loot(ids: &[&str]) -> BxmlDocument {
        let mut root = BxmlNode::new("Loot");
        for id in ids {
            root = root.with_child(BxmlNode::new("Item").with_attr("id", *id));
        }
        BxmlDocument::new(root)
    }

    #[test]
    fn reordering_siblings_is_refused_instead_of_reported_as_no_changes() {
        let opts = PatchGenOptions::new("Media/Data/Loot.bxml");
        let err = synthesize_bxml_patch(&loot(&["a", "b"]), &loot(&["b", "a"]), &opts).unwrap_err();
        assert!(
            matches!(err, PatchGenError::SiblingOrderChanged { .. }),
            "{err}"
        );
    }

    #[test]
    fn new_sibling_inserted_mid_list_keeps_its_position() {
        for prefer_upsert in [false, true] {
            let mut opts = PatchGenOptions::new("Media/Data/Loot.bxml");
            opts.prefer_upsert = prefer_upsert;
            let outcome =
                synthesize_bxml_patch(&loot(&["a", "b"]), &loot(&["a", "x", "y", "b"]), &opts)
                    .unwrap();
            let PatchGenOutcome::Generated {
                document, verified, ..
            } = outcome
            else {
                panic!("expected a patch");
            };
            assert!(verified);
            assert!(document
                .operations
                .iter()
                .all(|op| op.op == PatchOpKind::InsertBefore));
            assert_eq!(document.operations.len(), 2);
        }
    }
}
