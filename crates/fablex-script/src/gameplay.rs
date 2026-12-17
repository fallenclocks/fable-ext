//! Cheat-ready `fablex.player`, `fablex.inventory` and `fablex.stats` Lua bindings
//! over [`GameplayBridge`], plus their LuaLS stubs.
//!
//! The three tables always exist, even when the engine bridge has no gameplay
//! implementation (the state of every build until its functions are mapped). In
//! that case each table's `is_available()` returns `false` and every other
//! function raises a Lua error naming the function. Arguments are checked before
//! the bridge is called, so a bad argument is reported the same way on every bridge.
//!
//! Items and stats are named by namespaced string IDs (`"fable:health_potion"`);
//! see [`fablex_bridge_api::gameplay`] for why, and for what the placeholder ID
//! table does and does not promise.

use std::collections::BTreeSet;
use std::sync::Arc;

use fablex_bridge_api::gameplay::{
    validate_damage_multiplier, validate_gameplay_id, validate_health, validate_item_count,
    validate_max_health, validate_stat_value, GameplayBridge, MAX_DAMAGE_MULTIPLIER,
    MAX_ITEM_COUNT_PER_CALL,
};
use fablex_bridge_api::{ensure_not_in_pure_phase, BridgeError, BridgeResult, ValuePipeline};
use mlua::{Error as LuaError, FromLuaMulti, IntoLuaMulti, Lua, Result as LuaResult, Table, Value};

use crate::runtime::{HostShared, ModVmHandle};

fn fail(func: &str, detail: impl std::fmt::Display) -> LuaError {
    LuaError::RuntimeError(format!("{func}: {detail}"))
}

fn bridge_err(func: &'static str) -> impl Fn(BridgeError) -> LuaError {
    move |e| fail(func, e)
}

/// Standing cheat settings that several mods may hold at once.
///
/// Each mod's damage multiplier is kept separately and the bridge receives their
/// product, so two mods that each double damage give 4x whatever order they ran in,
/// and unloading one leaves the other's 2x. God mode stays on while any mod holds it.
/// A mod's share is dropped when it is unloaded, reloaded or quarantined, so a broken
/// cheat mod can't leave the player stuck with its settings.
#[derive(Debug, Default)]
pub(crate) struct GameplayArbiter {
    damage: ValuePipeline,
    god_mode: BTreeSet<String>,
}

impl GameplayArbiter {
    fn effective_damage(damage: &ValuePipeline) -> f64 {
        damage.resolve(1.0).clamp(0.0, MAX_DAMAGE_MULTIPLIER)
    }

    /// Records `mod_id`'s multiplier and applies the combined value to `bridge`.
    /// Nothing changes if the bridge refuses.
    pub(crate) fn set_damage_multiplier(
        &mut self,
        bridge: &dyn GameplayBridge,
        mod_id: &str,
        multiplier: f64,
    ) -> BridgeResult<()> {
        let mut next = self.damage.clone();
        next.set_multiply(mod_id, Some(multiplier))?;
        bridge.set_damage_multiplier(Self::effective_damage(&next))?;
        self.damage = next;
        Ok(())
    }

    /// Records whether `mod_id` wants god mode and applies "any mod holds it".
    pub(crate) fn set_god_mode(
        &mut self,
        bridge: &dyn GameplayBridge,
        mod_id: &str,
        enabled: bool,
    ) -> BridgeResult<()> {
        let mut next = self.god_mode.clone();
        if enabled {
            next.insert(mod_id.to_owned());
        } else {
            next.remove(mod_id);
        }
        bridge.set_god_mode(!next.is_empty())?;
        self.god_mode = next;
        Ok(())
    }

    /// Drops everything `mod_id` holds and re-applies the rest to `bridge`, if any.
    pub(crate) fn release_mod(&mut self, bridge: Option<&dyn GameplayBridge>, mod_id: &str) {
        let had_damage = self.damage.remove_owner(mod_id);
        let had_god = self.god_mode.remove(mod_id);
        let Some(bridge) = bridge else { return };
        if had_damage {
            if let Err(e) = bridge.set_damage_multiplier(Self::effective_damage(&self.damage)) {
                tracing::warn!(mod_id, error = %e, "could not restore damage multiplier after mod release");
            }
        }
        if had_god {
            if let Err(e) = bridge.set_god_mode(!self.god_mode.is_empty()) {
                tracing::warn!(mod_id, error = %e, "could not restore god mode after mod release");
            }
        }
    }
}

