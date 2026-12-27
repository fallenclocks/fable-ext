//! Lua surface of the interop registry: `fablex.interop.provide`, `get`, `call`, `version`.
//!
//! A provider's method table stays in the provider's VM registry. A caller gets a proxy
//! table whose methods convert arguments to JSON, run the handler in the provider's VM under
//! the provider's quota, and convert the result back. Calls return `result` on success and
//! `nil, message` on failure, so optional integrations need no `pcall`.

use std::sync::Arc;

use mlua::{Error as LuaError, MultiValue, Result as LuaResult, Table, Value};
use serde_json::Value as JsonValue;

use crate::crash_locals;
use crate::interop::{ContractInvoker, GatherRule, InteropError, InteropInvoker, ProviderKind};
use crate::runtime::{HostShared, ModVmHandle};
use crate::sandbox::{exact_json_to_lua, lua_to_exact_json, QuotaState};

/// Hidden field marking a proxy table, so `proxy:method(args)` works as well as
/// `proxy.method(args)`.
const PROXY_MARK: &str = "__fablex_interop";

fn failure(lua: &mlua::Lua, err: &InteropError) -> LuaResult<MultiValue> {
    Ok(MultiValue::from_vec(vec![
        Value::Nil,
        Value::String(lua.create_string(err.to_string())?),
    ]))
}

fn call_result(
    lua: &mlua::Lua,
    caller: &QuotaState,
    result: Result<JsonValue, InteropError>,
) -> LuaResult<MultiValue> {
    // A provider can call back into the caller via events. An exhausted
    // caller must stop even when the provider itself succeeded.
    if caller.frame_blocked() {
        return Err(caller.instruction_error(" during interop"));
    }
    match result {
        Ok(val) => Ok(MultiValue::from_vec(vec![exact_json_to_lua(lua, &val)?])),
        Err(err) => failure(lua, &err),
    }
}

/// Takes the call arguments, dropping a leading proxy table (colon-call syntax).
fn call_args(mut args: MultiValue) -> LuaResult<JsonValue> {
    if let Some(Value::Table(t)) = args.front() {
        if matches!(t.raw_get::<Value>(PROXY_MARK)?, Value::String(_)) {
            args.pop_front();
        }
    }
    match args.pop_front() {
        None | Some(Value::Nil) => Ok(JsonValue::Null),
        Some(v) => lua_to_exact_json(&v),
    }
}

