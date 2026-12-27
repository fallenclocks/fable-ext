//! Lua 5.4 bindings for phase-ordered value pipelines (`fablex.pipeline(seam)`).

use std::sync::Arc;

use fablex_bridge_api::{is_valid_seam_id, HookContext, HookValue, Op};
use fablex_scene::{PipelineCallback, PipelineHandle, PipelineOutcome, ValidateDecision};
use mlua::{Error as LuaError, Function, Lua, MultiValue, Result as LuaResult, Table, Value};

use crate::crash_locals;
use crate::runtime::{DomainCallbackHandle, HostShared, ModVmHandle};

fn vm_gone() -> LuaError {
    LuaError::RuntimeError("mod VM unloaded".to_owned())
}

fn pipe_err(func: &str, detail: impl std::fmt::Display) -> LuaError {
    LuaError::RuntimeError(format!("{func}: {detail}"))
}

fn number_value(func: &str, v: &Value) -> LuaResult<Option<f64>> {
    match v {
        Value::Nil => Ok(None),
        Value::Integer(i) => Ok(Some(*i as f64)),
        Value::Number(n) if n.is_finite() => Ok(Some(*n)),
        Value::Number(n) => Err(pipe_err(
            func,
            format!("refused non-finite numeric operand ({n})"),
        )),
        other => Err(pipe_err(
            func,
            format!("expected a number or nil (got {})", other.type_name()),
        )),
    }
}

fn validate_number_return(
    host: &HostShared,
    vm: &ModVmHandle,
    func: &str,
    v: &Value,
) -> LuaResult<Option<f64>> {
    match number_value(func, v) {
        Ok(opt) => Ok(opt),
        Err(err) => {
            host.report_invalid_call(vm, func, &err.to_string());
            Err(err)
        }
    }
}

fn validate_clamp_return(
    host: &HostShared,
    vm: &ModVmHandle,
    func: &str,
    v: &Value,
) -> LuaResult<Option<(Option<f64>, Option<f64>)>> {
    match parse_clamp_table(func, v) {
        Ok(Some((Some(lo), Some(hi)))) if lo > hi => {
            let msg = format!("{func}: refused inverted clamp bounds (min {lo} > max {hi})");
            host.report_invalid_call(vm, func, &msg);
            Err(LuaError::RuntimeError(msg))
        }
        Ok(opt) => Ok(opt),
        Err(err) => {
            host.report_invalid_call(vm, func, &err.to_string());
            Err(err)
        }
    }
}

fn parse_clamp_table(func: &str, v: &Value) -> LuaResult<Option<(Option<f64>, Option<f64>)>> {
    match v {
        Value::Nil => Ok(None),
        Value::Table(tbl) => {
            let min_val: Value = tbl.get("min")?;
            let max_val: Value = tbl.get("max")?;
            let min = number_value(func, &min_val)?;
            let max = number_value(func, &max_val)?;
            Ok(Some((min, max)))
        }
        other => Err(pipe_err(
            func,
            format!(
                "expected a clamp table {{ min = ..., max = ... }} or nil (got {})",
                other.type_name()
            ),
        )),
    }
}

fn parse_override_opts(opts: Option<Table>) -> LuaResult<(i32, bool)> {
    let Some(tbl) = opts else {
        return Ok((0, false));
    };
    let priority: i32 = match tbl.get::<Value>("priority")? {
        Value::Nil => 0,
        Value::Integer(i) => i32::try_from(i).map_err(|_| {
            pipe_err(
                "fablex.pipeline:override",
                format!("priority {i} out of 32-bit integer range"),
            )
        })?,
        Value::Number(n)
            if n.fract() == 0.0 && n >= f64::from(i32::MIN) && n <= f64::from(i32::MAX) =>
        {
            n as i32
        }
        other => {
            return Err(pipe_err(
                "fablex.pipeline:override",
                format!("priority must be an integer (got {})", other.type_name()),
            ));
        }
    };
    let weak: bool = match tbl.get::<Value>("weak")? {
        Value::Nil => false,
        Value::Boolean(b) => b,
        other => {
            return Err(pipe_err(
                "fablex.pipeline:override",
                format!("weak must be a boolean (got {})", other.type_name()),
            ));
        }
    };
    Ok((priority, weak))
}

