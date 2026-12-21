//! `fablex bisect` — dependency-aware DAG crash & bug bisector (`start`, `good`, `bad`,
//! `status`, `reset`, `run`).
//!
//! Isolates a faulty mod in `O(log N)` probes while keeping every tested mod subset
//! ancestor-closed so required dependencies are never orphaned (`FX-E102`), harvesting
//! crash report attribution, asset strikes, and runtime fault logs to rank suspects first.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use fablex_scene::{
    check_mods_dir, BisectOutcome, BisectSessionState, BisectVerdict, SceneCheckOptions, Severity,
    BISECT_STATE_SCHEMA,
};
use serde::{Deserialize, Serialize};

use crate::cli::{BisectArgs, BisectCommand};

const BISECT_STATE_REL: &str = "_runtime/bisect_state.json";
const DISABLED_MODS_REL: &str = "_config/disabled_mods.toml";

#[derive(Debug, Default, Serialize, Deserialize)]
struct DisabledModsDoc {
    #[serde(default)]
    disabled: Vec<String>,
}

/// Executes `fablex bisect <start|good|bad|status|reset|run>`.
pub fn execute(args: &BisectArgs) -> Result<ExitCode, String> {
    match &args.command {
        BisectCommand::Start { mods_dir, json } => {
            let dir = resolve_mods_dir(mods_dir.as_deref())?;
            cmd_start(&dir, *json)
        }
        BisectCommand::Good { mods_dir, json } => {
            let dir = resolve_mods_dir(mods_dir.as_deref())?;
            cmd_verdict(&dir, BisectVerdict::Good, *json)
        }
        BisectCommand::Bad { mods_dir, json } => {
            let dir = resolve_mods_dir(mods_dir.as_deref())?;
            cmd_verdict(&dir, BisectVerdict::Bad, *json)
        }
        BisectCommand::Status { mods_dir, json } => {
            let dir = resolve_mods_dir(mods_dir.as_deref())?;
            cmd_status(&dir, *json)
        }
        BisectCommand::Reset {
            mods_dir,
            disable_culprit,
            json,
        } => {
            let dir = resolve_mods_dir(mods_dir.as_deref())?;
            cmd_reset(&dir, *disable_culprit, *json)
        }
        BisectCommand::Run {
            mods_dir,
            cmd,
            max_steps,
            from_telemetry,
            keep_state,
            json,
        } => {
            let dir = resolve_mods_dir(mods_dir.as_deref())?;
            cmd_run(&dir, cmd, *max_steps, *from_telemetry, *keep_state, *json)
        }
    }
}

pub(crate) fn resolve_mods_dir(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(p) = explicit {
        if p.join("FableExtMods").is_dir() && !is_mods_dir_candidate(p) {
            return Ok(p.join("FableExtMods"));
        }
        if p.is_dir() {
            return Ok(p.to_path_buf());
        }
        return Err(format!("mods directory '{}' does not exist", p.display()));
    }
    let cwd = std::env::current_dir().map_err(|e| format!("failed reading current dir: {e}"))?;
    if cwd.join("FableExtMods").is_dir() {
        return Ok(cwd.join("FableExtMods"));
    }
    Ok(cwd)
}

fn is_mods_dir_candidate(dir: &Path) -> bool {
    dir.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("FableExtMods"))
        || dir.join("_config").is_dir()
        || dir.join("_runtime").is_dir()
}

fn state_file_path(mods_dir: &Path) -> PathBuf {
    mods_dir.join(BISECT_STATE_REL)
}

fn disabled_mods_path(mods_dir: &Path) -> PathBuf {
    mods_dir.join(DISABLED_MODS_REL)
}

/// Reads the player's `_config/disabled_mods.toml` (empty when missing or unreadable) and
/// whether the file existed.
pub(crate) fn load_disabled_mods(mods_dir: &Path) -> (BTreeSet<String>, bool) {
    let path = disabled_mods_path(mods_dir);
    let existed = path.is_file();
    let Ok(raw) = fs::read_to_string(&path) else {
        return (BTreeSet::new(), existed);
    };
    let Ok(doc) = toml::from_str::<DisabledModsDoc>(&raw) else {
        return (BTreeSet::new(), existed);
    };
    let set = doc
        .disabled
        .into_iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    (set, existed)
}

