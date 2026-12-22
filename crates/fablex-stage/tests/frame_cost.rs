//! What FableExt itself costs per frame (`#283`): the median and 99th percentile of one runtime
//! tick, with mods that do nothing, checked against a budget.
//!
//! Boots the real runtime without a game and drives [`tick_runtime`], the call the game's frame
//! hook makes. Work that needs a real renderer (the hook itself, the overlay) is not included.
//! The budgets are published in `docs/src/content/docs/reference/performance-budget.md`.
//!
//! ```text
//! cargo test --release -p fablex-stage --test frame_cost -- --ignored --nocapture
//! ```

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use fablex_abi::FablexStatus;
use fablex_core::{
    active_script_host, boot_stage0, boot_stage1, disabled_mods, shutdown_runtime, tick_runtime,
};

/// Frames before measuring. The runtime does extra work on its first 120.
const WARMUP: usize = 200;
/// Measured frames: enough that the 99th percentile is not decided by one or two of them.
const FRAMES: usize = 3_000;

struct Case {
    name: &'static str,
    lua_mods: usize,
    native_mods: usize,
    script: &'static str,
    /// Highest accepted median and 99th percentile, in microseconds.
    budget: (f64, f64),
}

const IDLE: &str = "local loaded = true\n";

const CASES: &[Case] = &[
    Case {
        name: "no mods",
        lua_mods: 0,
        native_mods: 0,
        script: IDLE,
        budget: (50.0, 250.0),
    },
    Case {
        name: "10 idle Lua mods, 2 native",
        lua_mods: 10,
        native_mods: 2,
        script: IDLE,
        budget: (150.0, 600.0),
    },
    Case {
        name: "50 idle Lua mods, 4 native",
        lua_mods: 50,
        native_mods: 4,
        script: IDLE,
        budget: (300.0, 1_200.0),
    },
    Case {
        name: "an event nobody listens to",
        lua_mods: 1,
        native_mods: 0,
        script: "function on_tick(dt) fablex.events.emit('bench.nobody', {}) end\n",
        budget: (100.0, 500.0),
    },
    Case {
        name: "300 waiting timers",
        lua_mods: 10,
        native_mods: 0,
        script: "for i = 1, 30 do fablex.after(3600 + i, function() end) end\n",
        budget: (100.0, 500.0),
    },
    Case {
        name: "one log line per frame",
        lua_mods: 1,
        native_mods: 0,
        script: "function on_tick(dt) fablex.log.info('tick') end\n",
        budget: (250.0, 1_000.0),
    },
    Case {
        name: "one settings write per frame",
        lua_mods: 1,
        native_mods: 0,
        script: "local n = 0\nfunction on_tick(dt) n = n + 1 fablex.config.set('counter', n) end\n",
        budget: (150.0, 600.0),
    },
];

/// Value at `pct` (`0.0..=1.0`) of `samples`, in microseconds.
fn percentile(samples: &mut [Duration], pct: f64) -> f64 {
    samples.sort_unstable();
    let at = ((samples.len() - 1) as f64 * pct).round() as usize;
    samples[at].as_secs_f64() * 1e6
}

fn within(budget: (f64, f64), measured: (f64, f64)) -> bool {
    measured.0 <= budget.0 && measured.1 <= budget.1
}

fn write_mod(mods_dir: &Path, id: &str, tiers: serde_json::Value) -> PathBuf {
    let dir = mods_dir.join(id);
    fs::create_dir_all(dir.join("scripts")).unwrap();
    fs::create_dir_all(dir.join("plugins")).unwrap();
    let manifest = serde_json::json!({
        "schema_version": 1, "mod_id": id, "name": id, "version": "1.0.0", "author": "Test",
        "abi_version": format!("{}.{}", fablex_abi::FABLEX_ABI_MAJOR, fablex_abi::FABLEX_ABI_MINOR),
        "tiers": tiers,
    });
    fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
    dir
}

