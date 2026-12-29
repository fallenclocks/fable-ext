//! Unified `fablex` command-line entrypoint.

#![forbid(unsafe_code)]

use std::process::ExitCode;

use clap::Parser;
use fablex_cli::{run, Cli};
use tracing_subscriber::EnvFilter;

/// Reading the command line needs about 1 MiB of stack in a debug build, because every
/// command's options are built side by side. Windows gives the main thread no more than that.
const STACK_BYTES: usize = 16 << 20;

fn main() -> ExitCode {
    // Route any optional RUST_LOG tracing strictly to stderr so stdout stays pure for --json.
    if std::env::var_os("RUST_LOG").is_some() {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(EnvFilter::from_default_env())
            .with_writer(std::io::stderr)
            .try_init();
    }

    let worker = std::thread::Builder::new()
        .name("fablex".to_owned())
        .stack_size(STACK_BYTES)
        .spawn(|| run(Cli::parse()));
    match worker.map(std::thread::JoinHandle::join) {
        Ok(Ok(code)) => code,
        // The panic message is already on stderr.
        Ok(Err(_)) => ExitCode::from(101),
        Err(e) => {
            eprintln!("error: could not start: {e}");
            ExitCode::FAILURE
        }
    }
}
