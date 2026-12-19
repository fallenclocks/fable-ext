//! Frame-cost benchmark suite and regression gate (`#283`, `#290`, `#291`).
//!
//! Measures FableExt's own per-frame overhead on the headless mock game (median and p99 in
//! microseconds) across seven representative workloads:
//! 1. `idle_0_mods` — 0 Lua mods, 0 native plugins (pure framework overhead)
//! 2. `idle_10_mods` — 10 idle Lua mods + 2 idle native plugins
//! 3. `idle_50_mods` — 50 idle Lua mods + 4 idle native plugins (verifies `#291` timing overhead)
//! 4. `event_no_subscribers` — 10 idle mods + 1 `event_bus.emit` per frame with zero subscribers
//! 5. `timers_300_pending` — 10 mods holding 300 pending future `fablex.after` timers
//! 6. `log_1_line_per_frame` — 1 mod emitting 1 `fablex.log.info` per frame (`#268` async log writer)
//! 7. `config_set_1_per_frame` — 1 mod calling `fablex.config.set` every frame (`#290` debounced writer)

#![allow(unsafe_code)]

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fablex_abi::{FablexPluginVTable, FablexStatus};
use fablex_bridge_api::MockEngineBridge;
use fablex_scene::{CallbackMultiplexer, ModManifest, ResolvedMod};
use fablex_script::{FrameSettings, ScriptHost, ScriptHostOptions};
use fablex_sdk::CoSaveStore;
use serde::{Deserialize, Serialize};

use crate::native_interop::NativeInteropState;
use crate::native_loader::{NativeHostContext, NativePluginManager};
use crate::native_pipelines::NativePipelineState;
use crate::native_runtime::NativeRuntimeSupport;

/// Budget configuration for one benchmark case (microseconds).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct CaseBudget {
    /// Maximum allowed median per-frame cost in microseconds.
    pub max_median_us: f64,
    /// Maximum allowed p99 per-frame cost in microseconds.
    pub max_p99_us: f64,
}

/// Measured result for one benchmark case.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchCaseResult {
    /// Stable case identifier.
    pub name: String,
    /// Human-readable description.
    pub description: String,
    /// Measured frames (after warmup).
    pub frames: usize,
    /// Median per-frame duration in microseconds.
    pub median_us: f64,
    /// 99th-percentile per-frame duration in microseconds.
    pub p99_us: f64,
    /// Stated gate budget.
    pub budget: CaseBudget,
    /// `true` when both `median_us` and `p99_us` are within budget.
    pub passed: bool,
}

/// Complete report emitted by [`run_suite`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchReport {
    /// Schema tag (`fablex.frame-bench/1`).
    pub schema: String,
    /// `true` when every case passed its budget.
    pub passed: bool,
    /// Warmup frames discarded before sampling.
    pub warmup_frames: usize,
    /// Measured frames per case.
    pub sample_frames: usize,
    /// Individual case results.
    pub cases: Vec<BenchCaseResult>,
}

/// Runtime options for [`run_suite`].
#[derive(Debug, Clone)]
pub struct BenchOptions {
    /// Warmup frames per case (default 100).
    pub warmup_frames: usize,
    /// Measured frames per case (default 400).
    pub sample_frames: usize,
    /// Optional artificial sleep injected on every tick (used by regression-gate tests).
    pub inject_sleep: Duration,
    /// Optional budget multiplier (e.g. `1.0` in release, `3.0` in debug builds).
    pub budget_scale: f64,
}

impl Default for BenchOptions {
    fn default() -> Self {
        Self {
            warmup_frames: 100,
            sample_frames: 400,
            inject_sleep: Duration::ZERO,
            budget_scale: if cfg!(debug_assertions) { 4.0 } else { 1.0 },
        }
    }
}

/// Default release-build per-case budgets (published in `reference/performance-budget.md`).
///
/// Generous enough to stay stable on shared CI runners while still catching regressions such as
/// synchronous disk flushes (`~1-5 ms`) or per-frame allocations/sleeps (`>= 1 ms`).
#[must_use]
pub fn default_budget(case_name: &str) -> CaseBudget {
    match case_name {
        "idle_0_mods" => CaseBudget {
            max_median_us: 150.0,
            max_p99_us: 1_000.0,
        },
        "idle_10_mods" => CaseBudget {
            max_median_us: 350.0,
            max_p99_us: 1_500.0,
        },
        "idle_50_mods" => CaseBudget {
            max_median_us: 1_000.0,
            max_p99_us: 3_500.0,
        },
        "event_no_subscribers" => CaseBudget {
            max_median_us: 400.0,
            max_p99_us: 1_500.0,
        },
        "timers_300_pending" => CaseBudget {
            max_median_us: 600.0,
            max_p99_us: 2_000.0,
        },
        "log_1_line_per_frame" => CaseBudget {
            max_median_us: 350.0,
            max_p99_us: 1_500.0,
        },
        "config_set_1_per_frame" => CaseBudget {
            max_median_us: 500.0,
            max_p99_us: 2_000.0,
        },
        _ => CaseBudget {
            max_median_us: 1_000.0,
            max_p99_us: 3_500.0,
        },
    }
}

