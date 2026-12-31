//! Target-agnostic `.slt` (SQLite 3) patch-plan compiler (`fablex.patch-plan/1`, work order `F-14`).
//!
//! Resolves every selector to physical `(table, rowid, column)` cells and reads every untouched
//! base value BEFORE computing any writes (Patch Rule 2), then resolves each physical cell
//! with the shared add-before-multiply value law (`BaseOverride -> Additive -> Multiplicative ->
//! Clamp`) and emits parameterized `UPDATE` statements.
//!
//! Allowed SQLite cell values are whole numbers (`i64`), reals (`f64`), and text (`String`).
//! Writing `NULL` (or removing a column value) is explicitly refused with
//! [`SltPlanError::NullWriteRefused`].
//!
//! # Compatibility
//! Plain operations require one row. Use [`SltOp::Matched`] for optional or bulk edits.
//! Exhaustive matches must handle that variant. New struct literals for [`SltCompileResult`]
//! and [`SltSqlStatement`] must include `warnings` and `bindings` respectively. Deserialize
//! source plans and recompile them against the intended database before use. Compiled
//! batches contain old cell values and row identities, and must stay local and intact.
//!
//! Integer seeds and overrides use checked signed 64-bit arithmetic for integral edits.
//! Fractional arithmetic uses binary64 within the safe integer range, rounding once for
//! integer columns. The compiler rejects larger floating operands instead of saturating.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::types::{Assign, ValueRef};
use rusqlite::{params_from_iter, Connection, ToSql};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Expected schema tag for incoming patch plans.
pub const SLT_PATCH_PLAN_SCHEMA: &str = "fablex.patch-plan/1";

/// Typed SQL parameter value emitted by [`compile_slt_plan`].
///
/// Only whole numbers, finite reals, and text are permitted; `NULL` is never emitted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SltSqlParam {
    /// SQLite 64-bit signed integer (`INTEGER`).
    Int(i64),
    /// SQLite finite 64-bit IEEE-754 real (`REAL`).
    Float(f64),
    /// SQLite UTF-8 text (`TEXT`).
    Text(String),
}

impl ToSql for SltSqlParam {
    fn to_sql(&self, a: Assign<'_>) -> rusqlite::Result<()> {
        match self {
            Self::Int(v) => v.to_sql(a),
            Self::Float(v) => v.to_sql(a),
            Self::Text(s) => s.to_sql(a),
        }
    }
}

/// Mod-authored input scalar for an `.slt` override operation.
///
/// Includes [`Self::Null`] solely so the compiler can explicitly refuse NULL writes with
/// [`SltPlanError::NullWriteRefused`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SltInputValue {
    /// Explicit null (always refused when writing to a column).
    Null,
    /// Whole number.
    Int(i64),
    /// Real number.
    Float(f64),
    /// UTF-8 text.
    Text(String),
}

/// Policy when a selector has no matching rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SltOnMissing {
    /// Reject the entire plan.
    Error,
    /// Report a skipped contribution.
    Warn,
    /// Silently skip this contribution.
    Skip,
}

/// Phase-classified operation inside an [`SltContribution`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SltOp {
    /// `set` (`weak = false`) or `set_if_default` (`weak = true`).
    Override {
        /// Mod-authored replacement value (`Null` is refused).
        value: SltInputValue,
        /// Priority (higher wins; default `0`).
        #[serde(default)]
        priority: i32,
        /// `true` for `set_if_default`.
        #[serde(default)]
        weak: bool,
    },
    /// Flat additive delta (`Additive` phase).
    Add(f64),
    /// Multiplicative factor (`Multiplicative` phase).
    Multiply(f64),
    /// Range clamp (`Clamp` phase).
    Clamp {
        /// Optional lower bound.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<f64>,
        /// Optional upper bound.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<f64>,
    },
    /// Nondefault selector constraints. Bare operations require exactly one row.
    Matched {
        /// Exact count, or zero to accept any positive count.
        expect_matches: usize,
        /// Behavior for zero rows.
        on_missing: SltOnMissing,
        /// A single unwrapped scalar operation.
        op: Box<SltOp>,
    },
    /// Column removal (refused because setting a column absent writes `NULL`).
    Remove,
}

/// Single mod contribution targeting one selector in an [`SltPatchPlan`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SltContribution {
    /// Owning mod ID.
    pub mod_id: String,
    /// Position in load order (used only for override tie-breaking).
    pub load_index: u32,
    /// Monotonic sequence within a mod.
    #[serde(default)]
    pub op_seq: u32,
    /// Phase-classified operand.
    pub op: SltOp,
    /// Exclusive ownership claim on this cell.
    #[serde(default)]
    pub exclusive: bool,
}

/// One selector cell entry in an [`SltPatchPlan`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SltPlannedCell {
    /// Keyed selector string (`Table[@col='val']/@target_col`).
    pub selector: String,
    /// Ordered contributions targeting this selector.
    pub contributions: Vec<SltContribution>,
}

/// Target-agnostic patch plan input consumed by [`compile_slt_plan`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SltPatchPlan {
    /// Schema identifier (`"fablex.patch-plan/1"`).
    pub schema: String,
    /// Virtual target path (for diagnostics).
    pub target: String,
    /// Cell operations to bind and resolve against the `.slt` database.
    pub cells: Vec<SltPlannedCell>,
}

/// Parsed equality predicate (`@column='value'`) inside an [`SltCellSelector`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SltPredicate {
    /// Predicate column name.
    pub column: String,
    /// Literal match value string.
    pub value: String,
}

/// Parsed `.slt` cell selector: `<Table>[@k1='v1' and @k2='v2']/@<column>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SltCellSelector {
    /// SQLite table name.
    pub table: String,
    /// One or more equality predicates identifying row(s).
    pub predicates: Vec<SltPredicate>,
    /// Target column name to modify.
    pub column: String,
}

impl SltCellSelector {
    /// Parses `<Table>[@k='v']/@col` (or `Root/<Table>[@k='v']/@col`) into an [`SltCellSelector`].
    pub fn parse(raw: &str) -> Result<Self, SltPlanError> {
        let parts = split_outside_quotes(raw).map_err(|reason| SltPlanError::InvalidSelector {
            selector: raw.to_owned(),
            reason,
        })?;
        if parts.len() < 2 {
            return Err(SltPlanError::InvalidSelector {
                selector: raw.to_owned(),
                reason: "selector must include a table segment and trailing '/@column'".to_owned(),
            });
        }
        let col_seg = parts.last().expect("len >= 2");
        let Some(column) = col_seg.strip_prefix('@') else {
            return Err(SltPlanError::InvalidSelector {
                selector: raw.to_owned(),
                reason: "selector must end with '/@column'".to_owned(),
            });
        };
        if !is_valid_ident(column) {
            return Err(SltPlanError::InvalidSelector {
                selector: raw.to_owned(),
                reason: format!("invalid column identifier '{column}'"),
            });
        }

        // Accept either `Table[...]/@col` or `<DbRoot>/Table[...]/@col`.
        let table_seg = match parts.len() {
            2 => parts[0].as_str(),
            3 => {
                if parts[0].contains('[') {
                    return Err(SltPlanError::InvalidSelector {
                        selector: raw.to_owned(),
                        reason: "root segment before table must not carry predicates".to_owned(),
                    });
                }
                parts[1].as_str()
            }
            _ => {
                return Err(SltPlanError::InvalidSelector {
                    selector: raw.to_owned(),
                    reason: "expected 'Table[@col=\\'val\\']/@target' or 'Root/Table[@col=\\'val\\']/@target'".to_owned(),
                });
            }
        };

        let (table, predicates) =
            parse_table_segment(table_seg).map_err(|reason| SltPlanError::InvalidSelector {
                selector: raw.to_owned(),
                reason,
            })?;
        if predicates.is_empty() {
            return Err(SltPlanError::InvalidSelector {
                selector: raw.to_owned(),
                reason: "table selector requires at least one '@col=\\'val\\'' predicate"
                    .to_owned(),
            });
        }
        Ok(Self {
            table,
            predicates,
            column: column.to_owned(),
        })
    }
}

