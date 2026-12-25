//! Offline Lua unit test runner for mod authors (`fablex test`).
//!
//! Runs a mod's `tests/*.test.lua` suite inside the mod's sandboxed Lua 5.4 VM after the
//! mod's normal entry scripts and boot lifecycle callbacks have run. Provides a lightweight
//! test DSL (`test`, `assert_eq`, `assert_ne`, `assert_true`, `assert_false`, `assert_near`,
//! `assert_contains`, `assert_throws`) and host-control helpers (`fablex_test.tick`,
//! `fablex_test.emit`, `fablex_test.trigger_keybind`, `fablex_test.set_config`,
//! `fablex_test.save`, `fablex_test.load`, `fablex_test.logs`, `fablex_test.click`,
//! `fablex_test.edit`, `fablex_test.value`).

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use fablex_bridge_api::seams::BUILTIN_SEAMS;
use fablex_bridge_api::{HookContext, HookPoint, HookValue};
use fablex_sdk::{CoSaveStore, PairingState};
use mlua::{Function, Value};
use serde::{Deserialize, Serialize};

use crate::crash_locals;
use crate::describe::{describe_quoted, first_difference};
use crate::host::ScriptHost;
use crate::lua_windows::play_widget;
use crate::mod_config::ConfigChangeSource;
use crate::sandbox::{json_to_lua, lua_to_exact_json, lua_to_json, readable_error, QuotaState};

/// Result of running one `test(name, fn)` case inside a mod's Lua VM.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LuaTestCaseResult {
    /// Human-readable test name passed to `test(name, fn)`.
    pub name: String,
    /// Whether the test passed.
    pub passed: bool,
    /// Wall duration of this test case in milliseconds.
    pub duration_ms: f64,
    /// Failure message if `passed == false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The save that the mock game says it writes and loads.
const MOCK_SAVE_PATH: &str = "mock_save";

