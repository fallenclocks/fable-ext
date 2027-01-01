//! `fablex doctor` and `fablex explain`: fake installs on disk, one per common player mistake.

#![forbid(unsafe_code)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use fablex_cli::commands::doctor::{
    inspect_install, run_doctor, BuildSupport, DoctorOptions, DoctorReport, ExeEvidence, Platform,
    Status,
};
use fablex_cli::{codes, ModManager};
use sha2::{Digest, Sha256};

/// Just enough of a Windows program for the doctor: a DOS header that leads to a PE header.
const fn program(tag: &[u8]) -> [u8; 128] {
    let mut out = [0u8; 128];
    out[0] = b'M';
    out[1] = b'Z';
    out[60] = 64;
    out[64] = b'P';
    out[65] = b'E';
    let mut i = 0;
    while i < tag.len() {
        out[68 + i] = tag[i];
        i += 1;
    }
    out
}

const GAME_EXE: &[u8] = &program(b"not really a game, just bytes for hashing");
const PATCHED_EXE: &[u8] = &program(b"a patched game");

fn write(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn manifest(mod_id: &str) -> String {
    let base = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/lua-npc-inspector/manifest.json"),
    )
    .unwrap();
    let mut v: serde_json::Value = serde_json::from_str(&base).unwrap();
    v["mod_id"] = serde_json::json!(mod_id);
    serde_json::to_string_pretty(&v).unwrap()
}

/// A healthy install: game, our proxy, core files, ID table listing this exact build, one mod
/// and a log from a full start.
fn healthy_install(root: &Path) -> PathBuf {
    let game = root.join("Fable");
    let mods = game.join("FableExtMods");
    write(&game.join("Fable.exe"), GAME_EXE);
    write(
        &game.join("version.dll"),
        b"MZ ... fablex_core.dll ... FABLEX_PROXY_BOOT",
    );
    write(&mods.join("_bin/fablex_core.dll"), b"MZ core");
    write(&mods.join("_bin/fablex-crashwatch.exe"), b"MZ watch");
    write(
        &mods.join("_config/fablex.toml"),
        b"[ui]\noverlay_enabled = false\n",
    );
    write(&mods.join("licenses/LICENSE-MIT"), b"MIT");

    let mut table = fablex_addrlib::IdTable::new("fable");
    table.builds.insert(
        sha(GAME_EXE),
        fablex_addrlib::BuildEntry {
            exe_version: "1.0.0.0".to_owned(),
            steam_build_id: Some(1),
            offsets: Default::default(),
            held: std::collections::BTreeSet::new(),
        },
    );
    // The runtime zip ships the table as fablex-ids.bundled.json.
    write(
        &mods.join("_bin/fablex-ids.bundled.json"),
        table.to_json().unwrap().as_bytes(),
    );

    write(
        &mods.join("hello_mod/manifest.json"),
        manifest("hello_mod").as_bytes(),
    );
    write(
        &mods.join("hello_mod/scripts/init.lua"),
        b"fablex.log.info('hi')\n",
    );
    write(
        &mods.join("_runtime/logs/fablex.jsonl"),
        concat!(
            "{\"code\":\"FX-I001\",\"level\":\"info\",\"message\":\"Stage 0 boot\"}\n",
            "{\"code\":\"FX-I003\",\"level\":\"info\",\"message\":\"Stage 1\"}\n",
            "{\"code\":\"FX-I004\",\"level\":\"info\",\"message\":\"World ready\"}\n",
        )
        .as_bytes(),
    );
    game
}

fn doctor(game: &Path) -> DoctorReport {
    doctor_with(game, None)
}

fn doctor_with(game: &Path, manager: Option<ModManager>) -> DoctorReport {
    run_doctor(&DoctorOptions {
        game_dir: Some(game.to_path_buf()),
        mod_manager: manager,
        ..DoctorOptions::default()
    })
}

fn check<'a>(r: &'a DoctorReport, id: &str) -> &'a fablex_cli::commands::doctor::DoctorCheck {
    r.checks
        .iter()
        .find(|c| c.id == id)
        .unwrap_or_else(|| panic!("no check '{id}' in {:#?}", r.checks))
}

fn text(c: &fablex_cli::commands::doctor::DoctorCheck) -> String {
    format!(
        "{}\n{}\n{}",
        c.title,
        c.details.join("\n"),
        c.fix.join("\n")
    )
}

#[test]
fn healthy_install_passes() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let r = doctor(&game);
    let bad: Vec<_> = r
        .checks
        .iter()
        .filter(|c| matches!(c.status, Status::Fail | Status::Warn))
        .collect();
    assert!(r.ok && bad.is_empty(), "unexpected problems: {bad:#?}");
    assert_eq!(check(&r, "proxy").status, Status::Ok);
    assert_eq!(check(&r, "id_table").status, Status::Ok);
    assert!(check(&r, "id_table").title.contains("1.0.0.0"));
    assert_eq!(check(&r, "mods").status, Status::Ok);
    assert_eq!(check(&r, "logs").status, Status::Ok);
    assert!(r.game_exe.as_deref().unwrap().ends_with("Fable.exe"));
}

/// The three claims about the install, apart from the pass/fail counts.
fn install(r: &DoctorReport) -> (ExeEvidence, Platform, BuildSupport) {
    (r.install.exe, r.install.platform, r.install.build)
}

#[test]
fn a_listed_build_is_the_only_verified_game() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(&tmp.path().join("steamapps/common"));
    let r = doctor(&game);
    assert_eq!(
        install(&r),
        (ExeEvidence::Verified, Platform::Steam, BuildSupport::Listed)
    );
    assert!(check(&r, "game_dir").title.starts_with("Found the game"));
    assert_eq!(check(&r, "store_build").status, Status::Ok);

    write(&game.join("Fable.exe"), PATCHED_EXE);
    let r = doctor(&game);
    assert_eq!(
        install(&r),
        (ExeEvidence::Likely, Platform::Steam, BuildSupport::Unlisted)
    );
    assert_eq!(check(&r, "game_dir").status, Status::Ok);
    assert!(!check(&r, "game_dir").title.contains("Found the game"));
}

#[test]
fn a_text_file_named_exe_is_not_a_game_or_a_steam_install() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    fs::remove_file(game.join("Fable.exe")).unwrap();
    for bytes in [&b"just some notes"[..], b"", b"MZ", &[0x4d; 64]] {
        write(&game.join("Utility.exe"), bytes);
        let r = doctor(&game);
        assert_eq!(
            install(&r),
            (
                ExeEvidence::NotAProgram,
                Platform::Unknown,
                BuildSupport::NotChecked
            )
        );
        assert_eq!(check(&r, "game_dir").status, Status::Fail);
        assert_eq!(check(&r, "store_build").status, Status::Info);
        assert_eq!(check(&r, "id_table").status, Status::Info);
        assert!(!r.ok);
    }
    // A working program next to it wins, whatever its size.
    write(&game.join("Utility.exe"), &[b' '; 4096]);
    write(&game.join("Fable.exe"), GAME_EXE);
    assert_eq!(doctor(&game).install.exe, ExeEvidence::Verified);
}

#[test]
fn several_unnamed_programs_ask_which_one_is_the_game() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    fs::remove_file(game.join("Fable.exe")).unwrap();
    write(&game.join("One.exe"), PATCHED_EXE);
    write(&game.join("Two.exe"), &[PATCHED_EXE, b"larger"].concat());
    let r = doctor(&game);
    assert_eq!(r.install.exe, ExeEvidence::Unconfirmed);
    assert_eq!(r.install.other_candidates, vec!["One.exe".to_owned()]);
    let c = check(&r, "game_dir");
    assert_eq!(c.status, Status::Warn);
    assert!(text(c).contains("Two.exe") && text(c).contains("One.exe"));
    assert!(text(c).contains("--exe"));

    let named = run_doctor(&DoctorOptions {
        game_dir: Some(game.clone()),
        exe: Some("One.exe".to_owned()),
        ..DoctorOptions::default()
    });
    assert_eq!(named.install.exe, ExeEvidence::Likely);

    // The table settles it when it knows the file.
    write(&game.join("Two.exe"), b"notes");
    write(&game.join("One.exe"), GAME_EXE);
    let r = doctor(&game);
    assert_eq!(r.install.exe, ExeEvidence::Verified);
    assert!(r.install.other_candidates.is_empty());
}

