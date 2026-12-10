//! The in-game console inside a real runtime boot (no game): the window is registered
//! with the configured toggle key at Stage 0, and a line typed into it runs as Lua on the
//! next tick once Stage 1 has attached the console.

use std::fs;

use fablex_abi::FablexStatus;
use fablex_core::console_window::{is_attached, queue_submit, snapshot_text};
use fablex_core::{boot_stage0, shutdown_runtime, tick_runtime};

#[test]
fn console_registers_with_configured_key_and_runs_lua() {
    let handle = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(run)
        .unwrap();
    handle.join().unwrap();
}

fn run() {
    let tmp = tempfile::tempdir().unwrap();
    let mods_dir = tmp.path().join("FableExtMods");
    fs::create_dir_all(mods_dir.join("_config")).unwrap();
    fs::write(
        mods_dir.join("_config/fablex.toml"),
        "[boot]\nstage1_fallback_seconds = 0\n[ui]\noverlay_enabled = true\nconsole_hotkey = \"ctrl+F1\"\n",
    )
    .unwrap();

    let _ = shutdown_runtime();
    boot_stage0(Some(&mods_dir)).unwrap();
    let log = fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
    let ready = log
        .lines()
        .find(|l| l.contains("\"FX-I050\""))
        .unwrap_or_else(|| panic!("no FX-I050 line:\n{log}"));
    assert!(ready.contains("\"hotkey\":\"Ctrl+F1\""), "{ready}");

    assert_eq!(tick_runtime(1.0 / 60.0), FablexStatus::Ok);
    assert!(is_attached(), "Stage 1 should attach the console");
    queue_submit("return 6*7");
    assert_eq!(tick_runtime(1.0 / 60.0), FablexStatus::Ok);
    let text = snapshot_text();
    let _ = shutdown_runtime();
    assert!(text.iter().any(|l| l == "> return 6*7"), "{text:?}");
    assert!(text.iter().any(|l| l.trim() == "42"), "{text:?}");
    assert!(!is_attached(), "shutdown detaches the console");
}
