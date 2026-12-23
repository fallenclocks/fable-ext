//! `fablex.actors`, `fablex.tags` and `fablex.bodies`, and the actor filter of
//! `fablex.events.on`.

use std::sync::Arc;

use fablex_bridge_api::{
    ensure_not_in_pure_phase, ActorFacts, ActorHandle, ActorWorld, PersistentActorId,
};
use fablex_character::BODY_SLUG;
use mlua::{Error as LuaError, Lua, Result as LuaResult, Table, Value};
use serde_json::{json, Value as JsonValue};

use crate::character::{exclusive_holder, PendingWrite, StoredBody};
use crate::events::{ActorFilter, ActorSubject};
use crate::runtime::{HostShared, ModVmHandle};
use crate::sandbox::json_to_lua;

fn err(msg: impl Into<String>) -> LuaError {
    LuaError::RuntimeError(msg.into())
}

/// How a script names an actor.
#[derive(Debug, Clone, Copy)]
enum ActorRef {
    Handle(ActorHandle),
    Id(PersistentActorId),
    Both(ActorHandle, PersistentActorId),
}

fn id_from_value(v: &Value) -> Option<PersistentActorId> {
    match v {
        Value::Integer(i) => Some(PersistentActorId(*i as u64)),
        Value::Number(n) if n.fract() == 0.0 && *n >= 1.0 => Some(PersistentActorId(*n as u64)),
        Value::String(s) => s.to_str().ok()?.trim().parse().ok(),
        _ => None,
    }
    .filter(|id| id.is_valid())
}

/// Integer: a handle. String: a persistent ID (decimal). Table: an actor from
/// `fablex.actors` (`handle` and `persistent_id`).
fn actor_ref(v: &Value, op: &str) -> LuaResult<ActorRef> {
    let bad = || {
        err(format!(
            "{op}: expected an actor (a handle, an actor table, or a persistent ID as a string)"
        ))
    };
    match v {
        Value::Integer(i) if *i != 0 => Ok(ActorRef::Handle(ActorHandle::from_raw(*i as u64))),
        Value::Number(n) if n.fract() == 0.0 && *n >= 1.0 => {
            Ok(ActorRef::Handle(ActorHandle::from_raw(*n as u64)))
        }
        Value::String(_) => id_from_value(v).map(ActorRef::Id).ok_or_else(bad),
        Value::Table(t) => {
            let handle = match t.raw_get::<Value>("handle")? {
                Value::Integer(i) if i != 0 => Some(ActorHandle::from_raw(i as u64)),
                _ => None,
            };
            let id = id_from_value(&t.raw_get::<Value>("persistent_id")?)
                .or(id_from_value(&t.raw_get::<Value>("id")?));
            match (handle, id) {
                (Some(h), Some(id)) => Ok(ActorRef::Both(h, id)),
                (Some(h), None) => Ok(ActorRef::Handle(h)),
                (None, Some(id)) => Ok(ActorRef::Id(id)),
                (None, None) => Err(bad()),
            }
        }
        _ => Err(bad()),
    }
}

/// Resolves a reference to `(loaded handle, persistent ID)`. `None` for a stale handle.
fn resolve(
    world: Option<&dyn ActorWorld>,
    r: ActorRef,
) -> Option<(Option<ActorHandle>, PersistentActorId)> {
    match r {
        ActorRef::Handle(h) => world?.facts(h).map(|f| (Some(h), f.id)),
        ActorRef::Id(id) => Some((world.and_then(|w| w.handle_of(id)), id)),
        ActorRef::Both(h, id) => {
            let live = world.and_then(|w| w.facts(h)).filter(|f| f.id == id);
            Some((
                live.map(|f| f.handle)
                    .or_else(|| world.and_then(|w| w.handle_of(id))),
                id,
            ))
        }
    }
}

/// The persistent ID behind any actor reference (handle, ID string, or actor table), as
/// other APIs keyed by persistent ID need it. A handle must be loaded.
pub(crate) fn persistent_id_of(
    host: &HostShared,
    v: &Value,
    op: &str,
) -> LuaResult<PersistentActorId> {
    let r = actor_ref(v, op)?;
    resolve(host.engine_bridge.actor_world(), r)
        .map(|(_, id)| id)
        .ok_or_else(|| err(format!("{op}: that actor handle is not loaded")))
}

