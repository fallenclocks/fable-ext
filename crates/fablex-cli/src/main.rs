//! Unified `fablex` command-line entrypoint.

#![forbid(unsafe_code)]

use std::process::ExitCode;

use clap::Parser;
use fablex_cli::{run, Cli};
use tracing_subscriber::EnvFilter;

fn main() -> ExitCode {
    // Route any optional RUST_LOG tracing strictly to stderr so stdout stays pure for --json.
    if std::env::var_os("RUST_LOG").is_some() {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(EnvFilter::from_default_env())
            .with_writer(std::io::stderr)
            .try_init();
    }

    let cli = Cli::parse();
    run(cli)
}
