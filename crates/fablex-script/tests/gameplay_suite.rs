//! Tests for the cheat-ready `fablex.player`, `fablex.inventory` and `fablex.stats`
//! Lua bindings: happy paths, argument validation, the "not mapped yet" error path,
//! partially mapped bridges, cross-mod shared state, and LuaLS stub coverage.

use std::sync::Arc;

use fablex_bridge_api::{
    BridgeError, BridgeResult, BytePattern, CallbackFn, CallbackHandle, EngineBridge,
    FableRpgBridge, GameBuildInfo, GameplayBridge, HookPoint, InMemoryGameplayBridge,
    MockEngineBridge, OverrideHandle, OverrideSource, VPath,
};
use fablex_scene::ErrorCode;
use fablex_script::{generate_luals_stubs, ScriptHost, ScriptHostOptions};
use serde_json::{json, Value as JsonValue};

fn host_with(bridge: Arc<dyn EngineBridge>) -> ScriptHost {
    ScriptHost::new(ScriptHostOptions {
        engine_bridge: bridge,
        ..Default::default()
    })
}

fn gameplay_host() -> (Arc<MockEngineBridge>, ScriptHost) {
    let bridge = Arc::new(MockEngineBridge::new().with_mock_gameplay());
    let host = host_with(Arc::clone(&bridge) as Arc<dyn EngineBridge>);
    host.load_inline_mod("cheats", "scripts/main.lua", "", None, None)
        .unwrap();
    (bridge, host)
}

fn eval(host: &ScriptHost, source: &str) -> JsonValue {
    host.exec_in_mod("cheats", "test.lua", source)
        .unwrap_or_else(|d| panic!("lua failed: {} / {}", d.what, d.why))
}

/// Runs `call` under `pcall` and returns the error message it raised.
fn lua_error(host: &ScriptHost, call: &str) -> String {
    let out = eval(
        host,
        &format!(
            "local ok, err = pcall(function() return {call} end)\n\
             assert(not ok, 'expected an error from: ' .. {call:?})\n\
             return tostring(err)"
        ),
    );
    out.as_str().expect("error string").to_owned()
}

#[test]
fn example_cheat_script_runs_end_to_end() {
    let (bridge, host) = gameplay_host();
    host.load_inline_mod(
        "starter_cheats",
        "scripts/main.lua",
        r#"
            if not fablex.player.is_available() then
                fablex.log.warn("cheats are not available on this game build yet")
                return
            end
            fablex.player.set_max_health(500)
            fablex.player.set_health(fablex.player.get_max_health())
            fablex.player.set_damage_multiplier(3)
            fablex.player.set_god_mode(true)
            fablex.inventory.add_item("fable:gold", 5000)
            fablex.inventory.add_item("fable:health_potion")
            fablex.stats.set("fable:strength", 10)
        "#,
        None,
        None,
    )
    .unwrap();

    let g = bridge.mock_gameplay().unwrap();
    assert_eq!(g.player_max_health().unwrap(), 500.0);
    assert_eq!(g.player_health().unwrap(), 500.0);
    assert_eq!(g.damage_multiplier().unwrap(), 3.0);
    assert!(g.god_mode().unwrap());
    assert_eq!(g.item_count("fable:gold").unwrap(), 5000);
    assert_eq!(g.item_count("fable:health_potion").unwrap(), 1);
    assert_eq!(g.stat("fable:strength").unwrap(), 10.0);
    assert!(host.logs().is_empty());
}

