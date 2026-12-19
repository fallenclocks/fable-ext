//! `fablex-bench` — per-frame overhead benchmark gate (`#283`).

use std::process::ExitCode;
use std::time::Duration;

use clap::Parser;
use fablex_core::bench_suite::{format_table, run_suite, BenchOptions};

#[derive(Debug, Parser)]
#[command(
    name = "fablex-bench",
    about = "FableExt per-frame tick overhead benchmark gate (#283)"
)]
struct Args {
    /// Emit machine-readable JSON instead of a human-readable table.
    #[arg(long)]
    json: bool,
    /// Warmup frames discarded per case.
    #[arg(long, default_value_t = 100)]
    warmup: usize,
    /// Measured frames per case.
    #[arg(long, default_value_t = 400)]
    frames: usize,
    /// Optional artificial sleep per frame in milliseconds (to verify gate failures).
    #[arg(long, default_value_t = 0.0)]
    inject_sleep_ms: f64,
    /// Multiplier applied to release budgets (default 1.0 in release, 4.0 in debug).
    #[arg(long)]
    budget_scale: Option<f64>,
}

fn main() -> ExitCode {
    let args = Args::parse();
    let opts = BenchOptions {
        warmup_frames: args.warmup,
        sample_frames: args.frames,
        inject_sleep: if args.inject_sleep_ms > 0.0 {
            Duration::from_secs_f64(args.inject_sleep_ms / 1_000.0)
        } else {
            Duration::ZERO
        },
        budget_scale: args
            .budget_scale
            .unwrap_or(if cfg!(debug_assertions) { 4.0 } else { 1.0 }),
    };

    let report = run_suite(&opts);
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).expect("serialize bench report")
        );
    } else {
        print!("{}", format_table(&report));
    }

    if report.passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