/// Lua table for an actor's facts.
fn facts_table(lua: &Lua, f: &ActorFacts) -> LuaResult<Table> {
    let t = lua.create_table()?;
    t.raw_set("handle", f.handle.to_raw() as i64)?;
    let id = json_to_lua(lua, &serde_json::to_value(f.id).unwrap_or(JsonValue::Null))?;
    t.raw_set("id", id.clone())?;
    t.raw_set("persistent_id", id)?;
    t.raw_set("template", f.template_id.as_str())?;
    t.raw_set("body_type", f.body_type.as_str())?;
    t.raw_set("species", f.species.as_str())?;
    t.raw_set("faction", f.faction.as_str())?;
    t.raw_set("age_class", f.age_class.as_str())?;
    t.raw_set("area", f.area.as_str())?;
    Ok(t)
}

fn string_list(v: Value, what: &str) -> LuaResult<Vec<String>> {
    match v {
        Value::Nil => Ok(Vec::new()),
        Value::String(s) => Ok(vec![s.to_str()?.to_owned()]),
        Value::Table(t) => t
            .sequence_values::<String>()
            .collect::<LuaResult<Vec<_>>>()
            .map_err(|_| err(format!("{what}: expected a list of strings"))),
        _ => Err(err(format!(
            "{what}: expected a string or a list of strings"
        ))),
    }
}

/// Reads `{ templates = {...}, tags = {...}, tags_any = {...}, tags_all = {...} }`.
pub(crate) fn parse_filter(t: &Table) -> LuaResult<ActorFilter> {
    for pair in t.clone().pairs::<Value, Value>() {
        let (k, _) = pair?;
        let key = match &k {
            Value::String(s) => s.to_str()?.to_owned(),
            _ => String::new(),
        };
        if !matches!(key.as_str(), "templates" | "tags" | "tags_any" | "tags_all") {
            return Err(err(format!(
                "actor filter: unknown key '{key}' (use templates, tags, tags_any, tags_all)"
            )));
        }
    }
    let mut tags_any = string_list(t.raw_get("tags")?, "filter.tags")?;
    tags_any.extend(string_list(t.raw_get("tags_any")?, "filter.tags_any")?);
    Ok(ActorFilter {
        templates: string_list(t.raw_get("templates")?, "filter.templates")?,
        tags_any,
        tags_all: string_list(t.raw_get("tags_all")?, "filter.tags_all")?,
    })
}

struct NamedActor<'a> {
    template: &'a str,
    tags: &'a [String],
}

impl ActorSubject for NamedActor<'_> {
    fn template(&self) -> &str {
        self.template
    }
    fn has_tag(&self, tag: &str) -> bool {
        self.tags.binary_search_by(|t| t.as_str().cmp(tag)).is_ok()
    }
}

/// Tag names of a loaded actor (cached at load, else computed).
fn actor_tags(
    host: &HostShared,
    world: &dyn ActorWorld,
    h: ActorHandle,
) -> Option<(ActorFacts, Vec<String>)> {
    let facts = world.facts(h)?;
    if let Some(s) = host.character.actor_state(facts.id) {
        return Some((facts, s.ctx.tag_names.clone()));
    }
    let equipment = world.equipment(h).unwrap_or_default();
    let ctx = host
        .character
        .data()
        .actor_context(facts.clone(), equipment);
    Some((facts, ctx.tag_names))
}

pub(crate) fn build_actors_table(
    _vm: &Arc<ModVmHandle>,
    host: &Arc<HostShared>,
    lua: &Lua,
) -> LuaResult<Table> {
    let tbl = lua.create_table()?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "get",
        lua.create_function(move |lua, actor: Value| {
            let world = h.engine_bridge.actor_world();
            let Some((Some(handle), _)) = resolve(world, actor_ref(&actor, "actors.get")?) else {
                return Ok(Value::Nil);
            };
            match world.and_then(|w| w.facts(handle)) {
                Some(f) => Ok(Value::Table(facts_table(lua, &f)?)),
                None => Ok(Value::Nil),
            }
        })?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "player",
        lua.create_function(move |lua, ()| {
            let Some(world) = h.engine_bridge.actor_world() else {
                return Ok(Value::Nil);
            };
            match world.player().and_then(|p| world.facts(p)) {
                Some(f) => Ok(Value::Table(facts_table(lua, &f)?)),
                None => Ok(Value::Nil),
            }
        })?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "loaded",
        lua.create_function(move |lua, filter: Option<Table>| {
            let filter = filter
                .as_ref()
                .map(parse_filter)
                .transpose()?
                .unwrap_or_default();
            let handles: Vec<ActorHandle> = h
                .engine_bridge
                .actor_world()
                .map(|w| w.loaded())
                .unwrap_or_default();
            let mut pos = 0usize;
            let host_iter = Arc::clone(&h);
            // One actor per call, so a long list is paid for step by step under the
            // instruction budget.
            lua.create_function_mut(move |lua, _: mlua::MultiValue| {
                let Some(world) = host_iter.engine_bridge.actor_world() else {
                    return Ok(Value::Nil);
                };
                while pos < handles.len() {
                    let handle = handles[pos];
                    pos += 1;
                    let Some((facts, tags)) = actor_tags(&host_iter, world, handle) else {
                        continue;
                    };
                    let subject = NamedActor {
                        template: &facts.template_id,
                        tags: &tags,
                    };
                    if filter.is_empty() || filter.matches(&subject) {
                        return Ok(Value::Table(facts_table(lua, &facts)?));
                    }
                }
                Ok(Value::Nil)
            })
        })?,
    )?;
    Ok(tbl)
}