#[test]
fn player_bindings_round_trip_and_return_applied_values() {
    let (_bridge, host) = gameplay_host();
    let out = eval(
        &host,
        r#"
            local p = fablex.player
            local r = { available = p.is_available() }
            r.start = { p.get_health(), p.get_max_health(), p.get_damage_multiplier(), p.get_god_mode() }
            r.applied_low = p.set_health(25.5)
            r.applied_clamped = p.set_health(9999)
            p.set_max_health(40)
            r.after_lower_max = p.get_health()
            r.set_max_returns_nothing = select('#', p.set_max_health(40)) == 0
            p.set_damage_multiplier(0)
            r.zero_mult = p.get_damage_multiplier()
            p.set_damage_multiplier(2.5)
            r.mult = p.get_damage_multiplier()
            p.set_god_mode(true)
            r.god = p.get_god_mode()
            p.set_god_mode(false)
            r.god_off = p.get_god_mode()
            r.zero_health = p.set_health(0)
            return r
        "#,
    );
    assert_eq!(
        out,
        json!({
            "available": true,
            "start": [100.0, 100.0, 1.0, false],
            "applied_low": 25.5,
            "applied_clamped": 100.0,
            "after_lower_max": 40.0,
            "set_max_returns_nothing": true,
            "zero_mult": 0.0,
            "mult": 2.5,
            "god": true,
            "god_off": false,
            "zero_health": 0.0,
        })
    );
}

#[test]
fn inventory_bindings_add_remove_count_and_list() {
    let (bridge, host) = gameplay_host();
    let out = eval(
        &host,
        r#"
            local inv = fablex.inventory
            local r = { available = inv.is_available() }
            r.empty = inv.get_count("fable:gold")
            r.default_count = inv.add_item("fable:gold")
            r.total = inv.add_item("fable:gold", 99)
            r.float_whole = inv.add_item("fable:gold", 2.0)
            r.max_call = inv.add_item("fable:lockpick", 9999)
            r.removed_default = inv.remove_item("fable:gold")
            r.removed_partial = inv.remove_item("fable:lockpick", 5)
            r.removed_none = inv.remove_item("fable:iron_sword", 3)
            r.gold = inv.get_count("fable:gold")
            r.lockpicks = inv.get_count("fable:lockpick")
            r.known = inv.known_items()
            return r
        "#,
    );
    assert_eq!(out["available"], json!(true));
    assert_eq!(out["empty"], json!(0));
    assert_eq!(out["default_count"], json!(1));
    assert_eq!(out["total"], json!(100));
    assert_eq!(out["float_whole"], json!(102));
    assert_eq!(out["max_call"], json!(9999));
    assert_eq!(out["removed_default"], json!(1));
    assert_eq!(out["removed_partial"], json!(5));
    assert_eq!(out["removed_none"], json!(0));
    assert_eq!(out["gold"], json!(101));
    assert_eq!(out["lockpicks"], json!(9994));

    let known: Vec<String> = serde_json::from_value(out["known"].clone()).unwrap();
    assert_eq!(known, bridge.mock_gameplay().unwrap().known_item_ids());
    assert!(known.contains(&"fable:health_potion".to_owned()));
    assert!(known.windows(2).all(|w| w[0] < w[1]), "sorted: {known:?}");
}

#[test]
fn stats_bindings_get_set_and_list() {
    let (bridge, host) = gameplay_host();
    let out = eval(
        &host,
        r#"
            local s = fablex.stats
            local r = { available = s.is_available(), default = s.get("fable:strength") }
            s.set("fable:strength", 50)
            s.set("fable:renown", -12.5)
            r.strength = s.get("fable:strength")
            r.renown = s.get("fable:renown")
            r.untouched = s.get("fable:skill")
            r.known = s.known_stats()
            return r
        "#,
    );
    assert_eq!(out["available"], json!(true));
    assert_eq!(out["default"], json!(0.0));
    assert_eq!(out["strength"], json!(50.0));
    assert_eq!(out["renown"], json!(-12.5));
    assert_eq!(out["untouched"], json!(0.0));
    let known: Vec<String> = serde_json::from_value(out["known"].clone()).unwrap();
    assert_eq!(known, bridge.mock_gameplay().unwrap().known_stat_ids());
}