#[test]
fn a_missing_game_is_reported_as_missing() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    fs::remove_file(game.join("Fable.exe")).unwrap();
    let r = doctor(&game);
    assert_eq!(
        install(&r),
        (
            ExeEvidence::Missing,
            Platform::Unknown,
            BuildSupport::NotChecked
        )
    );
    assert_eq!(check(&r, "game_dir").status, Status::Fail);
}

#[test]
fn game_dir_may_be_given_as_the_mods_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let r = doctor(&game.join("FableExtMods"));
    assert_eq!(r.game_dir.as_deref(), Some(game.to_str().unwrap()));
}

#[test]
fn proxy_in_the_wrong_folder_says_where_to_move_it() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    fs::rename(
        game.join("version.dll"),
        game.join("FableExtMods/version.dll"),
    )
    .unwrap();
    let r = doctor(&game);
    let c = check(&r, "proxy");
    assert_eq!(c.status, Status::Fail);
    assert!(text(c).contains("FableExtMods"), "{c:#?}");
    assert!(!r.ok);
}

#[test]
fn zip_extracted_into_a_subfolder_is_spotted() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let sub = game.join("fable-ext-v0.1.0-win64-runtime");
    fs::create_dir_all(sub.join("FableExtMods")).unwrap();
    fs::rename(game.join("version.dll"), sub.join("version.dll")).unwrap();
    let c = doctor(&game)
        .checks
        .into_iter()
        .find(|c| c.id == "proxy")
        .unwrap();
    assert_eq!(c.status, Status::Fail);
    assert!(text(&c).contains("its own subfolder"), "{c:#?}");
}

#[test]
fn another_mods_version_dll_gets_chain_advice() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    write(&game.join("version.dll"), b"MZ some other loader");
    let r = doctor(&game);
    let c = check(&r, "proxy");
    assert_eq!(c.status, Status::Fail);
    assert!(text(c).contains("version_chain.dll"), "{c:#?}");
}

#[test]
fn two_fablex_proxies_fail() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    write(&game.join("winhttp.dll"), b"MZ FABLEX_PROXY_BOOT");
    assert_eq!(check(&doctor(&game), "proxy").status, Status::Fail);
}

#[test]
fn missing_core_dll_fails() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    fs::remove_file(game.join("FableExtMods/_bin/fablex_core.dll")).unwrap();
    let r = doctor(&game);
    assert_eq!(check(&r, "core_files").status, Status::Fail);
    assert!(text(check(&r, "core_files")).contains("antivirus"));
}

#[test]
fn missing_optional_crashwatch_is_ok_with_inprocess_note() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    fs::remove_file(game.join("FableExtMods/_bin/fablex-crashwatch.exe")).unwrap();
    let r = doctor(&game);
    let c = check(&r, "core_files");
    assert_eq!(c.status, Status::Ok);
    assert!(text(c).contains("built-in in-process crash reporting"));
}

#[test]
fn empty_crashwatch_warns() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    write(&game.join("FableExtMods/_bin/fablex-crashwatch.exe"), b"");
    let r = doctor(&game);
    let c = check(&r, "core_files");
    assert_eq!(c.status, Status::Warn);
    assert!(text(c).contains("0 bytes"));
}

#[test]
fn mismatched_release_hash_warns() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let good = sha(b"MZ core");
    let sums = format!(
        "{good}  FableExtMods/_bin/fablex_core.dll\n{}  version.dll\n",
        "0".repeat(64)
    );
    write(&game.join("FableExtMods/SHA256SUMS.txt"), sums.as_bytes());
    let r = doctor(&game);
    let c = check(&r, "release_hashes");
    assert_eq!(c.status, Status::Warn);
    assert!(text(c).contains("version.dll") && !text(c).contains("fablex_core.dll"));
}

#[test]
fn diagnostics_release_hashes_are_verified() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let good_core = sha(b"MZ core");
    let good_proxy = sha(b"MZ ... fablex_core.dll ... FABLEX_PROXY_BOOT");
    let runtime_sums =
        format!("{good_core}  FableExtMods/_bin/fablex_core.dll\n{good_proxy}  version.dll\n");
    write(
        &game.join("FableExtMods/SHA256SUMS.txt"),
        runtime_sums.as_bytes(),
    );
    let diag_sums = format!(
        "{}  FableExtMods/_bin/fablex-crashwatch.exe\n",
        "0".repeat(64)
    );
    write(
        &game.join("FableExtMods/SHA256SUMS-diagnostics.txt"),
        diag_sums.as_bytes(),
    );
    let r = doctor(&game);
    let c = check(&r, "release_hashes");
    assert_eq!(c.status, Status::Warn);
    assert!(text(c).contains("fablex-crashwatch.exe"));
}

#[test]
fn kill_switch_file_fails_with_code() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    write(&game.join("FableExtMods/_config/DISABLE_FABLEX"), b"");
    let c = check(&doctor(&game), "config").clone();
    assert_eq!(c.status, Status::Fail);
    assert_eq!(c.codes, vec!["FX-E501".to_owned()]);
}

#[test]
fn config_kill_switch_is_reported_like_the_runtime_reads_it() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let config = game.join("FableExtMods/_config/fablex.toml");
    for text in [
        "[safety]\nkill_switch = true\nallow_store_build = \"yes\"\n",
        "[ui]\noverlay_enabled = tru\n[safety]\nkill_switch = true\n",
    ] {
        write(&config, text.as_bytes());
        let c = check(&doctor(&game), "config").clone();
        assert_eq!(c.status, Status::Fail, "{text}");
        assert!(c.codes.contains(&"FX-E501".to_owned()), "{text}");
    }
    write(&config, b"[safety]\nkill_switch = \"true\"\n");
    let c = check(&doctor(&game), "config").clone();
    assert_eq!(c.status, Status::Warn);
    assert!(c.codes.is_empty());
    assert!(text(&c).contains("does not switch FableExt off"));
}

#[test]
fn a_misspelled_setting_warns_with_the_right_name() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let config = game.join("FableExtMods/_config/fablex.toml");
    write(&config, b"[ui]\noverlay_enable = false\n");
    let r = doctor(&game);
    let c = check(&r, "config");
    assert_eq!(c.status, Status::Warn);
    assert!(text(c).contains("line 2") && text(c).contains("[ui] overlay_enabled"));

    // A name that looks like no known setting may come from a newer FableExt: shown, no warning.
    write(&config, b"[ui]\nsparkle = 1\n");
    let r = doctor(&game);
    let c = check(&r, "config");
    assert_eq!(c.status, Status::Ok);
    assert!(text(c).contains("[ui] sparkle"));
}

#[test]
fn allowed_exes_that_skips_the_game_fails() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    write(&game.join("Other.exe"), &program(b"other"));
    write(
        &game.join("FableExtMods/_config/fablex.toml"),
        b"[boot]\nallowed_exes = [\"Fable2.exe\"]\n",
    );
    let r = run_doctor(&DoctorOptions {
        game_dir: Some(game.clone()),
        exe: Some("Fable.exe".to_owned()),
        ..DoctorOptions::default()
    });
    assert!(check(&r, "config").codes.contains(&"FX-W001".to_owned()));
}