/// A native plugin whose `on_tick` returns at once, built with the C compiler against the
/// shipped header.
fn build_idle_plugin(mods_dir: &Path, id: &str) {
    let dir = write_mod(
        mods_dir,
        id,
        serde_json::json!({ "plugins": ["plugins/idle.dll"] }),
    );
    let source = dir.join("idle.c");
    fs::write(
        &source,
        format!(
            r#"#include "fablex_sdk.h"
static FablexStatus on_tick(void *ctx, float dt) {{ (void)ctx; (void)dt; return FablexStatus_Ok; }}
FablexStatus fablex_plugin_entry(const struct FablexHostApi *host, struct FablexPluginVTable *vt) {{
    (void)host;
    struct FablexPluginVTable v = {{0}};
    v.struct_size = sizeof v;
    v.abi_major = {};
    v.abi_minor = {};
    v.on_tick = on_tick;
    *vt = v;
    return FablexStatus_Ok;
}}
"#,
            fablex_abi::FABLEX_ABI_MAJOR,
            fablex_abi::FABLEX_ABI_MINOR
        ),
    )
    .unwrap();
    let out = Command::new("cc")
        .args(["-shared", "-fPIC", "-O2", "-I"])
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk-types"))
        .arg(&source)
        .arg("-o")
        .arg(dir.join("plugins/idle.dll"))
        .output()
        .expect("run cc");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Boots the runtime with the case's mods and returns the median and 99th percentile of a tick.
fn measure(case: &Case, warmup: usize, frames: usize) -> (f64, f64) {
    let tmp = tempfile::tempdir().unwrap();
    let mods_dir = tmp.path().join("FableExtMods");
    fs::create_dir_all(mods_dir.join("_config")).unwrap();
    fs::write(
        mods_dir.join("_config/fablex.toml"),
        "[boot]\nstage1_fallback_seconds = 0\n",
    )
    .unwrap();
    for i in 0..case.lua_mods {
        let dir = write_mod(
            &mods_dir,
            &format!("lua_{i}"),
            serde_json::json!({ "scripts": ["scripts/main.lua"] }),
        );
        fs::write(dir.join("scripts/main.lua"), case.script).unwrap();
        fs::write(dir.join("config.defaults.toml"), "counter = 0\n").unwrap();
    }
    for i in 0..case.native_mods {
        build_idle_plugin(&mods_dir, &format!("native_{i}"));
    }

    let _ = shutdown_runtime();
    boot_stage0(Some(&mods_dir)).unwrap();
    boot_stage1().unwrap();
    assert!(
        disabled_mods().is_empty(),
        "{}: {:?}",
        case.name,
        disabled_mods()
    );

    let dt = 1.0 / 60.0;
    let mut samples = Vec::with_capacity(frames);
    for frame in 0..warmup + frames {
        let start = Instant::now();
        let status = tick_runtime(dt);
        let elapsed = start.elapsed();
        assert_eq!(status, FablexStatus::Ok);
        if frame >= warmup {
            samples.push(elapsed);
        }
    }
    let errors = active_script_host().map(|h| h.diagnostics_since(0).0);
    let _ = shutdown_runtime();
    assert!(
        errors.as_ref().is_some_and(Vec::is_empty),
        "{}: {errors:?}",
        case.name
    );
    (
        percentile(&mut samples, 0.5),
        percentile(&mut samples, 0.99),
    )
}

/// The runtime needs a bigger stack than a test thread has.
fn on_big_stack(run: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap();
}

/// A shared machine can stall any single run, so a case fails only when three runs in a row are
/// over budget. A real regression is over budget every time.
#[test]
#[ignore = "release-mode gate, run by CI on Linux"]
fn frame_cost_stays_within_budget() {
    on_big_stack(|| {
        let mut over = Vec::new();
        println!("| Case | Median (µs) | 99th percentile (µs) | Budget |");
        for case in CASES {
            let mut result = (f64::MAX, f64::MAX);
            for _ in 0..3 {
                result = measure(case, WARMUP, FRAMES);
                if within(case.budget, result) {
                    break;
                }
            }
            println!(
                "| {} | {:.1} | {:.1} | {} / {} |",
                case.name, result.0, result.1, case.budget.0, case.budget.1
            );
            if !within(case.budget, result) {
                over.push(case.name);
            }
        }
        assert!(over.is_empty(), "over budget: {over:?}");
    });
}

/// The gate must catch a slow frame: here a mod keeps the tick busy for well over the budget.
#[test]
fn a_slow_tick_is_over_budget() {
    on_big_stack(|| {
        let slow = Case {
            name: "slow",
            lua_mods: 1,
            native_mods: 0,
            script: "function on_tick(dt) local x = 0 for i = 1, 20000 do x = x + i % 7 end end\n",
            budget: (50.0, 250.0),
        };
        let result = measure(&slow, 5, 40);
        assert!(!within(slow.budget, result), "{result:?}");
    });
}