const LUA_TEST_PRELUDE: &str = r#"
local __show, __difference = ...
local __cases = {}
function test(name, fn)
  if type(name) ~= "string" or name == "" then
    error("test(name, fn): name must be a non-empty string", 2)
  end
  if type(fn) ~= "function" then
    error("test(name, fn): fn must be a function", 2)
  end
  __cases[#__cases + 1] = { name = name, fn = fn }
end

local function __deep_eq(a, b, depth)
  if a == b then return true end
  if type(a) ~= "table" or type(b) ~= "table" then return false end
  if depth > 32 then return false end
  for k, v in pairs(a) do
    if not __deep_eq(v, b[k], depth + 1) then return false end
  end
  for k, _ in pairs(b) do
    if a[k] == nil then return false end
  end
  return true
end

local __fmt = __show

function assert_eq(actual, expected, msg)
  if not __deep_eq(actual, expected, 0) then
    local prefix = msg and (tostring(msg) .. ": ") or ""
    local text = prefix .. "expected " .. __fmt(expected) .. ", got " .. __fmt(actual)
    local where = __difference(actual, expected)
    if where then text = text .. "\n  first difference: " .. where end
    error(text, 2)
  end
end

function assert_ne(actual, unexpected, msg)
  if __deep_eq(actual, unexpected, 0) then
    local prefix = msg and (tostring(msg) .. ": ") or ""
    error(prefix .. "expected value to differ from " .. __fmt(unexpected), 2)
  end
end

function assert_true(val, msg)
  if not val then
    local prefix = msg and (tostring(msg) .. ": ") or ""
    error(prefix .. "expected truthy value, got " .. __fmt(val), 2)
  end
end

function assert_false(val, msg)
  if val then
    local prefix = msg and (tostring(msg) .. ": ") or ""
    error(prefix .. "expected falsy value, got " .. __fmt(val), 2)
  end
end

function assert_near(actual, expected, eps, msg)
  local tol = eps or 1e-6
  if type(actual) ~= "number" or type(expected) ~= "number" or math.abs(actual - expected) > tol then
    local prefix = msg and (tostring(msg) .. ": ") or ""
    error(prefix .. "expected " .. __fmt(expected) .. " (+/- " .. tostring(tol) .. "), got " .. __fmt(actual), 2)
  end
end

function assert_contains(haystack, needle, msg)
  local prefix = msg and (tostring(msg) .. ": ") or ""
  if type(haystack) == "string" then
    if string.find(haystack, tostring(needle), 1, true) == nil then
      error(prefix .. "expected string " .. __fmt(haystack) .. " to contain " .. __fmt(needle), 2)
    end
    return
  end
  if type(haystack) == "table" then
    for _, v in pairs(haystack) do
      if __deep_eq(v, needle, 0) then return end
    end
    error(prefix .. "expected table " .. __fmt(haystack) .. " to contain " .. __fmt(needle), 2)
  end
  error(prefix .. "assert_contains expects a string or table", 2)
end

function assert_throws(fn, expected_substr, msg)
  local ok, err = pcall(fn)
  local prefix = msg and (tostring(msg) .. ": ") or ""
  if ok then
    error(prefix .. "expected function to throw an error, but it succeeded", 2)
  end
  if expected_substr ~= nil then
    local text = tostring(err)
    if string.find(text, tostring(expected_substr), 1, true) == nil then
      error(prefix .. "expected error containing " .. __fmt(expected_substr) .. ", got " .. __fmt(text), 2)
    end
  end
end

return __cases
"#;

impl ScriptHost {
    /// Saves the way the game does, without a game: the `SaveWrite` hook, `on_save` and
    /// `fablex.game.saving`, and then the co-save's bytes. For `fablex run` and `fablex test`.
    pub fn play_save(&self) -> Result<Vec<u8>, String> {
        let mut ctx = HookContext::new(HookPoint::SaveWrite);
        ctx.data.insert(
            "save_path".to_owned(),
            HookValue::String(MOCK_SAVE_PATH.to_owned()),
        );
        self.dispatch_hook(&HookPoint::SaveWrite, &mut ctx);
        let _ = self.dispatch_lifecycle_global("on_save", None);
        self.stamp_cosave_schemas();
        let _ = self.event_bus().emit(
            "fablex.game.saving",
            &serde_json::json!({ "save_path": MOCK_SAVE_PATH }),
        );
        self.cosave()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .to_bytes()
            .map_err(|e| format!("could not write the save data: {e}"))
    }

    /// Loads what [`Self::play_save`] returned, up to and including `on_load`. The game then
    /// reports the world as ready ([`Self::play_world_ready`]). Scripts are not started again:
    /// their variables keep their values, as in the game.
    pub fn play_load(&self, save: &[u8]) -> Result<(), String> {
        let mut store = CoSaveStore::from_bytes(save)
            .map_err(|e| format!("could not read the save data: {e}"))?;
        self.reset_actor_state();
        self.begin_world_load();
        {
            let mut current = self.cosave().lock().unwrap_or_else(|e| e.into_inner());
            store.set_actor_limits(current.actor_limits());
            store.set_mod_total_limit(current.mod_total_limit());
            store.set_journal_enabled(current.journal_enabled());
            *current = store;
        }
        self.set_cosave_pairing(PairingState::Paired);
        // Also runs the mods' declared migrations of older save data.
        self.set_save_disabled_mods(BTreeSet::new());
        let mut ctx = HookContext::new(HookPoint::SaveLoad);
        ctx.data.insert(
            "save_path".to_owned(),
            HookValue::String(MOCK_SAVE_PATH.to_owned()),
        );
        ctx.data
            .insert("had_cosave".to_owned(), HookValue::Bool(true));
        ctx.data.insert(
            "pairing".to_owned(),
            HookValue::String(PairingState::Paired.as_str().to_owned()),
        );
        self.dispatch_hook(&HookPoint::SaveLoad, &mut ctx);
        let _ = self.event_bus().emit(
            "fablex.game.loaded",
            &serde_json::json!({ "save_path": MOCK_SAVE_PATH, "had_cosave": true, "pairing": "paired" }),
        );
        let _ = self.dispatch_lifecycle_global("on_load", None);
        Ok(())
    }

    /// Reports the world as ready to every script: the `WorldReady` hook, then
    /// `on_world_ready`.
    pub fn play_world_ready(&self) {
        self.begin_world_ready();
        let mut ctx = HookContext::new(HookPoint::WorldReady);
        self.dispatch_hook(&HookPoint::WorldReady, &mut ctx);
        let _ = self.dispatch_lifecycle_global("on_world_ready", None);
    }

    /// Installs the `fablex test` harness into `mod_id`'s live Lua VM, evaluates `source`
    /// (typically a `tests/*.test.lua` file), and executes every registered `test(name, fn)`
    /// case matching `filter`.
    pub fn run_mod_lua_tests(
        self: &Arc<Self>,
        mod_id: &str,
        chunk_name: &str,
        source: &str,
        filter: Option<&str>,
    ) -> Result<Vec<LuaTestCaseResult>, String> {
        let vm = self
            .vm_handle(mod_id)
            .ok_or_else(|| format!("mod '{mod_id}' is not loaded or active"))?;

        // Install `fablex_test` host-control helpers.
        let helper_tbl = vm
            .lua
            .create_table()
            .map_err(|e| format!("create fablex_test table: {e}"))?;

        {
            let host_c = Arc::clone(self);
            let tick_fn = vm
                .lua
                .create_function(move |_, (frames, dt): (Option<u32>, Option<f32>)| {
                    let count = frames.unwrap_or(1).min(10_000);
                    let step = dt.unwrap_or(1.0 / 60.0);
                    for _ in 0..count {
                        let _ = host_c.run_frame(step);
                    }
                    Ok(count)
                })
                .map_err(|e| format!("create fablex_test.tick: {e}"))?;
            helper_tbl
                .raw_set("tick", tick_fn)
                .map_err(|e| format!("set fablex_test.tick: {e}"))?;
        }

        {
            let host_c = Arc::clone(self);
            let emit_fn = vm
                .lua
                .create_function(move |_, (topic, payload): (String, Option<Value>)| {
                    let json = match payload {
                        Some(v) => lua_to_exact_json(&v)?,
                        None => serde_json::Value::Null,
                    };
                    host_c
                        .event_bus()
                        .emit(&topic, &json)
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                    Ok(true)
                })
                .map_err(|e| format!("create fablex_test.emit: {e}"))?;
            helper_tbl
                .raw_set("emit", emit_fn)
                .map_err(|e| format!("set fablex_test.emit: {e}"))?;
        }

        {
            let host_c = Arc::clone(self);
            let target_mod = mod_id.to_owned();
            let kb_fn = vm
                .lua
                .create_function(move |_, id: String| Ok(host_c.trigger_keybind(&target_mod, &id)))
                .map_err(|e| format!("create fablex_test.trigger_keybind: {e}"))?;
            helper_tbl
                .raw_set("trigger_keybind", kb_fn)
                .map_err(|e| format!("set fablex_test.trigger_keybind: {e}"))?;
        }

        {
            let host_c = Arc::clone(self);
            let target_mod = mod_id.to_owned();
            let cfg_fn = vm
                .lua
                .create_function(move |lua_ref, (key, val): (String, Value)| {
                    let json = lua_to_json(&val)?;
                    let stored = host_c
                        .set_mod_config_value(&target_mod, &key, json, ConfigChangeSource::Menu)
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                    json_to_lua(lua_ref, &stored)
                })
                .map_err(|e| format!("create fablex_test.set_config: {e}"))?;
            helper_tbl
                .raw_set("set_config", cfg_fn)
                .map_err(|e| format!("set fablex_test.set_config: {e}"))?;
        }

        {
            let host_c = Arc::clone(self);
            let logs_fn = vm
                .lua
                .create_function(move |lua_ref, ()| {
                    let (entries, _) = host_c.logs_since(0);
                    let out = lua_ref.create_table()?;
                    for (idx, entry) in entries.iter().enumerate() {
                        let row = lua_ref.create_table()?;
                        row.raw_set("mod_id", entry.mod_id.as_str())?;
                        row.raw_set("level", entry.level)?;
                        row.raw_set("message", entry.message.as_str())?;
                        out.raw_set(idx + 1, row)?;
                    }
                    Ok(out)
                })
                .map_err(|e| format!("create fablex_test.logs: {e}"))?;
            helper_tbl
                .raw_set("logs", logs_fn)
                .map_err(|e| format!("set fablex_test.logs: {e}"))?;
        }

        {
            let weak = Arc::downgrade(&vm);
            let click_fn = vm
                .lua
                .create_function(move |_, (window, widget): (String, String)| {
                    let vm = weak
                        .upgrade()
                        .ok_or_else(|| mlua::Error::RuntimeError("mod VM unloaded".to_owned()))?;
                    play_widget("fablex_test.click", &vm, &window, &widget, None)
                })
                .map_err(|e| format!("create fablex_test.click: {e}"))?;
            helper_tbl
                .raw_set("click", click_fn)
                .map_err(|e| format!("set fablex_test.click: {e}"))?;

            let weak = Arc::downgrade(&vm);
            let edit_fn = vm
                .lua
                .create_function(move |_, (window, widget, value): (String, String, Value)| {
                    let vm = weak
                        .upgrade()
                        .ok_or_else(|| mlua::Error::RuntimeError("mod VM unloaded".to_owned()))?;
                    play_widget("fablex_test.edit", &vm, &window, &widget, Some(value))
                })
                .map_err(|e| format!("create fablex_test.edit: {e}"))?;
            helper_tbl
                .raw_set("edit", edit_fn)
                .map_err(|e| format!("set fablex_test.edit: {e}"))?;
        }

        {
            let host_c = Arc::clone(self);
            let value_fn = vm
                .lua
                .create_function(
                    move |_, (seam, base, fields): (String, f64, Option<mlua::Table>)| {
                        if host_c.pipelines().count_for(&seam) == 0 {
                            let game: Vec<&str> = BUILTIN_SEAMS.iter().map(|s| s.id).collect();
                            return Err(mlua::Error::RuntimeError(format!(
                                "fablex_test.value: no mod here changes '{seam}' (values the game has: {})",
                                game.join(", ")
                            )));
                        }
                        let mut ctx = HookContext::new(HookPoint::Custom(seam.clone()));
                        if let Some(fields) = fields {
                            for pair in fields.pairs::<String, Value>() {
                                let (key, value) = pair?;
                                let value = match value {
                                    Value::Boolean(b) => HookValue::Bool(b),
                                    Value::Integer(i) => HookValue::Int(i),
                                    Value::Number(n) => HookValue::Float(n),
                                    Value::String(s) => HookValue::String(s.to_str()?.to_owned()),
                                    other => {
                                        return Err(mlua::Error::RuntimeError(format!(
                                            "fablex_test.value: the field '{key}' must be true, false, a number or a string (got {})",
                                            other.type_name()
                                        )))
                                    }
                                };
                                ctx.data.insert(key, value);
                            }
                        }
                        Ok(host_c.evaluate_pipeline(&seam, base, &ctx).value)
                    },
                )
                .map_err(|e| format!("create fablex_test.value: {e}"))?;
            helper_tbl
                .raw_set("value", value_fn)
                .map_err(|e| format!("set fablex_test.value: {e}"))?;
        }

        // The last save of this test file, in the bytes a real co-save has.
        let saved: Arc<Mutex<Option<Vec<u8>>>> = Arc::default();
        {
            let host_c = Arc::clone(self);
            let saved_for_load = Arc::clone(&saved);
            let save_fn = vm
                .lua
                .create_function(move |_, ()| {
                    let bytes = host_c.play_save().map_err(mlua::Error::RuntimeError)?;
                    *saved.lock().unwrap_or_else(|e| e.into_inner()) = Some(bytes);
                    Ok(())
                })
                .map_err(|e| format!("create fablex_test.save: {e}"))?;
            helper_tbl
                .raw_set("save", save_fn)
                .map_err(|e| format!("set fablex_test.save: {e}"))?;

            let host_c = Arc::clone(self);
            let load_fn = vm
                .lua
                .create_function(move |_, ()| {
                    let bytes = saved_for_load
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone()
                        .ok_or_else(|| {
                            mlua::Error::RuntimeError(
                                "fablex_test.load(): nothing was saved yet; call fablex_test.save() first"
                                    .to_owned(),
                            )
                        })?;
                    host_c.play_load(&bytes).map_err(mlua::Error::RuntimeError)?;
                    host_c.play_world_ready();
                    Ok(())
                })
                .map_err(|e| format!("create fablex_test.load: {e}"))?;
            helper_tbl
                .raw_set("load", load_fn)
                .map_err(|e| format!("set fablex_test.load: {e}"))?;
        }

        let show = vm
            .lua
            .create_function(|_, v: Value| Ok(describe_quoted(&v)))
            .map_err(|e| format!("create test formatter: {e}"))?;
        let difference = vm
            .lua
            .create_function(|_, (a, e): (Value, Value)| Ok(first_difference(&a, &e)))
            .map_err(|e| format!("create test comparison: {e}"))?;

        vm.lua
            .globals()
            .raw_set("fablex_test", helper_tbl)
            .map_err(|e| format!("set global fablex_test: {e}"))?;

        // Install assertion & test registration globals and collect cases table.
        let cases_tbl: mlua::Table = {
            let _quota = vm.quota.enter_call();
            vm.lua
                .load(LUA_TEST_PRELUDE)
                .set_name("=fablex_test_prelude")
                .call((show, difference))
                .map_err(|e| format!("load test prelude: {e}"))?
        };

        // Load and execute the test file so it registers `test(...)` cases.
        {
            let _quota = vm.quota.enter_call();
            vm.lua
                .load(source)
                .set_name(format!("@{chunk_name}"))
                .into_function()
                .and_then(|file| crash_locals::call::<()>(&vm.lua, &file, ()))
                .map_err(|e| format!("{chunk_name}: {}", failure_text(&vm.quota, &e)))?;
        }

        let mut results = Vec::new();
        for entry in cases_tbl.sequence_values::<mlua::Table>() {
            let entry = entry.map_err(|e| format!("read test case entry: {e}"))?;
            let name: String = entry
                .raw_get("name")
                .map_err(|e| format!("read test case name: {e}"))?;
            if let Some(substr) = filter {
                if !name.contains(substr) && !chunk_name.contains(substr) {
                    continue;
                }
            }
            let func: Function = entry
                .raw_get("fn")
                .map_err(|e| format!("read test case fn: {e}"))?;
            let started = Instant::now();
            let outcome = {
                let _quota = vm.quota.enter_call();
                crash_locals::call::<()>(&vm.lua, &func, ())
            };
            let duration_ms = started.elapsed().as_secs_f64() * 1000.0;
            match outcome {
                Ok(()) => results.push(LuaTestCaseResult {
                    name,
                    passed: true,
                    duration_ms,
                    error: None,
                }),
                Err(err) => results.push(LuaTestCaseResult {
                    name,
                    passed: false,
                    duration_ms,
                    error: Some(failure_text(&vm.quota, &err)),
                }),
            }
        }
        Ok(results)
    }
}

/// The message of `error`, its local variables and its traceback.
fn failure_text(quota: &QuotaState, error: &mlua::Error) -> String {
    let text = error.to_string();
    let locals = quota.locals_block(&text);
    let text = match text.split_once("\nstack traceback:") {
        Some((message, trace)) => format!("{message}\n{locals}stack traceback:{trace}"),
        None => text,
    };
    readable_error(quota, &text)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use fablex_bridge_api::MockEngineBridge;
    use fablex_scene::{CallbackMultiplexer, ModManifest, ResolvedMod};
    use fablex_sdk::CoSaveStore;
    use serde_json::json;

    use crate::{ScriptHost, ScriptHostOptions};

    #[test]
    fn lua_test_runner_executes_cases_ticks_events_and_keybinds() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_dir = tmp.path().join("demo_mod");
        std::fs::create_dir_all(mod_dir.join("scripts")).unwrap();
        let manifest_val = json!({
            "schema_version": 1,
            "mod_id": "demo_mod",
            "name": "Demo Mod",
            "version": "1.0.0",
            "tiers": { "scripts": ["scripts/main.lua"] },
            "keybinds": [
                { "id": "toggle_boost", "label": "Toggle Boost", "default_key": "F8" }
            ]
        });
        std::fs::write(
            mod_dir.join("manifest.json"),
            serde_json::to_string_pretty(&manifest_val).unwrap(),
        )
        .unwrap();
        std::fs::write(mod_dir.join("config.defaults.toml"), "bonus = 10\n").unwrap();
        std::fs::write(
            mod_dir.join("scripts/main.lua"),
            r#"
ticks = 0
boost_count = 0
fablex.input.on_keybind("toggle_boost", function(id)
  boost_count = boost_count + 1
  fablex.log.info("boost:" .. id)
end)
function on_tick()
  ticks = ticks + 1
end
function compute_score(base)
  return base + fablex.config.get("bonus", 0)
end
"#,
        )
        .unwrap();

        let manifest = ModManifest::from_file(&mod_dir.join("manifest.json"), None).unwrap();
        let host = Arc::new(ScriptHost::new(ScriptHostOptions {
            engine_bridge: Arc::new(MockEngineBridge::new()),
            multiplexer: Arc::new(CallbackMultiplexer::new()),
            cosave: Arc::new(Mutex::new(CoSaveStore::new())),
            config_override_dir: None,
        }));
        host.load_resolved_mods(
            &[ResolvedMod {
                mod_id: "demo_mod".to_owned(),
                manifest,
                priority: 0,
                mod_dir: Some(mod_dir),
                real_path: None,
                source_mod_name: None,
            }],
            None,
        );

        let test_src = r#"
test("compute_score uses config", function()
  assert_eq(compute_score(5), 15)
  fablex_test.set_config("bonus", 25)
  assert_eq(compute_score(5), 30)
end)

test("tick and keybind helpers work", function()
  assert_eq(fablex.input.keybind_label("toggle_boost"), "F8")
  fablex_test.tick(3)
  assert_eq(ticks, 3)
  local fired = fablex_test.trigger_keybind("toggle_boost")
  assert_eq(fired, 1)
  assert_eq(boost_count, 1)
  local logs = fablex_test.logs()
  assert_true(#logs >= 1)
  assert_contains(logs[#logs].message, "boost:toggle_boost")
end)

test("save and load", function()
  assert_throws(fablex_test.load, "call fablex_test.save() first")
  local events = {}
  function on_save() fablex.cosave.set("spots", { [42] = true, ["42"] = false }) end
  function on_load() events[#events + 1] = "load" end
  function on_world_ready() events[#events + 1] = "ready" end
  fablex_test.save()
  fablex.cosave.delete("spots")
  fablex_test.load()
  assert_eq(fablex.cosave.get("spots"), { [42] = true, ["42"] = false })
  assert_eq(events, { "load", "ready" })
end)

test("tables are compared by content", function()
  local ok, why = pcall(assert_eq, { hp = 5, pos = { y = 2 } }, { hp = 5, pos = { y = 3 } })
  assert_false(ok)
  assert_contains(why, "expected { hp = 5, pos = { y = 3 } }, got { hp = 5, pos = { y = 2 } }")
  assert_contains(why, "first difference: pos.y: expected 3, got 2")
end)

test("failing assertion reports error", function()
  assert_eq(1, 2, "math check")
end)
"#;

        let res = host
            .run_mod_lua_tests("demo_mod", "tests/demo.test.lua", test_src, None)
            .unwrap();
        assert_eq!(res.len(), 5);
        assert!(res[0].passed, "{:?}", res[0]);
        for case in &res[1..4] {
            assert!(case.passed, "{case:?}");
        }
        assert!(!res[4].passed);
        assert!(
            res[4]
                .error
                .as_deref()
                .is_some_and(|e| e.contains("math check") && e.contains("expected 2, got 1")),
            "{:?}",
            res[4]
        );
    }

    #[test]
    fn tests_can_use_windows_and_ask_for_values() {
        let host = Arc::new(ScriptHost::with_mock_bridge());
        host.load_inline_mod(
            "demo_mod",
            "scripts/init.lua",
            r#"
clicks, seen = 0, nil
win = fablex.ui.create_window{ id = "menu" }
win:set_widgets{
  { type = "collapsing_header", label = "More", widgets = {
    { type = "button", label = "Go", on_click = function() clicks = clicks + 1 end } } },
  { type = "button", label = "Off", disabled = true },
  { type = "button", label = "Broken", on_click = function() error("boom") end },
  { type = "label", id = "text", text = "hi" },
  { type = "slider", id = "s", label = "S", min = 1, max = 5, on_change = function(v) seen = v end },
  { type = "combo", id = "c", label = "C", items = { "a", "b" },
    on_change = function(i, item) seen = i .. item end },
}
fablex.pipeline("combat.damage"):multiply(function(hit) if hit.defender_is_player then return 0.5 end end)
"#,
            None,
            None,
        )
        .unwrap();
        let res = host
            .run_mod_lua_tests(
                "demo_mod",
                "tests/window.test.lua",
                r#"
test("click", function()
  fablex_test.click("menu", "Go")
  assert_eq(clicks, 1)
  assert_throws(function() fablex_test.click("menu", "Broken") end, "boom")
  assert_throws(function() fablex_test.click("menu", "Off") end, "disabled")
  assert_throws(function() fablex_test.click("menu", "Nope") end, "no widget")
  assert_throws(function() fablex_test.click("other", "Go") end, "no window 'other'")
  assert_throws(function() fablex_test.click("menu", "text") end, "can't be clicked")
end)
test("edit", function()
  fablex_test.edit("menu", "s", 99)
  assert_eq(seen, 5.0)
  assert_eq(win:get("s"), 5.0)
  fablex_test.edit("menu", "C", 2)
  assert_eq(seen, "2b")
  assert_throws(function() fablex_test.edit("menu", "text", "x") end, "can't edit a label")
end)
test("value", function()
  assert_near(fablex_test.value("combat.damage", 20, { defender_is_player = true }), 10)
  assert_near(fablex_test.value("combat.damage", 20), 20)
  assert_throws(function() fablex_test.value("combat.damge", 20) end, "economy.price")
end)
"#,
                None,
            )
            .unwrap();
        assert_eq!(res.len(), 3);
        for case in &res {
            assert!(case.passed, "{case:?}");
        }
    }
}