#[test]
fn unknown_game_build_warns() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    write(&game.join("Fable.exe"), PATCHED_EXE);
    let c = check(&doctor(&game), "id_table").clone();
    assert_eq!(c.status, Status::Warn);
    assert!(c.codes.contains(&"FX-E304".to_owned()));
}

fn write_table(path: &Path, version: u32, knows_game: bool) {
    let mut table = fablex_addrlib::IdTable::new("fable");
    table.table_version = version;
    if knows_game {
        table.builds.insert(
            sha(GAME_EXE),
            fablex_addrlib::BuildEntry {
                exe_version: "1.0.0.0".to_owned(),
                steam_build_id: Some(1),
                offsets: Default::default(),
                held: std::collections::BTreeSet::new(),
            },
        );
    }
    write(path, table.to_json().unwrap().as_bytes());
}

#[test]
fn newer_separate_table_overrides_the_bundled_one() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let bin = game.join("FableExtMods/_bin");
    // The bundled table does not know this build yet; the separate download does.
    write_table(&bin.join("fablex-ids.bundled.json"), 1, false);
    write_table(&bin.join("fablex-ids.json"), 2, true);
    let c = check(&doctor(&game), "id_table").clone();
    assert_eq!(c.status, Status::Ok, "{}", text(&c));
    assert!(text(&c).contains("fablex-ids.json (table revision 2, separately installed)"));
}

#[test]
fn separate_table_from_a_newer_fablex_is_used_and_its_skipped_parts_are_named() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let bin = game.join("FableExtMods/_bin");
    write_table(&bin.join("fablex-ids.bundled.json"), 1, false);
    let path = bin.join("fablex-ids.json");
    write_table(&path, 2, true);
    // A key a later FableExt might add: this build ignores it and says so.
    let mut json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    json["from_the_future"] = serde_json::json!(true);
    write(&path, json.to_string().as_bytes());
    let c = check(&doctor(&game), "id_table").clone();
    assert_eq!(c.status, Status::Ok, "{}", text(&c));
    assert!(
        text(&c).contains("table revision 2, separately installed"),
        "{}",
        text(&c)
    );
    assert!(
        text(&c).contains("ignored keys from a newer table format: from_the_future"),
        "{}",
        text(&c)
    );
}

#[test]
fn bundled_table_alone_is_enough() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let c = check(&doctor(&game), "id_table").clone();
    assert_eq!(c.status, Status::Ok);
    assert!(text(&c).contains("bundled with FableExt"), "{}", text(&c));
}

#[test]
fn stale_separate_table_is_ignored_and_named() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let bin = game.join("FableExtMods/_bin");
    write_table(&bin.join("fablex-ids.bundled.json"), 5, true);
    write_table(&bin.join("fablex-ids.json"), 3, false);
    let c = check(&doctor(&game), "id_table").clone();
    assert_eq!(c.status, Status::Ok, "{}", text(&c));
    assert!(text(&c).contains("revision 3) is ignored"), "{}", text(&c));
}

#[test]
fn unknown_build_points_at_the_separate_table() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    write(&game.join("Fable.exe"), PATCHED_EXE);
    let c = check(&doctor(&game), "id_table").clone();
    assert_eq!(c.status, Status::Warn);
    assert!(text(&c).contains("newest ID table"), "{}", text(&c));
}

#[test]
fn damaged_separate_table_warns_but_bundled_still_used() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    write(&game.join("FableExtMods/_bin/fablex-ids.json"), b"{ broken");
    let c = check(&doctor(&game), "id_table").clone();
    assert_eq!(c.status, Status::Warn, "{}", text(&c));
    assert!(text(&c).contains("damaged and was skipped"));
    assert!(text(&c).contains("bundled with FableExt"));
}

#[test]
fn missing_table_warns() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    std::fs::remove_file(game.join("FableExtMods/_bin/fablex-ids.bundled.json")).unwrap();
    let c = check(&doctor(&game), "id_table").clone();
    assert_eq!(c.status, Status::Warn);
    assert!(c.codes.contains(&"FX-E304".to_owned()));
}

#[test]
fn store_install_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    write(&game.join("MicrosoftGame.Config"), b"<Game/>");
    assert_eq!(check(&doctor(&game), "store_build").status, Status::Fail);
}

#[test]
fn nested_mod_folder_is_explained_and_licenses_is_not_a_mod() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let mods = game.join("FableExtMods");
    write(
        &mods.join("Cool Mod-123-1-0/cool_mod/manifest.json"),
        manifest("cool_mod").as_bytes(),
    );
    let r = doctor(&game);
    let c = check(&r, "mod_layout");
    assert_eq!(c.status, Status::Fail);
    assert!(text(c).contains("FableExtMods/cool_mod/"), "{c:#?}");
    let all = r.checks.iter().map(text).collect::<String>();
    assert!(
        !all.contains("'licenses'"),
        "licenses/ was treated as a mod: {all}"
    );
}

#[test]
fn mod_in_game_root_is_spotted() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    write(
        &game.join("stray_mod/manifest.json"),
        manifest("stray_mod").as_bytes(),
    );
    let c = check(&doctor(&game), "mod_layout").clone();
    assert_eq!(c.status, Status::Fail);
    assert!(text(&c).contains("stray_mod"));
}

#[test]
fn missing_dependency_is_reported_with_plain_text() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let mods = game.join("FableExtMods");
    let mut v: serde_json::Value = serde_json::from_str(&manifest("needs_stuff")).unwrap();
    v["dependencies"] = serde_json::json!({ "not_installed": ">=1.0.0" });
    write(
        &mods.join("needs_stuff/manifest.json"),
        serde_json::to_string(&v).unwrap().as_bytes(),
    );
    let r = doctor(&game);
    let c = check(&r, "mods");
    assert_eq!(c.status, Status::Fail, "{c:#?}");
    assert!(c.codes.contains(&"FX-E102".to_owned()));
    assert!(text(c).contains("Install 'not_installed'"), "{c:#?}");
}

#[test]
fn no_log_after_install_explains_why_fablex_may_not_load() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    fs::remove_file(game.join("FableExtMods/_runtime/logs/fablex.jsonl")).unwrap();
    let c = check(&doctor(&game), "logs").clone();
    assert_eq!(c.status, Status::Warn);
    assert!(text(&c).contains("WINEDLLOVERRIDES"));
}

#[test]
fn safety_gate_in_log_fails() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let log = game.join("FableExtMods/_runtime/logs/fablex.jsonl");
    let mut f = fs::OpenOptions::new().append(true).open(&log).unwrap();
    writeln!(f, "not json").unwrap();
    writeln!(f, "{{\"code\":\"FX-I001\",\"level\":\"info\"}}").unwrap();
    writeln!(
        f,
        "{{\"code\":\"FX-E503\",\"level\":\"error\",\"message\":\"EasyAntiCheat loaded\"}}"
    )
    .unwrap();
    let c = check(&doctor(&game), "logs").clone();
    assert_eq!(c.status, Status::Fail);
    assert!(c.title.contains("stayed off"), "{c:#?}");
    assert_eq!(c.codes, vec!["FX-E503".to_owned()]);
}

#[test]
fn crash_report_names_the_mod() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let zip_path = game.join("FableExtMods/_runtime/crash_reports/crash_report_1.zip");
    fs::create_dir_all(zip_path.parent().unwrap()).unwrap();
    let mut zw = zip::ZipWriter::new(fs::File::create(&zip_path).unwrap());
    zw.start_file("attribution.json", zip::write::SimpleFileOptions::default())
        .unwrap();
    zw.write_all(br#"{"error_code":"FX-E405","mod_id":"bad_dll_mod"}"#)
        .unwrap();
    zw.finish().unwrap();
    let c = check(&doctor(&game), "crash_reports").clone();
    assert_eq!(c.status, Status::Warn);
    assert!(text(&c).contains("bad_dll_mod"));
    assert!(c.codes.contains(&"FX-E405".to_owned()));
}

