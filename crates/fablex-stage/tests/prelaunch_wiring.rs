//! Runtime integration tests for PR 1 pre-launch wiring fixes:
//! - Stage 0 `NoticeQueue` receives `FX-W431` asset-breaker refusals.
//! - Live `FlightChunkWriter` populates `_runtime/flight/chunk_*.jsonl` with session, frame, and lifecycle records.
//! - `AssetStrikes::record_clean_session()` resets non-disabled crash streaks on clean exit/shutdown.
//! - Recon report (`recon_report.json`) is written when `[fablex] recon = true`.

use std::fs;

use fablex_core::asset_breaker::{AssetStrikeEntry, AssetStrikes};
use fablex_core::flight_recorder::collect_flight_chunks;
use fablex_core::{boot_stage0, boot_stage1, notice_history, shutdown_runtime, tick_runtime};

#[test]
fn prelaunch_runtime_wiring_end_to_end() {
    let handle = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            test_stage0_notice_queue_surfaces_fx_w431();
            test_flight_chunks_recon_and_asset_strikes_clean_session();
        })
        .unwrap();
    handle.join().unwrap();
}

fn test_stage0_notice_queue_surfaces_fx_w431() {
    let tmp = tempfile::tempdir().unwrap();
    let mods_dir = tmp.path().join("FableExtMods");
    let bad_mod = mods_dir.join("bad_bxml_mod");
    fs::create_dir_all(mods_dir.join("_config")).unwrap();
    fs::create_dir_all(bad_mod.join("assets").join("data")).unwrap();
    fs::write(
        mods_dir.join("_config/fablex.toml"),
        "[boot]\nstage1_fallback_seconds = 0\n",
    )
    .unwrap();
    fs::write(
        bad_mod.join("manifest.json"),
        r#"{
          "schema_version": 1,
          "mod_id": "bad_bxml_mod",
          "name": "Bad BXML Mod",
          "version": "1.0.0",
          "tiers": { "assets": true }
        }"#,
    )
    .unwrap();
    // Write non-BXML bytes masquerading as a `.bxml` asset so Stage 0 asset validation refuses it.
    fs::write(bad_mod.join("assets/data/items.bxml"), b"NOT_BXML_GARBAGE").unwrap();

    let _ = shutdown_runtime();
    boot_stage0(Some(&mods_dir)).unwrap();
    let notices = notice_history();
    assert!(
        notices
            .iter()
            .any(|n| n.code == "FX-W431" && n.mod_id.as_deref() == Some("bad_bxml_mod")),
        "expected Stage 0 FX-W431 notice in NoticeQueue, got: {notices:?}"
    );
    let _ = shutdown_runtime();
}

fn test_flight_chunks_recon_and_asset_strikes_clean_session() {
    let tmp = tempfile::tempdir().unwrap();
    let mods_dir = tmp.path().join("FableExtMods");
    fs::create_dir_all(mods_dir.join("_config")).unwrap();
    fs::write(
        mods_dir.join("_config/fablex.toml"),
        "[boot]\nstage1_fallback_seconds = 0\n\n[fablex]\nrecon = true\n",
    )
    .unwrap();

    // Seed one non-disabled strike streak (1 crash) and one disabled asset (3 crashes).
    let mut strikes = AssetStrikes::default();
    strikes.files.insert(
        "textures/one_strike.dds".to_owned(),
        AssetStrikeEntry {
            vpath: "textures/one_strike.dds".to_owned(),
            mod_id: "tex_a".to_owned(),
            digest: "aaa".to_owned(),
            consecutive_crashes: 1,
            disabled: false,
            last_bundle: None,
        },
    );
    strikes.files.insert(
        "textures/already_disabled.dds".to_owned(),
        AssetStrikeEntry {
            vpath: "textures/already_disabled.dds".to_owned(),
            mod_id: "tex_b".to_owned(),
            digest: "bbb".to_owned(),
            consecutive_crashes: 3,
            disabled: true,
            last_bundle: None,
        },
    );
    strikes.save(&mods_dir).unwrap();

    let _ = shutdown_runtime();
    boot_stage0(Some(&mods_dir)).unwrap();
    boot_stage1().unwrap();
    tick_runtime(1.0 / 60.0);
    tick_runtime(1.0 / 60.0);
    let _ = shutdown_runtime();

    // 1. Flight chunks were written to `_runtime/flight/chunk_*.jsonl`.
    let chunks = collect_flight_chunks(&mods_dir.join("_runtime"));
    assert!(
        !chunks.is_empty(),
        "expected at least one flight chunk under _runtime/flight"
    );
    let combined = String::from_utf8_lossy(&chunks[0].1);
    assert!(
        combined.contains("\"session_header\""),
        "missing session_header:\n{combined}"
    );
    assert!(
        combined.contains("\"on_init\""),
        "missing on_init:\n{combined}"
    );
    assert!(combined.contains("\"frame\""), "missing frame:\n{combined}");
    assert!(
        combined.contains("\"on_shutdown\""),
        "missing on_shutdown:\n{combined}"
    );

    // 2. Non-disabled strike streak was reset on clean session shutdown; disabled entry stayed disabled.
    let reloaded = AssetStrikes::load(&mods_dir);
    assert_eq!(
        reloaded.files["textures/one_strike.dds"].consecutive_crashes,
        0
    );
    assert!(reloaded.files["textures/already_disabled.dds"].disabled);
    assert_eq!(
        reloaded.files["textures/already_disabled.dds"].consecutive_crashes,
        3
    );

    // 3. Recon report exists under `_runtime/logs/recon_report.json`.
    assert!(
        mods_dir.join("_runtime/logs/recon_report.json").is_file(),
        "expected recon_report.json to be written when recon = true"
    );
}