pub(crate) fn save_disabled_mods(
    mods_dir: &Path,
    disabled: &BTreeSet<String>,
) -> Result<(), String> {
    let path = disabled_mods_path(mods_dir);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed creating '{}': {e}", parent.display()))?;
    }
    let doc = DisabledModsDoc {
        disabled: disabled.iter().cloned().collect(),
    };
    let mut text = String::from(
        "# Managed by FableExt Mod Settings (F10) / `fablex mods` / `fablex bisect`. Mods listed here stay disabled at boot.\n",
    );
    let body =
        toml::to_string_pretty(&doc).map_err(|e| format!("encode disabled_mods.toml: {e}"))?;
    text.push_str(&body);
    write_atomic(&path, text.as_bytes())
}

fn restore_disabled_mods(
    mods_dir: &Path,
    state: &BisectSessionState,
    extra_disable: Option<&str>,
) -> Result<BTreeSet<String>, String> {
    let mut target: BTreeSet<String> = state.original_disabled_mods.iter().cloned().collect();
    if let Some(m) = extra_disable {
        target.insert(m.to_owned());
    }
    let path = disabled_mods_path(mods_dir);
    if !state.had_disabled_mods_file && target.is_empty() {
        if path.is_file() {
            let _ = fs::remove_file(&path);
        }
    } else {
        save_disabled_mods(mods_dir, &target)?;
    }
    Ok(target)
}

fn save_session_state(mods_dir: &Path, state: &BisectSessionState) -> Result<(), String> {
    let path = state_file_path(mods_dir);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed creating '{}': {e}", parent.display()))?;
    }
    let pretty = serde_json::to_string_pretty(state)
        .map_err(|e| format!("encode bisect_state.json: {e}"))?;
    write_atomic(&path, (pretty + "\n").as_bytes())
}

fn load_session_state(mods_dir: &Path) -> Result<BisectSessionState, String> {
    let path = state_file_path(mods_dir);
    if !path.is_file() {
        return Err(format!(
            "no active bisect session found at '{}' (start one with `fablex bisect start`)",
            path.display()
        ));
    }
    let raw = fs::read_to_string(&path)
        .map_err(|e| format!("failed reading '{}': {e}", path.display()))?;
    let state: BisectSessionState = serde_json::from_str(&raw)
        .map_err(|e| format!("corrupt bisect session '{}': {e}", path.display()))?;
    if state.schema != BISECT_STATE_SCHEMA {
        return Err(format!(
            "unsupported bisect session schema '{}' (expected '{BISECT_STATE_SCHEMA}')",
            state.schema
        ));
    }
    Ok(state)
}

pub(crate) fn write_atomic(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = dest.with_extension("bisect-tmp");
    fs::write(&tmp, bytes).map_err(|e| format!("failed writing '{}': {e}", tmp.display()))?;
    if fs::rename(&tmp, dest).is_err() {
        let _ = fs::remove_file(dest);
        fs::rename(&tmp, dest).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("failed committing '{}': {e}", dest.display())
        })?;
    }
    Ok(())
}