/// A report from Sledgehammer's crashwatch (`[core] runtime = "sledgehammer"`) names the
/// mod in `owner`; an unattributed one says `unknown`, which blames nobody.
#[test]
fn sledgehammer_crash_report_names_the_owner() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let dir = game.join("FableExtMods/_runtime/crash_reports");
    fs::create_dir_all(&dir).unwrap();
    for (name, json) in [
        (
            "crash_report_1.zip",
            &br#"{"status":"guarded_fault","code":"FX-E405","owner":"bad_dll_mod","site":"on_tick"}"#[..],
        ),
        (
            "crash_report_2.zip",
            &br#"{"status":"unhandled_fault","code":"FX-E405","owner":"unknown","site":"unhandled"}"#[..],
        ),
    ] {
        let mut zw = zip::ZipWriter::new(fs::File::create(dir.join(name)).unwrap());
        zw.start_file("attribution.json", zip::write::SimpleFileOptions::default())
            .unwrap();
        zw.write_all(json).unwrap();
        zw.finish().unwrap();
    }
    let c = check(&doctor(&game), "crash_reports").clone();
    assert_eq!(c.status, Status::Warn);
    let all = text(&c);
    assert!(all.contains("bad_dll_mod"), "{c:#?}");
    assert!(all.contains("no mod named"), "{c:#?}");
    assert!(!all.contains("named: unknown"), "{c:#?}");
    assert!(c.codes.contains(&"FX-E405".to_owned()));
}

#[test]
fn vortex_missing_files_warn() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    write(
        &game.join("FableExtMods/vortex.deployment.json"),
        br#"{"version":1,"deploymentMethod":"hardlink","files":[{"relPath":"hello_mod/manifest.json","source":"a"},{"relPath":"gone_mod/manifest.json","source":"b"}]}"#,
    );
    let c = check(&doctor_with(&game, Some(ModManager::Vortex)), "mod_manager").clone();
    assert_eq!(c.status, Status::Warn);
    assert!(text(&c).contains("Deploy"), "{c:#?}");
}

#[test]
fn mo2_mods_missing_outside_mo2_say_launch_from_mo2() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    write(
        &game.join("FableExtMods/fablex_load_order.json"),
        br#"{"schema_version":1,"generated_by":"mo2","generated_at":"2026-12-10T00:00:00Z","mods":[{"mod_id":"virtual_mod","enabled":true,"priority":0}]}"#,
    );
    let c = check(&doctor(&game), "mod_manager").clone();
    assert_eq!(c.status, Status::Warn);
    assert!(text(&c).contains("MO2's Run button"), "{c:#?}");

    // Called from the MO2 plugin, the files are expected to be virtual.
    let r = doctor_with(&game, Some(ModManager::Mo2));
    assert_ne!(check(&r, "mod_manager").status, Status::Warn);
    assert_eq!(check(&r, "mods").status, Status::Info);
}

#[test]
fn cli_json_and_exit_codes() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let exe = env!("CARGO_BIN_EXE_fablex");
    let out = Command::new(exe)
        .args(["doctor", "--json", "--game-dir"])
        .arg(&game)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let r: DoctorReport = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r.schema_version, 1);

    fs::remove_file(game.join("version.dll")).unwrap();
    let out = Command::new(exe)
        .args(["doctor", "--game-dir"])
        .arg(&game)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("[FAIL]") && stdout.contains("Fix:"),
        "{stdout}"
    );

    let out = Command::new(exe)
        .args(["explain", "fx-e304"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("What you can do"));
    let out = Command::new(exe)
        .args(["explain", "FX-E000"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn native_mods_are_listed() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let r = doctor(&game);
    assert_eq!(check(&r, "native_mods").status, Status::Ok);

    let mods = game.join("FableExtMods");
    write(
        &mods.join("speed_hack/manifest.json"),
        manifest("speed_hack").as_bytes(),
    );
    write(&mods.join("speed_hack/plugins/speed_hack.dll"), b"MZ");
    // FableExt's own folders are not mods.
    write(&mods.join("_bin/other.dll"), b"MZ");
    let r = doctor(&game);
    let c = check(&r, "native_mods");
    assert_eq!(c.status, Status::Info);
    let t = text(c);
    assert!(
        t.contains("native: speed_hack") && t.contains("plugins/speed_hack.dll"),
        "{t}"
    );
    assert!(!t.contains("other.dll"), "{t}");
    assert!(
        t.contains("sandboxed: hello_mod") && !t.contains("native: hello_mod"),
        "{t}"
    );
}

#[test]
fn doctor_lists_all_three_trust_levels_with_right_mods() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let mods = game.join("FableExtMods");
    let _ = fs::remove_dir_all(mods.join("hello_mod"));

    // 1. Data-only mod -> sandboxed
    write(
        &mods.join("data_only/manifest.json"),
        br#"{"schema_version":1,"mod_id":"data_only","name":"Data","version":"1.0.0","tiers":{"assets":true}}"#,
    );
    // 2. Sandboxed Lua mod -> sandboxed
    write(
        &mods.join("lua_safe/manifest.json"),
        br#"{"schema_version":1,"mod_id":"lua_safe","name":"Safe Lua","version":"1.0.0","tiers":{"scripts":["scripts/init.lua"]}}"#,
    );
    // 3. Lua mod with requires_ids -> game memory access
    write(
        &mods.join("lua_mem/manifest.json"),
        br#"{"schema_version":1,"mod_id":"lua_mem","name":"Mem Lua","version":"1.0.0","requires_ids":["player.apply_damage"],"tiers":{"scripts":["scripts/init.lua"]}}"#,
    );
    // 4. Native plugin mod -> native
    write(
        &mods.join("dll_mod/manifest.json"),
        br#"{"schema_version":1,"mod_id":"dll_mod","name":"Native","version":"1.0.0","abi_version":"0.3","tiers":{"plugins":["plugins/dll_mod.dll"]}}"#,
    );
    write(&mods.join("dll_mod/plugins/dll_mod.dll"), b"MZ");

    let r = doctor(&game);
    let c = check(&r, "native_mods");
    assert_eq!(c.status, Status::Info);
    let t = text(c);
    assert!(t.contains("native: dll_mod"), "{t}");
    assert!(
        t.contains("game memory access: lua_mem") && t.contains("player.apply_damage"),
        "{t}"
    );
    assert!(t.contains("sandboxed: data_only, lua_safe"), "{t}");
}

#[test]
fn read_only_cli_reports_missing_settings_without_creating_them_and_rejects_reset() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let cfg = game.join("FableExtMods/_config/fablex.toml");
    fs::remove_file(&cfg).unwrap();
    let invoke = |flags: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_fablex"))
            .args(["doctor", "--json", "--game-dir"])
            .arg(&game)
            .args(flags)
            .output()
            .unwrap()
    };

    let out = invoke(&["--read-only"]);
    let report: DoctorReport = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(check(&report, "config").status, Status::Info);
    assert!(!cfg.exists());

    let conflict = invoke(&["--read-only", "--reset-asset-strikes"]);
    assert_eq!(conflict.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("--reset-asset-strikes"));
    assert!(!cfg.exists());

    let out = invoke(&[]);
    let report: DoctorReport = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(check(&report, "config").status, Status::Ok);
    assert!(cfg.is_file());
}

#[test]
fn doctor_creates_missing_fablex_toml_once_and_keeps_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let cfg = game.join("FableExtMods/_config/fablex.toml");
    fs::remove_file(&cfg).unwrap();
    assert!(!cfg.exists());

    let r1 = doctor(&game);
    assert!(cfg.is_file(), "doctor should create missing fablex.toml");
    let c1 = check(&r1, "config");
    assert_eq!(c1.status, Status::Ok);
    let t1 = text(c1);
    assert!(
        t1.contains("Created _config/fablex.toml") && t1.contains("fablex.toml"),
        "{t1}"
    );

    fs::write(&cfg, "[ui]\noverlay_enabled = true\n").unwrap();
    let r2 = doctor(&game);
    assert_eq!(check(&r2, "config").status, Status::Ok);
    assert!(fs::read_to_string(&cfg)
        .unwrap()
        .contains("overlay_enabled = true"));
}

