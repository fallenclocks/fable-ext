//! Live mod config: dotted keys, `config.ui.toml` clamping, minimal override files,
//! `config.changed` events and `fablex.config.on_change`.

use std::path::Path;
use std::time::{Duration, Instant};

use fablex_script::{
    ConfigChangeSource, ConfigSetError, ScriptHost, ScriptHostOptions, CONFIG_CHANGED_TOPIC,
};
use serde_json::{json, Value};
use tempfile::TempDir;

const DEFAULTS: &str = r#"
[cheats]
enabled = true
damage_scale = 1.0
mode = "easy"

[keys]
toggle = { key = "F8", modifiers = ["ctrl"] }
"#;

const UI: &str = r#"
schema_version = 1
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
[[pages.sections.settings]]
type = "float"
key = "cheats.damage_scale"
label = "Damage"
min = 0.5
max = 4.0
step = 0.25
[[pages.sections.settings]]
type = "enum"
key = "cheats.mode"
label = "Mode"
options = [{ value = "easy", label = "Easy" }, { value = "hard", label = "Hard" }]
[[pages.sections.settings]]
type = "keybind"
key = "keys.toggle"
label = "Toggle"
"#;

struct Fixture {
    _tmp: TempDir,
    host: ScriptHost,
    override_dir: std::path::PathBuf,
}

fn fixture(script: &str) -> Fixture {
    let tmp = TempDir::new().unwrap();
    let mod_dir = tmp.path().join("mods/cheaty");
    let override_dir = tmp.path().join("mods/_config");
    std::fs::create_dir_all(&mod_dir).unwrap();
    std::fs::write(mod_dir.join("config.defaults.toml"), DEFAULTS).unwrap();
    std::fs::write(mod_dir.join("config.ui.toml"), UI).unwrap();
    let host = ScriptHost::new(ScriptHostOptions {
        config_override_dir: Some(override_dir.clone()),
        ..Default::default()
    });
    load(&host, "cheaty", script, &mod_dir);
    Fixture {
        _tmp: tmp,
        host,
        override_dir,
    }
}

fn load(host: &ScriptHost, id: &str, script: &str, dir: &Path) {
    host.load_inline_mod(id, "scripts/main.lua", script, None, Some(dir))
        .unwrap_or_else(|d| panic!("{id} failed to load: {d:?}"));
}

fn override_file(f: &Fixture) -> toml::Value {
    let text = std::fs::read_to_string(f.override_dir.join("cheaty.toml")).unwrap();
    toml::from_str(&text).unwrap()
}

#[test]
fn lua_reads_and_writes_dotted_keys_with_clamping() {
    let f = fixture(
        r#"
        assert(fablex.config.get("cheats.damage_scale") == 1.0)
        assert(fablex.config.get("cheats").mode == "easy")
        assert(fablex.config.get("cheats.nope", 5) == 5)
        -- 9 is clamped to max 4.0; 1.3 snaps to the 0.25 step
        assert(fablex.config.set("cheats.damage_scale", 9) == 4.0)
        assert(fablex.config.set("cheats.damage_scale", 1.3) == 1.25)
        assert(fablex.config.get("cheats.damage_scale") == 1.25)
        -- wrong types and unknown enum values are errors
        assert(not pcall(fablex.config.set, "cheats.enabled", "yes"))
        assert(not pcall(fablex.config.set, "cheats.mode", "nightmare"))
        -- undeclared keys pass through unchanged
        assert(fablex.config.set("extra.note", "hi") == "hi")
        -- nil resets to the default
        assert(fablex.config.set("cheats.damage_scale", nil) == 1.0)
    "#,
    );
    assert!(
        !f.host.is_quarantined("cheaty"),
        "{:?}",
        f.host.diagnostics()
    );
    // Only values that differ from the defaults are written.
    let saved = override_file(&f);
    assert_eq!(saved.get("cheats"), None, "{saved}");
    assert_eq!(saved["extra"]["note"].as_str(), Some("hi"));
}