pub(crate) fn build_interop_table(
    vm: &Arc<ModVmHandle>,
    host: &Arc<HostShared>,
) -> LuaResult<Table> {
    let lua = &vm.lua;
    let tbl = lua.create_table()?;

    // fablex.interop.provide(name, version, { method = function(args) ... end })
    let weak_vm = Arc::downgrade(vm);
    let weak_host = Arc::downgrade(host);
    tbl.raw_set(
        "provide",
        lua.create_function(move |_, (name, version, handlers): (String, String, Table)| {
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Err(LuaError::RuntimeError("mod VM unloaded".to_owned()));
            };
            let Some(host_ref) = weak_host.upgrade() else {
                return Err(LuaError::RuntimeError("script host unloaded".to_owned()));
            };
            if !vm_ref.loading.load(std::sync::atomic::Ordering::Acquire) {
                return Err(LuaError::RuntimeError(format!(
                    "fablex.interop.provide: {}",
                    InteropError::NotLoading
                )));
            }
            let mut methods = Vec::new();
            for pair in handlers.clone().pairs::<Value, Value>() {
                let (k, v) = pair?;
                match (k, v) {
                    (Value::String(k), Value::Function(_)) => methods.push(k.to_str()?.to_owned()),
                    (k, _) => {
                        return Err(LuaError::RuntimeError(format!(
                            "fablex.interop.provide '{name}': every entry must be name = function, got key {k:?}"
                        )))
                    }
                }
            }
            if methods.is_empty() {
                return Err(LuaError::RuntimeError(format!(
                    "fablex.interop.provide '{name}': the handler table has no methods"
                )));
            }
            methods.sort();
            let token = vm_ref.register_lua_value(Value::Table(handlers))?;
            let full = format!("{}/{name}", vm_ref.mod_id);
            let provider_vm = Arc::downgrade(&vm_ref);
            let provider_host = Arc::downgrade(&host_ref);
            let full_inner = full.clone();
            let invoker: InteropInvoker = Arc::new(move |method: &str, args: &JsonValue| {
                let host = provider_host
                    .upgrade()
                    .ok_or_else(|| InteropError::ProviderUnavailable(full_inner.clone()))?;
                host.invoke_interop(&provider_vm, &full_inner, method, |v| {
                    let Ok(table) = v
                        .lua
                        .named_registry_value::<Table>("__fablex_callbacks")
                        .and_then(|t| t.raw_get::<Table>(token))
                    else {
                        return Ok(None);
                    };
                    let Value::Function(f) = table.raw_get::<Value>(method)? else {
                        return Ok(None);
                    };
                    let lua_args = exact_json_to_lua(&v.lua, args)?;
                    let out: Value = crash_locals::call(&v.lua, &f, lua_args)?;
                    lua_to_exact_json(&out).map(Some)
                })
            });
            let warning = host_ref
                .interop
                .provide(&vm_ref.mod_id, &name, &version, ProviderKind::Lua, methods, invoker, 0)
                .map_err(|e| {
                    vm_ref.release_lua_value(token);
                    LuaError::RuntimeError(format!("fablex.interop.provide: {e}"))
                })?;
            if let Some(w) = warning {
                host_ref.record_log(&vm_ref.mod_id, "warn", w);
            }
            Ok(full)
        })?,
    )?;

    // fablex.interop.call(name, method, args) -> result | nil, err
    let caller = vm.mod_id.clone();
    let caller_quota = Arc::clone(&vm.quota);
    let weak_host = Arc::downgrade(host);
    tbl.raw_set(
        "call",
        lua.create_function(
            move |lua_ref, (full, method, args): (String, String, Option<Value>)| {
                let Some(host_ref) = weak_host.upgrade() else {
                    return failure(lua_ref, &InteropError::ProviderUnavailable(full));
                };
                let json = match args {
                    None | Some(Value::Nil) => JsonValue::Null,
                    Some(v) => lua_to_exact_json(&v)?,
                };
                if crate::hook_calls::in_hook_on_other_thread() {
                    return failure(lua_ref, &InteropError::WrongThread(full));
                }
                call_result(
                    lua_ref,
                    &caller_quota,
                    host_ref
                        .interop
                        .call(&caller, ProviderKind::Lua, &full, None, &method, &json),
                )
            },
        )?,
    )?;

    // fablex.interop.version(name) -> "1.2.0" | nil
    let weak_host = Arc::downgrade(host);
    tbl.raw_set(
        "version",
        lua.create_function(move |_, full: String| {
            let Some(host_ref) = weak_host.upgrade() else {
                return Ok(None);
            };
            Ok(host_ref
                .interop
                .resolve(&full, None)
                .ok()
                .map(|info| info.version.to_string()))
        })?,
    )?;

    // fablex.interop.get(name, requirement?) -> proxy | nil, err
    let caller = vm.mod_id.clone();
    let caller_quota = Arc::clone(&vm.quota);
    let weak_host = Arc::downgrade(host);
    tbl.raw_set(
        "get",
        lua.create_function(move |lua_ref, (full, req): (String, Option<String>)| {
            let Some(host_ref) = weak_host.upgrade() else {
                return failure(lua_ref, &InteropError::ProviderUnavailable(full));
            };
            if let Err(e) = host_ref.interop.resolve(&full, req.as_deref()) {
                return failure(lua_ref, &e);
            }
            let proxy = lua_ref.create_table()?;
            proxy.raw_set(PROXY_MARK, full.as_str())?;
            let meta = lua_ref.create_table()?;
            let caller_idx = caller.clone();
            let quota_idx = Arc::clone(&caller_quota);
            let host_idx = Arc::downgrade(&host_ref);
            let full_idx = full.clone();
            meta.raw_set(
                "__index",
                lua_ref.create_function(move |lua_inner, (_proxy, key): (Table, Value)| {
                    let Value::String(method) = key else {
                        return Ok(Value::Nil);
                    };
                    let method = method.to_str()?.to_owned();
                    let caller = caller_idx.clone();
                    let caller_quota = Arc::clone(&quota_idx);
                    let host = host_idx.clone();
                    let full = full_idx.clone();
                    let req = req.clone();
                    let f = lua_inner.create_function(move |lua_call, args: MultiValue| {
                        let json = call_args(args)?;
                        let Some(host_ref) = host.upgrade() else {
                            return failure(
                                lua_call,
                                &InteropError::ProviderUnavailable(full.clone()),
                            );
                        };
                        if crate::hook_calls::in_hook_on_other_thread() {
                            return failure(lua_call, &InteropError::WrongThread(full.clone()));
                        }
                        call_result(
                            lua_call,
                            &caller_quota,
                            host_ref.interop.call(
                                &caller,
                                ProviderKind::Lua,
                                &full,
                                req.as_deref(),
                                &method,
                                &json,
                            ),
                        )
                    })?;
                    Ok(Value::Function(f))
                })?,
            )?;
            meta.raw_set(
                "__newindex",
                lua_ref.create_function(|_, _: MultiValue| -> LuaResult<()> {
                    Err(LuaError::RuntimeError(
                        "interop proxies are read-only".to_owned(),
                    ))
                })?,
            )?;
            meta.raw_set("__metatable", false)?;
            proxy.set_metatable(Some(meta))?;
            Ok(MultiValue::from_vec(vec![Value::Table(proxy)]))
        })?,
    )?;

    Ok(tbl)
}

