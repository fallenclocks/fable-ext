//! [`PatchTarget`] implementation for ForzaTech / FableExt `.str` localization tables
//! ([`forzatech_formats::StrTable`], work order `F-13`).
//!
//! Supported selectors:
//! - Cell attribute selectors: `String[@id='<key>']/@text` (or `Strings/String[@id='<key>']/@text`)
//! - Entry structural selectors: `String[@id='<key>']` (or `Strings/String[@id='<key>']`) for
//!   `upsert` and `remove`, plus `Strings` for `append` / `prepend`.
//!
//! Because `.str` entries store text values only, numeric operations (`add`, `multiply`, `clamp`)
//! and non-string writes are refused with `FX-E202`.

use fablex_scene::{
    data_node_from_patch_json, fnv1a64, CellRef, KeyedPath, PatchOpKind, PatchTarget,
    PlannedStructuralOp, SelectError, StructuralOutcome, TypedValue, WriteError,
};
use forzatech_formats::{StrEntry, StrTable};

/// Mutable [`PatchTarget`] adapter over a [`StrTable`].
#[derive(Debug)]
pub struct StrTableTarget<'a> {
    table: &'a mut StrTable,
}

impl<'a> StrTableTarget<'a> {
    /// Wraps `table` so a [`fablex_scene::PatchPlan`] can be applied directly to it.
    #[must_use]
    pub fn new(table: &'a mut StrTable) -> Self {
        Self { table }
    }

    /// Returns a shared view of the underlying [`StrTable`].
    #[must_use]
    pub fn table(&self) -> &StrTable {
        self.table
    }
}

fn str_cell_ref(key: &str) -> CellRef {
    CellRef::keyed(format!("str:{key}"), "text")
}

fn key_from_cell(cell: &CellRef) -> Option<&str> {
    if cell.attr != "text" {
        return None;
    }
    cell.key.strip_prefix("str:")
}

/// Parses either `String[@id='<key>']` or `Strings/String[@id='<key>']`.
fn extract_string_key(selector: &KeyedPath) -> Result<&str, String> {
    let seg = match selector.segments.as_slice() {
        [only] if only.tag == "String" => only,
        [root, leaf]
            if root.tag == "Strings" && root.predicates.is_empty() && leaf.tag == "String" =>
        {
            leaf
        }
        _ => {
            return Err(
                "expected 'String[@id=\\'key\\']' or 'Strings/String[@id=\\'key\\']'".to_owned(),
            );
        }
    };
    if seg.predicates.len() != 1 || seg.predicates[0].attr != "id" {
        return Err("String selector requires exactly one '@id=\\'key\\'' predicate".to_owned());
    }
    Ok(seg.predicates[0].value.as_str())
}

fn is_container_selector(selector: &KeyedPath) -> bool {
    matches!(
        selector.segments.as_slice(),
        [only] if only.tag == "Strings" && only.predicates.is_empty()
    )
}

fn extract_node_text(
    node_attrs: &std::collections::BTreeMap<String, TypedValue>,
    selector: &KeyedPath,
) -> Result<String, WriteError> {
    match node_attrs.get("text") {
        Some(TypedValue::String(s)) => Ok(s.clone()),
        Some(other) => Err(WriteError::TypeMismatch {
            target: selector.as_str().to_owned(),
            reason: format!(
                ".str entry '@text' requires a string value, got {}",
                other.value_type()
            ),
        }),
        None => Err(WriteError::Failed {
            target: selector.as_str().to_owned(),
            reason: "String node payload is missing required 'text' attribute".to_owned(),
        }),
    }
}

