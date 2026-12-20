//! Declarative, transactional forward schema migrations for `<save_slot>.fablex` co-saves.
//!
//! Mods declare their current data version via `cosave.schema` and optional upgrade steps via
//! `cosave.migrations` in `manifest.json`. Each [`CoSaveMigrationStep`] upgrades a mod's isolated
//! `<mod_id>:<slug>` global keys and/or per-actor `(actor, mod_id, slug)` keys from `from` to `to`
//! without executing arbitrary code during save inspection or offline CLI migration.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};

use crate::config::validate_mod_id;
use crate::cosave::{validate_cosave_slug, CoSaveError, CoSaveStore};

/// Maximum number of declarative migration steps permitted per mod manifest.
pub const MAX_COSAVE_MIGRATION_STEPS: usize = 64;

/// Maximum number of operations permitted inside a single [`CoSaveMigrationStep`].
pub const MAX_COSAVE_MIGRATION_OPS: usize = 256;

/// Co-save storage table targeted by a [`CoSaveMigrationOp`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoSaveMigrationScope {
    /// Mod-global `<mod_id>:<slug>` key-value table (default).
    #[default]
    Global,
    /// Per-actor `(actor_id, mod_id, slug)` key-value table across all actors tracked by the mod.
    Actor,
}

impl CoSaveMigrationScope {
    /// Canonical lowercase scope name (`"global"` or `"actor"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Actor => "actor",
        }
    }
}

/// Single declarative operation inside a [`CoSaveMigrationStep`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum CoSaveMigrationOp {
    /// Moves a stored entry (raw bytes or JSON) from `from` to `to`, removing `from`.
    /// When `to` already exists and `overwrite` is `false`, `to` is preserved and `from` is removed.
    RenameKey {
        /// Target co-save table (`global` by default).
        #[serde(default)]
        scope: CoSaveMigrationScope,
        /// Source slug to rename from.
        from: String,
        /// Destination slug to rename to.
        to: String,
        /// Whether to overwrite an existing value at `to` (default `false`).
        #[serde(default)]
        overwrite: bool,
    },
    /// Copies a stored entry (raw bytes or JSON) from `from` to `to` while keeping `from`.
    CopyKey {
        /// Target co-save table (`global` by default).
        #[serde(default)]
        scope: CoSaveMigrationScope,
        /// Source slug to copy from.
        from: String,
        /// Destination slug to copy into.
        to: String,
        /// Whether to overwrite an existing value at `to` (default `false`).
        #[serde(default)]
        overwrite: bool,
    },
    /// Deletes `key` if present.
    DeleteKey {
        /// Target co-save table (`global` by default).
        #[serde(default)]
        scope: CoSaveMigrationScope,
        /// Slug to delete.
        key: String,
    },
    /// Writes JSON `value` at `key` only when `key` is currently absent.
    SetDefault {
        /// Target co-save table (`global` by default).
        #[serde(default)]
        scope: CoSaveMigrationScope,
        /// Slug to initialize when missing.
        key: String,
        /// Default JSON payload to serialize.
        value: Value,
    },
    /// Unconditionally writes JSON `value` at `key`.
    SetValue {
        /// Target co-save table (`global` by default).
        #[serde(default)]
        scope: CoSaveMigrationScope,
        /// Slug to set.
        key: String,
        /// JSON payload to serialize.
        value: Value,
    },
    /// Affine + clamp transform (`v' = clamp(v * scale + offset, min, max)`) on a JSON numeric entry.
    TransformNumber {
        /// Target co-save table (`global` by default).
        #[serde(default)]
        scope: CoSaveMigrationScope,
        /// Slug holding a JSON number.
        key: String,
        /// Multiplicative scale factor (default `1.0`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scale: Option<Number>,
        /// Additive offset applied after `scale` (default `0.0`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<Number>,
        /// Optional inclusive lower clamp bound.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<Number>,
        /// Optional inclusive upper clamp bound.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<Number>,
        /// Round the resulting number to the nearest integer (`i64`) before serializing.
        #[serde(default)]
        round: bool,
    },
    /// Wraps an existing JSON payload `V` at `key` into `{ "<field>": V, ...defaults }`.
    /// Idempotent when `V` is already a JSON object containing `field`.
    WrapInObject {
        /// Target co-save table (`global` by default).
        #[serde(default)]
        scope: CoSaveMigrationScope,
        /// Slug holding a JSON value to wrap.
        key: String,
        /// Object property name under which the previous value is placed (`1..=128` chars).
        field: String,
        /// Optional sibling default fields merged into the resulting JSON object when absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        defaults: Option<Map<String, Value>>,
    },
}