/// Harvests suspect evidence from crash bundles (`attribution.json`), asset crash strikes,
/// and runtime fault logs (`fablex.jsonl`).
fn collect_runtime_evidence(mods_dir: &Path) -> BTreeMap<String, (u32, Vec<String>)> {
    let mut map: BTreeMap<String, (u32, Vec<String>)> = BTreeMap::new();
    let mut add = |mod_id: &str, pts: u32, reason: String| {
        if mod_id.is_empty() || mod_id == "unknown" || mod_id == "fablex" {
            return;
        }
        let entry = map.entry(mod_id.to_owned()).or_insert((0, Vec::new()));
        entry.0 = entry.0.saturating_add(pts);
        if !entry.1.contains(&reason) && entry.1.len() < 4 {
            entry.1.push(reason);
        }
    };

    // 1. Crash report bundles (`_runtime/crash_reports/crash_report_*.zip`).
    let crash_dir = mods_dir.join("_runtime").join("crash_reports");
    if let Ok(rd) = fs::read_dir(&crash_dir) {
        let mut zips: Vec<PathBuf> = rd
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("crash_report_") && n.ends_with(".zip"))
            })
            .collect();
        zips.sort();
        for zip_path in zips.iter().rev().take(5) {
            if let Ok(f) = fs::File::open(zip_path) {
                if let Ok(mut archive) = zip::ZipArchive::new(f) {
                    if let Ok(entry) = archive.by_name("attribution.json") {
                        let mut raw = String::new();
                        if entry.take(1 << 20).read_to_string(&mut raw).is_ok() {
                            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                                let owner = v
                                    .get("mod_id")
                                    .or_else(|| v.get("owner"))
                                    .and_then(serde_json::Value::as_str);
                                if let Some(m) = owner {
                                    add(
                                        m,
                                        80,
                                        "blamed in crash_report attribution.json".to_owned(),
                                    );
                                }
                            }
                        }
                    }
                    if let Ok(entry) = archive.by_name("causal.json") {
                        let mut raw = String::new();
                        if entry.take(1 << 20).read_to_string(&mut raw).is_ok() {
                            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                                if let Some(suspects) =
                                    v.get("suspects").and_then(serde_json::Value::as_array)
                                {
                                    for (idx, item) in suspects.iter().take(3).enumerate() {
                                        if let Some(m) =
                                            item.get("mod_id").and_then(serde_json::Value::as_str)
                                        {
                                            let link = item
                                                .get("link")
                                                .and_then(serde_json::Value::as_str)
                                                .unwrap_or("causal");
                                            let base_pts: u32 = match link {
                                                "guarded" | "in_flight" => 90,
                                                "owns_faulting_module" => 75,
                                                "recent" => 55,
                                                _ => 35,
                                            };
                                            let pts = base_pts.saturating_sub((idx as u32) * 15);
                                            add(
                                                m,
                                                pts.max(15),
                                                format!("ranked in crash causal.json ({link})"),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 2. Asset crash strikes (`_runtime/asset_strikes.json`).
    let strikes_path = mods_dir.join("_runtime").join("asset_strikes.json");
    if let Ok(raw) = fs::read_to_string(&strikes_path) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(files) = val.get("files").and_then(serde_json::Value::as_object) {
                for item in files.values() {
                    if let Some(m) = item.get("mod_id").and_then(serde_json::Value::as_str) {
                        let crashes = item
                            .get("consecutive_crashes")
                            .and_then(serde_json::Value::as_u64)
                            .unwrap_or(1);
                        add(
                            m,
                            (crashes.min(5) as u32) * 20,
                            format!("recorded {crashes} asset crash strike(s)"),
                        );
                    }
                }
            }
        }
    }

    // 3. Last completed boot summary (`_runtime/logs/last_boot.json`, schema `fablex.last-boot/1`, AUD-13).
    // `disabled_mods` is a map `{ "<mod_id>": ["FX-E406", ...] }`.
    let last_boot_path = mods_dir
        .join("_runtime")
        .join("logs")
        .join("last_boot.json");
    if let Ok(raw) = fs::read_to_string(&last_boot_path) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(disabled) = v
                .get("disabled_mods")
                .and_then(serde_json::Value::as_object)
            {
                for (mod_id, codes_val) in disabled {
                    let codes: Vec<&str> = codes_val
                        .as_array()
                        .map(|arr| arr.iter().filter_map(serde_json::Value::as_str).collect())
                        .unwrap_or_default();
                    let fatal = codes
                        .iter()
                        .any(|c| matches!(*c, "FX-E401" | "FX-E402" | "FX-E405" | "FX-E406"));
                    if fatal {
                        add(
                            mod_id,
                            45,
                            format!("disabled in last_boot.json ({})", codes.join(", ")),
                        );
                    }
                }
            }
        }
    }

    // 4. Recent runtime fault codes in `_runtime/logs/fablex.jsonl`.
    let log_path = mods_dir.join("_runtime").join("logs").join("fablex.jsonl");
    if let Ok(raw) = fs::read_to_string(&log_path) {
        for line in raw.lines().rev().take(500) {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            let Some(code) = v.get("code").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let pts = match code {
                "FX-E405" | "FX-E406" => 50,
                "FX-E401" | "FX-E402" | "FX-W430" => 35,
                "FX-W410" | "FX-W411" => 15,
                _ => continue,
            };
            if let Some(m) = v.get("mod_id").and_then(serde_json::Value::as_str) {
                add(m, pts, format!("logged {code} in fablex.jsonl"));
            }
            if let Some(arr) = v.get("mods").and_then(serde_json::Value::as_array) {
                for item in arr {
                    if let Some(m) = item.as_str() {
                        add(m, pts, format!("logged {code} in fablex.jsonl"));
                    }
                }
            }
        }
    }

    map
}

#[derive(Debug, Serialize)]
struct BisectReport {
    schema: &'static str,
    mods_dir: String,
    outcome: BisectOutcome,
    session: BisectSessionState,
}

fn build_session_for_mods_dir(mods_dir: &Path) -> Result<BisectSessionState, String> {
    let (orig_disabled, had_file) = load_disabled_mods(mods_dir);
    let opts = SceneCheckOptions {
        excluded_mods: orig_disabled.clone(),
        ..SceneCheckOptions::default()
    };
    let check = check_mods_dir(mods_dir, &opts);
    if check.resolved_mods.is_empty() {
        let errs: Vec<String> = check
            .report
            .diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .map(ToString::to_string)
            .collect();
        if !errs.is_empty() {
            return Err(format!(
                "cannot start bisect because mod resolution failed in '{}':\n  {}",
                mods_dir.display(),
                errs.join("\n  ")
            ));
        }
        return Err(format!(
            "no active mods found in '{}' to bisect",
            mods_dir.display()
        ));
    }

    let evidence = collect_runtime_evidence(mods_dir);
    Ok(BisectSessionState::start(
        &check.resolved_mods,
        orig_disabled.into_iter().collect(),
        had_file,
        &evidence,
    ))
}

fn cmd_start(mods_dir: &Path, json: bool) -> Result<ExitCode, String> {
    if state_file_path(mods_dir).is_file() {
        return Err(format!(
            "a bisect session is already active in '{}'; run `fablex bisect status` or `fablex bisect reset` first",
            mods_dir.display()
        ));
    }
    let session = build_session_for_mods_dir(mods_dir)?;
    let disabled_for_step = session.disabled_mods_for_current_step();
    save_session_state(mods_dir, &session)?;
    save_disabled_mods(mods_dir, &disabled_for_step)?;

    let outcome = session.outcome();
    emit_bisect_output(mods_dir, &outcome, &session, json)?;
    Ok(ExitCode::SUCCESS)
}

fn cmd_verdict(mods_dir: &Path, verdict: BisectVerdict, json: bool) -> Result<ExitCode, String> {
    let mut session = load_session_state(mods_dir)?;
    let outcome = session.record_verdict(verdict)?;
    save_session_state(mods_dir, &session)?;

    match &outcome {
        BisectOutcome::InProgress { .. } => {
            let disabled = session.disabled_mods_for_current_step();
            save_disabled_mods(mods_dir, &disabled)?;
        }
        BisectOutcome::Isolated { .. } | BisectOutcome::NoSingleCulprit { .. } => {}
    }

    emit_bisect_output(mods_dir, &outcome, &session, json)?;
    Ok(ExitCode::SUCCESS)
}

fn cmd_status(mods_dir: &Path, json: bool) -> Result<ExitCode, String> {
    let session = load_session_state(mods_dir)?;
    let outcome = session.outcome();
    emit_bisect_output(mods_dir, &outcome, &session, json)?;
    Ok(ExitCode::SUCCESS)
}

#[derive(Debug, Serialize)]
struct BisectResetReport {
    schema: &'static str,
    mods_dir: String,
    restored_disabled_mods: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    kept_culprit_disabled: Option<String>,
}

fn cmd_reset(mods_dir: &Path, disable_culprit: bool, json: bool) -> Result<ExitCode, String> {
    let session = load_session_state(mods_dir)?;
    let culprit = if disable_culprit {
        match session.outcome() {
            BisectOutcome::Isolated { culprit, .. } => Some(culprit),
            _ => return Err(
                "--disable-culprit requires a converged bisect session with an isolated culprit"
                    .to_owned(),
            ),
        }
    } else {
        None
    };

    let restored = restore_disabled_mods(mods_dir, &session, culprit.as_deref())?;
    let _ = fs::remove_file(state_file_path(mods_dir));

    let rep = BisectResetReport {
        schema: "fablex.bisect-reset/1",
        mods_dir: mods_dir.display().to_string(),
        restored_disabled_mods: restored.into_iter().collect(),
        kept_culprit_disabled: culprit,
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&rep).map_err(|e| e.to_string())?
        );
    } else {
        println!("Bisect session reset in {}.", rep.mods_dir);
        if let Some(ref c) = rep.kept_culprit_disabled {
            println!(
                "  Restored original mod state and kept culprit '{}' disabled in _config/disabled_mods.toml.",
                c
            );
        } else {
            println!(
                "  Restored original _config/disabled_mods.toml ({} disabled mod(s)).",
                rep.restored_disabled_mods.len()
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[derive(Debug, Serialize)]
struct BisectRunReport {
    schema: &'static str,
    mods_dir: String,
    command: String,
    from_telemetry: bool,
    restored_original_state: bool,
    outcome: BisectOutcome,
    history: Vec<fablex_scene::BisectHistoryEntry>,
}

/// Snapshot of runtime telemetry before one bisect probe runs (`--from-telemetry`, AUD-13).
struct TelemetrySnapshot {
    crash_zips: BTreeSet<String>,
    jsonl_len: usize,
    unfinished_starts: u64,
}

fn read_boot_state(mods_dir: &Path) -> (u64, bool) {
    let path = mods_dir.join("_runtime").join("boot_state.json");
    let Ok(raw) = fs::read_to_string(&path) else {
        return (0, false);
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return (0, false);
    };
    let unfinished = v
        .get("unfinished_starts")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let guard = v
        .get("guard_active")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    (unfinished, guard)
}

impl TelemetrySnapshot {
    fn capture(mods_dir: &Path) -> Self {
        let crash_dir = mods_dir.join("_runtime").join("crash_reports");
        let crash_zips = fs::read_dir(&crash_dir)
            .ok()
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| n.starts_with("crash_report_") && n.ends_with(".zip"))
            .collect();
        let jsonl_len = fs::metadata(mods_dir.join("_runtime").join("logs").join("fablex.jsonl"))
            .map(|m| m.len() as usize)
            .unwrap_or(0);
        let (unfinished_starts, _) = read_boot_state(mods_dir);
        Self {
            crash_zips,
            jsonl_len,
            unfinished_starts,
        }
    }
}

/// Evaluates post-step runtime telemetry (`crash_report_*.zip`, `_runtime/boot_state.json`,
/// `_runtime/logs/last_boot.json`, and newly appended `fablex.jsonl` lines) to classify a
/// bisect step without manual input (AUD-13).
fn classify_step_from_telemetry(
    mods_dir: &Path,
    before: &TelemetrySnapshot,
    active_mods: &[String],
) -> Option<String> {
    let active_set: BTreeSet<&str> = active_mods.iter().map(String::as_str).collect();

    // 1. Any new crash report bundle produced during this probe marks the step Bad.
    let crash_dir = mods_dir.join("_runtime").join("crash_reports");
    if let Ok(rd) = fs::read_dir(&crash_dir) {
        let mut new_zips: Vec<PathBuf> = rd
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                    n.starts_with("crash_report_")
                        && n.ends_with(".zip")
                        && !before.crash_zips.contains(n)
                })
            })
            .collect();
        new_zips.sort();
        if let Some(latest) = new_zips.last() {
            return Some(format!(
                "new crash report produced: {}",
                latest
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("crash_report.zip")
            ));
        }
    }

    // 2. Inspect `_runtime/boot_state.json` (`fablex.boot-state/1`): an unfinished start
    // means the game did not reach its first healthy frame.
    let (unfinished_after, guard_active) = read_boot_state(mods_dir);
    if unfinished_after > before.unfinished_starts {
        return Some(format!(
            "boot_state.json recorded an unfinished start ({unfinished_after})"
        ));
    }
    if guard_active {
        return Some("boot_state.json reported guard_active=true".to_owned());
    }

    // 3. Inspect `_runtime/logs/last_boot.json` (`fablex.last-boot/1`) for boot-loop guard
    // or fatal disabled_mods (`{ "<mod_id>": ["FX-E406", ...] }`).
    let last_boot_path = mods_dir
        .join("_runtime")
        .join("logs")
        .join("last_boot.json");
    if let Ok(raw) = fs::read_to_string(&last_boot_path) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
            if v.get("boot_loop_guarded")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
            {
                return Some("last_boot.json reported boot_loop_guarded=true".to_owned());
            }
            if let Some(disabled) = v
                .get("disabled_mods")
                .and_then(serde_json::Value::as_object)
            {
                for (mod_id, codes_val) in disabled {
                    if !active_set.is_empty() && !active_set.contains(mod_id.as_str()) {
                        continue;
                    }
                    let fatal = codes_val.as_array().is_some_and(|codes| {
                        codes
                            .iter()
                            .filter_map(serde_json::Value::as_str)
                            .any(|c| matches!(c, "FX-E401" | "FX-E402" | "FX-E405" | "FX-E406"))
                    });
                    if fatal {
                        return Some(format!(
                            "last_boot.json disabled active mod '{mod_id}' with fatal fault"
                        ));
                    }
                }
            }
        }
    }

    // 3. Check newly appended lines in `_runtime/logs/fablex.jsonl` for fatal fault codes.
    let jsonl_path = mods_dir.join("_runtime").join("logs").join("fablex.jsonl");
    if let Ok(bytes) = fs::read(&jsonl_path) {
        let start = if bytes.len() >= before.jsonl_len {
            before.jsonl_len
        } else {
            // Log rotated or truncated by the new game launch; scan the whole new file.
            0
        };
        let tail = String::from_utf8_lossy(&bytes[start..]);
        for line in tail.lines() {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            let Some(code) = v.get("code").and_then(serde_json::Value::as_str) else {
                continue;
            };
            if matches!(code, "FX-E401" | "FX-E402" | "FX-E405" | "FX-E406") {
                let blamed = v
                    .get("mod_id")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("unknown");
                if blamed == "unknown" || active_set.is_empty() || active_set.contains(blamed) {
                    return Some(format!("fablex.jsonl recorded fatal {code} for '{blamed}'"));
                }
            }
        }
    }

    None
}

