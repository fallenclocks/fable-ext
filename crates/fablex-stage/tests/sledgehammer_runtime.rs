//! A runtime boot (no game) with `[core] runtime = "sledgehammer"`: Stage 0 publishes the
//! runtime for the hook registry and native plugin guards, logs it in `FX-I001`, logs no
//! `FX-W004`, and Stage 1 ticks as on the default runtime. Its own test binary, because
//! the active runtime is process-wide.

use std::fs;

use fablex_abi::FablexStatus;
use fablex_core::core_runtime::active;
use fablex_core::{boot_stage0, shutdown_runtime, tick_runtime, CoreRuntime};

#[test]
fn boots_and_ticks_on_sledgehammer() {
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
        "[boot]\nstage1_fallback_seconds = 0\n[core]\nruntime = \"sledgehammer\"\n",
    )
    .unwrap();

    let _ = shutdown_runtime();
    assert_eq!(active(), CoreRuntime::Fablex);
    boot_stage0(Some(&mods_dir)).unwrap();
    assert_eq!(active(), CoreRuntime::Sledgehammer);

    let log = fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
    let boot = log
        .lines()
        .find(|l| l.contains("\"FX-I001\""))
        .unwrap_or_else(|| panic!("no FX-I001 line:\n{log}"));
    assert!(boot.contains("\"runtime\":\"sledgehammer\""), "{boot}");
    assert!(!log.contains("\"FX-W004\""), "{log}");

    assert_eq!(tick_runtime(1.0 / 60.0), FablexStatus::Ok);
    assert_eq!(tick_runtime(1.0 / 60.0), FablexStatus::Ok);
    let _ = shutdown_runtime();
}
