//! Runs the self-test runner inside a real runtime boot with the shipped test mods,
//! driving frames by hand (no game). The native plugin is not built here; its cases are
//! left out of the plan.

use std::fs;
use std::path::{Path, PathBuf};

use fablex_abi::FablexStatus;
use fablex_core::{boot_stage0, notify_world_ready, shutdown_runtime, tick_runtime};
use serde_json::Value;

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let dst = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &dst);
        } else {
            fs::copy(entry.path(), dst).unwrap();
        }
    }
}

fn test_mods_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/selftest/mods")
}

fn results(mods_dir: &Path) -> Vec<Value> {
    fs::read_to_string(mods_dir.join("_runtime/selftest/results.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn final_status(lines: &[Value], id: &str) -> Option<String> {
    lines
        .iter()
        .filter(|l| l["type"] == "case" && l["id"] == id && l["status"] != "started")
        .map(|l| l["status"].as_str().unwrap().to_owned())
        .next()
}

#[test]
fn selftest_runs_inside_runtime_with_test_mods() {
    let handle = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(run)
        .unwrap();
    handle.join().unwrap();
}

fn run() {
    let tmp = tempfile::tempdir().unwrap();
    let mods_dir = tmp.path().join("FableExtMods");
    for m in [
        "fablex_selftest_lua",
        "fablex_selftest_broken",
        "fablex_selftest_needs_id",
        "fablex_selftest_lua_addr",
        "fablex_selftest_lua_call",
    ] {
        copy_dir(&test_mods_dir().join(m), &mods_dir.join(m));
    }
    fs::create_dir_all(mods_dir.join("_config")).unwrap();
    fs::create_dir_all(mods_dir.join("_selftest")).unwrap();
    fs::write(
        mods_dir.join("_config/fablex.toml"),
        "[boot]\nstage1_fallback_seconds = 0\n[dev]\nhot_reload = true\n[selftest]\nenabled = true\n[ui]\noverlay_enabled = false\n",
    )
    .unwrap();
    let plan = serde_json::json!({
        "nonce": "it-nonce",
        "scenario": "full",
        "cases": [
            "boot.stage0", "boot.broken_mod_isolated", "addr.missing_id_disables_mod",
            "addr.table_loaded", "canary.runtime",
            "frame.ticking", "mods.lua_active",
            "lua.boot", "lua.on_init", "lua.events", "lua.config", "lua.cosave_memory",
            "lua.interop", "lua.cosave_actor", "lua.tick", "lua.addr", "lua.addr_call",
            "lua.hook_threads", "lua.error_contained", "canary.lua",
            "world.ready", "lua.world_ready", "cosave.disk_roundtrip", "domains.contract",
            "hotreload.lua", "console.window", "console.lua", "console.capture",
            "explorer.index"
        ],
        "budgets": { "live_frames": 3000, "world_ready_frames": 3000, "world_case_frames": 3000,
                     "hot_reload_frames": 3000, "tick_sample_frames": 30 }
    });
    fs::write(mods_dir.join("_selftest/plan.json"), plan.to_string()).unwrap();

    let _ = shutdown_runtime();
    boot_stage0(Some(&mods_dir)).unwrap();
    // The hot-reload watcher polls; give it real time between ticks.
    let mut done = false;
    for frame in 0..2400u32 {
        assert_eq!(tick_runtime(1.0 / 60.0), FablexStatus::Ok);
        if frame == 200 {
            assert_eq!(notify_world_ready(), FablexStatus::Ok);
        }
        if frame % 20 == 0 && results(&mods_dir).iter().any(|l| l["type"] == "done") {
            done = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let lines = results(&mods_dir);
    let _ = shutdown_runtime();
    let dump = lines
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(done, "self-test never finished:\n{dump}");
    assert!(lines.iter().all(|l| l["nonce"] == "it-nonce"));

    for id in [
        "boot.stage0",
        "boot.broken_mod_isolated",
        "addr.missing_id_disables_mod",
        "mods.lua_active",
        "lua.boot",
        "lua.on_init",
        "lua.events",
        "lua.config",
        "lua.cosave_memory",
        "lua.interop",
        "lua.cosave_actor",
        "lua.tick",
        "lua.error_contained",
        "world.ready",
        "lua.world_ready",
        "cosave.disk_roundtrip",
        "hotreload.lua",
    ] {
        assert_eq!(
            final_status(&lines, id).as_deref(),
            Some("PASS"),
            "{id}:\n{dump}"
        );
    }
    // No game, so no Present: ticks are driven by hand here.
    for id in ["canary.runtime", "canary.lua", "frame.ticking"] {
        assert_eq!(
            final_status(&lines, id).as_deref(),
            Some("FAIL"),
            "{id}:\n{dump}"
        );
    }
    // No game image off Windows (SKIP); on Windows the test EXE is indexed, and a Rust EXE may
    // have no MSVC RTTI (SKIP) or a few CRT classes (PASS). It must never FAIL.
    let explorer = final_status(&lines, "explorer.index");
    assert!(
        matches!(explorer.as_deref(), Some("SKIP" | "PASS")),
        "explorer.index: {explorer:?}\n{dump}"
    );
    // The overlay is off here, so the console cases say so instead of failing.
    for id in ["console.window", "console.lua", "console.capture"] {
        assert_eq!(
            final_status(&lines, id).as_deref(),
            Some("SKIP"),
            "{id}:\n{dump}"
        );
    }
    for id in [
        "addr.table_loaded",
        "lua.addr",
        "lua.addr_call",
        "lua.hook_threads",
        "domains.contract",
    ] {
        assert_eq!(
            final_status(&lines, id).as_deref(),
            Some("SKIP"),
            "{id}:\n{dump}"
        );
    }
}