unsafe extern "C" fn idle_native_tick(_ctx: *mut c_void, _dt: f32) -> FablexStatus {
    FablexStatus::Ok
}

fn make_lua_mod(root: &Path, mod_id: &str, lua_code: &str, with_defaults: bool) -> ResolvedMod {
    let dir = root.join(mod_id);
    fs::create_dir_all(dir.join("scripts")).expect("create mod scripts dir");
    let manifest = serde_json::json!({
        "schema_version": 1,
        "mod_id": mod_id,
        "name": mod_id,
        "version": "1.0.0",
        "author": "Bench",
        "requires_fablex": ">=0.1.0",
        "tiers": { "scripts": ["scripts/main.lua"] }
    });
    fs::write(
        dir.join("manifest.json"),
        serde_json::to_string(&manifest).expect("manifest json"),
    )
    .expect("write manifest");
    fs::write(dir.join("scripts/main.lua"), lua_code).expect("write main.lua");
    if with_defaults {
        fs::write(dir.join("config.defaults.toml"), "counter = 0\n").expect("write defaults");
    }
    let parsed =
        ModManifest::from_json_value(manifest, Some(mod_id), None).expect("parse manifest");
    ResolvedMod {
        mod_id: mod_id.to_owned(),
        priority: 0,
        manifest: parsed,
        mod_dir: Some(dir),
        real_path: None,
        source_mod_name: None,
    }
}

fn build_harness(
    mods: &[ResolvedMod],
    native_count: usize,
    config_override_dir: Option<&Path>,
) -> (Arc<ScriptHost>, NativePluginManager) {
    let cosave = Arc::new(Mutex::new(CoSaveStore::new()));
    let host = Arc::new(ScriptHost::new(ScriptHostOptions {
        engine_bridge: Arc::new(MockEngineBridge::new().with_all_mock_domains()),
        multiplexer: Arc::new(CallbackMultiplexer::new()),
        cosave: Arc::clone(&cosave),
        config_override_dir: config_override_dir.map(Path::to_path_buf),
    }));
    host.set_frame_settings(FrameSettings {
        budget: Duration::ZERO,
        slow_mod: Duration::from_secs(10),
        throttle_slow_mods: false,
    });
    host.load_resolved_mods(mods, None);
    let _ = host.dispatch_lifecycle_global("on_init", None);
    let _ = host.dispatch_lifecycle_global("on_world_ready", None);

    let mut natives = NativePluginManager::new(NativeHostContext {
        event_bus: Arc::clone(host.event_bus()),
        cosave: Arc::clone(&cosave),
        merged_configs: Mutex::new(BTreeMap::new()),
        domain_available: [true; 6],
        interop: Arc::clone(host.interop()),
        leases: Arc::clone(host.leases()),
        morphs: Arc::clone(host.morphs()),
        pipelines: Arc::clone(host.pipelines()),
        interop_state: NativeInteropState::default(),
        pipeline_state: NativePipelineState::default(),
        runtime_state: NativeRuntimeSupport::default(),
        actuator: None,
    });
    for i in 0..native_count {
        let mut vt = FablexPluginVTable::empty();
        vt.on_tick = Some(idle_native_tick);
        natives.register_in_memory_plugin_for_tests(&format!("bench_native_{i}"), vt);
    }
    (host, natives)
}

fn percentile_us(sorted_ns: &[u64], pct: f64) -> f64 {
    if sorted_ns.is_empty() {
        return 0.0;
    }
    let idx = (((sorted_ns.len() - 1) as f64) * pct).round() as usize;
    sorted_ns[idx.min(sorted_ns.len() - 1)] as f64 / 1_000.0
}

