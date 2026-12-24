//! Host `fablex.*` Lua 5.4 API bindings (`log`, `mod`, `config`, `cosave`,
//! `events`, `hooks`, and capability-gated `domains.*`).

use std::collections::BTreeMap;
use std::sync::Arc;

use fablex_bridge_api::{
    ensure_not_in_pure_phase, CallbackHandle, CharacterSlot, CombatDamageEvent, DamageKind,
    DemonDoorEvent, DomainId, EntityHandle, FableCharacterBridge, FableCombatBridge,
    FableEconomyBridge, FableNpcSocialBridge, FableUiBridge, FableWorldBridge, HookContext,
    HookControl, HookPoint, HookValue, InputCaptureState, MenuEvent, MenuEventKind,
    NpcRelationshipEvent, PriceCalcEvent, QuestStageEvent, VPath, WardrobeItem,
};
use fablex_sdk::{load_mod_config, WORLD_FLAG_KEY_PREFIX};
use mlua::{Error as LuaError, Function, MultiValue, Result as LuaResult, Table, Value};
use serde_json::{Map as JsonMap, Value as JsonValue};

use crate::crash_locals;
use crate::describe::describe_args;
use crate::mod_config::{
    apply_config_change, flush_pending_writes, key_matches, replace_config, ConfigChangeSource,
    CONFIG_CHANGED_TOPIC,
};
use crate::runtime::{DomainCallbackHandle, HostShared, ModVmHandle};
use crate::sandbox::{
    exact_json_to_lua, install_thread_quota_hook_on_thread, json_to_lua, lua_to_exact_json,
    lua_to_json,
};
use crate::scheduler::Lifetime;

/// Longest delay `fablex.after` / `fablex.every` / `fablex.wait` accept (one year).
const MAX_SCHEDULE_SECONDS: f64 = 31_536_000.0;

fn seconds_to_us(fname: &str, seconds: f64) -> LuaResult<u64> {
    if !seconds.is_finite() || !(0.0..=MAX_SCHEDULE_SECONDS).contains(&seconds) {
        return Err(LuaError::RuntimeError(format!(
            "{fname}: seconds must be a number from 0 to {MAX_SCHEDULE_SECONDS}, got {seconds}"
        )));
    }
    Ok((seconds * 1_000_000.0).round() as u64)
}

fn schedule_lifetime(name: &str, scope: Value) -> LuaResult<Lifetime> {
    match scope {
        Value::Nil => Ok(Lifetime::Session),
        Value::String(s) if s.as_bytes().as_ref() == b"session" => Ok(Lifetime::Session),
        Value::String(s) if s.as_bytes().as_ref() == b"world" => Ok(Lifetime::World),
        _ => Err(LuaError::RuntimeError(format!(
            "{name}: scope must be 'session' or 'world'"
        ))),
    }
}

fn vm_gone() -> LuaError {
    LuaError::RuntimeError("mod VM unloaded".to_owned())
}

/// Installs `fablex.after`, `fablex.every`, `fablex.cancel`, `fablex.task`,
/// `fablex.wait`, `fablex.yield` and `fablex.now` (see [`crate::scheduler`]).
///
/// Nothing scheduled runs in the frame it was scheduled in: the earliest is the next frame.
fn install_scheduler_bindings(
    vm: &Arc<ModVmHandle>,
    host: &Arc<HostShared>,
    tbl: &Table,
) -> LuaResult<()> {
    let lua = &vm.lua;

    for (name, repeating) in [("after", false), ("every", true)] {
        let weak_vm = Arc::downgrade(vm);
        let host = Arc::clone(host);
        let fname = format!("fablex.{name}");
        tbl.raw_set(
            name,
            lua.create_function(move |_, (seconds, func, scope): (f64, Function, Value)| {
                let lifetime = schedule_lifetime(&fname, scope)?;
                let vm = weak_vm.upgrade().ok_or_else(vm_gone)?;
                let delay = seconds_to_us(&fname, seconds)?;
                vm.scheduler
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .check_room()
                    .map_err(|e| LuaError::RuntimeError(format!("{fname}: {e}")))?;
                let token = vm.register_lua_callback(func)?;
                let now = host.clock_us.load(std::sync::atomic::Ordering::Acquire);
                let due = now.saturating_add(delay.max(1));
                let id = vm
                    .scheduler
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .add_timer(token, due, repeating.then_some(delay), lifetime);
                Ok(id)
            })?,
        )?;
    }

    let weak_vm = Arc::downgrade(vm);
    let host_task = Arc::clone(host);
    tbl.raw_set(
        "task",
        lua.create_function(move |lua, (func, scope): (Function, Value)| {
            let lifetime = schedule_lifetime("fablex.task", scope)?;
            let vm = weak_vm.upgrade().ok_or_else(vm_gone)?;
            vm.scheduler
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .check_room()
                .map_err(|e| LuaError::RuntimeError(format!("fablex.task: {e}")))?;
            // Created here rather than through the mod's `coroutine.create`, which the mod
            // can replace: the quota hook must be on every thread the host resumes.
            let thread = lua.create_thread(crash_locals::coroutine_body(lua, func)?)?;
            install_thread_quota_hook_on_thread(&thread, &vm.quota)?;
            let token = vm.register_lua_value(Value::Thread(thread))?;
            let now = host_task
                .clock_us
                .load(std::sync::atomic::Ordering::Acquire);
            let id = vm
                .scheduler
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .add_task(token, now.saturating_add(1), lifetime);
            Ok(id)
        })?,
    )?;

    let weak_vm = Arc::downgrade(vm);
    tbl.raw_set(
        "cancel",
        lua.create_function(move |_, id: u64| {
            let vm = weak_vm.upgrade().ok_or_else(vm_gone)?;
            let token = vm
                .scheduler
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .cancel(id);
            if let Some(token) = token {
                vm.release_lua_value(token);
            }
            Ok(token.is_some())
        })?,
    )?;

    let host_now = Arc::clone(host);
    tbl.raw_set(
        "now",
        lua.create_function(move |_, ()| {
            let us = host_now.clock_us.load(std::sync::atomic::Ordering::Acquire);
            Ok(us as f64 / 1_000_000.0)
        })?,
    )?;

    // `wait` and `yield` capture the original `coroutine.yield` now, before any mod code
    // runs, so a mod that replaces `coroutine` cannot break them.
    let (wait, yield_fn): (Function, Function) = lua
        .load(
            r#"
local yield, isyieldable = coroutine.yield, coroutine.isyieldable
local function wait(seconds)
  if type(seconds) ~= "number" or seconds ~= seconds or seconds < 0 or seconds > 31536000 then
    error("fablex.wait: seconds must be a number from 0 to 31536000", 2)
  end
  if not isyieldable() then
    error("fablex.wait can only be called inside fablex.task", 2)
  end
  return yield(seconds)
end
local function next_frame()
  if not isyieldable() then
    error("fablex.yield can only be called inside fablex.task", 2)
  end
  return yield()
end
return wait, next_frame
"#,
        )
        .set_name("=fablex.scheduler")
        .eval()?;
    tbl.raw_set("wait", wait)?;
    tbl.raw_set("yield", yield_fn)?;
    Ok(())
}

/// Installs the full `fablex` global API table into `vm.lua`.
pub(crate) fn install_fablex_bindings(
    vm: &Arc<ModVmHandle>,
    host: &Arc<HostShared>,
) -> LuaResult<()> {
    let lua = &vm.lua;
    let _ = vm.hook_driver.set(crate::hook_calls::HookDriver::new(lua)?);
    let fablex_tbl = lua.create_table()?;

    fablex_tbl.raw_set("log", build_log_table(vm, host)?)?;
    fablex_tbl.raw_set("mod", build_mod_table(vm, host)?)?;
    fablex_tbl.raw_set("config", build_config_table(vm, host)?)?;
    fablex_tbl.raw_set("cosave", build_cosave_table(vm, host)?)?;
    fablex_tbl.raw_set("events", build_events_table(vm, host)?)?;
    fablex_tbl.raw_set("hooks", build_hooks_table(vm, host)?)?;
    fablex_tbl.raw_set("domains", build_domains_table(vm, host)?)?;
    fablex_tbl.raw_set("addr", build_addr_table(vm, host)?)?;
    fablex_tbl.raw_set(
        "interop",
        crate::interop_lua::build_interop_table(vm, host)?,
    )?;
    fablex_tbl.raw_set(
        "contracts",
        crate::interop_lua::build_contracts_table(vm, host)?,
    )?;
    fablex_tbl.raw_set("act", crate::actuators::build_act_table(vm, host)?)?;
    fablex_tbl.raw_set("leases", crate::leases_lua::build_leases_table(vm, host)?)?;
    fablex_tbl.raw_set(
        "actors",
        crate::character_lua::build_actors_table(vm, host, lua)?,
    )?;
    fablex_tbl.raw_set(
        "tags",
        crate::character_lua::build_tags_table(vm, host, lua)?,
    )?;
    fablex_tbl.raw_set(
        "bodies",
        crate::character_lua::build_bodies_table(vm, host, lua)?,
    )?;
    fablex_tbl.raw_set(
        "morphs",
        crate::morphs_lua::build_morphs_table(vm, host, lua)?,
    )?;
    let host_has = Arc::clone(host);
    fablex_tbl.raw_set(
        "has",
        lua.create_function(move |_, name: String| Ok(host_has.interop.has_capability(&name)))?,
    )?;
    crate::gameplay::install_gameplay_bindings(lua, &fablex_tbl, host, vm)?;
    for kind in fablex_bridge_api::RecordKind::ALL {
        fablex_tbl.raw_set(
            kind.as_str(),
            crate::records_lua::build_records_table(lua, host, kind)?,
        )?;
    }
    fablex_tbl.raw_set("ui", crate::lua_windows::build_ui_table(vm, host)?)?;
    fablex_tbl.raw_set("input", build_input_table(vm, host)?)?;
    fablex_tbl.raw_set(
        "content",
        crate::content_lua::build_content_table(lua, host)?,
    )?;
    fablex_tbl.raw_set(
        "pipeline",
        crate::pipeline_lua::build_pipeline_function(vm, host)?,
    )?;
    install_scheduler_bindings(vm, host, &fablex_tbl)?;

    lua.globals().raw_set("fablex", fablex_tbl)?;

    // Lua's own `print` writes to standard output, which a game does not have.
    let (mod_id, host_print) = (vm.mod_id.clone(), Arc::clone(host));
    lua.globals().raw_set(
        "print",
        lua.create_function(move |_, args: MultiValue| {
            host_print.record_log(&mod_id, "info", describe_args(&args));
            Ok(())
        })?,
    )?;

    // FX-E404: deprecated functions keep working and warn once per mod per session.
    let host_dep = Arc::clone(host);
    let mod_id = vm.mod_id.clone();
    crate::deprecation::wrap_deprecated_functions(
        lua,
        crate::deprecation::DEPRECATED_LUA_API,
        move |entry| {
            let first = host_dep
                .deprecation_warned
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert((mod_id.clone(), entry.path));
            if first {
                host_dep.record_log(&mod_id, "warn", entry.message(&mod_id));
            }
        },
    )?;
    Ok(())
}

fn with_character<R>(
    host: &HostShared,
    f: impl FnOnce(&dyn FableCharacterBridge) -> fablex_bridge_api::BridgeResult<R>,
) -> LuaResult<R> {
    let rpg = host
        .engine_bridge
        .query_rpg_domain()
        .ok_or_else(|| LuaError::RuntimeError("RPG domains unavailable".to_owned()))?;
    let dom = rpg
        .character()
        .ok_or_else(|| LuaError::RuntimeError("character domain unavailable".to_owned()))?;
    f(dom).map_err(|e| LuaError::RuntimeError(e.to_string()))
}