pub(crate) fn build_tags_table(
    _vm: &Arc<ModVmHandle>,
    host: &Arc<HostShared>,
    lua: &Lua,
) -> LuaResult<Table> {
    let tbl = lua.create_table()?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "of",
        lua.create_function(move |lua, actor: Value| {
            let world = h.engine_bridge.actor_world();
            let Some((Some(handle), _)) = resolve(world, actor_ref(&actor, "tags.of")?) else {
                return Ok(Value::Nil);
            };
            let Some((_, tags)) = world.and_then(|w| actor_tags(&h, w, handle)) else {
                return Ok(Value::Nil);
            };
            Ok(Value::Table(lua.create_sequence_from(tags)?))
        })?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "has",
        lua.create_function(move |_, (actor, tag): (Value, String)| {
            let world = h.engine_bridge.actor_world();
            let Some((Some(handle), _)) = resolve(world, actor_ref(&actor, "tags.has")?) else {
                return Ok(false);
            };
            Ok(world
                .and_then(|w| actor_tags(&h, w, handle))
                .is_some_and(|(_, tags)| tags.binary_search(&tag).is_ok()))
        })?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "item",
        lua.create_function(move |lua, item: String| {
            lua.create_sequence_from(h.character.data().item_tags(&item))
        })?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "defined",
        lua.create_function(move |lua, ()| {
            let data = h.character.data();
            let out = lua.create_table()?;
            for (i, (tag, def)) in data.defined_tags().iter().enumerate() {
                let t = lua.create_table()?;
                t.raw_set("tag", tag.as_str())?;
                t.raw_set("mod", def.mod_id.as_str())?;
                t.raw_set("description", def.description.as_str())?;
                out.raw_set(i + 1, t)?;
            }
            Ok(out)
        })?,
    )?;
    Ok(tbl)
}

fn decision_to_lua(lua: &Lua, d: &fablex_character::Decision) -> LuaResult<Value> {
    let mut v = serde_json::to_value(d).unwrap_or(JsonValue::Null);
    if let JsonValue::Object(m) = &mut v {
        m.insert(
            "package".into(),
            d.value.clone().map_or(JsonValue::Null, JsonValue::from),
        );
    }
    json_to_lua(lua, &v)
}