/// Single parameterized SQL statement emitted by [`compile_slt_plan`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SltSqlStatement {
    /// Selector snapshots carried once on the first statement of a compiled batch.
    /// Execute the complete batch together. Recompile older batches without snapshots.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bindings: Vec<(String, Vec<i64>)>,
    /// Parameterized UPDATE with new value, rowid, and optional old value.
    pub sql: String,
    /// Ordered bound parameter values (never `NULL`).
    pub params: Vec<SltSqlParam>,
    /// Target SQLite table name.
    pub table: String,
    /// Target SQLite `rowid`.
    pub rowid: i64,
    /// Target column name.
    pub column: String,
}

/// Reported when two distinct mods override the exact same physical `(table, rowid, column)` cell
/// (including when reached via two different selectors).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SltOverrideTie {
    /// Target SQLite table name.
    pub table: String,
    /// Target SQLite `rowid`.
    pub rowid: i64,
    /// Target column name.
    pub column: String,
    /// Earlier mod overridden by `winner_mod`.
    pub loser_mod: String,
    /// Winning mod (later in load order).
    pub winner_mod: String,
}

/// Output of [`compile_slt_plan`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SltCompileResult {
    /// Skipped missing selectors requested with `on_missing: warn`, in plan order.
    #[serde(default)]
    pub warnings: Vec<String>,
    /// Parameterized `UPDATE` statements in deterministic `(table, rowid, column)` order.
    pub statements: Vec<SltSqlStatement>,
    /// Bind-time override ties between distinct mods on the same physical cell.
    pub override_ties: Vec<SltOverrideTie>,
    /// Total distinct `(table, rowid, column)` cells resolved.
    pub resolved_cells: usize,
}

/// Error returned by [`compile_slt_plan`] or [`execute_slt_statements`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SltPlanError {
    /// Plan schema does not equal [`SLT_PATCH_PLAN_SCHEMA`].
    #[error("unsupported patch plan schema '{found}' (expected '{SLT_PATCH_PLAN_SCHEMA}')")]
    UnsupportedSchema {
        /// Found schema string.
        found: String,
    },
    /// Selector could not be parsed as `<Table>[@k='v']/@col`.
    #[error("invalid .slt selector '{selector}': {reason}")]
    InvalidSelector {
        /// Original selector string.
        selector: String,
        /// Parse failure detail.
        reason: String,
    },
    /// Referenced SQLite table does not exist in `sqlite_master`.
    #[error("table '{table}' does not exist in .slt database")]
    UnknownTable {
        /// Missing table name.
        table: String,
    },
    /// Referenced column does not exist on the table.
    #[error("column '{column}' does not exist on table '{table}'")]
    UnknownColumn {
        /// Table name.
        table: String,
        /// Missing column name.
        column: String,
    },
    /// Mod attempted to write `NULL` or remove a column cell.
    #[error("mod '{mod_id}' attempted to write NULL to '{table}.{column}' (rowid {rowid}); writing NULL is refused")]
    NullWriteRefused {
        /// Offending mod ID.
        mod_id: String,
        /// Table name.
        table: String,
        /// Row ID.
        rowid: i64,
        /// Column name.
        column: String,
    },
    /// Value or arithmetic operation does not match the cell's type.
    #[error("type mismatch on '{table}.{column}' (rowid {rowid}) from mod '{mod_id}': {reason}")]
    TypeMismatch {
        /// Offending mod ID.
        mod_id: String,
        /// Table name.
        table: String,
        /// Row ID.
        rowid: i64,
        /// Column name.
        column: String,
        /// Human-readable reason.
        reason: String,
    },
    /// Numeric operand was `NaN` or infinite.
    #[error(
        "non-finite numeric operand on '{table}.{column}' (rowid {rowid}) from mod '{mod_id}'"
    )]
    NonFiniteOperand {
        /// Offending mod ID.
        mod_id: String,
        /// Table name.
        table: String,
        /// Row ID.
        rowid: i64,
        /// Column name.
        column: String,
    },
    /// Two distinct mods collided on an exclusive cell claim.
    #[error("exclusive ownership collision on '{table}.{column}' (rowid {rowid}) between '{first_mod}' and '{second_mod}'")]
    ExclusiveConflict {
        /// Table name.
        table: String,
        /// Row ID.
        rowid: i64,
        /// Column name.
        column: String,
        /// First claiming mod.
        first_mod: String,
        /// Colliding mod.
        second_mod: String,
    },
    /// Underlying SQLite error.
    #[error("sqlite error: {0}")]
    Sqlite(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColumnKind {
    Int,
    Float,
    Text,
}

#[derive(Debug, Clone)]
enum BaseCellValue {
    Int(i64),
    Float(f64),
    Text(String),
    Null,
}

struct TableSchema {
    columns: BTreeMap<String, String>,
}

struct CellBucket {
    base: BaseCellValue,
    col_kind: ColumnKind,
    contribs: Vec<SltContribution>,
}

/// Compiles `plan` against `conn` in two passes:
/// 1. Resolves every selector to physical `(table, rowid, column)` cells and snapshots all base
///    column values without mutating `conn`.
/// 2. Resolves each physical cell via the add-before-multiply value law and emits parameterized
///    `UPDATE` statements (refusing `NULL` writes and non-finite operands).
pub fn compile_slt_plan(
    conn: &Connection,
    plan: &SltPatchPlan,
) -> Result<SltCompileResult, SltPlanError> {
    if plan.schema != SLT_PATCH_PLAN_SCHEMA {
        return Err(SltPlanError::UnsupportedSchema {
            found: plan.schema.clone(),
        });
    }

    let mut warnings = Vec::new();
    let mut bindings = Vec::new();
    let mut table_cache: BTreeMap<String, TableSchema> = BTreeMap::new();
    let mut cell_buckets: BTreeMap<(String, i64, String), CellBucket> = BTreeMap::new();

    // Pass 1: Resolve all selectors to rowids and read untouched base values.
    for planned in &plan.cells {
        if planned.contributions.is_empty() {
            continue;
        }
        let sel = SltCellSelector::parse(&planned.selector)?;
        if !table_cache.contains_key(&sel.table) {
            let schema = load_table_schema(conn, &sel.table)?;
            table_cache.insert(sel.table.clone(), schema);
        }
        let schema = table_cache.get(&sel.table).expect("just inserted");
        let Some(target_decl) = schema.columns.get(&sel.column) else {
            return Err(SltPlanError::UnknownColumn {
                table: sel.table,
                column: sel.column,
            });
        };
        let target_col_kind = affinity_to_kind(target_decl);
        let quoted_table = quote_ident(&sel.table);
        let quoted_target = quote_ident(&sel.column);
        let (predicate, bind_params) = predicates(&sel, schema)?;
        let mut matched = Vec::new();
        let sql = format!(
            "SELECT rowid, {quoted_target} FROM main.{quoted_table} WHERE {predicate} ORDER BY rowid ASC"
        );
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| SltPlanError::Sqlite(e.to_string()))?;
        let mut rows = stmt
            .query(params_from_iter(bind_params.iter()))
            .map_err(|e| SltPlanError::Sqlite(e.to_string()))?;

        while let Some(row) = rows
            .next()
            .map_err(|e| SltPlanError::Sqlite(e.to_string()))?
        {
            let rowid: i64 = row
                .get(0)
                .map_err(|e| SltPlanError::Sqlite(e.to_string()))?;
            let base_val = match row
                .get_ref(1)
                .map_err(|e| SltPlanError::Sqlite(e.to_string()))?
            {
                ValueRef::Null => BaseCellValue::Null,
                ValueRef::Integer(i) => BaseCellValue::Int(i),
                ValueRef::Real(f) => BaseCellValue::Float(f),
                ValueRef::Text(b) => BaseCellValue::Text(
                    std::str::from_utf8(b)
                        .map_err(|e| SltPlanError::Sqlite(format!("invalid UTF-8 in column: {e}")))?
                        .to_owned(),
                ),
                ValueRef::Blob(_) => {
                    return Err(SltPlanError::TypeMismatch {
                        mod_id: planned
                            .contributions
                            .first()
                            .map_or_else(String::new, |c| c.mod_id.clone()),
                        table: sel.table.clone(),
                        rowid,
                        column: sel.column.clone(),
                        reason: "BLOB columns cannot be patched via .slt PatchPlan".to_owned(),
                    });
                }
            };
            matched.push(rowid);
            let key = (sel.table.clone(), rowid, sel.column.clone());
            cell_buckets.entry(key).or_insert_with(|| CellBucket {
                base: base_val,
                col_kind: target_col_kind,
                contribs: Vec::new(),
            });
        }
        let mut contributions = Vec::new();
        for c in &planned.contributions {
            let (expected, missing, op) = match &c.op {
                SltOp::Matched {
                    expect_matches,
                    on_missing,
                    op,
                } => (*expect_matches, *on_missing, op.as_ref()),
                op => (1, SltOnMissing::Error, op),
            };
            let invalid = |reason: String| SltPlanError::InvalidSelector {
                selector: planned.selector.clone(),
                reason: format!("mod '{}': {reason}", c.mod_id),
            };
            if matches!(op, SltOp::Matched { .. }) {
                return Err(invalid("nested match policies are unsupported".into()));
            }
            if matched.is_empty() {
                match missing {
                    SltOnMissing::Skip => {}
                    SltOnMissing::Warn => warnings.push(format!(
                        "mod '{}': '{}' matched no rows",
                        c.mod_id, planned.selector
                    )),
                    SltOnMissing::Error => return Err(invalid("matched no rows".into())),
                }
                continue;
            }
            if expected != 0 && matched.len() != expected {
                return Err(invalid(format!(
                    "matched {} rows, expected {expected}",
                    matched.len()
                )));
            }
            contributions.push(SltContribution {
                op: op.clone(),
                ..c.clone()
            });
        }
        for &id in &matched {
            let key = (sel.table.clone(), id, sel.column.clone());
            cell_buckets
                .get_mut(&key)
                .expect("matched cell")
                .contribs
                .extend_from_slice(&contributions);
        }
        bindings.push((planned.selector.clone(), matched));
    }

    // Pass 2: Resolve each physical cell by the value law and emit parameterized UPDATE SQL.
    let mut statements = Vec::with_capacity(cell_buckets.len());
    let mut override_ties = Vec::new();

    for ((table, rowid, column), bucket) in &cell_buckets {
        let base = &bucket.base;
        let col_kind = &bucket.col_kind;
        let contribs = &bucket.contribs;
        if contribs.is_empty() {
            continue;
        }
        check_exclusive(table, *rowid, column, contribs)?;

        // Refuse any explicit NULL write or column removal before computing values.
        for c in contribs {
            match &c.op {
                SltOp::Remove
                | SltOp::Override {
                    value: SltInputValue::Null,
                    ..
                } => {
                    return Err(SltPlanError::NullWriteRefused {
                        mod_id: c.mod_id.clone(),
                        table: table.clone(),
                        rowid: *rowid,
                        column: column.clone(),
                    });
                }
                _ => {}
            }
        }

        let effective_kind = match base {
            BaseCellValue::Int(_) => ColumnKind::Int,
            BaseCellValue::Float(_) => ColumnKind::Float,
            BaseCellValue::Text(_) => ColumnKind::Text,
            BaseCellValue::Null => *col_kind,
        };

        let final_param = match effective_kind {
            ColumnKind::Int | ColumnKind::Float => resolve_numeric_cell(
                table,
                *rowid,
                column,
                base,
                effective_kind,
                contribs,
                &mut override_ties,
            )?,
            ColumnKind::Text => {
                resolve_text_cell(table, *rowid, column, base, contribs, &mut override_ties)?
            }
        };

        let mut params = vec![final_param, SltSqlParam::Int(*rowid)];
        match base {
            BaseCellValue::Int(i) => params.push(SltSqlParam::Int(*i)),
            BaseCellValue::Float(f) => params.push(SltSqlParam::Float(*f)),
            BaseCellValue::Text(s) => params.push(SltSqlParam::Text(s.clone())),
            BaseCellValue::Null => {}
        }
        let sql = update_sql(table, column, params.len() == 3);
        statements.push(SltSqlStatement {
            bindings: std::mem::take(&mut bindings),
            sql,
            params,
            table: table.clone(),
            rowid: *rowid,
            column: column.clone(),
        });
    }

    Ok(SltCompileResult {
        warnings,
        resolved_cells: statements.len(),
        statements,
        override_ties,
    })
}