fn with_ui<R>(
    host: &HostShared,
    f: impl FnOnce(&dyn FableUiBridge) -> LuaResult<R>,
) -> LuaResult<R> {
    let rpg = host
        .engine_bridge
        .query_rpg_domain()
        .ok_or_else(|| LuaError::RuntimeError("RPG domains unavailable".to_owned()))?;
    let dom = rpg
        .ui()
        .ok_or_else(|| LuaError::RuntimeError("ui domain unavailable".to_owned()))?;
    f(dom)
}

fn with_economy<R>(
    host: &HostShared,
    f: impl FnOnce(&dyn FableEconomyBridge) -> fablex_bridge_api::BridgeResult<R>,
) -> LuaResult<R> {
    let rpg = host
        .engine_bridge
        .query_rpg_domain()
        .ok_or_else(|| LuaError::RuntimeError("RPG domains unavailable".to_owned()))?;
    let dom = rpg
        .economy()
        .ok_or_else(|| LuaError::RuntimeError("economy domain unavailable".to_owned()))?;
    f(dom).map_err(|e| LuaError::RuntimeError(e.to_string()))
}

fn with_npc_social<R>(
    host: &HostShared,
    f: impl FnOnce(&dyn FableNpcSocialBridge) -> fablex_bridge_api::BridgeResult<R>,
) -> LuaResult<R> {
    let rpg = host
        .engine_bridge
        .query_rpg_domain()
        .ok_or_else(|| LuaError::RuntimeError("RPG domains unavailable".to_owned()))?;
    let dom = rpg
        .npc_social()
        .ok_or_else(|| LuaError::RuntimeError("npc_social domain unavailable".to_owned()))?;
    f(dom).map_err(|e| LuaError::RuntimeError(e.to_string()))
}

fn with_combat<R>(
    host: &HostShared,
    f: impl FnOnce(&dyn FableCombatBridge) -> fablex_bridge_api::BridgeResult<R>,
) -> LuaResult<R> {
    let rpg = host
        .engine_bridge
        .query_rpg_domain()
        .ok_or_else(|| LuaError::RuntimeError("RPG domains unavailable".to_owned()))?;
    let dom = rpg
        .combat()
        .ok_or_else(|| LuaError::RuntimeError("combat domain unavailable".to_owned()))?;
    f(dom).map_err(|e| LuaError::RuntimeError(e.to_string()))
}

fn with_world<R>(
    host: &HostShared,
    f: impl FnOnce(&dyn FableWorldBridge) -> fablex_bridge_api::BridgeResult<R>,
) -> LuaResult<R> {
    let rpg = host
        .engine_bridge
        .query_rpg_domain()
        .ok_or_else(|| LuaError::RuntimeError("RPG domains unavailable".to_owned()))?;
    let dom = rpg
        .world()
        .ok_or_else(|| LuaError::RuntimeError("world domain unavailable".to_owned()))?;
    f(dom).map_err(|e| LuaError::RuntimeError(e.to_string()))
}

fn build_log_table(vm: &Arc<ModVmHandle>, host: &Arc<HostShared>) -> LuaResult<Table> {
    let lua = &vm.lua;
    let tbl = lua.create_table()?;
    for level in ["trace", "debug", "info", "warn", "error"] {
        let host_c = Arc::clone(host);
        let mod_id = vm.mod_id.clone();
        tbl.raw_set(
            level,
            lua.create_function(move |_, args: MultiValue| {
                host_c.record_log(&mod_id, level, describe_args(&args));
                Ok(())
            })?,
        )?;
    }
    Ok(tbl)
}

fn build_mod_table(vm: &Arc<ModVmHandle>, host: &Arc<HostShared>) -> LuaResult<Table> {
    let lua = &vm.lua;
    let tbl = lua.create_table()?;
    tbl.raw_set("id", vm.mod_id.as_str())?;
    tbl.raw_set("version", vm.manifest.version.as_str())?;
    tbl.raw_set("load_order_index", vm.load_order_index as i64)?;

    let host_active = Arc::clone(host);
    tbl.raw_set(
        "active_mods",
        lua.create_function(move |lua_ref, ()| {
            let list = host_active
                .active_load_order
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let out = lua_ref.create_table_with_capacity(list.len(), 0)?;
            for (idx, id) in list.iter().enumerate() {
                out.raw_set(idx + 1, id.as_str())?;
            }
            Ok(out)
        })?,
    )?;

    let host_loaded = Arc::clone(host);
    tbl.raw_set(
        "is_mod_loaded",
        lua.create_function(move |_, target_id: String| {
            let is_quarantined = host_loaded
                .quarantined
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&target_id);
            if is_quarantined {
                return Ok(false);
            }
            let active = host_loaded
                .active_load_order
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|m| m == &target_id);
            Ok(active)
        })?,
    )?;

    let host_plugin = Arc::clone(host);
    let own_id = vm.mod_id.clone();
    tbl.raw_set(
        "plugin_state",
        lua.create_function(move |_, target_id: Option<String>| {
            Ok(host_plugin.plugin_state(target_id.as_deref().unwrap_or(&own_id)))
        })?,
    )?;

    let host_dom = Arc::clone(host);
    tbl.raw_set(
        "has_domain",
        lua.create_function(move |_, domain_name: String| {
            let Some(domain) = parse_domain_id(&domain_name) else {
                return Ok(false);
            };
            Ok(host_dom.is_domain_usable(domain))
        })?,
    )?;

    Ok(tbl)
}

fn build_config_table(vm: &Arc<ModVmHandle>, host: &Arc<HostShared>) -> LuaResult<Table> {
    let lua = &vm.lua;
    let tbl = lua.create_table()?;

    let weak_vm = Arc::downgrade(vm);
    tbl.raw_set(
        "get",
        lua.create_function(move |lua_ref, (key, default): (String, Option<Value>)| {
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Ok(default.unwrap_or(Value::Nil));
            };
            let guard = vm_ref.config.read().unwrap_or_else(|e| e.into_inner());
            if let Some(val) = fablex_sdk::get_dotted(&guard, &key) {
                json_to_lua(lua_ref, val)
            } else {
                Ok(default.unwrap_or(Value::Nil))
            }
        })?,
    )?;

    let weak_vm = Arc::downgrade(vm);
    tbl.raw_set(
        "get_all",
        lua.create_function(move |lua_ref, ()| {
            let Some(vm_ref) = weak_vm.upgrade() else {
                return lua_ref.create_table();
            };
            let guard = vm_ref.config.read().unwrap_or_else(|e| e.into_inner());
            let obj = JsonValue::Object(guard.clone());
            match json_to_lua(lua_ref, &obj)? {
                Value::Table(t) => Ok(t),
                _ => lua_ref.create_table(),
            }
        })?,
    )?;

    let weak_vm = Arc::downgrade(vm);
    let host_c = Arc::clone(host);
    tbl.raw_set(
        "set",
        lua.create_function(move |lua_ref, (key, value): (String, Value)| {
            ensure_not_in_pure_phase("fablex.config.set").map_err(LuaError::RuntimeError)?;
            if key.trim().is_empty() {
                return Err(LuaError::RuntimeError(
                    "fablex.config.set key must not be empty".to_owned(),
                ));
            }
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Ok(Value::Nil);
            };
            let json_val = lua_to_json(&value)?;
            let stored =
                apply_config_change(&host_c, &vm_ref, &key, json_val, ConfigChangeSource::Script)
                    .map_err(|e| LuaError::RuntimeError(format!("fablex.config.set: {e}")))?;
            json_to_lua(lua_ref, &stored)
        })?,
    )?;

    let weak_vm = Arc::downgrade(vm);
    let host_c = Arc::clone(host);
    tbl.raw_set(
        "reload",
        lua.create_function(move |_, ()| {
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Ok(false);
            };
            // A change that is not on disk yet would be undone by the reload.
            flush_pending_writes(&host_c);
            let loaded = load_effective_config_map(
                vm_ref.mod_dir.as_deref(),
                host_c.config_override_dir.as_deref(),
                &vm_ref.mod_id,
            )
            .map_err(|e| LuaError::RuntimeError(format!("config reload failed: {e}")))?;
            replace_config(&host_c, &vm_ref, loaded, ConfigChangeSource::Reload);
            Ok(true)
        })?,
    )?;

    // fablex.config.on_change([key_prefix,] fn(key, value, old_value, source))
    let weak_vm = Arc::downgrade(vm);
    let host_on = Arc::clone(host);
    tbl.raw_set(
        "on_change",
        lua.create_function(move |_, args: MultiValue| {
            let mut args = args.into_iter();
            let (filter, func) = match (args.next(), args.next()) {
                (Some(Value::Function(f)), None) => (None, f),
                (Some(Value::String(p)), Some(Value::Function(f))) => {
                    (Some(p.to_str()?.to_owned()), f)
                }
                _ => {
                    return Err(LuaError::RuntimeError(
                        "fablex.config.on_change expects ([key_prefix,] function)".to_owned(),
                    ))
                }
            };
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Err(LuaError::RuntimeError("mod VM unloaded".to_owned()));
            };
            let callback = vm_ref.dispatch_callback(func)?;
            let weak_inner = Arc::downgrade(&vm_ref);
            let own_id = vm_ref.mod_id.clone();
            let host_dispatch = Arc::downgrade(&host_on);
            let handler = Arc::new(move |_topic: &str, payload: &JsonValue| {
                if payload.get("mod_id").and_then(JsonValue::as_str) != Some(own_id.as_str()) {
                    return;
                }
                let key = payload.get("key").and_then(JsonValue::as_str).unwrap_or("");
                if let Some(ref f) = filter {
                    if !key_matches(f, key) {
                        return;
                    }
                }
                let Some(host_dispatch) = host_dispatch.upgrade() else {
                    return;
                };
                host_dispatch.invoke_mod_callback(&weak_inner, |v| {
                    let cb = callback.function(&v.lua)?;
                    let field = |name: &str| {
                        json_to_lua(&v.lua, payload.get(name).unwrap_or(&JsonValue::Null))
                    };
                    crash_locals::call::<()>(
                        &v.lua,
                        &cb,
                        (key, field("value")?, field("old_value")?, field("source")?),
                    )
                });
            });
            let sub_id = host_on
                .event_bus
                .subscribe(&vm_ref.mod_id, CONFIG_CHANGED_TOPIC, handler)
                .map_err(|e| LuaError::RuntimeError(e.to_string()))?;
            vm_ref.record_handle(&host_on, DomainCallbackHandle::EventSub(sub_id), None)?;
            Ok(sub_id)
        })?,
    )?;

    Ok(tbl)
}

pub(crate) fn load_effective_config_map(
    mod_dir: Option<&std::path::Path>,
    override_dir: Option<&std::path::Path>,
    mod_id: &str,
) -> Result<JsonMap<String, JsonValue>, String> {
    let default_dir = mod_dir
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let override_path = override_dir
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| default_dir.join("_nonexistent_override_"));
    let loaded: JsonValue =
        load_mod_config(&default_dir, &override_path, mod_id).map_err(|e| e.to_string())?;
    match loaded {
        JsonValue::Object(map) => Ok(map),
        _ => Ok(JsonMap::new()),
    }
}

