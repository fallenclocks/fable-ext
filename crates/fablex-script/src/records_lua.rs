//! `fablex.residents` and `fablex.settlements`: read-only Lua access to [`WorldRecords`].

use std::collections::BTreeMap;
use std::sync::Arc;

use fablex_bridge_api::{RecordKind, RecordValue, WorldRecord, WorldRecords};
use mlua::{Error as LuaError, Lua, Result as LuaResult, Table, Value};

use crate::runtime::HostShared;

fn fail(func: &str, detail: impl std::fmt::Display) -> LuaError {
    LuaError::RuntimeError(format!("{func}: {detail}"))
}

fn reader<'a>(
    host: &'a HostShared,
    kind: RecordKind,
    func: &str,
) -> LuaResult<&'a dyn WorldRecords> {
    host.engine_bridge
        .query_records()
        .filter(|r| r.supports(kind))
        .ok_or_else(|| {
            fail(
                func,
                format!(
                    "unavailable: {0} are not mapped for this game build yet \
                     (check fablex.{0}.is_available() first)",
                    kind.as_str()
                ),
            )
        })
}

fn value_to_lua(lua: &Lua, value: RecordValue) -> LuaResult<Value> {
    Ok(match value {
        RecordValue::Bool(b) => Value::Boolean(b),
        RecordValue::Int(i) => Value::Integer(i),
        RecordValue::Float(f) => Value::Number(f),
        RecordValue::Text(s) => Value::String(lua.create_string(s)?),
    })
}

/// `reputation.generous` becomes `record.reputation.generous`.
fn record_to_lua(lua: &Lua, record: WorldRecord) -> LuaResult<Table> {
    let out = lua.create_table()?;
    out.raw_set("id", record.id)?;
    for (name, value) in record.fields {
        let value = value_to_lua(lua, value)?;
        match name.split_once('.') {
            None => out.raw_set(name, value)?,
            Some((group, name)) => {
                let table = match out.raw_get::<Value>(group)? {
                    Value::Table(t) => t,
                    _ => {
                        let t = lua.create_table()?;
                        out.raw_set(group, &t)?;
                        t
                    }
                };
                table.raw_set(name, value)?;
            }
        }
    }
    Ok(out)
}

fn filter_arg(func: &str, filter: Option<Table>) -> LuaResult<BTreeMap<String, RecordValue>> {
    let mut out = BTreeMap::new();
    let Some(filter) = filter else {
        return Ok(out);
    };
    for pair in filter.pairs::<Value, Value>() {
        let (key, value) = pair?;
        let Value::String(key) = key else {
            return Err(fail(
                func,
                "a filter is a table such as { settlement = \"3\" }",
            ));
        };
        let key = key.to_string_lossy();
        let value = match value {
            Value::Boolean(b) => RecordValue::Bool(b),
            Value::Integer(i) => RecordValue::Int(i),
            Value::Number(n) => RecordValue::Float(n),
            Value::String(s) => RecordValue::Text(s.to_string_lossy()),
            other => {
                return Err(fail(
                    func,
                    format!(
                        "filter '{key}' must be a string, a number or a boolean (got {})",
                        other.type_name()
                    ),
                ))
            }
        };
        out.insert(key, value);
    }
    Ok(out)
}

/// Builds `fablex.residents` or `fablex.settlements`.
pub(crate) fn build_records_table(
    lua: &Lua,
    host: &Arc<HostShared>,
    kind: RecordKind,
) -> LuaResult<Table> {
    let tbl = lua.create_table()?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "is_available",
        lua.create_function(move |_, field: Option<String>| {
            Ok(h.engine_bridge.query_records().is_some_and(|r| {
                r.supports(kind)
                    && field
                        .as_ref()
                        .is_none_or(|f| f == "id" || r.fields(kind).contains(f))
            }))
        })?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "fields",
        lua.create_function(move |lua, ()| {
            let func = format!("fablex.{}.fields", kind.as_str());
            lua.create_sequence_from(reader(&h, kind, &func)?.fields(kind))
        })?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "all",
        lua.create_function(move |lua, filter: Option<Table>| {
            let func = format!("fablex.{}.all", kind.as_str());
            let reader = reader(&h, kind, &func)?;
            let filter = filter_arg(&func, filter)?;
            let records = reader.records(kind, &filter).map_err(|e| fail(&func, e))?;
            let out = lua.create_table_with_capacity(records.len(), 0)?;
            for (i, record) in records.into_iter().enumerate() {
                out.raw_set(i + 1, record_to_lua(lua, record)?)?;
            }
            Ok(out)
        })?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "get",
        lua.create_function(move |lua, id: Value| {
            let func = format!("fablex.{}.get", kind.as_str());
            let Value::String(id) = id else {
                return Err(fail(
                    &func,
                    format!("'id' must be an ID string (got {})", id.type_name()),
                ));
            };
            reader(&h, kind, &func)?
                .record(kind, &id.to_string_lossy())
                .map_err(|e| fail(&func, e))?
                .map(|record| record_to_lua(lua, record))
                .transpose()
        })?,
    )?;
    Ok(tbl)
}

/// LuaLS stubs for both tables, appended to the generated `fablex_api.lua`.
pub(crate) const RECORDS_LUALS_STUBS: &str = r#"
-- Read-only residents and settlements. Which values a record has depends on what is
-- mapped for the running game build: every field but `id` can be missing.

---@alias FablexRecordFilter table<string, string|number|boolean>

---@class FablexResident
---@field id string the game's own ID, which stays the same in a save
---@field name? string
---@field job? string
---@field trait? string
---@field home? string
---@field settlement? string ID for `fablex.settlements.get`
---@field opinion? number what this resident thinks of the player
---@field alive? boolean
---@field [string] any

---@class FablexResidents
local FablexResidents = {}

---Whether the running game build has residents, or the value called `field` of them
---(such as `"opinion"`).
---@param field? string
---@return boolean
function FablexResidents.is_available(field) end

---Names of the values residents can have on this build, sorted. A name with a dot is a
---group: `mood.anger` is read as `resident.mood.anger`.
---@return string[]
function FablexResidents.fields() end

---Every resident, or those whose values equal all of `filter`. Each call reads the game
---again, so keep the result instead of calling this every frame.
---@param filter? FablexRecordFilter
---@return FablexResident[]
function FablexResidents.all(filter) end

---The resident with this ID, or nil.
---@param id string
---@return FablexResident?
function FablexResidents.get(id) end

---@class FablexSettlement
---@field id string the game's own ID, which stays the same in a save
---@field name? string
---@field reputation? table<string, number> what the settlement knows the player for, by name
---@field [string] any

---@class FablexSettlements
local FablexSettlements = {}

---Whether the running game build has settlements, or the value called `field` of them
---(such as `"reputation.generous"`).
---@param field? string
---@return boolean
function FablexSettlements.is_available(field) end

---Names of the values settlements can have on this build, sorted. A name with a dot is a
---group: `reputation.generous` is read as `settlement.reputation.generous`.
---@return string[]
function FablexSettlements.fields() end

---Every settlement, or those whose values equal all of `filter`.
---@param filter? FablexRecordFilter
---@return FablexSettlement[]
function FablexSettlements.all(filter) end

---The settlement with this ID, or nil.
---@param id string
---@return FablexSettlement?
function FablexSettlements.get(id) end

fablex.residents = FablexResidents
fablex.settlements = FablexSettlements
"#;
