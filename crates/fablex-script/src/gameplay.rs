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
use fablex_bridge_api::{
    ensure_not_in_pure_phase, BridgeError, BridgeResult, GameplayOp, ValuePipeline,
};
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

type Arbiter = std::sync::Mutex<GameplayArbiter>;

/// Never held across a bridge call: the bridge may run a game function, a mod may have
/// hooked it, and that hook may change the same setting.
fn lock(arbiter: &Arbiter) -> std::sync::MutexGuard<'_, GameplayArbiter> {
    arbiter.lock().unwrap_or_else(|e| e.into_inner())
}

impl GameplayArbiter {
    fn effective_damage(damage: &ValuePipeline) -> f64 {
        damage.resolve(1.0).clamp(0.0, MAX_DAMAGE_MULTIPLIER)
    }

    /// Records `mod_id`'s multiplier and applies the combined value to `bridge`.
    /// Nothing changes if the bridge refuses.
    pub(crate) fn set_damage_multiplier(
        arbiter: &Arbiter,
        bridge: &dyn GameplayBridge,
        mod_id: &str,
        multiplier: f64,
    ) -> BridgeResult<()> {
        let mut next = lock(arbiter).damage.clone();
        next.set_multiply(mod_id, Some(multiplier))?;
        let applied = Self::effective_damage(&next);
        bridge.set_damage_multiplier(applied)?;
        // Only this mod's share is recorded, so a change made by a hook during the call
        // is kept. Then the game's value is stale and is set once more.
        let combined = {
            let mut now = lock(arbiter);
            now.damage.set_multiply(mod_id, Some(multiplier))?;
            Self::effective_damage(&now.damage)
        };
        if combined.to_bits() != applied.to_bits() {
            bridge.set_damage_multiplier(combined)?;
        }
        Ok(())
    }

    /// Records whether `mod_id` wants god mode and applies "any mod holds it".
    pub(crate) fn set_god_mode(
        arbiter: &Arbiter,
        bridge: &dyn GameplayBridge,
        mod_id: &str,
        enabled: bool,
    ) -> BridgeResult<()> {
        let record = |holders: &mut BTreeSet<String>| {
            if enabled {
                holders.insert(mod_id.to_owned());
            } else {
                holders.remove(mod_id);
            }
            !holders.is_empty()
        };
        let mut next = lock(arbiter).god_mode.clone();
        let applied = record(&mut next);
        bridge.set_god_mode(applied)?;
        let combined = record(&mut lock(arbiter).god_mode);
        if combined != applied {
            bridge.set_god_mode(combined)?;
        }
        Ok(())
    }

    /// Drops everything `mod_id` holds and re-applies the rest to `bridge`, if any.
    pub(crate) fn release_mod(
        arbiter: &Arbiter,
        bridge: Option<&dyn GameplayBridge>,
        mod_id: &str,
    ) {
        let (damage, god_mode) = {
            let mut now = lock(arbiter);
            let had_damage = now.damage.remove_owner(mod_id);
            let had_god = now.god_mode.remove(mod_id);
            (
                had_damage.then(|| Self::effective_damage(&now.damage)),
                had_god.then(|| !now.god_mode.is_empty()),
            )
        };
        let Some(bridge) = bridge else { return };
        if let Some(damage) = damage {
            if let Err(e) = bridge.set_damage_multiplier(damage) {
                tracing::warn!(mod_id, error = %e, "could not restore damage multiplier after mod release");
            }
        }
        if let Some(god_mode) = god_mode {
            if let Err(e) = bridge.set_god_mode(god_mode) {
                tracing::warn!(mod_id, error = %e, "could not restore god mode after mod release");
            }
        }
    }
}