#[test]
fn invalid_arguments_raise_clear_lua_errors_and_change_nothing() {
    let (bridge, host) = gameplay_host();
    let nan = "0/0";
    let inf = "math.huge";

    // (call, fragments the message must contain)
    let cases: Vec<(String, Vec<&str>)> = vec![
        (
            "fablex.player.set_health(-1)".into(),
            vec!["fablex.player.set_health", "'health'", "between 0 and"],
        ),
        (
            format!("fablex.player.set_health({nan})"),
            vec!["'health'", "finite"],
        ),
        (
            format!("fablex.player.set_health({inf})"),
            vec!["'health'", "finite"],
        ),
        (
            "fablex.player.set_health(2e9)".into(),
            vec!["'health'", "between 0 and 1000000000"],
        ),
        (
            "fablex.player.set_health('100')".into(),
            vec!["'health' must be a number (got string)"],
        ),
        (
            "fablex.player.set_health()".into(),
            vec!["'health' must be a number (got nil)"],
        ),
        (
            "fablex.player.set_max_health(0)".into(),
            vec![
                "fablex.player.set_max_health",
                "'max_health'",
                "greater than 0",
            ],
        ),
        (
            "fablex.player.set_max_health(-5)".into(),
            vec!["'max_health'", "between"],
        ),
        (
            format!("fablex.player.set_max_health(-{inf})"),
            vec!["'max_health'", "finite"],
        ),
        (
            "fablex.player.set_damage_multiplier(-0.5)".into(),
            vec![
                "fablex.player.set_damage_multiplier",
                "'multiplier'",
                "between 0 and 1000",
            ],
        ),
        (
            "fablex.player.set_damage_multiplier(1000.5)".into(),
            vec!["'multiplier'", "between 0 and 1000"],
        ),
        (
            format!("fablex.player.set_damage_multiplier({nan})"),
            vec!["'multiplier'", "finite"],
        ),
        (
            "fablex.player.set_damage_multiplier({})".into(),
            vec!["'multiplier' must be a number (got table)"],
        ),
        (
            "fablex.player.set_god_mode(1)".into(),
            vec![
                "fablex.player.set_god_mode",
                "'enabled' must be a boolean (got integer)",
            ],
        ),
        (
            "fablex.player.set_god_mode()".into(),
            vec!["'enabled' must be a boolean (got nil)"],
        ),
        (
            "fablex.inventory.add_item('fable:gold', 0)".into(),
            vec![
                "fablex.inventory.add_item",
                "'count'",
                "between 1 and 9999",
                "got 0",
            ],
        ),
        (
            "fablex.inventory.add_item('fable:gold', -3)".into(),
            vec!["'count'", "between 1 and 9999", "got -3"],
        ),
        (
            "fablex.inventory.add_item('fable:gold', 10000)".into(),
            vec!["'count'", "between 1 and 9999", "got 10000"],
        ),
        (
            "fablex.inventory.add_item('fable:gold', 5000000000)".into(),
            vec!["'count'", "between 1 and 9999"],
        ),
        (
            "fablex.inventory.add_item('fable:gold', 1.5)".into(),
            vec!["'count' must be a whole number (got 1.5)"],
        ),
        (
            format!("fablex.inventory.add_item('fable:gold', {nan})"),
            vec!["'count' must be a whole number"],
        ),
        (
            format!("fablex.inventory.add_item('fable:gold', {inf})"),
            vec!["'count' must be a whole number"],
        ),
        (
            "fablex.inventory.add_item('fable:gold', '5')".into(),
            vec!["'count' must be a number (got string)"],
        ),
        (
            "fablex.inventory.add_item(42, 1)".into(),
            vec!["'item_id' must be a string ID", "got integer"],
        ),
        (
            "fablex.inventory.add_item()".into(),
            vec!["'item_id' must be a string ID", "got nil"],
        ),
        (
            "fablex.inventory.add_item('gold', 1)".into(),
            vec![
                "'item_id'",
                "'gold' is not a valid ID",
                "<namespace>:<name>",
            ],
        ),
        (
            "fablex.inventory.add_item('Fable:Gold', 1)".into(),
            vec!["'item_id'", "not a valid ID"],
        ),
        (
            "fablex.inventory.add_item('', 1)".into(),
            vec!["'item_id'", "not a valid ID"],
        ),
        (
            "fablex.inventory.add_item('fable:no_such_item', 1)".into(),
            vec![
                "fablex.inventory.add_item",
                "unknown item ID 'fable:no_such_item'",
            ],
        ),
        (
            "fablex.inventory.remove_item('fable:gold', 0)".into(),
            vec!["fablex.inventory.remove_item", "'count'"],
        ),
        (
            "fablex.inventory.remove_item('fable:no_such_item')".into(),
            vec!["unknown item ID"],
        ),
        (
            "fablex.inventory.get_count('fable:strength')".into(),
            vec![
                "fablex.inventory.get_count",
                "unknown item ID 'fable:strength'",
            ],
        ),
        (
            "fablex.inventory.get_count(nil)".into(),
            vec!["'item_id' must be a string ID"],
        ),
        (
            "fablex.stats.get('fable:gold')".into(),
            vec!["fablex.stats.get", "unknown stat ID 'fable:gold'"],
        ),
        (
            "fablex.stats.get('strength')".into(),
            vec!["'stat_id'", "not a valid ID"],
        ),
        (
            "fablex.stats.set('fable:strength')".into(),
            vec!["fablex.stats.set", "'value' must be a number (got nil)"],
        ),
        (
            format!("fablex.stats.set('fable:strength', {nan})"),
            vec!["'value'", "finite"],
        ),
        (
            "fablex.stats.set('fable:strength', 1e10)".into(),
            vec!["'value'", "between -1000000000 and 1000000000"],
        ),
        (
            "fablex.stats.set('fable:no_such_stat', 1)".into(),
            vec!["unknown stat ID 'fable:no_such_stat'"],
        ),
    ];
    for (call, fragments) in &cases {
        let msg = lua_error(&host, call);
        for fragment in fragments {
            assert!(
                msg.contains(fragment),
                "`{call}` error should contain `{fragment}`, got: {msg}"
            );
        }
    }

    // Nothing was mutated by any rejected call, and the mod survived (errors were caught).
    let g = bridge.mock_gameplay().unwrap();
    assert_eq!(g.player_health().unwrap(), 100.0);
    assert_eq!(g.player_max_health().unwrap(), 100.0);
    assert_eq!(g.damage_multiplier().unwrap(), 1.0);
    assert!(!g.god_mode().unwrap());
    assert!(g.items_by_raw_id().is_empty());
    assert_eq!(g.stat("fable:strength").unwrap(), 0.0);
    assert!(!host.is_quarantined("cheats"));
}

