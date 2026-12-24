//! `fablex test` — offline Lua unit test runner for FableExt mods.
//!
//! Discovers `tests/**/*.test.lua` inside a single mod folder or across every mod in a
//! `FableExtMods/` directory, boots each test file in an isolated mock `ScriptHost` with the
//! mod loaded (`on_init`, `on_world_pre_init`, `on_world_ready`), executes all registered
//! `test(name, fn)` cases, and prints concise results or `fablex.test/1` JSON.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use fablex_bridge_api::{
    EngineBridge, HookContext, HookPoint, MockEngineBridge, OverlayUiRegistry,
};
use fablex_scene::{
    collect_quest_graphs, CallbackMultiplexer, LoadOrderSolver, ModCandidate, ModManifest,
    QuestGraphEngine, ResolvedMod, SolveOptions,
};
use fablex_script::{LuaTestCaseResult, ScriptHost, ScriptHostOptions};
use fablex_sdk::CoSaveStore;
use serde::Serialize;

use crate::cli::TestArgs;

/// Schema identifier for `fablex test --json`.
pub const TEST_REPORT_SCHEMA: &str = "fablex.test/1";

/// Result summary for one discovered `*.test.lua` file.
#[derive(Debug, Serialize)]
pub struct TestFileReport {
    /// Owning mod identifier.
    pub mod_id: String,
    /// Relative path to the test file.
    pub file: String,
    /// Number of passing test cases in this file.
    pub passed: usize,
    /// Number of failing test cases in this file.
    pub failed: usize,
    /// Fatal load/setup error preventing tests in this file from running.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load_error: Option<String>,
    /// Individual test case outcomes.
    pub cases: Vec<LuaTestCaseResult>,
}

/// Top-level JSON report produced by `fablex test --json` (`fablex.test/1`).
#[derive(Debug, Serialize)]
pub struct TestRunReport {
    /// Schema identifier (`fablex.test/1`).
    pub schema: &'static str,
    /// `true` when every discovered test file loaded cleanly and every case passed.
    pub passed: bool,
    /// Total executed test cases.
    pub total_cases: usize,
    /// Total passing test cases.
    pub passed_cases: usize,
    /// Total failing test cases.
    pub failed_cases: usize,
    /// Total wall-clock duration in milliseconds.
    pub duration_ms: f64,
    /// Per-file reports.
    pub files: Vec<TestFileReport>,
}

/// Runs discovered Lua unit tests and returns the structured [`TestRunReport`] without printing.
pub fn run_tests_report(args: &TestArgs) -> Result<TestRunReport, String> {
    let started = Instant::now();
    let root = args.path.clone().unwrap_or_else(|| PathBuf::from("."));
    if !root.exists() {
        return Err(format!("path '{}' does not exist", root.display()));
    }

    let targets = discover_mod_test_targets(&root)?;
    if targets.is_empty() {
        return Ok(TestRunReport {
            schema: TEST_REPORT_SCHEMA,
            passed: args.allow_empty,
            total_cases: 0,
            passed_cases: 0,
            failed_cases: 0,
            duration_ms: started.elapsed().as_secs_f64() * 1000.0,
            files: Vec::new(),
        });
    }

    let mut file_reports = Vec::new();
    let mut total_passed = 0usize;
    let mut total_failed = 0usize;
    let mut any_load_error = false;

    for target in &targets {
        let fr = run_test_file(
            &target.all_mods,
            &target.mod_id,
            &target.test_file,
            &target.display_name,
            args.filter.as_deref(),
            args.config_dir.as_deref(),
        );
        if fr.load_error.is_some() {
            any_load_error = true;
        }
        total_passed += fr.passed;
        total_failed += fr.failed;
        file_reports.push(fr);
    }

    let total_cases = total_passed + total_failed;
    let ok = !any_load_error && total_failed == 0 && (total_cases > 0 || args.allow_empty);
    Ok(TestRunReport {
        schema: TEST_REPORT_SCHEMA,
        passed: ok,
        total_cases,
        passed_cases: total_passed,
        failed_cases: total_failed,
        duration_ms: started.elapsed().as_secs_f64() * 1000.0,
        files: file_reports,
    })
}

