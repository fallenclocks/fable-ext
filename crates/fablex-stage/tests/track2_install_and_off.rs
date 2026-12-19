//! Runtime integration tests for `#286`: player on/off switch state (`_config/fablex_mods.json`),
//! `FX-I011`, `"installed but switched off"` dependency diagnostics, `running.lock` lifecycle,
//! and co-save data preservation past `orphan_keep_saves` when a mod is switched off.

use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use fablex_core::{
    boot_stage0, boot_stage1, flush_cosave_writes, notify_game_loaded, notify_game_saved,
    shutdown_runtime, tick_runtime,
};
use fablex_install::{is_game_running, mods_state_path, set_mod_enabled};
use fablex_sdk::cosave::cosave_path_for_save;
use fablex_sdk::CoSaveStore;
use tempfile::TempDir;

static RUNTIME_SERIAL: Mutex<()> = Mutex::new(());

fn write_lua_mod(mods_dir: &Path, mod_id: &str, deps: &[(&str, &str)], lua_source: &str) {
    let dir = mods_dir.join(mod_id);
    fs::create_dir_all(dir.join("scripts")).unwrap();
    let deps_map: serde_json::Map<String, serde_json::Value> = deps
        .iter()
        .map(|(k, v)| ((*k).to_owned(), serde_json::Value::String((*v).to_owned())))
        .collect();
    let manifest = serde_json::json!({
        "schema_version": 1,
        "mod_id": mod_id,
        "name": mod_id,
        "version": "1.0.0",
        "author": "Test",
        "dependencies": deps_map,
        "tiers": { "scripts": ["scripts/main.lua"] }
    });
    fs::write(
        dir.join("manifest.json"),
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();
    fs::write(dir.join("scripts/main.lua"), lua_source).unwrap();
}

fn read_runtime_log(mods_dir: &Path) -> String {
    fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap_or_default()
}

#[test]
fn player_off_mod_emits_fx_i011_reports_switched_off_and_preserves_cosave_past_orphan_limit() {
    let _serial = RUNTIME_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = TempDir::new().unwrap();
    let mods_dir = tmp.path().join("FableExtMods");
    fs::create_dir_all(&mods_dir).unwrap();

    // Mod A writes a persistent co-save value on save.
    write_lua_mod(
        &mods_dir,
        "mod_a",
        &[],
        r#"
function on_save()
    fablex.cosave.set("progress", 42)
end
"#,
    );
    // Mod B requires Mod A.
    write_lua_mod(
        &mods_dir,
        "mod_b",
        &[("mod_a", "^1.0.0")],
        "function on_tick() end\n",
    );
    // Hand-copied Mod C (never in fablex_mods.json) must always load.
    write_lua_mod(&mods_dir, "mod_c", &[], "function on_tick() end\n");

    let save_path = tmp.path().join("slot0.sav");
    fs::write(&save_path, b"save-v0").unwrap();

    // Session 1: all mods ON -> save once so mod_a writes co-save data.
    boot_stage0(Some(&mods_dir)).expect("stage0 #1");
    assert!(
        is_game_running(&mods_dir),
        "running.lock must be held during runtime"
    );
    boot_stage1().expect("stage1 #1");
    tick_runtime(0.016);

    notify_game_saved(&save_path).expect("notify_game_saved");
    tick_runtime(0.016);
    assert!(flush_cosave_writes(Duration::from_secs(5)));
    shutdown_runtime();
    assert!(
        !is_game_running(&mods_dir),
        "running.lock must be released after shutdown"
    );

    let sidecar = cosave_path_for_save(&save_path);
    let initial_store = CoSaveStore::load_from_file(&sidecar).expect("initial cosave");
    assert!(initial_store.mod_global_bytes("mod_a") > 0);

    // Switch mod_a OFF in _config/fablex_mods.json.
    set_mod_enabled(&mods_dir, "mod_a", false).expect("switch mod_a off");

    // Session 2: boot with mod_a off -> load save -> save 25 times (> default orphan_keep_saves 20!).
    boot_stage0(Some(&mods_dir)).expect("stage0 #2");
    boot_stage1().expect("stage1 #2");
    tick_runtime(0.016);

    let active = fablex_core::runtime::active_script_host().expect("script host");
    let loaded = active.loaded_mod_ids();
    assert!(
        !loaded.iter().any(|m| m == "mod_a"),
        "mod_a must NOT load when switched off"
    );
    assert!(
        !loaded.iter().any(|m| m == "mod_b"),
        "mod_b depends on switched-off mod_a"
    );
    assert!(
        loaded.iter().any(|m| m == "mod_c"),
        "hand-copied mod_c must still load"
    );

    notify_game_loaded(&save_path).expect("notify_game_loaded");
    tick_runtime(0.016);

    for i in 1..=25u32 {
        fs::write(&save_path, format!("save-v{i}")).unwrap();
        notify_game_saved(&save_path).expect("notify_game_saved loop");
        tick_runtime(0.016);
        assert!(flush_cosave_writes(Duration::from_secs(5)));
    }

    shutdown_runtime();

    // Verify log contents:
    // 1. FX-I011 emitted for mod_a (NOT FX-E407 for mod_a).
    // 2. FX-E102 for mod_b mentions "installed but switched off".
    let log = read_runtime_log(&mods_dir);
    let mut saw_i011_a = false;
    let mut saw_e407_a = false;
    let mut saw_switched_off_dep = false;
    for line in log.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let code = v.get("code").and_then(|c| c.as_str()).unwrap_or("");
        let mod_id = v.get("mod_id").and_then(|m| m.as_str()).unwrap_or("");
        let msg = v.get("message").and_then(|m| m.as_str()).unwrap_or("");
        if code == "FX-I011" && mod_id == "mod_a" {
            saw_i011_a = true;
        }
        if code == "FX-E407" && mod_id == "mod_a" {
            saw_e407_a = true;
        }
        let has_e102 = code == "FX-E102"
            || v.get("cause_codes")
                .and_then(|c| c.as_array())
                .is_some_and(|arr| arr.iter().any(|x| x.as_str() == Some("FX-E102")));
        if has_e102 && msg.contains("installed but switched off") {
            saw_switched_off_dep = true;
        }
    }
    assert!(saw_i011_a, "expected FX-I011 for mod_a in log:\n{log}");
    assert!(!saw_e407_a, "mod_a must NOT be logged as FX-E407:\n{log}");
    assert!(
        saw_switched_off_dep,
        "expected FX-E102 'switched off' message for mod_b in log:\n{log}"
    );

    // After 25 saves (> default 20 orphan_keep_saves), mod_a's co-save data MUST still be intact!
    let final_store = CoSaveStore::load_from_file(&sidecar).expect("final cosave");
    assert!(
        final_store.mod_global_bytes("mod_a") > 0,
        "switched-off mod_a co-save data must be preserved past orphan_keep_saves"
    );
}