fn build_cosave_table(vm: &Arc<ModVmHandle>, host: &Arc<HostShared>) -> LuaResult<Table> {
    let lua = &vm.lua;
    let tbl = lua.create_table()?;

    let mod_id = vm.mod_id.clone();
    let mod_ix =
        u16::try_from(vm.load_order_index).unwrap_or(fablex_bridge_api::breadcrumbs::MOD_CORE);
    let site_get = fablex_bridge_api::breadcrumbs::intern_site("cosave.get");
    let host_get = Arc::clone(host);
    tbl.raw_set(
        "get",
        lua.create_function(move |lua_ref, key: String| {
            let _crumb = fablex_bridge_api::breadcrumbs::CrumbGuard::enter_global(
                fablex_bridge_api::breadcrumbs::Boundary::CoSave,
                fablex_bridge_api::breadcrumbs::Mark {
                    mod_ix,
                    site: if site_get != 0 {
                        site_get
                    } else {
                        fablex_bridge_api::breadcrumbs::intern_site("cosave.get")
                    },
                    frame: fablex_bridge_api::breadcrumbs::current_frame(),
                    t_us: fablex_bridge_api::breadcrumbs::now_us(),
                    arg: 0,
                },
            );
            let val_opt: Option<JsonValue> = {
                let guard = host_get.cosave.lock().unwrap_or_else(|e| e.into_inner());
                let scoped = guard
                    .scoped(&mod_id)
                    .map_err(|e| LuaError::RuntimeError(format!("cosave.get error: {e}")))?;
                scoped.get_json::<JsonValue>(&key).map_err(|e| {
                    LuaError::RuntimeError(format!("cosave.get error: {}", unreadable(&key, e)))
                })?
            };
            match val_opt {
                Some(v) => exact_json_to_lua(lua_ref, &v),
                None => Ok(Value::Nil),
            }
        })?,
    )?;

    let mod_id = vm.mod_id.clone();
    let site_set = fablex_bridge_api::breadcrumbs::intern_site("cosave.set");
    let host_set = Arc::clone(host);
    tbl.raw_set(
        "set",
        lua.create_function(move |_, (key, value): (String, Value)| {
            ensure_not_in_pure_phase("fablex.cosave.set").map_err(LuaError::RuntimeError)?;
            if key.trim().is_empty() {
                return Err(LuaError::RuntimeError(
                    "cosave.set key must not be empty".to_owned(),
                ));
            }
            let _crumb = fablex_bridge_api::breadcrumbs::CrumbGuard::enter_global(
                fablex_bridge_api::breadcrumbs::Boundary::CoSave,
                fablex_bridge_api::breadcrumbs::Mark {
                    mod_ix,
                    site: if site_set != 0 {
                        site_set
                    } else {
                        fablex_bridge_api::breadcrumbs::intern_site("cosave.set")
                    },
                    frame: fablex_bridge_api::breadcrumbs::current_frame(),
                    t_us: fablex_bridge_api::breadcrumbs::now_us(),
                    arg: 0,
                },
            );
            let json_val = lua_to_exact_json(&value)?;
            host_set.ensure_save_writable(&mod_id)?;
            let mut guard = host_set.cosave.lock().unwrap_or_else(|e| e.into_inner());
            let mut scoped = guard
                .scoped_mut(&mod_id)
                .map_err(|e| LuaError::RuntimeError(format!("cosave.set error: {e}")))?;
            if json_val.is_null() {
                let _ = scoped
                    .delete(&key)
                    .map_err(|e| LuaError::RuntimeError(format!("cosave.set error: {e}")))?;
            } else {
                let res = scoped.set_json(&key, &json_val);
                if let Err(e @ fablex_sdk::CoSaveError::ModQuotaExceeded { .. }) = &res {
                    drop(guard);
                    host_set.record_log(&mod_id, "warn", format!("FX-W420: {e}"));
                }
                res.map_err(|e| LuaError::RuntimeError(format!("cosave.set error: {e}")))?;
            }
            Ok(())
        })?,
    )?;

    let mod_id = vm.mod_id.clone();
    let site_del = fablex_bridge_api::breadcrumbs::intern_site("cosave.delete");
    let host_del = Arc::clone(host);
    tbl.raw_set(
        "delete",
        lua.create_function(move |_, key: String| {
            ensure_not_in_pure_phase("fablex.cosave.delete").map_err(LuaError::RuntimeError)?;
            let _crumb = fablex_bridge_api::breadcrumbs::CrumbGuard::enter_global(
                fablex_bridge_api::breadcrumbs::Boundary::CoSave,
                fablex_bridge_api::breadcrumbs::Mark {
                    mod_ix,
                    site: if site_del != 0 {
                        site_del
                    } else {
                        fablex_bridge_api::breadcrumbs::intern_site("cosave.delete")
                    },
                    frame: fablex_bridge_api::breadcrumbs::current_frame(),
                    t_us: fablex_bridge_api::breadcrumbs::now_us(),
                    arg: 0,
                },
            );
            host_del.ensure_save_writable(&mod_id)?;
            let mut guard = host_del.cosave.lock().unwrap_or_else(|e| e.into_inner());
            let mut scoped = guard
                .scoped_mut(&mod_id)
                .map_err(|e| LuaError::RuntimeError(format!("cosave.delete error: {e}")))?;
            scoped
                .delete(&key)
                .map_err(|e| LuaError::RuntimeError(format!("cosave.delete error: {e}")))
        })?,
    )?;

    let mod_id = vm.mod_id.clone();
    let host_actor = Arc::clone(host);
    tbl.raw_set(
        "actor",
        lua.create_function(move |lua_ref, actor: Value| {
            let id = actor_id_from_lua(&actor)?;
            build_actor_cosave_table(lua_ref, &mod_id, id, &host_actor)
        })?,
    )?;

    let mod_id = vm.mod_id.clone();
    let host_keys = Arc::clone(host);
    tbl.raw_set(
        "list_keys",
        lua.create_function(move |lua_ref, ()| {
            let keys: Vec<String> = {
                let guard = host_keys.cosave.lock().unwrap_or_else(|e| e.into_inner());
                let scoped = guard
                    .scoped(&mod_id)
                    .map_err(|e| LuaError::RuntimeError(format!("cosave.list_keys error: {e}")))?;
                // World flags have their own functions (`fablex.act.set_world_flag`).
                scoped
                    .keys()
                    .into_iter()
                    .filter(|k| !k.starts_with(WORLD_FLAG_KEY_PREFIX))
                    .map(str::to_owned)
                    .collect()
            };
            let out = lua_ref.create_table_with_capacity(keys.len(), 0)?;
            for (idx, k) in keys.iter().enumerate() {
                out.raw_set(idx + 1, k.as_str())?;
            }
            Ok(out)
        })?,
    )?;

    let host_pairing = Arc::clone(host);
    tbl.raw_set(
        "pairing",
        lua.create_function(move |_, ()| {
            let state = fablex_sdk::PairingState::from_u8(
                host_pairing
                    .cosave_pairing
                    .load(std::sync::atomic::Ordering::Acquire),
            );
            Ok(state.as_str())
        })?,
    )?;

    Ok(tbl)
}

/// Reads a persistent actor ID from Lua: an integer, a decimal string (IDs above 2^53, such
/// as core-issued ones, travel as strings), or an actor table with a `persistent_id` field.
fn actor_id_from_lua(v: &Value) -> LuaResult<u64> {
    let bad = || {
        LuaError::RuntimeError(
            "cosave.actor: expected a persistent actor ID (integer or decimal string) or an actor with persistent_id"
                .to_owned(),
        )
    };
    let id = match v {
        // Lua integers are signed; IDs with the top bit set arrive as negative values.
        Value::Integer(i) => *i as u64,
        Value::Number(n) if n.fract() == 0.0 && *n >= 1.0 && *n <= 9_007_199_254_740_992.0 => {
            *n as u64
        }
        Value::String(s) => s.to_str()?.trim().parse::<u64>().map_err(|_| bad())?,
        Value::Table(t) => return actor_id_from_lua(&t.raw_get::<Value>("persistent_id")?),
        _ => return Err(bad()),
    };
    if id == 0 {
        return Err(LuaError::RuntimeError(
            "cosave.actor: actor ID 0 means no actor".to_owned(),
        ));
    }
    Ok(id)
}

/// Scripts write JSON, so a value that is not JSON comes from the mod's native plugin.
fn unreadable(key: &str, e: fablex_sdk::CoSaveError) -> String {
    match e {
        fablex_sdk::CoSaveError::Json { source } => format!(
            "the value of '{key}' is not JSON ({source}); a native plugin must save it as JSON text for scripts to read it"
        ),
        other => other.to_string(),
    }
}

fn cosave_err(op: &str, e: impl std::fmt::Display) -> LuaError {
    LuaError::RuntimeError(format!("cosave.actor {op}: {e}"))
}

/// `fablex.cosave.actor(actor)`: `get`, `set`, `delete`, `keys` for one actor, scoped to
/// the calling mod. Values are JSON, like `fablex.cosave.get/set`.
fn build_actor_cosave_table(
    lua: &mlua::Lua,
    mod_id: &str,
    actor: u64,
    host: &Arc<HostShared>,
) -> LuaResult<Table> {
    let tbl = lua.create_table()?;
    let id_text = actor.to_string();
    tbl.raw_set("id", id_text.as_str())?;

    let (m, h) = (mod_id.to_owned(), Arc::clone(host));
    tbl.raw_set(
        "get",
        lua.create_function(move |lua_ref, args: MultiValue| {
            let key = last_string_arg(&args, "get")?;
            let val: Option<JsonValue> = {
                let guard = h.cosave.lock().unwrap_or_else(|e| e.into_inner());
                let view = guard
                    .scoped(&m)
                    .and_then(|s| s.actor(actor))
                    .map_err(|e| cosave_err("get", e))?;
                view.get_json(&key)
                    .map_err(|e| cosave_err("get", unreadable(&key, e)))?
            };
            match val {
                Some(v) => exact_json_to_lua(lua_ref, &v),
                None => Ok(Value::Nil),
            }
        })?,
    )?;

    let (m, h) = (mod_id.to_owned(), Arc::clone(host));
    tbl.raw_set(
        "set",
        lua.create_function(move |_, args: MultiValue| {
            ensure_not_in_pure_phase("fablex.cosave.actor:set").map_err(LuaError::RuntimeError)?;
            let mut vals: Vec<Value> = args.into_iter().collect();
            if matches!(vals.first(), Some(Value::Table(_))) {
                vals.remove(0); // colon-call: a:set(key, value)
            }
            let (Some(Value::String(key)), value) = (vals.first().cloned(), vals.get(1).cloned())
            else {
                return Err(cosave_err("set", "expected (key, value)"));
            };
            let key = key.to_str()?.to_owned();
            let json = lua_to_exact_json(&value.unwrap_or(Value::Nil))?;
            h.ensure_save_writable(&m)?;
            let mut guard = h.cosave.lock().unwrap_or_else(|e| e.into_inner());
            let mut scoped = guard.scoped_mut(&m).map_err(|e| cosave_err("set", e))?;
            let mut view = scoped.actor(actor).map_err(|e| cosave_err("set", e))?;
            let res = if json.is_null() {
                view.delete(&key).map(|_| ())
            } else {
                view.set_json(&key, &json)
            };
            if let Err(
                e @ (fablex_sdk::CoSaveError::ActorQuotaExceeded { .. }
                | fablex_sdk::CoSaveError::ModQuotaExceeded { .. }),
            ) = &res
            {
                let msg = format!("FX-W420: {e}");
                drop(guard);
                h.record_log(&m, "warn", msg);
            }
            res.map_err(|e| cosave_err("set", e))
        })?,
    )?;

    let (m, h) = (mod_id.to_owned(), Arc::clone(host));
    tbl.raw_set(
        "delete",
        lua.create_function(move |_, args: MultiValue| {
            ensure_not_in_pure_phase("fablex.cosave.actor:delete")
                .map_err(LuaError::RuntimeError)?;
            let key = last_string_arg(&args, "delete")?;
            h.ensure_save_writable(&m)?;
            let mut guard = h.cosave.lock().unwrap_or_else(|e| e.into_inner());
            let mut scoped = guard.scoped_mut(&m).map_err(|e| cosave_err("delete", e))?;
            let removed = scoped
                .actor(actor)
                .and_then(|mut v| v.delete(&key))
                .map_err(|e| cosave_err("delete", e))?;
            Ok(removed)
        })?,
    )?;

    let (m, h) = (mod_id.to_owned(), Arc::clone(host));
    tbl.raw_set(
        "keys",
        lua.create_function(move |lua_ref, _: mlua::MultiValue| {
            let keys: Vec<String> = {
                let guard = h.cosave.lock().unwrap_or_else(|e| e.into_inner());
                let view = guard
                    .scoped(&m)
                    .and_then(|s| s.actor(actor))
                    .map_err(|e| cosave_err("keys", e))?;
                view.keys().into_iter().map(str::to_owned).collect()
            };
            let out = lua_ref.create_table_with_capacity(keys.len(), 0)?;
            for (i, k) in keys.iter().enumerate() {
                out.raw_set(i + 1, k.as_str())?;
            }
            Ok(out)
        })?,
    )?;
    Ok(tbl)
}