// Override schema-level REPLACE and IGNORE policies. A unique-key collision
// must fail rather than silently deleting an unrelated row.
fn update_sql(table: &str, column: &str, has_base: bool) -> String {
    let col = quote_ident(column);
    let guard = if has_base {
        format!("typeof({col}) = typeof(?3) AND {col} COLLATE BINARY IS ?3")
    } else {
        format!("{col} IS NULL")
    };
    format!(
        "UPDATE OR ABORT main.{} SET {col} = ?1 WHERE rowid = ?2 AND {guard}",
        quote_ident(table)
    )
}

fn predicates(
    sel: &SltCellSelector,
    schema: &TableSchema,
) -> Result<(String, Vec<SltSqlParam>), SltPlanError> {
    let mut where_clauses = Vec::with_capacity(sel.predicates.len());
    let mut bind_params: Vec<SltSqlParam> = Vec::with_capacity(sel.predicates.len());
    for (idx, pred) in sel.predicates.iter().enumerate() {
        let decl = schema
            .columns
            .get(&pred.column)
            .ok_or_else(|| SltPlanError::UnknownColumn {
                table: sel.table.clone(),
                column: pred.column.clone(),
            })?;
        where_clauses.push(format!("{} = ?{}", quote_ident(&pred.column), idx + 1));
        bind_params.push(coerce_predicate_param(&pred.value, predicate_kind(decl))?);
    }
    Ok((where_clauses.join(" AND "), bind_params))
}

// Recheck each original selector once, before the first write. An earlier operation
// may legitimately change a key used by a later selector in this same batch.
fn verify_bindings(conn: &Connection, statements: &[SltSqlStatement]) -> Result<(), SltPlanError> {
    let mut tables = BTreeMap::new();
    let mut cells = BTreeSet::new();
    for (raw, expected) in statements.iter().flat_map(|s| &s.bindings) {
        let sel = SltCellSelector::parse(raw)?;
        if !tables.contains_key(&sel.table) {
            tables.insert(sel.table.clone(), load_table_schema(conn, &sel.table)?);
        }
        let schema = &tables[&sel.table];
        if !schema.columns.contains_key(&sel.column) {
            return Err(SltPlanError::UnknownColumn {
                table: sel.table,
                column: sel.column,
            });
        }
        let (predicate, params) = predicates(&sel, schema)?;
        let sql = format!(
            "SELECT rowid FROM main.{} WHERE {predicate} ORDER BY rowid",
            quote_ident(&sel.table)
        );
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| SltPlanError::Sqlite(e.to_string()))?;
        let mut rows = stmt
            .query(params_from_iter(&params))
            .map_err(|e| SltPlanError::Sqlite(e.to_string()))?;
        let mut ids = expected.iter();
        while let Some(row) = rows
            .next()
            .map_err(|e| SltPlanError::Sqlite(e.to_string()))?
        {
            let id: i64 = row
                .get(0)
                .map_err(|e| SltPlanError::Sqlite(e.to_string()))?;
            if ids.next() != Some(&id) {
                return Err(SltPlanError::Sqlite(format!(
                    "stale row selection for '{raw}'"
                )));
            }
            cells.insert((sel.table.clone(), id, sel.column.clone()));
        }
        if ids.next().is_some() {
            return Err(SltPlanError::Sqlite(format!("missing rows for '{raw}'")));
        }
    }
    for stmt in statements {
        if stmt.params.get(1) != Some(&SltSqlParam::Int(stmt.rowid))
            || !cells.remove(&(stmt.table.clone(), stmt.rowid, stmt.column.clone()))
        {
            return Err(SltPlanError::Sqlite(
                "duplicate or unbound cell; recompile the complete batch".into(),
            ));
        }
        // Non-NULL cells retain their actual storage class. For a NULL base,
        // the same declared affinity used by the compiler selects the type.
        let kind = |p: &SltSqlParam| match p {
            SltSqlParam::Int(_) => ColumnKind::Int,
            SltSqlParam::Float(_) => ColumnKind::Float,
            SltSqlParam::Text(_) => ColumnKind::Text,
        };
        let expected = stmt.params.get(2).map_or_else(
            || affinity_to_kind(&tables[&stmt.table].columns[&stmt.column]),
            kind,
        );
        if kind(&stmt.params[0]) != expected {
            return Err(SltPlanError::Sqlite(
                "inconsistent update value type".into(),
            ));
        }
    }
    if !cells.is_empty() {
        return Err(SltPlanError::Sqlite("incomplete statement batch".into()));
    }
    Ok(())
}