#[test]
fn cosave_older_than_its_save_is_reported() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let saves = tmp.path().join("Saves");
    // No co-saves yet: no check.
    let r = doctor(&game);
    assert!(r.checks.iter().all(|c| c.id != "cosave_sync"));

    let slot1 = saves.join("slot1.sav");
    let slot2 = saves.join("slot2.sav");
    write(&slot1, b"save-one-bytes");
    write(&slot2, b"save-two-bytes");

    let mut cs1 = fablex_sdk::CoSaveStore::new();
    cs1.set_save_hash(Some(fablex_sdk::hash_file_sha256(&slot1).unwrap()));
    let folder = fablex_sdk::CoSaveFolder::new(&game.join("FableExtMods"));
    folder.prepare(&slot1).unwrap();
    cs1.save_to_file(&folder.cosave_path(&slot1)).unwrap();

    let mut cs2 = fablex_sdk::CoSaveStore::new();
    cs2.set_save_hash(Some(fablex_sdk::hash_file_sha256(&slot2).unwrap()));
    cs2.save_to_file(&folder.cosave_path(&slot2)).unwrap();

    let r = doctor(&game);
    let ok_check = check(&r, "cosave_sync");
    assert_eq!(ok_check.status, Status::Ok);
    assert!(ok_check.title.contains("2 checked"), "{}", ok_check.title);

    // A save that the player copied over another one still has its co-save.
    fs::copy(&slot1, &slot2).unwrap();
    assert_eq!(check(&doctor(&game), "cosave_sync").status, Status::Ok);

    // slot2's save came from another PC with different bytes, breaking its SHA-256 binding.
    write(&slot2, b"save-two-bytes-from-other-pc");
    let r = doctor(&game);
    let c = check(&r, "cosave_sync");
    assert_eq!(c.status, Status::Warn);
    let t = text(c);
    assert!(t.contains("slot2.sav") && !t.contains("slot1.sav"), "{t}");
    assert!(t.contains("slot2.sav.fablex"), "{t}");
    assert!(t.contains("Steam Cloud"), "{t}");
}

fn docs_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/src/content/docs")
}

/// Every code in the technical catalog has plain-language help, and the other way round.
#[test]
fn explain_catalog_matches_error_code_docs() {
    let raw = fs::read_to_string(docs_dir().join("reference/error-codes.md")).unwrap();
    let mut documented = std::collections::BTreeSet::new();
    for line in raw.lines().filter(|l| l.starts_with("| `FX-")) {
        let code = line.trim_start_matches("| `").split('`').next().unwrap();
        documented.insert(code.to_owned());
    }
    let ours: std::collections::BTreeSet<String> =
        codes::CATALOG.iter().map(|h| h.code.to_owned()).collect();
    assert_eq!(
        documented, ours,
        "reference/error-codes.md and crates/fablex-cli/src/codes.rs list different codes"
    );
}

/// The troubleshooting page's code list is generated: `fablex explain --all --markdown`.
#[test]
fn troubleshooting_page_matches_catalog() {
    let raw = fs::read_to_string(docs_dir().join("getting-started/troubleshooting.md")).unwrap();
    let begin = "<!-- BEGIN GENERATED: fablex explain --all --markdown -->\n";
    let end = "<!-- END GENERATED -->";
    let start = raw.find(begin).expect("begin marker") + begin.len();
    let stop = raw.find(end).expect("end marker");
    assert_eq!(
        raw[start..stop].trim(),
        codes::catalog_markdown().trim(),
        "regenerate the block with: cargo run -p fablex-cli -- explain --all --markdown"
    );
}

/// The docs' "Read a log" page ships the catalog as JSON: `fablex explain --all --json`.
#[test]
fn log_reader_catalog_matches() {
    let path = docs_dir().join("../../data/fx-codes.json");
    let raw = fs::read_to_string(&path).unwrap();
    let want = serde_json::to_string_pretty(codes::CATALOG).unwrap();
    assert_eq!(
        raw.trim(),
        want.trim(),
        "regenerate docs/src/data/fx-codes.json with: cargo run -p fablex-cli -- explain --all --json > docs/src/data/fx-codes.json"
    );
}

/// The doctor tells FableExt's proxy from other mods' `version.dll` by two strings the proxy
/// carries. If the proxy stops using them, this fails before players get false alarms.
#[test]
fn proxy_still_carries_the_marker_strings() {
    let src = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../fablex-proxy/src/chain.rs"),
    )
    .unwrap();
    assert!(src.contains("pub const BOOT_PATH_ENV: &str = \"FABLEX_PROXY_BOOT\";"));
    assert!(src.contains(".join(\"fablex_core.dll\")"));

    // The proxy that ships gets both strings from Sledgehammer's FABLEX layout.
    let shipped = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../fablex-proxy-sledgehammer/src/lib.rs"),
    )
    .unwrap();
    assert!(shipped.contains("..ProxyConfig::FABLEX.with_variant(VARIANT)"));
    assert!(shipped.contains("CONFIG.boot_path_env, \"FABLEX_PROXY_BOOT\""));
    assert!(shipped.contains("CONFIG.core_dll, \"FableExtMods/_bin/fablex_core.dll\""));
}

fn write_asset_strikes(game: &Path) -> PathBuf {
    let strikes_path = game.join("FableExtMods/_runtime/asset_strikes.json");
    write(
        &strikes_path,
        br#"{
          "schema": "fablex.asset-strikes/1",
          "files": {
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa": {
              "mod_id": "bad_tex_mod",
              "vpath": "media/textures/hero.swatchbin",
              "digest": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
              "consecutive_crashes": 3,
              "disabled": true
            }
          }
        }"#,
    );

    strikes_path
}

#[test]
fn inspect_install_ignores_reset_and_leaves_missing_config_absent() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let config = game.join("FableExtMods/_config/fablex.toml");
    fs::remove_file(&config).unwrap();
    let strikes = write_asset_strikes(&game);
    let before = fs::read(&strikes).unwrap();

    let report = inspect_install(&DoctorOptions {
        game_dir: Some(game),
        reset_asset_strikes: true,
        ..Default::default()
    });
    assert_eq!(check(&report, "config").status, Status::Info);
    let warning = check(&report, "asset_strikes");
    assert_eq!(warning.status, Status::Warn);
    assert!(warning.codes.iter().any(|code| code == "FX-W431"));
    assert!(!config.exists());
    assert_eq!(fs::read(strikes).unwrap(), before);
}

#[test]
fn asset_strikes_report_and_reset_flag() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let strikes_path = write_asset_strikes(&game);
    let r = doctor(&game);
    let c = check(&r, "asset_strikes");
    assert_eq!(c.status, Status::Warn);
    assert!(c.codes.contains(&"FX-W431".to_owned()));
    assert!(text(c).contains("suspected"), "{c:#?}");
    assert!(text(c).contains("bad_tex_mod"), "{c:#?}");

    // `fablex doctor --reset-asset-strikes` clears the file so the next check has no warning.
    let exe = env!("CARGO_BIN_EXE_fablex");
    let out = Command::new(exe)
        .args(["doctor", "--reset-asset-strikes", "--game-dir"])
        .arg(&game)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !strikes_path.exists(),
        "asset_strikes.json should be removed by --reset-asset-strikes"
    );
    let r_after = doctor(&game);
    assert!(
        !r_after.checks.iter().any(|c| c.id == "asset_strikes"),
        "expected no asset_strikes warning after reset"
    );
}

