//! A runtime boot (no game) with `[core] runtime = "sledgehammer"`: Stage 0 publishes the
//! runtime for the hook registry and native plugin guards, logs it in `FX-I001`, logs no
//! `FX-W004`, and Stage 1 ticks as on the default runtime. Its own test binary, because
//! the active runtime is process-wide.

use std::fs;

use fablex_abi::FablexStatus;
use fablex_core::boot::TickSource;
use fablex_core::core_runtime::active;
use fablex_core::runtime::{on_tick_from_source, set_active_tick_source};
use fablex_core::sledgehammer_boot;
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
    assert_eq!(active(), CoreRuntime::default());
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

    // Verify TickSource::GameUpdate triggers Stage 1 with `"trigger":"game_update"` (parity
    // with the `fablex` runtime) and that the ExitProcess callback transitions StagedBoot to
    // `NotBooted` via `on_process_exit()`.
    let tmp2 = tempfile::tempdir().unwrap();
    let mods_dir2 = tmp2.path().join("FableExtMods");
    fs::create_dir_all(mods_dir2.join("_config")).unwrap();
    fs::write(
        mods_dir2.join("_config/fablex.toml"),
        "[boot]\nstage1_fallback_seconds = 0\n[core]\nruntime = \"sledgehammer\"\n",
    )
    .unwrap();

    boot_stage0(Some(&mods_dir2)).unwrap();
    set_active_tick_source(TickSource::GameUpdate);
    assert!(on_tick_from_source(TickSource::GameUpdate, 1.0 / 60.0));
    set_active_tick_source(TickSource::Present);

    let log2 = fs::read_to_string(mods_dir2.join("_runtime/logs/fablex.jsonl")).unwrap();
    let stage1 = log2
        .lines()
        .find(|l| l.contains("\"FX-I003\""))
        .unwrap_or_else(|| panic!("no FX-I003 line:\n{log2}"));
    assert!(
        stage1.contains("\"trigger\":\"game_update\""),
        "expected game_update Stage 1 trigger on sledgehammer runtime, got: {stage1}"
    );

    assert_eq!(
        sledgehammer_boot::stage(),
        Some(sledgehammer_rt::BootStage::Running)
    );
    forzatech_bridge::frame::on_process_exit();
    assert_eq!(
        sledgehammer_boot::stage(),
        Some(sledgehammer_rt::BootStage::NotBooted)
    );
    let _ = shutdown_runtime();
}
