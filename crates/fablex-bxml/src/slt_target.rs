//! Bridge converting [`fablex_scene::PatchPlan`] into [`forzatech_formats::SltPatchPlan`]
//! (work order `F-14`).

use fablex_scene::{PatchPlan, PlannedOp};
use forzatech_formats::{
    SltContribution, SltInputValue, SltOp, SltPatchPlan, SltPlanError, SltPlannedCell,
};

/// Converts an engine-agnostic [`PatchPlan`] (`fablex.patch-plan/1`) into an
/// [`SltPatchPlan`] ready for [`forzatech_formats::compile_slt_plan`].
pub fn patch_plan_to_slt_plan(plan: &PatchPlan) -> Result<SltPatchPlan, SltPlanError> {
    let mut cells = Vec::with_capacity(plan.cells.len());
    for cell in &plan.cells {
        let mut contributions = Vec::with_capacity(cell.contributions.len());
        for c in &cell.contributions {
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
                            } else if let Some(f) = n.as_f64() {
                                SltInputValue::Float(f)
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
                PlannedOp::Add(v) => SltOp::Add(v.as_f64().ok_or_else(|| {
                    SltPlanError::TypeMismatch {
                        mod_id: c.mod_id.clone(),
                        table: plan.target.as_str().to_owned(),
                        rowid: 0,
                        column: cell.selector.as_str().to_owned(),
                        reason: "add operand for .slt must be a scalar number".to_owned(),
                    }
                })?),
                PlannedOp::Multiply(v) => SltOp::Multiply(v.as_f64().ok_or_else(|| {
                    SltPlanError::TypeMismatch {
                        mod_id: c.mod_id.clone(),
                        table: plan.target.as_str().to_owned(),
                        rowid: 0,
                        column: cell.selector.as_str().to_owned(),
                        reason: "multiply operand for .slt must be a scalar number".to_owned(),
                    }
                })?),
                PlannedOp::Clamp { min, max } => SltOp::Clamp {
                    min: *min,
                    max: *max,
                },
                PlannedOp::Remove => SltOp::Remove,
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