#[test]
fn unmapped_build_reports_unavailable_with_tables_still_present() {
    // The default mock host has every RPG domain but no gameplay bridge: exactly the
    // state of a real build before its gameplay functions are mapped.
    let host = ScriptHost::with_mock_bridge();
    host.load_inline_mod("cheats", "scripts/main.lua", "", None, None)
        .unwrap();

    let out = eval(
        &host,
        r#"
            return {
                player = fablex.player.is_available(),
                inventory = fablex.inventory.is_available(),
                stats = fablex.stats.is_available(),
                has_fn = type(fablex.inventory.add_item) == "function",
            }
        "#,
    );
    assert_eq!(
        out,
        json!({"player": false, "inventory": false, "stats": false, "has_fn": true})
    );

    for (call, func, table) in [
        (
            "fablex.player.get_health()",
            "fablex.player.get_health",
            "fablex.player",
        ),
        (
            "fablex.player.set_health(50)",
            "fablex.player.set_health",
            "fablex.player",
        ),
        (
            "fablex.player.set_god_mode(true)",
            "fablex.player.set_god_mode",
            "fablex.player",
        ),
        (
            "fablex.inventory.add_item('fable:gold', 1)",
            "fablex.inventory.add_item",
            "fablex.inventory",
        ),
        (
            "fablex.inventory.known_items()",
            "fablex.inventory.known_items",
            "fablex.inventory",
        ),
        (
            "fablex.stats.get('fable:strength')",
            "fablex.stats.get",
            "fablex.stats",
        ),
        (
            "fablex.stats.known_stats()",
            "fablex.stats.known_stats",
            "fablex.stats",
        ),
        // Unavailability is reported before argument checking.
        (
            "fablex.player.set_health('bad')",
            "fablex.player.set_health",
            "fablex.player",
        ),
    ] {
        let msg = lua_error(&host, call);
        assert!(
            msg.contains(&format!("{func}: unavailable"))
                && msg.contains("not mapped for this game build yet")
                && msg.contains(&format!("{table}.is_available()")),
            "`{call}` gave: {msg}"
        );
    }
    assert!(!host.is_quarantined("cheats"));

    // Uncaught, the error is an ordinary script fault: only that mod is quarantined
    // and the diagnostic carries the message.
    let diag = host
        .load_inline_mod(
            "careless",
            "scripts/main.lua",
            "fablex.inventory.add_item('fable:gold', 100)",
            None,
            None,
        )
        .unwrap_err();
    assert_eq!(diag.code, ErrorCode::FxE401);
    assert!(
        format!("{} {}", diag.what, diag.why).contains("fablex.inventory.add_item: unavailable"),
        "what='{}' why='{}'",
        diag.what,
        diag.why
    );
    assert!(host.is_quarantined("careless"));
    assert!(!host.is_quarantined("cheats"));
}

