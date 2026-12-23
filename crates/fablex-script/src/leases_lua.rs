//! Lua surface of actor control leases: `fablex.leases.acquire`, `release`, `check`,
//! `register_kind`, `available`, `mine`.
//!
//! `acquire` returns a lease object (`token`, `kind`, `actor`, `key`, `tag`, `priority`,
//! `:release()`, `:held()`) with a `__close` metamethod, so `local l <close> = ...` releases
//! it when the block ends. A refusal returns `nil, err` with `err.holder` and `err.tag`, so
//! a mod can say who has the actor without `pcall`. Malformed requests raise an error.

use std::sync::{Arc, Weak};

use fablex_bridge_api::{
    ensure_not_in_pure_phase, HideIntent, LeaseCallback, LeaseError, LeaseInfo, LeaseKey,
    LeasePriority, LeaseReleased, LeaseRequest, LeaseService, LeaseToken, PersistentActorId,
};
use mlua::{
    Error as LuaError, MetaMethod, MultiValue, Result as LuaResult, Table, UserData,
    UserDataFields, UserDataMethods, Value,
};
use serde_json::Value as JsonValue;

use crate::character_lua::persistent_id_of;
use crate::crash_locals;
use crate::runtime::{HostShared, ModVmHandle};
use crate::sandbox::json_to_lua;

fn rt(msg: impl Into<String>) -> LuaError {
    LuaError::RuntimeError(msg.into())
}

/// A held (or formerly held) lease, as a Lua value.
struct LuaLease {
    info: LeaseInfo,
    leases: Weak<LeaseService>,
}

impl LuaLease {
    fn release(&self) -> bool {
        self.leases
            .upgrade()
            .is_some_and(|s| s.release(&self.info.holder, self.info.token).is_ok())
    }

    fn held(&self) -> bool {
        self.leases
            .upgrade()
            .and_then(|s| s.get(self.info.token))
            .is_some_and(|l| l.holder == self.info.holder)
    }
}