/// Releases `mod_id`'s standing cheat settings (called when its VM is torn down).
pub(crate) fn release_mod(host: &HostShared, mod_id: &str) {
    host.gameplay_arbiter
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .release_mod(host.engine_bridge.query_gameplay(), mod_id);
}

fn number_arg(func: &str, param: &str, value: &Value) -> LuaResult<f64> {
    match value {
        Value::Integer(i) => Ok(*i as f64),
        Value::Number(n) => Ok(*n),
        other => Err(fail(
            func,
            format!("'{param}' must be a number (got {})", other.type_name()),
        )),
    }
}

fn id_arg(func: &'static str, param: &'static str, value: &Value) -> LuaResult<String> {
    let Value::String(s) = value else {
        return Err(fail(
            func,
            format!(
                "'{param}' must be a string ID like 'fable:health_potion' (got {})",
                value.type_name()
            ),
        ));
    };
    let id = s.to_string_lossy();
    validate_gameplay_id(param, &id).map_err(bridge_err(func))?;
    Ok(id)
}

/// Parses an optional whole-number item count (`nil` means 1).
fn count_arg(func: &'static str, value: &Value) -> LuaResult<u32> {
    let whole = match value {
        Value::Nil => 1,
        Value::Integer(i) => *i,
        Value::Number(n) if n.fract() == 0.0 && n.abs() < 1.0e15 => *n as i64,
        Value::Number(n) => {
            return Err(fail(
                func,
                format!("'count' must be a whole number (got {n})"),
            ))
        }
        other => {
            return Err(fail(
                func,
                format!("'count' must be a number (got {})", other.type_name()),
            ))
        }
    };
    let count = u32::try_from(whole).map_err(|_| {
        fail(
            func,
            format!(
                "invalid argument 'count': must be between 1 and {MAX_ITEM_COUNT_PER_CALL} (got {whole})"
            ),
        )
    })?;
    validate_item_count(count).map_err(bridge_err(func))
}

/// Registers `tbl[name]` as a function that runs `body` against the gameplay
/// bridge, or raises a clear "unavailable" error when the bridge has none.
fn bind<A, R>(
    lua: &Lua,
    tbl: &Table,
    host: &Arc<HostShared>,
    func: &'static str,
    body: impl Fn(&Lua, &dyn GameplayBridge, A) -> LuaResult<R> + Send + 'static,
) -> LuaResult<()>
where
    A: FromLuaMulti,
    R: IntoLuaMulti,
{
    let host = Arc::clone(host);
    let name = func.rsplit('.').next().unwrap_or(func);
    tbl.raw_set(
        name,
        lua.create_function(move |lua_ref, args: A| {
            let Some(bridge) = host.engine_bridge.query_gameplay() else {
                let table = func.rsplit_once('.').map_or(func, |(t, _)| t);
                return Err(fail(
                    func,
                    format!(
                        "unavailable: gameplay functions are not mapped for this game build yet \
                         (check {table}.is_available() first)"
                    ),
                ));
            };
            body(lua_ref, bridge, args)
        })?,
    )
}

fn bind_mut<A, R>(
    lua: &Lua,
    tbl: &Table,
    host: &Arc<HostShared>,
    vm: &Arc<ModVmHandle>,
    func: &'static str,
    body: impl Fn(&Lua, &dyn GameplayBridge, A) -> LuaResult<R> + Send + 'static,
) -> LuaResult<()>
where
    A: FromLuaMulti,
    R: IntoLuaMulti,
{
    let host = Arc::clone(host);
    let weak_vm = Arc::downgrade(vm);
    let mod_ix =
        u16::try_from(vm.load_order_index).unwrap_or(fablex_bridge_api::breadcrumbs::MOD_CORE);
    let site_id = fablex_bridge_api::breadcrumbs::intern_site(func);
    let name = func.rsplit('.').next().unwrap_or(func);
    tbl.raw_set(
        name,
        lua.create_function(move |lua_ref, args: A| {
            if let Err(msg) = ensure_not_in_pure_phase(func) {
                if let Some(vm_ref) = weak_vm.upgrade() {
                    host.report_invalid_call(&vm_ref, func, &msg);
                }
                return Err(LuaError::RuntimeError(msg));
            }
            let Some(bridge) = host.engine_bridge.query_gameplay() else {
                let table = func.rsplit_once('.').map_or(func, |(t, _)| t);
                return Err(fail(
                    func,
                    format!(
                        "unavailable: gameplay functions are not mapped for this game build yet \
                         (check {table}.is_available() first)"
                    ),
                ));
            };
            let _crumb = fablex_bridge_api::breadcrumbs::CrumbGuard::enter_global(
                fablex_bridge_api::breadcrumbs::Boundary::Actuator,
                fablex_bridge_api::breadcrumbs::Mark {
                    mod_ix,
                    site: if site_id != 0 {
                        site_id
                    } else {
                        fablex_bridge_api::breadcrumbs::intern_site(func)
                    },
                    frame: fablex_bridge_api::breadcrumbs::current_frame(),
                    t_us: fablex_bridge_api::breadcrumbs::now_us(),
                    arg: 0,
                },
            );
            body(lua_ref, bridge, args)
        })?,
    )
}

