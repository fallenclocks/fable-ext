//! Single actuator door for Lua (`fablex.act.*`) and native plugins (`FablexHostApi::actuate`)
//! (`F-75`, §6.4).
//!
//! Every world-mutating request passes through `execute_actuator`:
//! 1. Parses the actuator name ([`ActuatorKind`]).
//! 2. Refuses inside a pure value pipeline phase or shared contract handler (`pure_phase`).
//! 3. Refuses while the calling mod is suspended (`suspended`).
//! 4. Validates typed arguments and classifies save-state persistence (`invalid_argument` /
//!    `isolation`) before any bridge sees the call.
//! 5. Leaves a [`fablex_bridge_api::breadcrumbs::Boundary::Actuator`] breadcrumb.
//! 6. Routes core-implemented actuators (`ShowToast` -> [`ToastSink`] / notices, mod-owned
//!    `SetWorldFlag` -> co-save) or gates engine-backed actuators by capability
//!    (`actuator.<name>`), returning `unavailable` with no strike when off.

use std::sync::Arc;

use fablex_bridge_api::{
    breadcrumbs, ensure_not_in_pure_phase,
    gameplay::{validate_gameplay_id, BASE_GAME_NAMESPACE},
    validate_actuator_request, ActuatorKind, ActuatorOutcome, ActuatorRefusalReason,
    PersistenceClass, CAPABILITY_COSAVE_ISOLATION,
};
use mlua::{Result as LuaResult, Table, Value};
use serde_json::{json, Value as JsonValue};

use crate::hook_calls::in_hook_on_other_thread;
use crate::runtime::{HostShared, ModVmHandle};
use crate::sandbox::{json_to_lua, lua_to_json};

/// Callback invoked by the `ShowToast` actuator (`(mod_id, title_or_empty, message)`).
pub type ToastSink = Arc<dyn Fn(&str, &str, &str) + Send + Sync>;

pub use fablex_sdk::WORLD_FLAG_KEY_PREFIX as MOD_WORLD_FLAG_PREFIX;