/// Converts a [`HookContext`] into a read-only Lua table proxy.
fn readonly_context_table(lua: &Lua, ctx: &HookContext) -> LuaResult<Table> {
    let data = lua.create_table()?;
    for (k, v) in &ctx.data {
        match v {
            HookValue::Bool(b) => data.raw_set(k.as_str(), *b)?,
            HookValue::Int(i) => data.raw_set(k.as_str(), *i)?,
            HookValue::Float(f) => data.raw_set(k.as_str(), *f)?,
            HookValue::String(s) => data.raw_set(k.as_str(), s.as_str())?,
            HookValue::Vec3([x, y, z]) => {
                let v3 = lua.create_table_with_capacity(3, 0)?;
                v3.raw_set(1, *x)?;
                v3.raw_set(2, *y)?;
                v3.raw_set(3, *z)?;
                data.raw_set(k.as_str(), v3)?;
            }
        }
    }
    make_readonly_proxy(
        lua,
        data,
        "pipeline event table is read-only; return a contribution from the handler instead",
    )
}

/// Wraps `backing` in an empty proxy table whose metatable allows reads and `pairs()`
/// while raising a Lua error with `err_msg` on any field write.
pub(crate) fn make_readonly_proxy(
    lua: &Lua,
    backing: Table,
    err_msg: &'static str,
) -> LuaResult<Table> {
    let proxy = lua.create_table()?;
    let mt = lua.create_table()?;
    mt.raw_set("__index", backing.clone())?;
    mt.raw_set(
        "__newindex",
        lua.create_function(
            move |_, (_t, key, _val): (Table, Value, Value)| -> LuaResult<()> {
                let key_str = match key {
                    Value::String(s) => s.to_string_lossy(),
                    other => other.type_name().to_owned(),
                };
                Err(LuaError::RuntimeError(format!(
                    "cannot assign field '{key_str}': {err_msg}"
                )))
            },
        )?,
    )?;
    let pairs_fn: Function = lua
        .load(
            r#"
local backing = ...
return function()
  return pairs(backing)
end
"#,
        )
        .set_name("=fablex.readonly_pairs")
        .call(backing)?;
    mt.raw_set("__pairs", pairs_fn)?;
    mt.raw_set("__metatable", false)?;
    proxy.set_metatable(Some(mt))?;
    Ok(proxy)
}

fn outcome_to_lua(lua: &Lua, outcome: &PipelineOutcome) -> LuaResult<Table> {
    let tbl = lua.create_table()?;
    tbl.raw_set("value", outcome.value)?;
    tbl.raw_set("base", outcome.base)?;
    tbl.raw_set("flags", outcome.resolution.flags)?;
    tbl.raw_set("reentrant", outcome.reentrant)?;
    if let Some((ref mod_id, ref reason)) = outcome.vetoed {
        let v = lua.create_table()?;
        v.raw_set("mod_id", mod_id.as_str())?;
        v.raw_set("reason", reason.as_str())?;
        tbl.raw_set("vetoed", v)?;
    }
    if let Some(ref w) = outcome.override_winner {
        tbl.raw_set("override_winner", w.as_ref())?;
    }
    if let Some(ref r) = outcome.override_rival {
        tbl.raw_set("override_rival", r.as_ref())?;
    }
    if let Some(ref tr) = outcome.trace {
        tbl.raw_set("trace", tr.as_str())?;
    }
    Ok(tbl)
}

fn build_handle_table(
    lua: &Lua,
    vm: &Arc<ModVmHandle>,
    host: &Arc<HostShared>,
    handle: PipelineHandle,
    token: Option<u64>,
) -> LuaResult<Table> {
    let tbl = lua.create_table()?;
    tbl.raw_set("id", handle.raw())?;
    let weak_vm = Arc::downgrade(vm);
    let host_rm = Arc::clone(host);
    tbl.raw_set(
        "remove",
        lua.create_function(move |_, _args: MultiValue| {
            let removed = host_rm.pipelines.detach_handle(handle);
            if let Some(vm_ref) = weak_vm.upgrade() {
                if let Some(tok) = token {
                    vm_ref.release_lua_value(tok);
                }
                vm_ref.remove_pipeline_handle(handle);
            }
            Ok(removed)
        })?,
    )?;
    Ok(tbl)
}