/// Releases `mod_id`'s standing cheat settings (called when its VM is torn down).
pub(crate) fn release_mod(host: &HostShared, mod_id: &str) {
    GameplayArbiter::release_mod(
        &host.gameplay_arbiter,
        host.engine_bridge.query_gameplay(),
        mod_id,
    );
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

/// `is_available([name])` of `fablex.<area>`: whether the build has that function, or any
/// function of the area. The lists of names (`known_items`, `known_stats`) are not game
/// functions of their own: they work whenever the area does.
fn new_table(lua: &Lua, host: &Arc<HostShared>, area: &'static str) -> LuaResult<Table> {
    let tbl = lua.create_table()?;
    let host = Arc::clone(host);
    tbl.raw_set(
        "is_available",
        lua.create_function(move |_, name: Option<String>| {
            let in_area = |op: &GameplayOp| {
                op.as_str()
                    .strip_prefix(area)
                    .is_some_and(|rest| rest.starts_with('.'))
            };
            let wanted = match name.as_deref() {
                None => None,
                Some("known_items") if area == "inventory" => None,
                Some("known_stats") if area == "stats" => None,
                Some(name) => Some(GameplayOp::from_name(&format!("{area}.{name}")).ok_or_else(
                    || {
                        let known: Vec<&str> = GameplayOp::ALL
                            .iter()
                            .filter(|op| in_area(op))
                            .filter_map(|op| op.as_str().split_once('.').map(|(_, n)| n))
                            .collect();
                        fail(
                            &format!("fablex.{area}.is_available"),
                            format!("unknown function '{name}' (expected {})", known.join(", ")),
                        )
                    },
                )?),
            };
            Ok(host.engine_bridge.query_gameplay().is_some_and(|g| {
                wanted.map_or_else(
                    || {
                        GameplayOp::ALL
                            .iter()
                            .any(|op| in_area(op) && g.supports(*op))
                    },
                    |op| g.supports(op),
                )
            }))
        })?,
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
    let tbl = new_table(lua, host, "player")?;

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
        GameplayArbiter::set_damage_multiplier(&arb_host.gameplay_arbiter, g, &owner, mult)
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
        GameplayArbiter::set_god_mode(&arb_host.gameplay_arbiter, g, &owner, enabled)
            .map_err(bridge_err(SET_GOD))
    })?;

    Ok(tbl)
}