/// Executes one validated actuator call through the single actuator door (`F-75`).
#[must_use]
pub(crate) fn execute_actuator(
    host: &HostShared,
    mod_id: &str,
    mod_ix: u16,
    name: &str,
    args: &JsonValue,
) -> ActuatorOutcome {
    let Some(kind) = ActuatorKind::parse(name) else {
        return ActuatorOutcome::refused(
            PersistenceClass::Ephemeral,
            ActuatorRefusalReason::InvalidArgument,
            format!("unknown actuator '{name}'"),
        );
    };

    if let Err(msg) = ensure_not_in_pure_phase(kind.name()) {
        return ActuatorOutcome::refused(
            kind.default_persistence(),
            ActuatorRefusalReason::PurePhase,
            msg,
        );
    }

    if in_hook_on_other_thread() {
        return ActuatorOutcome::refused(
            kind.default_persistence(),
            ActuatorRefusalReason::WrongThread,
            "the game called this hook from another thread than the frame thread; use fablex.after(0, fn)".to_owned(),
        );
    }

    if !host.is_supervisor_running(mod_id) || host.is_save_disabled(mod_id) {
        return ActuatorOutcome::refused(
            kind.default_persistence(),
            ActuatorRefusalReason::Suspended,
            format!("mod '{mod_id}' is currently suspended"),
        );
    }

    let persistence = match validate_actuator_request(mod_id, kind, args) {
        Ok(p) => p,
        Err((reason, detail)) => {
            return ActuatorOutcome::refused(kind.default_persistence(), reason, detail);
        }
    };

    let site_label = format!("act.{}", kind.name());
    let site_id = breadcrumbs::intern_site(&site_label);
    let _crumb = breadcrumbs::CrumbGuard::enter_global(
        breadcrumbs::Boundary::Actuator,
        breadcrumbs::Mark {
            mod_ix,
            site: site_id,
            frame: breadcrumbs::current_frame(),
            t_us: breadcrumbs::now_us(),
            arg: 0,
        },
    );

    // Core-implemented actuators work on every build without an engine bridge hook.
    match kind {
        ActuatorKind::ShowToast => {
            let message = args
                .get("message")
                .and_then(JsonValue::as_str)
                .unwrap_or_default()
                .trim();
            let title = args
                .get("title")
                .and_then(JsonValue::as_str)
                .map(str::trim)
                .unwrap_or("");
            if let Some(sink) = host
                .toast_sink
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
            {
                sink(mod_id, title, message);
            } else {
                let text = if title.is_empty() {
                    format!("toast: {message}")
                } else {
                    format!("toast [{title}]: {message}")
                };
                host.record_log(mod_id, "info", text);
            }
            return ActuatorOutcome::accepted(
                PersistenceClass::Ephemeral,
                json!({ "shown": true, "message": message }),
            );
        }
        ActuatorKind::SetWorldFlag if persistence == PersistenceClass::ModState => {
            let flag = args
                .get("flag")
                .and_then(JsonValue::as_str)
                .unwrap_or_default()
                .trim();
            let cosave_key = fablex_sdk::world_flag_key(flag);
            let value = args.get("value").cloned().unwrap_or(JsonValue::Null);
            let Ok(encoded) = serde_json::to_vec(&value) else {
                return ActuatorOutcome::refused(
                    PersistenceClass::ModState,
                    ActuatorRefusalReason::InvalidArgument,
                    "failed to encode world flag value",
                );
            };
            let res = {
                let mut store = host.cosave.lock().unwrap_or_else(|e| e.into_inner());
                store
                    .scoped_mut(mod_id)
                    .and_then(|mut scoped| scoped.set(&cosave_key, encoded))
            };
            return match res {
                Ok(()) => ActuatorOutcome::accepted(
                    PersistenceClass::ModState,
                    json!({ "flag": flag, "value": value, "storage": "cosave" }),
                ),
                Err(e) => ActuatorOutcome::refused(
                    PersistenceClass::ModState,
                    ActuatorRefusalReason::InvalidArgument,
                    format!("failed storing mod world flag '{flag}': {e}"),
                ),
            };
        }
        ActuatorKind::SpawnItem
            if persistence == PersistenceClass::ModState
                && !host
                    .engine_bridge
                    .capabilities()
                    .has(CAPABILITY_COSAVE_ISOLATION) =>
        {
            return ActuatorOutcome::refused(
                PersistenceClass::ModState,
                ActuatorRefusalReason::Isolation,
                format!(
                    "cannot spawn mod-range item while capability '{CAPABILITY_COSAVE_ISOLATION}' is off"
                ),
            );
        }
        _ => {}
    }

    // Engine-backed actuators require their capability flag + bridge implementation.
    let cap = kind.capability_name();
    let cap_live = fablex_bridge_api::CORE_CAPABILITIES.contains(&cap)
        || host.engine_bridge.capabilities().has(cap)
        || host.interop.has_capability(cap);
    if !cap_live {
        return ActuatorOutcome::unavailable(
            persistence,
            format!("capability '{cap}' is not live on this build"),
        );
    }

    if let Some(act_bridge) = host.engine_bridge.query_actuators() {
        return match act_bridge.execute_actuator(mod_id, kind, args) {
            Ok(result) => ActuatorOutcome::accepted(persistence, result),
            Err(fablex_bridge_api::BridgeError::GameplayUnavailable { reason, .. }) => {
                ActuatorOutcome::unavailable(persistence, reason)
            }
            Err(err) => ActuatorOutcome::refused(
                persistence,
                ActuatorRefusalReason::InvalidArgument,
                err.to_string(),
            ),
        };
    }

    // Fallback to `GameplayBridge` when a custom bridge exposes gameplay without `ActuatorBridge`.
    if let Some(gp) = host.engine_bridge.query_gameplay() {
        match kind {
            ActuatorKind::SpawnItem => {
                let item_id = args["item_id"].as_str().unwrap_or_default();
                let count = args
                    .get("count")
                    .and_then(JsonValue::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(1);
                return match gp.add_item(item_id, count) {
                    Ok(total) => ActuatorOutcome::accepted(
                        persistence,
                        json!({ "item_id": item_id, "added": count, "total": total }),
                    ),
                    Err(e) => ActuatorOutcome::refused(
                        persistence,
                        ActuatorRefusalReason::InvalidArgument,
                        e.to_string(),
                    ),
                };
            }
            ActuatorKind::ModifyStat => {
                let stat_id = args["stat_id"].as_str().unwrap_or_default();
                let value = args["value"].as_f64().unwrap_or(0.0);
                return match gp.set_stat(stat_id, value) {
                    Ok(()) => ActuatorOutcome::accepted(
                        persistence,
                        json!({ "stat_id": stat_id, "value": value }),
                    ),
                    Err(e) => ActuatorOutcome::refused(
                        persistence,
                        ActuatorRefusalReason::InvalidArgument,
                        e.to_string(),
                    ),
                };
            }
            _ => {}
        }
    }

    ActuatorOutcome::unavailable(
        persistence,
        format!(
            "actuator '{}' has no bridge implementation on this build",
            kind.name()
        ),
    )
}

/// Reads the world flag `<mod_id>:<name>` that `mod_id` set with `SetWorldFlag`; `None` when it
/// is not set in this save.
fn mod_world_flag(
    host: &HostShared,
    mod_id: &str,
    flag: &str,
) -> Result<Option<JsonValue>, String> {
    let flag = flag.trim();
    validate_gameplay_id("flag", flag).map_err(|e| e.to_string())?;
    let owner = flag.split_once(':').map_or("", |(owner, _)| owner);
    if owner == BASE_GAME_NAMESPACE {
        return Err(format!(
            "'{flag}' belongs to the game, and reading the game's own flags is not supported yet"
        ));
    }
    if owner != mod_id {
        return Err(format!(
            "'{flag}' belongs to another mod; a mod can only read its own flags ('{mod_id}:<flag>')"
        ));
    }
    let store = host.cosave.lock().unwrap_or_else(|e| e.into_inner());
    store
        .scoped(mod_id)
        .and_then(|scoped| scoped.get_json(&fablex_sdk::world_flag_key(flag)))
        .map_err(|e| e.to_string())
}

fn outcome_to_lua(lua: &mlua::Lua, outcome: &ActuatorOutcome) -> LuaResult<Value> {
    let val = serde_json::to_value(outcome).unwrap_or(JsonValue::Null);
    json_to_lua(lua, &val)
}

/// Builds the `fablex.act` Lua table (`F-75`).
pub(crate) fn build_act_table(vm: &Arc<ModVmHandle>, host: &Arc<HostShared>) -> LuaResult<Table> {
    let lua = &vm.lua;
    let tbl = lua.create_table()?;
    let mod_id = vm.mod_id.clone();
    let mod_ix = u16::try_from(vm.load_order_index).unwrap_or(breadcrumbs::MOD_CORE);

    // Generic door: fablex.act.call(name, args)
    {
        let h = Arc::clone(host);
        let m = mod_id.clone();
        tbl.raw_set(
            "call",
            lua.create_function(move |lua_ref, (name, args): (String, Option<Value>)| {
                let json_args = match args {
                    None | Some(Value::Nil) => json!({}),
                    Some(v) => lua_to_json(&v)?,
                };
                let out = execute_actuator(&h, &m, mod_ix, &name, &json_args);
                outcome_to_lua(lua_ref, &out)
            })?,
        )?;
    }

    // AdjustGold
    {
        let h = Arc::clone(host);
        let m = mod_id.clone();
        tbl.raw_set(
            "adjust_gold",
            lua.create_function(move |lua_ref, (amount, reason): (i64, Option<String>)| {
                let mut args = json!({ "amount": amount });
                if let Some(r) = reason {
                    args["reason"] = json!(r);
                }
                outcome_to_lua(
                    lua_ref,
                    &execute_actuator(&h, &m, mod_ix, "AdjustGold", &args),
                )
            })?,
        )?;
    }

    // SpawnItem
    {
        let h = Arc::clone(host);
        let m = mod_id.clone();
        tbl.raw_set(
            "spawn_item",
            lua.create_function(move |lua_ref, (item_id, count): (String, Option<u32>)| {
                let args = json!({ "item_id": item_id, "count": count.unwrap_or(1) });
                outcome_to_lua(
                    lua_ref,
                    &execute_actuator(&h, &m, mod_ix, "SpawnItem", &args),
                )
            })?,
        )?;
    }

    // ModifyStat
    {
        let h = Arc::clone(host);
        let m = mod_id.clone();
        tbl.raw_set(
            "modify_stat",
            lua.create_function(move |lua_ref, (stat_id, value): (String, f64)| {
                let args = json!({ "stat_id": stat_id, "value": value });
                outcome_to_lua(
                    lua_ref,
                    &execute_actuator(&h, &m, mod_ix, "ModifyStat", &args),
                )
            })?,
        )?;
    }

    // SetNpcAttitude
    {
        let h = Arc::clone(host);
        let m = mod_id.clone();
        tbl.raw_set(
            "set_npc_attitude",
            lua.create_function(move |lua_ref, (npc_id, attitude): (String, f64)| {
                let args = json!({ "npc_id": npc_id, "attitude": attitude });
                outcome_to_lua(
                    lua_ref,
                    &execute_actuator(&h, &m, mod_ix, "SetNpcAttitude", &args),
                )
            })?,
        )?;
    }

    // ShowToast
    {
        let h = Arc::clone(host);
        let m = mod_id.clone();
        tbl.raw_set(
            "show_toast",
            lua.create_function(move |lua_ref, (message, title): (String, Option<String>)| {
                let mut args = json!({ "message": message });
                if let Some(t) = title {
                    args["title"] = json!(t);
                }
                outcome_to_lua(
                    lua_ref,
                    &execute_actuator(&h, &m, mod_ix, "ShowToast", &args),
                )
            })?,
        )?;
    }

    // PlayStockEmote
    {
        let h = Arc::clone(host);
        let m = mod_id.clone();
        tbl.raw_set(
            "play_stock_emote",
            lua.create_function(move |lua_ref, (actor, emote_id): (Value, String)| {
                let actor_json = lua_to_json(&actor)?;
                let args = json!({ "actor": actor_json, "emote_id": emote_id });
                outcome_to_lua(
                    lua_ref,
                    &execute_actuator(&h, &m, mod_ix, "PlayStockEmote", &args),
                )
            })?,
        )?;
    }

    // SetWorldFlag
    {
        let h = Arc::clone(host);
        let m = mod_id.clone();
        tbl.raw_set(
            "set_world_flag",
            lua.create_function(move |lua_ref, (flag, value): (String, Value)| {
                let val_json = lua_to_json(&value)?;
                let args = json!({ "flag": flag, "value": val_json });
                outcome_to_lua(
                    lua_ref,
                    &execute_actuator(&h, &m, mod_ix, "SetWorldFlag", &args),
                )
            })?,
        )?;
    }

    {
        let h = Arc::clone(host);
        let m = mod_id.clone();
        tbl.raw_set(
            "get_world_flag",
            lua.create_function(move |lua_ref, flag: String| {
                let value = mod_world_flag(&h, &m, &flag).map_err(|why| {
                    mlua::Error::RuntimeError(format!("fablex.act.get_world_flag: {why}"))
                })?;
                value.map_or(Ok(Value::Nil), |v| json_to_lua(lua_ref, &v))
            })?,
        )?;
    }

    // RegisterInteractPrompt
    {
        let h = Arc::clone(host);
        let m = mod_id.clone();
        tbl.raw_set(
            "register_interact_prompt",
            lua.create_function(move |lua_ref, (target_id, label): (String, String)| {
                let args = json!({ "target_id": target_id, "label": label });
                outcome_to_lua(
                    lua_ref,
                    &execute_actuator(&h, &m, mod_ix, "RegisterInteractPrompt", &args),
                )
            })?,
        )?;
    }

    Ok(tbl)
}

/// LuaLS stubs for `fablex.contracts` (`F-74`) and `fablex.act` (`F-75`).
pub(crate) const CONTRACTS_AND_ACTUATORS_LUALS_STUBS: &str = "\n\
---@alias FablexGatherRule \"any\"|\"all\"|\"sum\"|\"min\"|\"max\"|\"list\"|\"first\"\n\n\
---@class FablexContractInfo\n\
---@field name string\n\
---@field gather FablexGatherRule\n\
---@field providers string[]\n\n\
---@class FablexContracts\n\
local FablexContracts = {}\n\n\
---Registers a pure handler answering a shared contract (`contract.<name>` or `<mod_id>:<name>`).\n\
---For custom contracts, pass the gather rule as the second argument.\n\
---@param name string\n\
---@param handler fun(query: FablexJsonValue): FablexJsonValue\n\
---@return FablexGatherRule\n\
---@overload fun(name: string, gather: FablexGatherRule, handler: fun(query: FablexJsonValue): FablexJsonValue): FablexGatherRule\n\
function FablexContracts.provide(name, handler) end\n\n\
---Asks a shared contract and returns the gathered result. With no providers, returns the rule's neutral value.\n\
---@param name string\n\
---@param query? FablexJsonValue\n\
---@param default_gather? FablexGatherRule\n\
---@return FablexJsonValue\n\
function FablexContracts.ask(name, query, default_gather) end\n\n\
---Lists active shared contracts and their providing mods.\n\
---@return FablexContractInfo[]\n\
function FablexContracts.list() end\n\n\
fablex.contracts = FablexContracts\n\n\
---@class FablexActuatorOutcome\n\
---@field status \"accepted\"|\"unavailable\"|\"refused\"\n\
---@field persistence \"ephemeral\"|\"vanilla_state\"|\"mod_state\"\n\
---@field reason? \"invalid_argument\"|\"pure_phase\"|\"wrong_thread\"|\"suspended\"|\"isolation\"\n\
---@field detail? string\n\
---@field result? FablexJsonValue\n\n\
---@class FablexAct\n\
local FablexAct = {}\n\n\
---Invokes any named actuator through the validated, capability-gated actuator door.\n\
---@param name string\n\
---@param args? table<string, FablexJsonValue>\n\
---@return FablexActuatorOutcome\n\
function FablexAct.call(name, args) end\n\n\
---Adjusts player gold by a non-zero integer delta (`vanilla_state`).\n\
---@param amount integer\n\
---@param reason? string\n\
---@return FablexActuatorOutcome\n\
function FablexAct.adjust_gold(amount, reason) end\n\n\
---Spawns an item into inventory (`vanilla_state` for `fable:*`, `mod_state` for mod items).\n\
---@param item_id string\n\
---@param count? integer\n\
---@return FablexActuatorOutcome\n\
function FablexAct.spawn_item(item_id, count) end\n\n\
---Sets a permanent player stat (`vanilla_state`).\n\
---@param stat_id string\n\
---@param value number\n\
---@return FablexActuatorOutcome\n\
function FablexAct.modify_stat(stat_id, value) end\n\n\
---Adjusts an NPC's attitude (`vanilla_state`).\n\
---@param npc_id string\n\
---@param attitude number\n\
---@return FablexActuatorOutcome\n\
function FablexAct.set_npc_attitude(npc_id, attitude) end\n\n\
---Displays a short core runtime toast notification (`ephemeral`, always available).\n\
---@param message string\n\
---@param title? string\n\
---@return FablexActuatorOutcome\n\
function FablexAct.show_toast(message, title) end\n\n\
---Plays a stock animation/emote by ID on an actor (`ephemeral`).\n\
---@param actor FablexActorRef\n\
---@param emote_id string\n\
---@return FablexActuatorOutcome\n\
function FablexAct.play_stock_emote(actor, emote_id) end\n\n\
---Sets a world flag (`mod_state` in co-save for `<mod_id>:<flag>`, `vanilla_state` for `fable:<flag>`).\n\
---@param flag string\n\
---@param value boolean|integer|string\n\
---@return FablexActuatorOutcome\n\
function FablexAct.set_world_flag(flag, value) end\n\n\
---Reads a world flag this mod set in the current save, by a script, a plugin or a quest file.\n\
---Returns nil when the flag is not set. Raises an error for a flag of the game or another mod.\n\
---@param flag string `<mod_id>:<flag>`, with the ID of this mod\n\
---@return boolean|integer|string|nil\n\
function FablexAct.get_world_flag(flag) end\n\n\
---Registers a transient interaction prompt on a target (`ephemeral`).\n\
---@param target_id string\n\
---@param label string\n\
---@return FablexActuatorOutcome\n\
function FablexAct.register_interact_prompt(target_id, label) end\n\n\
fablex.act = FablexAct\n";