/// Takes the key argument of `get`/`delete`, accepting both `a.get(k)` and `a:get(k)`.
fn last_string_arg(args: &mlua::MultiValue, op: &str) -> LuaResult<String> {
    match args.iter().last() {
        Some(Value::String(s)) => Ok(s.to_str()?.to_owned()),
        _ => Err(cosave_err(op, "expected a key string")),
    }
}

fn build_events_table(vm: &Arc<ModVmHandle>, host: &Arc<HostShared>) -> LuaResult<Table> {
    let lua = &vm.lua;
    let tbl = lua.create_table()?;

    let weak_vm = Arc::downgrade(vm);
    let host_on = Arc::clone(host);
    tbl.raw_set(
        "on",
        lua.create_function(move |_, (topic, a, b): (String, Value, Option<Function>)| {
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Err(LuaError::RuntimeError("mod VM unloaded".to_owned()));
            };
            if topic.trim().is_empty() {
                return Err(LuaError::RuntimeError(
                    crate::events::EventEmitError::EmptyTopic.to_string(),
                ));
            }
            // fablex.events.on(topic, fn) or fablex.events.on(topic, filter, fn)
            let (filter, func) = match (a, b) {
                (Value::Function(f), None) => (None, f),
                (Value::Table(t), Some(f)) => (Some(crate::character_lua::parse_filter(&t)?), f),
                _ => {
                    return Err(LuaError::RuntimeError(
                        "fablex.events.on(topic, [filter,] handler): expected a function, or a filter table and a function".to_owned(),
                    ))
                }
            };
            let is_actor_topic = topic.starts_with(fablex_bridge_api::ACTOR_TOPIC_PREFIX);
            if filter.is_some() && !is_actor_topic {
                return Err(LuaError::RuntimeError(format!(
                    "fablex.events.on: filters only apply to actor topics (actor.*), not '{topic}'"
                )));
            }
            if is_actor_topic
                && filter.as_ref().is_none_or(crate::events::ActorFilter::is_empty)
                && host_on.character.first_unfiltered(&vm_ref.mod_id)
            {
                host_on.record_log(
                    &vm_ref.mod_id,
                    "warn",
                    format!(
                        "subscribed to '{topic}' without a filter, so this mod is called for every actor that streams in. Pass a filter, for example fablex.events.on(\"{topic}\", {{ tags = {{ \"{}:my_tag\" }} }}, fn).",
                        vm_ref.mod_id
                    ),
                );
            }
            let callback = vm_ref.dispatch_callback(func)?;
            let weak_inner = Arc::downgrade(&vm_ref);
            let host_dispatch = Arc::downgrade(&host_on);
            let handler = Arc::new(move |ev_topic: &str, payload: &JsonValue| {
                let Some(host_dispatch) = host_dispatch.upgrade() else {
                    return;
                };
                host_dispatch.invoke_mod_callback(&weak_inner, |v| {
                    let cb = callback.function(&v.lua)?;
                    let lua_payload = exact_json_to_lua(&v.lua, payload)?;
                    crash_locals::call::<()>(&v.lua, &cb, (lua_payload, ev_topic))
                });
            });
            let sub_id = match filter {
                Some(f) => host_on
                    .event_bus
                    .subscribe_filtered(&vm_ref.mod_id, topic, f, handler),
                None => host_on.event_bus.subscribe(&vm_ref.mod_id, topic, handler),
            }
            .map_err(|e| LuaError::RuntimeError(e.to_string()))?;
            vm_ref.record_handle(&host_on, DomainCallbackHandle::EventSub(sub_id), None)?;
            Ok(sub_id)
        })?,
    )?;

    let weak_vm = Arc::downgrade(vm);
    let host_off = Arc::clone(host);
    tbl.raw_set(
        "off",
        lua.create_function(move |_, sub_id: u64| {
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Ok(false);
            };
            if !vm_ref.take_handle(DomainCallbackHandle::EventSub(sub_id)) {
                return Ok(false);
            }
            let removed = host_off
                .event_bus
                .unsubscribe_for_mod(&vm_ref.mod_id, sub_id);
            vm_ref.expire_callbacks();
            Ok(removed)
        })?,
    )?;

    let weak_emitter = Arc::downgrade(vm);
    let host_emit = Arc::clone(host);
    let emitter_quota = Arc::clone(&vm.quota);
    let emitter_id = vm.mod_id.clone();
    tbl.raw_set(
        "emit",
        lua.create_function(move |_, (topic, payload): (String, Option<Value>)| {
            ensure_not_in_pure_phase("fablex.events.emit").map_err(LuaError::RuntimeError)?;
            if crate::events::is_reserved_topic(&topic) {
                return Err(LuaError::RuntimeError(format!(
                    "fablex.events.emit: '{topic}' is reserved, because only the game and FableExt \
                     send it; start the name of your own event with your mod ID, such as '{}.{}'",
                    emitter_id,
                    topic.rsplit('.').next().unwrap_or("changed")
                )));
            }
            let json_payload = match payload {
                Some(ref v) => lua_to_exact_json(v)?,
                None => JsonValue::Null,
            };
            let count = host_emit.emit_event(&topic, json_payload)?;
            // The dispatch snapshot is gone even if a nested callback exhausted the emitter.
            if let Some(vm) = weak_emitter.upgrade() {
                vm.expire_callbacks();
            }
            if emitter_quota.frame_blocked() {
                return Err(emitter_quota.instruction_error(" during event dispatch"));
            }
            Ok(count)
        })?,
    )?;

    Ok(tbl)
}

fn build_hooks_table(vm: &Arc<ModVmHandle>, host: &Arc<HostShared>) -> LuaResult<Table> {
    let lua = &vm.lua;
    let tbl = lua.create_table()?;

    let weak_vm = Arc::downgrade(vm);
    let host_on = Arc::clone(host);
    tbl.raw_set(
        "on",
        lua.create_function(
            move |_, (hook_name, func, priority): (String, Function, Option<i32>)| {
                let Some(vm_ref) = weak_vm.upgrade() else {
                    return Err(LuaError::RuntimeError("mod VM unloaded".to_owned()));
                };
                let hook_point = parse_hook_point(&hook_name)?;
                let shared_tick = hook_point == HookPoint::Tick;
                let callback = vm_ref.dispatch_callback(func)?;
                let weak_inner = Arc::downgrade(&vm_ref);
                let host_dispatch = Arc::downgrade(&host_on);
                let cb = Arc::new(move |ctx: &mut HookContext| {
                    let Some(host_dispatch) = host_dispatch.upgrade() else {
                        return HookControl::Continue;
                    };
                    host_dispatch
                        .invoke_mod_callback(&weak_inner, |v| {
                            let func_ref = callback.function(&v.lua)?;
                            let ctx_tbl = hook_context_to_lua(&v.lua, ctx)?;
                            let result = crash_locals::call::<Option<String>>(
                                &v.lua,
                                &func_ref,
                                ctx_tbl.clone(),
                            );
                            if !v.alive.load(std::sync::atomic::Ordering::Acquire) {
                                return Ok(HookControl::Continue);
                            }
                            if shared_tick {
                                // No profiling lock spans the callback or context sync.
                                let mut frame = host_dispatch
                                    .frame
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner());
                                let stats = &mut frame.mod_state(&v.mod_id).stats;
                                stats.shared_tick_calls += 1;
                                stats.shared_tick_errors += u64::from(result.is_err());
                            }
                            let ctrl_val = result?;
                            sync_lua_table_back_to_hook_context(&ctx_tbl, ctx)?;
                            Ok(parse_hook_control(ctrl_val.as_deref()))
                        })
                        .unwrap_or(HookControl::Continue)
                });
                let handle = host_on.multiplexer.register(
                    &vm_ref.mod_id,
                    hook_point,
                    priority.unwrap_or(0),
                    cb,
                );
                vm_ref.record_handle(&host_on, DomainCallbackHandle::Multiplexer(handle), None)?;
                Ok(handle.raw())
            },
        )?,
    )?;

    let weak_vm = Arc::downgrade(vm);
    let host_off = Arc::clone(host);
    tbl.raw_set(
        "off",
        lua.create_function(move |_, raw_handle: u64| {
            let handle = CallbackHandle(raw_handle);
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Ok(false);
            };
            if !vm_ref.take_handle(DomainCallbackHandle::Multiplexer(handle)) {
                return Ok(false);
            }
            let removed = host_off.multiplexer.detach_handle(handle);
            vm_ref.expire_callbacks();
            Ok(removed)
        })?,
    )?;

    Ok(tbl)
}

fn build_domains_table(vm: &Arc<ModVmHandle>, host: &Arc<HostShared>) -> LuaResult<Table> {
    let lua = &vm.lua;
    let tbl = lua.create_table()?;

    if host.is_domain_usable(DomainId::Character) {
        tbl.raw_set("character", build_character_domain(vm, host)?)?;
    } else {
        tbl.raw_set("character", Value::Nil)?;
    }

    if host.is_domain_usable(DomainId::Ui) {
        tbl.raw_set("ui", build_ui_domain(vm, host)?)?;
    } else {
        tbl.raw_set("ui", Value::Nil)?;
    }

    if host.is_domain_usable(DomainId::Economy) {
        tbl.raw_set("economy", build_economy_domain(vm, host)?)?;
    } else {
        tbl.raw_set("economy", Value::Nil)?;
    }

    if host.is_domain_usable(DomainId::NpcSocial) {
        tbl.raw_set("npc_social", build_npc_social_domain(vm, host)?)?;
    } else {
        tbl.raw_set("npc_social", Value::Nil)?;
    }

    if host.is_domain_usable(DomainId::Combat) {
        tbl.raw_set("combat", build_combat_domain(vm, host)?)?;
    } else {
        tbl.raw_set("combat", Value::Nil)?;
    }

    if host.is_domain_usable(DomainId::World) {
        tbl.raw_set("world", build_world_domain(vm, host)?)?;
    } else {
        tbl.raw_set("world", Value::Nil)?;
    }

    Ok(tbl)
}

fn build_character_domain(vm: &Arc<ModVmHandle>, host: &Arc<HostShared>) -> LuaResult<Table> {
    let lua = &vm.lua;
    let tbl = lua.create_table()?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "set_slot_mesh",
        lua.create_function(
            move |_, (entity, slot_str, vpath_str): (u64, String, String)| {
                let slot = parse_character_slot(&slot_str)?;
                let vpath = VPath::new(&vpath_str).map_err(|e| {
                    LuaError::RuntimeError(format!("invalid vpath '{vpath_str}': {e}"))
                })?;
                with_character(&h, |c| {
                    c.set_slot_mesh_override(EntityHandle(entity), slot, &vpath)
                })
            },
        )?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "clear_slot_mesh",
        lua.create_function(move |_, (entity, slot_str): (u64, String)| {
            let slot = parse_character_slot(&slot_str)?;
            with_character(&h, |c| {
                c.clear_slot_mesh_override(EntityHandle(entity), slot)
            })
        })?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "get_slot_mesh",
        lua.create_function(move |_, (entity, slot_str): (u64, String)| {
            let slot = parse_character_slot(&slot_str)?;
            let res = with_character(&h, |c| c.get_slot_mesh_override(EntityHandle(entity), slot))?;
            Ok(res.map(|vp| vp.as_str().to_owned()))
        })?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "set_morph_weight",
        lua.create_function(move |_, (entity, morph_id, weight): (u64, String, f32)| {
            with_character(&h, |c| {
                c.set_morph_weight(EntityHandle(entity), &morph_id, weight)
            })
        })?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "get_morph_weight",
        lua.create_function(move |_, (entity, morph_id): (u64, String)| {
            with_character(&h, |c| c.get_morph_weight(EntityHandle(entity), &morph_id))
        })?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "register_wardrobe_item",
        lua.create_function(move |_, item_tbl: Table| {
            let namespaced_id: String = item_tbl.get("namespaced_id")?;
            let slot_str: String = item_tbl.get("slot")?;
            let model_str: String = item_tbl.get("model_vpath")?;
            let material_str: Option<String> = item_tbl.get("material_vpath")?;
            let item = WardrobeItem {
                namespaced_id,
                slot: parse_character_slot(&slot_str)?,
                model_vpath: VPath::new(&model_str)
                    .map_err(|e| LuaError::RuntimeError(e.to_string()))?,
                material_vpath: material_str
                    .map(|s| VPath::new(&s))
                    .transpose()
                    .map_err(|e| LuaError::RuntimeError(e.to_string()))?,
            };
            with_character(&h, |c| c.register_wardrobe_item(item))
        })?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "list_wardrobe",
        lua.create_function(move |lua_ref, ()| {
            let items = with_character(&h, |c| c.list_wardrobe_items())?;
            let out = lua_ref.create_table_with_capacity(items.len(), 0)?;
            for (idx, item) in items.iter().enumerate() {
                out.raw_set(idx + 1, wardrobe_to_lua(lua_ref, item)?)?;
            }
            Ok(out)
        })?,
    )?;

    Ok(tbl)
}