/// Executes one complete compiled batch in a transaction. Only regenerated SQL is run.
/// Recompile from trusted plans. Structural checks do not authenticate the supplied values.
/// Additional writes (for example trigger updates or foreign-key cascades) abort the batch.
pub fn execute_slt_statements(
    conn: &mut Connection,
    statements: &[SltSqlStatement],
) -> Result<usize, SltPlanError> {
    let tx = conn
        .transaction()
        .map_err(|e| SltPlanError::Sqlite(e.to_string()))?;
    verify_bindings(&tx, statements)?;
    let mut updated_rows = 0usize;
    for stmt in statements {
        // verify_bindings already matched both identifiers against parsed selectors.
        let sql = update_sql(&stmt.table, &stmt.column, stmt.params.len() == 3);
        if sql != stmt.sql
            || !matches!(stmt.params.len(), 2 | 3)
            || stmt
                .params
                .iter()
                .any(|p| matches!(p, SltSqlParam::Float(f) if !f.is_finite()))
        {
            return Err(SltPlanError::Sqlite(
                "noncanonical compiled update or parameters".into(),
            ));
        }
        let before = tx.total_changes();
        let changed = tx
            .execute(&sql, params_from_iter(stmt.params.iter()))
            .map_err(|e| SltPlanError::Sqlite(e.to_string()))?;
        if changed != 1 || tx.total_changes().checked_sub(before) != Some(1) {
            return Err(SltPlanError::Sqlite(format!(
                "stale cell or additional row effects for '{}.{}' at rowid {}",
                stmt.table, stmt.column, stmt.rowid
            )));
        }
        // SQLite affinity or an INTEGER PRIMARY KEY alias can change the value or
        // identity being written. Require the planned value at the original rowid.
        let col = quote_ident(&stmt.column);
        let read_back = format!(
            "SELECT EXISTS(SELECT 1 FROM main.{} WHERE rowid = ?2 AND typeof({col}) = typeof(?1) AND {col} COLLATE BINARY IS ?1)",
            quote_ident(&stmt.table)
        );
        let intact: bool = tx
            .query_row(&read_back, params_from_iter(&stmt.params[..2]), |row| {
                row.get(0)
            })
            .map_err(|e| SltPlanError::Sqlite(e.to_string()))?;
        if !intact {
            return Err(SltPlanError::Sqlite(
                "update changed row identity or value type".into(),
            ));
        }
        updated_rows += 1;
    }
    tx.commit()
        .map_err(|e| SltPlanError::Sqlite(e.to_string()))?;
    Ok(updated_rows)
}

fn check_exclusive(
    table: &str,
    rowid: i64,
    column: &str,
    contribs: &[SltContribution],
) -> Result<(), SltPlanError> {
    let mut mods: BTreeSet<&str> = BTreeSet::new();
    let mut first_exclusive: Option<&str> = None;
    for c in contribs {
        mods.insert(c.mod_id.as_str());
        if c.exclusive && first_exclusive.is_none() {
            first_exclusive = Some(c.mod_id.as_str());
        }
    }
    if let Some(claimant) = first_exclusive {
        if let Some(&other) = mods.iter().find(|&&m| m != claimant) {
            return Err(SltPlanError::ExclusiveConflict {
                table: table.to_owned(),
                rowid,
                column: column.to_owned(),
                first_mod: claimant.to_owned(),
                second_mod: other.to_owned(),
            });
        }
    }
    Ok(())
}

// Above this bound an adjacent integer can round to the same binary64 value.
const MAX_SAFE: f64 = 9_007_199_254_740_991.0;

fn resolve_numeric_cell(
    table: &str,
    rowid: i64,
    column: &str,
    base: &BaseCellValue,
    kind: ColumnKind,
    contribs: &[SltContribution],
    override_ties: &mut Vec<SltOverrideTie>,
) -> Result<SltSqlParam, SltPlanError> {
    let range_error = |owner: &str| SltPlanError::TypeMismatch {
        mod_id: owner.to_owned(),
        table: table.to_owned(),
        rowid,
        column: column.to_owned(),
        reason: "integer overflow or loss of precision in floating-point arithmetic".into(),
    };
    let mut exact = match base {
        BaseCellValue::Int(i) => Some(*i),
        BaseCellValue::Null => Some(0),
        _ => None,
    };
    let base_f64 = match base {
        BaseCellValue::Int(i) => *i as f64,
        BaseCellValue::Float(f) => *f,
        BaseCellValue::Null => 0.0,
        BaseCellValue::Text(_) => unreachable!("numeric path only"),
    };

    struct OvEntry<'a> {
        mod_id: &'a str,
        load_index: u32,
        op_seq: u32,
        priority: i32,
        weak: bool,
        value: f64,
        exact: Option<i64>,
    }
    let mut overrides: Vec<OvEntry<'_>> = Vec::new();
    let mut adds: Vec<(&str, u32, f64)> = Vec::new();
    let mut mults: Vec<(&str, u32, f64)> = Vec::new();
    let mut min_bound: Option<f64> = None;
    let mut max_bound: Option<f64> = None;

    for c in contribs {
        match &c.op {
            SltOp::Override {
                value,
                priority,
                weak,
            } => {
                let num = match value {
                    SltInputValue::Int(i) => *i as f64,
                    SltInputValue::Float(f) => *f,
                    SltInputValue::Text(_) => {
                        return Err(SltPlanError::TypeMismatch {
                            mod_id: c.mod_id.clone(),
                            table: table.to_owned(),
                            rowid,
                            column: column.to_owned(),
                            reason: "cannot write text value to numeric column".to_owned(),
                        });
                    }
                    SltInputValue::Null => unreachable!("filtered above"),
                };
                if !num.is_finite() {
                    return Err(SltPlanError::NonFiniteOperand {
                        mod_id: c.mod_id.clone(),
                        table: table.to_owned(),
                        rowid,
                        column: column.to_owned(),
                    });
                }
                overrides.push(OvEntry {
                    mod_id: &c.mod_id,
                    load_index: c.load_index,
                    op_seq: c.op_seq,
                    priority: *priority,
                    weak: *weak,
                    value: num,
                    exact: match value {
                        SltInputValue::Int(i) => Some(*i),
                        _ => None,
                    },
                });
            }
            SltOp::Add(delta) => {
                if !delta.is_finite() {
                    return Err(SltPlanError::NonFiniteOperand {
                        mod_id: c.mod_id.clone(),
                        table: table.to_owned(),
                        rowid,
                        column: column.to_owned(),
                    });
                }
                adds.push((&c.mod_id, c.op_seq, *delta));
            }
            SltOp::Multiply(factor) => {
                if !factor.is_finite() {
                    return Err(SltPlanError::NonFiniteOperand {
                        mod_id: c.mod_id.clone(),
                        table: table.to_owned(),
                        rowid,
                        column: column.to_owned(),
                    });
                }
                mults.push((&c.mod_id, c.op_seq, *factor));
            }
            SltOp::Clamp { min, max } => {
                if let Some(lo) = *min {
                    if !lo.is_finite() {
                        return Err(SltPlanError::NonFiniteOperand {
                            mod_id: c.mod_id.clone(),
                            table: table.to_owned(),
                            rowid,
                            column: column.to_owned(),
                        });
                    }
                    min_bound = Some(min_bound.map_or(lo, |cur| cur.max(lo)));
                }
                if let Some(hi) = *max {
                    if !hi.is_finite() {
                        return Err(SltPlanError::NonFiniteOperand {
                            mod_id: c.mod_id.clone(),
                            table: table.to_owned(),
                            rowid,
                            column: column.to_owned(),
                        });
                    }
                    max_bound = Some(max_bound.map_or(hi, |cur| cur.min(hi)));
                }
            }
            SltOp::Remove | SltOp::Matched { .. } => unreachable!("filtered above"),
        }
    }

    // Phase 1: BaseOverride (strong > weak, higher priority, later load_index, later op_seq).
    let mut v = base_f64;
    if !overrides.is_empty() {
        let has_strong = overrides.iter().any(|o| !o.weak);
        let candidates: Vec<&OvEntry<'_>> = overrides
            .iter()
            .filter(|o| if has_strong { !o.weak } else { true })
            .collect();
        let top_priority = candidates.iter().map(|o| o.priority).max().unwrap_or(0);
        let mut tied: Vec<&OvEntry<'_>> = candidates
            .into_iter()
            .filter(|o| o.priority == top_priority)
            .collect();
        tied.sort_by_key(|o| (o.load_index, o.op_seq));
        let winner = *tied.last().expect("non-empty tied overrides");
        for loser in &tied[..tied.len() - 1] {
            if loser.mod_id != winner.mod_id {
                override_ties.push(SltOverrideTie {
                    table: table.to_owned(),
                    rowid,
                    column: column.to_owned(),
                    loser_mod: loser.mod_id.to_owned(),
                    winner_mod: winner.mod_id.to_owned(),
                });
            }
        }
        v = winner.value;
        exact = winner.exact;
    }

    // Preserve exact INTEGER operands through integral phases. Never clamp a
    // saturated conversion back into range or allow a later clamp to mask overflow.
    adds.sort_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.cmp(&b.1)));
    mults.sort_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.cmp(&b.1)));
    let owner = &contribs[0].mod_id;
    let operands = adds
        .iter()
        .chain(&mults)
        .map(|x| x.2)
        .chain(min_bound)
        .chain(max_bound);
    let mut integral = true;
    for n in operands {
        if n.abs() > MAX_SAFE {
            return Err(range_error(owner));
        }
        integral &= n.fract() == 0.0;
    }
    if kind == ColumnKind::Int && integral {
        if let Some(mut i) = exact {
            for (id, _, delta) in adds {
                i = i.checked_add(delta as i64).ok_or_else(|| range_error(id))?;
            }
            for (id, _, factor) in mults {
                i = i
                    .checked_mul(factor as i64)
                    .ok_or_else(|| range_error(id))?;
            }
            if let Some(hi) = max_bound {
                i = i.min(hi as i64);
            }
            if let Some(lo) = min_bound {
                i = i.max(lo as i64);
            }
            return Ok(SltSqlParam::Int(i));
        }
    }
    if !v.is_finite() || v.abs() > MAX_SAFE {
        return Err(range_error(owner));
    }
    for (id, _, delta) in adds {
        v += delta;
        if !v.is_finite() || v.abs() > MAX_SAFE {
            return Err(range_error(id));
        }
    }
    for (id, _, factor) in mults {
        v *= factor;
        if !v.is_finite() || v.abs() > MAX_SAFE {
            return Err(range_error(id));
        }
    }

    // Phase 4: Clamp to [highest_min, lowest_max] (matches value_pipeline::resolve).
    match (min_bound, max_bound) {
        (Some(lo), Some(hi)) => {
            if lo <= hi {
                v = v.clamp(lo, hi);
            } else {
                v = lo;
            }
        }
        (Some(lo), None) => v = v.max(lo),
        (None, Some(hi)) => v = v.min(hi),
        (None, None) => {}
    }

    if !v.is_finite() {
        return Err(SltPlanError::NonFiniteOperand {
            mod_id: contribs[0].mod_id.clone(),
            table: table.to_owned(),
            rowid,
            column: column.to_owned(),
        });
    }

    match kind {
        ColumnKind::Int => Ok(SltSqlParam::Int(v.round() as i64)),
        ColumnKind::Float => Ok(SltSqlParam::Float(v)),
        ColumnKind::Text => unreachable!("numeric path only"),
    }
}