pub(crate) fn build_bodies_table(
    vm: &Arc<ModVmHandle>,
    host: &Arc<HostShared>,
    lua: &Lua,
) -> LuaResult<Table> {
    let tbl = lua.create_table()?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "list",
        lua.create_function(move |lua, ()| {
            let data = h.character.data();
            let rows: Vec<JsonValue> = data
                .bodies()
                .packages
                .values()
                .map(|p| {
                    json!({
                        "id": p.def.id,
                        "family": p.def.family,
                        "mod": p.mod_id,
                        "description": p.def.description,
                        "mesh": p.mesh_vpath.as_str(),
                    })
                })
                .collect();
            json_to_lua(lua, &JsonValue::Array(rows))
        })?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "get",
        lua.create_function(move |lua, actor: Value| {
            let world = h.engine_bridge.actor_world();
            let Some((_, id)) = resolve(world, actor_ref(&actor, "bodies.get")?) else {
                return Ok(Value::Nil);
            };
            match h.character.actor_state(id) {
                Some(s) => decision_to_lua(lua, &s.body),
                None => Ok(Value::Nil),
            }
        })?,
    )?;

    let h = Arc::clone(host);
    let mod_id = vm.mod_id.clone();
    tbl.raw_set(
        "assign",
        lua.create_function(move |lua, (actor, package, opts): (Value, String, Option<Table>)| {
            ensure_not_in_pure_phase("fablex.bodies.assign").map_err(err)?;
            let exclusive = match &opts {
                Some(t) => t.raw_get::<Option<bool>>("exclusive")?.unwrap_or(false),
                None => false,
            };
            let fail = |msg: String| -> LuaResult<mlua::MultiValue> {
                Ok(mlua::MultiValue::from_vec(vec![Value::Nil, Value::String(lua.create_string(msg)?)]))
            };
            let data = h.character.data();
            if !data.bodies().packages.contains_key(&package) {
                return fail(format!("FX-E602: unknown body package '{package}'"));
            }
            let world = h.engine_bridge.actor_world();
            let Some((handle, id)) = resolve(world, actor_ref(&actor, "bodies.assign")?) else {
                return fail("bodies.assign: that actor handle is stale (the actor unloaded)".to_owned());
            };
            if let Some(why) = h.character.actor_state(id).and_then(|s| s.ctx.excluded_by.clone()) {
                return fail(format!("FX-I613: actor {id} is on the user's exclusion list ({why})"));
            }
            let explicit = h.character.explicit_bodies(&h.cosave, id);
            if let Some((holder, held)) = exclusive_holder(&explicit, &mod_id) {
                let msg = format!(
                    "FX-E611: {holder} holds an exclusive claim on actor {id} (package {held}); assignment refused"
                );
                h.record_log(&mod_id, "warn", msg.clone());
                return fail(msg);
            }
            {
                if let Err(e) = h.ensure_save_writable(&mod_id) {
                    return fail(e.to_string());
                }
                let mut store = h.cosave.lock().unwrap_or_else(|e| e.into_inner());
                let mut scoped = store
                    .scoped_mut(&mod_id)
                    .map_err(|e| err(format!("bodies.assign: {e}")))?;
                let mut view = scoped
                    .actor(id.raw())
                    .map_err(|e| err(format!("bodies.assign: {e}")))?;
                view.set_json(BODY_SLUG, &StoredBody { package: package.clone(), exclusive })
                    .map_err(|e| err(format!("bodies.assign: {e}")))?;
            }
            let live = h.engine_bridge.capabilities().has("bodies.assign");
            let status = match handle {
                Some(_) if live => {
                    let mut logs = Vec::new();
                    h.character.reapply(h.engine_bridge.as_ref(), &h.cosave, id, &mut logs);
                    h.sync_morph_base(id);
                    for (m, level, msg) in logs {
                        h.record_log(&m, level, msg);
                    }
                    "applied"
                }
                Some(_) => "not_applied_yet",
                None => {
                    h.character.record_pending(id, PendingWrite::Body { mod_id: mod_id.clone() });
                    if live { "pending" } else { "not_applied_yet" }
                }
            };
            Ok(mlua::MultiValue::from_vec(vec![Value::String(lua.create_string(status)?)]))
        })?,
    )?;

    let h = Arc::clone(host);
    let mod_id = vm.mod_id.clone();
    tbl.raw_set(
        "clear",
        lua.create_function(move |_, actor: Value| {
            ensure_not_in_pure_phase("fablex.bodies.clear").map_err(err)?;
            let world = h.engine_bridge.actor_world();
            let Some((handle, id)) = resolve(world, actor_ref(&actor, "bodies.clear")?) else {
                return Ok(false);
            };
            if h.is_save_disabled(&mod_id) {
                return Ok(false);
            }
            let removed = {
                let mut store = h.cosave.lock().unwrap_or_else(|e| e.into_inner());
                let mut scoped = store
                    .scoped_mut(&mod_id)
                    .map_err(|e| err(format!("bodies.clear: {e}")))?;
                scoped
                    .actor(id.raw())
                    .and_then(|mut v| v.delete(BODY_SLUG))
                    .map_err(|e| err(format!("bodies.clear: {e}")))?
            };
            if removed {
                if handle.is_some() {
                    let mut logs = Vec::new();
                    h.character
                        .reapply(h.engine_bridge.as_ref(), &h.cosave, id, &mut logs);
                    h.sync_morph_base(id);
                    for (m, level, msg) in logs {
                        h.record_log(&m, level, msg);
                    }
                } else {
                    h.character.record_pending(
                        id,
                        PendingWrite::Body {
                            mod_id: mod_id.clone(),
                        },
                    );
                }
            }
            Ok(removed)
        })?,
    )?;
    Ok(tbl)
}