fn build_inventory_table(
    lua: &Lua,
    host: &Arc<HostShared>,
    vm: &Arc<ModVmHandle>,
) -> LuaResult<Table> {
    let tbl = new_table(lua, host, "inventory")?;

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
    let tbl = new_table(lua, host, "stats")?;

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

---Whether the running game build has any of these functions, or the one called `name`
---(such as `"set_health"`). A build can have some and not others.
---@param name? string
---@return boolean
function FablexPlayer.is_available(name) end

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

---Whether the running game build has any of these functions, or the one called `name`
---(such as `"add_item"`). A build can have some and not others.
---@param name? string
---@return boolean
function FablexInventory.is_available(name) end

---Adds items to the player's inventory (count 1 to 9999, default 1).
---@param item_id FablexItemId
---@param count? integer
---@return integer new_total
function FablexInventory.add_item(item_id, count) end

---Removes up to `count` items (1 to 9999, default 1).
---@param item_id FablexItemId
---@param count? integer
---@return integer removed
function FablexInventory.remove_item(item_id, count) end

---How many of an item the player carries.
---@param item_id FablexItemId
---@return integer count
function FablexInventory.get_count(item_id) end

---Item IDs the running build knows, sorted.
---@return string[]
function FablexInventory.known_items() end

---@class FablexStats
local FablexStats = {}

---Whether the running game build has any of these functions, or the one called `name`
---(such as `"set"`). A build can have some and not others.
---@param name? string
---@return boolean
function FablexStats.is_available(name) end

---Reads a player stat.
---@param stat_id FablexStatId
---@return number value
function FablexStats.get(stat_id) end

---Sets a stat (-1e9 to 1e9).
---@param stat_id FablexStatId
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

---Calls `fn` after each clock jump (sleeping, waiting, fast travel). In the game, that is
---about half a second after the clock is back at its normal speed, so a night that passes as a
---quick time lapse is one call. There the reason is "other": the clock does not say why it
---jumped. Normal passing of time and loading a save are not reported. Same as fablex.events.on("world.time_skipped", fn);
---returns the subscription ID for fablex.events.off.
---@param fn fun(ev: FablexTimeSkip)
---@return integer subscription_id
function FablexWorld.on_time_skipped(fn) end

fablex.player = FablexPlayer
fablex.inventory = FablexInventory
fablex.stats = FablexStats
fablex.world = FablexWorld
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use fablex_bridge_api::InMemoryGameplayBridge;

    /// A bridge whose setters run a game function that some mod has hooked: the first call
    /// makes the hook change the same setting, as a Lua hook could.
    struct Reentrant<'a> {
        inner: InMemoryGameplayBridge,
        arbiter: &'a Arbiter,
        armed: std::sync::atomic::AtomicBool,
    }

    impl Reentrant<'_> {
        fn fire(&self) -> bool {
            self.armed.swap(false, std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl GameplayBridge for Reentrant<'_> {
        fn set_damage_multiplier(&self, multiplier: f64) -> BridgeResult<()> {
            if self.fire() {
                GameplayArbiter::set_damage_multiplier(self.arbiter, self, "hook", 3.0)?;
            }
            self.inner.set_damage_multiplier(multiplier)
        }
        fn set_god_mode(&self, enabled: bool) -> BridgeResult<()> {
            if self.fire() {
                GameplayArbiter::set_god_mode(self.arbiter, self, "hook", true)?;
            }
            self.inner.set_god_mode(enabled)
        }
        fn damage_multiplier(&self) -> BridgeResult<f64> {
            self.inner.damage_multiplier()
        }
        fn god_mode(&self) -> BridgeResult<bool> {
            self.inner.god_mode()
        }
        fn player_health(&self) -> BridgeResult<f64> {
            self.inner.player_health()
        }
        fn set_player_health(&self, health: f64) -> BridgeResult<f64> {
            self.inner.set_player_health(health)
        }
        fn player_max_health(&self) -> BridgeResult<f64> {
            self.inner.player_max_health()
        }
        fn set_player_max_health(&self, max_health: f64) -> BridgeResult<()> {
            self.inner.set_player_max_health(max_health)
        }
        fn add_item(&self, item_id: &str, count: u32) -> BridgeResult<u32> {
            self.inner.add_item(item_id, count)
        }
        fn remove_item(&self, item_id: &str, count: u32) -> BridgeResult<u32> {
            self.inner.remove_item(item_id, count)
        }
        fn item_count(&self, item_id: &str) -> BridgeResult<u32> {
            self.inner.item_count(item_id)
        }
        fn known_item_ids(&self) -> Vec<String> {
            self.inner.known_item_ids()
        }
        fn stat(&self, stat_id: &str) -> BridgeResult<f64> {
            self.inner.stat(stat_id)
        }
        fn set_stat(&self, stat_id: &str, value: f64) -> BridgeResult<()> {
            self.inner.set_stat(stat_id, value)
        }
        fn known_stat_ids(&self) -> Vec<String> {
            self.inner.known_stat_ids()
        }
    }

    #[test]
    fn a_hook_that_changes_the_same_setting_neither_deadlocks_nor_is_lost() {
        let arbiter = Arbiter::default();
        let bridge = Reentrant {
            inner: InMemoryGameplayBridge::new(),
            arbiter: &arbiter,
            armed: true.into(),
        };
        GameplayArbiter::set_damage_multiplier(&arbiter, &bridge, "caller", 2.0).unwrap();
        assert_eq!(bridge.damage_multiplier().unwrap(), 6.0);

        bridge
            .armed
            .store(true, std::sync::atomic::Ordering::SeqCst);
        GameplayArbiter::set_god_mode(&arbiter, &bridge, "caller", false).unwrap();
        assert!(bridge.god_mode().unwrap(), "the hook asked for god mode");

        GameplayArbiter::release_mod(&arbiter, Some(&bridge), "hook");
        assert_eq!(bridge.damage_multiplier().unwrap(), 2.0);
        assert!(!bridge.god_mode().unwrap());
    }
}