fn measure_case<F>(
    name: &str,
    description: &str,
    opts: &BenchOptions,
    mut step: F,
) -> BenchCaseResult
where
    F: FnMut(u64),
{
    for w in 1..=opts.warmup_frames as u64 {
        step(w);
    }
    let mut samples_ns = Vec::with_capacity(opts.sample_frames);
    let base = opts.warmup_frames as u64;
    for i in 1..=opts.sample_frames as u64 {
        let start = Instant::now();
        step(base + i);
        if !opts.inject_sleep.is_zero() {
            std::thread::sleep(opts.inject_sleep);
        }
        samples_ns.push(start.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64);
    }
    samples_ns.sort_unstable();
    let median_us = percentile_us(&samples_ns, 0.50);
    let p99_us = percentile_us(&samples_ns, 0.99);
    let raw_budget = default_budget(name);
    let budget = CaseBudget {
        max_median_us: raw_budget.max_median_us * opts.budget_scale,
        max_p99_us: raw_budget.max_p99_us * opts.budget_scale,
    };
    let passed = median_us <= budget.max_median_us && p99_us <= budget.max_p99_us;
    BenchCaseResult {
        name: name.to_owned(),
        description: description.to_owned(),
        frames: opts.sample_frames,
        median_us,
        p99_us,
        budget,
        passed,
    }
}

struct BenchTempDir(std::path::PathBuf);