#[test]
fn doctor_reports_proxy_load_error_126_in_plain_words() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let logs = game.join("FableExtMods/_runtime/logs");
    fs::create_dir_all(&logs).unwrap();
    fs::write(
        logs.join("proxy_boot.txt"),
        "ts_unix=1765980500 boot_path=iat load_err=126 bootstrap_found=0 bootstrap_rc=none core_path=C:\\Games\\Fable\\FableExtMods\\_bin\\fablex_core.dll\n",
    )
    .unwrap();

    let report = doctor(&game);
    assert!(!report.ok);
    assert!(report.proxy_boot.is_some());
    let boot = check(&report, "boot_status");
    assert_eq!(boot.status, Status::Fail);
    assert!(
        boot.title
            .to_ascii_lowercase()
            .contains("the proxy ran but the core did not start"),
        "{:?}",
        boot.title
    );
    let details = boot.details.join(" ");
    assert!(details.contains("126"), "{details}");
    assert!(details.contains("missing"), "{details}");
    assert!(details.contains("fablex_core.dll"), "{details}");
}

#[test]
fn a_crash_reporter_is_neither_the_game_nor_a_failed_start() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    // Bigger than the game's .exe, and with the game's name in it.
    let mut reporter = fs::read(game.join("Fable.exe")).unwrap();
    reporter.resize(reporter.len() + 4096, 0);
    fs::rename(game.join("Fable.exe"), game.join("FableGame.exe")).unwrap();
    fs::write(game.join("FableCrashReporter.exe"), reporter).unwrap();
    let logs = game.join("FableExtMods/_runtime/logs");
    fs::create_dir_all(&logs).unwrap();
    fs::write(
        logs.join("proxy_boot.txt"),
        "ts_unix=1765980500 boot_path=iat load_err=0 bootstrap_found=1 bootstrap_rc=-2 core_path=C:\\Games\\Fable\\FableExtMods\\_bin\\fablex_core.dll\n",
    )
    .unwrap();

    let report = doctor(&game);
    assert!(!report.checks.iter().any(|c| c.id == "boot_status"));
    let text = serde_json::to_string(&report).unwrap();
    assert!(text.contains("FableGame.exe"), "{text}");
    assert!(!text.contains("FableCrashReporter.exe"), "{text}");
}

#[test]
fn doctor_reports_last_boot_and_boot_loop_guard_with_blamed_mod() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let logs = game.join("FableExtMods/_runtime/logs");
    fs::create_dir_all(&logs).unwrap();
    fs::write(
        logs.join("proxy_boot.txt"),
        "ts_unix=1765980100 boot_path=iat load_err=0 bootstrap_found=1 bootstrap_rc=0 core_path=C:\\Games\\Fable\\FableExtMods\\_bin\\fablex_core.dll\n",
    )
    .unwrap();
    fs::write(
        logs.join("last_boot.json"),
        serde_json::json!({
            "schema": "fablex.last-boot/1",
            "ts_unix": 1765980105,
            "fablex_version": "0.1.0",
            "fablex_commit": "abc1234",
            "runtime": "fablex",
            "exe": "Fable.exe",
            "stage1_trigger": "present",
            "safe_mode": "off",
            "boot_loop_guarded": false,
            "boot_loop_unfinished_starts": 0,
            "loaded_mods": ["good_mod"],
            "disabled_mods": {}
        })
        .to_string(),
    )
    .unwrap();

    let ok_report = doctor(&game);
    assert!(ok_report.last_boot.is_some());
    let boot_ok = check(&ok_report, "boot_status");
    assert_eq!(boot_ok.status, Status::Ok);
    assert!(boot_ok.details.join(" ").contains("1765980105"));

    // Now simulate boot-loop guard + a crash bundle blaming `crashy_native`.
    let crashes = game.join("FableExtMods/_runtime/crash_reports");
    fs::create_dir_all(&crashes).unwrap();
    let zip_path = crashes.join("crash_report_1765980100000.zip");
    {
        let file = fs::File::create(&zip_path).unwrap();
        let mut zw = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default();
        zw.start_file("attribution.json", opts).unwrap();
        use std::io::Write as _;
        zw.write_all(br#"{"error_code":"FX-E405","mod_id":"crashy_native"}"#)
            .unwrap();
        zw.finish().unwrap();
    }
    fs::write(
        logs.join("last_boot.json"),
        serde_json::json!({
            "schema": "fablex.last-boot/1",
            "ts_unix": 1765980110,
            "fablex_version": "0.1.0",
            "runtime": "fablex",
            "exe": "Fable.exe",
            "stage1_trigger": "present",
            "safe_mode": "no_native",
            "boot_loop_guarded": true,
            "boot_loop_unfinished_starts": 2,
            "loaded_mods": ["good_mod"],
            "disabled_mods": {"crashy_native": ["FX-W080"]}
        })
        .to_string(),
    )
    .unwrap();

    let guarded_report = doctor(&game);
    let boot_warn = check(&guarded_report, "boot_status");
    assert_eq!(boot_warn.status, Status::Warn);
    assert_eq!(
        boot_warn.title,
        "FableExt started without native mods because the last starts did not finish"
    );
    assert!(
        boot_warn.details.join(" ").contains("crashy_native"),
        "{:?}",
        boot_warn.details
    );
}

#[test]
fn doctor_names_missing_native_plugin_dll_and_passes_when_helper_present() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let mod_dir = game.join("FableExtMods/plugin_mod");
    let plugins_dir = mod_dir.join("plugins");
    fs::create_dir_all(&plugins_dir).unwrap();
    fs::write(
        mod_dir.join("manifest.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "schema_version": 1,
            "mod_id": "plugin_mod",
            "name": "Plugin Mod",
            "version": "1.0.0",
            "abi_version": "0.3",
            "tiers": { "plugins": ["plugins/plugin_mod.dll"] }
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        plugins_dir.join("plugin_mod.dll"),
        fablex_scene::dll_deps::build_synthetic_pe64_with_imports(&[
            "KERNEL32.dll",
            "missing_helper_280.dll",
        ]),
    )
    .unwrap();

    let bad = doctor(&game);
    assert!(!bad.ok);
    let dep = check(&bad, "native_dll_deps");
    assert_eq!(dep.status, Status::Fail);
    assert!(
        dep.details.join(" ").contains("missing_helper_280.dll"),
        "{:?}",
        dep.details
    );

    // Putting the helper DLL beside the plugin clears the doctor check (`#279` + `#280`).
    fs::write(plugins_dir.join("missing_helper_280.dll"), b"helper").unwrap();
    let ok_rep = doctor(&game);
    assert!(
        !ok_rep.checks.iter().any(|c| c.id == "native_dll_deps"),
        "helper beside plugin should satisfy doctor: {:?}",
        ok_rep.checks
    );
}

#[test]
fn doctor_request_safe_mode_creates_marker_once_and_preserves_existing() {
    let tmp = tempfile::tempdir().unwrap();
    let mods = tmp.path().join("FableExtMods");
    fs::create_dir(&mods).unwrap();
    let config = mods.join("_config");
    let marker = config.join("safe_mode_once");

    // A regular file blocking `_config` must cause failure without overwriting it.
    fs::write(&config, "blocked").unwrap();
    let blocked = Command::new(env!("CARGO_BIN_EXE_fablex"))
        .args(["doctor", "--request-safe-mode", "--mods-dir"])
        .arg(&mods)
        .output()
        .unwrap();
    assert!(!blocked.status.success());
    assert_eq!(fs::read_to_string(&config).unwrap(), "blocked");
    fs::remove_file(&config).unwrap();

    // First call creates an empty marker file.
    let ok = Command::new(env!("CARGO_BIN_EXE_fablex"))
        .args(["doctor", "--request-safe-mode", "--mods-dir"])
        .arg(&mods)
        .output()
        .unwrap();
    assert!(ok.status.success(), "{ok:?}");
    assert_eq!(fs::metadata(&marker).unwrap().len(), 0);

    // Second call fails and leaves the pending request untouched.
    fs::write(&marker, "no_native").unwrap();
    let dup = Command::new(env!("CARGO_BIN_EXE_fablex"))
        .args(["doctor", "--request-safe-mode"])
        .env("FX_SAFE_MODS_DIR", &mods)
        .output()
        .unwrap();
    assert!(!dup.status.success());
    assert_eq!(fs::read_to_string(&marker).unwrap(), "no_native");
}

