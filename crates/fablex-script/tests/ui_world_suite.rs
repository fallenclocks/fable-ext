//! Tests for `fablex.world` (game clock and time skips) and `fablex.ui` (Lua mod windows
//! drawn by core from a retained widget list).

use std::sync::Arc;

use fablex_bridge_api::{
    EngineBridge, GameplayBridge, KeyChord, MockEngineBridge, OverlayUiRegistry, RecordingUi,
    TimeSkipReason,
};
use fablex_script::{ScriptHost, ScriptHostOptions};
use serde_json::{json, Value as JsonValue};

fn host() -> (Arc<MockEngineBridge>, Arc<OverlayUiRegistry>, ScriptHost) {
    let bridge = Arc::new(MockEngineBridge::new().with_mock_gameplay());
    let host = ScriptHost::new(ScriptHostOptions {
        engine_bridge: Arc::clone(&bridge) as Arc<dyn EngineBridge>,
        ..Default::default()
    });
    let reg = Arc::new(OverlayUiRegistry::default());
    host.set_overlay_ui(Some(Arc::clone(&reg)));
    (bridge, reg, host)
}

fn eval(host: &ScriptHost, mod_id: &str, source: &str) -> JsonValue {
    host.exec_in_mod(mod_id, "test.lua", source)
        .unwrap_or_else(|d| panic!("lua failed: {} / {}", d.what, d.why))
}

fn lua_error(host: &ScriptHost, mod_id: &str, call: &str) -> String {
    eval(
        host,
        mod_id,
        &format!(
            "local ok, err = pcall(function() {call} end)\n\
             assert(not ok, 'expected an error')\n\
             return tostring(err)"
        ),
    )
    .as_str()
    .expect("error string")
    .to_owned()
}

/// Draws every open window once, the way the overlay would.
fn draw(reg: &OverlayUiRegistry, ui: &mut RecordingUi) {
    for w in reg.open_windows() {
        (w.draw_cb)(ui);
    }
}

// ----------------------------------------------------------------------------
// fablex.world
// ----------------------------------------------------------------------------

