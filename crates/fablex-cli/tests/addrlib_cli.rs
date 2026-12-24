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

    // Report only: nothing applied, four IDs need attention, table untouched.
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
    assert_eq!(r0["needs_attention"], 4);
    assert_eq!(std::fs::read_to_string(&table).unwrap(), original);

    // Automatic: the three sure repairs are applied; only game.delta needs review.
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
    assert_eq!(r1["counts"]["repaired"], 3);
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
        "game.beta=#1",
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

/// An EXE with a table of ten `{name, function}` rows. `build` moves every function and
/// drops that many rows from the front.
fn exe_with_a_name_table(build: usize) -> (Vec<u8>, impl Fn(usize) -> u32) {
    use fablex_addrlib::testing::{
        section_rva, Blob, PeBuilder, DEFAULT_IMAGE_BASE, SCN_CODE, SCN_RDATA,
    };
    let function = move |i: usize| section_rva(0) + 0x100 + (0x40 * i + 0x20 * build) as u32;
    let mut code = Blob::code(section_rva(0), 0x800);
    let mut data = Blob::data(section_rva(1), 0x800);
    for (row, i) in (build..10).enumerate() {
        let name = data.put_cstr(0x401 + 0x20 * i, &format!("Command{i}"));
        code.put((function(i) - code.rva) as usize, &[0x53, 0x5B, 0xC3]);
        data.put_u64(16 * row, DEFAULT_IMAGE_BASE + u64::from(name));
        data.put_u64(16 * row + 8, DEFAULT_IMAGE_BASE + u64::from(function(i)));
    }
    let exe = PeBuilder::new()
        .section(".text", SCN_CODE, code.bytes)
        .section(".rdata", SCN_RDATA, data.bytes)
        .build_file();
    (exe, function)
}

#[test]
fn find_by_name_writes_an_id_that_the_next_build_resolves() {
    use fablex_addrlib::{resolve, IdTable, PeImage, ResolveOptions, Rva};
    let dir = tempfile::tempdir().unwrap();
    let (exe, table) = (dir.path().join("game.exe"), dir.path().join("ids.json"));
    let (old, _) = exe_with_a_name_table(0);
    std::fs::write(&exe, old).unwrap();
    let find = |name: &str| {
        std::process::Command::new(env!("CARGO_BIN_EXE_fablex"))
            .args(["addrlib", "find", "--name", name, "--exe"])
            .arg(&exe)
            .args(["--emit-id", "player.command", "--into"])
            .arg(&table)
            .output()
            .unwrap()
    };
    assert!(!find("Command99").status.success());
    assert!(!table.exists());
    let out = find("Command5");
    assert!(out.status.success(), "{out:?}");

    let ids = IdTable::load_tolerant(&table).unwrap().0;
    let (new, function) = exe_with_a_name_table(2);
    let image = PeImage::from_file_bytes(&new).unwrap();
    let sha = "a".repeat(64);
    let found = resolve(&ids, &sha, &image, &ResolveOptions::default());
    assert_eq!(found.resolved["player.command"].rva, Rva(function(5)));
}

/// An EXE with 64 functions. In a closed one, every function starts with a byte that no
/// compiler starts a function with, as encrypted code does.
fn exe_with_functions(closed: bool) -> Vec<u8> {
    use fablex_addrlib::testing::{section_rva, Blob, PeBuilder, SCN_CODE, SCN_RDATA};
    let mut code = Blob::code(section_rva(0), 0x800);
    let mut list = Blob::data(section_rva(1), 0x800);
    for i in 0..64u32 {
        let at = 0x20 * i;
        let first = if closed { 0x06 } else { 0x53 };
        code.put(at as usize, &[first, 0x5B, 0xC3]);
        list.put_u32(12 * i as usize, code.rva + at);
        list.put_u32(12 * i as usize + 4, code.rva + at + 3);
        list.put_u32(12 * i as usize + 8, list.rva + 0x700);
    }
    let list_rva = list.rva;
    PeBuilder::new()
        .section(".text", SCN_CODE, code.bytes)
        .section(".pdata", SCN_RDATA, list.bytes)
        .data_directory(3, list_rva, 64 * 12)
        .build_file()
}

#[test]
fn self_check_says_when_the_code_is_closed() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("game.exe");
    for closed in [false, true] {
        std::fs::write(&exe, exe_with_functions(closed)).unwrap();
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_fablex"))
            .args(["addrlib", "find", "--self-check", "--json", "--exe"])
            .arg(&exe)
            .output()
            .unwrap();
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(report["code_unreadable"], closed, "{out:?}");
        assert_eq!(report["runtime_functions"], 64);
    }
}

/// The same steps on a DLL: `--exe game.dll` works on the IDs in it, and leaves the others alone.
#[test]
fn ids_in_a_dll_are_written_and_regenerated_with_the_dll() {
    let dir = tempfile::tempdir().unwrap();
    let s = |p: &str| dir.path().join(p).to_string_lossy().into_owned();
    let game = fablex_addrlib::testing::sample_game(0, false, false);
    let bytes = game.builder.build_file();
    std::fs::write(s("Game-Core.DLL"), &bytes).unwrap();
    let (table, dll) = (s("ids.json"), s("Game-Core.DLL"));
    let load = || fablex_addrlib::IdTable::load(table.as_ref()).unwrap();

    // An ID of the EXE is in the table before.
    std::fs::write(&table, fablex_addrlib::testing::sample_table_json()).unwrap();
    let before = load();

    let rva = format!("{:#x}", game.expected[0].1);
    let find = ["addrlib", "find", "--exe", &dll, "--rva", &rva];
    let emit = ["--emit-id", "core.damage", "--into", &table];
    assert_eq!(run(&[find.as_slice(), &emit].concat()), ExitCode::SUCCESS);
    let module = load().ids["core.damage"].module.clone();
    assert_eq!(module.as_deref(), Some("game-core.dll"));

    let on_dll = ["--table", &table, "--exe", &dll];
    let regen = ["addrlib", "regen", "--steam-build-id", "7", "--write"];
    assert_eq!(
        run(&[regen.as_slice(), &on_dll].concat()),
        ExitCode::SUCCESS
    );
    let after = load();
    let build = &after.module_builds["game-core.dll"][&sha256_hex(&bytes)];
    assert_eq!(build.offsets.len(), 1);
    assert_eq!(build.offsets["core.damage"].0, game.expected[0].1);
    assert_eq!(after.builds, before.builds);
    for (id, entry) in &before.ids {
        assert_eq!(&after.ids[id], entry);
    }

    // A DLL the table knows nothing about is an error, not an empty success.
    std::fs::write(s("other.dll"), &bytes).unwrap();
    let args = ["fablex", "addrlib", "scan", "--table", &table, "--exe"];
    let cli = Cli::parse_from(args.into_iter().chain([s("other.dll").as_str()]));
    let Commands::Addrlib(other) = cli.command else {
        unreachable!()
    };
    let why = execute(&other).unwrap_err();
    assert!(why.contains("no IDs in other.dll"), "{why}");

    let scan = ["addrlib", "scan"];
    assert_eq!(run(&[scan.as_slice(), &on_dll].concat()), ExitCode::SUCCESS);
    let patch = ["addrlib", "patch", "--steam-build-id", "7", "--write"];
    assert_eq!(
        run(&[patch.as_slice(), &on_dll].concat()),
        ExitCode::SUCCESS
    );
    assert_eq!(load().ids, after.ids);
    assert_eq!(
        run(&["addrlib", "validate", &table, "--exe", &dll]),
        ExitCode::SUCCESS
    );
}