#[cfg(unix)]
#[test]
fn doctor_request_safe_mode_rejects_symlink_config_dir() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().unwrap();
    let mods = tmp.path().join("FableExtMods");
    let target = tmp.path().join("outside");
    fs::create_dir_all(&mods).unwrap();
    fs::create_dir_all(&target).unwrap();
    symlink(&target, mods.join("_config")).unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_fablex"))
        .args(["doctor", "--request-safe-mode", "--mods-dir"])
        .arg(&mods)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(!target.join("safe_mode_once").exists());
}

#[cfg(windows)]
#[test]
fn start_fableext_safemode_cmd_requests_no_mods_without_powershell() {
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;

    let tmp = tempfile::tempdir().unwrap();
    let mods = tmp.path().join("Møds & (test) !PATH! %PATH% ' $");
    fs::create_dir_all(mods.join("_bin")).unwrap();
    fs::copy(
        env!("CARGO_BIN_EXE_fablex"),
        mods.join("_bin").join("fablex.exe"),
    )
    .unwrap();
    let name = "Start-FableExt-SafeMode.cmd";
    let launcher = mods.join(name);
    let src_cmd = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts/release")
        .join(name);
    let raw_cmd = fs::read_to_string(&src_cmd).unwrap();
    assert!(
        !raw_cmd.to_ascii_lowercase().contains("powershell"),
        "Start-FableExt-SafeMode.cmd must not invoke PowerShell"
    );
    fs::copy(&src_cmd, &launcher).unwrap();

    let config = mods.join("_config");
    let marker = config.join("safe_mode_once");
    let sibling = mods.join("keep.txt");
    fs::write(&sibling, "keep").unwrap();

    let run = |success: bool| {
        let output = Command::new("cmd.exe")
            .raw_arg(r#"/d /v:off /s /c ""%FX_TEST_LAUNCHER%"""#)
            .env("FX_TEST_LAUNCHER", &launcher)
            .env("ERRORLEVEL", "0")
            .current_dir(tmp.path())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let message = String::from_utf8_lossy(&output.stdout);
        assert_eq!(
            output.status.code(),
            Some(i32::from(!success)),
            "{output:?}"
        );
        assert_eq!(
            message.contains("Requested the next FableExt start"),
            success
        );
        assert_eq!(message.contains("FX-W081 entry for no_mods"), success);
        if success {
            assert!(message.contains("Back up saves and co-saves together"));
            assert!(message.contains("separate save slot"));
            assert!(message.contains("does not update mod data"));
        } else {
            assert!(message.contains("Check write permissions"));
            assert!(message.contains("existing _config"));
        }
        assert!(!tmp.path().join("_config").exists());
        assert_eq!(fs::read_to_string(&sibling).unwrap(), "keep");
    };

    fs::write(&config, "blocked").unwrap();
    run(false);
    assert_eq!(fs::read_to_string(&config).unwrap(), "blocked");
    fs::remove_file(&config).unwrap();

    run(true);
    assert_eq!(fs::metadata(&marker).unwrap().len(), 0);
    run(false);
    assert_eq!(fs::metadata(&marker).unwrap().len(), 0);

    fs::write(&marker, "no_native").unwrap();
    run(false);
    assert_eq!(fs::read_to_string(&marker).unwrap(), "no_native");
}

#[test]
fn doctor_bundle_redacts_user_paths_and_excludes_crash_dumps() {
    use std::io::Read;

    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let mods = game.join("FableExtMods");
    let logs = mods.join("_runtime").join("logs");

    // Seed logs and lockfile with Windows and Unix user-profile paths.
    write(
        &logs.join("fablex.jsonl"),
        concat!(
            "{\"code\":\"FX-I001\",\"path\":\"C:\\\\Users\\\\SecretPlayer\\\\AppData\\\\Local\\\\Fable\"}\n",
            "{\"code\":\"FX-I003\",\"unix\":\"/home/secretuser/games/fable\"}\n",
        )
        .as_bytes(),
    );
    write(
        &logs.join("proxy_boot.txt"),
        b"proxy_dir=C:\\Users\\SecretPlayer\\Games\\Fable\n",
    );
    write(
        &logs.join("last_boot.json"),
        b"{\"mods_dir\":\"C:\\\\Users\\\\SecretPlayer\\\\FableExtMods\"}\n",
    );
    write(
        &mods.join("fablex.lock.json"),
        b"{\"schema\":\"fablex.lock/1\",\"mods\":[]}\n",
    );

    // Seed a crash_report_*.zip containing a sensitive `crash.dmp` plus `SUMMARY.txt`.
    let crash_dir = mods.join("_runtime").join("crash_reports");
    fs::create_dir_all(&crash_dir).unwrap();
    let crash_zip = crash_dir.join("crash_report_1700000000000.zip");
    {
        let f = fs::File::create(&crash_zip).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default();
        zw.start_file("crash.dmp", opts).unwrap();
        zw.write_all(b"MDMP_SENSITIVE_MEMORY_DUMP_DO_NOT_INCLUDE")
            .unwrap();
        zw.start_file("SUMMARY.txt", opts).unwrap();
        zw.write_all(b"Offending mod: bad_mod (C:\\Users\\SecretPlayer\\Fable)\n")
            .unwrap();
        zw.finish().unwrap();
    }

    let bundle_path = tmp.path().join("out_bundle.zip");
    let out = Command::new(env!("CARGO_BIN_EXE_fablex"))
        .args(["doctor", "--read-only", "--game-dir"])
        .arg(&game)
        .arg("--bundle")
        .arg(&bundle_path)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(bundle_path.is_file());

    let f = fs::File::open(&bundle_path).unwrap();
    let mut archive = zip::ZipArchive::new(f).unwrap();
    let mut names = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).unwrap();
        let name = entry.name().unwrap().into_owned();
        assert!(
            !name.to_ascii_lowercase().ends_with(".dmp"),
            "bundle must never include memory dumps: {name}"
        );
        let mut body = String::new();
        entry.read_to_string(&mut body).unwrap();
        assert!(
            !body.contains("SecretPlayer") && !body.contains("secretuser"),
            "user profile name leaked into {name}: {body}"
        );
        names.push(name);
    }

    for expected in [
        "README.txt",
        "doctor.json",
        "doctor.txt",
        "fablex.jsonl",
        "proxy_boot.txt",
        "last_boot.json",
        "fablex.lock.json",
        "latest_crash/SUMMARY.txt",
    ] {
        assert!(
            names.iter().any(|n| n == expected),
            "expected {expected} in bundle; got {names:?}"
        );
    }
}

#[test]
fn startup_times_of_the_last_run_are_listed() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    assert!(!doctor(&game).checks.iter().any(|c| c.id == "startup_times"));

    let log = game.join("FableExtMods/_runtime/logs/fablex.jsonl");
    let mut text_in = fs::read_to_string(&log).unwrap();
    for (step, mod_id, ms) in [
        ("Stage 0: total", None, 812.4),
        ("Lua scripts", Some("hello_mod"), 31.0),
        ("Total to the first frame", None, 2345.6),
    ] {
        let mut line = serde_json::json!({"component": "fablex-timing", "step": step, "ms": ms});
        if let Some(id) = mod_id {
            line["mod_id"] = id.into();
        }
        text_in.push_str(&format!("{line}\n"));
    }
    fs::write(&log, text_in).unwrap();

    let report = doctor(&game);
    let c = check(&report, "startup_times");
    assert_eq!(c.status, Status::Info);
    assert!(c.title.contains("2.3 s"), "{}", c.title);
    assert_eq!(
        c.details,
        [
            "Stage 0: total: 812 ms",
            "Lua scripts of 'hello_mod': 31 ms"
        ]
    );
}