#[test]
fn on_change_fires_for_script_and_menu_changes_with_prefix_filter() {
    let f = fixture(
        r#"
        seen = {}
        fablex.config.on_change("cheats", function(key, value, old, source)
            seen[#seen + 1] = key .. "=" .. tostring(value) .. " from " .. source
                .. " was " .. tostring(old)
        end)
        keys_seen = 0
        fablex.config.on_change("keys", function() keys_seen = keys_seen + 1 end)
        fablex.config.set("cheats.enabled", false)
        fablex.config.set("cheats.enabled", false) -- no change, no event
        function report() return table.concat(seen, ";") .. "|" .. keys_seen end
    "#,
    );
    let stored = f
        .host
        .set_mod_config_value(
            "cheaty",
            "cheats.mode",
            json!("hard"),
            ConfigChangeSource::Menu,
        )
        .unwrap();
    assert_eq!(stored, json!("hard"));
    f.host
        .set_mod_config_value(
            "cheaty",
            "keys.toggle",
            json!({"key": "F9"}),
            ConfigChangeSource::Menu,
        )
        .unwrap();
    let report = f
        .host
        .call_global_in_mod("cheaty", "report", &Value::Null)
        .unwrap();
    assert_eq!(
        report,
        json!("cheats.enabled=false from script was true;cheats.mode=hard from menu was easy|1")
    );
    assert_eq!(
        f.host.mod_config("cheaty").unwrap()["keys"]["toggle"],
        json!({"key": "F9", "modifiers": []})
    );
}

#[test]
fn menu_writes_are_validated_and_unknown_mods_rejected() {
    let f = fixture("");
    let err = f
        .host
        .set_mod_config_value(
            "cheaty",
            "cheats.enabled",
            json!(3),
            ConfigChangeSource::Menu,
        )
        .unwrap_err();
    assert!(matches!(err, ConfigSetError::InvalidValue { .. }), "{err}");
    assert!(matches!(
        f.host
            .set_mod_config_value("ghost", "a", json!(1), ConfigChangeSource::Menu),
        Err(ConfigSetError::UnknownMod(_))
    ));
    let mods = f.host.mods_with_settings();
    assert_eq!(mods.len(), 1);
    assert_eq!(mods[0].mod_id, "cheaty");
    assert_eq!(mods[0].values["cheats"]["damage_scale"], json!(1.0));
}

#[test]
fn other_mods_can_listen_to_config_changed_and_reload_emits_diffs() {
    let f = fixture(
        r#"
        function do_reload() return fablex.config.reload() end
    "#,
    );
    let tmp = TempDir::new().unwrap();
    load(
        &f.host,
        "watcher",
        &format!(
            r#"
            fablex.events.on("{CONFIG_CHANGED_TOPIC}", function(p)
                fablex.cosave.set("last", p)
            end)
            function last() return fablex.cosave.get("last") end
        "#
        ),
        tmp.path(),
    );

    // Simulate a player editing the override file outside the game, then reloading.
    std::fs::create_dir_all(&f.override_dir).unwrap();
    std::fs::write(
        f.override_dir.join("cheaty.toml"),
        "[cheats]\ndamage_scale = 2.0\n",
    )
    .unwrap();
    assert_eq!(
        f.host
            .call_global_in_mod("cheaty", "do_reload", &Value::Null)
            .unwrap(),
        json!(true)
    );
    let last = f
        .host
        .call_global_in_mod("watcher", "last", &Value::Null)
        .unwrap();
    assert_eq!(
        last,
        json!({
            "mod_id": "cheaty",
            "key": "cheats.damage_scale",
            "value": 2.0,
            "old_value": 1.0,
            "source": "reload"
        })
    );
}

/// Settings are written by a background thread in the game; this is that setup.
fn debounced_fixture(script: &str) -> Fixture {
    let f = fixture(script);
    f.host
        .enable_debounced_config_writes(Duration::from_millis(20));
    f
}

fn set_scale(f: &Fixture, value: f64) -> Value {
    f.host
        .set_mod_config_value(
            "cheaty",
            "cheats.damage_scale",
            json!(value),
            ConfigChangeSource::Menu,
        )
        .unwrap()
}

#[test]
fn a_value_that_keeps_changing_is_still_saved() {
    let f = debounced_fixture("");
    let file = f.override_dir.join("cheaty.toml");
    let start = Instant::now();
    let mut n = 0;
    // Never 20 ms without a change, so a wait that restarts with every change never ends.
    while !file.exists() {
        assert!(start.elapsed() < Duration::from_secs(20), "never saved");
        n += 1;
        set_scale(&f, if n % 2 == 0 { 1.5 } else { 2.0 });
        std::thread::sleep(Duration::from_millis(2));
    }
    set_scale(&f, 3.0);
    f.host.flush_config_writes();
    assert_eq!(
        override_file(&f)["cheats"]["damage_scale"].as_float(),
        Some(3.0)
    );
}

#[test]
fn reload_keeps_a_change_that_is_not_on_disk_yet() {
    let f = debounced_fixture(
        r#"
        function set_and_reload()
            fablex.config.set("cheats.damage_scale", 2.5)
            fablex.config.reload()
            return fablex.config.get("cheats.damage_scale")
        end
        "#,
    );
    let kept = f
        .host
        .call_global_in_mod("cheaty", "set_and_reload", &Value::Null)
        .unwrap();
    assert_eq!(kept, json!(2.5));

    set_scale(&f, 3.0);
    assert_eq!(f.host.reload_mod_config("cheaty").unwrap(), 0);
    assert_eq!(
        f.host.mod_config("cheaty").unwrap()["cheats"]["damage_scale"],
        json!(3.0)
    );
}

#[test]
fn a_change_stays_in_use_when_it_cannot_be_saved() {
    let f = debounced_fixture("");
    // A file where the folder should be: no write can succeed.
    std::fs::write(&f.override_dir, "in the way").unwrap();
    assert_eq!(set_scale(&f, 2.0), json!(2.0));
    f.host.flush_config_writes();
    assert_eq!(
        f.host.mod_config("cheaty").unwrap()["cheats"]["damage_scale"],
        json!(2.0)
    );

    std::fs::remove_file(&f.override_dir).unwrap();
    set_scale(&f, 2.5);
    f.host.flush_config_writes();
    assert_eq!(
        override_file(&f)["cheats"]["damage_scale"].as_float(),
        Some(2.5)
    );
}
