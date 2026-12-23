//! Drives the settings menu headlessly (RecordingUi) against a real ScriptHost.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use fablex_bridge_api::{KeyChord, MenuEvent, MenuEventKind, OverlayUiRegistry, RecordingUi};
use fablex_script::{ScriptHost, ScriptHostOptions};
use fablex_sdk::Modifiers;
use fablex_settings_menu::{
    install, MenuOptions, PauseMenuAdapter, PauseMenuAttachment, PauseMenuEntry, PauseMenuError,
    PauseMenuMode, PauseMenuSelect, SettingsBackend, SettingsMenu, HINT_WINDOW_ID, WINDOW_ID,
};
use serde_json::{json, Value};
use tempfile::TempDir;

const DEFAULTS: &str = r#"
[cheats]
enabled = true
damage_scale = 1.0
mode = "easy"
gold = 100

[keys]
toggle = { key = "F8", modifiers = ["ctrl"] }

[advanced]
greeting = "hi"
"#;

const UI: &str = r#"
schema_version = 1
title = "Cheaty Settings"
[[pages]]
id = "main"
label = "Main"
[[pages.sections]]
id = "cheats"
label = "Cheats"
[[pages.sections.settings]]
type = "bool"
key = "cheats.enabled"
label = "Enabled"
tooltip = "Turns every cheat on or off."
[[pages.sections.settings]]
type = "float"
key = "cheats.damage_scale"
label = "Damage multiplier"
min = 0.5
max = 4.0
step = 0.25
[[pages.sections.settings]]
type = "int"
key = "cheats.gold"
label = "Starting gold"
min = 0
max = 1000
step = 50
requires_restart = true
[[pages.sections.settings]]
type = "enum"
key = "cheats.mode"
label = "Mode"
options = [{ value = "easy", label = "Easy" }, { value = "hard", label = "Hard" }]
[[pages.sections.settings]]
type = "keybind"
key = "keys.toggle"
label = "Toggle cheats"

[[pages]]
id = "advanced"
label = "Advanced"
[[pages.sections]]
id = "text"
label = "Text"
[[pages.sections.settings]]
type = "string"
key = "advanced.greeting"
label = "Greeting"
max_length = 5
"#;

struct Fixture {
    _tmp: TempDir,
    host: Arc<ScriptHost>,
    menu: SettingsMenu,
}