#[test]
fn gameplay_state_is_shared_between_mods_like_the_game_world() {
    let (bridge, host) = gameplay_host();
    host.load_inline_mod(
        "other_mod",
        "scripts/main.lua",
        "fablex.inventory.add_item('fable:gold', 7)",
        None,
        None,
    )
    .unwrap();
    assert_eq!(
        eval(&host, "return fablex.inventory.get_count('fable:gold')"),
        json!(7)
    );
    assert_eq!(
        bridge
            .mock_gameplay()
            .unwrap()
            .item_count("fable:gold")
            .unwrap(),
        7
    );
}

/// Engine bridge whose gameplay surface is only partly mapped: player calls work,
/// inventory and stats report `GameplayUnavailable`.
struct PartlyMappedBridge {
    inner: MockEngineBridge,
    gameplay: PlayerOnlyGameplay,
}

struct PlayerOnlyGameplay(InMemoryGameplayBridge);

fn unmapped<T>(feature: &'static str) -> BridgeResult<T> {
    Err(BridgeError::GameplayUnavailable {
        feature,
        reason: "not mapped on this build".to_owned(),
    })
}

impl GameplayBridge for PlayerOnlyGameplay {
    fn player_health(&self) -> BridgeResult<f64> {
        self.0.player_health()
    }
    fn set_player_health(&self, health: f64) -> BridgeResult<f64> {
        self.0.set_player_health(health)
    }
    fn player_max_health(&self) -> BridgeResult<f64> {
        self.0.player_max_health()
    }
    fn set_player_max_health(&self, max_health: f64) -> BridgeResult<()> {
        self.0.set_player_max_health(max_health)
    }
    fn damage_multiplier(&self) -> BridgeResult<f64> {
        self.0.damage_multiplier()
    }
    fn set_damage_multiplier(&self, multiplier: f64) -> BridgeResult<()> {
        self.0.set_damage_multiplier(multiplier)
    }
    fn god_mode(&self) -> BridgeResult<bool> {
        unmapped("player.god_mode")
    }
    fn set_god_mode(&self, _enabled: bool) -> BridgeResult<()> {
        unmapped("player.god_mode")
    }
    fn add_item(&self, _item_id: &str, _count: u32) -> BridgeResult<u32> {
        unmapped("inventory")
    }
    fn remove_item(&self, _item_id: &str, _count: u32) -> BridgeResult<u32> {
        unmapped("inventory")
    }
    fn item_count(&self, _item_id: &str) -> BridgeResult<u32> {
        unmapped("inventory")
    }
    fn known_item_ids(&self) -> Vec<String> {
        Vec::new()
    }
    fn stat(&self, _stat_id: &str) -> BridgeResult<f64> {
        unmapped("stats")
    }
    fn set_stat(&self, _stat_id: &str, _value: f64) -> BridgeResult<()> {
        unmapped("stats")
    }
    fn known_stat_ids(&self) -> Vec<String> {
        Vec::new()
    }
}