#[test]
fn unknown_id_unknown_key_and_truncated_mods_state_boot_cleanly() {
    let _serial = RUNTIME_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = TempDir::new().unwrap();
    let mods_dir = tmp.path().join("FableExtMods");
    fs::create_dir_all(mods_dir.join("_config")).unwrap();
    write_lua_mod(&mods_dir, "ok_mod", &[], "function on_tick() end\n");

    // Case 1: unknown ID + unknown key -> boots cleanly without warning.
    fs::write(
        mods_state_path(&mods_dir),
        r#"{ "schema_version": 1, "off": ["nonexistent_mod"], "extra_key": 123 }"#,
    )
    .unwrap();
    boot_stage0(Some(&mods_dir)).expect("stage0 unknown key");
    boot_stage1().expect("stage1 unknown key");
    let active = fablex_core::runtime::active_script_host().unwrap();
    assert!(active.loaded_mod_ids().iter().any(|m| m == "ok_mod"));
    shutdown_runtime();
    let log1 = read_runtime_log(&mods_dir);
    assert!(
        !log1.contains("\"component\":\"fablex-install\""),
        "unknown key/id should not warn:\n{log1}"
    );

    // Case 2: truncated/corrupt JSON -> boots cleanly WITH warning and loads ok_mod.
    fs::write(
        mods_state_path(&mods_dir),
        r#"{ "schema_version": 1, "off": ["#,
    )
    .unwrap();
    boot_stage0(Some(&mods_dir)).expect("stage0 truncated");
    boot_stage1().expect("stage1 truncated");
    let active = fablex_core::runtime::active_script_host().unwrap();
    assert!(active.loaded_mod_ids().iter().any(|m| m == "ok_mod"));
    shutdown_runtime();
    let log2 = read_runtime_log(&mods_dir);
    assert!(
        log2.contains("\"component\":\"fablex-install\"") && log2.contains("\"level\":\"warn\""),
        "truncated state file must log a warning:\n{log2}"
    );
}