/// Drops a leading `self` table when called with colon syntax (`price:add(fn)`).
fn strip_self(args: MultiValue) -> Vec<Value> {
    let mut vals: Vec<Value> = args.into_iter().collect();
    if matches!(vals.first(), Some(Value::Table(_))) {
        vals.remove(0);
    }
    vals
}

fn expect_fn(func_name: &str, vals: &[Value], index: usize) -> LuaResult<Function> {
    match vals.get(index) {
        Some(Value::Function(f)) => Ok(f.clone()),
        Some(other) => Err(pipe_err(
            func_name,
            format!("expected a function (got {})", other.type_name()),
        )),
        None => Err(pipe_err(func_name, "expected a function")),
    }
}

/// What to log when nothing in the game gives `seam` a value: a mistyped name, or a build
/// whose ID table does not have it. Handlers are taken all the same.
fn unfed_seam(host: &HostShared, seam: &str) -> Option<(&'static str, String)> {
    if host.pipelines.seam_spec(seam).is_none() {
        let known = host.pipelines.known_seams().join(", ");
        return Some((
            "warn",
            format!(
                "fablex.pipeline(\"{seam}\"): the game has no value of that name, so its handlers never run (it has {known})"
            ),
        ));
    }
    let fed = host.engine_bridge.capabilities();
    (!fed.has(&format!("pipeline.{seam}"))).then(|| {
        (
            "info",
            format!(
                "fablex.pipeline(\"{seam}\"): this game build does not give FableExt this value yet, so its handlers do not run"
            ),
        )
    })
}

