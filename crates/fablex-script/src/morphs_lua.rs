//! `fablex.morphs`: write this mod's value on a morph channel of an actor, read values back,
//! list channels and explain an actor's shape.
//!
//! Actors are named like everywhere else: a handle, an actor table from `fablex.actors`, or a
//! persistent ID string (which also works for actors that are not loaded).

use std::sync::Arc;

use fablex_bridge_api::ensure_not_in_pure_phase;
use fablex_character::{MorphCurve, MorphWrite};
use mlua::{Error as LuaError, Lua, MultiValue, Result as LuaResult, Table, Value};

use crate::character_lua::persistent_id_of;
use crate::morphs::MorphError;
use crate::runtime::{HostShared, ModVmHandle};
use crate::sandbox::json_to_lua;

fn err(msg: impl Into<String>) -> LuaError {
    LuaError::RuntimeError(msg.into())
}

fn refusal(lua: &Lua, e: &MorphError) -> LuaResult<MultiValue> {
    Ok(MultiValue::from_vec(vec![
        Value::Nil,
        Value::String(lua.create_string(e.to_string())?),
    ]))
}

/// Reads `{ over = seconds, curve = "smooth"|"linear", save = true }`.
fn parse_opts(value: f32, opts: Option<&Table>) -> LuaResult<MorphWrite> {
    let mut w = MorphWrite::instant(value);
    let Some(t) = opts else {
        return Ok(w);
    };
    for pair in t.clone().pairs::<Value, Value>() {
        let (k, _) = pair?;
        let key = match &k {
            Value::String(s) => s.to_str()?.to_owned(),
            _ => String::new(),
        };
        if !matches!(key.as_str(), "over" | "curve" | "save") {
            return Err(err(format!(
                "fablex.morphs.set: unknown option '{key}' (use over, curve, save)"
            )));
        }
    }
    if let Some(over) = t.raw_get::<Option<f64>>("over")? {
        w.over = over as f32;
    }
    if let Some(curve) = t.raw_get::<Option<String>>("curve")? {
        w.curve = MorphCurve::parse(&curve).ok_or_else(|| {
            err(format!(
                "fablex.morphs.set: curve must be 'smooth' or 'linear', got '{curve}'"
            ))
        })?;
    }
    if let Some(save) = t.raw_get::<Option<bool>>("save")? {
        w.save = save;
    }
    Ok(w)
}

pub(crate) fn build_morphs_table(
    vm: &Arc<ModVmHandle>,
    host: &Arc<HostShared>,
    lua: &Lua,
) -> LuaResult<Table> {
    let tbl = lua.create_table()?;

    let h = Arc::clone(host);
    let mod_id = vm.mod_id.clone();
    tbl.raw_set(
        "set",
        lua.create_function(
            move |lua, (actor, channel, value, opts): (Value, String, f64, Option<Table>)| {
                ensure_not_in_pure_phase("fablex.morphs.set").map_err(err)?;
                let id = persistent_id_of(&h, &actor, "fablex.morphs.set")?;
                let w = parse_opts(value as f32, opts.as_ref())?;
                match h.morphs.set_with_save_policy(
                    &mod_id,
                    id,
                    &channel,
                    w,
                    h.is_save_disabled(&mod_id),
                ) {
                    Ok(status) => Ok(MultiValue::from_vec(vec![Value::String(
                        lua.create_string(status.as_str())?,
                    )])),
                    Err(e) => refusal(lua, &e),
                }
            },
        )?,
    )?;

    let h = Arc::clone(host);
    let mod_id = vm.mod_id.clone();
    tbl.raw_set(
        "get",
        lua.create_function(move |lua, (actor, channel): (Value, String)| {
            let id = persistent_id_of(&h, &actor, "fablex.morphs.get")?;
            match h.morphs.get(&mod_id, id, &channel) {
                Ok(Some(v)) => Ok(MultiValue::from_vec(vec![Value::Number(f64::from(v))])),
                Ok(None) => Ok(MultiValue::from_vec(vec![Value::Nil])),
                Err(e) => refusal(lua, &e),
            }
        })?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "value",
        lua.create_function(move |lua, (actor, channel): (Value, String)| {
            let id = persistent_id_of(&h, &actor, "fablex.morphs.value")?;
            match h.morphs.value(id, &channel) {
                Ok(v) => Ok(MultiValue::from_vec(vec![Value::Number(f64::from(v))])),
                Err(e) => refusal(lua, &e),
            }
        })?,
    )?;

    let h = Arc::clone(host);
    let mod_id = vm.mod_id.clone();
    tbl.raw_set(
        "clear",
        lua.create_function(move |lua, (actor, channel): (Value, Option<String>)| {
            ensure_not_in_pure_phase("fablex.morphs.clear").map_err(err)?;
            let id = persistent_id_of(&h, &actor, "fablex.morphs.clear")?;
            match h.morphs.clear_with_save_policy(
                &mod_id,
                id,
                channel.as_deref(),
                h.is_save_disabled(&mod_id),
            ) {
                Ok(had) => Ok(MultiValue::from_vec(vec![Value::Boolean(had)])),
                Err(e) => refusal(lua, &e),
            }
        })?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "channels",
        lua.create_function(move |lua, ()| json_to_lua(lua, &h.morphs.channels_json()))?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "explain",
        lua.create_function(move |lua, actor: Value| {
            let id = persistent_id_of(&h, &actor, "fablex.morphs.explain")?;
            json_to_lua(lua, &h.morphs.explain(id))
        })?,
    )?;

    Ok(tbl)
}