impl CoSaveMigrationOp {
    /// Validates structural constraints matching `schemas/manifest.schema.json`.
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::RenameKey { from, to, .. } | Self::CopyKey { from, to, .. } => {
                validate_cosave_slug(from).map_err(|e| format!("from: {e}"))?;
                validate_cosave_slug(to).map_err(|e| format!("to: {e}"))?;
            }
            Self::DeleteKey { key, .. }
            | Self::SetDefault { key, .. }
            | Self::SetValue { key, .. } => {
                validate_cosave_slug(key).map_err(|e| format!("key: {e}"))?;
            }
            Self::TransformNumber {
                key,
                scale,
                offset,
                min,
                max,
                ..
            } => {
                validate_cosave_slug(key).map_err(|e| format!("key: {e}"))?;
                for (label, num) in [
                    ("scale", scale.as_ref()),
                    ("offset", offset.as_ref()),
                    ("min", min.as_ref()),
                    ("max", max.as_ref()),
                ] {
                    if let Some(n) = num {
                        let Some(f) = n.as_f64() else {
                            return Err(format!(
                                "transform_number.{label} ({n}) is not representable as finite f64"
                            ));
                        };
                        if !f.is_finite() {
                            return Err(format!("transform_number.{label} must be finite"));
                        }
                    }
                }
                if let (Some(lo_n), Some(hi_n)) = (min.as_ref(), max.as_ref()) {
                    if let (Some(lo), Some(hi)) = (lo_n.as_f64(), hi_n.as_f64()) {
                        if lo > hi {
                            return Err(format!(
                                "transform_number.min ({lo}) must be <= max ({hi})"
                            ));
                        }
                    }
                }
            }
            Self::WrapInObject { key, field, .. } => {
                validate_cosave_slug(key).map_err(|e| format!("key: {e}"))?;
                let field_len = field.chars().count();
                if field_len == 0 || field_len > 128 {
                    return Err(format!(
                        "wrap_in_object.field length {field_len} must be between 1 and 128 characters"
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Declarative schema upgrade step from version `from` to version `to` (`from < to`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoSaveMigrationStep {
    /// Source `cosave.schema` version (`>= 1`).
    pub from: u32,
    /// Target `cosave.schema` version (`> from` and `<= cosave.schema`).
    pub to: u32,
    /// Optional human-readable description (`<= 256` Unicode characters).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Non-empty ordered list of operations (`1..=256`).
    pub ops: Vec<CoSaveMigrationOp>,
}

/// Validates a mod's `cosave.schema` and `cosave.migrations` list against
/// `schemas/manifest.schema.json` and semantic DAG invariants.
pub fn validate_cosave_migrations(
    target_schema: u32,
    steps: &[CoSaveMigrationStep],
) -> Result<(), String> {
    if target_schema == 0 {
        return Err("cosave.schema must be >= 1".to_owned());
    }
    if steps.len() > MAX_COSAVE_MIGRATION_STEPS {
        return Err(format!(
            "cosave.migrations lists {} steps (maximum {MAX_COSAVE_MIGRATION_STEPS})",
            steps.len()
        ));
    }
    let mut by_from = BTreeMap::new();
    for (idx, step) in steps.iter().enumerate() {
        if step.from == 0 {
            return Err(format!("cosave.migrations[{idx}].from must be >= 1"));
        }
        if step.to < 2 {
            return Err(format!("cosave.migrations[{idx}].to must be >= 2"));
        }
        if step.from >= step.to {
            return Err(format!(
                "cosave.migrations[{idx}] must advance forward (from={} must be < to={})",
                step.from, step.to
            ));
        }
        if step.to > target_schema {
            return Err(format!(
                "cosave.migrations[{idx}].to ({}) exceeds declared cosave.schema ({target_schema})",
                step.to
            ));
        }
        if let Some(ref desc) = step.description {
            let len = desc.chars().count();
            if len > 256 {
                return Err(format!(
                    "cosave.migrations[{idx}].description length {len} exceeds 256 characters"
                ));
            }
        }
        if step.ops.is_empty() || step.ops.len() > MAX_COSAVE_MIGRATION_OPS {
            return Err(format!(
                "cosave.migrations[{idx}].ops count {} must be in 1..={MAX_COSAVE_MIGRATION_OPS}",
                step.ops.len()
            ));
        }
        if by_from.insert(step.from, step.to).is_some() {
            return Err(format!(
                "duplicate cosave.migrations step starting from schema version {}",
                step.from
            ));
        }
        for (op_idx, op) in step.ops.iter().enumerate() {
            op.validate().map_err(|e| {
                format!(
                    "cosave.migrations[{idx}] ({}->{}), op #{op_idx}: {e}",
                    step.from, step.to
                )
            })?;
        }
    }
    Ok(())
}

/// Outcome category for [`CoSaveStore::migrate_mod_schema`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModMigrationStatus {
    /// Mod has no data or ledger entry in this co-save.
    NoData,
    /// Saved schema version already matches `target_schema`.
    UpToDate,
    /// Forward migration chain succeeded and upgraded the mod's data to `target_schema`.
    Migrated,
}

/// Structured summary returned after migrating one mod's co-save namespace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModMigrationReport {
    /// Migrated mod identifier.
    pub mod_id: String,
    /// Outcome status (`no_data`, `up_to_date`, or `migrated`).
    pub status: ModMigrationStatus,
    /// Schema version before migration (`target_schema` when `NoData`).
    pub from_schema: u32,
    /// Schema version after migration.
    pub to_schema: u32,
    /// Number of [`CoSaveMigrationStep`]s executed.
    pub steps_applied: usize,
    /// Total [`CoSaveMigrationOp`]s executed across all applied steps.
    pub ops_executed: usize,
    /// Number of global or per-actor entries created, modified, renamed, or deleted.
    pub entries_changed: usize,
}

/// Errors returned when validating or executing a declarative co-save migration.
#[derive(Debug, thiserror::Error)]
pub enum CoSaveMigrationError {
    /// Invalid `mod_id` or migration plan definition.
    #[error("invalid co-save migration definition for '{mod_id}': {reason}")]
    InvalidPlan {
        /// Mod identifier.
        mod_id: String,
        /// Validation failure reason.
        reason: String,
    },
    /// Saved data was written by a newer schema version than `target_schema` (`FX-E409`).
    #[error("co-save for '{mod_id}' is at schema v{saved_schema}, newer than installed v{target_schema}")]
    Downgrade {
        /// Mod identifier.
        mod_id: String,
        /// Saved schema version in the co-save ledger.
        saved_schema: u32,
        /// Installed mod's target schema version.
        target_schema: u32,
    },
    /// No contiguous sequence of migration steps connects `from_schema` to `target_schema`.
    #[error("no co-save migration path for '{mod_id}' from v{from_schema} to v{target_schema} (missing step from v{stuck_at})")]
    MissingMigrationPath {
        /// Mod identifier.
        mod_id: String,
        /// Saved schema version.
        from_schema: u32,
        /// Installed target schema version.
        target_schema: u32,
        /// Version at which no outgoing `from` step existed.
        stuck_at: u32,
    },
    /// A migration operation encountered incompatible JSON data (e.g. `transform_number` on a non-number).
    #[error(
        "co-save migration failed for '{mod_id}' (v{step_from}->v{step_to}, key '{key}'): {reason}"
    )]
    DataMismatch {
        /// Mod identifier.
        mod_id: String,
        /// Step source version.
        step_from: u32,
        /// Step destination version.
        step_to: u32,
        /// Key slug that failed transformation.
        key: String,
        /// Detailed failure explanation.
        reason: String,
    },
    /// Underlying [`CoSaveError`] (e.g. quota or value-size cap exceeded).
    #[error("co-save storage error while migrating '{mod_id}': {source}")]
    Storage {
        /// Mod identifier.
        mod_id: String,
        /// Underlying storage error.
        #[source]
        source: CoSaveError,
    },
}

impl CoSaveStore {
    /// Transactionally upgrades `mod_id`'s global and per-actor co-save entries from its recorded
    /// ledger schema version up to `target_schema` using declarative `steps`.
    ///
    /// - If `mod_id` holds no data and no ledger row, returns [`ModMigrationStatus::NoData`].
    /// - If `mod_id` is already at `target_schema`, returns [`ModMigrationStatus::UpToDate`].
    /// - If `mod_id`'s saved schema is newer than `target_schema`, leaves all data untouched and
    ///   returns [`CoSaveMigrationError::Downgrade`].
    /// - If any step or operation fails, `self` remains completely unmodified.
    pub fn migrate_mod_schema(
        &mut self,
        mod_id: &str,
        target_schema: u32,
        steps: &[CoSaveMigrationStep],
    ) -> Result<ModMigrationReport, CoSaveMigrationError> {
        validate_mod_id(mod_id).map_err(|e| CoSaveMigrationError::InvalidPlan {
            mod_id: mod_id.to_owned(),
            reason: e.to_string(),
        })?;
        validate_cosave_migrations(target_schema, steps).map_err(|reason| {
            CoSaveMigrationError::InvalidPlan {
                mod_id: mod_id.to_owned(),
                reason,
            }
        })?;

        let has_data = self.mods_with_data().contains(mod_id);
        let ledger_ver = self.mod_schema_version(mod_id);
        if !has_data && ledger_ver.is_none() {
            return Ok(ModMigrationReport {
                mod_id: mod_id.to_owned(),
                status: ModMigrationStatus::NoData,
                from_schema: target_schema,
                to_schema: target_schema,
                steps_applied: 0,
                ops_executed: 0,
                entries_changed: 0,
            });
        }

        let current_schema = ledger_ver.unwrap_or(1).max(1);
        if current_schema == target_schema {
            return Ok(ModMigrationReport {
                mod_id: mod_id.to_owned(),
                status: ModMigrationStatus::UpToDate,
                from_schema: current_schema,
                to_schema: target_schema,
                steps_applied: 0,
                ops_executed: 0,
                entries_changed: 0,
            });
        }
        if current_schema > target_schema {
            return Err(CoSaveMigrationError::Downgrade {
                mod_id: mod_id.to_owned(),
                saved_schema: current_schema,
                target_schema,
            });
        }

        // Resolve deterministic step chain `current_schema -> ... -> target_schema`.
        let step_map: BTreeMap<u32, &CoSaveMigrationStep> =
            steps.iter().map(|s| (s.from, s)).collect();
        let mut chain: Vec<&CoSaveMigrationStep> = Vec::new();
        let mut cursor = current_schema;
        while cursor < target_schema {
            let Some(&step) = step_map.get(&cursor) else {
                if !has_data {
                    // Empty ledger row with zero stored entries can advance cleanly.
                    break;
                }
                return Err(CoSaveMigrationError::MissingMigrationPath {
                    mod_id: mod_id.to_owned(),
                    from_schema: current_schema,
                    target_schema,
                    stuck_at: cursor,
                });
            };
            chain.push(step);
            cursor = step.to;
        }

        // Execute against an isolated clone so partial failure never mutates `self`.
        let mut working = self.clone();
        // A rename releases its source before inserting the destination. Allow a
        // loaded over-budget mod to reuse those bytes, but never grow its footprint.
        let limit = self.mod_total_limit();
        working.set_mod_total_limit(limit.max(self.mod_total_bytes(mod_id)));
        let mut ops_executed = 0usize;
        let mut entries_changed = 0usize;

        for step in &chain {
            for op in &step.ops {
                let changed = apply_migration_op(&mut working, mod_id, step.from, step.to, op)?;
                ops_executed += 1;
                entries_changed += changed;
            }
        }

        working
            .set_mod_schema_version(mod_id, target_schema)
            .map_err(|source| CoSaveMigrationError::Storage {
                mod_id: mod_id.to_owned(),
                source,
            })?;
        working
            .set_mod_parked(mod_id, false)
            .map_err(|source| CoSaveMigrationError::Storage {
                mod_id: mod_id.to_owned(),
                source,
            })?;

        working.set_mod_total_limit(limit);
        *self = working;
        Ok(ModMigrationReport {
            mod_id: mod_id.to_owned(),
            status: ModMigrationStatus::Migrated,
            from_schema: current_schema,
            to_schema: target_schema,
            steps_applied: chain.len(),
            ops_executed,
            entries_changed,
        })
    }
}

fn apply_migration_op(
    store: &mut CoSaveStore,
    mod_id: &str,
    step_from: u32,
    step_to: u32,
    op: &CoSaveMigrationOp,
) -> Result<usize, CoSaveMigrationError> {
    let map_storage = |source: CoSaveError| CoSaveMigrationError::Storage {
        mod_id: mod_id.to_owned(),
        source,
    };

    let mut scoped = store.scoped_mut(mod_id).map_err(map_storage)?;
    match op {
        CoSaveMigrationOp::RenameKey {
            scope,
            from,
            to,
            overwrite,
        } => {
            if from == to {
                return Ok(0);
            }
            match scope {
                CoSaveMigrationScope::Global => {
                    let Some(val) = scoped.get(from).map_err(map_storage)?.map(<[u8]>::to_vec)
                    else {
                        return Ok(0);
                    };
                    let dest_exists = scoped.get(to).map_err(map_storage)?.is_some();
                    scoped.delete(from).map_err(map_storage)?;
                    if !dest_exists || *overwrite {
                        scoped.set(to, val).map_err(map_storage)?;
                    }
                    Ok(1)
                }
                CoSaveMigrationScope::Actor => {
                    let actors = scoped.actor_ids();
                    let mut changed = 0usize;
                    for actor_id in actors {
                        let mut av = scoped.actor(actor_id).map_err(map_storage)?;
                        let Some(val) = av.get(from).map_err(map_storage)?.map(<[u8]>::to_vec)
                        else {
                            continue;
                        };
                        let dest_exists = av.get(to).map_err(map_storage)?.is_some();
                        av.delete(from).map_err(map_storage)?;
                        if !dest_exists || *overwrite {
                            av.set(to, val).map_err(map_storage)?;
                        }
                        changed += 1;
                    }
                    Ok(changed)
                }
            }
        }
        CoSaveMigrationOp::CopyKey {
            scope,
            from,
            to,
            overwrite,
        } => {
            if from == to {
                return Ok(0);
            }
            match scope {
                CoSaveMigrationScope::Global => {
                    let Some(val) = scoped.get(from).map_err(map_storage)?.map(<[u8]>::to_vec)
                    else {
                        return Ok(0);
                    };
                    let dest_exists = scoped.get(to).map_err(map_storage)?.is_some();
                    if !dest_exists || *overwrite {
                        scoped.set(to, val).map_err(map_storage)?;
                        Ok(1)
                    } else {
                        Ok(0)
                    }
                }
                CoSaveMigrationScope::Actor => {
                    let actors = scoped.actor_ids();
                    let mut changed = 0usize;
                    for actor_id in actors {
                        let mut av = scoped.actor(actor_id).map_err(map_storage)?;
                        let Some(val) = av.get(from).map_err(map_storage)?.map(<[u8]>::to_vec)
                        else {
                            continue;
                        };
                        let dest_exists = av.get(to).map_err(map_storage)?.is_some();
                        if !dest_exists || *overwrite {
                            av.set(to, val).map_err(map_storage)?;
                            changed += 1;
                        }
                    }
                    Ok(changed)
                }
            }
        }
        CoSaveMigrationOp::DeleteKey { scope, key } => match scope {
            CoSaveMigrationScope::Global => {
                Ok(usize::from(scoped.delete(key).map_err(map_storage)?))
            }
            CoSaveMigrationScope::Actor => {
                let actors = scoped.actor_ids();
                let mut changed = 0usize;
                for actor_id in actors {
                    let mut av = scoped.actor(actor_id).map_err(map_storage)?;
                    if av.delete(key).map_err(map_storage)? {
                        changed += 1;
                    }
                }
                Ok(changed)
            }
        },
        CoSaveMigrationOp::SetDefault { scope, key, value } => match scope {
            CoSaveMigrationScope::Global => {
                if scoped.get(key).map_err(map_storage)?.is_none() {
                    scoped.set_json(key, value).map_err(map_storage)?;
                    Ok(1)
                } else {
                    Ok(0)
                }
            }
            CoSaveMigrationScope::Actor => {
                let actors = scoped.actor_ids();
                let mut changed = 0usize;
                for actor_id in actors {
                    let mut av = scoped.actor(actor_id).map_err(map_storage)?;
                    if av.get(key).map_err(map_storage)?.is_none() {
                        av.set_json(key, value).map_err(map_storage)?;
                        changed += 1;
                    }
                }
                Ok(changed)
            }
        },
        CoSaveMigrationOp::SetValue { scope, key, value } => match scope {
            CoSaveMigrationScope::Global => {
                scoped.set_json(key, value).map_err(map_storage)?;
                Ok(1)
            }
            CoSaveMigrationScope::Actor => {
                let actors = scoped.actor_ids();
                let mut changed = 0usize;
                for actor_id in actors {
                    let mut av = scoped.actor(actor_id).map_err(map_storage)?;
                    av.set_json(key, value).map_err(map_storage)?;
                    changed += 1;
                }
                Ok(changed)
            }
        },
        CoSaveMigrationOp::TransformNumber {
            scope,
            key,
            scale,
            offset,
            min,
            max,
            round,
        } => {
            let transform_bytes = |raw: &[u8]| -> Result<Vec<u8>, CoSaveMigrationError> {
                let parsed: Value = serde_json::from_slice(raw).map_err(|e| {
                    CoSaveMigrationError::DataMismatch {
                        mod_id: mod_id.to_owned(),
                        step_from,
                        step_to,
                        key: key.clone(),
                        reason: format!("stored value is not valid JSON: {e}"),
                    }
                })?;
                let Some(num) = parsed.as_number() else {
                    return Err(CoSaveMigrationError::DataMismatch {
                        mod_id: mod_id.to_owned(),
                        step_from,
                        step_to,
                        key: key.clone(),
                        reason: format!("expected JSON number, found {parsed}"),
                    });
                };
                let was_int = num.is_i64() || num.is_u64();
                let base = num
                    .as_f64()
                    .ok_or_else(|| CoSaveMigrationError::DataMismatch {
                        mod_id: mod_id.to_owned(),
                        step_from,
                        step_to,
                        key: key.clone(),
                        reason: "stored JSON number is not representable as f64".to_owned(),
                    })?;
                let s = scale.as_ref().and_then(Number::as_f64).unwrap_or(1.0);
                let o = offset.as_ref().and_then(Number::as_f64).unwrap_or(0.0);
                let mut next = base * s + o;
                if let Some(lo) = min.as_ref().and_then(Number::as_f64) {
                    next = next.max(lo);
                }
                if let Some(hi) = max.as_ref().and_then(Number::as_f64) {
                    next = next.min(hi);
                }
                if *round {
                    next = next.round();
                }
                if !next.is_finite() {
                    return Err(CoSaveMigrationError::DataMismatch {
                        mod_id: mod_id.to_owned(),
                        step_from,
                        step_to,
                        key: key.clone(),
                        reason: "transformed numeric value overflowed to non-finite float"
                            .to_owned(),
                    });
                }
                let out_val = if (*round || (was_int && next.fract() == 0.0))
                    && next >= (i64::MIN as f64)
                    && next <= (i64::MAX as f64)
                {
                    Value::Number(Number::from(next as i64))
                } else {
                    Number::from_f64(next).map(Value::Number).ok_or_else(|| {
                        CoSaveMigrationError::DataMismatch {
                            mod_id: mod_id.to_owned(),
                            step_from,
                            step_to,
                            key: key.clone(),
                            reason: "transformed float cannot be encoded in JSON".to_owned(),
                        }
                    })?
                };
                serde_json::to_vec(&out_val).map_err(|source| CoSaveMigrationError::Storage {
                    mod_id: mod_id.to_owned(),
                    source: CoSaveError::Json { source },
                })
            };

            match scope {
                CoSaveMigrationScope::Global => {
                    let Some(existing) = scoped.get(key).map_err(map_storage)?.map(<[u8]>::to_vec)
                    else {
                        return Ok(0);
                    };
                    let next_bytes = transform_bytes(&existing)?;
                    scoped.set(key, next_bytes).map_err(map_storage)?;
                    Ok(1)
                }
                CoSaveMigrationScope::Actor => {
                    let actors = scoped.actor_ids();
                    let mut changed = 0usize;
                    for actor_id in actors {
                        let mut av = scoped.actor(actor_id).map_err(map_storage)?;
                        let Some(existing) = av.get(key).map_err(map_storage)?.map(<[u8]>::to_vec)
                        else {
                            continue;
                        };
                        let next_bytes = transform_bytes(&existing)?;
                        av.set(key, next_bytes).map_err(map_storage)?;
                        changed += 1;
                    }
                    Ok(changed)
                }
            }
        }
        CoSaveMigrationOp::WrapInObject {
            scope,
            key,
            field,
            defaults,
        } => {
            let wrap_bytes = |raw: &[u8]| -> Result<Vec<u8>, CoSaveMigrationError> {
                let parsed: Value = serde_json::from_slice(raw).map_err(|e| {
                    CoSaveMigrationError::DataMismatch {
                        mod_id: mod_id.to_owned(),
                        step_from,
                        step_to,
                        key: key.clone(),
                        reason: format!("stored value is not valid JSON: {e}"),
                    }
                })?;
                let mut obj = match parsed {
                    Value::Object(existing_map) if existing_map.contains_key(field) => existing_map,
                    other => {
                        let mut map = Map::new();
                        map.insert(field.clone(), other);
                        map
                    }
                };
                if let Some(extra) = defaults {
                    for (k, v) in extra {
                        obj.entry(k.clone()).or_insert_with(|| v.clone());
                    }
                }
                serde_json::to_vec(&Value::Object(obj)).map_err(|source| {
                    CoSaveMigrationError::Storage {
                        mod_id: mod_id.to_owned(),
                        source: CoSaveError::Json { source },
                    }
                })
            };

            match scope {
                CoSaveMigrationScope::Global => {
                    let Some(existing) = scoped.get(key).map_err(map_storage)?.map(<[u8]>::to_vec)
                    else {
                        return Ok(0);
                    };
                    let next_bytes = wrap_bytes(&existing)?;
                    scoped.set(key, next_bytes).map_err(map_storage)?;
                    Ok(1)
                }
                CoSaveMigrationScope::Actor => {
                    let actors = scoped.actor_ids();
                    let mut changed = 0usize;
                    for actor_id in actors {
                        let mut av = scoped.actor(actor_id).map_err(map_storage)?;
                        let Some(existing) = av.get(key).map_err(map_storage)?.map(<[u8]>::to_vec)
                        else {
                            continue;
                        };
                        let next_bytes = wrap_bytes(&existing)?;
                        av.set(key, next_bytes).map_err(map_storage)?;
                        changed += 1;
                    }
                    Ok(changed)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn multi_step_global_and_actor_migration_upgrades_and_commits_atomically() {
        let mut store = CoSaveStore::new();
        {
            let mut s = store.scoped_mut("oakvale_bank").unwrap();
            s.set_json("gold", &json!(120)).unwrap();
            s.set_json("legacy_flag", &json!(true)).unwrap();
            let mut a1 = s.actor(42).unwrap();
            a1.set_json("debt", &json!(50)).unwrap();
        }
        store.set_mod_schema_version("oakvale_bank", 1).unwrap();

        let steps: Vec<CoSaveMigrationStep> = serde_json::from_value(json!([
            {
                "from": 1,
                "to": 2,
                "description": "Rename gold -> balance, scale by 10, drop legacy_flag",
                "ops": [
                    { "op": "rename_key", "from": "gold", "to": "balance" },
                    { "op": "transform_number", "key": "balance", "scale": 10, "offset": 5 },
                    { "op": "delete_key", "key": "legacy_flag" },
                    { "op": "set_default", "key": "tier", "value": "bronze" }
                ]
            },
            {
                "from": 2,
                "to": 3,
                "description": "Wrap balance in account object and double actor debt",
                "ops": [
                    {
                        "op": "wrap_in_object",
                        "key": "balance",
                        "field": "coins",
                        "defaults": { "currency": "guild_seals" }
                    },
                    {
                        "op": "transform_number",
                        "scope": "actor",
                        "key": "debt",
                        "scale": 1.5,
                        "max": 100,
                        "round": true
                    }
                ]
            }
        ]))
        .unwrap();

        let report = store.migrate_mod_schema("oakvale_bank", 3, &steps).unwrap();
        assert_eq!(report.status, ModMigrationStatus::Migrated);
        assert_eq!(report.from_schema, 1);
        assert_eq!(report.to_schema, 3);
        assert_eq!(report.steps_applied, 2);
        assert_eq!(store.mod_schema_version("oakvale_bank"), Some(3));

        let view = store.scoped("oakvale_bank").unwrap();
        assert_eq!(view.get("gold").unwrap(), None);
        assert_eq!(view.get("legacy_flag").unwrap(), None);
        assert_eq!(
            view.get_json::<Value>("tier").unwrap(),
            Some(json!("bronze"))
        );
        assert_eq!(
            view.get_json::<Value>("balance").unwrap(),
            Some(json!({ "coins": 1205, "currency": "guild_seals" }))
        );
        assert_eq!(
            view.actor(42).unwrap().get_json::<Value>("debt").unwrap(),
            Some(json!(75))
        );

        // Running a second time is idempotent (`UpToDate`).
        let second = store.migrate_mod_schema("oakvale_bank", 3, &steps).unwrap();
        assert_eq!(second.status, ModMigrationStatus::UpToDate);
    }

    #[test]
    fn combined_budget_migration_reuses_source_bytes_and_rolls_back_growth() {
        let mut store = CoSaveStore::new();
        store.set_journal_enabled(true);
        store.scoped_mut("mod_a").unwrap().set("old", b"1").unwrap();
        store.set_mod_schema_version("mod_a", 1).unwrap();
        store.set_mod_total_limit(store.mod_total_bytes("mod_a"));
        let before = store.clone();
        let mut steps: Vec<CoSaveMigrationStep> = serde_json::from_value(json!([{
            "from": 1, "to": 2, "ops": [
                {"op":"rename_key", "from":"old", "to":"new"},
                {"op":"copy_key", "from":"new", "to":"extra"}
            ]
        }]))
        .unwrap();
        let err = store.migrate_mod_schema("mod_a", 2, &steps).unwrap_err();
        assert!(matches!(
            err,
            CoSaveMigrationError::Storage {
                source: CoSaveError::ModQuotaExceeded { .. },
                ..
            }
        ));
        assert_eq!(store, before);
        steps[0].ops.pop();
        store.migrate_mod_schema("mod_a", 2, &steps).unwrap();
        assert_eq!(store.mod_schema_version("mod_a"), Some(2));
        assert_eq!(store.mod_total_bytes("mod_a"), store.mod_total_limit());
    }

    #[test]
    fn failed_migration_rolls_back_without_partial_writes() {
        let mut store = CoSaveStore::new();
        {
            let mut s = store.scoped_mut("quest_mod").unwrap();
            s.set_json("stage", &json!("intro")).unwrap();
        }
        store.set_mod_schema_version("quest_mod", 1).unwrap();
        let before = store.clone();

        let bad_steps: Vec<CoSaveMigrationStep> = serde_json::from_value(json!([
            {
                "from": 1,
                "to": 2,
                "ops": [
                    { "op": "rename_key", "from": "stage", "to": "phase" },
                    { "op": "transform_number", "key": "phase", "scale": 2 }
                ]
            }
        ]))
        .unwrap();

        let err = store
            .migrate_mod_schema("quest_mod", 2, &bad_steps)
            .unwrap_err();
        assert!(matches!(err, CoSaveMigrationError::DataMismatch { .. }));
        assert_eq!(store, before, "failed migration must leave store untouched");
    }

    #[test]
    fn serde_rejects_unknown_fields_and_invalid_step_graphs() {
        assert!(serde_json::from_value::<CoSaveMigrationOp>(json!({
            "op": "delete_key",
            "key": "gold",
            "unexpected": 1
        }))
        .is_err());

        let backward: Vec<CoSaveMigrationStep> = serde_json::from_value(json!([
            { "from": 2, "to": 2, "ops": [{ "op": "delete_key", "key": "a" }] }
        ]))
        .unwrap();
        assert!(validate_cosave_migrations(3, &backward).is_err());

        let over_target: Vec<CoSaveMigrationStep> = serde_json::from_value(json!([
            { "from": 1, "to": 4, "ops": [{ "op": "delete_key", "key": "a" }] }
        ]))
        .unwrap();
        assert!(validate_cosave_migrations(3, &over_target).is_err());
    }
}