#[test]
fn game_clock_reads_and_time_skips_arrive_on_the_next_tick() {
    let (bridge, _reg, host) = host();
    host.load_inline_mod(
        "needs",
        "scripts/main.lua",
        r#"
            skips = {}
            fablex.world.on_time_skipped(function(ev)
                skips[#skips + 1] = ev
            end)
        "#,
        None,
        None,
    )
    .unwrap();
    let out = eval(
        &host,
        "needs",
        "return { fablex.world.is_available(), fablex.world.game_time_hours(), \
         fablex.world.game_day(), fablex.world.time_of_day() }",
    );
    assert_eq!(out, json!([true, 8.0, 1, 8.0]));

    let g = bridge.mock_gameplay().unwrap();
    g.advance_game_time(20.0).unwrap(); // 04:00 on day 2, no event
    g.skip_game_time(8.0, TimeSkipReason::Sleep).unwrap();
    let out = eval(
        &host,
        "needs",
        "return { fablex.world.game_day(), fablex.world.time_of_day(), #skips }",
    );
    assert_eq!(out, json!([2, 12.0, 0]), "event waits for the tick");

    host.run_frame(1.0 / 60.0);
    let out = eval(&host, "needs", "return skips");
    assert_eq!(
        out,
        json!([{ "hours": 8.0, "from_hours": 28.0, "to_hours": 36.0, "reason": "sleep" }])
    );
    host.run_frame(1.0 / 60.0);
    assert_eq!(eval(&host, "needs", "return #skips"), json!(1));

    // Another save's clock is no skip, and neither is one nobody listened to.
    for change_world in [ScriptHost::begin_world_load, ScriptHost::begin_world_ready] {
        g.skip_game_time(5.0, TimeSkipReason::Other).unwrap();
        change_world(&host);
        host.run_frame(1.0 / 60.0);
        assert_eq!(eval(&host, "needs", "return #skips"), json!(1));
    }
    assert!(g.take_time_skips().is_empty());
}

#[test]
fn game_clock_is_unavailable_without_gameplay() {
    let host = ScriptHost::new(ScriptHostOptions {
        engine_bridge: Arc::new(MockEngineBridge::new()),
        ..Default::default()
    });
    host.load_inline_mod("m1", "main.lua", "", None, None)
        .unwrap();
    assert_eq!(
        eval(&host, "m1", "return fablex.world.is_available()"),
        json!(false)
    );
    let err = lua_error(&host, "m1", "fablex.world.game_time_hours()");
    assert!(err.contains("fablex.world.game_time_hours"), "{err}");
    let err = lua_error(&host, "m1", "fablex.world.on_time_skipped(42)");
    assert!(err.contains("expected a function"), "{err}");
}

// ----------------------------------------------------------------------------
// fablex.ui
// ----------------------------------------------------------------------------

const CHEAT_MENU: &str = r#"
    clicks, god, dmg, picked = 0, nil, nil, nil
    win = fablex.ui.create_window{ id = "cheats", title = "Cheats", hotkey = "F7" }
    win:set_widgets{
        { type = "label", id = "status", text = "Ready" },
        { type = "button", id = "heal", label = "Heal", on_click = function() clicks = clicks + 1 end },
        { type = "checkbox", id = "god", label = "God mode", on_change = function(v) god = v end },
        { type = "slider", id = "dmg", label = "Damage", min = 0, max = 10, value = 1,
          on_change = function(v) dmg = v end },
        { type = "combo", id = "item", label = "Item", items = { "Potion", "Sword" },
          on_change = function(i, name) picked = { i, name } end },
        { type = "separator" },
    }
"#;

#[test]
fn cheat_menu_draws_without_lua_and_events_reach_the_next_tick() {
    let (_bridge, reg, host) = host();
    host.load_inline_mod("cheatmenu", "main.lua", CHEAT_MENU, None, None)
        .unwrap();

    // Registered under a mod-scoped id with the hotkey, closed until toggled.
    let windows = reg.registered_windows();
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].0, "cheatmenu");
    assert_eq!(windows[0].1, "cheatmenu.cheats");
    assert_eq!(windows[0].2, Some(KeyChord::parse("F7").unwrap()));
    assert!(!reg.is_window_open("cheatmenu.cheats"));
    assert!(reg.handle_key(0x76, 0, fablex_sdk::Modifiers::empty()));
    assert!(reg.is_window_open("cheatmenu.cheats"));
    assert_eq!(
        eval(&host, "cheatmenu", "return win:is_open()"),
        json!(true)
    );

    let mut ui = RecordingUi::new();
    ui.click("Heal");
    ui.toggle_checkbox("God mode");
    ui.set_slider("Damage", 3.0);
    ui.pick("Item", 1);
    draw(&reg, &mut ui);
    for entry in [
        "text:Ready",
        "button:Heal",
        "checkbox:God mode",
        "slider_float:Damage",
        "combo:Item",
        "separator",
    ] {
        assert!(ui.drew(entry), "missing {entry}: {:?}", ui.log);
    }

    // Values are live in core straight away; callbacks wait for the tick.
    assert_eq!(
        eval(
            &host,
            "cheatmenu",
            "return { clicks, win:get('god'), win:get('dmg'), win:get('item') }"
        ),
        json!([0, true, 3.0, 2])
    );
    host.run_frame(1.0 / 60.0);
    assert_eq!(
        eval(&host, "cheatmenu", "return { clicks, god, dmg, picked }"),
        json!([1, true, 3.0, [2, "Sword"]])
    );
}

#[test]
fn set_widgets_keeps_values_and_set_does_not_fire() {
    let (_bridge, reg, host) = host();
    host.load_inline_mod("cheatmenu", "main.lua", CHEAT_MENU, None, None)
        .unwrap();
    eval(
        &host,
        "cheatmenu",
        r#"
            win:set("god", true)
            win:set("dmg", 99)          -- clamped to max
            win:set("status", "God on")
            win:set_widgets{
                { type = "label", id = "status", text = "Rebuilt" },
                { type = "checkbox", id = "god", label = "God mode" },
                { type = "slider", id = "dmg", label = "Damage", min = 0, max = 10, integer = true },
            }
        "#,
    );
    host.run_frame(1.0 / 60.0);
    assert_eq!(
        eval(
            &host,
            "cheatmenu",
            "return { god == nil, win:get('god'), win:get('dmg'), win:get('status') }"
        ),
        json!([true, true, 10.0, "Rebuilt"])
    );
    eval(&host, "cheatmenu", "win:open()");
    let mut ui = RecordingUi::new();
    draw(&reg, &mut ui);
    assert!(ui.drew("slider_int:Damage"));
    assert!(!ui.drew("button:Heal"));
}