/// Builds the `fablex.pipeline(seam)` function.
pub(crate) fn build_pipeline_function(
    vm: &Arc<ModVmHandle>,
    host: &Arc<HostShared>,
) -> LuaResult<Function> {
    let weak_vm = Arc::downgrade(vm);
    let host_outer = Arc::clone(host);
    // Seams this mod was already told about.
    let told = std::sync::Mutex::new(std::collections::BTreeSet::new());
    vm.lua.create_function(move |lua, seam: String| {
        if !is_valid_seam_id(&seam) {
            return Err(pipe_err(
                "fablex.pipeline",
                format!(
                    "invalid seam name '{seam}' (expected lowercase dotted words like 'economy.price')"
                ),
            ));
        }
        let vm_ref = weak_vm.upgrade().ok_or_else(vm_gone)?;
        if let Some((level, message)) = unfed_seam(&host_outer, &seam) {
            let new = told
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(seam.clone());
            if new {
                host_outer.record_log(&vm_ref.mod_id, level, message);
            }
        }
        let seam_tbl = lua.create_table()?;
        seam_tbl.raw_set("seam", seam.as_str())?;

        // :add(fn)
        {
            let weak_vm = Arc::downgrade(&vm_ref);
            let host = Arc::clone(&host_outer);
            let seam = seam.clone();
            seam_tbl.raw_set(
                "add",
                lua.create_function(move |lua_ref, args: MultiValue| {
                    let vals = strip_self(args);
                    let func = expect_fn("fablex.pipeline:add", &vals, 0)?;
                    let vm = weak_vm.upgrade().ok_or_else(vm_gone)?;
                    let token = vm.register_lua_callback(func)?;
                    let weak_inner = Arc::downgrade(&vm);
                    let host_dispatch = Arc::clone(&host);
                    let cb = PipelineCallback::Add(Arc::new(move |ctx, _| {
                        host_dispatch
                            .invoke_mod_callback(&weak_inner, |v| {
                                let Some(f) = v.lookup_lua_callback(token) else {
                                    return Ok(None);
                                };
                                let ev = readonly_context_table(&v.lua, ctx)?;
                                let ret: Value = crash_locals::call(&v.lua, &f, ev)?;
                                validate_number_return(&host_dispatch, v, "fablex.pipeline:add", &ret)
                            })
                            .flatten()
                    }));
                    let handle = host
                        .pipelines
                        .register(&vm.mod_id, &seam, cb)
                        .map_err(|e| {
                            vm.release_lua_value(token);
                            pipe_err("fablex.pipeline:add", e)
                        })?;
                    vm.record_handle(&host, DomainCallbackHandle::Pipeline(handle), Some(token))?;
                    build_handle_table(lua_ref, &vm, &host, handle, Some(token))
                })?,
            )?;
        }

        // :multiply(fn)
        {
            let weak_vm = Arc::downgrade(&vm_ref);
            let host = Arc::clone(&host_outer);
            let seam = seam.clone();
            seam_tbl.raw_set(
                "multiply",
                lua.create_function(move |lua_ref, args: MultiValue| {
                    let vals = strip_self(args);
                    let func = expect_fn("fablex.pipeline:multiply", &vals, 0)?;
                    let vm = weak_vm.upgrade().ok_or_else(vm_gone)?;
                    let token = vm.register_lua_callback(func)?;
                    let weak_inner = Arc::downgrade(&vm);
                    let host_dispatch = Arc::clone(&host);
                    let cb = PipelineCallback::Multiply(Arc::new(move |ctx, _| {
                        host_dispatch
                            .invoke_mod_callback(&weak_inner, |v| {
                                let Some(f) = v.lookup_lua_callback(token) else {
                                    return Ok(None);
                                };
                                let ev = readonly_context_table(&v.lua, ctx)?;
                                let ret: Value = crash_locals::call(&v.lua, &f, ev)?;
                                validate_number_return(
                                    &host_dispatch,
                                    v,
                                    "fablex.pipeline:multiply",
                                    &ret,
                                )
                            })
                            .flatten()
                    }));
                    let handle = host
                        .pipelines
                        .register(&vm.mod_id, &seam, cb)
                        .map_err(|e| {
                            vm.release_lua_value(token);
                            pipe_err("fablex.pipeline:multiply", e)
                        })?;
                    vm.record_handle(&host, DomainCallbackHandle::Pipeline(handle), Some(token))?;
                    build_handle_table(lua_ref, &vm, &host, handle, Some(token))
                })?,
            )?;
        }

        // :override(fn, opts?)
        {
            let weak_vm = Arc::downgrade(&vm_ref);
            let host = Arc::clone(&host_outer);
            let seam = seam.clone();
            seam_tbl.raw_set(
                "override",
                lua.create_function(move |lua_ref, args: MultiValue| {
                    let vals = strip_self(args);
                    let func = expect_fn("fablex.pipeline:override", &vals, 0)?;
                    let opts = match vals.get(1) {
                        None | Some(Value::Nil) => None,
                        Some(Value::Table(t)) => Some(t.clone()),
                        Some(other) => {
                            return Err(pipe_err(
                                "fablex.pipeline:override",
                                format!("opts must be a table (got {})", other.type_name()),
                            ));
                        }
                    };
                    let (priority, weak) = parse_override_opts(opts)?;
                    let vm = weak_vm.upgrade().ok_or_else(vm_gone)?;
                    let token = vm.register_lua_callback(func)?;
                    let weak_inner = Arc::downgrade(&vm);
                    let host_dispatch = Arc::clone(&host);
                    let cb = PipelineCallback::Override {
                        priority,
                        weak,
                        cb: Arc::new(move |ctx, _| {
                            host_dispatch
                                .invoke_mod_callback(&weak_inner, |v| {
                                    let Some(f) = v.lookup_lua_callback(token) else {
                                        return Ok(None);
                                    };
                                    let ev = readonly_context_table(&v.lua, ctx)?;
                                    let ret: Value = crash_locals::call(&v.lua, &f, ev)?;
                                    validate_number_return(
                                        &host_dispatch,
                                        v,
                                        "fablex.pipeline:override",
                                        &ret,
                                    )
                                })
                                .flatten()
                        }),
                    };
                    let handle = host
                        .pipelines
                        .register(&vm.mod_id, &seam, cb)
                        .map_err(|e| {
                            vm.release_lua_value(token);
                            host.report_invalid_call(&vm, "fablex.pipeline:override", &e.to_string());
                            pipe_err("fablex.pipeline:override", e)
                        })?;
                    vm.record_handle(&host, DomainCallbackHandle::Pipeline(handle), Some(token))?;
                    build_handle_table(lua_ref, &vm, &host, handle, Some(token))
                })?,
            )?;
        }

        // :clamp(fn)
        {
            let weak_vm = Arc::downgrade(&vm_ref);
            let host = Arc::clone(&host_outer);
            let seam = seam.clone();
            seam_tbl.raw_set(
                "clamp",
                lua.create_function(move |lua_ref, args: MultiValue| {
                    let vals = strip_self(args);
                    let func = expect_fn("fablex.pipeline:clamp", &vals, 0)?;
                    let vm = weak_vm.upgrade().ok_or_else(vm_gone)?;
                    let token = vm.register_lua_callback(func)?;
                    let weak_inner = Arc::downgrade(&vm);
                    let host_dispatch = Arc::clone(&host);
                    let cb = PipelineCallback::Clamp(Arc::new(move |ctx, _| {
                        host_dispatch
                            .invoke_mod_callback(&weak_inner, |v| {
                                let Some(f) = v.lookup_lua_callback(token) else {
                                    return Ok(None);
                                };
                                let ev = readonly_context_table(&v.lua, ctx)?;
                                let ret: Value = crash_locals::call(&v.lua, &f, ev)?;
                                validate_clamp_return(
                                    &host_dispatch,
                                    v,
                                    "fablex.pipeline:clamp",
                                    &ret,
                                )
                            })
                            .flatten()
                    }));
                    let handle = host
                        .pipelines
                        .register(&vm.mod_id, &seam, cb)
                        .map_err(|e| {
                            vm.release_lua_value(token);
                            pipe_err("fablex.pipeline:clamp", e)
                        })?;
                    vm.record_handle(&host, DomainCallbackHandle::Pipeline(handle), Some(token))?;
                    build_handle_table(lua_ref, &vm, &host, handle, Some(token))
                })?,
            )?;
        }

        // :validate(fn)
        {
            let weak_vm = Arc::downgrade(&vm_ref);
            let host = Arc::clone(&host_outer);
            let seam = seam.clone();
            seam_tbl.raw_set(
                "validate",
                lua.create_function(move |lua_ref, args: MultiValue| {
                    let vals = strip_self(args);
                    let func = expect_fn("fablex.pipeline:validate", &vals, 0)?;
                    let vm = weak_vm.upgrade().ok_or_else(vm_gone)?;
                    let token = vm.register_lua_callback(func)?;
                    let weak_inner = Arc::downgrade(&vm);
                    let host_dispatch = Arc::clone(&host);
                    let cb = PipelineCallback::Validate(Arc::new(move |ctx, _| {
                        host_dispatch
                            .invoke_mod_callback(&weak_inner, |v| {
                                let Some(f) = v.lookup_lua_callback(token) else {
                                    return Ok(ValidateDecision::Allow);
                                };
                                let ev = readonly_context_table(&v.lua, ctx)?;
                                let ret: MultiValue = crash_locals::call(&v.lua, &f, ev)?;
                                let mut it = ret.into_iter();
                                match it.next() {
                                    Some(Value::Boolean(false)) => {
                                        let reason = match it.next() {
                                            Some(Value::String(s)) => s.to_string_lossy(),
                                            _ => "vetoed".to_owned(),
                                        };
                                        Ok(ValidateDecision::Veto(reason))
                                    }
                                    _ => Ok(ValidateDecision::Allow),
                                }
                            })
                            .unwrap_or(ValidateDecision::Allow)
                    }));
                    let handle = host
                        .pipelines
                        .register(&vm.mod_id, &seam, cb)
                        .map_err(|e| {
                            vm.release_lua_value(token);
                            pipe_err("fablex.pipeline:validate", e)
                        })?;
                    vm.record_handle(&host, DomainCallbackHandle::Pipeline(handle), Some(token))?;
                    build_handle_table(lua_ref, &vm, &host, handle, Some(token))
                })?,
            )?;
        }

        // :after(fn)
        {
            let weak_vm = Arc::downgrade(&vm_ref);
            let host = Arc::clone(&host_outer);
            let seam = seam.clone();
            seam_tbl.raw_set(
                "after",
                lua.create_function(move |lua_ref, args: MultiValue| {
                    let vals = strip_self(args);
                    let func = expect_fn("fablex.pipeline:after", &vals, 0)?;
                    let vm = weak_vm.upgrade().ok_or_else(vm_gone)?;
                    let token = vm.register_lua_callback(func)?;
                    let weak_inner = Arc::downgrade(&vm);
                    let host_dispatch = Arc::clone(&host);
                    let cb = PipelineCallback::PostCommit(Arc::new(move |ctx, outcome| {
                        let _ = host_dispatch.invoke_mod_callback(&weak_inner, |v| {
                            let Some(f) = v.lookup_lua_callback(token) else {
                                return Ok(());
                            };
                            let ev = readonly_context_table(&v.lua, ctx)?;
                            let res = outcome_to_lua(&v.lua, outcome)?;
                            crash_locals::call::<()>(&v.lua, &f, (ev, res))
                        });
                    }));
                    let handle = host
                        .pipelines
                        .register(&vm.mod_id, &seam, cb)
                        .map_err(|e| {
                            vm.release_lua_value(token);
                            pipe_err("fablex.pipeline:after", e)
                        })?;
                    vm.record_handle(&host, DomainCallbackHandle::Pipeline(handle), Some(token))?;
                    build_handle_table(lua_ref, &vm, &host, handle, Some(token))
                })?,
            )?;
        }

        // :constant(kind, value, opts?)
        {
            let weak_vm = Arc::downgrade(&vm_ref);
            let host = Arc::clone(&host_outer);
            let seam = seam.clone();
            seam_tbl.raw_set(
                "constant",
                lua.create_function(move |lua_ref, args: MultiValue| {
                    let vals = strip_self(args);
                    let kind = match vals.first() {
                        Some(Value::String(s)) => s.to_string_lossy(),
                        _ => {
                            return Err(pipe_err(
                                "fablex.pipeline:constant",
                                "expected (kind, value[, opts]) where kind is 'add', 'multiply', 'override', or 'clamp'",
                            ));
                        }
                    };
                    let val = vals.get(1).cloned().unwrap_or(Value::Nil);
                    let opts = match vals.get(2) {
                        None | Some(Value::Nil) => None,
                        Some(Value::Table(t)) => Some(t.clone()),
                        Some(other) => {
                            return Err(pipe_err(
                                "fablex.pipeline:constant",
                                format!("opts must be a table (got {})", other.type_name()),
                            ));
                        }
                    };
                    let vm = weak_vm.upgrade().ok_or_else(vm_gone)?;
                    let op = match kind.as_str() {
                        "add" => {
                            let n = validate_number_return(
                                &host,
                                &vm,
                                "fablex.pipeline:constant",
                                &val,
                            )?
                            .ok_or_else(|| {
                                let msg = "add requires a number";
                                host.report_invalid_call(&vm, "fablex.pipeline:constant", msg);
                                pipe_err("fablex.pipeline:constant", msg)
                            })?;
                            Op::Add(n)
                        }
                        "multiply" => {
                            let n = validate_number_return(
                                &host,
                                &vm,
                                "fablex.pipeline:constant",
                                &val,
                            )?
                            .ok_or_else(|| {
                                let msg = "multiply requires a number";
                                host.report_invalid_call(&vm, "fablex.pipeline:constant", msg);
                                pipe_err("fablex.pipeline:constant", msg)
                            })?;
                            Op::Multiply(n)
                        }
                        "override" => {
                            let n = validate_number_return(
                                &host,
                                &vm,
                                "fablex.pipeline:constant",
                                &val,
                            )?
                            .ok_or_else(|| {
                                let msg = "override requires a number";
                                host.report_invalid_call(&vm, "fablex.pipeline:constant", msg);
                                pipe_err("fablex.pipeline:constant", msg)
                            })?;
                            let (priority, weak) = parse_override_opts(opts)?;
                            Op::Override {
                                value: n,
                                priority,
                                weak,
                            }
                        }
                        "clamp" => {
                            let (min, max) = validate_clamp_return(
                                &host,
                                &vm,
                                "fablex.pipeline:constant",
                                &val,
                            )?
                            .ok_or_else(|| {
                                let msg = "clamp requires a table { min = ..., max = ... }";
                                host.report_invalid_call(&vm, "fablex.pipeline:constant", msg);
                                pipe_err("fablex.pipeline:constant", msg)
                            })?;
                            Op::Clamp { min, max }
                        }
                        other => {
                            let msg = format!(
                                "unknown constant kind '{other}' (expected 'add', 'multiply', 'override', or 'clamp')"
                            );
                            host.report_invalid_call(&vm, "fablex.pipeline:constant", &msg);
                            return Err(pipe_err("fablex.pipeline:constant", msg));
                        }
                    };
                    let handle = host
                        .pipelines
                        .register_constant(&vm.mod_id, &seam, op)
                        .map_err(|e| {
                            host.report_invalid_call(&vm, "fablex.pipeline:constant", &e.to_string());
                            pipe_err("fablex.pipeline:constant", e)
                        })?;
                    vm.record_handle(&host, DomainCallbackHandle::Pipeline(handle), None)?;
                    build_handle_table(lua_ref, &vm, &host, handle, None)
                })?,
            )?;
        }

        Ok(seam_tbl)
    })
}