fn mod_with(mods: &Path, folder: &str, id: &str, version: &str, dependencies: serde_json::Value) {
    let mut v: serde_json::Value = serde_json::from_str(&manifest(id)).unwrap();
    v["version"] = serde_json::json!(version);
    v["dependencies"] = dependencies;
    write(
        &mods.join(folder).join("manifest.json"),
        serde_json::to_string(&v).unwrap().as_bytes(),
    );
}

#[test]
fn a_bare_bundle_flag_writes_the_support_bundle() {
    // What Create-Support-Bundle.cmd runs.
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let out = Command::new(env!("CARGO_BIN_EXE_fablex"))
        .args(["doctor", "--game-dir"])
        .arg(&game)
        .arg("--bundle")
        .output()
        .unwrap();
    assert_ne!(out.status.code(), Some(2), "{out:?}");
    let bundle = fs::read_dir(game.join("FableExtMods/_runtime"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .find(|n| n.starts_with("fablex_bug_bundle_") && n.ends_with(".zip"));
    assert!(bundle.is_some(), "{out:?}");
}

#[test]
fn the_diagnostics_license_folder_is_not_a_mod() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    write(
        &game.join("FableExtMods/licenses-diagnostics/LICENSE-MIT"),
        b"MIT",
    );
    let c = check(&doctor(&game), "mods").clone();
    assert_eq!(c.status, Status::Ok, "{c:#?}");
}

#[test]
fn one_mod_that_needs_a_newer_library_does_not_blame_the_library() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let mods = game.join("FableExtMods");
    let none = serde_json::json!({});
    mod_with(&mods, "lib", "lib", "1.0.0", none);
    let needs = |req: &str| serde_json::json!({ "lib": req });
    mod_with(&mods, "new_mod", "new_mod", "1.0.0", needs(">=2.0.0"));
    mod_with(&mods, "old_mod", "old_mod", "1.0.0", needs(">=1.0.0"));
    let c = check(&doctor(&game), "mods").clone();
    let t = text(&c);
    assert!(t.contains("FX-E102 [new_mod]"), "{t}");
    assert!(t.contains("Update 'lib'"), "{t}");
    let states = fablex_cli::mod_library::list_installed(&mods);
    let on: Vec<&str> = states
        .iter()
        .filter(|m| m.state == fablex_cli::mod_library::ModState::On)
        .map(|m| m.mod_id.as_str())
        .collect();
    assert!(on.contains(&"lib") && on.contains(&"old_mod"), "{on:?}");
    assert!(!on.contains(&"new_mod"), "{on:?}");
}

#[test]
fn two_folders_for_one_mod_are_both_named() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let mods = game.join("FableExtMods");
    mod_with(
        &mods,
        "swords-1.0",
        "swords",
        "1.0.0",
        serde_json::json!({}),
    );
    mod_with(
        &mods,
        "swords-2.0",
        "swords",
        "2.0.0",
        serde_json::json!({}),
    );
    let r = doctor(&game);
    for id in ["mod_layout", "mods"] {
        let t = text(check(&r, id));
        assert!(t.contains("swords-1.0") && t.contains("swords-2.0"), "{t}");
        assert!(t.contains("older"), "{t}");
    }
}

#[test]
fn a_mod_that_is_still_packed_is_spotted() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    write(&game.join("FableExtMods/Better Swords-12-1-0.zip"), b"PK");
    let c = check(&doctor(&game), "mod_layout").clone();
    assert_eq!(c.status, Status::Fail);
    assert!(text(&c).contains("still packed"), "{c:#?}");
}

#[test]
fn a_mod_outside_the_load_order_is_named() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let mods = game.join("FableExtMods");
    mod_with(&mods, "extra", "extra", "1.0.0", serde_json::json!({}));
    write(
        &mods.join("fablex_load_order.json"),
        br#"{"schema_version":1,"generated_by":"cli","generated_at":"2026-12-23T00:00:00Z","mods":[{"mod_id":"hello_mod","enabled":true,"priority":0}]}"#,
    );
    let c = check(&doctor(&game), "load_order").clone();
    assert_eq!(c.status, Status::Warn);
    assert!(text(&c).contains("extra"), "{c:#?}");
    assert!(!text(&c).contains("hello_mod"), "{c:#?}");

    // Switched off by the player: nothing to warn about.
    fablex_cli::mod_library::set_mod_enabled(&mods, "extra", false).unwrap();
    assert!(!doctor(&game).checks.iter().any(|c| c.id == "load_order"));
}

#[test]
fn names_that_windows_ended_in_txt_are_spotted() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let config = game.join("FableExtMods/_config");
    write(&config.join("fablex.toml.txt"), b"[ui]\n");
    let c = check(&doctor(&game), "config").clone();
    assert_eq!(c.status, Status::Warn, "{c:#?}");
    assert!(text(&c).contains("rename fablex.toml.txt"), "{c:#?}");
    write(&config.join("DISABLE_FABLEX.txt"), b"");
    let c = check(&doctor(&game), "config").clone();
    assert_eq!(c.status, Status::Fail, "{c:#?}");
    assert!(text(&c).contains("DISABLE_FABLEX.txt"), "{c:#?}");
}

#[test]
fn a_folder_fableext_cannot_write_to_fails() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let runtime = game.join("FableExtMods/_runtime");
    fs::remove_dir_all(&runtime).unwrap();
    write(&runtime, b"a file where the folder should be");
    let c = check(&doctor(&game), "write_access").clone();
    assert_eq!(c.status, Status::Fail, "{c:#?}");
}

#[test]
fn fableext_unpacked_into_its_own_folder_says_where_the_game_is() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let inner = game.join("fable-ext-win64-runtime");
    write(&inner.join("version.dll"), b"MZ");
    fs::create_dir_all(inner.join("FableExtMods/_bin")).unwrap();
    let c = check(&doctor(&inner), "game_dir").clone();
    assert_eq!(c.status, Status::Fail);
    assert!(text(&c).contains("next to Fable.exe"), "{c:#?}");
}

#[test]
fn a_mod_for_a_newer_fableext_is_not_called_broken() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let mut v: serde_json::Value = serde_json::from_str(&manifest("from_the_future")).unwrap();
    v["holograms"] = serde_json::json!(true);
    write(
        &game.join("FableExtMods/from_the_future/manifest.json"),
        serde_json::to_string(&v).unwrap().as_bytes(),
    );
    let c = check(&doctor(&game), "mods").clone();
    assert!(text(&c).contains("Update FableExt"), "{c:#?}");
    assert!(!c.codes.contains(&"FX-E101".to_owned()), "{c:#?}");
}

#[test]
fn log_lines_without_a_code_are_shown_as_written() {
    let tmp = tempfile::tempdir().unwrap();
    let game = healthy_install(tmp.path());
    let log = game.join("FableExtMods/_runtime/logs/fablex.jsonl");
    let mut text_log = fs::read_to_string(&log).unwrap();
    text_log.push_str("{\"level\":\"warn\",\"message\":\"the disk is slow\"}\n");
    text_log.push_str("{\"level\":\"warn\",\"message\":\"copy (code=FX-W070 frame=0)\"}\n");
    fs::write(&log, text_log).unwrap();
    let c = check(&doctor(&game), "logs").clone();
    let t = text(&c);
    assert!(t.contains("1 problem(s)"), "{t}");
    assert!(t.contains("No code: the disk is slow"), "{t}");
    assert!(!t.contains("unknown code"), "{t}");
    assert!(c.codes.is_empty(), "{c:#?}");
}