fn resolve_text_cell(
    table: &str,
    rowid: i64,
    column: &str,
    base: &BaseCellValue,
    contribs: &[SltContribution],
    override_ties: &mut Vec<SltOverrideTie>,
) -> Result<SltSqlParam, SltPlanError> {
    struct TextOv<'a> {
        mod_id: &'a str,
        load_index: u32,
        op_seq: u32,
        priority: i32,
        weak: bool,
        value: &'a str,
    }
    let mut overrides: Vec<TextOv<'_>> = Vec::new();
    for c in contribs {
        match &c.op {
            SltOp::Override {
                value: SltInputValue::Text(s),
                priority,
                weak,
            } => overrides.push(TextOv {
                mod_id: &c.mod_id,
                load_index: c.load_index,
                op_seq: c.op_seq,
                priority: *priority,
                weak: *weak,
                value: s.as_str(),
            }),
            SltOp::Override { .. } => {
                return Err(SltPlanError::TypeMismatch {
                    mod_id: c.mod_id.clone(),
                    table: table.to_owned(),
                    rowid,
                    column: column.to_owned(),
                    reason: "cannot write numeric value to text column".to_owned(),
                });
            }
            SltOp::Add(_) | SltOp::Multiply(_) | SltOp::Clamp { .. } => {
                return Err(SltPlanError::TypeMismatch {
                    mod_id: c.mod_id.clone(),
                    table: table.to_owned(),
                    rowid,
                    column: column.to_owned(),
                    reason: "numeric arithmetic/clamp is not valid on text columns".to_owned(),
                });
            }
            SltOp::Remove | SltOp::Matched { .. } => unreachable!("filtered above"),
        }
    }

    if overrides.is_empty() {
        return match base {
            BaseCellValue::Text(s) => Ok(SltSqlParam::Text(s.clone())),
            _ => Err(SltPlanError::NullWriteRefused {
                mod_id: contribs[0].mod_id.clone(),
                table: table.to_owned(),
                rowid,
                column: column.to_owned(),
            }),
        };
    }

    let has_strong = overrides.iter().any(|o| !o.weak);
    let candidates: Vec<&TextOv<'_>> = overrides
        .iter()
        .filter(|o| if has_strong { !o.weak } else { true })
        .collect();
    let top_priority = candidates.iter().map(|o| o.priority).max().unwrap_or(0);
    let mut tied: Vec<&TextOv<'_>> = candidates
        .into_iter()
        .filter(|o| o.priority == top_priority)
        .collect();
    tied.sort_by_key(|o| (o.load_index, o.op_seq));
    let winner = *tied.last().expect("non-empty tied text overrides");
    for loser in &tied[..tied.len() - 1] {
        if loser.mod_id != winner.mod_id {
            override_ties.push(SltOverrideTie {
                table: table.to_owned(),
                rowid,
                column: column.to_owned(),
                loser_mod: loser.mod_id.to_owned(),
                winner_mod: winner.mod_id.to_owned(),
            });
        }
    }
    Ok(SltSqlParam::Text(winner.value.to_owned()))
}

fn load_table_schema(conn: &Connection, table: &str) -> Result<TableSchema, SltPlanError> {
    let exists: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_list WHERE schema = 'main' AND type = 'table' AND wr = 0 AND name = ?1",
            [table],
            |row| row.get(0),
        )
        .map_err(|e| SltPlanError::Sqlite(e.to_string()))?;
    if exists == 0 {
        return Err(SltPlanError::UnknownTable {
            table: table.to_owned(),
        });
    }

    let mut stmt = conn
        .prepare("SELECT name, type FROM pragma_table_xinfo(?1, 'main')")
        .map_err(|e| SltPlanError::Sqlite(e.to_string()))?;
    let mut rows = stmt
        .query([table])
        .map_err(|e| SltPlanError::Sqlite(e.to_string()))?;
    let mut columns = BTreeMap::new();
    while let Some(row) = rows
        .next()
        .map_err(|e| SltPlanError::Sqlite(e.to_string()))?
    {
        let name: String = row
            .get(0)
            .map_err(|e| SltPlanError::Sqlite(e.to_string()))?;
        let decl_type: String = row
            .get::<_, Option<String>>(1)
            .map_err(|e| SltPlanError::Sqlite(e.to_string()))?
            .unwrap_or_default();
        if name.eq_ignore_ascii_case("rowid") {
            return Err(SltPlanError::Sqlite(format!(
                "table '{table}' shadows SQLite rowid"
            )));
        }
        columns.insert(name, decl_type);
    }
    Ok(TableSchema { columns })
}

fn affinity_to_kind(decl_type: &str) -> ColumnKind {
    let upper = decl_type.to_ascii_uppercase();
    if upper.contains("INT") {
        ColumnKind::Int
    } else if upper.contains("REAL") || upper.contains("FLOA") || upper.contains("DOUB") {
        ColumnKind::Float
    } else {
        ColumnKind::Text
    }
}