/// LuaLS stubs for `fablex.pipeline`, appended to `fablex_api.lua`.
pub(crate) const PIPELINE_LUALS_STUBS: &str = r#"
---@class FablexPipelineClamp
---@field min? number
---@field max? number

---@class FablexPipelineOverrideOpts
---@field priority? integer Higher wins among equal-strength overrides (default 0).
---@field weak? boolean Yields to any strong override (default false).

---@class FablexPipelineResult
---@field value number Final resolved value.
---@field base number Unmodified base value.
---@field flags integer Bitmask of resolution flags.
---@field reentrant boolean True if this evaluation was re-entrant.
---@field vetoed? { mod_id: string, reason: string }
---@field override_winner? string
---@field override_rival? string
---@field trace? string

---@class FablexPipelineHandle
---@field id integer
local FablexPipelineHandle = {}

---Detaches this pipeline handler or constant.
---@return boolean removed
function FablexPipelineHandle:remove() end

---@class FablexPipeline
---@field seam string
local FablexPipeline = {}

---Adds the number that `fn(ev)` returns to the value. Return nil to leave it alone.
---@param fn fun(ev: table<string, any>): number?
---@return FablexPipelineHandle
function FablexPipeline:add(fn) end

---Multiplies the value by the number that `fn(ev)` returns. Return nil to leave it alone.
---@param fn fun(ev: table<string, any>): number?
---@return FablexPipelineHandle
function FablexPipeline:multiply(fn) end