fn new_table(lua: &Lua, host: &Arc<HostShared>) -> LuaResult<Table> {
    let tbl = lua.create_table()?;
    let host = Arc::clone(host);
    tbl.raw_set(
        "is_available",
        lua.create_function(move |_, ()| Ok(host.engine_bridge.query_gameplay().is_some()))?,
    )?;
    Ok(tbl)
}

fn string_list(lua: &Lua, ids: Vec<String>) -> LuaResult<Table> {
    let out = lua.create_table_with_capacity(ids.len(), 0)?;
    for (idx, id) in ids.into_iter().enumerate() {
        out.raw_set(idx + 1, id)?;
    }
    Ok(out)
}

fn build_player_table(
    lua: &Lua,
    host: &Arc<HostShared>,
    vm: &Arc<ModVmHandle>,
) -> LuaResult<Table> {
    let mod_id = vm.mod_id.as_str();
    let tbl = new_table(lua, host)?;

    const GET_HEALTH: &str = "fablex.player.get_health";
    bind(lua, &tbl, host, GET_HEALTH, |_, g, ()| {
        g.player_health().map_err(bridge_err(GET_HEALTH))
    })?;

    const SET_HEALTH: &str = "fablex.player.set_health";
    bind_mut(lua, &tbl, host, vm, SET_HEALTH, |_, g, v: Value| {
        let health = number_arg(SET_HEALTH, "health", &v)?;
        let health = validate_health(health).map_err(bridge_err(SET_HEALTH))?;
        g.set_player_health(health).map_err(bridge_err(SET_HEALTH))
    })?;

    const GET_MAX: &str = "fablex.player.get_max_health";
    bind(lua, &tbl, host, GET_MAX, |_, g, ()| {
        g.player_max_health().map_err(bridge_err(GET_MAX))
    })?;

    const SET_MAX: &str = "fablex.player.set_max_health";
    bind_mut(lua, &tbl, host, vm, SET_MAX, |_, g, v: Value| {
        let max = number_arg(SET_MAX, "max_health", &v)?;
        let max = validate_max_health(max).map_err(bridge_err(SET_MAX))?;
        g.set_player_max_health(max).map_err(bridge_err(SET_MAX))
    })?;

    const GET_DMG: &str = "fablex.player.get_damage_multiplier";
    bind(lua, &tbl, host, GET_DMG, |_, g, ()| {
        g.damage_multiplier().map_err(bridge_err(GET_DMG))
    })?;

    const SET_DMG: &str = "fablex.player.set_damage_multiplier";
    let (arb_host, owner) = (Arc::clone(host), mod_id.to_owned());
    bind_mut(lua, &tbl, host, vm, SET_DMG, move |_, g, v: Value| {
        let mult = number_arg(SET_DMG, "multiplier", &v)?;
        let mult = validate_damage_multiplier(mult).map_err(bridge_err(SET_DMG))?;
        arb_host
            .gameplay_arbiter
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_damage_multiplier(g, &owner, mult)
            .map_err(bridge_err(SET_DMG))
    })?;

    const GET_GOD: &str = "fablex.player.get_god_mode";
    bind(lua, &tbl, host, GET_GOD, |_, g, ()| {
        g.god_mode().map_err(bridge_err(GET_GOD))
    })?;

    const SET_GOD: &str = "fablex.player.set_god_mode";
    let (arb_host, owner) = (Arc::clone(host), mod_id.to_owned());
    bind_mut(lua, &tbl, host, vm, SET_GOD, move |_, g, v: Value| {
        let Value::Boolean(enabled) = v else {
            return Err(fail(
                SET_GOD,
                format!("'enabled' must be a boolean (got {})", v.type_name()),
            ));
        };
        arb_host
            .gameplay_arbiter
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_god_mode(g, &owner, enabled)
            .map_err(bridge_err(SET_GOD))
    })?;

    Ok(tbl)
}

