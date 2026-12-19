//! CLI integration tests for Track 2 UX features:
//! - `#285`: `FX-W118` warning for unknown keys in `config.ui.<lang>.toml`
//! - `#286`: `fablex install`, `fablex mods` (`list --json`, `on`, `off`, `remove`), and `doctor`
//!   mod-state / layout-fix / omitted-load-order reporting
//! - `#291`: `fablex doctor` printing startup step timings from `fablex.jsonl`

use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use clap::Parser;
use fablex_cli::commands::check::run_check_pipeline;
use fablex_cli::commands::doctor::{run_doctor, DoctorOptions, Status};
use fablex_cli::{run, Cli, ModManager};
use fablex_scene::ErrorCode;
use tempfile::TempDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
    let file = File::create(path).unwrap();
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for &(name, data) in entries {
        zip.start_file(name, opts).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
}

#[test]
fn check_warns_fx_w118_on_unknown_translation_key_and_succeeds() {
    let tmp = TempDir::new().unwrap();
    let mods = tmp.path().join("FableExtMods");
    let mod_dir = mods.join("i18n_mod");
    fs::create_dir_all(&mod_dir).unwrap();
    fs::write(
        mod_dir.join("manifest.json"),
        r#"{
  "schema_version": 1,
  "mod_id": "i18n_mod",
  "name": "I18n Mod",
  "version": "1.0.0"
}"#,
    )
    .unwrap();
    fs::write(mod_dir.join("config.defaults.toml"), "speed = 1.0\n").unwrap();
    fs::write(
        mod_dir.join("config.ui.toml"),
        r#"schema_version = 1
title = "Movement"

[[pages]]
id = "main"
label = "Main"

[[pages.sections]]
id = "general"
label = "General"

[[pages.sections.settings]]
key = "speed"
type = "float"
label = "Walk Speed"
min = 0.5
max = 3.0
"#,
    )
    .unwrap();
    fs::write(
        mod_dir.join("config.ui.de.toml"),
        r#"[settings.speed]
label = "Laufgeschwindigkeit"

[settings.ghost_setting]
label = "Existiert nicht"
"#,
    )
    .unwrap();

    let report = run_check_pipeline(&mods, None, None, false).expect("check pipeline");
    assert!(
        report.ok,
        "unknown translation key is a warning, not an error: {report:?}"
    );
    let w118: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.code == ErrorCode::FxW118)
        .collect();
    assert_eq!(
        w118.len(),
        1,
        "expected 1 FX-W118 diagnostic, got: {w118:?}"
    );
    assert!(w118[0].what.contains("ghost_setting") || w118[0].why.contains("ghost_setting"));
}

#[test]
fn install_mods_cli_and_doctor_report_states_omissions_and_startup_timings() {
    let tmp = TempDir::new().unwrap();
    let game_dir = tmp.path().join("Fable");
    let mods_dir = game_dir.join("FableExtMods");
    fs::create_dir_all(mods_dir.join("_runtime/logs")).unwrap();
    fs::write(game_dir.join("Fable.exe"), b"MZ").unwrap();

    let mf_a =
        r#"{ "schema_version": 1, "mod_id": "cli_alpha", "name": "Alpha", "version": "1.0.0" }"#;
    let mf_b =
        r#"{ "schema_version": 1, "mod_id": "cli_beta", "name": "Beta", "version": "1.0.0" }"#;
    let zip_a = tmp.path().join("alpha.zip");
    let zip_b = tmp.path().join("beta.zip");
    write_zip(&zip_a, &[("cli_alpha/manifest.json", mf_a.as_bytes())]);
    write_zip(&zip_b, &[("cli_beta/manifest.json", mf_b.as_bytes())]);

    // 1. Install both zips via `fablex install --yes`
    let cli = Cli::parse_from([
        "fablex",
        "install",
        "--game-dir",
        game_dir.to_str().unwrap(),
        "--yes",
        zip_a.to_str().unwrap(),
        zip_b.to_str().unwrap(),
    ]);
    assert_eq!(run(cli), std::process::ExitCode::SUCCESS);
    assert!(mods_dir.join("cli_alpha/manifest.json").is_file());
    assert!(mods_dir.join("cli_beta/manifest.json").is_file());

    // 2. Switch cli_alpha off via `fablex mods off`
    let cli_off = Cli::parse_from([
        "fablex",
        "mods",
        "--game-dir",
        game_dir.to_str().unwrap(),
        "off",
        "cli_alpha",
    ]);
    assert_eq!(run(cli_off), std::process::ExitCode::SUCCESS);

    // 3. Add a load order file that lists ONLY cli_alpha (omitting cli_beta!) + startup timing log
    fs::write(
        mods_dir.join("fablex_load_order.json"),
        r#"{
  "schema_version": 1,
  "generated_by": "cli",
  "generated_at": "2026-01-01T00:00:00Z",
  "mods": [
    { "mod_id": "cli_alpha", "enabled": true, "priority": 0 }
  ]
}"#,
    )
    .unwrap();
    fs::write(
        mods_dir.join("_runtime/logs/fablex.jsonl"),
        concat!(
            "{\"component\":\"fablex-timing\",\"step\":\"stage0.total\",\"elapsed_ms\":12.5,\"level\":\"info\",\"message\":\"ok\"}\n",
            "{\"component\":\"fablex-timing\",\"step\":\"boot.to_first_frame\",\"elapsed_ms\":42.0,\"level\":\"info\",\"message\":\"ok\"}\n"
        ),
    )
    .unwrap();

    // 4. Verify doctor reports mod_states (off by player + omitted by load order) AND startup_timings
    let doc = run_doctor(&DoctorOptions {
        game_dir: Some(game_dir.clone()),
        mods_dir: None,
        exe: None,
        mod_manager: Some(ModManager::Auto),
        no_hash: true,
        reset_asset_strikes: false,
    });
    let mod_states = doc
        .checks
        .iter()
        .find(|c| c.id == "mod_states")
        .expect("mod_states check");
    assert_eq!(
        mod_states.status,
        Status::Warn,
        "omitted mod must warn: {mod_states:?}"
    );
    let joined = mod_states.details.join("\n");
    assert!(joined.contains("cli_alpha") && joined.contains("off by the player"));
    assert!(joined.contains("cli_beta") && joined.contains("omitted by fablex_load_order.json"));

    let timings = doc
        .checks
        .iter()
        .find(|c| c.id == "startup_timings")
        .expect("startup_timings check");
    assert!(timings.details.iter().any(|d| d.contains("stage0.total")));

    // 5. Remove load order, switch cli_alpha back on, and remove cli_beta via `fablex mods remove --yes`
    fs::remove_file(mods_dir.join("fablex_load_order.json")).unwrap();
    let cli_on = Cli::parse_from([
        "fablex",
        "mods",
        "--game-dir",
        game_dir.to_str().unwrap(),
        "on",
        "cli_alpha",
    ]);
    assert_eq!(run(cli_on), std::process::ExitCode::SUCCESS);

    let cli_rm = Cli::parse_from([
        "fablex",
        "mods",
        "--game-dir",
        game_dir.to_str().unwrap(),
        "remove",
        "--yes",
        "cli_beta",
    ]);
    assert_eq!(run(cli_rm), std::process::ExitCode::SUCCESS);
    assert!(!mods_dir.join("cli_beta").exists());
}
