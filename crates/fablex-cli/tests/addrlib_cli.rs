//! End-to-end `fablex addrlib` pipeline on the synthetic sample game: the same steps
//! the self-hosted regeneration job runs, without any game files.

use std::process::ExitCode;

use clap::Parser;
use fablex_cli::commands::addrlib::{execute, sha256_hex};
use fablex_cli::{Cli, Commands};

fn run(args: &[&str]) -> ExitCode {
    let cli = Cli::parse_from(std::iter::once("fablex").chain(args.iter().copied()));
    match cli.command {
        Commands::Addrlib(a) => execute(&a).expect("command runs"),
        other => panic!("unexpected command {other:?}"),
    }
}

#[test]
fn regen_pipeline_on_sample_builds() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let s = |p: &str| d.join(p).to_string_lossy().into_owned();

    assert_eq!(
        run(&["addrlib", "sample", "--out", &s(""), "--variant", "0"]),
        ExitCode::SUCCESS
    );
    assert_eq!(
        run(&["addrlib", "sample", "--out", &s(""), "--variant", "2"]),
        ExitCode::SUCCESS
    );
    assert_eq!(
        run(&["addrlib", "validate", &s("fablex-ids.json")]),
        ExitCode::SUCCESS
    );

    // Baseline build: everything resolves, table written.
    let code = run(&[
        "addrlib",
        "regen",
        "--table",
        &s("fablex-ids.json"),
        "--exe",
        &s("sample_game_v0.exe"),
        "--steam-build-id",
        "100",
        "--write",
        "--report-md",
        &s("out/v0.md"),
    ]);
    assert_eq!(code, ExitCode::SUCCESS);
    let table = std::fs::read_to_string(d.join("fablex-ids.json")).unwrap();
    let sha_v0 = sha256_hex(&std::fs::read(d.join("sample_game_v0.exe")).unwrap());
    assert!(table.contains(&sha_v0), "baseline build recorded");
    assert!(table.contains("\"table_version\": 2"));

    // Patched build: one ID is ambiguous, exit code 2, report lists it.
    let code = run(&[
        "addrlib",
        "regen",
        "--table",
        &s("fablex-ids.json"),
        "--exe",
        &s("sample_game_v2.exe"),
        "--steam-build-id",
        "200",
        "--write",
        "--report-md",
        &s("out/v2.md"),
        "--report-json",
        &s("out/v2.json"),
    ]);
    assert_eq!(code, ExitCode::from(2));
    let md = std::fs::read_to_string(d.join("out/v2.md")).unwrap();
    assert!(md.contains("**1 broken**"), "{md}");
    assert!(md.contains("world.spawn_item"), "{md}");
    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(d.join("out/v2.json")).unwrap()).unwrap();
    assert_eq!(json["counts"]["moved"], 3);
    assert_eq!(json["baseline_sha256"], sha_v0);

    // Scanning the patched build with the updated table now uses stored offsets.
    assert_eq!(
        run(&[
            "addrlib",
            "scan",
            "--table",
            &s("fablex-ids.json"),
            "--exe",
            &s("sample_game_v2.exe")
        ]),
        ExitCode::from(2),
        "spawn_item still fails"
    );

    // Outputs never contain EXE bytes: the reports and table are small text files.
    for f in ["fablex-ids.json", "out/v2.md", "out/v2.json"] {
        let text = std::fs::read_to_string(d.join(f)).unwrap();
        assert!(!text.contains("MZ\u{90}") && text.len() < 16 * 1024, "{f}");
    }
}