fn build_ui_domain(vm: &Arc<ModVmHandle>, host: &Arc<HostShared>) -> LuaResult<Table> {
    let lua = &vm.lua;
    let tbl = lua.create_table()?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "is_overlay_enabled",
        lua.create_function(move |_, ()| with_ui(&h, |ui| Ok(ui.is_overlay_enabled())))?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "set_input_capture",
        lua.create_function(move |_, state_tbl: Table| {
            let keyboard = state_tbl.get::<Option<bool>>("keyboard")?.unwrap_or(false);
            let mouse = state_tbl.get::<Option<bool>>("mouse")?.unwrap_or(false);
            let gamepad = state_tbl.get::<Option<bool>>("gamepad")?.unwrap_or(false);
            let state = InputCaptureState {
                keyboard,
                mouse,
                gamepad,
            };
            with_ui(&h, |ui| {
                ui.set_input_capture(state)
                    .map_err(|e| LuaError::RuntimeError(e.to_string()))
            })
        })?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "get_input_capture",
        lua.create_function(move |lua_ref, ()| {
            with_ui(&h, |ui| {
                let state = ui.input_capture();
                let out = lua_ref.create_table()?;
                out.raw_set("keyboard", state.keyboard)?;
                out.raw_set("mouse", state.mouse)?;
                out.raw_set("gamepad", state.gamepad)?;
                Ok(out)
            })
        })?,
    )?;

    let weak_vm = Arc::downgrade(vm);
    let host_cb = Arc::clone(host);
    tbl.raw_set(
        "on_menu_event",
        lua.create_function(move |_, func: Function| {
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Err(LuaError::RuntimeError("mod VM unloaded".to_owned()));
            };
            let token = vm_ref.register_lua_callback(func)?;
            let weak_inner = Arc::downgrade(&vm_ref);
            let host_dispatch = Arc::clone(&host_cb);
            let cb = Arc::new(move |ev: &MenuEvent| {
                let _ = host_dispatch.invoke_mod_callback(&weak_inner, |v| {
                    let Some(f) = v.lookup_lua_callback(token) else {
                        return Ok(());
                    };
                    let ev_tbl = v.lua.create_table()?;
                    ev_tbl.raw_set("menu_id", ev.menu_id.as_str())?;
                    ev_tbl.raw_set(
                        "kind",
                        match ev.kind {
                            MenuEventKind::Opened => "opened",
                            MenuEventKind::Closed => "closed",
                        },
                    )?;
                    crash_locals::call::<()>(&v.lua, &f, ev_tbl)
                });
            });
            let handle = with_ui(&host_cb, |ui| {
                ui.subscribe_menu_event(cb)
                    .map_err(|e| LuaError::RuntimeError(e.to_string()))
            })?;
            vm_ref.record_handle(&host_cb, DomainCallbackHandle::UiMenu(handle), Some(token))?;
            Ok(handle.raw())
        })?,
    )?;

    Ok(tbl)
}

fn build_economy_domain(vm: &Arc<ModVmHandle>, host: &Arc<HostShared>) -> LuaResult<Table> {
    let lua = &vm.lua;
    let tbl = lua.create_table()?;

    let weak_vm = Arc::downgrade(vm);
    let host_cb = Arc::clone(host);
    tbl.raw_set(
        "on_price_calc",
        lua.create_function(move |_, (func, priority): (Function, Option<i32>)| {
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Err(LuaError::RuntimeError("mod VM unloaded".to_owned()));
            };
            let token = vm_ref.register_lua_callback(func)?;
            let weak_inner = Arc::downgrade(&vm_ref);
            let host_dispatch = Arc::clone(&host_cb);
            let cb = Arc::new(move |ev: &mut PriceCalcEvent| {
                host_dispatch
                    .invoke_mod_callback(&weak_inner, |v| {
                        let Some(f) = v.lookup_lua_callback(token) else {
                            return Ok(HookControl::Continue);
                        };
                        let ev_tbl = v.lua.create_table()?;
                        ev_tbl.raw_set("shop_id", ev.shop_id.as_str())?;
                        ev_tbl.raw_set("item_id", ev.item_id.as_str())?;
                        ev_tbl.raw_set("is_buying", ev.is_buying)?;
                        ev_tbl.raw_set("base_price", ev.base_price)?;
                        ev_tbl.raw_set("final_price", ev.final_price)?;
                        ev_tbl.raw_set("reputation_modifier", ev.reputation_modifier)?;
                        let readonly_ev = crate::pipeline_lua::make_readonly_proxy(
                            &v.lua,
                            ev_tbl,
                            "fablex.domains.economy.on_price_calc is a read-only observer; use fablex.pipeline(\"economy.price\") to modify prices",
                        )?;
                        let ctrl: Option<String> = crash_locals::call(&v.lua, &f, readonly_ev)?;
                        Ok(parse_hook_control(ctrl.as_deref()))
                    })
                    .unwrap_or(HookControl::Continue)
            });
            let handle = with_economy(&host_cb, |ec| {
                ec.register_price_calc_hook(priority.unwrap_or(0), cb)
            })?;
            vm_ref.record_handle(&host_cb, DomainCallbackHandle::Economy(handle), Some(token))?;
            Ok(handle.raw())
        })?,
    )?;

    Ok(tbl)
}

fn build_npc_social_domain(vm: &Arc<ModVmHandle>, host: &Arc<HostShared>) -> LuaResult<Table> {
    let lua = &vm.lua;
    let tbl = lua.create_table()?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "set_memory_flag",
        lua.create_function(move |_, (npc_id, flag, value): (String, String, i64)| {
            with_npc_social(&h, |n| n.set_memory_flag(&npc_id, &flag, value))
        })?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "get_memory_flag",
        lua.create_function(move |_, (npc_id, flag): (String, String)| {
            with_npc_social(&h, |n| n.get_memory_flag(&npc_id, &flag))
        })?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "set_settlement_reputation",
        lua.create_function(move |_, (settlement_id, rep): (String, f32)| {
            with_npc_social(&h, |n| n.set_settlement_reputation(&settlement_id, rep))
        })?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "get_settlement_reputation",
        lua.create_function(move |_, settlement_id: String| {
            with_npc_social(&h, |n| n.get_settlement_reputation(&settlement_id))
        })?,
    )?;

    let weak_vm = Arc::downgrade(vm);
    let host_cb = Arc::clone(host);
    tbl.raw_set(
        "on_relationship_change",
        lua.create_function(move |_, (func, priority): (Function, Option<i32>)| {
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Err(LuaError::RuntimeError("mod VM unloaded".to_owned()));
            };
            let token = vm_ref.register_lua_callback(func)?;
            let weak_inner = Arc::downgrade(&vm_ref);
            let host_dispatch = Arc::clone(&host_cb);
            let cb = Arc::new(move |ev: &mut NpcRelationshipEvent| {
                host_dispatch
                    .invoke_mod_callback(&weak_inner, |v| {
                        let Some(f) = v.lookup_lua_callback(token) else {
                            return Ok(HookControl::Continue);
                        };
                        let ev_tbl = v.lua.create_table()?;
                        ev_tbl.raw_set("npc_id", ev.npc_id.as_str())?;
                        ev_tbl.raw_set("relation_kind", ev.relation_kind.as_str())?;
                        ev_tbl.raw_set("affinity_delta", ev.affinity_delta)?;
                        ev_tbl.raw_set("current_affinity", ev.current_affinity)?;
                        let ctrl: Option<String> = crash_locals::call(&v.lua, &f, ev_tbl.clone())?;
                        if let Ok(delta) = ev_tbl.get::<f32>("affinity_delta") {
                            ev.affinity_delta = delta;
                        }
                        if let Ok(cur) = ev_tbl.get::<f32>("current_affinity") {
                            ev.current_affinity = cur;
                        }
                        Ok(parse_hook_control(ctrl.as_deref()))
                    })
                    .unwrap_or(HookControl::Continue)
            });
            let handle = with_npc_social(&host_cb, |n| {
                n.register_relationship_hook(priority.unwrap_or(0), cb)
            })?;
            vm_ref.record_handle(
                &host_cb,
                DomainCallbackHandle::NpcSocial(handle),
                Some(token),
            )?;
            Ok(handle.raw())
        })?,
    )?;

    Ok(tbl)
}

fn build_combat_domain(vm: &Arc<ModVmHandle>, host: &Arc<HostShared>) -> LuaResult<Table> {
    let lua = &vm.lua;
    let tbl = lua.create_table()?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "override_weapon_stat",
        lua.create_function(
            move |_, (weapon_id, stat_name, value): (String, String, f32)| {
                with_combat(&h, |c| {
                    c.override_weapon_stat(&weapon_id, &stat_name, value)
                })
            },
        )?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "get_weapon_stat_override",
        lua.create_function(move |_, (weapon_id, stat_name): (String, String)| {
            with_combat(&h, |c| c.get_weapon_stat_override(&weapon_id, &stat_name))
        })?,
    )?;

    let weak_vm = Arc::downgrade(vm);
    let host_cb = Arc::clone(host);
    tbl.raw_set(
        "on_damage",
        lua.create_function(move |_, (func, priority): (Function, Option<i32>)| {
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Err(LuaError::RuntimeError("mod VM unloaded".to_owned()));
            };
            let token = vm_ref.register_lua_callback(func)?;
            let weak_inner = Arc::downgrade(&vm_ref);
            let host_dispatch = Arc::clone(&host_cb);
            let cb = Arc::new(move |ev: &mut CombatDamageEvent| {
                host_dispatch
                    .invoke_mod_callback(&weak_inner, |v| {
                        let Some(f) = v.lookup_lua_callback(token) else {
                            return Ok(HookControl::Continue);
                        };
                        let ev_tbl = v.lua.create_table()?;
                        ev_tbl.raw_set("attacker", ev.attacker.0)?;
                        ev_tbl.raw_set("defender", ev.defender.0)?;
                        ev_tbl.raw_set("damage_kind", format_damage_kind(ev.damage_kind))?;
                        ev_tbl.raw_set("base_damage", ev.base_damage)?;
                        ev_tbl.raw_set("final_damage", ev.final_damage)?;
                        ev_tbl.raw_set("is_critical", ev.is_critical)?;
                        let readonly_ev = crate::pipeline_lua::make_readonly_proxy(
                            &v.lua,
                            ev_tbl,
                            "fablex.domains.combat.on_damage is a read-only observer; use fablex.pipeline(\"combat.damage\") to modify damage",
                        )?;
                        let ctrl: Option<String> = crash_locals::call(&v.lua, &f, readonly_ev)?;
                        Ok(parse_hook_control(ctrl.as_deref()))
                    })
                    .unwrap_or(HookControl::Continue)
            });
            let handle = with_combat(&host_cb, |c| {
                c.register_damage_hook(priority.unwrap_or(0), cb)
            })?;
            vm_ref.record_handle(&host_cb, DomainCallbackHandle::Combat(handle), Some(token))?;
            Ok(handle.raw())
        })?,
    )?;

    Ok(tbl)
}

