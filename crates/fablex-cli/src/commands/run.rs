//! `fablex run` — starts the headless mock game (`fablex-mock`) shipped next to `fablex`.
//!
//! The mock game lives in its own executable so the CLI never links the runtime; this
//! command finds it and forwards the arguments.

use std::path::PathBuf;
use std::process::{Command, ExitCode};

use crate::cli::RunArgs;

const MOCK_EXE: &str = if cfg!(windows) {
    "fablex-mock.exe"
} else {
    "fablex-mock"
};

/// Where `fablex-mock` is looked for: `FABLEX_MOCK`, next to this executable, then `PATH`.
fn find_mock() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("FABLEX_MOCK") {
        let p = PathBuf::from(explicit);
        return p.is_file().then_some(p);
    }
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
    {
        let p = dir.join(MOCK_EXE);
        if p.is_file() {
            return Some(p);
        }
    }
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|d| d.join(MOCK_EXE))
            .find(|p| p.is_file())
    })
}

/// The report of a `--json` session, for the MCP server.
pub fn run_report(args: &RunArgs) -> Result<serde_json::Value, String> {
    let (mock, mut cmd) = command(args)?;
    let output = cmd
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("failed to start {}: {e}", mock.display()))?;
    serde_json::from_slice(&output.stdout).map_err(|_| {
        format!(
            "the mock game stopped without a report ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )
    })
}

/// Executes `fablex run`.
pub fn execute(args: &RunArgs) -> Result<ExitCode, String> {
    let (mock, mut cmd) = command(args)?;
    let status = cmd
        .status()
        .map_err(|e| format!("failed to start {MOCK_EXE}: {e}"))?;
    Ok(match status.code().map(u8::try_from) {
        Some(Ok(c)) => ExitCode::from(c),
        // No code (a signal) or one no program returns on purpose, such as 0xC0000005.
        _ => {
            eprintln!(
                "error: the mock game crashed ({status}). Lua cannot do that, so look at the native \
                 plugin that ran last: a bad pointer, a stack overflow or an abort in its code. Run \
                 it under a debugger to see the line: start {} with the same arguments.",
                mock.display()
            );
            ExitCode::from(1)
        }
    })
}

/// `fablex-mock` with every argument of `fablex run`, and where it was found.
fn command(args: &RunArgs) -> Result<(PathBuf, Command), String> {
    let mock = find_mock().ok_or_else(|| {
        format!(
            "`fablex run` needs {MOCK_EXE}, which ships next to fablex in the SDK download. \
             From a source checkout, build it with \
             `cargo build -p fablex-stage --features mockgame --bin fablex-mock`, \
             or point FABLEX_MOCK at it."
        )
    })?;
    let mut cmd = Command::new(&mock);
    cmd.args(&args.inputs)
        .arg("--frames")
        .arg(args.frames.to_string())
        .arg("--world-ready-frame")
        .arg(args.world_ready_frame.to_string());
    if args.watch {
        cmd.arg("--watch");
    }
    for e in &args.expect {
        cmd.arg("--expect").arg(e);
    }
    if let Some(ref dir) = args.config_dir {
        cmd.arg("--config-dir").arg(dir);
    }
    if args.verbose {
        cmd.arg("--verbose");
    }
    if args.json {
        cmd.arg("--json");
    }
    if let Some(ref table) = args.id_table {
        cmd.arg("--id-table").arg(table);
    }
    if let Some(seed) = args.seed {
        cmd.arg("--seed").arg(seed.to_string());
    }
    if let Some(ref repro) = args.repro {
        cmd.arg("--repro").arg(repro);
    }
    if let Some(ref record) = args.record_repro {
        cmd.arg("--record-repro").arg(record);
    }
    if let Some(n) = args.permute {
        cmd.arg("--permute").arg(n.to_string());
    }
    if let Some(ref canary_out) = args.canary_out {
        cmd.arg("--canary-out").arg(canary_out);
    }
    if let Some(ref sha) = args.exe_sha256 {
        cmd.arg("--exe-sha256").arg(sha);
    }
    if args.profile {
        cmd.arg("--profile");
    }
    if args.enforce_budget {
        cmd.arg("--enforce-budget");
    }
    if args.no_gameplay {
        cmd.arg("--no-gameplay");
    }
    if args.save_reload {
        cmd.arg("--save-reload");
    }
    if let Some(ref file) = args.save_file {
        cmd.arg("--save-file").arg(file);
    }
    if args.no_plugins {
        cmd.arg("--no-plugins");
    }
    Ok((mock, cmd))
}
