//! Runs the `gameplay` self-test scenario inside a real runtime boot with the shipped test
//! mods, on a build FableExt knows nothing about: the usual state of a stand-in game.

use std::fs;
use std::path::Path;

use fablex_abi::FablexStatus;
use fablex_core::bench::{CANARY_FILE, CATALOGUE_PATH, REPORT_FILE};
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

#[test]
fn unknown_game_ends_with_not_mapped_reports() {
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap();
}

fn run() {
    let bench = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/bench-mods");
    let tmp = tempfile::tempdir().unwrap();
    let mods = tmp.path().join("FableExtMods");
    for m in ["bench_vitals", "bench_items", "bench_files"] {
        copy_dir(&bench.join(m), &mods.join(m));
    }
    fs::create_dir_all(mods.join("_config")).unwrap();
    fs::create_dir_all(mods.join("_selftest")).unwrap();
    fs::copy(bench.join("catalogue.toml"), mods.join(CATALOGUE_PATH)).unwrap();
    fs::write(
        mods.join("_config/fablex.toml"),
        "[boot]\nstage1_fallback_seconds = 0\n[selftest]\nenabled = true\n",
    )
    .unwrap();
    fs::write(
        mods.join("_selftest/plan.json"),
        r#"{"nonce":"it","scenario":"gameplay","throwaway_save":true}"#,
    )
    .unwrap();

    let _ = shutdown_runtime();
    boot_stage0(Some(&mods)).unwrap();
    let out = mods.join("_runtime/selftest");
    for frame in 0..1000 {
        assert_eq!(tick_runtime(1.0 / 60.0), FablexStatus::Ok);
        if frame == 20 {
            assert_eq!(notify_world_ready(), FablexStatus::Ok);
        }
        if out.join(CANARY_FILE).exists() {
            break;
        }
    }
    let _ = shutdown_runtime();

    let read = |name: &str| -> Value {
        serde_json::from_str(&fs::read_to_string(out.join(name)).unwrap()).unwrap()
    };
    let report = read(REPORT_FILE);
    let checks = report["checks"].as_array().unwrap();
    assert_eq!(checks.len(), 104, "{report}");
    for check in checks {
        // FableExt's own cost needs nothing from the game.
        let expected = if check["id"] == "load.frame_cost" {
            "PASS"
        } else {
            "NOT_MAPPED"
        };
        assert_eq!(check["status"], expected, "{report}");
    }
    let cost = &report["frame_cost"];
    let ms = |part: &str| cost[part]["median_ms"].as_f64().unwrap();
    assert!(ms("fablex") > 0.0 && ms("fablex") >= ms("lua"), "{cost}");
    assert!(ms("frame") >= ms("fablex"), "{cost}");
    assert_eq!(report["origin"], "stand_in");
    let canary = read(CANARY_FILE);
    assert_eq!(canary["passed"], false);
    assert_eq!(canary["origin"], "stand_in");
    let lines = fs::read_to_string(out.join("results.jsonl")).unwrap();
    assert!(lines.contains("\"type\":\"done\""), "{lines}");
}