fn build_world_domain(vm: &Arc<ModVmHandle>, host: &Arc<HostShared>) -> LuaResult<Table> {
    let lua = &vm.lua;
    let tbl = lua.create_table()?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "set_quest_stage",
        lua.create_function(move |_, (quest_id, stage): (String, i32)| {
            with_world(&h, |w| w.set_quest_stage(&quest_id, stage))
        })?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "get_quest_stage",
        lua.create_function(move |_, quest_id: String| {
            with_world(&h, |w| w.get_quest_stage(&quest_id))
        })?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "set_time_of_day",
        lua.create_function(move |_, hours: f32| with_world(&h, |w| w.set_time_of_day(hours)))?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "get_time_of_day",
        lua.create_function(move |_, ()| with_world(&h, |w| w.time_of_day()))?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "set_weather_override",
        lua.create_function(move |_, weather_id: Option<String>| {
            with_world(&h, |w| w.set_weather_override(weather_id.as_deref()))
        })?,
    )?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "get_weather_override",
        lua.create_function(move |_, ()| with_world(&h, |w| w.weather_override()))?,
    )?;

    let weak_vm = Arc::downgrade(vm);
    let h = Arc::clone(host);
    tbl.raw_set(
        "mount_audio_override",
        lua.create_function(move |_, (cue_str, ov_str): (String, String)| {
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Err(LuaError::RuntimeError("mod VM unloaded".to_owned()));
            };
            let cue = VPath::new(&cue_str).map_err(|e| LuaError::RuntimeError(e.to_string()))?;
            let ov = VPath::new(&ov_str).map_err(|e| LuaError::RuntimeError(e.to_string()))?;
            let handle = with_world(&h, |w| w.mount_audio_override(&cue, &ov))?;
            vm_ref.record_handle(&h, DomainCallbackHandle::WorldAudio(handle), None)?;
            Ok(handle.raw())
        })?,
    )?;

    let weak_vm = Arc::downgrade(vm);
    let host_cb = Arc::clone(host);
    tbl.raw_set(
        "on_quest_stage",
        lua.create_function(move |_, (func, priority): (Function, Option<i32>)| {
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Err(LuaError::RuntimeError("mod VM unloaded".to_owned()));
            };
            let token = vm_ref.register_lua_callback(func)?;
            let weak_inner = Arc::downgrade(&vm_ref);
            let host_dispatch = Arc::clone(&host_cb);
            let cb = Arc::new(move |ev: &QuestStageEvent| {
                host_dispatch
                    .invoke_mod_callback(&weak_inner, |v| {
                        let Some(f) = v.lookup_lua_callback(token) else {
                            return Ok(HookControl::Continue);
                        };
                        let ev_tbl = v.lua.create_table()?;
                        ev_tbl.raw_set("quest_id", ev.quest_id.as_str())?;
                        ev_tbl.raw_set("previous_stage", ev.previous_stage)?;
                        ev_tbl.raw_set("new_stage", ev.new_stage)?;
                        let ctrl: Option<String> = crash_locals::call(&v.lua, &f, ev_tbl)?;
                        Ok(parse_hook_control(ctrl.as_deref()))
                    })
                    .unwrap_or(HookControl::Continue)
            });
            let handle = with_world(&host_cb, |w| {
                w.register_quest_stage_hook(priority.unwrap_or(0), cb)
            })?;
            vm_ref.record_handle(&host_cb, DomainCallbackHandle::World(handle), Some(token))?;
            Ok(handle.raw())
        })?,
    )?;

    let weak_vm = Arc::downgrade(vm);
    let host_cb = Arc::clone(host);
    tbl.raw_set(
        "on_demon_door",
        lua.create_function(move |_, (func, priority): (Function, Option<i32>)| {
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Err(LuaError::RuntimeError("mod VM unloaded".to_owned()));
            };
            let token = vm_ref.register_lua_callback(func)?;
            let weak_inner = Arc::downgrade(&vm_ref);
            let host_dispatch = Arc::clone(&host_cb);
            let cb = Arc::new(move |ev: &mut DemonDoorEvent| {
                host_dispatch
                    .invoke_mod_callback(&weak_inner, |v| {
                        let Some(f) = v.lookup_lua_callback(token) else {
                            return Ok(HookControl::Continue);
                        };
                        let ev_tbl = v.lua.create_table()?;
                        ev_tbl.raw_set("door_id", ev.door_id.as_str())?;
                        ev_tbl.raw_set("player", ev.player.0)?;
                        ev_tbl.raw_set("unlocked", ev.unlocked)?;
                        let ctrl: Option<String> = crash_locals::call(&v.lua, &f, ev_tbl.clone())?;
                        if let Ok(unlocked) = ev_tbl.get::<bool>("unlocked") {
                            ev.unlocked = unlocked;
                        }
                        Ok(parse_hook_control(ctrl.as_deref()))
                    })
                    .unwrap_or(HookControl::Continue)
            });
            let handle = with_world(&host_cb, |w| {
                w.register_demon_door_hook(priority.unwrap_or(0), cb)
            })?;
            vm_ref.record_handle(&host_cb, DomainCallbackHandle::World(handle), Some(token))?;
            Ok(handle.raw())
        })?,
    )?;

    Ok(tbl)
}

fn wardrobe_to_lua(lua: &mlua::Lua, item: &WardrobeItem) -> LuaResult<Table> {
    let tbl = lua.create_table()?;
    tbl.raw_set("namespaced_id", item.namespaced_id.as_str())?;
    tbl.raw_set("slot", format_character_slot(item.slot))?;
    tbl.raw_set("model_vpath", item.model_vpath.as_str())?;
    tbl.raw_set(
        "material_vpath",
        match &item.material_vpath {
            Some(vp) => Value::String(lua.create_string(vp.as_str())?),
            None => Value::Nil,
        },
    )?;
    Ok(tbl)
}

fn parse_domain_id(name: &str) -> Option<DomainId> {
    match name {
        "character" => Some(DomainId::Character),
        "ui" => Some(DomainId::Ui),
        "economy" => Some(DomainId::Economy),
        "npc_social" => Some(DomainId::NpcSocial),
        "combat" => Some(DomainId::Combat),
        "world" => Some(DomainId::World),
        _ => None,
    }
}

fn parse_hook_point(name: &str) -> LuaResult<HookPoint> {
    match name {
        "tick" => Ok(HookPoint::Tick),
        "world_pre_init" => Ok(HookPoint::WorldPreInit),
        "world_ready" => Ok(HookPoint::WorldReady),
        "asset_resolve" => Ok(HookPoint::AssetResolve),
        "ui_render" => Ok(HookPoint::UiRender),
        "menu_event" => Ok(HookPoint::MenuEvent),
        "shop_populate" => Ok(HookPoint::ShopPopulate),
        "price_calc" => Ok(HookPoint::PriceCalc),
        "property_rent" => Ok(HookPoint::PropertyRent),
        "job_reward" => Ok(HookPoint::JobReward),
        "npc_routine" => Ok(HookPoint::NpcRoutine),
        "npc_relationship" => Ok(HookPoint::NpcRelationship),
        "combat_damage" => Ok(HookPoint::CombatDamage),
        "spell_upgrade" => Ok(HookPoint::SpellUpgrade),
        "combat_finisher" => Ok(HookPoint::CombatFinisher),
        "encounter_spawn" => Ok(HookPoint::EncounterSpawn),
        "quest_stage_changed" => Ok(HookPoint::QuestStageChanged),
        "demon_door" => Ok(HookPoint::DemonDoor),
        "region_stream" => Ok(HookPoint::RegionStream),
        "save_load" => Ok(HookPoint::SaveLoad),
        "save_write" => Ok(HookPoint::SaveWrite),
        other => {
            if let Some(custom) = other.strip_prefix("custom:") {
                if !custom.is_empty() {
                    return Ok(HookPoint::Custom(custom.to_owned()));
                }
            }
            Err(LuaError::RuntimeError(format!(
                "unknown hook point '{other}'"
            )))
        }
    }
}

fn format_hook_point(hp: &HookPoint) -> String {
    match hp {
        HookPoint::Tick => "tick".to_owned(),
        HookPoint::WorldPreInit => "world_pre_init".to_owned(),
        HookPoint::WorldReady => "world_ready".to_owned(),
        HookPoint::AssetResolve => "asset_resolve".to_owned(),
        HookPoint::UiRender => "ui_render".to_owned(),
        HookPoint::MenuEvent => "menu_event".to_owned(),
        HookPoint::ShopPopulate => "shop_populate".to_owned(),
        HookPoint::PriceCalc => "price_calc".to_owned(),
        HookPoint::PropertyRent => "property_rent".to_owned(),
        HookPoint::JobReward => "job_reward".to_owned(),
        HookPoint::NpcRoutine => "npc_routine".to_owned(),
        HookPoint::NpcRelationship => "npc_relationship".to_owned(),
        HookPoint::CombatDamage => "combat_damage".to_owned(),
        HookPoint::SpellUpgrade => "spell_upgrade".to_owned(),
        HookPoint::CombatFinisher => "combat_finisher".to_owned(),
        HookPoint::EncounterSpawn => "encounter_spawn".to_owned(),
        HookPoint::QuestStageChanged => "quest_stage_changed".to_owned(),
        HookPoint::DemonDoor => "demon_door".to_owned(),
        HookPoint::RegionStream => "region_stream".to_owned(),
        HookPoint::SaveLoad => "save_load".to_owned(),
        HookPoint::SaveWrite => "save_write".to_owned(),
        HookPoint::Custom(name) => format!("custom:{name}"),
    }
}

fn hook_context_to_lua(lua: &mlua::Lua, ctx: &HookContext) -> LuaResult<Table> {
    let tbl = lua.create_table()?;
    tbl.raw_set("hook_point", format_hook_point(&ctx.hook_point))?;
    tbl.raw_set("dt_seconds", ctx.dt_seconds)?;
    tbl.raw_set(
        "source_mod",
        match &ctx.source_mod {
            Some(s) => Value::String(lua.create_string(s)?),
            None => Value::Nil,
        },
    )?;
    tbl.raw_set(
        "vpath",
        match &ctx.vpath {
            Some(vp) => Value::String(lua.create_string(vp.as_str())?),
            None => Value::Nil,
        },
    )?;
    tbl.raw_set("cancelled", ctx.cancelled)?;

    let data_tbl = lua.create_table()?;
    for (k, v) in &ctx.data {
        let lua_v = match v {
            HookValue::Bool(b) => Value::Boolean(*b),
            HookValue::Int(i) => Value::Integer(*i),
            HookValue::Float(f) => Value::Number(*f),
            HookValue::String(s) => Value::String(lua.create_string(s)?),
            HookValue::Vec3(arr) => {
                let vt = lua.create_table_with_capacity(3, 0)?;
                vt.raw_set(1, arr[0])?;
                vt.raw_set(2, arr[1])?;
                vt.raw_set(3, arr[2])?;
                Value::Table(vt)
            }
        };
        data_tbl.raw_set(k.as_str(), lua_v)?;
    }
    tbl.raw_set("data", data_tbl)?;
    Ok(tbl)
}