fn build_inventory_table(
    lua: &Lua,
    host: &Arc<HostShared>,
    vm: &Arc<ModVmHandle>,
) -> LuaResult<Table> {
    let tbl = new_table(lua, host)?;

    const ADD: &str = "fablex.inventory.add_item";
    let add_host = Arc::clone(host);
    let add_mod_id = vm.mod_id.clone();
    let add_mod_ix =
        u16::try_from(vm.load_order_index).unwrap_or(fablex_bridge_api::breadcrumbs::MOD_CORE);
    bind_mut(
        lua,
        &tbl,
        host,
        vm,
        ADD,
        move |_, g, (id, count): (Value, Value)| {
            let id = id_arg(ADD, "item_id", &id)?;
            let count = count_arg(ADD, &count)?;
            if !id.starts_with("fable:")
                && !add_host
                    .engine_bridge
                    .capabilities()
                    .has(fablex_bridge_api::CAPABILITY_COSAVE_ISOLATION)
            {
                return Err(fail(
                ADD,
                format!(
                    "cannot add mod-range item '{id}' to saved inventory while capability '{}' is off",
                    fablex_bridge_api::CAPABILITY_COSAVE_ISOLATION
                ),
            ));
            }
            if add_host
                .interop
                .has_capability(fablex_bridge_api::ActuatorKind::SpawnItem.capability_name())
            {
                let outcome = crate::actuators::execute_actuator(
                    &add_host,
                    &add_mod_id,
                    add_mod_ix,
                    "SpawnItem",
                    &serde_json::json!({ "item_id": id, "count": count }),
                );
                return match outcome.status {
                    fablex_bridge_api::ActuatorStatus::Accepted => outcome
                        .result
                        .and_then(|r| r.get("total").and_then(serde_json::Value::as_u64))
                        .and_then(|n| u32::try_from(n).ok())
                        .ok_or_else(|| fail(ADD, "SpawnItem actuator returned no total")),
                    _ => Err(fail(
                        ADD,
                        outcome
                            .detail
                            .unwrap_or_else(|| "SpawnItem refused".to_owned()),
                    )),
                };
            }
            g.add_item(&id, count).map_err(bridge_err(ADD))
        },
    )?;

    const REMOVE: &str = "fablex.inventory.remove_item";
    bind_mut(
        lua,
        &tbl,
        host,
        vm,
        REMOVE,
        |_, g, (id, count): (Value, Value)| {
            let id = id_arg(REMOVE, "item_id", &id)?;
            let count = count_arg(REMOVE, &count)?;
            g.remove_item(&id, count).map_err(bridge_err(REMOVE))
        },
    )?;

    const COUNT: &str = "fablex.inventory.get_count";
    bind(lua, &tbl, host, COUNT, |_, g, id: Value| {
        let id = id_arg(COUNT, "item_id", &id)?;
        g.item_count(&id).map_err(bridge_err(COUNT))
    })?;

    const KNOWN: &str = "fablex.inventory.known_items";
    bind(lua, &tbl, host, KNOWN, |lua_ref, g, ()| {
        string_list(lua_ref, g.known_item_ids())
    })?;

    Ok(tbl)
}

