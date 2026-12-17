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

/// Patch day end to end: baseline on the old build, `patch` on the new build with the
/// old EXE, then the accepted fixes, then the published manifest. Every report must
/// match `schemas/patch_report.schema.json`.
#[test]
fn patch_day_pipeline_on_the_sample_pair() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let s = |p: &str| d.join(p).to_string_lossy().into_owned();
    let schema: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../schemas/patch_report.schema.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let validator = jsonschema::draft202012::new(&schema).unwrap();
    let check = |path: &str| -> serde_json::Value {
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let errors: Vec<String> = validator.iter_errors(&v).map(|e| e.to_string()).collect();
        assert!(errors.is_empty(), "{path}: {errors:#?}");
        v
    };

    assert_eq!(
        run(&["addrlib", "sample", "--pair", "--out", &s("")]),
        ExitCode::SUCCESS
    );
    let table = s("fablex-ids.json");
    assert_eq!(
        run(&[
            "addrlib",
            "regen",
            "--table",
            &table,
            "--exe",
            &s("patch_old.exe"),
            "--steam-build-id",
            "100",
            "--write"
        ]),
        ExitCode::SUCCESS
    );
    let original = std::fs::read_to_string(&table).unwrap();

    // Report only: nothing applied, five IDs need attention, table untouched.
    let code = run(&[
        "addrlib",
        "patch",
        "--table",
        &table,
        "--exe",
        &s("patch_new.exe"),
        "--old-exe",
        &s("patch_old.exe"),
        "--steam-build-id",
        "200",
        "--apply",
        "none",
        "--report-json",
        &s("r0.json"),
    ]);
    assert_eq!(code, ExitCode::from(2));
    let r0 = check(&s("r0.json"));
    assert_eq!(r0["needs_attention"], 5);
    assert_eq!(std::fs::read_to_string(&table).unwrap(), original);

    // Automatic: the four sure repairs (including game.zeta) are applied; only game.delta needs review.
    let code = run(&[
        "addrlib",
        "patch",
        "--table",
        &table,
        "--exe",
        &s("patch_new.exe"),
        "--old-exe",
        &s("patch_old.exe"),
        "--steam-build-id",
        "200",
        "--write",
        "--report-json",
        &s("r1.json"),
        "--report-md",
        &s("r1.md"),
    ]);
    assert_eq!(code, ExitCode::from(2));
    let r1 = check(&s("r1.json"));
    assert_eq!(r1["counts"]["repaired"], 4);
    assert_eq!(r1["needs_attention"], 1);

    // With accepts (what the agent writes to accept.txt), from the original table.
    std::fs::write(&table, &original).unwrap();
    let code = run(&[
        "addrlib",
        "patch",
        "--table",
        &table,
        "--exe",
        &s("patch_new.exe"),
        "--old-exe",
        &s("patch_old.exe"),
        "--steam-build-id",
        "200",
        "--write",
        "--report-json",
        &s("r2.json"),
        "--accept",
        "game.zeta=#1",
        "--accept",
        "game.delta=#1",
    ]);
    assert_eq!(code, ExitCode::SUCCESS);
    let r2 = check(&s("r2.json"));
    assert_eq!(r2["needs_attention"], 0);
    assert_eq!(run(&["addrlib", "validate", &table]), ExitCode::SUCCESS);

    // Bad accepts are refused before anything is written.
    let cli = Cli::parse_from([
        "fablex",
        "addrlib",
        "patch",
        "--table",
        &table,
        "--exe",
        &s("patch_new.exe"),
        "--accept",
        "game.zeta=#0",
    ]);
    let Commands::Addrlib(a) = cli.command else {
        unreachable!()
    };
    assert!(execute(&a).is_err());

    // What the publish workflow ships.
    assert_eq!(
        run(&[
            "addrlib",
            "manifest",
            "--table",
            &table,
            "--out",
            &s("sb.json")
        ]),
        ExitCode::SUCCESS
    );
    let sb: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(s("sb.json")).unwrap()).unwrap();
    assert_eq!(sb["schema"], "fablex.supported-builds/1");
    assert_eq!(sb["builds"].as_array().unwrap().len(), 2);

    // The drill passes on the pair.
    assert_eq!(
        run(&[
            "addrlib",
            "drill",
            "--old-exe",
            &s("patch_old.exe"),
            "--new-exe",
            &s("patch_new.exe"),
            "--samples",
            "30"
        ]),
        ExitCode::SUCCESS
    );
}
