//! `fablex-mock`: run mods in a headless mock game (what `fablex run` starts).

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use fablex_core::mockgame::{run, MockOptions};

/// Run FableExt mods in a headless mock game: no game install needed.
///
/// Loads Lua scripts and native plugins against a mock engine with every domain and the
/// gameplay functions enabled, plays a short session (init, world ready, frames, shutdown)
/// and prints every mod log line. Exits 1 if a mod fails to load, a script stops on an
/// error, or an --expect line never appears.
#[derive(Debug, Parser)]
#[command(name = "fablex-mock", version)]
struct Args {
    /// Mod folders (with manifest.json) or mods folders (holding mod folders). Default: `.`
    #[arg(value_name = "MOD_OR_MODS_DIR")]
    inputs: Vec<PathBuf>,
    /// Frames to run before shutting down.
    #[arg(long, default_value_t = 120)]
    frames: u32,
    /// Frame on which on_world_ready fires (0 = before the first frame).
    #[arg(long, default_value_t = 1)]
    world_ready_frame: u32,
    /// Keep running and hot-reload Lua and config files when you save them.
    #[arg(long)]
    watch: bool,
    /// Fail unless some log line contains this text (repeatable). Not with --watch.
    #[arg(long, value_name = "TEXT", conflicts_with = "watch")]
    expect: Vec<String>,
    /// Folder with players' `<mod_id>.toml` config overrides (default: `_config` next to the mods).
    #[arg(long, value_name = "DIR")]
    config_dir: Option<PathBuf>,
    /// Also print framework log lines.
    #[arg(long, short)]
    verbose: bool,
    /// Print a JSON report on stdout at the end (progress lines go to stderr). Not with --watch.
    #[arg(long, conflicts_with = "watch")]
    json: bool,
    /// Optional address-library ID table (`fablex-ids.json`) to seed mock addressing.
    #[arg(long, value_name = "ID_TABLE")]
    id_table: Option<PathBuf>,
    /// Deterministic PRNG seed for `math.random` (`F-77`) and `--permute` (`F-78`).
    #[arg(long, value_name = "SEED")]
    seed: Option<u64>,
    /// Replay a recorded `.fablex-repro` archive (`F-77`).
    #[arg(long, value_name = "FILE", conflicts_with = "watch")]
    repro: Option<PathBuf>,
    /// Record this session into a `.fablex-repro` archive (`F-77`).
    #[arg(long, value_name = "FILE", conflicts_with = "watch")]
    record_repro: Option<PathBuf>,
    /// Run N constrained valid load-order permutations and verify identical final co-save (`F-78`).
    #[arg(long, value_name = "N", conflicts_with = "watch")]
    permute: Option<usize>,
    /// Write a `fablex.canary-report/1` JSON report after running the canary mod (`§8.4`, `F-82`).
    #[arg(long, value_name = "FILE", conflicts_with = "watch")]
    canary_out: Option<PathBuf>,
    /// Optional lowercase 64-hex EXE SHA-256 recorded in `--canary-out`.
    #[arg(long, value_name = "HEX")]
    exe_sha256: Option<String>,
    /// Print per-mod tick latency, overrun, and memory profiling summary at session end.
    #[arg(long)]
    profile: bool,
    /// Enforce real frame budgets/throttling and fail if any mod overruns or exceeds slow-mod budget.
    #[arg(long)]
    enforce_budget: bool,
    /// Run without gameplay functions, like a game build FableExt has not mapped yet.
    #[arg(long, conflicts_with_all = ["repro", "record_repro", "canary_out"])]
    no_gameplay: bool,
    /// Save and load once during the session, so on_save and on_load run.
    #[arg(long, conflicts_with_all = ["repro", "record_repro"])]
    save_reload: bool,
    /// Load the mods' save data from this file, if it exists, and save it there at the end.
    #[arg(long, value_name = "FILE", conflicts_with_all = ["watch", "permute", "repro", "record_repro"])]
    save_file: Option<PathBuf>,
    /// Do not load native plugins, only Lua and data.
    #[arg(long)]
    no_plugins: bool,
}

fn main() -> ExitCode {
    let args = Args::parse();
    let inputs = if args.inputs.is_empty() {
        vec![PathBuf::from(".")]
    } else {
        args.inputs
    };
    let report = run(&MockOptions {
        inputs,
        frames: args.frames,
        world_ready_frame: args.world_ready_frame,
        watch: args.watch,
        expect: args.expect,
        config_dir: args.config_dir,
        verbose: args.verbose,
        json: args.json,
        id_table: args.id_table,
        seed: args.seed,
        repro: args.repro,
        record_repro: args.record_repro,
        permute: args.permute,
        canary_out: args.canary_out,
        exe_sha256: args.exe_sha256,
        profile: args.profile,
        enforce_budget: args.enforce_budget,
        no_gameplay: args.no_gameplay,
        save_reload: args.save_reload,
        save_file: args.save_file,
        no_plugins: args.no_plugins,
        ..MockOptions::default()
    });
    if args.json {
        match serde_json::to_string_pretty(&report.to_json()) {
            Ok(text) => println!("{text}"),
            Err(e) => {
                eprintln!("failed to write the JSON report: {e}");
                return ExitCode::from(2);
            }
        }
    }
    if report.passed() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}