fn sync_lua_table_back_to_hook_context(tbl: &Table, ctx: &mut HookContext) -> LuaResult<()> {
    if let Ok(cancelled) = tbl.get::<bool>("cancelled") {
        ctx.cancelled = cancelled;
    }
    if let Ok(data_tbl) = tbl.get::<Table>("data") {
        let mut updated = BTreeMap::new();
        for pair in data_tbl.pairs::<String, Value>() {
            let (k, v) = pair?;
            let hv = match v {
                Value::Boolean(b) => HookValue::Bool(b),
                Value::Integer(i) => HookValue::Int(i),
                Value::Number(n) => HookValue::Float(n),
                Value::String(s) => HookValue::String(s.to_string_lossy()),
                // A position, as `hook_context_to_lua` writes it.
                Value::Table(t) if t.raw_len() == 3 => {
                    match (t.raw_get(1), t.raw_get(2), t.raw_get(3)) {
                        (Ok(x), Ok(y), Ok(z)) => HookValue::Vec3([x, y, z]),
                        _ => continue,
                    }
                }
                _ => continue,
            };
            updated.insert(k, hv);
        }
        ctx.data = updated;
    }
    Ok(())
}

fn parse_hook_control(ctrl: Option<&str>) -> HookControl {
    match ctrl {
        Some("stop_propagation") => HookControl::StopPropagation,
        Some("cancel") => HookControl::Cancel,
        _ => HookControl::Continue,
    }
}

fn parse_character_slot(raw: &str) -> LuaResult<CharacterSlot> {
    match raw {
        "head" => Ok(CharacterSlot::Head),
        "torso" => Ok(CharacterSlot::Torso),
        "hands" => Ok(CharacterSlot::Hands),
        "legs" => Ok(CharacterSlot::Legs),
        "hair" => Ok(CharacterSlot::Hair),
        "weapon" => Ok(CharacterSlot::Weapon),
        other => Err(LuaError::RuntimeError(format!(
            "unknown character slot '{other}'"
        ))),
    }
}

fn format_character_slot(slot: CharacterSlot) -> &'static str {
    match slot {
        CharacterSlot::Head => "head",
        CharacterSlot::Torso => "torso",
        CharacterSlot::Hands => "hands",
        CharacterSlot::Legs => "legs",
        CharacterSlot::Hair => "hair",
        CharacterSlot::Weapon => "weapon",
    }
}

fn format_damage_kind(kind: DamageKind) -> &'static str {
    match kind {
        DamageKind::Melee => "melee",
        DamageKind::Ranged => "ranged",
        DamageKind::WillSpell => "will_spell",
        DamageKind::Environmental => "environmental",
        DamageKind::Other => "other",
    }
}

fn declared_id(vm: &ModVmHandle, id: &str) -> LuaResult<()> {
    if vm.manifest.requires_ids.iter().any(|d| d == id) {
        Ok(())
    } else {
        Err(LuaError::RuntimeError(format!(
            "address ID '{id}' is not declared in this mod's manifest.json requires_ids"
        )))
    }
}

fn field_value_to_lua(v: fablex_bridge_api::FieldValue) -> Value {
    match v {
        fablex_bridge_api::FieldValue::Int(i) => Value::Integer(i),
        fablex_bridge_api::FieldValue::Float(f) => Value::Number(f),
        fablex_bridge_api::FieldValue::Bool(b) => Value::Boolean(b),
    }
}

fn addressing_of(host: &HostShared) -> LuaResult<Arc<dyn fablex_addrlib::Addressing>> {
    host.addressing().ok_or_else(|| {
        LuaError::RuntimeError("the address library is not available in this runtime".to_owned())
    })
}

pub(crate) fn hook_arg_to_lua(v: fablex_addrlib::HookArgValue) -> Value {
    use fablex_addrlib::HookArgValue;
    match v {
        HookArgValue::Void => Value::Nil,
        HookArgValue::Ptr(p) => Value::Integer(p as i64),
        HookArgValue::Int(i) => Value::Integer(i),
        HookArgValue::F32(f) => Value::Number(f64::from(f)),
        HookArgValue::F64(f) => Value::Number(f),
        HookArgValue::Bool(b) => Value::Boolean(b),
    }
}

pub(crate) fn lua_to_hook_param(
    v: &Value,
    ty: fablex_addrlib::ParamType,
) -> Option<fablex_addrlib::HookArgValue> {
    use fablex_addrlib::{HookArgValue, ParamType};
    match (ty, v) {
        (_, Value::Nil) => None,
        (ParamType::Ptr, Value::Integer(i)) => Some(HookArgValue::Ptr(*i as u64)),
        (ParamType::Ptr, Value::Number(n)) => Some(HookArgValue::Ptr(*n as u64)),
        (ParamType::Int, Value::Integer(i)) => Some(HookArgValue::Int(*i)),
        (ParamType::Int, Value::Number(n)) => Some(HookArgValue::Int(*n as i64)),
        (ParamType::F32, Value::Number(n)) => Some(HookArgValue::F32(*n as f32)),
        (ParamType::F32, Value::Integer(i)) => Some(HookArgValue::F32(*i as f32)),
        (ParamType::F64, Value::Number(n)) => Some(HookArgValue::F64(*n)),
        (ParamType::F64, Value::Integer(i)) => Some(HookArgValue::F64(*i as f64)),
        (ParamType::Bool, Value::Boolean(b)) => Some(HookArgValue::Bool(*b)),
        (ParamType::Bool, Value::Integer(i)) => Some(HookArgValue::Bool(*i != 0)),
        _ => None,
    }
}

/// Converts an argument of `fablex.addr.call`. Unlike a hook's override, nothing is guessed
/// or cut short: a wrong argument to a game function is a crash later on.
fn lua_to_call_arg(
    v: &Value,
    ty: fablex_addrlib::ParamType,
) -> Result<fablex_addrlib::HookArgValue, String> {
    use fablex_addrlib::{HookArgValue, ParamType};
    let whole = |n: f64| (n.fract() == 0.0 && n.abs() < 9.0e15).then_some(n as i64);
    match (ty, v) {
        (ParamType::Ptr, Value::Nil) => Ok(HookArgValue::Ptr(0)),
        (ParamType::Ptr, Value::Integer(i)) => Ok(HookArgValue::Ptr(*i as u64)),
        (ParamType::Int, Value::Integer(i)) => Ok(HookArgValue::Int(*i)),
        (ParamType::Int, Value::Number(n)) => whole(*n)
            .map(HookArgValue::Int)
            .ok_or_else(|| format!("must be a whole number, not {n}")),
        (ParamType::F32, Value::Number(n)) => Ok(HookArgValue::F32(*n as f32)),
        (ParamType::F32, Value::Integer(i)) => Ok(HookArgValue::F32(*i as f32)),
        (ParamType::F64, Value::Number(n)) => Ok(HookArgValue::F64(*n)),
        (ParamType::F64, Value::Integer(i)) => Ok(HookArgValue::F64(*i as f64)),
        (ParamType::Bool, Value::Boolean(b)) => Ok(HookArgValue::Bool(*b)),
        _ => Err(format!(
            "must be {}, not {}",
            match ty {
                ParamType::Ptr => "an address or nil",
                ParamType::Int => "a whole number",
                ParamType::F32 | ParamType::F64 => "a number",
                ParamType::Bool => "a boolean",
            },
            v.type_name()
        )),
    }
}

pub(crate) fn lua_to_hook_return(
    v: &Value,
    ty: fablex_addrlib::ReturnType,
) -> Option<fablex_addrlib::HookArgValue> {
    use fablex_addrlib::{HookArgValue, ReturnType};
    match (ty, v) {
        (ReturnType::Void, _) => Some(HookArgValue::Void),
        (_, Value::Nil) => None,
        (ReturnType::Ptr, Value::Integer(i)) => Some(HookArgValue::Ptr(*i as u64)),
        (ReturnType::Ptr, Value::Number(n)) => Some(HookArgValue::Ptr(*n as u64)),
        (ReturnType::Int, Value::Integer(i)) => Some(HookArgValue::Int(*i)),
        (ReturnType::Int, Value::Number(n)) => Some(HookArgValue::Int(*n as i64)),
        (ReturnType::F32, Value::Number(n)) => Some(HookArgValue::F32(*n as f32)),
        (ReturnType::F32, Value::Integer(i)) => Some(HookArgValue::F32(*i as f32)),
        (ReturnType::F64, Value::Number(n)) => Some(HookArgValue::F64(*n)),
        (ReturnType::F64, Value::Integer(i)) => Some(HookArgValue::F64(*i as f64)),
        (ReturnType::Bool, Value::Boolean(b)) => Some(HookArgValue::Bool(*b)),
        (ReturnType::Bool, Value::Integer(i)) => Some(HookArgValue::Bool(*i != 0)),
        _ => None,
    }
}