/// Lua surface for shared contracts (`fablex.contracts.provide`, `ask`, `list`; `F-74`).
pub(crate) fn build_contracts_table(
    vm: &Arc<ModVmHandle>,
    host: &Arc<HostShared>,
) -> LuaResult<Table> {
    let lua = &vm.lua;
    let tbl = lua.create_table()?;

    // fablex.contracts.provide(name, handler) or provide(name, gather_rule, handler)
    let weak_vm = Arc::downgrade(vm);
    let weak_host = Arc::downgrade(host);
    tbl.raw_set(
        "provide",
        lua.create_function(move |_, args: MultiValue| {
            let Some(vm_ref) = weak_vm.upgrade() else {
                return Err(LuaError::RuntimeError("mod VM unloaded".to_owned()));
            };
            let Some(host_ref) = weak_host.upgrade() else {
                return Err(LuaError::RuntimeError("script host unloaded".to_owned()));
            };
            let mut it = args.into_iter();
            let Some(Value::String(name_s)) = it.next() else {
                return Err(LuaError::RuntimeError(
                    "fablex.contracts.provide: expected contract name string as first argument"
                        .to_owned(),
                ));
            };
            let name = name_s.to_str()?.to_owned();
            let (gather_override, func) = match (it.next(), it.next()) {
                (Some(Value::Function(f)), None) => (None, f),
                (Some(Value::String(rule_s)), Some(Value::Function(f))) => {
                    let rule_str = rule_s.to_str()?.to_owned();
                    let rule = GatherRule::parse(&rule_str).ok_or_else(|| {
                        LuaError::RuntimeError(format!(
                            "fablex.contracts.provide '{name}': unknown gather rule '{rule_str}' (expected any, all, sum, min, max, list, first)"
                        ))
                    })?;
                    (Some(rule), f)
                }
                _ => {
                    return Err(LuaError::RuntimeError(format!(
                        "fablex.contracts.provide '{name}': expected (name, handler) or (name, gather_rule, handler)"
                    )));
                }
            };

            let token = vm_ref.register_lua_value(Value::Function(func))?;
            let provider_vm = Arc::downgrade(&vm_ref);
            let provider_host = Arc::downgrade(&host_ref);
            let cname = name.clone();
            let invoker: ContractInvoker = Arc::new(move |query: &JsonValue| {
                let host = provider_host
                    .upgrade()
                    .ok_or_else(|| InteropError::ProviderUnavailable(cname.clone()))?;
                let res = host.invoke_interop(&provider_vm, &cname, "ask", |v| {
                    let Ok(f) = v
                        .lua
                        .named_registry_value::<Table>("__fablex_callbacks")
                        .and_then(|t| t.raw_get::<mlua::Function>(token))
                    else {
                        return Ok(None);
                    };
                    let lua_query = exact_json_to_lua(&v.lua, query)?;
                    let out: Value = crash_locals::call(&v.lua, &f, lua_query)?;
                    lua_to_exact_json(&out).map(Some)
                });
                if let Err(InteropError::Handler { ref message, .. }) = res {
                    if let Some(vm_live) = provider_vm.upgrade().filter(|v| !v.quota.frame_blocked()) {
                        let diag = fablex_scene::Diagnostic::new(
                            fablex_scene::ErrorCode::FxE401,
                            fablex_scene::Severity::Error,
                            format!("contract '{cname}' provider '{}' raised: {message}", vm_live.mod_id),
                            vec![vm_live.mod_id.clone()],
                            "Shared contract provider threw an error and took a supervisor strike.",
                            "Fix the contract handler so it returns a valid value without raising.",
                        );
                        host.report_mod_fault(&vm_live, crate::frame::Fault::ScriptError, diag);
                    }
                }
                res
            });
            let rule = host_ref
                .interop
                .provide_contract(
                    &vm_ref.mod_id,
                    &name,
                    gather_override,
                    ProviderKind::Lua,
                    invoker,
                )
                .map_err(|e| {
                    vm_ref.release_lua_value(token);
                    LuaError::RuntimeError(format!("fablex.contracts.provide: {e}"))
                })?;
            Ok(rule.as_str().to_owned())
        })?,
    )?;

    // fablex.contracts.ask(name, query?, default_gather_rule?) -> gathered value
    let caller = vm.mod_id.clone();
    let caller_quota = Arc::clone(&vm.quota);
    let weak_host = Arc::downgrade(host);
    tbl.raw_set(
        "ask",
        lua.create_function(
            move |lua_ref, (name, query, rule): (String, Option<Value>, Option<String>)| {
                let Some(host_ref) = weak_host.upgrade() else {
                    return Err(LuaError::RuntimeError("script host unloaded".to_owned()));
                };
                HostShared::ensure_frame_thread("fablex.contracts.ask")?;
                let default_rule = match rule {
                    None => None,
                    Some(ref r) => Some(GatherRule::parse(r).ok_or_else(|| {
                        LuaError::RuntimeError(format!(
                            "fablex.contracts.ask '{name}': unknown gather rule '{r}'"
                        ))
                    })?),
                };
                let json_query = match query {
                    None | Some(Value::Nil) => JsonValue::Null,
                    Some(v) => lua_to_exact_json(&v)?,
                };
                let ans = host_ref
                    .interop
                    .ask_contract(&caller, ProviderKind::Lua, &name, &json_query, default_rule, |prov_mod, msg| {
                        host_ref.record_log(
                            prov_mod,
                            "warn",
                            format!("contract '{name}' provider '{prov_mod}' failed and was skipped: {msg}"),
                        );
                    })
                    .map_err(|e| LuaError::RuntimeError(format!("fablex.contracts.ask: {e}")))?;
                if caller_quota.frame_blocked() {
                    return Err(caller_quota.instruction_error(" during contract dispatch"));
                }
                exact_json_to_lua(lua_ref, &ans)
            },
        )?,
    )?;

    // fablex.contracts.list() -> [{ name, gather, providers }]
    let weak_host = Arc::downgrade(host);
    tbl.raw_set(
        "list",
        lua.create_function(move |lua_ref, ()| {
            let out = lua_ref.create_table()?;
            let Some(host_ref) = weak_host.upgrade() else {
                return Ok(out);
            };
            for (idx, info) in host_ref.interop.list_contracts().into_iter().enumerate() {
                let row = lua_ref.create_table()?;
                row.raw_set("name", info.name)?;
                row.raw_set("gather", info.gather.as_str())?;
                let provs = lua_ref.create_table()?;
                for (p_idx, p) in info.providers.into_iter().enumerate() {
                    provs.raw_set(p_idx + 1, p)?;
                }
                row.raw_set("providers", provs)?;
                out.raw_set(idx + 1, row)?;
            }
            Ok(out)
        })?,
    )?;

    Ok(tbl)
}