fn cmd_run(
    mods_dir: &Path,
    command_str: &str,
    max_steps: usize,
    from_telemetry: bool,
    keep_state: bool,
    json: bool,
) -> Result<ExitCode, String> {
    if command_str.trim().is_empty() {
        return Err("--cmd must not be empty".to_owned());
    }
    let step_cap = max_steps.clamp(1, 256);

    let mut session = if state_file_path(mods_dir).is_file() {
        load_session_state(mods_dir)?
    } else {
        build_session_for_mods_dir(mods_dir)?
    };

    for _ in 0..step_cap {
        let BisectOutcome::InProgress { ref test_mods, .. } = session.outcome() else {
            break;
        };
        let disabled = session.disabled_mods_for_current_step();
        save_session_state(mods_dir, &session)?;
        save_disabled_mods(mods_dir, &disabled)?;

        let before = from_telemetry.then(|| TelemetrySnapshot::capture(mods_dir));
        let active_csv = test_mods.join(",");
        let status = run_probe_shell(command_str, mods_dir, &active_csv)?;
        let code = status.unwrap_or(1);
        if code == 125 {
            if !keep_state {
                let _ = restore_disabled_mods(mods_dir, &session, None);
                let _ = fs::remove_file(state_file_path(mods_dir));
            }
            return Err(
                "probe command exited with code 125 (untriaged / skip); aborted automated bisect"
                    .to_owned(),
            );
        }
        let telemetry_fault = before
            .as_ref()
            .and_then(|snap| classify_step_from_telemetry(mods_dir, snap, test_mods));
        let verdict = if code != 0 || telemetry_fault.is_some() {
            BisectVerdict::Bad
        } else {
            BisectVerdict::Good
        };
        let _ = session.record_verdict(verdict)?;
        save_session_state(mods_dir, &session)?;
    }

    let final_outcome = session.outcome();
    let restored_original_state = !keep_state;
    if restored_original_state {
        let _ = restore_disabled_mods(mods_dir, &session, None);
        let _ = fs::remove_file(state_file_path(mods_dir));
    }

    let report = BisectRunReport {
        schema: "fablex.bisect-run/1",
        mods_dir: mods_dir.display().to_string(),
        command: command_str.to_owned(),
        from_telemetry,
        restored_original_state,
        outcome: final_outcome,
        history: session.history,
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        match &report.outcome {
            BisectOutcome::Isolated {
                culprit,
                required_ancestors,
                steps_taken,
            } => {
                println!(
                    "Bisect isolated culprit mod '{}' in {} step(s)!",
                    culprit, steps_taken
                );
                if !required_ancestors.is_empty() {
                    println!(
                        "  Required dependency chain: {}",
                        required_ancestors.join(" -> ")
                    );
                }
            }
            BisectOutcome::NoSingleCulprit {
                detail,
                steps_taken,
            } => {
                println!("No single culprit isolated after {steps_taken} step(s): {detail}");
            }
            BisectOutcome::InProgress { suspects, .. } => {
                println!(
                    "Stopped after reaching --max-steps ({} suspect(s) remaining: {}).",
                    suspects.len(),
                    suspects.join(", ")
                );
            }
        }
        if report.restored_original_state {
            println!("  Restored original _config/disabled_mods.toml.");
        }
    }

    Ok(ExitCode::SUCCESS)
}