/// Executes `fablex test`. Returns `Ok(true)` when all tests pass, `Ok(false)` when any test fails.
pub fn execute(args: &TestArgs) -> Result<bool, String> {
    let report = run_tests_report(args)?;
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report)
                .map_err(|e| format!("serialize test report: {e}"))?
        );
    } else if report.files.is_empty() {
        let root = args.path.clone().unwrap_or_else(|| PathBuf::from("."));
        println!("No tests/*.test.lua files found under {}", root.display());
    } else {
        for fr in &report.files {
            println!("{} ({})", fr.file, fr.mod_id);
            if let Some(ref err) = fr.load_error {
                println!("  ERROR  {err}");
            }
            for c in &fr.cases {
                if c.passed {
                    println!("  ok     {} ({:.2} ms)", c.name, c.duration_ms);
                } else {
                    println!("  FAIL   {} ({:.2} ms)", c.name, c.duration_ms);
                    if let Some(ref err) = c.error {
                        println!("         {err}");
                    }
                }
            }
        }
        println!(
            "\nSummary: {} passed, {} failed ({} total) in {:.2} ms",
            report.passed_cases, report.failed_cases, report.total_cases, report.duration_ms
        );
    }
    Ok(report.passed)
}

struct DiscoveredTestTarget {
    all_mods: Vec<ResolvedMod>,
    mod_id: String,
    test_file: PathBuf,
    display_name: String,
}

fn discover_mod_test_targets(root: &Path) -> Result<Vec<DiscoveredTestTarget>, String> {
    let mut mod_dirs = Vec::new();
    if root.join("manifest.json").is_file() {
        mod_dirs.push(root.to_path_buf());
    } else if root.is_dir() {
        let mut entries: Vec<PathBuf> = fs::read_dir(root)
            .map_err(|e| format!("read dir '{}': {e}", root.display()))?
            .filter_map(|e| e.ok().map(|d| d.path()))
            .filter(|p| p.is_dir() && p.join("manifest.json").is_file())
            .collect();
        entries.sort();
        mod_dirs.extend(entries);
    } else {
        return Err(format!("'{}' is not a directory", root.display()));
    }

    let mut candidates = Vec::new();
    for dir in &mod_dirs {
        let manifest_path = dir.join("manifest.json");
        let manifest = ModManifest::from_file(&manifest_path, None)
            .map_err(|d| format!("{}: {} ({})", d.code, d.what, d.why))?;
        candidates.push(ModCandidate {
            manifest,
            mod_dir: Some(dir.clone()),
            manifest_path: Some(manifest_path),
        });
    }

    let solved = LoadOrderSolver::solve(&candidates, Vec::new(), &SolveOptions::default());
    let ordered = solved.ordered_mods;

    let mut out = Vec::new();
    for m in &ordered {
        let Some(ref dir) = m.mod_dir else {
            continue;
        };
        let tests_dir = dir.join("tests");
        if !tests_dir.is_dir() {
            continue;
        }
        let mut files = Vec::new();
        collect_test_lua_files(&tests_dir, &mut files)?;
        files.sort();
        for tf in files {
            let rel = tf
                .strip_prefix(dir)
                .unwrap_or(&tf)
                .to_string_lossy()
                .replace('\\', "/");
            out.push(DiscoveredTestTarget {
                all_mods: ordered.clone(),
                mod_id: m.mod_id.clone(),
                test_file: tf,
                display_name: rel,
            });
        }
    }
    Ok(out)
}

fn collect_test_lua_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("read '{}': {e}", dir.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_test_lua_files(&path, out)?;
        } else if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(".test.lua"))
        {
            out.push(path);
        }
    }
    Ok(())
}