// SQLite affinity precedence matters here: a TEXT binding on a NUMERIC
// column would be silently reinterpreted as a number before comparison.
// Keep this distinct from the fallback type for writing a NULL cell.
fn predicate_kind(decl_type: &str) -> ColumnKind {
    let upper = decl_type.to_ascii_uppercase();
    if upper.contains("INT") {
        ColumnKind::Int
    } else if upper.is_empty()
        || ["CHAR", "CLOB", "TEXT", "BLOB"]
            .iter()
            .any(|part| upper.contains(*part))
    {
        ColumnKind::Text
    } else if ["REAL", "FLOA", "DOUB"]
        .iter()
        .any(|part| upper.contains(*part))
    {
        ColumnKind::Float
    } else {
        // NUMERIC (including DECIMAL) uses the same exact-key rules as INTEGER.
        ColumnKind::Int
    }
}

fn coerce_predicate_param(raw: &str, col_kind: ColumnKind) -> Result<SltSqlParam, SltPlanError> {
    if !matches!(col_kind, ColumnKind::Text) {
        // Bind integer selectors directly, never via a rounded REAL or SQLite's
        // implicit text-to-numeric conversion on an overflowing integer.
        let token = raw.trim_matches(|c: char| c.is_ascii_whitespace() || c == '\x0b');
        if let Ok(i) = token.parse::<i64>() {
            if col_kind == ColumnKind::Float && (i as f64).abs() > MAX_SAFE {
                return Err(SltPlanError::Sqlite(
                    "integer selector outside safe REAL range".into(),
                ));
            }
            return Ok(SltSqlParam::Int(i));
        }
        if let Ok(f) = token.parse::<f64>() {
            // This parse only identifies ambiguous syntax for integer keys.
            // Even a finite value inside MAX_SAFE may have rounded to a neighbor.
            if col_kind == ColumnKind::Int {
                return Err(SltPlanError::Sqlite(
                    "INTEGER and NUMERIC selectors require signed 64-bit integer syntax for numeric keys".into(),
                ));
            }
            if !f.is_finite() || f.abs() > MAX_SAFE {
                return Err(SltPlanError::Sqlite(
                    "numeric selector outside exact range".into(),
                ));
            }
            return Ok(SltSqlParam::Float(f));
        }
    }
    Ok(SltSqlParam::Text(raw.to_owned()))
}

pub(crate) fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn is_valid_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn split_outside_quotes(raw: &str) -> Result<Vec<String>, String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in raw.chars() {
        match quote {
            Some(q) => {
                cur.push(ch);
                if ch == q {
                    quote = None;
                }
            }
            None => match ch {
                '\'' | '"' => {
                    quote = Some(ch);
                    cur.push(ch);
                }
                '/' => {
                    parts.push(std::mem::take(&mut cur));
                }
                _ => cur.push(ch),
            },
        }
    }
    if quote.is_some() {
        return Err("unterminated quote in selector".to_owned());
    }
    parts.push(cur);
    Ok(parts)
}