fn run_probe_shell(
    command_str: &str,
    mods_dir: &Path,
    active_mods_csv: &str,
) -> Result<Option<i32>, String> {
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        // `cmd.exe` does not understand the `\"` escaping that `Command::arg` applies, so a probe
        // such as `findstr /C:"name"` would search for the wrong text. Pass the command verbatim:
        // with `/S /C "..."`, cmd strips exactly the outer quotes and runs the rest unchanged.
        let mut c = Command::new("cmd");
        c.arg("/D")
            .arg("/S")
            .arg("/C")
            .raw_arg(format!("\"{command_str}\""));
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new("sh");
        c.arg("-c").arg(command_str);
        c
    };
    let status = cmd
        .env("FABLEX_MODS_DIR", mods_dir)
        .env("FABLEX_BISECT_ACTIVE_MODS", active_mods_csv)
        .status()
        .map_err(|e| format!("failed launching probe command '{command_str}': {e}"))?;
    Ok(status.code())
}

fn emit_bisect_output(
    mods_dir: &Path,
    outcome: &BisectOutcome,
    session: &BisectSessionState,
    json: bool,
) -> Result<(), String> {
    if json {
        let rep = BisectReport {
            schema: "fablex.bisect-report/1",
            mods_dir: mods_dir.display().to_string(),
            outcome: outcome.clone(),
            session: session.clone(),
        };
        println!(
            "{}",
            serde_json::to_string_pretty(&rep).map_err(|e| e.to_string())?
        );
        return Ok(());
    }

    match outcome {
        BisectOutcome::InProgress {
            test_mods,
            disabled_for_step,
            suspects,
            estimated_steps_left,
        } => {
            println!(
                "Bisect step {} ({} suspect(s) remaining, ~{} step(s) left):",
                session.history.len() + 1,
                suspects.len(),
                estimated_steps_left
            );
            println!(
                "  Enabled for this test ({}/{}): {}",
                test_mods.len(),
                session.all_mods.len(),
                if test_mods.is_empty() {
                    "(none)".to_owned()
                } else {
                    test_mods.join(", ")
                }
            );
            if !disabled_for_step.is_empty() {
                println!(
                    "  Temporarily disabled ({}): {}",
                    disabled_for_step.len(),
                    disabled_for_step.join(", ")
                );
            }
            if session.history.is_empty() {
                let top: Vec<String> = session
                    .ranked_suspects
                    .iter()
                    .filter(|s| s.score > 5)
                    .take(3)
                    .map(|s| {
                        if s.reasons.is_empty() {
                            format!("{} (score {})", s.mod_id, s.score)
                        } else {
                            format!("{} (score {}: {})", s.mod_id, s.score, s.reasons.join("; "))
                        }
                    })
                    .collect();
                if !top.is_empty() {
                    println!("  Top suspects: {}", top.join(" | "));
                }
            }
            println!(
                "  Next: launch the game (or test), then run `fablex bisect bad` if the problem happened or `fablex bisect good` if it worked."
            );
        }
        BisectOutcome::Isolated {
            culprit,
            required_ancestors,
            steps_taken,
        } => {
            println!(
                "Isolated culprit mod: '{}' (converged in {} step(s))!",
                culprit, steps_taken
            );
            if !required_ancestors.is_empty() {
                println!(
                    "  Required dependencies tested alongside '{}': {}",
                    culprit,
                    required_ancestors.join(" -> ")
                );
            }
            println!(
                "  To restore your other mods and keep '{}' disabled: fablex bisect reset --disable-culprit",
                culprit
            );
            println!("  To restore all mods as before bisect:             fablex bisect reset");
        }
        BisectOutcome::NoSingleCulprit {
            detail,
            steps_taken,
        } => {
            println!("Bisect finished after {steps_taken} step(s): {detail}");
            println!("  Run `fablex bisect reset` to restore your original mod list.");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn collects_causal_json_and_last_boot_evidence() {
        let tmp = tempfile::tempdir().unwrap();
        let crash_dir = tmp.path().join("_runtime").join("crash_reports");
        let logs_dir = tmp.path().join("_runtime").join("logs");
        fs::create_dir_all(&crash_dir).unwrap();
        fs::create_dir_all(&logs_dir).unwrap();

        let zip_path = crash_dir.join("crash_report_1700000000000.zip");
        {
            let f = fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("causal.json", opts).unwrap();
            zw.write_all(
                br#"{"suspects":[{"mod_id":"causal_culprit","link":"in_flight"},{"mod_id":"native_culprit","link":"owns_faulting_module"}]}"#,
            )
            .unwrap();
            zw.finish().unwrap();
        }
        fs::write(
            logs_dir.join("last_boot.json"),
            br#"{"schema":"fablex.last-boot/1","boot_loop_guarded":false,"disabled_mods":{"bad_boot_mod":["FX-E406"]}}"#,
        )
        .unwrap();

        let ev = collect_runtime_evidence(tmp.path());
        assert!(ev.contains_key("causal_culprit"), "{ev:?}");
        assert!(ev.contains_key("native_culprit"), "{ev:?}");
        assert!(ev.contains_key("bad_boot_mod"), "{ev:?}");
    }

    #[test]
    fn telemetry_classifier_flags_failed_boot_and_new_crash_report() {
        let tmp = tempfile::tempdir().unwrap();
        let runtime_dir = tmp.path().join("_runtime");
        let crash_dir = runtime_dir.join("crash_reports");
        let logs_dir = runtime_dir.join("logs");
        fs::create_dir_all(&crash_dir).unwrap();
        fs::create_dir_all(&logs_dir).unwrap();

        let before = TelemetrySnapshot::capture(tmp.path());
        let active = vec!["mod_a".to_owned(), "mod_b".to_owned()];

        // Clean boot (`fablex.last-boot/1` + `fablex.boot-state/1`) -> Good (None).
        fs::write(
            runtime_dir.join("boot_state.json"),
            br#"{"schema":"fablex.boot-state/1","unfinished_starts":0,"guard_active":false}"#,
        )
        .unwrap();
        fs::write(
            logs_dir.join("last_boot.json"),
            br#"{"schema":"fablex.last-boot/1","boot_loop_guarded":false,"disabled_mods":{}}"#,
        )
        .unwrap();
        assert_eq!(
            classify_step_from_telemetry(tmp.path(), &before, &active),
            None
        );

        // Unfinished start in boot_state.json -> Bad.
        fs::write(
            runtime_dir.join("boot_state.json"),
            br#"{"schema":"fablex.boot-state/1","unfinished_starts":1,"guard_active":false}"#,
        )
        .unwrap();
        let fault = classify_step_from_telemetry(tmp.path(), &before, &active);
        assert!(fault.is_some(), "unfinished start should classify as Bad");

        // Restore boot_state.json, record fatal disabled_mods entry in last_boot.json -> Bad.
        fs::write(
            runtime_dir.join("boot_state.json"),
            br#"{"schema":"fablex.boot-state/1","unfinished_starts":0,"guard_active":false}"#,
        )
        .unwrap();
        fs::write(
            logs_dir.join("last_boot.json"),
            br#"{"schema":"fablex.last-boot/1","boot_loop_guarded":false,"disabled_mods":{"mod_a":["FX-E406"]}}"#,
        )
        .unwrap();
        let disabled_fault = classify_step_from_telemetry(tmp.path(), &before, &active);
        assert!(
            disabled_fault.is_some(),
            "fatal disabled_mods map entry should classify as Bad"
        );

        // Restore clean last_boot.json, add new crash report -> Bad.
        fs::write(
            logs_dir.join("last_boot.json"),
            br#"{"schema":"fablex.last-boot/1","boot_loop_guarded":false,"disabled_mods":{}}"#,
        )
        .unwrap();
        fs::write(crash_dir.join("crash_report_1700000001000.zip"), b"PK").unwrap();
        let crash_fault = classify_step_from_telemetry(tmp.path(), &before, &active);
        assert!(
            crash_fault.is_some(),
            "new crash zip should classify as Bad"
        );
    }
}
