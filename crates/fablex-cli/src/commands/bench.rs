//! `fablex bench compare`: a gameplay test report against the last good run.
//!
//! After a game patch the question is not "did everything pass" but "what stopped working".
//! The history folder holds one good report per game and origin. It is replaced only by a run
//! that lost nothing, so a regression stays visible until it is fixed.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use serde::{Deserialize, Serialize};

use crate::cli::{BenchArgs, BenchCommand};

/// Exit code when a check that passed before no longer does.
pub const EXIT_REGRESSION: u8 = 2;

const SCHEMA: &str = "fablex.bench-report/1";

/// The parts of `bench-report.json` (written by the in-game runner) used here.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Report {
    schema: String,
    origin: String,
    game: String,
    exe_sha256: String,
    steam_build_id: u64,
    fablex_version: String,
    finished_at: u64,
    #[serde(default)]
    frame_cost: Option<FrameCost>,
    checks: Vec<Row>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct FrameCost {
    fablex: Spread,
    lua: Spread,
    frame: Spread,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Spread {
    median_ms: f64,
    p99_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Row {
    id: String,
    status: String,
    #[serde(default)]
    detail: String,
}

/// What changed since the last good run.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct Comparison {
    /// Steam build of the last good run, when there is one.
    pub baseline_build: Option<u64>,
    /// `id: PASS -> now` for checks that passed and now fail, are unstable, unmapped or gone.
    pub regressions: Vec<String>,
    /// Checks that pass now and did not before.
    pub progress: Vec<String>,
    /// Checks that passed before and did not run this time.
    pub not_checked: Vec<String>,
    /// Checks that fail or are unstable in this run, regression or not.
    pub failing: Vec<String>,
    /// FableExt's cost per frame now and in the last good run. For information: a different
    /// PC or scene changes it too.
    pub frame_cost: Option<String>,
    /// This run became the new last good run.
    pub saved: bool,
}

fn load(path: &Path) -> Result<Report, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let report: Report = serde_json::from_str(&text)
        .map_err(|e| format!("{}: not a gameplay test report: {e}", path.display()))?;
    if report.schema != SCHEMA {
        return Err(format!(
            "{}: unsupported schema '{}'",
            path.display(),
            report.schema
        ));
    }
    // Both become a file name.
    let plain = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_ ".contains(&b))
    };
    if !plain(&report.game) || !plain(&report.origin) {
        return Err(format!("{}: bad game or origin name", path.display()));
    }
    Ok(report)
}

fn diff(now: &Report, before: Option<&Report>) -> Comparison {
    let mut out = Comparison {
        baseline_build: before.map(|b| b.steam_build_id),
        frame_cost: now.frame_cost.map(|cost| {
            let text = |c: FrameCost| {
                format!(
                    "{:.3} ms (99th percentile {:.3} ms)",
                    c.fablex.median_ms, c.fablex.p99_ms
                )
            };
            match before.and_then(|b| b.frame_cost) {
                Some(old) => format!("{}, before {}", text(cost), text(old)),
                None => text(cost),
            }
        }),
        ..Comparison::default()
    };
    let current: BTreeMap<&str, &Row> = now.checks.iter().map(|r| (r.id.as_str(), r)).collect();
    for row in &now.checks {
        if ["FAIL", "UNSTABLE"].contains(&row.status.as_str()) {
            out.failing.push(row.id.clone());
        }
    }
    let Some(before) = before else {
        return out;
    };
    let passed_before = |id: &str| {
        before
            .checks
            .iter()
            .any(|r| r.id == id && r.status == "PASS")
    };
    for old in before.checks.iter().filter(|r| r.status == "PASS") {
        match current.get(old.id.as_str()) {
            Some(row) if row.status == "PASS" => {}
            Some(row) if row.status == "SKIP" => out.not_checked.push(old.id.clone()),
            Some(row) => out.regressions.push(format!(
                "{}: PASS -> {} ({})",
                old.id, row.status, row.detail
            )),
            None => out
                .regressions
                .push(format!("{}: PASS -> no result", old.id)),
        }
    }
    out.progress = now
        .checks
        .iter()
        .filter(|r| r.status == "PASS" && !passed_before(&r.id))
        .map(|r| r.id.clone())
        .collect();
    out
}

/// Compares `report` with the last good run in `history`, and replaces that run when this
/// one is good and lost nothing.
pub fn compare(report: &Path, history: &Path) -> Result<Comparison, String> {
    let now = load(report)?;
    // Runs in the real game and in stand-ins never mix.
    let good = history.join(format!("{}-{}.json", now.game, now.origin));
    let before = if good.exists() {
        Some(load(&good)?)
    } else {
        None
    };
    let mut result = diff(&now, before.as_ref());
    let any_pass = now.checks.iter().any(|r| r.status == "PASS");
    if any_pass
        && result.regressions.is_empty()
        && result.failing.is_empty()
        && result.not_checked.is_empty()
    {
        fs::create_dir_all(history).map_err(|e| format!("{}: {e}", history.display()))?;
        let text = serde_json::to_string_pretty(&now).map_err(|e| e.to_string())?;
        // Rename over the old run, so a crash here never loses it.
        let tmp = good.with_extension("json.tmp");
        fs::write(&tmp, text + "\n")
            .and_then(|()| fs::rename(&tmp, &good))
            .map_err(|e| format!("{}: {e}", good.display()))?;
        result.saved = true;
    }
    Ok(result)
}