impl UserData for LuaLease {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("token", |_, this| Ok(this.info.token.0 as i64));
        fields.add_field_method_get("kind", |_, this| Ok(this.info.key.kind.clone()));
        fields.add_field_method_get("actor", |_, this| {
            Ok(this.info.key.actor.map(|a| a.0.to_string()))
        });
        fields.add_field_method_get("key", |_, this| Ok(this.info.key.key.clone()));
        fields.add_field_method_get("tag", |_, this| Ok(this.info.tag.clone()));
        fields.add_field_method_get("priority", |_, this| {
            Ok(this.info.priority.as_str().to_owned())
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("release", |_, this, ()| Ok(this.release()));
        methods.add_method("held", |_, this, ()| Ok(this.held()));
        methods.add_meta_method(MetaMethod::Close, |_, this, _err: Value| {
            this.release();
            Ok(())
        });
        methods.add_meta_method(MetaMethod::ToString, |_, this, ()| {
            Ok(format!("lease {} ({})", this.info.token, this.info.key))
        });
    }
}

fn lua_json(v: &impl serde::Serialize) -> LuaResult<JsonValue> {
    serde_json::to_value(v).map_err(|e| rt(e.to_string()))
}

fn info_to_lua(lua: &mlua::Lua, info: &LeaseInfo, me: &str) -> LuaResult<Value> {
    let mut json = lua_json(info)?;
    if let JsonValue::Object(m) = &mut json {
        m.insert("mine".to_owned(), JsonValue::Bool(info.holder == me));
    }
    json_to_lua(lua, &json)
}

fn opt_actor(host: &HostShared, v: Value, op: &str) -> LuaResult<Option<PersistentActorId>> {
    match v {
        Value::Nil => Ok(None),
        other => persistent_id_of(host, &other, op).map(Some),
    }
}

fn opt_string(t: &Table, field: &str) -> LuaResult<Option<String>> {
    match t.raw_get::<Value>(field)? {
        Value::Nil => Ok(None),
        Value::String(s) => Ok(Some(s.to_str()?.to_owned())),
        other => Err(rt(format!(
            "fablex.leases.acquire: '{field}' must be a string, got {}",
            other.type_name()
        ))),
    }
}

/// Builds the Lua release callback: frees the stored function either way, and calls it only
/// for involuntary releases the holder survives.
fn lua_callback(
    vm: &Arc<ModVmHandle>,
    host: &Arc<HostShared>,
    func: mlua::Function,
) -> LuaResult<LeaseCallback> {
    let cb_token = vm.register_lua_callback(func)?;
    let weak_vm = Arc::downgrade(vm);
    let weak_host = Arc::downgrade(host);
    Ok(Box::new(move |ev: &LeaseReleased| {
        let Some(vm) = weak_vm.upgrade() else {
            return;
        };
        if ev.reason.notifies_holder() {
            if let (Some(host), Ok(json)) = (weak_host.upgrade(), lua_json(ev)) {
                host.invoke_mod_callback(&weak_vm, |v| {
                    if let Some(f) = v.lookup_lua_callback(cb_token) {
                        crash_locals::call::<()>(&v.lua, &f, json_to_lua(&v.lua, &json)?)?;
                    }
                    Ok(())
                });
            }
        }
        vm.release_lua_value(cb_token);
    }))
}

fn refusal(lua: &mlua::Lua, err: &LeaseError) -> LuaResult<MultiValue> {
    let t = lua.create_table()?;
    t.raw_set("message", err.to_string())?;
    match err {
        LeaseError::Refused { holder, .. } => {
            t.raw_set("reason", "held")?;
            t.raw_set("holder", holder.holder.as_str())?;
            t.raw_set("tag", holder.tag.as_str())?;
            t.raw_set("priority", holder.priority.as_str())?;
        }
        LeaseError::Unsupported { capability, .. } => {
            t.raw_set("reason", "unsupported")?;
            t.raw_set("capability", *capability)?;
        }
        _ => t.raw_set("reason", "effect_failed")?,
    }
    Ok(MultiValue::from_vec(vec![Value::Nil, Value::Table(t)]))
}

/// What `fablex.leases.acquire` reads.
const ACQUIRE_FIELDS: [&str; 7] = [
    "kind",
    "actor",
    "key",
    "priority",
    "tag",
    "intent",
    "on_release",
];

pub(crate) fn build_leases_table(
    vm: &Arc<ModVmHandle>,
    host: &Arc<HostShared>,
) -> LuaResult<Table> {
    let lua = &vm.lua;
    let tbl = lua.create_table()?;
    let mod_id = vm.mod_id.clone();

    // fablex.leases.acquire{ kind=, actor=, key=, priority=, tag=, intent=, on_release= }
    {
        let weak_vm = Arc::downgrade(vm);
        let weak_host = Arc::downgrade(host);
        let mod_id = mod_id.clone();
        tbl.raw_set(
            "acquire",
            lua.create_function(move |lua, spec: Table| {
                let vm = weak_vm.upgrade().ok_or_else(|| rt("mod VM unloaded"))?;
                let host = weak_host
                    .upgrade()
                    .ok_or_else(|| rt("script host unloaded"))?;
                HostShared::ensure_frame_thread("fablex.leases.acquire")?;
                ensure_not_in_pure_phase("fablex.leases.acquire").map_err(rt)?;
                for field in spec.pairs::<Value, Value>() {
                    let (field, _) = field?;
                    let known = field
                        .as_string()
                        .is_some_and(|f| ACQUIRE_FIELDS.iter().any(|k| f == k));
                    if !known {
                        return Err(rt(format!(
                            "fablex.leases.acquire: unknown field '{}' (use {})",
                            field.to_string()?,
                            ACQUIRE_FIELDS.join(", ")
                        )));
                    }
                }
                let kind = opt_string(&spec, "kind")?
                    .ok_or_else(|| rt("fablex.leases.acquire: 'kind' is required"))?;
                let actor = opt_actor(&host, spec.raw_get("actor")?, "fablex.leases.acquire")?;
                let key = opt_string(&spec, "key")?;
                let priority = match opt_string(&spec, "priority")? {
                    None => LeasePriority::Normal,
                    Some(p) => LeasePriority::parse(&p).ok_or_else(|| {
                        rt(format!(
                            "fablex.leases.acquire: priority must be low, normal or high, got '{p}'"
                        ))
                    })?,
                };
                let intent = match opt_string(&spec, "intent")? {
                    None => None,
                    Some(i) => Some(HideIntent::parse(&i).ok_or_else(|| {
                        rt(format!(
                            "fablex.leases.acquire: intent must be cosmetic, gameplay or scene, got '{i}'"
                        ))
                    })?),
                };
                let mut req = LeaseRequest::new(mod_id.clone(), LeaseKey { kind, actor, key })
                    .priority(priority)
                    .tag(opt_string(&spec, "tag")?.unwrap_or_default());
                req.intent = intent;
                let callback = match spec.raw_get::<Value>("on_release")? {
                    Value::Nil => None,
                    Value::Function(f) => Some(lua_callback(&vm, &host, f)?),
                    other => {
                        return Err(rt(format!(
                            "fablex.leases.acquire: on_release must be a function, got {}",
                            other.type_name()
                        )))
                    }
                };
                match host.leases.acquire(req, callback) {
                    Ok(grant) => {
                        let info = host
                            .leases
                            .get(grant.token)
                            .ok_or_else(|| rt("fablex.leases.acquire: lease vanished"))?;
                        let ud = lua.create_userdata(LuaLease {
                            info,
                            leases: Arc::downgrade(&host.leases),
                        })?;
                        Ok(MultiValue::from_vec(vec![Value::UserData(ud)]))
                    }
                    Err(
                        e @ (LeaseError::Refused { .. }
                        | LeaseError::Unsupported { .. }
                        | LeaseError::EffectFailed(_)),
                    ) => refusal(lua, &e),
                    Err(e) => Err(rt(format!("fablex.leases.acquire: {e}"))),
                }
            })?,
        )?;
    }

    // fablex.leases.release(lease_or_token) -> boolean
    {
        let weak_host = Arc::downgrade(host);
        let mod_id = mod_id.clone();
        tbl.raw_set(
            "release",
            lua.create_function(move |_, v: Value| {
                let host = weak_host
                    .upgrade()
                    .ok_or_else(|| rt("script host unloaded"))?;
                let token = match &v {
                    Value::Integer(i) if *i > 0 => LeaseToken(*i as u64),
                    Value::UserData(ud) => ud.borrow::<LuaLease>()?.info.token,
                    _ => return Err(rt("fablex.leases.release: expected a lease or its token")),
                };
                match host.leases.release(&mod_id, token) {
                    Ok(_) => Ok(true),
                    Err(LeaseError::NotHeld(_)) => Ok(false),
                    Err(e) => Err(rt(format!("fablex.leases.release: {e}"))),
                }
            })?,
        )?;
    }

    // fablex.leases.check(kind, actor?, key?) -> info | nil
    {
        let weak_host = Arc::downgrade(host);
        let mod_id = mod_id.clone();
        tbl.raw_set(
            "check",
            lua.create_function(
                move |lua, (kind, actor, key): (String, Value, Option<String>)| {
                    let host = weak_host
                        .upgrade()
                        .ok_or_else(|| rt("script host unloaded"))?;
                    let key = LeaseKey {
                        kind,
                        actor: opt_actor(&host, actor, "fablex.leases.check")?,
                        key,
                    };
                    match host.leases.check(&key) {
                        Some(info) => info_to_lua(lua, &info, &mod_id),
                        None => Ok(Value::Nil),
                    }
                },
            )?,
        )?;
    }

    // fablex.leases.register_kind(name) -> "<mod_id>:<name>"
    {
        let weak_host = Arc::downgrade(host);
        let mod_id = mod_id.clone();
        tbl.raw_set(
            "register_kind",
            lua.create_function(move |_, name: String| {
                let host = weak_host
                    .upgrade()
                    .ok_or_else(|| rt("script host unloaded"))?;
                host.leases
                    .register_kind(&mod_id, &name)
                    .map_err(|e| rt(format!("fablex.leases.register_kind: {e}")))
            })?,
        )?;
    }

    // fablex.leases.available(kind) -> boolean
    {
        let weak_host = Arc::downgrade(host);
        tbl.raw_set(
            "available",
            lua.create_function(move |_, kind: String| {
                let host = weak_host
                    .upgrade()
                    .ok_or_else(|| rt("script host unloaded"))?;
                Ok(host.leases.kind_available(&kind))
            })?,
        )?;
    }

    // fablex.leases.mine() -> { info, ... }
    {
        let weak_host = Arc::downgrade(host);
        tbl.raw_set(
            "mine",
            lua.create_function(move |lua, ()| {
                let host = weak_host
                    .upgrade()
                    .ok_or_else(|| rt("script host unloaded"))?;
                let out = lua.create_table()?;
                for info in host.leases.all().iter().filter(|l| l.holder == mod_id) {
                    out.raw_push(info_to_lua(lua, info, &mod_id)?)?;
                }
                Ok(out)
            })?,
        )?;
    }

    Ok(tbl)
}