impl BenchTempDir {
    fn new() -> Self {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("fablex-bench-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create bench tempdir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for BenchTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Runs the full frame-cost benchmark suite and returns the structured report.
#[must_use]
pub fn run_suite(opts: &BenchOptions) -> BenchReport {
    let tmp = BenchTempDir::new();
    let dt = 1.0 / 60.0;
    let mut cases = Vec::with_capacity(7);

    // 1. 0 idle mods, 0 native plugins
    {
        let (host, natives) = build_harness(&[], 0, None);
        cases.push(measure_case(
            "idle_0_mods",
            "0 Lua mods, 0 native plugins",
            opts,
            |f| {
                let _ = host.run_frame(dt);
                natives.tick_all_at_frame(f, dt);
            },
        ));
    }

    // 2. 10 idle Lua mods + 2 idle native plugins
    {
        let root = tmp.path().join("c10");
        let mods: Vec<_> = (0..10)
            .map(|i| make_lua_mod(&root, &format!("idle10_{i}"), "local x = 1\n", false))
            .collect();
        let (host, natives) = build_harness(&mods, 2, None);
        cases.push(measure_case(
            "idle_10_mods",
            "10 idle Lua mods + 2 idle native plugins",
            opts,
            |f| {
                let _ = host.run_frame(dt);
                natives.tick_all_at_frame(f, dt);
            },
        ));
    }

    // 3. 50 idle Lua mods + 4 idle native plugins
    {
        let root = tmp.path().join("c50");
        let mods: Vec<_> = (0..50)
            .map(|i| make_lua_mod(&root, &format!("idle50_{i}"), "local x = 1\n", false))
            .collect();
        let (host, natives) = build_harness(&mods, 4, None);
        cases.push(measure_case(
            "idle_50_mods",
            "50 idle Lua mods + 4 idle native plugins",
            opts,
            |f| {
                let _ = host.run_frame(dt);
                natives.tick_all_at_frame(f, dt);
            },
        ));
    }

    // 4. Event dispatch with no subscribers
    {
        let root = tmp.path().join("cev");
        let mods: Vec<_> = (0..10)
            .map(|i| make_lua_mod(&root, &format!("evmod_{i}"), "local x = 1\n", false))
            .collect();
        let (host, natives) = build_harness(&mods, 2, None);
        let payload = serde_json::json!({ "tick": 1 });
        cases.push(measure_case(
            "event_no_subscribers",
            "10 mods + event_bus.emit with 0 subscribers",
            opts,
            |f| {
                let _ = host.event_bus().emit("bench.unsubscribed", &payload);
                let _ = host.run_frame(dt);
                natives.tick_all_at_frame(f, dt);
            },
        ));
    }

    // 5. 300 pending future timers (30 per mod across 10 mods)
    {
        let root = tmp.path().join("ctimers");
        let timer_lua = r#"
            for j = 1, 30 do
                fablex.after(3600 + j, function() end)
            end
        "#;
        let mods: Vec<_> = (0..10)
            .map(|i| make_lua_mod(&root, &format!("tmod_{i}"), timer_lua, false))
            .collect();
        let (host, natives) = build_harness(&mods, 0, None);
        cases.push(measure_case(
            "timers_300_pending",
            "10 mods holding 300 pending future timers",
            opts,
            |f| {
                let _ = host.run_frame(dt);
                natives.tick_all_at_frame(f, dt);
            },
        ));
    }

    // 6. One fablex.log.info line per frame (drained to background log writer #268)
    {
        let root = tmp.path().join("clog");
        let mods_dir = root.join("FableExtMods");
        fs::create_dir_all(&mods_dir).expect("mods dir");
        crate::runtime_log::start_session(&mods_dir);
        let log_lua = r#"
            local n = 0
            function on_tick(dt)
                n = n + 1
                fablex.log.info("bench tick " .. n)
            end
        "#;
        let m = make_lua_mod(&mods_dir, "log_bench", log_lua, false);
        let (host, natives) = build_harness(&[m], 0, None);
        let mut cursor = 0usize;
        cases.push(measure_case(
            "log_1_line_per_frame",
            "1 mod emitting 1 fablex.log.info line/frame",
            opts,
            |f| {
                let _ = host.run_frame(dt);
                let (entries, next) = host.logs_since(cursor);
                cursor = next;
                for e in entries {
                    crate::runtime_log::enqueue_mod_log("lua", &e.mod_id, e.level, &e.message);
                }
                natives.tick_all_at_frame(f, dt);
            },
        ));
        crate::runtime_log::stop_active();
    }

    // 7. One fablex.config.set per frame (debounced background writer #290)
    {
        let root = tmp.path().join("ccfg");
        let cfg_dir = root.join("_config");
        fs::create_dir_all(&cfg_dir).expect("cfg dir");
        let cfg_lua = r#"
            local n = 0
            function on_tick(dt)
                n = n + 1
                fablex.config.set("counter", n)
            end
        "#;
        let m = make_lua_mod(&root, "cfg_bench", cfg_lua, true);
        let (host, natives) = build_harness(&[m], 0, Some(&cfg_dir));
        cases.push(measure_case(
            "config_set_1_per_frame",
            "1 mod calling fablex.config.set every frame (#290)",
            opts,
            |f| {
                let _ = host.run_frame(dt);
                natives.tick_all_at_frame(f, dt);
            },
        ));
    }

    let passed = cases.iter().all(|c| c.passed);
    BenchReport {
        schema: "fablex.frame-bench/1".to_owned(),
        passed,
        warmup_frames: opts.warmup_frames,
        sample_frames: opts.sample_frames,
        cases,
    }
}

/// Formats a human-readable summary table for terminal and CI logs.
#[must_use]
pub fn format_table(report: &BenchReport) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{:<24} {:>10} {:>10} {:>12} {:>12}  STATUS",
        "CASE", "MEDIAN_US", "P99_US", "BUDGET_MED", "BUDGET_P99"
    );
    let _ = writeln!(out, "{}", "-".repeat(80));
    for c in &report.cases {
        let _ = writeln!(
            out,
            "{:<24} {:>10.1} {:>10.1} {:>12.1} {:>12.1}  {}",
            c.name,
            c.median_us,
            c.p99_us,
            c.budget.max_median_us,
            c.budget.max_p99_us,
            if c.passed { "PASS" } else { "FAIL" }
        );
    }
    let _ = writeln!(
        out,
        "\nOverall: {} ({} warmup, {} measured frames/case)",
        if report.passed { "PASS" } else { "FAIL" },
        report.warmup_frames,
        report.sample_frames
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleep_fixture_fails_frame_cost_gate() {
        let report = run_suite(&BenchOptions {
            warmup_frames: 5,
            sample_frames: 20,
            inject_sleep: Duration::from_millis(2),
            budget_scale: 1.0,
        });
        assert!(
            !report.passed,
            "a 2ms sleep in the tick path must fail the frame-cost gate:\n{}",
            format_table(&report)
        );
        assert!(
            report.cases.iter().all(|c| !c.passed),
            "every case with 2ms sleep should exceed its median budget"
        );
    }

    #[test]
    fn two_runs_pass_and_agree_within_tolerance() {
        let opts = BenchOptions {
            warmup_frames: 30,
            sample_frames: 120,
            inject_sleep: Duration::ZERO,
            budget_scale: if cfg!(debug_assertions) { 6.0 } else { 1.0 },
        };
        let r1 = run_suite(&opts);
        let r2 = run_suite(&opts);
        assert!(r1.passed, "run 1 failed:\n{}", format_table(&r1));
        assert!(r2.passed, "run 2 failed:\n{}", format_table(&r2));
        for (a, b) in r1.cases.iter().zip(&r2.cases) {
            assert_eq!(a.name, b.name);
            let diff = (a.median_us - b.median_us).abs();
            // Tolerance: within the case's median budget (avoids noise on shared CI runners
            // while confirming runs stay in the same order of magnitude).
            assert!(
                diff <= a.budget.max_median_us,
                "case '{}' diverged too far between runs ({:.1} us vs {:.1} us, budget {:.1} us)",
                a.name,
                a.median_us,
                b.median_us,
                a.budget.max_median_us
            );
        }
    }
}