---Replaces the base value with the number that `fn(ev)` returns. Unless you pass `weak = true`, list the seam in `manifest.json` `pipeline_overrides`.
---@param fn fun(ev: table<string, any>): number?
---@param opts? FablexPipelineOverrideOpts
---@return FablexPipelineHandle
function FablexPipeline:override(fn, opts) end

---Keeps the value inside the limits that `fn(ev)` returns: `{ min?: number, max?: number }`.
---@param fn fun(ev: table<string, any>): FablexPipelineClamp?
---@return FablexPipelineHandle
function FablexPipeline:clamp(fn) end

---Lets `fn(ev)` stop the change by returning `false, reason`. Only some seams allow this.
---@param fn fun(ev: table<string, any>): boolean?, string?
---@return FablexPipelineHandle
function FablexPipeline:validate(fn) end

---Calls `fn(ev, result)` once the final value is known. This handler may change other things.
---@param fn fun(ev: table<string, any>, result: FablexPipelineResult)
---@return FablexPipelineHandle
function FablexPipeline:after(fn) end

---Applies the same number every time, without a handler (`"add"`, `"multiply"`, `"override"`, or `"clamp"`).
---@param kind "add"|"multiply"|"override"|"clamp"
---@param value number|FablexPipelineClamp
---@param opts? FablexPipelineOverrideOpts
---@return FablexPipelineHandle
function FablexPipeline:constant(kind, value, opts) end
"#;