fn run_test_file(
    mods: &[ResolvedMod],
    mod_id: &str,
    test_file: &Path,
    display_name: &str,
    filter: Option<&str>,
    config_dir: Option<&Path>,
) -> TestFileReport {
    let source = match fs::read_to_string(test_file) {
        Ok(s) => s,
        Err(err) => {
            return TestFileReport {
                mod_id: mod_id.to_owned(),
                file: display_name.to_owned(),
                passed: 0,
                failed: 0,
                load_error: Some(format!("failed reading {}: {err}", test_file.display())),
                cases: Vec::new(),
            };
        }
    };

    let mock_bridge = Arc::new(
        MockEngineBridge::new()
            .with_mock_gameplay()
            .with_records(fablex_bridge_api::InMemoryWorldRecords::example())
            .with_mock_actuators()
            .with_mock_actors()
            .with_mock_content(),
    );

    let mut cosave_store = CoSaveStore::new();
    cosave_store.set_character_seed(0x5EED_FAB1_E000_0001);
    let cosave = Arc::new(Mutex::new(cosave_store));

    let host = Arc::new(ScriptHost::new(ScriptHostOptions {
        engine_bridge: Arc::clone(&mock_bridge) as Arc<dyn EngineBridge>,
        multiplexer: Arc::new(CallbackMultiplexer::new()),
        cosave: Arc::clone(&cosave),
        config_override_dir: config_dir.map(Path::to_path_buf),
    }));
    host.set_session_seed(0x5EED_FAB1_E000_0001);
    host.set_frame_settings(fablex_script::FrameSettings {
        budget: std::time::Duration::ZERO,
        slow_mod: std::time::Duration::ZERO,
        throttle_slow_mods: false,
    });
    let overlay = Arc::new(OverlayUiRegistry::default());
    host.set_overlay_ui(Some(Arc::clone(&overlay)));
    let mock_world = Arc::new(fablex_addrlib::MockWorld::new(0, 0));
    host.set_addressing(Some(Arc::new(fablex_addrlib::MockAddressing::new(
        mock_world,
    ))));
    host.leases()
        .set_effects(Some(Arc::new(fablex_bridge_api::MockLeaseEffects::new())));

    let collected_quests = collect_quest_graphs(mods);
    if !collected_quests.registry.is_empty() {
        let engine = Arc::new(QuestGraphEngine::new(collected_quests.registry));
        let cosave_q = Arc::clone(&cosave);
        let bus_q = Arc::clone(host.event_bus());
        let mb_q = Arc::clone(&mock_bridge);
        let _ = host.event_bus().subscribe(
            "fablex.quest",
            "fablex.quest.event",
            Arc::new(move |_topic, payload| {
                let Some(graph_id) = payload.get("graph_id").and_then(|v| v.as_str()) else {
                    return;
                };
                let Some(event) = payload.get("event").and_then(|v| v.as_str()) else {
                    return;
                };
                let actuators = mb_q.query_actuators();
                let outcome = {
                    let mut store = cosave_q.lock().unwrap_or_else(|e| e.into_inner());
                    engine.fire_event(&mut store, graph_id, event, actuators)
                };
                if let Ok(Some(step)) = outcome {
                    let _ = bus_q.emit(
                        "fablex.quest.transition",
                        &serde_json::json!({
                            "graph_id": step.graph_id,
                            "mod_id": step.mod_id,
                            "previous_state": step.previous_state,
                            "current_state": step.current_state,
                            "completed": step.completed,
                        }),
                    );
                }
            }),
        );
    }

    host.declare_interfaces(mods);
    {
        let order: Vec<String> = mods.iter().map(|m| m.mod_id.clone()).collect();
        host.pipelines().set_load_order(&order);
        for m in mods {
            host.pipelines()
                .set_declared_overrides(&m.mod_id, m.manifest.pipeline_overrides.iter().cloned());
        }
    }
    host.load_resolved_mods(mods, None);
    let _ = host.dispatch_lifecycle_global("on_init", None);
    let _ = host.dispatch_lifecycle_global("on_world_pre_init", None);
    host.begin_world_ready();
    let mut ctx = HookContext::new(HookPoint::WorldReady);
    host.dispatch_hook(&HookPoint::WorldReady, &mut ctx);
    let _ = host.dispatch_lifecycle_global("on_world_ready", None);

    let (boot_diags, _) = host.diagnostics_since(0);
    if let Some(err) = boot_diags
        .iter()
        .find(|d| d.severity == fablex_scene::Severity::Error && d.mods.iter().any(|m| m == mod_id))
    {
        return TestFileReport {
            mod_id: mod_id.to_owned(),
            file: display_name.to_owned(),
            passed: 0,
            failed: 0,
            load_error: Some(format!("{}: {} ({})", err.code, err.what, err.why)),
            cases: Vec::new(),
        };
    }

    match host.run_mod_lua_tests(mod_id, display_name, &source, filter) {
        Ok(cases) => {
            let passed = cases.iter().filter(|c| c.passed).count();
            let failed = cases.len() - passed;
            TestFileReport {
                mod_id: mod_id.to_owned(),
                file: display_name.to_owned(),
                passed,
                failed,
                load_error: None,
                cases,
            }
        }
        Err(err) => TestFileReport {
            mod_id: mod_id.to_owned(),
            file: display_name.to_owned(),
            passed: 0,
            failed: 0,
            load_error: Some(err),
            cases: Vec::new(),
        },
    }
}
