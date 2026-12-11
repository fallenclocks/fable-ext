//! `fablex.content`: read the new items mods declare in `content/*.json`.
//!
//! Records are read-only from Lua. Every mod sees every record, so a framework mod (stats,
//! loot, shops) can find the records that carry its `ext` keys at load and act on them.

use std::sync::Arc;

use fablex_scene::{ContentRecord, ContentRegistry};
use mlua::{Lua, Result as LuaResult, Table, Value};

use crate::runtime::HostShared;
use crate::sandbox::json_to_lua;

fn rt(msg: String) -> mlua::Error {
    mlua::Error::RuntimeError(msg)
}

fn registry(host: &HostShared) -> Option<Arc<ContentRegistry>> {
    host.content
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

fn record_table(lua: &Lua, reg: &ContentRegistry, rec: &ContentRecord) -> LuaResult<Table> {
    let t = lua.create_table()?;
    t.raw_set("id", rec.id.as_str())?;
    t.raw_set("kind", rec.kind.as_str())?;
    t.raw_set("mod", rec.mod_id.as_str())?;
    t.raw_set("template", rec.template.as_str())?;
    if let Some(name) = &rec.name {
        t.raw_set("name", name.as_str())?;
    }
    t.raw_set("created", reg.is_created(&rec.id))?;
    let assets = lua.create_table()?;
    for (role, vp) in &rec.assets {
        assets.raw_set(role.as_str(), vp.as_str())?;
    }
    t.raw_set("assets", assets)?;
    let ext = lua.create_table()?;
    for (k, v) in &rec.ext {
        ext.raw_set(k.as_str(), json_to_lua(lua, v)?)?;
    }
    t.raw_set("ext", ext)?;
    Ok(t)
}

fn str_arg(func: &str, name: &str, v: &Value) -> LuaResult<String> {
    match v {
        Value::String(s) => Ok(s.to_str()?.to_string()),
        other => Err(rt(format!(
            "{func}: {name} must be a string (got {})",
            other.type_name()
        ))),
    }
}

/// Builds the `fablex.content` table.
pub(crate) fn build_content_table(lua: &Lua, host: &Arc<HostShared>) -> LuaResult<Table> {
    let tbl = lua.create_table()?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "is_available",
        lua.create_function(move |_, ()| Ok(h.engine_bridge.query_content().is_some()))?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "get",
        lua.create_function(move |lua, id: Value| {
            let id = str_arg("fablex.content.get", "id", &id)?;
            let Some(reg) = registry(&h) else {
                return Ok(Value::Nil);
            };
            match reg.get(&id) {
                Some(rec) => Ok(Value::Table(record_table(lua, &reg, rec)?)),
                None => Ok(Value::Nil),
            }
        })?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "list",
        lua.create_function(move |lua, filter: Value| {
            const F: &str = "fablex.content.list";
            let (mut kind, mut mod_id, mut ext_key) = (None, None, None);
            match &filter {
                Value::Nil => {}
                Value::Table(t) => {
                    for pair in t.pairs::<Value, Value>() {
                        let (k, v) = pair?;
                        let key = str_arg(F, "filter key", &k)?;
                        let val = str_arg(F, &format!("filter.{key}"), &v)?;
                        match key.as_str() {
                            "kind" => kind = Some(val),
                            "mod" => mod_id = Some(val),
                            "ext" => ext_key = Some(val),
                            other => {
                                return Err(rt(format!(
                                    "{F}: unknown filter '{other}' (use kind, mod or ext)"
                                )))
                            }
                        }
                    }
                }
                other => {
                    return Err(rt(format!(
                        "{F}: filter must be a table or nil (got {})",
                        other.type_name()
                    )))
                }
            }
            let out = lua.create_table()?;
            let Some(reg) = registry(&h) else {
                return Ok(out);
            };
            let mut n = 0;
            for rec in reg.iter() {
                if kind.as_deref().is_some_and(|k| k != rec.kind.as_str())
                    || mod_id.as_deref().is_some_and(|m| m != rec.mod_id)
                    || ext_key.as_deref().is_some_and(|k| !rec.ext.contains_key(k))
                {
                    continue;
                }
                n += 1;
                out.raw_set(n, rec.id.as_str())?;
            }
            Ok(out)
        })?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "ext",
        lua.create_function(move |lua, (id, key): (Value, Value)| {
            const F: &str = "fablex.content.ext";
            let id = str_arg(F, "id", &id)?;
            let key = str_arg(F, "key", &key)?;
            let Some(reg) = registry(&h) else {
                return Ok(Value::Nil);
            };
            match reg.get(&id).and_then(|r| r.ext.get(&key)) {
                Some(v) => json_to_lua(lua, v),
                None => Ok(Value::Nil),
            }
        })?,
    )?;

    Ok(tbl)
}

/// LuaLS stubs for `fablex.content`, appended to the generated `fablex_api.lua`.
pub(crate) const CONTENT_LUALS_STUBS: &str = r#"
---New items that mods declare in content/*.json. Records are read-only. Every mod
---sees every record, so a framework mod can find the ones carrying its ext keys.
---@class FablexContent
local FablexContent = {}

---@class FablexContentRecord
---@field id string Full ID, "<mod_id>:<name>".
---@field kind string What the record adds ("item").
---@field mod string Mod that declared it.
---@field template string Full ID of the item it copies.
---@field name? string Display name, if set.
---@field created boolean Whether the game created it (false until the item table is mapped).
---@field assets table<string, string> Asset role to virtual path.
---@field ext table<string, any> Framework data, keyed "<framework>/<key>".

---Whether new items are created in the running game build (capability content.items).
---@return boolean
function FablexContent.is_available() end

---The record with this full ID, or nil.
---@param id string
---@return FablexContentRecord|nil record
function FablexContent.get(id) end

---Full IDs of loaded records, templates before the records that copy them.
---Filter keys: kind, mod, ext (records that carry that ext key).
---@param filter? {kind?: string, mod?: string, ext?: string}
---@return string[]
function FablexContent.list(filter) end

---One ext value of a record, or nil.
---@param id string
---@param key string
---@return any
function FablexContent.ext(id, key) end

---@class FablexApi
---@field content FablexContent
fablex.content = FablexContent
"#;