fn print(result: &Comparison) {
    match result.baseline_build {
        Some(0) => println!("Compared with the last good run."),
        Some(build) => println!("Compared with the last good run (Steam build {build})."),
        None => println!("No earlier good run to compare with."),
    }
    for (title, rows) in [
        ("Stopped working", &result.regressions),
        ("Newly passing", &result.progress),
        ("Passed before, not checked this time", &result.not_checked),
        ("Failing in this run", &result.failing),
    ] {
        if !rows.is_empty() {
            println!("{title}:");
            for row in rows {
                println!("  {row}");
            }
        }
    }
    if let Some(cost) = &result.frame_cost {
        println!("FableExt's cost per frame: {cost}");
    }
    if result.saved {
        println!("Saved as the last good run.");
    } else {
        println!("Not saved as the last good run.");
    }
}

/// Runs `fablex bench`.
pub fn execute(args: &BenchArgs) -> Result<ExitCode, String> {
    let BenchCommand::Compare {
        report,
        history,
        json,
    } = &args.command;
    let result = compare(report, history)?;
    if *json {
        let text = serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?;
        println!("{text}");
    } else {
        print(&result);
    }
    Ok(if result.regressions.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(EXIT_REGRESSION)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn write(dir: &Path, origin: &str, build: u64, rows: &[(&str, &str)]) -> std::path::PathBuf {
        let checks: Vec<_> = rows
            .iter()
            .map(|(id, status)| json!({"id": id, "status": status, "detail": "why", "level": "read"}))
            .collect();
        let path = dir.join("bench-report.json");
        let report = json!({
            "schema": SCHEMA, "origin": origin, "game": "fable", "exe_sha256": "ab",
            "steam_build_id": build, "fablex_version": "0.1.0", "finished_at": 1, "checks": checks,
        });
        fs::write(&path, report.to_string()).unwrap();
        path
    }

    #[test]
    fn a_regression_stays_visible_until_it_is_fixed() {
        let tmp = tempfile::tempdir().unwrap();
        let history = tmp.path().join("history");
        let run = |build, rows: &[(&str, &str)]| {
            compare(&write(tmp.path(), "live", build, rows), &history).unwrap()
        };
        assert!(run(1, &[("a", "PASS"), ("b", "NOT_MAPPED")]).saved);
        for _ in 0..2 {
            let broken = run(2, &[("a", "NOT_MAPPED"), ("b", "PASS")]);
            assert_eq!(broken.regressions, ["a: PASS -> NOT_MAPPED (why)"]);
            assert_eq!(broken.progress, ["b"]);
            assert_eq!(broken.baseline_build, Some(1));
            assert!(!broken.saved);
        }
        assert_eq!(run(2, &[("b", "PASS")]).regressions.len(), 1);
        assert!(run(2, &[("a", "PASS"), ("b", "PASS")]).saved);
        assert_eq!(
            run(3, &[("a", "UNSTABLE"), ("b", "PASS")])
                .regressions
                .len(),
            1
        );
    }

    #[test]
    fn a_partial_or_failing_run_never_replaces_the_good_one() {
        let tmp = tempfile::tempdir().unwrap();
        let history = tmp.path().join("history");
        let run =
            |rows: &[(&str, &str)]| compare(&write(tmp.path(), "live", 1, rows), &history).unwrap();
        assert!(run(&[("a", "PASS"), ("b", "PASS")]).saved);
        let partial = run(&[("a", "PASS"), ("b", "SKIP")]);
        assert!(partial.regressions.is_empty() && !partial.saved);
        assert_eq!(partial.not_checked, ["b"]);
        let failing = run(&[("a", "PASS"), ("b", "PASS"), ("c", "FAIL")]);
        assert!(failing.regressions.is_empty() && !failing.saved);
    }

    #[test]
    fn frame_cost_is_shown_next_to_the_last_good_run() {
        let tmp = tempfile::tempdir().unwrap();
        let history = tmp.path().join("history");
        let run = |cost: Option<f64>| {
            let path = write(tmp.path(), "live", 1, &[("a", "PASS")]);
            if let Some(ms) = cost {
                let mut report: serde_json::Value =
                    serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
                let spread = json!({"median_ms": ms, "p99_ms": ms * 2.0});
                report["frame_cost"] =
                    json!({"frames": 600, "fablex": spread, "lua": spread, "frame": spread});
                fs::write(&path, report.to_string()).unwrap();
            }
            compare(&path, &history).unwrap().frame_cost
        };
        assert_eq!(run(None), None);
        assert_eq!(
            run(Some(0.25)).unwrap(),
            "0.250 ms (99th percentile 0.500 ms)"
        );
        assert_eq!(
            run(Some(0.5)).unwrap(),
            "0.500 ms (99th percentile 1.000 ms), before 0.250 ms (99th percentile 0.500 ms)"
        );
    }

    #[test]
    fn stand_in_runs_are_never_the_baseline_of_real_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let history = tmp.path().join("history");
        let stand_in = write(tmp.path(), "stand_in", 0, &[("a", "PASS")]);
        assert!(compare(&stand_in, &history).unwrap().saved);
        let live = write(tmp.path(), "live", 1, &[("a", "NOT_MAPPED")]);
        assert_eq!(compare(&live, &history).unwrap().baseline_build, None);
        let escape = write(tmp.path(), "../x", 1, &[]);
        assert!(compare(&escape, &history).is_err());
    }
}