/// `fablex.addr`: stable address IDs, build info and host-owned function hooks.
///
/// Script hooks require a `prototype` on the target ID (`#269`) and preserve integer, float,
/// and stack arguments via the register-preserving thunk (`#270`), chaining multiple mods in
/// load order. Callbacks run on the thread that called the function ([`crate::hook_calls`]).
fn build_addr_table(vm: &Arc<ModVmHandle>, host: &Arc<HostShared>) -> LuaResult<Table> {
    let lua = &vm.lua;
    let tbl = lua.create_table()?;

    let weak_vm = Arc::downgrade(vm);
    let host_c = Arc::clone(host);
    tbl.raw_set(
        "resolve_id",
        lua.create_function(move |_, id: String| {
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Err(LuaError::RuntimeError("mod VM unloaded".to_owned()));
            };
            declared_id(&vm_ref, &id)?;
            match addressing_of(&host_c)?.resolve_id(&id) {
                Ok(addr) => Ok((Some(addr as i64), None)),
                Err(why) => Ok((None, Some(why))),
            }
        })?,
    )?;

    let host_c = Arc::clone(host);
    tbl.raw_set(
        "build_info",
        lua.create_function(move |lua, ()| {
            let info = host_c.addressing().map_or_else(
                || serde_json::to_value(host_c.engine_bridge.build_info()).unwrap_or_default(),
                |a| a.build_info(),
            );
            json_to_lua(lua, &info)
        })?,
    )?;

    let weak_vm = Arc::downgrade(vm);
    let host_c = Arc::clone(host);
    tbl.raw_set(
        "hook",
        lua.create_function(move |_, (id, func): (String, Function)| {
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Err(LuaError::RuntimeError("mod VM unloaded".to_owned()));
            };
            declared_id(&vm_ref, &id)?;
            let addressing = addressing_of(&host_c)?;
            let target = addressing
                .resolve_id(&id)
                .map_err(|why| LuaError::RuntimeError(format!("cannot hook '{id}': {why}")))?;
            if let Some(seam) = addressing.reserved_seam(target) {
                return Err(LuaError::RuntimeError(format!(
                    "cannot hook '{id}': target {target:#X} is reserved for pipeline seam '{seam}'; use fablex.pipeline(\"{seam}\")"
                )));
            }
            let proto = addressing.prototype(&id).ok_or_else(|| {
                LuaError::RuntimeError(format!(
                    "cannot hook '{id}' from Lua: ID has no `prototype` in the address table (add a `prototype` entry or hook this function from a native Tier 3 plugin)"
                ))
            })?;
            proto
                .check_script_hook_support(&id)
                .map_err(|why| LuaError::RuntimeError(format!("cannot hook '{id}': {why}")))?;

            let token = vm_ref.register_lua_callback(func)?;
            let hook = crate::hook_calls::LuaHook {
                vm: Arc::downgrade(&vm_ref),
                mod_id: vm_ref.mod_id.clone(),
                id: id.clone(),
                token,
                prototype: proto.clone(),
            };
            // Weak: the callback lives in a process-wide hook slot and must not keep the
            // script host (and through it the addressing host) alive after shutdown.
            let host_dispatch = Arc::downgrade(&host_c);
            let callback: fablex_addrlib::ScriptedHookFn =
                Arc::new(move |args, original| match host_dispatch.upgrade() {
                    Some(host) => host.run_hook(&hook, args, original),
                    None => original(args),
                });
            let install = addressing
                .hook_scripted(
                    &vm_ref.mod_id,
                    target,
                    vm_ref.load_order_index,
                    proto,
                    callback,
                )
                .map_err(|e| LuaError::RuntimeError(format!("cannot hook '{id}': {e}")))?;
            if !install.existing_owners.is_empty() {
                let mut warned = host_c
                    .overlap_hook_warned
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if warned.insert((vm_ref.mod_id.clone(), id.clone())) {
                    host_c.record_log(
                        &vm_ref.mod_id,
                        "warn",
                        format!(
                            "Overlapping Lua hook on '{id}': '{}' chained in load order with existing hook owner(s): {}",
                            vm_ref.mod_id,
                            install.existing_owners.join(", ")
                        ),
                    );
                }
            }
            Ok(install.handle)
        })?,
    )?;

    let weak_vm = Arc::downgrade(vm);
    let host_c = Arc::clone(host);
    let mod_ix =
        u16::try_from(vm.load_order_index).unwrap_or(fablex_bridge_api::breadcrumbs::MOD_CORE);
    tbl.raw_set(
        "call",
        lua.create_function(move |_, (id, args): (String, mlua::Variadic<Value>)| {
            use fablex_bridge_api::breadcrumbs;
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Err(LuaError::RuntimeError("mod VM unloaded".to_owned()));
            };
            ensure_not_in_pure_phase("fablex.addr.call").map_err(LuaError::RuntimeError)?;
            declared_id(&vm_ref, &id)?;
            let addressing = addressing_of(&host_c)?;
            let failed = |why: String| Ok((false, Value::String(vm_ref.lua.create_string(why)?)));
            if let Err(why) = addressing.resolve_id(&id) {
                return failed(why);
            }
            let Some(proto) = addressing.prototype(&id) else {
                return failed(format!(
                    "cannot call '{id}' from Lua: the ID has no `prototype` in the address table"
                ));
            };
            if args.len() > proto.args.len() {
                return failed(format!(
                    "'{id}' takes {} argument(s), got {}",
                    proto.args.len(),
                    args.len()
                ));
            }
            let mut values = Vec::with_capacity(proto.args.len());
            for (i, ty) in proto.args.iter().enumerate() {
                match lua_to_call_arg(args.get(i).unwrap_or(&Value::Nil), *ty) {
                    Ok(v) => values.push(v),
                    Err(why) => return failed(format!("argument {} of '{id}' {why}", i + 1)),
                }
            }
            let _crumb = breadcrumbs::CrumbGuard::enter_global(
                breadcrumbs::Boundary::Actuator,
                breadcrumbs::Mark {
                    mod_ix,
                    site: breadcrumbs::intern_site(&id),
                    frame: breadcrumbs::current_frame(),
                    t_us: breadcrumbs::now_us(),
                    arg: 0,
                },
            );
            match addressing.call_function(&vm_ref.mod_id, &id, &values) {
                Ok(v) => Ok((true, hook_arg_to_lua(v))),
                Err(why) => failed(why),
            }
        })?,
    )?;

    let weak_vm = Arc::downgrade(vm);
    let host_c = Arc::clone(host);
    tbl.raw_set(
        "field",
        lua.create_function(move |_, id: String| {
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Err(LuaError::RuntimeError("mod VM unloaded".to_owned()));
            };
            declared_id(&vm_ref, &id)?;
            match addressing_of(&host_c)?.field(&id) {
                Ok(f) => Ok((
                    Some(i64::from(f.offset)),
                    Some(f.value_type.as_str().to_owned()),
                    None,
                )),
                Err(why) => Ok((None, None, Some(why))),
            }
        })?,
    )?;

    let weak_vm = Arc::downgrade(vm);
    let host_c = Arc::clone(host);
    tbl.raw_set(
        "read_field",
        lua.create_function(move |_, (object, id): (i64, String)| {
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Err(LuaError::RuntimeError("mod VM unloaded".to_owned()));
            };
            declared_id(&vm_ref, &id)?;
            let addressing = addressing_of(&host_c)?;
            match fablex_addrlib::read_field(addressing.as_ref(), object as u64, &id) {
                Ok(v) => Ok((Some(field_value_to_lua(v)), None)),
                Err(why) => Ok((None, Some(why))),
            }
        })?,
    )?;

    let weak_vm = Arc::downgrade(vm);
    let host_c = Arc::clone(host);
    tbl.raw_set(
        "write_field",
        lua.create_function(move |_, (object, id, value): (i64, String, Value)| {
            ensure_not_in_pure_phase("fablex.addr.write_field").map_err(LuaError::RuntimeError)?;
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Err(LuaError::RuntimeError("mod VM unloaded".to_owned()));
            };
            declared_id(&vm_ref, &id)?;
            let value = match value {
                Value::Integer(i) => fablex_bridge_api::FieldValue::Int(i),
                Value::Number(n) => fablex_bridge_api::FieldValue::Float(n),
                Value::Boolean(b) => fablex_bridge_api::FieldValue::Bool(b),
                other => {
                    return Ok((
                        None,
                        Some(format!(
                            "write_field: value must be a number or boolean, not {}",
                            other.type_name()
                        )),
                    ))
                }
            };
            let addressing = addressing_of(&host_c)?;
            match fablex_addrlib::write_field(addressing.as_ref(), object as u64, &id, value) {
                Ok(()) => Ok((Some(true), None)),
                Err(why) => Ok((None, Some(why))),
            }
        })?,
    )?;

    let weak_vm = Arc::downgrade(vm);
    let host_c = Arc::clone(host);
    tbl.raw_set(
        "deref",
        lua.create_function(move |_, id: String| {
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Err(LuaError::RuntimeError("mod VM unloaded".to_owned()));
            };
            declared_id(&vm_ref, &id)?;
            let addressing = addressing_of(&host_c)?;
            let at = match addressing.resolve_id(&id) {
                Ok(a) => a,
                Err(why) => return Ok((None, Some(why))),
            };
            let Some(memory) = addressing.memory() else {
                return Ok((
                    None,
                    Some("game memory is not accessible in this runtime".to_owned()),
                ));
            };
            let mut b = [0u8; 8];
            match memory.read(at, &mut b) {
                Ok(()) => Ok((Some(i64::from_le_bytes(b)), None)),
                Err(why) => Ok((None, Some(why))),
            }
        })?,
    )?;

    let weak_vm = Arc::downgrade(vm);
    let host_c = Arc::clone(host);
    tbl.raw_set(
        "unhook",
        lua.create_function(move |_, handle: u64| {
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Ok(false);
            };
            Ok(addressing_of(&host_c)?
                .unhook(&vm_ref.mod_id, handle)
                .is_ok())
        })?,
    )?;

    Ok(tbl)
}

/// Resolves the active [`fablex_bridge_api::KeyChord`] for a declared `manifest.keybinds` entry,
/// honoring user overrides stored in `_config/<mod_id>.toml` (at `keybinds.<id>` or `<id>`).
pub(crate) fn resolve_mod_keybind_chord(
    vm: &ModVmHandle,
    keybind_id: &str,
) -> Option<fablex_bridge_api::KeyChord> {
    let desc = vm.manifest.keybinds.iter().find(|k| k.id == keybind_id)?;
    let cfg = vm.config.read().unwrap_or_else(|e| e.into_inner());
    let override_val = fablex_sdk::get_dotted(&cfg, &format!("keybinds.{keybind_id}"))
        .or_else(|| fablex_sdk::get_dotted(&cfg, keybind_id));
    if let Some(val) = override_val {
        if let Some(obj) = val.as_object() {
            if let Some(key) = obj.get("key").and_then(JsonValue::as_str) {
                let trimmed = key.trim();
                if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
                    return None;
                }
                if let Ok(base) = fablex_bridge_api::KeyChord::parse(trimmed) {
                    let mods: fablex_sdk::Modifiers = obj
                        .get("modifiers")
                        .cloned()
                        .and_then(|m| serde_json::from_value(m).ok())
                        .unwrap_or_default();
                    return Some(fablex_bridge_api::KeyChord {
                        key: base.key,
                        modifiers: base.modifiers | mods,
                    });
                }
            }
        } else if let Some(s) = val.as_str() {
            let trimmed = s.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
                return None;
            }
            if let Ok(chord) = fablex_bridge_api::KeyChord::parse(trimmed) {
                return Some(chord);
            }
        }
    }
    let default_key = desc.default_key.trim();
    if default_key.is_empty() || default_key.eq_ignore_ascii_case("none") {
        return None;
    }
    let base = fablex_bridge_api::KeyChord::parse(default_key).ok()?;
    Some(fablex_bridge_api::KeyChord {
        key: base.key,
        modifiers: base.modifiers | desc.modifiers,
    })
}

fn default_descriptor_chord_label(desc: &fablex_sdk::KeybindDescriptor) -> Option<String> {
    let base = fablex_bridge_api::KeyChord::parse(desc.default_key.trim()).ok()?;
    Some(
        fablex_bridge_api::KeyChord {
            key: base.key,
            modifiers: base.modifiers | desc.modifiers,
        }
        .to_string(),
    )
}

fn build_input_table(vm: &Arc<ModVmHandle>, _host: &Arc<HostShared>) -> LuaResult<Table> {
    let lua = &vm.lua;
    let tbl = lua.create_table()?;

    let weak_vm = Arc::downgrade(vm);
    tbl.raw_set(
        "on_keybind",
        lua.create_function(move |_, (id, func): (String, Function)| {
            ensure_not_in_pure_phase("fablex.input.on_keybind").map_err(LuaError::RuntimeError)?;
            let vm_ref = weak_vm.upgrade().ok_or_else(vm_gone)?;
            if !vm_ref.manifest.keybinds.iter().any(|k| k.id == id) {
                let declared: Vec<&str> = vm_ref
                    .manifest
                    .keybinds
                    .iter()
                    .map(|k| k.id.as_str())
                    .collect();
                return Err(LuaError::RuntimeError(format!(
                    "fablex.input.on_keybind: keybind '{id}' is not declared in manifest.json `keybinds` (declared: [{}])",
                    declared.join(", ")
                )));
            }
            let token = vm_ref.register_lua_callback(func)?;
            let handle = vm_ref
                .next_keybind_handle
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            vm_ref
                .keybind_handlers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(crate::runtime::KeybindHandler {
                    handle,
                    keybind_id: id,
                    token,
                });
            Ok(handle)
        })?,
    )?;

    let weak_vm = Arc::downgrade(vm);
    tbl.raw_set(
        "off_keybind",
        lua.create_function(move |_, handle: u64| {
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Ok(false);
            };
            let mut handlers = vm_ref
                .keybind_handlers
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let Some(pos) = handlers.iter().position(|h| h.handle == handle) else {
                return Ok(false);
            };
            let removed = handlers.swap_remove(pos);
            drop(handlers);
            vm_ref.release_lua_value(removed.token);
            Ok(true)
        })?,
    )?;

    let weak_vm = Arc::downgrade(vm);
    tbl.raw_set(
        "keybind_label",
        lua.create_function(move |_, id: String| {
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Ok(None);
            };
            Ok(resolve_mod_keybind_chord(&vm_ref, &id).map(|c| c.to_string()))
        })?,
    )?;

    let weak_vm = Arc::downgrade(vm);
    tbl.raw_set(
        "list_keybinds",
        lua.create_function(move |lua_ref, ()| {
            let out = lua_ref.create_table()?;
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Ok(out);
            };
            for (idx, desc) in vm_ref.manifest.keybinds.iter().enumerate() {
                let row = lua_ref.create_table()?;
                row.raw_set("id", desc.id.as_str())?;
                row.raw_set("label", desc.label.as_str())?;
                if let Some(active) = resolve_mod_keybind_chord(&vm_ref, &desc.id) {
                    row.raw_set("chord", active.to_string())?;
                }
                if let Some(def) = default_descriptor_chord_label(desc) {
                    row.raw_set("default_chord", def)?;
                }
                row.raw_set("allow_gamepad_chord", desc.allow_gamepad_chord)?;
                out.raw_set(idx + 1, row)?;
            }
            Ok(out)
        })?,
    )?;

    Ok(tbl)
}