impl EngineBridge for PartlyMappedBridge {
    fn build_info(&self) -> GameBuildInfo {
        self.inner.build_info()
    }
    fn mount_virtual_override(
        &self,
        vpath: &VPath,
        source: OverrideSource,
    ) -> BridgeResult<OverrideHandle> {
        self.inner.mount_virtual_override(vpath, source)
    }
    fn unmount_virtual_override(&self, handle: OverrideHandle) -> BridgeResult<()> {
        self.inner.unmount_virtual_override(handle)
    }
    fn resolve_signature(&self, pattern: &BytePattern) -> BridgeResult<usize> {
        self.inner.resolve_signature(pattern)
    }
    fn register_callback(
        &self,
        hook_point: HookPoint,
        priority: i32,
        cb: CallbackFn,
    ) -> BridgeResult<CallbackHandle> {
        self.inner.register_callback(hook_point, priority, cb)
    }
    fn unregister_callback(&self, handle: CallbackHandle) -> BridgeResult<()> {
        self.inner.unregister_callback(handle)
    }
    fn query_rpg_domain(&self) -> Option<&dyn FableRpgBridge> {
        self.inner.query_rpg_domain()
    }
    fn query_gameplay(&self) -> Option<&dyn GameplayBridge> {
        Some(&self.gameplay)
    }
}

#[test]
fn partly_mapped_bridge_surfaces_per_function_unavailable_errors() {
    let host = host_with(Arc::new(PartlyMappedBridge {
        inner: MockEngineBridge::new(),
        gameplay: PlayerOnlyGameplay(InMemoryGameplayBridge::new()),
    }));
    host.load_inline_mod("cheats", "scripts/main.lua", "", None, None)
        .unwrap();

    assert_eq!(
        eval(&host, "return fablex.player.set_health(10)"),
        json!(10.0)
    );
    assert_eq!(
        eval(&host, "return #fablex.inventory.known_items()"),
        json!(0)
    );
    for (call, expect) in [
        (
            "fablex.player.set_god_mode(true)",
            "fablex.player.set_god_mode: gameplay feature 'player.god_mode' is unavailable: not mapped on this build",
        ),
        (
            "fablex.inventory.add_item('fable:gold', 1)",
            "fablex.inventory.add_item: gameplay feature 'inventory' is unavailable",
        ),
        (
            "fablex.stats.get('fable:strength')",
            "fablex.stats.get: gameplay feature 'stats' is unavailable",
        ),
    ] {
        let msg = lua_error(&host, call);
        assert!(msg.contains(expect), "`{call}` gave: {msg}");
    }
    // Arguments are still validated before a partly mapped bridge is reached.
    let msg = lua_error(&host, "fablex.inventory.add_item('fable:gold', 0)");
    assert!(msg.contains("'count'"), "{msg}");
}

#[test]
fn gameplay_tables_survive_reload_and_are_plain_tables() {
    let (bridge, host) = gameplay_host();
    host.load_inline_mod(
        "reloader",
        "scripts/main.lua",
        "fablex.inventory.add_item('fable:lockpick', 2)",
        None,
        None,
    )
    .unwrap();
    host.reload_mod("reloader").unwrap();
    // Each (re)load ran the script once against the shared game state.
    assert_eq!(
        bridge
            .mock_gameplay()
            .unwrap()
            .item_count("fable:lockpick")
            .unwrap(),
        4
    );
    assert_eq!(
        eval(
            &host,
            "return { type(fablex.player), type(fablex.inventory), type(fablex.stats) }"
        ),
        json!(["table", "table", "table"])
    );
}

#[test]
fn luals_stubs_declare_every_gameplay_function_that_exists_at_runtime() {
    let (_bridge, host) = gameplay_host();
    let stubs = generate_luals_stubs();
    for (table, class) in [
        ("player", "FablexPlayer"),
        ("inventory", "FablexInventory"),
        ("stats", "FablexStats"),
    ] {
        assert!(stubs.contains(&format!("---@class {class}\n")));
        assert!(stubs.contains(&format!("---@field {table} {class}\n")));
        assert!(stubs.contains(&format!("fablex.{table} = {class}\n")));

        let names = eval(
            &host,
            &format!(
                "local n = {{}}\n\
                 for k, v in pairs(fablex.{table}) do\n\
                   assert(type(v) == 'function', k)\n\
                   n[#n + 1] = k\n\
                 end\n\
                 table.sort(n)\n\
                 return n"
            ),
        );
        let names: Vec<String> = serde_json::from_value(names).unwrap();
        assert!(names.contains(&"is_available".to_owned()));
        for name in &names {
            assert!(
                stubs.contains(&format!("function {class}.{name}(")),
                "stub missing for fablex.{table}.{name}"
            );
        }
        let declared = stubs.matches(&format!("function {class}.")).count();
        assert_eq!(declared, names.len(), "stale stub in {class}");
    }
    assert!(stubs.contains("PLACEHOLDERS"));
}