impl PatchTarget for StrTableTarget<'_> {
    fn select(&self, selector: &KeyedPath) -> Result<Vec<CellRef>, SelectError> {
        let Some(attr) = selector.target_attr() else {
            return Err(SelectError::Unsupported {
                selector: selector.as_str().to_owned(),
                reason: "string table cell selector must end with '/@text'".to_owned(),
            });
        };
        if attr != "text" {
            return Err(SelectError::Unsupported {
                selector: selector.as_str().to_owned(),
                reason: format!(
                    "unsupported attribute '@{attr}' on .str target (expected '@text')"
                ),
            });
        }
        let key = extract_string_key(selector).map_err(|reason| SelectError::Unsupported {
            selector: selector.as_str().to_owned(),
            reason,
        })?;
        let exists = self
            .table
            .entries
            .iter()
            .any(|e| e.key.as_deref() == Some(key));
        if exists {
            Ok(vec![str_cell_ref(key)])
        } else {
            Ok(Vec::new())
        }
    }

    fn read(&self, cell: &CellRef) -> Option<TypedValue> {
        let key = key_from_cell(cell)?;
        self.table
            .entries
            .iter()
            .find(|e| e.key.as_deref() == Some(key))
            .map(|e| TypedValue::String(e.value.clone()))
    }

    fn write(&mut self, cell: &CellRef, value: Option<TypedValue>) -> Result<(), WriteError> {
        let Some(key) = key_from_cell(cell) else {
            return Err(WriteError::Failed {
                target: cell.key.clone(),
                reason: "invalid .str CellRef".to_owned(),
            });
        };
        match value {
            Some(TypedValue::String(text)) => {
                if let Some(entry) = self
                    .table
                    .entries
                    .iter_mut()
                    .find(|e| e.key.as_deref() == Some(key))
                {
                    entry.value = text;
                    Ok(())
                } else {
                    Err(WriteError::Failed {
                        target: cell.key.clone(),
                        reason: format!("string table entry '{key}' not found"),
                    })
                }
            }
            Some(other) => Err(WriteError::TypeMismatch {
                target: cell.key.clone(),
                reason: format!(
                    "cannot write {} value to .str text entry '{key}'",
                    other.value_type()
                ),
            }),
            None => {
                self.table.entries.retain(|e| e.key.as_deref() != Some(key));
                Ok(())
            }
        }
    }

    fn structural(&mut self, op: &PlannedStructuralOp) -> Result<StructuralOutcome, WriteError> {
        match op.op {
            PatchOpKind::Upsert => {
                let key = extract_string_key(&op.selector).map_err(|reason| {
                    WriteError::UnsupportedOp {
                        op: op.op.to_string(),
                        target: op.selector.as_str().to_owned(),
                        reason,
                    }
                })?;
                let raw = op.value.as_ref().ok_or_else(|| WriteError::Failed {
                    target: op.selector.as_str().to_owned(),
                    reason: "upsert missing String node value".to_owned(),
                })?;
                let node = data_node_from_patch_json(raw).map_err(|reason| WriteError::Failed {
                    target: op.selector.as_str().to_owned(),
                    reason,
                })?;
                if node.tag != "String" {
                    return Err(WriteError::UnsupportedOp {
                        op: op.op.to_string(),
                        target: op.selector.as_str().to_owned(),
                        reason: format!(
                            "expected <String> payload for .str upsert, got <{}>",
                            node.tag
                        ),
                    });
                }
                let text = extract_node_text(&node.attributes, &op.selector)?;
                let matched_count = self
                    .table
                    .entries
                    .iter()
                    .filter(|e| e.key.as_deref() == Some(key))
                    .count();
                if matched_count > 0 {
                    Ok(StructuralOutcome::ExistingUpsert {
                        matched_count,
                        cell_updates: vec![(
                            str_cell_ref(key),
                            "text".to_owned(),
                            TypedValue::String(text),
                        )],
                    })
                } else {
                    self.table.entries.push(StrEntry {
                        key_hash: fnv1a64(key),
                        key: Some(key.to_owned()),
                        value: text,
                    });
                    Ok(StructuralOutcome::Applied {
                        matched: 1,
                        transform: format!("upsert-insert String[@id='{key}']"),
                        appended_key: Some(("Strings".to_owned(), format!("id={key}"))),
                        removed_subtree: false,
                    })
                }
            }
            PatchOpKind::Append | PatchOpKind::Prepend => {
                if !is_container_selector(&op.selector) {
                    return Err(WriteError::UnsupportedOp {
                        op: op.op.to_string(),
                        target: op.selector.as_str().to_owned(),
                        reason: "append/prepend on .str requires selector 'Strings'".to_owned(),
                    });
                }
                let raw = op.value.as_ref().ok_or_else(|| WriteError::Failed {
                    target: op.selector.as_str().to_owned(),
                    reason: format!("{} missing String node value", op.op),
                })?;
                let node = data_node_from_patch_json(raw).map_err(|reason| WriteError::Failed {
                    target: op.selector.as_str().to_owned(),
                    reason,
                })?;
                if node.tag != "String" {
                    return Err(WriteError::UnsupportedOp {
                        op: op.op.to_string(),
                        target: op.selector.as_str().to_owned(),
                        reason: format!(
                            "expected <String> payload for .str {}, got <{}>",
                            op.op, node.tag
                        ),
                    });
                }
                let key = match node.attributes.get("id") {
                    Some(TypedValue::String(k)) if !k.is_empty() => k.clone(),
                    _ => {
                        return Err(WriteError::Failed {
                            target: op.selector.as_str().to_owned(),
                            reason:
                                "String payload for append/prepend requires non-empty string 'id'"
                                    .to_owned(),
                        });
                    }
                };
                let text = extract_node_text(&node.attributes, &op.selector)?;
                let entry = StrEntry {
                    key_hash: fnv1a64(&key),
                    key: Some(key.clone()),
                    value: text,
                };
                if op.op == PatchOpKind::Append {
                    self.table.entries.push(entry);
                } else {
                    self.table.entries.insert(0, entry);
                }
                Ok(StructuralOutcome::Applied {
                    matched: 1,
                    transform: format!("{} String[@id='{key}']", op.op),
                    appended_key: Some(("Strings".to_owned(), format!("id={key}"))),
                    removed_subtree: false,
                })
            }
            PatchOpKind::Remove => {
                let key = extract_string_key(&op.selector).map_err(|reason| {
                    WriteError::UnsupportedOp {
                        op: op.op.to_string(),
                        target: op.selector.as_str().to_owned(),
                        reason,
                    }
                })?;
                let before = self.table.entries.len();
                self.table.entries.retain(|e| e.key.as_deref() != Some(key));
                let removed = before - self.table.entries.len();
                if removed == 0 {
                    Ok(StructuralOutcome::NoMatch)
                } else {
                    Ok(StructuralOutcome::Applied {
                        matched: removed,
                        transform: format!("remove String[@id='{key}']"),
                        appended_key: None,
                        removed_subtree: true,
                    })
                }
            }
            other => Err(WriteError::UnsupportedOp {
                op: other.to_string(),
                target: op.selector.as_str().to_owned(),
                reason: format!("'{other}' is not supported on .str localization tables"),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use fablex_scene::{fnv1a64, ErrorCode, ModPatch, PatchDocument, PatchEngine};
    use forzatech_formats::{StrEncoding, StrEntry, StrFormatKind, StrTable};
    use serde_json::json;

    use super::*;

    fn sample_str_table() -> StrTable {
        StrTable {
            dialect: StrFormatKind::FstrUtf8,
            version: 1,
            entries: vec![
                StrEntry {
                    key_hash: fnv1a64("UI_PLAY"),
                    key: Some("UI_PLAY".into()),
                    value: "Play".into(),
                },
                StrEntry {
                    key_hash: fnv1a64("ITEM_SWORD_DESC"),
                    key: Some("ITEM_SWORD_DESC".into()),
                    value: "An iron sword.".into(),
                },
                StrEntry {
                    key_hash: fnv1a64("OBSOLETE_HINT"),
                    key: Some("OBSOLETE_HINT".into()),
                    value: "Old tutorial hint.".into(),
                },
            ],
        }
    }

    fn make_patch(mod_id: &str, ops: serde_json::Value) -> ModPatch {
        let doc = PatchDocument::from_json_value(
            json!({
                "schema_version": 1,
                "target": "Media/Text/en-US.str",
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
    fn two_mods_patch_str_table_set_upsert_remove_and_refuse_numeric_with_e202() {
        let mut table = sample_str_table();
        let patches = vec![
            make_patch(
                "ui_polish",
                json!([
                    { "op": "set_if_default", "path": "String[@id='UI_PLAY']/@text", "value": "Start Adventure" },
                    { "op": "upsert", "path": "String[@id='MOD_GREETING']", "value": { "tag": "String", "attrs": { "text": "Welcome to Albion!" } } },
                    { "op": "remove", "path": "String[@id='OBSOLETE_HINT']" },
                    { "op": "add", "path": "String[@id='ITEM_SWORD_DESC']/@text", "value": 5 }
                ]),
            ),
            make_patch(
                "lore_overhaul",
                json!([
                    { "op": "set", "path": "String[@id='UI_PLAY']/@text", "value": "Begin Quest" },
                    { "op": "upsert", "path": "String[@id='ITEM_SWORD_DESC']", "value": { "tag": "String", "attrs": { "text": "A forged Albion blade." } } }
                ]),
            ),
        ];
        let target_vpath = patches[0].document.target.clone();
        let loaded: BTreeSet<String> = ["ui_polish", "lore_overhaul"]
            .into_iter()
            .map(str::to_owned)
            .collect();

        let (plan, plan_diags) = PatchEngine::plan(&target_vpath, &patches, &loaded, None);
        assert!(plan_diags.is_empty(), "{plan_diags:?}");

        let res = {
            let mut adapter = StrTableTarget::new(&mut table);
            plan.apply(&mut adapter, &loaded, None)
        };

        // Numeric `add` on text must be rejected with FX-E202.
        assert!(
            res.diagnostics.iter().any(|d| d.code == ErrorCode::FxE202),
            "expected FX-E202 for numeric op on .str text: {:?}",
            res.diagnostics
        );

        let expected = StrTable {
            dialect: StrFormatKind::FstrUtf8,
            version: 1,
            entries: vec![
                StrEntry {
                    key_hash: fnv1a64("UI_PLAY"),
                    key: Some("UI_PLAY".into()),
                    value: "Begin Quest".into(),
                },
                StrEntry {
                    key_hash: fnv1a64("ITEM_SWORD_DESC"),
                    key: Some("ITEM_SWORD_DESC".into()),
                    value: "A forged Albion blade.".into(),
                },
                StrEntry {
                    key_hash: fnv1a64("MOD_GREETING"),
                    key: Some("MOD_GREETING".into()),
                    value: "Welcome to Albion!".into(),
                },
            ],
        };
        assert_eq!(table, expected);

        // Serializes cleanly back to FSTR bytes and round-trips identically.
        let bytes = table.to_bytes(StrEncoding::Utf8).unwrap();
        let reparsed = StrTable::from_bytes(&bytes).unwrap();
        assert_eq!(reparsed, expected);
    }
}