fn parse_table_segment(seg: &str) -> Result<(String, Vec<SltPredicate>), String> {
    let Some(open) = seg.find('[') else {
        return Err("missing '[...]' predicate on table selector".to_owned());
    };
    if !seg.ends_with(']') {
        return Err("table predicate must end with ']'".to_owned());
    }
    let table = &seg[..open];
    if !is_valid_ident(table) {
        return Err(format!("invalid table identifier '{table}'"));
    }
    let inner = &seg[open + 1..seg.len() - 1];
    let mut predicates = Vec::new();
    let mut rest = inner.trim();
    while !rest.is_empty() {
        let Some(after_at) = rest.strip_prefix('@') else {
            return Err(format!("expected '@column=...' in predicate '{rest}'"));
        };
        let Some(eq_idx) = after_at.find('=') else {
            return Err(format!("missing '=' in predicate '{rest}'"));
        };
        let col = after_at[..eq_idx].trim();
        if !is_valid_ident(col) {
            return Err(format!("invalid predicate column '{col}'"));
        }
        let val_part = after_at[eq_idx + 1..].trim_start();
        let Some(quote_char) = val_part.chars().next().filter(|&c| c == '\'' || c == '"') else {
            return Err(format!("predicate value for '@{col}' must be quoted"));
        };
        let after_open = &val_part[quote_char.len_utf8()..];
        let Some(close_idx) = after_open.find(quote_char) else {
            return Err(format!("unterminated quote for predicate '@{col}'"));
        };
        let value = after_open[..close_idx].to_owned();
        predicates.push(SltPredicate {
            column: col.to_owned(),
            value,
        });
        let tail = after_open[close_idx + quote_char.len_utf8()..].trim_start();
        if tail.is_empty() {
            break;
        }
        let Some(after_and) = tail.strip_prefix("and") else {
            return Err(format!("expected 'and' between predicates, found '{tail}'"));
        };
        if !after_and.starts_with(char::is_whitespace) {
            return Err("expected whitespace after 'and'".to_owned());
        }
        rest = after_and.trim_start();
    }
    Ok((table.to_owned(), predicates))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(selector: &str, op: SltOp) -> SltPlannedCell {
        SltPlannedCell {
            selector: selector.into(),
            contributions: vec![SltContribution {
                mod_id: "fixture".into(),
                load_index: 0,
                op_seq: 0,
                op,
                exclusive: false,
            }],
        }
    }

    fn compile(
        db: &Connection,
        cells: Vec<SltPlannedCell>,
    ) -> Result<SltCompileResult, SltPlanError> {
        compile_slt_plan(
            db,
            &SltPatchPlan {
                schema: SLT_PATCH_PLAN_SCHEMA.into(),
                target: "data/test.slt".into(),
                cells,
            },
        )
    }

    fn set(value: SltInputValue) -> SltOp {
        SltOp::Override {
            value,
            priority: 0,
            weak: false,
        }
    }

    #[test]
    fn per_contribution_match_bounds_and_missing_policies() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE T(k TEXT, n INTEGER); INSERT INTO T VALUES ('x',1),('x',2)")
            .unwrap();
        let absent = "T[@k='none']/@n";
        let broad = "T[@k='x']/@n";
        let policy = |expect_matches, on_missing| SltOp::Matched {
            expect_matches,
            on_missing,
            op: Box::new(SltOp::Add(1.0)),
        };
        for selector in [absent, broad] {
            assert!(compile(&db, vec![cell(selector, SltOp::Add(1.0))]).is_err());
        }
        let result = compile(
            &db,
            vec![
                cell(absent, policy(1, SltOnMissing::Warn)),
                cell(absent, policy(0, SltOnMissing::Skip)),
            ],
        )
        .unwrap();
        assert!(result.statements.is_empty());
        assert_eq!(result.warnings.len(), 1);
        assert!(result.warnings[0].contains(absent));
        for n in [0, 2] {
            let mut wide = cell(broad, policy(n, SltOnMissing::Error));
            assert_eq!(compile(&db, vec![wide.clone()]).unwrap().resolved_cells, 2);
            wide.contributions
                .extend(cell(broad, SltOp::Add(2.0)).contributions);
            assert!(compile(&db, vec![wide]).is_err());
        }
        assert!(compile(&db, vec![cell(broad, policy(3, SltOnMissing::Skip))]).is_err());
    }

    #[test]
    fn rejects_shadowed_rowid_and_stale_or_duplicate_bindings() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE Shadow(RoWiD INTEGER,k TEXT,n INTEGER);
            INSERT INTO Shadow VALUES (7,'a',1),(7,'b',2);
            CREATE TABLE T(k TEXT,n INTEGER); INSERT INTO T VALUES ('a',1),('b',2);",
        )
        .unwrap();
        assert!(compile(&db, vec![cell("Shadow[@k='a']/@n", SltOp::Add(1.0))]).is_err());
        let statements = compile(
            &db,
            vec![
                cell("T[@k='a']/@n", SltOp::Add(1.0)),
                cell("T[@k='b']/@n", SltOp::Add(1.0)),
            ],
        )
        .unwrap()
        .statements;
        let mut duplicate = statements.clone();
        duplicate.push(statements[1].clone());
        assert!(execute_slt_statements(&mut db, &duplicate).is_err());
        for change in [
            "UPDATE T SET n=9 WHERE k='b'",
            "UPDATE T SET k='c' WHERE k='b'",
            "DELETE FROM T WHERE k='b'",
            "INSERT INTO T VALUES ('b',3)",
        ] {
            db.execute_batch("DELETE FROM T; INSERT INTO T VALUES ('a',1),('b',2);")
                .unwrap();
            db.execute_batch(change).unwrap();
            assert!(
                execute_slt_statements(&mut db, &statements).is_err(),
                "{change}"
            );
            assert_eq!(
                db.query_row("SELECT n FROM T WHERE k='a'", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                1
            );
        }
    }

    #[test]
    fn numeric_predicates_reject_rounded_neighbors_and_preserve_literal_text() {
        for declaration in ["INTEGER", "NUMERIC", "DECIMAL(20, 2)"] {
            let db = Connection::open_in_memory().unwrap();
            db.execute_batch(&format!(
                "CREATE TABLE T(k {declaration}, n INTEGER);
                 INSERT INTO T VALUES (1,0),(9007199254740992,0),(9007199254740993,0),('item-1',0),(-7,0);"
            )).unwrap();
            let select = |key: &str| {
                compile(
                    &db,
                    vec![cell(&format!("T[@k='{key}']/@n"), SltOp::Add(1.0))],
                )
            };
            for key in [
                "1.00000000000000001",
                "9007199254740993.0",
                "1e0",
                "9223372036854775808",
            ] {
                assert!(select(key).is_err(), "{declaration} accepted {key}");
            }
            assert_eq!(select("9007199254740993").unwrap().statements[0].rowid, 3);
            assert_eq!(select("item-1").unwrap().statements[0].rowid, 4);
            assert_eq!(select("-7").unwrap().statements[0].rowid, 5);
        }

        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE T(k TEXT, n INTEGER);
            INSERT INTO T VALUES ('1',0),('1.00000000000000001',0);",
        )
        .unwrap();
        let result = compile(
            &db,
            vec![cell("T[@k='1.00000000000000001']/@n", SltOp::Add(1.0))],
        )
        .unwrap();
        assert_eq!(result.statements[0].rowid, 2);
    }

    #[test]
    fn integer_keys_and_values_never_round_through_real() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE T(k INTEGER,n INTEGER);
            INSERT INTO T VALUES (9007199254740992,0),(9007199254740993,9007199254740993);",
        )
        .unwrap();
        assert!(coerce_predicate_param("9007199254740993", ColumnKind::Float).is_err());
        let key = "T[@k='9007199254740993']/@n";
        let apply = |db: &mut Connection, op| {
            let plan = compile(db, vec![cell(key, op)]).unwrap();
            execute_slt_statements(db, &plan.statements).unwrap();
            db.query_row("SELECT n FROM T WHERE rowid=2", [], |r| r.get::<_, i64>(0))
                .unwrap()
        };
        assert_eq!(apply(&mut db, SltOp::Add(2.0)), 9007199254740995);
        assert!(compile(&db, vec![cell(key, SltOp::Multiply(0.5))]).is_err());
        assert_eq!(apply(&mut db, set(SltInputValue::Int(i64::MAX))), i64::MAX);
        assert!(compile(&db, vec![cell(key, SltOp::Add(1.0))]).is_err());
        assert!(compile(&db, vec![cell(key, SltOp::Multiply(2.0))]).is_err());
        assert!(compile(
            &db,
            vec![cell("T[@k='18446744073709551615']/@n", SltOp::Add(1.0))]
        )
        .is_err());
        assert_eq!(
            db.query_row("SELECT n FROM T WHERE rowid=1", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn rejects_edited_sql_parameters_and_target_metadata() {
        let mut db = create_fixture_db();
        let batch = compile(
            &db,
            vec![cell(
                "Weapons[@id='sword_iron']/@base_price",
                SltOp::Add(1.0),
            )],
        )
        .unwrap();
        for edit in 0..7 {
            let mut statements = batch.statements.clone();
            let stmt = &mut statements[0];
            match edit {
                0 => stmt.sql = "DELETE FROM Weapons WHERE ?1 IS NOT NULL AND ?2 IS NOT NULL AND ?3 IS NOT NULL".into(),
                1 => stmt.params[1] = SltSqlParam::Int(2),
                2 => stmt.params.push(SltSqlParam::Int(99)),
                3 => stmt.column = "weight".into(),
                4 => stmt.params[0] = SltSqlParam::Float(f64::NAN),
                5 => stmt.params[0] = SltSqlParam::Text("wrong type".into()),
                _ => stmt.table = "Other".into(),
            }
            assert!(execute_slt_statements(&mut db, &statements).is_err());
            assert_eq!(
                db.query_row("SELECT sum(base_price) FROM Weapons", [], |r| r
                    .get::<_, i64>(0))
                    .unwrap(),
                65
            );
        }
    }

    #[test]
    fn rechecks_schema_before_binding_and_refuses_row_identity_changes() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE T(k INTEGER PRIMARY KEY, n INTEGER);
            INSERT INTO T VALUES (1,10);",
        )
        .unwrap();
        let moves = compile(&db, vec![cell("T[@k='1']/@k", SltOp::Add(1.0))]).unwrap();
        assert!(execute_slt_statements(&mut db, &moves.statements).is_err());
        let edits = compile(&db, vec![cell("T[@k='1']/@n", SltOp::Add(1.0))]).unwrap();
        db.execute_batch(
            "ALTER TABLE T RENAME TO Original;
             CREATE TABLE T(k INTEGER, n INTEGER, rowid INTEGER);
             INSERT INTO T SELECT k, n, 1 FROM Original;",
        )
        .unwrap();
        assert!(execute_slt_statements(&mut db, &edits.statements).is_err());
        assert_eq!(
            db.query_row("SELECT n FROM T WHERE k=1", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            10
        );
    }

    #[test]
    fn aborts_schema_replace_triggers_and_foreign_key_side_effects() {
        let cases = [
            ("", "b"),
            ("CREATE TRIGGER audit AFTER UPDATE ON T BEGIN INSERT INTO Audit VALUES (new.k); END;", "c"),
            ("CREATE TRIGGER undo AFTER UPDATE ON T BEGIN UPDATE T SET k=old.k WHERE rowid=new.rowid; END;", "c"),
            ("CREATE TRIGGER silent BEFORE UPDATE ON T BEGIN SELECT RAISE(IGNORE); END;", "c"),
            ("CREATE TABLE Child(k TEXT REFERENCES T(k) ON UPDATE CASCADE); INSERT INTO Child VALUES ('a');", "c"),
        ];
        for (extra, replacement) in cases {
            let mut db = Connection::open_in_memory().unwrap();
            db.execute_batch(
                "PRAGMA foreign_keys=ON; PRAGMA recursive_triggers=OFF;
                CREATE TABLE T(k TEXT UNIQUE ON CONFLICT REPLACE, n INTEGER);
                CREATE TABLE Audit(k TEXT); INSERT INTO T VALUES ('a',1),('b',2);",
            )
            .unwrap();
            db.execute_batch(extra).unwrap();
            let batch = compile(
                &db,
                vec![cell(
                    "T[@k='a']/@k",
                    set(SltInputValue::Text(replacement.into())),
                )],
            )
            .unwrap();
            assert!(
                execute_slt_statements(&mut db, &batch.statements).is_err(),
                "{extra}"
            );
            assert_eq!(
                db.query_row(
                    "SELECT count(*) FROM T WHERE (k='a' AND n=1) OR (k='b' AND n=2)",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
                2
            );
            assert_eq!(
                db.query_row("SELECT count(*) FROM Audit", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                0
            );
        }
    }

    #[test]
    fn growth_rolls_back_on_late_constraint_then_can_be_applied_and_restored() {
        for size in [512, 4096, 65536] {
            let mut db = Connection::open_in_memory().unwrap();
            db.pragma_update(None, "page_size", size).unwrap();
            db.execute_batch(
                "CREATE TABLE T(k TEXT, body TEXT, n INTEGER CHECK(n < 5));
                INSERT INTO T VALUES ('a','old',1),('b','other',2);",
            )
            .unwrap();
            let number =
                |db: &Connection, sql: &str| db.query_row(sql, [], |r| r.get::<_, i32>(0)).unwrap();
            assert_eq!(number(&db, "PRAGMA page_size"), size);
            let initial = number(&db, "PRAGMA page_count");
            let body = |text: String| cell("T[@k='a']/@body", set(SltInputValue::Text(text)));
            let large = "x".repeat(200_000);
            let batch = compile(
                &db,
                vec![body(large.clone()), cell("T[@k='b']/@n", SltOp::Add(9.0))],
            )
            .unwrap();
            assert!(execute_slt_statements(&mut db, &batch.statements).is_err());
            assert_eq!(number(&db, "PRAGMA page_count"), initial);
            assert_eq!(number(&db, "SELECT body='old' FROM T WHERE k='a'"), 1);
            for value in [large, "old".into()] {
                let batch = compile(&db, vec![body(value.clone())]).unwrap();
                assert_eq!(
                    execute_slt_statements(&mut db, &batch.statements).unwrap(),
                    1
                );
                assert_eq!(
                    db.query_row("SELECT body FROM T WHERE k='a'", [], |r| r
                        .get::<_, String>(0))
                        .unwrap(),
                    value
                );
                if value != "old" {
                    assert!(number(&db, "PRAGMA page_count") > initial);
                }
            }
            assert_eq!(
                db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
                    .unwrap(),
                "ok"
            );
        }
    }

    fn create_fixture_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE Weapons (
                id TEXT PRIMARY KEY,
                slug TEXT UNIQUE NOT NULL,
                base_price INTEGER NOT NULL,
                weight REAL NOT NULL,
                title TEXT NOT NULL
            );
            INSERT INTO Weapons (id, slug, base_price, weight, title)
            VALUES ('sword_iron', 'iron_blade', 25, 4.0, 'Iron Sword');
            INSERT INTO Weapons (id, slug, base_price, weight, title)
            VALUES ('axe_oak', 'oak_axe', 40, 6.5, 'Oak Axe');",
        )
        .unwrap();
        conn
    }

    #[test]
    fn two_mods_patch_slt_table_with_identical_law_result_in_both_load_orders() {
        let build_plan = |order_ab: bool| {
            let (idx_a, idx_b) = if order_ab { (0, 1) } else { (1, 0) };
            let mut price_contribs = vec![
                SltContribution {
                    mod_id: "mod_a".into(),
                    load_index: idx_a,
                    op_seq: 0,
                    op: SltOp::Override {
                        value: SltInputValue::Int(30),
                        priority: 0,
                        weak: true,
                    },
                    exclusive: false,
                },
                SltContribution {
                    mod_id: "mod_a".into(),
                    load_index: idx_a,
                    op_seq: 1,
                    op: SltOp::Add(10.0),
                    exclusive: false,
                },
                SltContribution {
                    mod_id: "mod_b".into(),
                    load_index: idx_b,
                    op_seq: 0,
                    op: SltOp::Multiply(1.5),
                    exclusive: false,
                },
                SltContribution {
                    mod_id: "mod_b".into(),
                    load_index: idx_b,
                    op_seq: 1,
                    op: SltOp::Clamp {
                        min: Some(10.0),
                        max: Some(100.0),
                    },
                    exclusive: false,
                },
            ];
            if !order_ab {
                price_contribs.reverse();
            }
            SltPatchPlan {
                schema: SLT_PATCH_PLAN_SCHEMA.into(),
                target: "Media/Data/Weapons.slt".into(),
                cells: vec![
                    SltPlannedCell {
                        selector: "Weapons[@id='sword_iron']/@base_price".into(),
                        contributions: price_contribs,
                    },
                    SltPlannedCell {
                        selector: "Weapons[@id='sword_iron']/@weight".into(),
                        contributions: vec![
                            SltContribution {
                                mod_id: "mod_a".into(),
                                load_index: idx_a,
                                op_seq: 2,
                                op: SltOp::Add(0.5),
                                exclusive: false,
                            },
                            SltContribution {
                                mod_id: "mod_b".into(),
                                load_index: idx_b,
                                op_seq: 2,
                                op: SltOp::Multiply(2.0),
                                exclusive: false,
                            },
                        ],
                    },
                    SltPlannedCell {
                        selector: "Weapons[@id='sword_iron']/@title".into(),
                        contributions: vec![SltContribution {
                            mod_id: "mod_a".into(),
                            load_index: idx_a,
                            op_seq: 3,
                            op: SltOp::Override {
                                value: SltInputValue::Text("Tempered Iron Sword".into()),
                                priority: 0,
                                weak: false,
                            },
                            exclusive: false,
                        }],
                    },
                ],
            }
        };

        let mut db_ab = create_fixture_db();
        let res_ab = compile_slt_plan(&db_ab, &build_plan(true)).unwrap();
        execute_slt_statements(&mut db_ab, &res_ab.statements).unwrap();

        let mut db_ba = create_fixture_db();
        let res_ba = compile_slt_plan(&db_ba, &build_plan(false)).unwrap();
        execute_slt_statements(&mut db_ba, &res_ba.statements).unwrap();

        // Both orders produce identical SQL statements and final row values:
        // base_price: (30 + 10) * 1.5 = 60
        // weight: (4.0 + 0.5) * 2.0 = 9.0
        assert_eq!(res_ab.statements, res_ba.statements);
        let row_ab: (i64, f64, String) = db_ab
            .query_row(
                "SELECT base_price, weight, title FROM Weapons WHERE id = 'sword_iron'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        let row_ba: (i64, f64, String) = db_ba
            .query_row(
                "SELECT base_price, weight, title FROM Weapons WHERE id = 'sword_iron'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(row_ab, (60, 9.0, "Tempered Iron Sword".to_owned()));
        assert_eq!(row_ab, row_ba);
    }

    #[test]
    fn writing_null_or_removing_column_is_refused() {
        let db = create_fixture_db();
        let null_plan = SltPatchPlan {
            schema: SLT_PATCH_PLAN_SCHEMA.into(),
            target: "Media/Data/Weapons.slt".into(),
            cells: vec![SltPlannedCell {
                selector: "Weapons[@id='sword_iron']/@title".into(),
                contributions: vec![SltContribution {
                    mod_id: "bad_mod".into(),
                    load_index: 0,
                    op_seq: 0,
                    op: SltOp::Override {
                        value: SltInputValue::Null,
                        priority: 0,
                        weak: false,
                    },
                    exclusive: false,
                }],
            }],
        };
        assert!(matches!(
            compile_slt_plan(&db, &null_plan),
            Err(SltPlanError::NullWriteRefused { .. })
        ));

        let remove_plan = SltPatchPlan {
            schema: SLT_PATCH_PLAN_SCHEMA.into(),
            target: "Media/Data/Weapons.slt".into(),
            cells: vec![SltPlannedCell {
                selector: "Weapons[@id='sword_iron']/@title".into(),
                contributions: vec![SltContribution {
                    mod_id: "bad_mod".into(),
                    load_index: 0,
                    op_seq: 0,
                    op: SltOp::Remove,
                    exclusive: false,
                }],
            }],
        };
        assert!(matches!(
            compile_slt_plan(&db, &remove_plan),
            Err(SltPlanError::NullWriteRefused { .. })
        ));
    }

    #[test]
    fn different_selectors_reaching_same_rowid_report_bind_time_override_tie() {
        let mut db = create_fixture_db();
        let plan = SltPatchPlan {
            schema: SLT_PATCH_PLAN_SCHEMA.into(),
            target: "Media/Data/Weapons.slt".into(),
            cells: vec![
                SltPlannedCell {
                    selector: "Weapons[@id='sword_iron']/@base_price".into(),
                    contributions: vec![SltContribution {
                        mod_id: "mod_a".into(),
                        load_index: 0,
                        op_seq: 0,
                        op: SltOp::Override {
                            value: SltInputValue::Int(50),
                            priority: 0,
                            weak: false,
                        },
                        exclusive: false,
                    }],
                },
                SltPlannedCell {
                    selector: "Weapons[@slug='iron_blade']/@base_price".into(),
                    contributions: vec![SltContribution {
                        mod_id: "mod_b".into(),
                        load_index: 1,
                        op_seq: 0,
                        op: SltOp::Override {
                            value: SltInputValue::Int(75),
                            priority: 0,
                            weak: false,
                        },
                        exclusive: false,
                    }],
                },
            ],
        };
        let res = compile_slt_plan(&db, &plan).unwrap();
        assert_eq!(res.override_ties.len(), 1);
        assert_eq!(res.override_ties[0].loser_mod, "mod_a");
        assert_eq!(res.override_ties[0].winner_mod, "mod_b");
        execute_slt_statements(&mut db, &res.statements).unwrap();
        let price: i64 = db
            .query_row(
                "SELECT base_price FROM Weapons WHERE id = 'sword_iron'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(price, 75);
    }
}