#[test]
fn a_click_waiting_for_the_tick_survives_a_new_widget_list() {
    let (_bridge, reg, host) = host();
    host.load_inline_mod(
        "shop",
        "main.lua",
        r#"
            bought = {}
            win = fablex.ui.create_window{ id = "shop", title = "Shop", open = true }
            function show(day)
                win:set_widgets{
                    { type = "button", id = "buy", label = "Buy",
                      on_click = function() bought[#bought + 1] = day end },
                }
            end
            show(1)
        "#,
        None,
        None,
    )
    .unwrap();
    let click_buy = || {
        let mut ui = RecordingUi::new();
        ui.click("Buy");
        draw(&reg, &mut ui);
    };

    click_buy();
    eval(&host, "shop", "show(2) show(3)");
    host.run_frame(1.0 / 60.0);
    assert_eq!(eval(&host, "shop", "return bought"), json!([1]));

    click_buy();
    host.run_frame(1.0 / 60.0);
    assert_eq!(eval(&host, "shop", "return bought"), json!([1, 3]));

    // A click on a window that is gone does nothing.
    click_buy();
    eval(&host, "shop", "win:destroy()");
    host.run_frame(1.0 / 60.0);
    assert_eq!(eval(&host, "shop", "return bought"), json!([1, 3]));
}

#[test]
fn bad_specs_and_widgets_are_reported_clearly() {
    let (_bridge, _reg, host) = host();
    host.load_inline_mod(
        "m1",
        "main.lua",
        "w = fablex.ui.create_window{ id = 'w' }",
        None,
        None,
    )
    .unwrap();
    for (call, want) in [
        ("fablex.ui.create_window{}", "'id' is required"),
        ("fablex.ui.create_window{ id = 'Bad Id' }", "must be 1 to 32 characters"),
        ("fablex.ui.create_window{ id = 'w' }", "already has a window 'w'"),
        ("fablex.ui.create_window{ id = 'x', hotkey = 'NotAKey' }", "'hotkey'"),
        ("w:set_widgets{ { type = 'knob' } }", "unknown type 'knob'"),
        ("w:set_widgets{ { type = 'button' } }", "needs a 'label'"),
        ("w:set_widgets{ { type = 'slider', label = 's', min = 5, max = 1 } }", "must be below"),
        ("w:set_widgets{ { type = 'combo', label = 'c', items = {} } }", "at least one item"),
        ("w:set_widgets{ { type = 'combo', label = 'c', items = { 'a' }, value = 3 } }", "from 1 to 1"),
        ("w:set_widgets{ { type = 'label', id = 'a', text = 'x' }, { type = 'label', id = 'a', text = 'y' } }", "used twice"),
        ("w:set_widgets{ { type = 'button', label = 'b', on_click = 5 } }", "must be a function"),
        ("w:set('missing', 1)", "no widget with id 'missing'"),
    ] {
        let err = lua_error(&host, "m1", call);
        assert!(err.contains(want), "{call}: {err}");
    }
    // A failed set_widgets leaves the previous list alone.
    eval(
        &host,
        "m1",
        "w:set_widgets{ { type = 'checkbox', id = 'c', label = 'C', value = true } }",
    );
    let _ = lua_error(
        &host,
        "m1",
        "w:set_widgets{ { type = 'checkbox', id = 'c', label = 'C' }, { type = 'nope' } }",
    );
    assert_eq!(eval(&host, "m1", "return w:get('c')"), json!(true));
    let err = lua_error(&host, "m1", "w:set('c', 3)");
    assert!(err.contains("takes a boolean"), "{err}");
}

#[test]
fn a_field_nobody_reads_is_named_in_the_log_once() {
    let (_bridge, _reg, host) = host();
    host.load_inline_mod(
        "m1",
        "main.lua",
        r#"
            w = fablex.ui.create_window{ id = "w", key = "F7" }
            function fill()
              w:set_widgets{
                { type = "tab_bar", tabs = { { label = "A", children = {} } } },
                { type = "button", label = "Go", onclick = function() end },
                { type = "slider", id = "s", label = "S", min = 1, max = 5, tooltip = "ok" },
              }
            end
            fill()
            fill()
        "#,
        None,
        None,
    )
    .unwrap();
    let warnings: Vec<String> = host
        .logs()
        .into_iter()
        .filter(|l| l.level == "warn")
        .map(|l| l.message)
        .collect();
    assert_eq!(warnings.len(), 3, "{warnings:?}");
    assert!(
        warnings[0].contains("create_window: the field 'key'"),
        "{warnings:?}"
    );
    assert!(
        warnings[1]
            .contains("tab 1: the field 'children' does nothing here (fields: label, widgets)"),
        "{warnings:?}"
    );
    assert!(
        warnings[2].contains("(button): the field 'onclick'") && warnings[2].contains("on_click"),
        "{warnings:?}"
    );
}

#[test]
fn hotkey_clash_keeps_the_window_without_the_key() {
    let (_bridge, reg, host) = host();
    host.load_inline_mod(
        "aa",
        "main.lua",
        "fablex.ui.create_window{ id = 'a', hotkey = 'F7' }",
        None,
        None,
    )
    .unwrap();
    host.load_inline_mod(
        "bb",
        "main.lua",
        "w = fablex.ui.create_window{ id = 'b', hotkey = 'F7' }",
        None,
        None,
    )
    .unwrap();
    assert_eq!(reg.registered_windows().len(), 2);
    assert_eq!(
        eval(&host, "bb", "return { w.hotkey == nil, w:is_shown() }"),
        json!([true, true])
    );
    assert!(host
        .logs()
        .iter()
        .any(|l| l.mod_id == "bb" && l.message.contains("has no hotkey")));
}

#[test]
fn unload_and_destroy_remove_windows() {
    let (_bridge, reg, host) = host();
    host.load_inline_mod("cheatmenu", "main.lua", CHEAT_MENU, None, None)
        .unwrap();
    host.load_inline_mod(
        "other",
        "main.lua",
        "w = fablex.ui.create_window{ id = 'tmp', open = true }",
        None,
        None,
    )
    .unwrap();
    assert_eq!(reg.registered_windows().len(), 2);
    assert!(reg.is_window_open("other.tmp"));
    eval(&host, "other", "w:destroy()");
    assert_eq!(reg.registered_windows().len(), 1);
    assert_eq!(eval(&host, "other", "return w:is_shown()"), json!(false));
    // A destroyed window's id can be reused.
    eval(&host, "other", "w = fablex.ui.create_window{ id = 'tmp' }");

    host.unload_mod("cheatmenu");
    let ids: Vec<String> = reg.registered_windows().into_iter().map(|w| w.1).collect();
    assert_eq!(ids, ["other.tmp"]);
}

#[test]
fn without_an_overlay_windows_are_inert_objects() {
    let host = ScriptHost::new(ScriptHostOptions::default());
    host.load_inline_mod(
        "m1",
        "main.lua",
        CHEAT_MENU.replace("cheatmenu", "m1").as_str(),
        None,
        None,
    )
    .unwrap();
    assert_eq!(
        eval(
            &host,
            "m1",
            "return { fablex.ui.is_available(), win:is_shown(), win:is_open(), win:get('dmg') }"
        ),
        json!([false, false, false, 1.0])
    );
    eval(
        &host,
        "m1",
        "win:open(); win:toggle(); win:set('god', true)",
    );
}

#[test]
fn window_quota_trip_preserves_unattempted_click_and_tick_time() {
    let (_, reg, host) = host();
    host.load_inline_mod("menu", "menu.lua", r#"
        count, elapsed = 0, 0
        win = fablex.ui.create_window{ id = "actions", title = "Actions", hotkey = "F7" }
        win:set_widgets{
            { type = "button", id = "first", label = "First", on_click = function()
                local n = 0
                for i = 1, 12000 do n = n + i end
            end },
            { type = "button", id = "last", label = "Last", on_click = function() count = count + 1 end }
        }
        function on_tick(dt) elapsed = elapsed + dt end
    "#,Some(fablex_scene::LuaLimits {max_instructions_per_tick:5000,..Default::default()}),None).unwrap();
    assert!(reg.handle_key(0x76, 0, fablex_sdk::Modifiers::empty()));
    let mut ui = RecordingUi::new();
    ui.click("First");
    ui.click("Last");
    draw(&reg, &mut ui);
    host.run_frame(0.25);
    assert_eq!(eval(&host, "menu", "return {count,elapsed}"), json!([0, 0]));
    host.run_frame(0.25);
    assert_eq!(
        eval(&host, "menu", "return {count,elapsed}"),
        json!([1, 0.5])
    );
}