fn build_stats_table(lua: &Lua, host: &Arc<HostShared>, vm: &Arc<ModVmHandle>) -> LuaResult<Table> {
    let tbl = new_table(lua, host)?;

    const GET: &str = "fablex.stats.get";
    bind(lua, &tbl, host, GET, |_, g, id: Value| {
        let id = id_arg(GET, "stat_id", &id)?;
        g.stat(&id).map_err(bridge_err(GET))
    })?;

    const SET: &str = "fablex.stats.set";
    let set_host = Arc::clone(host);
    let set_mod_id = vm.mod_id.clone();
    let set_mod_ix =
        u16::try_from(vm.load_order_index).unwrap_or(fablex_bridge_api::breadcrumbs::MOD_CORE);
    bind_mut(
        lua,
        &tbl,
        host,
        vm,
        SET,
        move |_, g, (id, value): (Value, Value)| {
            let id = id_arg(SET, "stat_id", &id)?;
            let value = number_arg(SET, "value", &value)?;
            let value = validate_stat_value(value).map_err(bridge_err(SET))?;
            if set_host
                .interop
                .has_capability(fablex_bridge_api::ActuatorKind::ModifyStat.capability_name())
            {
                let outcome = crate::actuators::execute_actuator(
                    &set_host,
                    &set_mod_id,
                    set_mod_ix,
                    "ModifyStat",
                    &serde_json::json!({ "stat_id": id, "value": value }),
                );
                return match outcome.status {
                    fablex_bridge_api::ActuatorStatus::Accepted => Ok(()),
                    _ => Err(fail(
                        SET,
                        outcome
                            .detail
                            .unwrap_or_else(|| "ModifyStat refused".to_owned()),
                    )),
                };
            }
            g.set_stat(&id, value).map_err(bridge_err(SET))
        },
    )?;

    const KNOWN: &str = "fablex.stats.known_stats";
    bind(lua, &tbl, host, KNOWN, |lua_ref, g, ()| {
        string_list(lua_ref, g.known_stat_ids())
    })?;

    Ok(tbl)
}

/// Event topic announced once per clock jump (sleep, waiting, fast travel).
pub const TIME_SKIPPED_TOPIC: &str = "world.time_skipped";

fn build_world_table(lua: &Lua, host: &Arc<HostShared>, events: &Table) -> LuaResult<Table> {
    let tbl = lua.create_table()?;
    let h = Arc::clone(host);
    tbl.raw_set(
        "is_available",
        lua.create_function(move |_, ()| {
            Ok(h.engine_bridge
                .query_gameplay()
                .is_some_and(|g| g.game_time_hours().is_ok()))
        })?,
    )?;

    const HOURS: &str = "fablex.world.game_time_hours";
    bind(lua, &tbl, host, HOURS, |_, g, ()| {
        g.game_time_hours().map_err(bridge_err(HOURS))
    })?;

    const DAY: &str = "fablex.world.game_day";
    bind(lua, &tbl, host, DAY, |_, g, ()| {
        let h = g.game_time_hours().map_err(bridge_err(DAY))?;
        Ok((h / 24.0).floor() as i64 + 1)
    })?;

    const TOD: &str = "fablex.world.time_of_day";
    bind(lua, &tbl, host, TOD, |_, g, ()| {
        let h = g.game_time_hours().map_err(bridge_err(TOD))?;
        Ok(h.rem_euclid(24.0))
    })?;

    let on: mlua::Function = events.raw_get("on")?;
    let on_skipped: mlua::Function = lua
        .load(
            r#"
local on, topic = ...
return function(fn)
  if type(fn) ~= "function" then
    error("fablex.world.on_time_skipped: expected a function (got " .. type(fn) .. ")", 2)
  end
  return on(topic, function(ev) fn(ev) end)
end
"#,
        )
        .set_name("=fablex.world")
        .call((on, TIME_SKIPPED_TOPIC))?;
    tbl.raw_set("on_time_skipped", on_skipped)?;
    Ok(tbl)
}

/// Installs `player`, `inventory`, `stats` and `world` into the `fablex` table.
pub(crate) fn install_gameplay_bindings(
    lua: &Lua,
    fablex_tbl: &Table,
    host: &Arc<HostShared>,
    vm: &Arc<ModVmHandle>,
) -> LuaResult<()> {
    fablex_tbl.raw_set("player", build_player_table(lua, host, vm)?)?;
    fablex_tbl.raw_set("inventory", build_inventory_table(lua, host, vm)?)?;
    fablex_tbl.raw_set("stats", build_stats_table(lua, host, vm)?)?;
    let events: Table = fablex_tbl.raw_get("events")?;
    fablex_tbl.raw_set("world", build_world_table(lua, host, &events)?)?;
    Ok(())
}