#[test]
fn damage_multipliers_from_two_mods_stack_and_unload_restores() {
    let (bridge, host) = gameplay_host();
    host.load_inline_mod(
        "double_a",
        "scripts/main.lua",
        "fablex.player.set_damage_multiplier(2)",
        None,
        None,
    )
    .unwrap();
    host.load_inline_mod(
        "triple_b",
        "scripts/main.lua",
        "fablex.player.set_damage_multiplier(3)",
        None,
        None,
    )
    .unwrap();
    let g = bridge.mock_gameplay().unwrap();
    assert_eq!(g.damage_multiplier().unwrap(), 6.0);
    assert_eq!(
        eval(&host, "return fablex.player.get_damage_multiplier()"),
        json!(6.0)
    );

    // Setting 1 withdraws only this mod's share.
    eval(&host, "fablex.player.set_damage_multiplier(5)");
    assert_eq!(g.damage_multiplier().unwrap(), 30.0);
    eval(&host, "fablex.player.set_damage_multiplier(1)");
    assert_eq!(g.damage_multiplier().unwrap(), 6.0);

    host.unload_mod("triple_b");
    assert_eq!(g.damage_multiplier().unwrap(), 2.0);
    host.unload_mod("double_a");
    assert_eq!(g.damage_multiplier().unwrap(), 1.0);
}

#[test]
fn combined_damage_multiplier_is_capped() {
    let (bridge, host) = gameplay_host();
    for m in ["big_a", "big_b"] {
        host.load_inline_mod(
            m,
            "scripts/main.lua",
            "fablex.player.set_damage_multiplier(1000)",
            None,
            None,
        )
        .unwrap();
    }
    let g = bridge.mock_gameplay().unwrap();
    assert_eq!(g.damage_multiplier().unwrap(), 1000.0);
}

#[test]
fn god_mode_stays_on_while_any_mod_holds_it() {
    let (bridge, host) = gameplay_host();
    host.load_inline_mod(
        "god_a",
        "scripts/main.lua",
        "fablex.player.set_god_mode(true)",
        None,
        None,
    )
    .unwrap();
    let g = bridge.mock_gameplay().unwrap();
    // Another mod turning it off only withdraws its own request.
    eval(&host, "fablex.player.set_god_mode(true)");
    eval(&host, "fablex.player.set_god_mode(false)");
    assert!(g.god_mode().unwrap());
    host.unload_mod("god_a");
    assert!(!g.god_mode().unwrap());
}

#[test]
fn quarantined_mod_releases_its_cheats() {
    let (bridge, host) = gameplay_host();
    let diag = host
        .load_inline_mod(
            "broken",
            "scripts/main.lua",
            r#"
                fablex.player.set_damage_multiplier(4)
                fablex.player.set_god_mode(true)
                error("boom")
            "#,
            None,
            None,
        )
        .unwrap_err();
    assert_eq!(diag.code, ErrorCode::FxE401);
    assert!(host.is_quarantined("broken"));
    let g = bridge.mock_gameplay().unwrap();
    assert_eq!(g.damage_multiplier().unwrap(), 1.0);
    assert!(!g.god_mode().unwrap());
}

#[test]
fn reload_replaces_a_mods_cheats_instead_of_stacking_them() {
    let (bridge, host) = gameplay_host();
    host.load_inline_mod(
        "reloader2",
        "scripts/main.lua",
        "fablex.player.set_damage_multiplier(2)",
        None,
        None,
    )
    .unwrap();
    host.reload_mod("reloader2").unwrap();
    assert_eq!(
        bridge.mock_gameplay().unwrap().damage_multiplier().unwrap(),
        2.0
    );
}