fn fixture() -> Fixture {
    let tmp = TempDir::new().unwrap();
    let mod_dir = tmp.path().join("mods/cheaty");
    let plain_dir = tmp.path().join("mods/plain");
    std::fs::create_dir_all(&mod_dir).unwrap();
    std::fs::create_dir_all(&plain_dir).unwrap();
    std::fs::write(mod_dir.join("config.defaults.toml"), DEFAULTS).unwrap();
    std::fs::write(mod_dir.join("config.ui.toml"), UI).unwrap();
    let host = Arc::new(ScriptHost::new(ScriptHostOptions {
        config_override_dir: Some(tmp.path().join("mods/_config")),
        ..Default::default()
    }));
    host.load_inline_mod(
        "cheaty",
        "scripts/main.lua",
        r#"
        changes = {}
        fablex.config.on_change(function(key, value, old, source)
            changes[#changes + 1] = key .. "|" .. source
        end)
        function report() return table.concat(changes, ";") end
        "#,
        None,
        Some(&mod_dir),
    )
    .unwrap();
    // A mod without config.ui.toml does not get a page.
    host.load_inline_mod("plain", "scripts/main.lua", "", None, Some(&plain_dir))
        .unwrap();
    let menu = SettingsMenu::new(Arc::clone(&host) as Arc<dyn SettingsBackend>);
    Fixture {
        _tmp: tmp,
        host,
        menu,
    }
}

fn frame(f: &Fixture, ui: &mut RecordingUi) {
    ui.log.clear();
    f.menu.draw(ui);
}

fn value(f: &Fixture, key: &str) -> Value {
    let cfg = Value::Object(f.host.mod_config("cheaty").unwrap());
    key.split('.').fold(cfg, |v, k| v[k].clone())
}

fn changes(f: &Fixture) -> Value {
    f.host
        .call_global_in_mod("cheaty", "report", &Value::Null)
        .unwrap()
}

#[test]
fn lists_only_mods_with_settings_and_draws_every_widget_kind() {
    let f = fixture();
    let mut ui = RecordingUi::new();
    frame(&f, &mut ui);
    assert_eq!(
        ui.entries("selectable:"),
        vec!["selectable:cheaty##cheaty (selected)"]
    );
    assert!(ui.drew("text:Cheaty Settings"));
    assert!(ui.drew("tab:Main##main") && ui.drew("tab:Advanced##advanced"));
    for e in [
        "checkbox:Enabled##cheats.enabled",
        "tooltip:Turns every cheat on or off.",
        "slider_float:Damage multiplier##cheats.damage_scale",
        "slider_int:Starting gold##cheats.gold",
        "text_disabled:(restart)",
        "combo:Mode##cheats.mode",
        "button:Ctrl+F8##keys.toggle",
    ] {
        assert!(ui.drew(e), "missing {e} in {:#?}", ui.log);
    }
    // Nothing differs from the defaults, so no reset buttons.
    assert!(ui.entries("button:Reset##").is_empty());
    // The second page only draws when its tab is selected.
    assert!(!ui.drew("input_text:Greeting##advanced.greeting"));
}

#[test]
fn edits_apply_once_are_clamped_saved_and_reach_lua() {
    let f = fixture();
    let mut ui = RecordingUi::new();
    ui.toggle_checkbox("Enabled##cheats.enabled");
    ui.set_slider("Damage multiplier##cheats.damage_scale", 3.9);
    ui.pick("Mode##cheats.mode", 1);
    frame(&f, &mut ui);
    assert_eq!(value(&f, "cheats.enabled"), json!(false));
    // 3.9 snaps to the 0.25 step.
    assert_eq!(value(&f, "cheats.damage_scale"), json!(4.0));
    assert_eq!(value(&f, "cheats.mode"), json!("hard"));
    assert_eq!(
        changes(&f),
        json!("cheats.enabled|menu;cheats.damage_scale|menu;cheats.mode|menu")
    );

    // Changed settings now offer a reset, which goes back to the default.
    frame(&f, &mut ui);
    assert!(ui.drew("button:Reset##cheats.mode"));
    ui.click("Reset##cheats.mode");
    frame(&f, &mut ui);
    assert_eq!(value(&f, "cheats.mode"), json!("easy"));
}

#[test]
fn restart_only_settings_show_a_banner() {
    let f = fixture();
    let mut ui = RecordingUi::new();
    ui.set_slider("Starting gold##cheats.gold", 260.0);
    frame(&f, &mut ui);
    assert_eq!(value(&f, "cheats.gold"), json!(250));
    frame(&f, &mut ui);
    assert!(ui.drew("text:Some changes take effect after you restart the game."));
}

#[test]
fn keybind_capture_stores_the_next_chord() {
    let f = fixture();
    let mut ui = RecordingUi::new();
    ui.click("Ctrl+F8##keys.toggle");
    frame(&f, &mut ui);
    frame(&f, &mut ui);
    assert!(ui.drew("button:Press a key...##keys.toggle"));
    ui.press_chord(KeyChord::parse("Shift+K").unwrap());
    frame(&f, &mut ui);
    assert_eq!(
        value(&f, "keys.toggle"),
        json!({"key": "K", "modifiers": ["shift"]})
    );
    frame(&f, &mut ui);
    assert!(ui.drew("button:Shift+K##keys.toggle"));

    // Cancel leaves the binding alone.
    ui.click("Shift+K##keys.toggle");
    frame(&f, &mut ui);
    ui.click("Cancel##keys.toggle");
    frame(&f, &mut ui);
    frame(&f, &mut ui);
    assert!(ui.drew("button:Shift+K##keys.toggle"));
}

#[test]
fn rebinding_to_a_key_in_use_warns_and_marks_the_row() {
    let f = fixture();
    let mut ui = RecordingUi::new();
    ui.click("Ctrl+F8##keys.toggle");
    frame(&f, &mut ui);
    frame(&f, &mut ui);
    // F10 opens the settings menu itself.
    ui.press_chord(KeyChord::parse("F10").unwrap());
    frame(&f, &mut ui);
    assert_eq!(
        value(&f, "keys.toggle"),
        json!({"key": "F10", "modifiers": []})
    );
    frame(&f, &mut ui);
    assert!(
        ui.drew(
            "text:F10 is also used by FableExt (the mod settings menu). Both will react to it."
        ),
        "{:#?}",
        ui.log
    );
    assert!(ui.drew("text:Also used by FableExt (the mod settings menu)"));

    // A free key clears the warning.
    ui.click("F10##keys.toggle");
    frame(&f, &mut ui);
    ui.press_chord(KeyChord::parse("Shift+K").unwrap());
    frame(&f, &mut ui);
    let mut fresh = RecordingUi::new();
    frame(&f, &mut fresh);
    assert!(!fresh.drew("text:Also used by FableExt (the mod settings menu)"));
}

#[test]
fn text_on_second_page_and_invalid_values_report_an_error() {
    let f = fixture();
    let mut ui = RecordingUi::new();
    ui.selected_tabs
        .insert("pages".to_owned(), "Advanced##advanced".to_owned());
    ui.type_text("Greeting##advanced.greeting", "hello!", true);
    frame(&f, &mut ui);
    // max_length is 5: rejected, value unchanged, error shown.
    assert_eq!(value(&f, "advanced.greeting"), json!("hi"));
    frame(&f, &mut ui);
    assert!(
        ui.log
            .iter()
            .any(|l| l.starts_with("text:Greeting: ") && l.contains("max_length 5")),
        "{:#?}",
        ui.log
    );
    ui.type_text("Greeting##advanced.greeting", "hey", true);
    frame(&f, &mut ui);
    assert_eq!(value(&f, "advanced.greeting"), json!("hey"));
}

#[test]
fn search_filters_settings_and_reset_page_restores_defaults() {
    let f = fixture();
    let mut ui = RecordingUi::new();
    ui.type_text("##search", "damage", false);
    frame(&f, &mut ui);
    frame(&f, &mut ui);
    assert!(ui.drew("slider_float:Damage multiplier##cheats.damage_scale"));
    assert!(!ui.drew("checkbox:Enabled##cheats.enabled"));
    // Only the matching page remains, so no tab bar.
    assert!(!ui.drew("tab_bar:pages"));

    ui.type_text("##search", "", false);
    frame(&f, &mut ui);
    ui.toggle_checkbox("Enabled##cheats.enabled");
    ui.pick("Mode##cheats.mode", 1);
    frame(&f, &mut ui);
    frame(&f, &mut ui);
    ui.click("Reset page to defaults##main");
    frame(&f, &mut ui);
    assert_eq!(value(&f, "cheats.enabled"), json!(true));
    assert_eq!(value(&f, "cheats.mode"), json!("easy"));
}

#[test]
fn empty_menu_explains_how_to_add_a_page() {
    let host = Arc::new(ScriptHost::new(ScriptHostOptions::default()));
    let menu = SettingsMenu::new(host as Arc<dyn SettingsBackend>);
    let mut ui = RecordingUi::new();
    menu.draw(&mut ui);
    assert!(ui.log.iter().any(|l| l.contains("config.ui.toml")));
}

// ---------------------------------------------------------------------------
// Installation, hotkey and pause-menu attachment
// ---------------------------------------------------------------------------

struct FakeAdapter {
    available: bool,
    fail: bool,
    selected: Mutex<Option<PauseMenuSelect>>,
    uninstalled: AtomicBool,
}

impl FakeAdapter {
    fn new(available: bool, fail: bool) -> Arc<Self> {
        Arc::new(Self {
            available,
            fail,
            selected: Mutex::new(None),
            uninstalled: AtomicBool::new(false),
        })
    }
}

impl PauseMenuAdapter for FakeAdapter {
    fn name(&self) -> &str {
        "fake"
    }
    fn is_available(&self) -> bool {
        self.available
    }
    fn install(
        &self,
        entry: &PauseMenuEntry,
        on_select: PauseMenuSelect,
    ) -> Result<(), PauseMenuError> {
        assert_eq!(entry.label, "Mod Settings");
        if self.fail {
            return Err(PauseMenuError::HookFailed("nope".into()));
        }
        *self.selected.lock().unwrap() = Some(on_select);
        Ok(())
    }
    fn uninstall(&self) {
        self.uninstalled.store(true, Ordering::SeqCst);
    }
    fn pause_menu_ids(&self) -> Vec<String> {
        vec!["pause".into()]
    }
}

fn pause(reg: &OverlayUiRegistry, kind: MenuEventKind) {
    reg.emit_menu_event(&MenuEvent {
        menu_id: "pause".into(),
        kind,
    });
}

#[test]
fn install_registers_hotkey_window_and_overlay_hint() {
    let f = fixture();
    let reg = Arc::new(OverlayUiRegistry::default());
    let opts = MenuOptions {
        pause_menu_ids: vec!["pause".into()],
        ..Default::default()
    };
    let installed = install(&reg, f.host.clone(), &opts, None).unwrap();
    assert_eq!(installed.attachment(), &PauseMenuAttachment::OverlayHint);
    assert_eq!(installed.hotkey(), Some(KeyChord::parse("F10").unwrap()));

    // F10 toggles the menu.
    assert!(reg.handle_key(KeyChord::parse("F10").unwrap().key, 0, Modifiers::empty()));
    assert!(reg.is_window_open(WINDOW_ID));
    // The pause screen shows the hint; closing it closes the hint and the menu.
    pause(&reg, MenuEventKind::Opened);
    assert!(reg.is_window_open(HINT_WINDOW_ID));
    let cap = reg.effective_capture();
    assert!(cap.keyboard && cap.mouse);
    pause(&reg, MenuEventKind::Closed);
    assert!(!reg.is_window_open(HINT_WINDOW_ID));
    assert!(!reg.is_window_open(WINDOW_ID));

    drop(installed);
    assert!(reg.registered_windows().is_empty());
}

#[test]
fn native_adapter_is_used_when_available_and_falls_back_when_it_fails() {
    let f = fixture();
    let reg = Arc::new(OverlayUiRegistry::default());
    let adapter = FakeAdapter::new(true, false);
    let installed = install(
        &reg,
        f.host.clone(),
        &MenuOptions::default(),
        Some(adapter.clone() as Arc<dyn PauseMenuAdapter>),
    )
    .unwrap();
    assert_eq!(
        installed.attachment(),
        &PauseMenuAttachment::Native("fake".into())
    );
    assert!(reg
        .registered_windows()
        .iter()
        .all(|(_, id, _)| id != HINT_WINDOW_ID));
    let select = adapter.selected.lock().unwrap().clone().unwrap();
    select();
    assert!(reg.is_window_open(WINDOW_ID));
    pause(&reg, MenuEventKind::Closed);
    assert!(!reg.is_window_open(WINDOW_ID));
    drop(installed);
    assert!(adapter.uninstalled.load(Ordering::SeqCst));

    let failing = FakeAdapter::new(true, true);
    let installed = install(
        &reg,
        f.host.clone(),
        &MenuOptions::default(),
        Some(failing as Arc<dyn PauseMenuAdapter>),
    )
    .unwrap();
    assert_eq!(installed.attachment(), &PauseMenuAttachment::OverlayHint);
    drop(installed);

    let opts = MenuOptions {
        pause_menu: PauseMenuMode::Off,
        hotkey: String::new(),
        ..Default::default()
    };
    let installed = install(&reg, f.host.clone(), &opts, None).unwrap();
    assert_eq!(installed.attachment(), &PauseMenuAttachment::HotkeyOnly);
    assert_eq!(installed.hotkey(), None);
}

#[test]
fn hotkey_taken_by_another_window_keeps_the_menu() {
    let f = fixture();
    let reg = Arc::new(OverlayUiRegistry::default());
    let mut other = fablex_bridge_api::WindowSpec::interactive("other.tool", "Other");
    other.toggle_key = Some(KeyChord::parse("F10").unwrap());
    reg.register_window("othermod", other, Arc::new(|_ui| {}))
        .unwrap();
    let installed = install(&reg, f.host.clone(), &MenuOptions::default(), None).unwrap();
    assert_eq!(installed.hotkey(), None);
    assert!(reg
        .registered_windows()
        .iter()
        .any(|(_, id, _)| id == WINDOW_ID));
}

#[test]
fn options_parse_from_fablex_toml() {
    let root: toml::Value = toml::from_str(
        r#"
        [settings_menu]
        hotkey = "Ctrl+M"
        pause_menu = "overlay"
        pause_menu_ids = ["PauseMenu"]
        "#,
    )
    .unwrap();
    let (o, warn) = MenuOptions::from_fablex_toml(Some(&root));
    assert!(warn.is_none());
    assert_eq!(
        o.hotkey_chord().unwrap(),
        Some(KeyChord::parse("ctrl+m").unwrap())
    );
    assert_eq!(o.pause_menu, PauseMenuMode::Overlay);
    assert!(o.enabled && o.close_with_pause_menu);

    let bad: toml::Value = toml::from_str("[settings_menu]\nhotkee = \"F9\"\n").unwrap();
    let (o, warn) = MenuOptions::from_fablex_toml(Some(&bad));
    assert_eq!(o, MenuOptions::default());
    assert!(warn.unwrap().contains("hotkee"));
    assert_eq!(
        MenuOptions::from_fablex_toml(None).0,
        MenuOptions::default()
    );
}

#[test]
fn selftest_demo_page_is_listed() {
    // The in-game overlay check relies on this page to show the menu with real controls.
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/selftest/mods/fablex_selftest_lua");
    let host = Arc::new(ScriptHost::new(ScriptHostOptions::default()));
    host.load_inline_mod(
        "fablex_selftest_lua",
        "scripts/demo.lua",
        "",
        None,
        Some(&dir),
    )
    .unwrap();
    let mods = host.mods_with_settings();
    assert_eq!(mods.len(), 1, "demo config.ui.toml not picked up");
    let menu = SettingsMenu::new(host as Arc<dyn SettingsBackend>);
    let mut ui = RecordingUi::new();
    menu.draw(&mut ui);
    assert!(
        ui.drew("checkbox:Enabled##menu_demo.enabled"),
        "{:#?}",
        ui.log
    );
    assert!(ui.drew("button:F7##menu_demo.hotkey"));
}

#[test]
fn mod_status_page_renders_without_config_ui_and_drives_reload_toggle_and_summary() {
    use fablex_settings_menu::{ModStatusEntry, ModStatusKind, MOD_STATUS_ITEM_ID};

    struct StatusBackend {
        entries: Mutex<Vec<ModStatusEntry>>,
        reloaded: Mutex<Vec<String>>,
        exported: AtomicBool,
    }

    impl SettingsBackend for StatusBackend {
        fn mods(&self) -> Vec<fablex_script::ModSettings> {
            Vec::new()
        }

        fn set(&self, _mod_id: &str, _key: &str, _value: Value) -> Result<Value, String> {
            Err("no settings".to_owned())
        }

        fn has_status_page(&self) -> bool {
            true
        }

        fn mod_statuses(&self) -> Vec<ModStatusEntry> {
            self.entries.lock().unwrap().clone()
        }

        fn reload_lua_mod(&self, mod_id: &str) -> Result<(), String> {
            self.reloaded.lock().unwrap().push(mod_id.to_owned());
            Ok(())
        }

        fn set_mod_disabled_next_boot(&self, mod_id: &str, disabled: bool) -> Result<(), String> {
            let mut list = self.entries.lock().unwrap();
            if let Some(e) = list.iter_mut().find(|e| e.mod_id == mod_id) {
                e.disabled_next_boot = disabled;
            }
            Ok(())
        }

        fn export_support_summary(&self) -> Result<String, String> {
            self.exported.store(true, Ordering::SeqCst);
            Ok("_runtime/logs/support_summary.txt".to_owned())
        }
    }

    let backend = Arc::new(StatusBackend {
        entries: Mutex::new(vec![
            ModStatusEntry {
                mod_id: "dropin_lua".into(),
                name: "Drop-In Lua".into(),
                version: "1.0.0".into(),
                status: ModStatusKind::Active,
                reason: None,
                codes: Vec::new(),
                has_lua: true,
                disabled_next_boot: false,
                load_order_index: Some(1),
                tier_summary: "Script".into(),
                trust_level: "script".into(),
                conflicts: Vec::new(),
            },
            ModStatusEntry {
                mod_id: "old_patch_mod".into(),
                name: "Old Patch Mod".into(),
                version: "0.9.0".into(),
                status: ModStatusKind::Disabled,
                reason: Some("2 game addresses not found after patch".into()),
                codes: vec!["FX-E304".into()],
                has_lua: false,
                disabled_next_boot: false,
                load_order_index: None,
                tier_summary: "Native plugin".into(),
                trust_level: fablex_settings_menu::FULL_ACCESS.into(),
                conflicts: vec!["overrides weapons.bxml".into()],
            },
        ]),
        reloaded: Mutex::new(Vec::new()),
        exported: AtomicBool::new(false),
    });

    let menu = SettingsMenu::new(Arc::clone(&backend) as Arc<dyn SettingsBackend>);
    let mut ui = RecordingUi::new();
    menu.draw(&mut ui);

    assert!(ui.drew(&format!(
        "selectable:Mod Status##{MOD_STATUS_ITEM_ID} (selected)"
    )));
    assert!(ui.drew("text:[On]"));
    assert!(ui.drew("text:[Off]"));
    assert!(ui.drew("text_disabled:#1"));
    assert!(ui.drew("text:Native plugin, full access to your PC"));
    assert!(ui.drew("text:Conflict: overrides weapons.bxml"));
    assert!(
        ui.log
            .iter()
            .any(|l| l.contains("2 game addresses not found after patch (FX-E304)")),
        "{:#?}",
        ui.log
    );

    ui.click("Reload script##reload_dropin_lua");
    ui.click("Switch off##toggle_dropin_lua");
    ui.click("Save Support Summary##export_support_summary");
    ui.log.clear();
    menu.draw(&mut ui);

    assert_eq!(*backend.reloaded.lock().unwrap(), vec!["dropin_lua"]);
    assert!(backend.exported.load(Ordering::SeqCst));
    assert!(
        backend.entries.lock().unwrap()[0].disabled_next_boot,
        "toggle must flip disabled_next_boot"
    );

    ui.log.clear();
    menu.draw(&mut ui);
    assert!(ui.drew("button:Switch on##toggle_dropin_lua"));
    // The second mod is off because of an error, so there is nothing to switch.
    assert!(!ui.log.iter().any(|l| l.contains("Switch off##toggle_")));
}

#[test]
fn profiler_page_renders_live_metrics_and_sorts_by_columns() {
    use fablex_settings_menu::{
        ModProfilerEntry, ModProfilerKind, ModProfilerSnapshot, ModStatusKind, ProfilerSortBy,
        StartupPhaseTiming, MOD_PROFILER_ITEM_ID,
    };

    struct ProfilerBackend {
        snapshot: ModProfilerSnapshot,
    }
    impl SettingsBackend for ProfilerBackend {
        fn mods(&self) -> Vec<fablex_script::ModSettings> {
            Vec::new()
        }
        fn set(&self, _m: &str, _k: &str, _v: Value) -> Result<Value, String> {
            Err("unused".into())
        }
        fn has_profiler_page(&self) -> bool {
            true
        }
        fn mod_profiler(&self) -> Option<ModProfilerSnapshot> {
            Some(self.snapshot.clone())
        }
    }

    let backend = Arc::new(ProfilerBackend {
        snapshot: ModProfilerSnapshot {
            budget_ms: 2.0,
            slow_mod_ms: 1.0,
            throttling_enabled: true,
            startup_phases: vec![
                StartupPhaseTiming {
                    name: "Stage 0: preflight".into(),
                    duration_ms: 12.4,
                },
                StartupPhaseTiming {
                    name: "Stage 1: native plugins".into(),
                    duration_ms: 4.2,
                },
            ],
            entries: vec![
                ModProfilerEntry {
                    mod_id: "fast_mod".into(),
                    kind: ModProfilerKind::Lua,
                    avg_ms: 0.12,
                    peak_ms: 0.40,
                    last_ms: 0.10,
                    deferred: 0,
                    max_tick_wait_frames: 0,
                    overruns: 0,
                    throttle_interval: 1,
                    active_strikes: 0,
                    suspensions: 0,
                    status: ModStatusKind::Active,
                },
                ModProfilerEntry {
                    mod_id: "heavy_mod".into(),
                    kind: ModProfilerKind::Native,
                    avg_ms: 1.45,
                    peak_ms: 2.80,
                    last_ms: 1.50,
                    deferred: 4,
                    max_tick_wait_frames: 3,
                    overruns: 1,
                    throttle_interval: 2,
                    active_strikes: 1,
                    suspensions: 0,
                    status: ModStatusKind::Active,
                },
                ModProfilerEntry {
                    mod_id: "starved_mod".into(),
                    kind: ModProfilerKind::Lua,
                    avg_ms: 0.25,
                    peak_ms: 0.60,
                    last_ms: 0.20,
                    deferred: 18,
                    max_tick_wait_frames: 12,
                    overruns: 3,
                    throttle_interval: 4,
                    active_strikes: 2,
                    suspensions: 1,
                    status: ModStatusKind::Suspended,
                },
            ],
        },
    });

    let menu = SettingsMenu::new(backend);
    menu.select_mod(MOD_PROFILER_ITEM_ID);
    let mut ui = RecordingUi::new();
    menu.draw(&mut ui);

    assert!(ui.drew(&format!(
        "selectable:Mod Profiler##{MOD_PROFILER_ITEM_ID} (selected)"
    )));
    assert!(ui
        .log
        .iter()
        .any(|l| l.contains("Stage 0: preflight: 12.4 ms")));
    assert!(ui.drew("text:[Native]"));
    assert!(ui.drew("text:[Lua]"));
    // Default sort is AvgMs descending: heavy_mod before starved_mod before fast_mod.
    let pos = |ui: &RecordingUi, id: &str| {
        ui.log
            .iter()
            .position(|l| l.starts_with("text:") && l.contains(id))
            .unwrap_or_else(|| panic!("missing {id} in {:#?}", ui.log))
    };
    assert!(pos(&ui, "heavy_mod") < pos(&ui, "starved_mod"));
    assert!(pos(&ui, "starved_mod") < pos(&ui, "fast_mod"));

    // Sort by WaitFrames descending: starved_mod (12f) before heavy_mod (3f) before fast_mod (0f).
    menu.set_profiler_sort(ProfilerSortBy::WaitFrames, true);
    ui.log.clear();
    menu.draw(&mut ui);
    assert!(pos(&ui, "starved_mod") < pos(&ui, "heavy_mod"));
    assert!(pos(&ui, "heavy_mod") < pos(&ui, "fast_mod"));

    // Sort by Strikes descending: Suspended starved_mod first.
    menu.set_profiler_sort(ProfilerSortBy::Strikes, true);
    ui.log.clear();
    menu.draw(&mut ui);
    assert!(pos(&ui, "starved_mod") < pos(&ui, "heavy_mod"));
    assert!(ui.drew("text:[Paused]"));
}

#[test]
fn core_settings_page_and_keybind_clear_and_escape_cancel_work() {
    use fablex_settings_menu::{CoreSettingsSnapshot, FABLEX_SETTINGS_ITEM_ID};

    struct CoreBackend {
        updates: Mutex<Vec<(String, String, Value)>>,
    }
    impl SettingsBackend for CoreBackend {
        fn mods(&self) -> Vec<fablex_script::ModSettings> {
            Vec::new()
        }
        fn set(&self, _m: &str, _k: &str, _v: Value) -> Result<Value, String> {
            Err("unused".into())
        }
        fn core_settings(&self) -> Option<CoreSettingsSnapshot> {
            Some(CoreSettingsSnapshot::default())
        }
        fn update_core_setting(
            &self,
            section: &str,
            key: &str,
            value: Value,
        ) -> Result<(), String> {
            self.updates
                .lock()
                .unwrap()
                .push((section.to_owned(), key.to_owned(), value));
            Ok(())
        }
    }

    let backend = Arc::new(CoreBackend {
        updates: Mutex::new(Vec::new()),
    });
    let menu = SettingsMenu::new(Arc::clone(&backend) as Arc<dyn SettingsBackend>);
    menu.select_mod(FABLEX_SETTINGS_ITEM_ID);
    let mut ui = RecordingUi::new();
    ui.toggle_checkbox("Record details for FableExt developers##core_recon");
    menu.draw(&mut ui);
    assert!(ui.drew(&format!(
        "selectable:FableExt Settings##{FABLEX_SETTINGS_ITEM_ID} (selected)"
    )));
    assert_eq!(
        *backend.updates.lock().unwrap(),
        vec![("fablex".to_owned(), "recon".to_owned(), Value::Bool(true))]
    );

    // Keybind Clear & Escape-cancel without closing the menu.
    let f = fixture();
    let mut ui = RecordingUi::new();
    ui.click("Ctrl+F8##keys.toggle");
    f.menu.draw(&mut ui);
    // Next frame: capturing is active, Escape suppression is requested, and Escape cancels capture.
    ui.log.clear();
    ui.escape_suppressed = false;
    ui.press_chord(KeyChord::key(fablex_bridge_api::widgets::vk::ESCAPE));
    f.menu.draw(&mut ui);
    assert!(
        ui.escape_suppressed,
        "keybind capture must suppress Escape-to-close on the overlay"
    );
    // After Escape cancel, Ctrl+F8 stays bound; clicking Clear unbinds it to "None".
    ui.log.clear();
    ui.click("Clear##keys.toggle");
    f.menu.draw(&mut ui);
    assert_eq!(
        f.host.mod_config("cheaty").unwrap()["keys"]["toggle"]["key"],
        "None"
    );
}