/// LuaLS stubs for the gameplay tables, appended to the generated `fablex_api.lua`.
pub(crate) const GAMEPLAY_LUALS_STUBS: &str = r#"
-- Cheat-ready gameplay bindings. Item and stat IDs are namespaced strings
-- ("fable:health_potion"). Until the game build is mapped, is_available() returns
-- false and every other function raises an error; the IDs listed by known_items()
-- and known_stats() are PLACEHOLDERS that may change when real IDs are mapped.

---@class FablexPlayer
local FablexPlayer = {}

---Whether gameplay functions are mapped for the running game build.
---@return boolean
function FablexPlayer.is_available() end

---The player's current health.
---@return number health
function FablexPlayer.get_health() end

---Sets current health (0 to 1e9), clamped to max health.
---@param health number
---@return number applied_health
function FablexPlayer.set_health(health) end

---The player's maximum health.
---@return number max_health
function FablexPlayer.get_max_health() end

---Sets max health (above 0, up to 1e9). Current health is lowered to fit.
---@param max_health number
function FablexPlayer.set_max_health(max_health) end

---The multiplier set with `set_damage_multiplier` (1 is normal).
---@return number multiplier
function FablexPlayer.get_damage_multiplier() end

---Scales damage the player deals (0 to 1000, 1 is normal). Each mod's multiplier
---is kept separately and they multiply together (two mods at 2 give 4); 1 removes
---this mod's share. get_damage_multiplier returns the combined value.
---@param multiplier number
function FablexPlayer.set_damage_multiplier(multiplier) end

---Whether god mode is on.
---@return boolean enabled
function FablexPlayer.get_god_mode() end

---Makes the player ignore incoming damage. God mode stays on while any mod has
---it on; false only withdraws this mod's request.
---@param enabled boolean
function FablexPlayer.set_god_mode(enabled) end

---@class FablexInventory
local FablexInventory = {}

---Whether gameplay functions are mapped for the running game build.
---@return boolean
function FablexInventory.is_available() end

---Adds items to the player's inventory (count 1 to 9999, default 1).
---@param item_id string
---@param count? integer
---@return integer new_total
function FablexInventory.add_item(item_id, count) end

---Removes up to `count` items (1 to 9999, default 1).
---@param item_id string
---@param count? integer
---@return integer removed
function FablexInventory.remove_item(item_id, count) end

---How many of an item the player carries.
---@param item_id string
---@return integer count
function FablexInventory.get_count(item_id) end

---Item IDs the running build knows, sorted.
---@return string[]
function FablexInventory.known_items() end

---@class FablexStats
local FablexStats = {}

---Whether gameplay functions are mapped for the running game build.
---@return boolean
function FablexStats.is_available() end

---Reads a player stat.
---@param stat_id string
---@return number value
function FablexStats.get(stat_id) end

---Sets a stat (-1e9 to 1e9).
---@param stat_id string
---@param value number
function FablexStats.set(stat_id, value) end

---Stat IDs the running build knows, sorted.
---@return string[]
function FablexStats.known_stats() end

---In-game clock. Hours count from midnight at the start of day 1 and only move
---forward. Until the clock is mapped for the running build, is_available() returns
---false and the other getters raise an error.
---@class FablexWorld
local FablexWorld = {}

---Whether the in-game clock is mapped for the running game build.
---@return boolean
function FablexWorld.is_available() end

---Hours since midnight on day 1 (32.5 is 08:30 on day 2).
---@return number hours
function FablexWorld.game_time_hours() end

---Current in-game day, starting at 1.
---@return integer day
function FablexWorld.game_day() end

---Hour of the current day, 0 up to (not including) 24.
---@return number hours
function FablexWorld.time_of_day() end

---@class FablexTimeSkip
---@field hours number Length of the jump in hours
---@field from_hours number Clock before the jump
---@field to_hours number Clock after the jump
---@field reason "sleep"|"wait"|"fast_travel"|"other"

---Calls `fn` on the next tick after each clock jump (sleeping, waiting, fast travel).
---Normal passing of time is not reported. Same as fablex.events.on("world.time_skipped", fn);
---returns the subscription ID for fablex.events.off.
---@param fn fun(ev: FablexTimeSkip)
---@return integer subscription_id
function FablexWorld.on_time_skipped(fn) end

---@class FablexApi
---@field player FablexPlayer
---@field inventory FablexInventory
---@field stats FablexStats
---@field world FablexWorld
fablex.player = FablexPlayer
fablex.inventory = FablexInventory
fablex.stats = FablexStats
fablex.world = FablexWorld
"#;
