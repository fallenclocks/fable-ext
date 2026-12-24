//! What the mods want changed in the game's databases, and working it out against one table copy.

use std::collections::{BTreeMap, BTreeSet};

use fablex_bridge_api::VPath;
use fablex_formats::{compile_slt_plan, SltCellSelector, SltPatchPlan, SltSqlParam};
use fablex_scene::PatchPlan;
use rusqlite::types::Value;

/// Something for the runtime log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// `FX-W217` or `FX-W218` for a patch that does nothing, `None` for information.
    pub code: Option<&'static str>,
    /// What happened, for people.
    pub message: String,
    /// The mods it is about.
    pub mods: Vec<String>,
}

impl Event {
    pub(super) fn info(message: String) -> Self {
        Self {
            code: None,
            message,
            mods: Vec::new(),
        }
    }

    pub(super) fn unchanged(message: String, mods: Vec<String>) -> Self {
        Self {
            code: Some("FX-W217"),
            message,
            mods,
        }
    }

    fn misfit(mod_id: &str, target: &str, why: &str) -> Self {
        Self {
            code: Some("FX-W218"),
            message: format!(
                "The changes of mod '{mod_id}' to '{target}' were skipped, because they do not fit \
                 the game's database: {why}"
            ),
            mods: vec![mod_id.to_owned()],
        }
    }
}

/// The changes to one database file.
#[derive(Debug, Clone)]
pub(super) struct DatabasePlan {
    /// The patches' target, such as `data/game.slt`.
    pub(super) target: String,
    /// The tables the changes are in.
    pub(super) tables: BTreeSet<String>,
    pub(super) mods: Vec<String>,
    plan: SltPatchPlan,
}

/// A new value for one cell.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Cell {
    pub(super) table: String,
    pub(super) rowid: i64,
    pub(super) column: String,
    pub(super) value: Value,
}

/// Turns the patches of every `.slt` target into plans. A mod whose patches a database cannot
/// take is left out, with an event.
pub(super) fn database_plans(
    plans: &BTreeMap<VPath, PatchPlan>,
) -> (Vec<DatabasePlan>, Vec<Event>) {
    let mut out = Vec::new();
    let mut events = Vec::new();
    for (target, plan) in plans {
        let target = target.as_str();
        let mut left_out = BTreeSet::new();
        for id in mods_of(plan) {
            let own = without(plan, |other| other != id);
            let checked = fablex_bxml::patch_plan_to_slt_plan(&own)
                .and_then(|p| tables_of(&p))
                .map_err(|e| e.to_string());
            if let Err(why) = checked {
                events.push(Event::misfit(&id, target, &why));
                left_out.insert(id);
            }
        }
        let kept = without(plan, |id| left_out.contains(id));
        let Ok(plan) = fablex_bxml::patch_plan_to_slt_plan(&kept) else {
            continue; // Each mod converts on its own, so all of them do.
        };
        let tables = tables_of(&plan).unwrap_or_default();
        if tables.is_empty() {
            continue;
        }
        out.push(DatabasePlan {
            target: target.to_owned(),
            tables,
            mods: mods_of(&kept),
            plan,
        });
    }
    (out, events)
}

fn mods_of(plan: &PatchPlan) -> Vec<String> {
    let mut order: Vec<(u32, &str)> = plan
        .cells
        .iter()
        .flat_map(|c| &c.contributions)
        .map(|c| (c.load_index, c.mod_id.as_str()))
        .chain(
            plan.structural
                .iter()
                .map(|s| (s.load_index, s.mod_id.as_str())),
        )
        .collect();
    order.sort_unstable();
    order.dedup();
    order.into_iter().map(|(_, id)| id.to_owned()).collect()
}

fn without(plan: &PatchPlan, leave_out: impl Fn(&str) -> bool) -> PatchPlan {
    let mut plan = plan.clone();
    plan.structural.retain(|s| !leave_out(&s.mod_id));
    for cell in &mut plan.cells {
        cell.contributions.retain(|c| !leave_out(&c.mod_id));
    }
    plan.cells.retain(|c| !c.contributions.is_empty());
    plan
}

fn tables_of(plan: &SltPatchPlan) -> Result<BTreeSet<String>, fablex_formats::SltPlanError> {
    plan.cells
        .iter()
        .map(|c| SltCellSelector::parse(&c.selector).map(|s| s.table))
        .collect()
}

impl DatabasePlan {
    /// Works out the new values against `mirror`, which holds the game's rows of every table.
    /// A mod that does not fit is left out, and the others keep working.
    pub(super) fn compile(&self, mirror: &rusqlite::Connection) -> (Vec<Cell>, Vec<Event>) {
        let mut events = Vec::new();
        let mut kept: Vec<&str> = self.mods.iter().map(String::as_str).collect();
        let mut result = compile_slt_plan(mirror, &self.only(&kept));
        if result.is_err() {
            // Add the mods one at a time in load order, so the message names the right one.
            kept.clear();
            for id in &self.mods {
                kept.push(id);
                if let Err(why) = compile_slt_plan(mirror, &self.only(&kept)) {
                    events.push(Event::misfit(id, &self.target, &why.to_string()));
                    kept.pop();
                }
            }
            result = compile_slt_plan(mirror, &self.only(&kept));
        }
        let Ok(result) = result else {
            return (Vec::new(), events);
        };
        events.extend(result.warnings.into_iter().map(Event::info));
        let cells = result
            .statements
            .into_iter()
            .filter_map(|s| {
                let value = match s.params.into_iter().next()? {
                    SltSqlParam::Int(v) => Value::Integer(v),
                    SltSqlParam::Float(v) => Value::Real(v),
                    SltSqlParam::Text(v) => Value::Text(v),
                };
                Some(Cell {
                    table: s.table,
                    rowid: s.rowid,
                    column: s.column,
                    value,
                })
            })
            .collect();
        (cells, events)
    }

    fn only(&self, mods: &[&str]) -> SltPatchPlan {
        let mut plan = self.plan.clone();
        for cell in &mut plan.cells {
            cell.contributions
                .retain(|c| mods.contains(&c.mod_id.as_str()));
        }
        plan.cells.retain(|c| !c.contributions.is_empty());
        plan
    }

    /// `true` when `file`, as SQLite names it, is this plan's database.
    pub(super) fn is_for(&self, file: &str) -> bool {
        let plain = |s: &str| s.replace('\\', "/").to_lowercase();
        let (file, target) = (plain(file), plain(&self.target));
        let ends = |long: &str, short: &str| {
            long.strip_suffix(short)
                .is_some_and(|rest| rest.is_empty() || rest.ends_with('/'))
        };
        !file.is_empty() && (ends(&file, &target) || ends(&target, &file))
    }
}
