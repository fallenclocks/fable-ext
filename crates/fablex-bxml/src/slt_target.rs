//! Bridge converting [`fablex_scene::PatchPlan`] into [`forzatech_formats::SltPatchPlan`]
//! (work order `F-14`).

use fablex_scene::{OnMissing, PatchPlan, PlannedOp, WhenGuard};
use forzatech_formats::{
    SltContribution, SltInputValue, SltOnMissing, SltOp, SltPatchPlan, SltPlanError, SltPlannedCell,
};

fn unsupported_guard(guard: &WhenGuard) -> Option<&'static str> {
    if guard.attr_equals.is_some() {
        return Some("when.attr_equals requires target data");
    }
    if guard.build_gte.is_some() {
        return Some("when.build_gte requires a verified build");
    }
    guard
        .all
        .iter()
        .chain(&guard.any)
        .flatten()
        .chain(guard.not.as_deref())
        .find_map(unsupported_guard)
}

/// Converts an engine-agnostic [`PatchPlan`] (`fablex.patch-plan/1`) into an
/// [`SltPatchPlan`] ready for [`forzatech_formats::compile_slt_plan`].
///
/// Supply a freshly planned input for the final mod selection. The planner has already
/// pruned false mod-only guards. Structural edits and retained target or build guards
/// reject the entire conversion because the SLT plan cannot express them.
///
/// The compiler enforces each row count and missing-row policy before any update.
/// Explicit scene types are unsupported. Integer overrides retain their signed 64-bit
/// values. Arithmetic operands must fit the safe integer range of binary64.
pub fn patch_plan_to_slt_plan(plan: &PatchPlan) -> Result<SltPatchPlan, SltPlanError> {
    let unsupported = |mod_id: &str, selector: &str, reason: String| SltPlanError::TypeMismatch {
        mod_id: mod_id.to_owned(),
        table: plan.target.as_str().to_owned(),
        rowid: 0,
        column: selector.to_owned(),
        reason,
    };
    if let Some(edit) = plan.structural.first() {
        return Err(unsupported(
            &edit.mod_id,
            edit.selector.as_str(),
            format!(
                "unsupported structural operation '{}' in .slt plan",
                edit.op.as_str()
            ),
        ));
    }
    let mut cells = Vec::with_capacity(plan.cells.len());
    for cell in &plan.cells {
        let mut contributions = Vec::with_capacity(cell.contributions.len());
        for c in &cell.contributions {
            if let Some(reason) = c.when.as_ref().and_then(unsupported_guard) {
                return Err(unsupported(
                    &c.mod_id,
                    cell.selector.as_str(),
                    format!("unsupported .slt guard: {reason}"),
                ));
            }
            let reject =
                |reason: &str| unsupported(&c.mod_id, cell.selector.as_str(), reason.into());
            if c.value_type.is_some() {
                return Err(reject(
                    "explicit value_type is unsupported for .slt columns",
                ));
            }
            let scalar = |v: &serde_json::Value| {
                v.as_f64()
                    .filter(|n| n.abs() <= 9_007_199_254_740_991.0)
                    .ok_or_else(|| reject("expected a scalar in the safe numeric range"))
            };
            let op = match &c.op {
                PlannedOp::Override {
                    value,
                    priority,
                    weak,
                } => {
                    let slt_val = match value {
                        serde_json::Value::Null => SltInputValue::Null,
                        serde_json::Value::Number(n) => {
                            if let Some(i) = n.as_i64() {
                                SltInputValue::Int(i)
                            } else if n.is_f64() {
                                SltInputValue::Float(scalar(value)?)
                            } else {
                                return Err(SltPlanError::TypeMismatch {
                                    mod_id: c.mod_id.clone(),
                                    table: plan.target.as_str().to_owned(),
                                    rowid: 0,
                                    column: cell.selector.as_str().to_owned(),
                                    reason: "numeric operand out of i64/f64 range".to_owned(),
                                });
                            }
                        }
                        serde_json::Value::String(s) => SltInputValue::Text(s.clone()),
                        other => {
                            return Err(SltPlanError::TypeMismatch {
                                mod_id: c.mod_id.clone(),
                                table: plan.target.as_str().to_owned(),
                                rowid: 0,
                                column: cell.selector.as_str().to_owned(),
                                reason: format!(
                                    "unsupported JSON value '{other}' for .slt column (only integers, reals, and text are allowed)"
                                ),
                            });
                        }
                    };
                    SltOp::Override {
                        value: slt_val,
                        priority: *priority,
                        weak: *weak,
                    }
                }
                PlannedOp::Add(v) => SltOp::Add(scalar(v)?),
                PlannedOp::Multiply(v) => SltOp::Multiply(scalar(v)?),
                PlannedOp::Clamp { min, max } => SltOp::Clamp {
                    min: *min,
                    max: *max,
                },
                PlannedOp::Remove => SltOp::Remove,
            };
            let op = if c.expect_matches == 1 && c.on_missing == OnMissing::Error {
                op
            } else {
                SltOp::Matched {
                    expect_matches: c.expect_matches,
                    on_missing: match c.on_missing {
                        OnMissing::Error => SltOnMissing::Error,
                        OnMissing::Warn => SltOnMissing::Warn,
                        OnMissing::Skip => SltOnMissing::Skip,
                    },
                    op: Box::new(op),
                }
            };
            contributions.push(SltContribution {
                mod_id: c.mod_id.clone(),
                load_index: c.load_index,
                op_seq: c.op_seq,
                op,
                exclusive: c.exclusive,
            });
        }
        cells.push(SltPlannedCell {
            selector: cell.selector.as_str().to_owned(),
            contributions,
        });
    }
    Ok(SltPatchPlan {
        schema: plan.schema.clone(),
        target: plan.target.as_str().to_owned(),
        cells,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fablex_scene::{ModPatch, PatchDocument, PatchEngine};
    use serde_json::{json, Value};

    const CELL: &str = "Prices[@id='item']/@cost";

    fn plan(second: Value) -> PatchPlan {
        plan_with_first(Some(json!([{"op":"add", "path":CELL, "value":5}])), second)
    }

    fn plan_with_first(first: Option<Value>, second: Value) -> PatchPlan {
        let patch = |id: &str, ops: Value| ModPatch {
            mod_id: id.into(),
            source_location: None,
            document: PatchDocument::from_json_value(
                json!({"schema_version": 1, "target": "data/prices.slt", "operations": ops}),
                id,
                None,
            )
            .unwrap(),
        };
        let mut patches = Vec::new();
        if let Some(ops) = first {
            patches.push(patch("first", ops));
        }
        patches.push(patch("second", second));
        let loaded = patches.iter().map(|p| p.mod_id.clone()).collect();
        let (plan, diagnostics) =
            PatchEngine::plan(&patches[0].document.target, &patches, &loaded, None);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        plan
    }

    fn assert_rejected(input: &PatchPlan, selector: &str, expected_reason: &str) {
        let err = patch_plan_to_slt_plan(input).unwrap_err();
        let SltPlanError::TypeMismatch {
            mod_id,
            column,
            reason,
            ..
        } = err
        else {
            panic!("unexpected conversion error: {err}");
        };
        assert_eq!(mod_id, "second");
        assert_eq!(column, selector);
        assert!(reason.contains(expected_reason), "{reason}");
    }

    #[test]
    fn slt_retains_explicit_match_policies_per_contribution() {
        let input = plan(json!([
            {"op":"add","path":CELL,"value":2,"expect_matches":2,"on_missing":"warn"},
            {"op":"add","path":CELL,"value":3,"expect_matches":0,"on_missing":"skip"}
        ]));
        let output = patch_plan_to_slt_plan(&input).unwrap();
        let ops = &output.cells[0].contributions;
        assert_eq!(ops[0].op, SltOp::Add(5.0));
        for (index, expected, missing) in [(1, 2, SltOnMissing::Warn), (2, 0, SltOnMissing::Skip)] {
            assert!(
                matches!(&ops[index].op, SltOp::Matched {expect_matches, on_missing, ..}
                if *expect_matches == expected && *on_missing == missing)
            );
        }
    }

    #[test]
    fn slt_rejects_unsupported_types_and_lossy_operands() {
        for (op, reason) in [
            (
                json!({"op":"add","path":CELL,"value":1,"value_type":"i32"}),
                "value_type",
            ),
            (
                json!({"op":"add","path":CELL,"value":9007199254740993_i64}),
                "safe numeric range",
            ),
            (
                json!({"op":"set","path":CELL,"value":u64::MAX}),
                "out of i64",
            ),
        ] {
            assert_rejected(&plan(json!([op])), CELL, reason);
        }
        let input = plan_with_first(None, json!([{"op":"set","path":CELL,"value":i64::MAX}]));
        let output = patch_plan_to_slt_plan(&input).unwrap();
        assert!(matches!(
            output.cells[0].contributions[0].op,
            SltOp::Override {
                value: SltInputValue::Int(i64::MAX),
                ..
            }
        ));
    }

    #[test]
    fn slt_preserves_scalar_contributions_in_order() {
        let input = plan(json!([{"op":"multiply", "path":CELL, "value":2}]));
        let output = patch_plan_to_slt_plan(&input).unwrap();
        assert_eq!(output.cells.len(), 1);
        assert_eq!(output.cells[0].selector, CELL);
        let contributions = &output.cells[0].contributions;
        assert_eq!(contributions.len(), 2);
        assert_eq!(contributions[0].mod_id, "first");
        assert_eq!(contributions[0].op, SltOp::Add(5.0));
        assert_eq!(contributions[1].mod_id, "second");
        assert_eq!(contributions[1].op, SltOp::Multiply(2.0));
    }

    #[test]
    fn slt_rejects_data_dependent_guard() {
        let input = plan(json!([{"op":"multiply", "path":CELL, "value":2,
            "when":{"attr_equals":{"path":CELL,"value":10}}}]));
        assert!(input.cells[0].contributions[1].when.is_some());
        assert_rejected(&input, CELL, "when.attr_equals");
    }

    #[test]
    fn slt_rejects_mixed_structural_and_scalar_plan() {
        let input = plan(json!([{"op":"remove", "path":"Prices/Row[@id='other']"}]));
        assert_eq!(input.structural.len(), 1);
        assert_eq!(input.cells.len(), 1);
        assert_rejected(
            &input,
            "Prices/Row[@id='other']",
            "structural operation 'remove'",
        );
    }

    #[test]
    fn slt_rejects_structural_only_plan() {
        let input = plan_with_first(
            None,
            json!([{"op":"remove", "path":"Prices/Row[@id='other']"}]),
        );
        assert!(input.cells.is_empty());
        assert_rejected(
            &input,
            "Prices/Row[@id='other']",
            "structural operation 'remove'",
        );
    }

    #[test]
    fn slt_rejects_nested_target_and_unverified_build_guards() {
        for (guard, reason) in [
            (
                json!({"all":[{"any":[{"not":{"attr_equals":{"path":CELL,"value":10}}}]}]}),
                "when.attr_equals",
            ),
            (json!({"build_gte":"1.0.0"}), "when.build_gte"),
            (json!({"not":{"build_gte":"2.0.0"}}), "when.build_gte"),
        ] {
            let input = plan(json!([{"op":"add", "path":CELL, "value":2, "when":guard}]));
            assert_rejected(&input, CELL, reason);
        }
    }

    #[test]
    fn slt_preserves_planner_resolved_mod_guards() {
        let input = plan(json!([
            {"op":"add","path":CELL,"value":2,"when":{"mod_loaded":"first"}},
            {"op":"add","path":CELL,"value":9,"when":{"mod_not_loaded":"first"}}
        ]));
        assert_eq!(input.cells[0].contributions.len(), 2);
        assert!(input.cells[0].contributions[1].when.is_some());
        let output = patch_plan_to_slt_plan(&input).unwrap();
        assert_eq!(output.cells[0].contributions.len(), 2);
        assert_eq!(output.cells[0].contributions[1].op, SltOp::Add(2.0));
    }
}
