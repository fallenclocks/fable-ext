//! Comprehensive test suite for `fablex-install` covering every `#286` requirement.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use fablex_install::{
    acquire_running_lock, commit_install, is_game_running, list_mods, load_mods_state,
    mods_state_path, prepare_install, read_install_marker, remove_mod, set_mod_enabled,
    ArchiveLimits, CommitOptions, InstallError, InstallOutcome, ModLoadState, PlannedPayload,
    INSTALL_MARKER_FILE,
};
use fablex_scene::ModTrustLevel;
use tempfile::TempDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

fn sample_manifest(mod_id: &str, name: &str, version: &str) -> String {
    format!(
        r#"{{
  "schema_version": 1,
  "mod_id": "{mod_id}",
  "name": "{name}",
  "version": "{version}",
  "author": "Test Author"
}}"#
    )
}

fn build_zip(path: &Path, entries: &[(&str, &[u8], Option<u32>)]) {
    let file = File::create(path).expect("create zip");
    let mut zip = ZipWriter::new(file);
    for &(name, data, unix_mode) in entries {
        let mut opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        if let Some(mode) = unix_mode {
            if (mode & 0o170000) == 0o120000 {
                let target = std::str::from_utf8(data).expect("utf8 symlink target");
                zip.add_symlink(name, target, opts).expect("add_symlink");
                continue;
            }
            opts = opts.unix_permissions(mode);
        }
        zip.start_file(name, opts).expect("start_file");
        zip.write_all(data).expect("write_all");
    }
    zip.finish().expect("finish zip");
}

fn non_internal_entries(mods_dir: &Path) -> Vec<String> {
    let Ok(rd) = fs::read_dir(mods_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with('_') {
            out.push(name);
        }
    }
    out.sort();
    out
}

#[test]
fn all_accepted_archive_layouts_install_to_mod_id() {
    let layouts: &[(&str, &str)] = &[
        ("standard", "layout_mod/manifest.json"),
        ("fableextmods", "FableExtMods/layout_mod/manifest.json"),
        ("root_manifest", "manifest.json"),
        ("one_wrapper_mod", "outer/layout_mod/manifest.json"),
        ("two_wrappers_mod", "w1/w2/layout_mod/manifest.json"),
        (
            "two_wrappers_fableextmods",
            "w1/w2/FableExtMods/layout_mod/manifest.json",
        ),
        ("two_wrappers_root", "w1/w2/manifest.json"),
        ("renamed_folder", "DifferentFolderName/manifest.json"),
    ];

    let mf = sample_manifest("layout_mod", "Layout Mod", "1.0.0");

    for (case, manifest_entry) in layouts {
        let tmp = TempDir::new().expect("tempdir");
        let mods_dir = tmp.path().join("FableExtMods");
        fs::create_dir_all(&mods_dir).unwrap();
        let zip_path = tmp.path().join(format!("{case}.zip"));
        build_zip(&zip_path, &[(manifest_entry, mf.as_bytes(), None)]);

        let plan = prepare_install(&mods_dir, &zip_path, &ArchiveLimits::default()).expect(case);
        let outcome = commit_install(plan, CommitOptions::default()).expect(case);
        match outcome {
            InstallOutcome::Mods(mods) => {
                assert_eq!(mods.len(), 1, "case {case}");
                assert_eq!(mods[0].mod_id, "layout_mod", "case {case}");
            }
            other => panic!("expected Mods outcome for {case}, got {other:?}"),
        }
        let target = mods_dir.join("layout_mod");
        assert!(target.join("manifest.json").is_file(), "case {case}");
        assert!(target.join(INSTALL_MARKER_FILE).is_file(), "case {case}");
    }
}

#[test]
fn two_mod_archive_and_layout_only_fomod_install_both() {
    let tmp = TempDir::new().unwrap();
    let mods_dir = tmp.path().join("FableExtMods");
    fs::create_dir_all(&mods_dir).unwrap();

    let mf_a = sample_manifest("mod_alpha", "Alpha", "1.0.0");
    let mf_b = sample_manifest("mod_beta", "Beta", "2.1.0");
    let layout_fomod = r#"<?xml version="1.0" encoding="UTF-8"?>
<config>
  <moduleName>Bundle</moduleName>
  <requiredInstallFiles>
    <folder source="mod_alpha" destination="mod_alpha" priority="0"/>
  </requiredInstallFiles>
</config>"#;

    let zip_path = tmp.path().join("bundle.zip");
    build_zip(
        &zip_path,
        &[
            ("mod_alpha/manifest.json", mf_a.as_bytes(), None),
            ("mod_beta/manifest.json", mf_b.as_bytes(), None),
            (
                "fomod/info.xml",
                b"<fomod><Name>Bundle</Name></fomod>",
                None,
            ),
            ("fomod/ModuleConfig.xml", layout_fomod.as_bytes(), None),
        ],
    );

    let plan = prepare_install(&mods_dir, &zip_path, &ArchiveLimits::default()).unwrap();
    let outcome = commit_install(plan, CommitOptions::default()).unwrap();
    let InstallOutcome::Mods(mods) = outcome else {
        panic!("expected Mods");
    };
    assert_eq!(mods.len(), 2);
    assert!(mods_dir.join("mod_alpha/manifest.json").is_file());
    assert!(mods_dir.join("mod_beta/manifest.json").is_file());
    assert!(!mods_dir.join("fomod").exists());
}

#[test]
fn choice_fomod_runtime_zip_and_7z_rar_are_refused() {
    let tmp = TempDir::new().unwrap();
    let mods_dir = tmp.path().join("FableExtMods");
    fs::create_dir_all(&mods_dir).unwrap();

    // 1. Choice FOMOD
    let choice_fomod = r#"<config>
  <moduleName>Choices</moduleName>
  <installSteps>
    <installStep name="Pick">
      <optionalFileGroups>
        <group name="Opt" type="SelectExactlyOne">
          <plugins><plugin name="Option A"/></plugins>
        </group>
      </optionalFileGroups>
    </installStep>
  </installSteps>
</config>"#;
    let mf = sample_manifest("choice_mod", "Choice", "1.0.0");
    let fomod_zip = tmp.path().join("fomod_choice.zip");
    build_zip(
        &fomod_zip,
        &[
            ("choice_mod/manifest.json", mf.as_bytes(), None),
            ("fomod/ModuleConfig.xml", choice_fomod.as_bytes(), None),
        ],
    );
    let err = prepare_install(&mods_dir, &fomod_zip, &ArchiveLimits::default()).unwrap_err();
    assert!(matches!(err, InstallError::FomodWithChoices(_)), "{err}");

    // 2. Runtime zip
    let rt_zip = tmp.path().join("FableExt-0.1.0-win64.zip");
    build_zip(
        &rt_zip,
        &[
            ("version.dll", b"MZ", None),
            ("FableExtMods/_bin/fablex_core.dll", b"MZ", None),
        ],
    );
    let err = prepare_install(&mods_dir, &rt_zip, &ArchiveLimits::default()).unwrap_err();
    assert!(matches!(err, InstallError::RuntimeArchive(_)), "{err}");

    // 3. .7z and .rar
    let seven_z = tmp.path().join("mod.7z");
    fs::write(&seven_z, [0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]).unwrap();
    let err = prepare_install(&mods_dir, &seven_z, &ArchiveLimits::default()).unwrap_err();
    assert!(
        matches!(
            err,
            InstallError::UnsupportedArchiveFormat { format: ".7z", .. }
        ),
        "{err}"
    );

    let rar = tmp.path().join("mod.rar");
    fs::write(&rar, [0x52, 0x61, 0x72, 0x21, 0x1A, 0x07]).unwrap();
    let err = prepare_install(&mods_dir, &rar, &ArchiveLimits::default()).unwrap_err();
    assert!(
        matches!(
            err,
            InstallError::UnsupportedArchiveFormat { format: ".rar", .. }
        ),
        "{err}"
    );

    assert!(non_internal_entries(&mods_dir).is_empty());
}

#[test]
fn hostile_archives_refused_and_write_nothing_outside_incoming() {
    let tmp = TempDir::new().unwrap();
    let mods_dir = tmp.path().join("FableExtMods");
    fs::create_dir_all(&mods_dir).unwrap();
    let mf = sample_manifest("evil_mod", "Evil", "1.0.0");

    type ZipEntry<'a> = (&'a str, &'a [u8], Option<u32>);
    let cases: Vec<(&str, Vec<ZipEntry<'_>>)> = vec![
        (
            "dotdot",
            vec![
                ("evil_mod/manifest.json", mf.as_bytes(), None),
                ("../escape.txt", b"boom", None),
            ],
        ),
        (
            "abs_posix",
            vec![
                ("evil_mod/manifest.json", mf.as_bytes(), None),
                ("/etc/evil.txt", b"boom", None),
            ],
        ),
        (
            "abs_win",
            vec![
                ("evil_mod/manifest.json", mf.as_bytes(), None),
                (r"\Windows\evil.dll", b"boom", None),
            ],
        ),
        (
            "drive_letter",
            vec![
                ("evil_mod/manifest.json", mf.as_bytes(), None),
                ("C:/evil.txt", b"boom", None),
            ],
        ),
        (
            "ads_stream",
            vec![
                ("evil_mod/manifest.json", mf.as_bytes(), None),
                ("evil_mod/readme.txt:hidden", b"boom", None),
            ],
        ),
        (
            "reserved_nul",
            vec![
                ("evil_mod/manifest.json", mf.as_bytes(), None),
                ("evil_mod/NUL.txt", b"boom", None),
            ],
        ),
        (
            "trailing_dot",
            vec![
                ("evil_mod/manifest.json", mf.as_bytes(), None),
                ("evil_mod/file.", b"boom", None),
            ],
        ),
        (
            "symlink",
            vec![
                ("evil_mod/manifest.json", mf.as_bytes(), None),
                ("evil_mod/link", b"target", Some(0o120777)),
            ],
        ),
        (
            "case_collision_file",
            vec![
                ("evil_mod/manifest.json", mf.as_bytes(), None),
                ("evil_mod/Readme.txt", b"a", None),
                ("evil_mod/readme.txt", b"b", None),
            ],
        ),
        (
            "case_collision_dir",
            vec![
                ("Evil_Mod/manifest.json", mf.as_bytes(), None),
                ("evil_mod/extra.txt", b"b", None),
            ],
        ),
    ];

    for (name, entries) in cases {
        let zip_path = tmp.path().join(format!("{name}.zip"));
        build_zip(&zip_path, &entries);
        let err = prepare_install(&mods_dir, &zip_path, &ArchiveLimits::default())
            .expect_err(&format!("case {name} must fail"));
        assert!(
            matches!(err, InstallError::UnsafeArchive { .. }),
            "case {name}: unexpected error {err}"
        );
        assert!(
            non_internal_entries(&mods_dir).is_empty(),
            "case {name} wrote files outside _incoming"
        );
    }

    // Entry-count bomb
    let count_zip = tmp.path().join("count_bomb.zip");
    {
        let file = File::create(&count_zip).unwrap();
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for i in 0..12 {
            zip.start_file(format!("m/f{i}.txt"), opts).unwrap();
            zip.write_all(b"x").unwrap();
        }
        zip.finish().unwrap();
    }
    let small_limits = ArchiveLimits {
        max_entries: 10,
        max_unpacked_bytes: 1024 * 1024,
        max_compression_ratio: 100.0,
        ratio_min_bytes: 64 * 1024,
    };
    let err = prepare_install(&mods_dir, &count_zip, &small_limits).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("12") && msg.contains("10"),
        "count bomb msg: {msg}"
    );
    assert!(non_internal_entries(&mods_dir).is_empty());

    // Size bomb
    let size_zip = tmp.path().join("size_bomb.zip");
    let big_payload = vec![b'A'; 4096];
    build_zip(&size_zip, &[("m/big.bin", &big_payload, None)]);
    let tiny_size_limits = ArchiveLimits {
        max_entries: 100,
        max_unpacked_bytes: 2048,
        max_compression_ratio: 1000.0,
        ratio_min_bytes: 64 * 1024,
    };
    let err = prepare_install(&mods_dir, &size_zip, &tiny_size_limits).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("4096") && msg.contains("2048"),
        "size bomb msg: {msg}"
    );
    assert!(non_internal_entries(&mods_dir).is_empty());

    // Compression-ratio bomb (256 KiB of zeroes compresses > 500x under deflate)
    let ratio_zip = tmp.path().join("ratio_bomb.zip");
    let zeroes = vec![0u8; 256 * 1024];
    build_zip(&ratio_zip, &[("m/zeros.bin", &zeroes, None)]);
    let err = prepare_install(&mods_dir, &ratio_zip, &ArchiveLimits::default()).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("100.0x"), "ratio bomb msg: {msg}");
    assert!(non_internal_entries(&mods_dir).is_empty());
}

#[test]
fn injected_failure_before_rename_preserves_old_version() {
    let tmp = TempDir::new().unwrap();
    let mods_dir = tmp.path().join("FableExtMods");
    fs::create_dir_all(&mods_dir).unwrap();

    // Install v1.0.0 first.
    let v1_zip = tmp.path().join("v1.zip");
    build_zip(
        &v1_zip,
        &[
            (
                "my_mod/manifest.json",
                sample_manifest("my_mod", "My Mod", "1.0.0").as_bytes(),
                None,
            ),
            ("my_mod/data.txt", b"v1-content", None),
        ],
    );
    let plan1 = prepare_install(&mods_dir, &v1_zip, &ArchiveLimits::default()).unwrap();
    commit_install(plan1, CommitOptions::default()).unwrap();

    // Try updating to v2.0.0 with injected failure before rename.
    let v2_zip = tmp.path().join("v2.zip");
    build_zip(
        &v2_zip,
        &[
            (
                "my_mod/manifest.json",
                sample_manifest("my_mod", "My Mod", "2.0.0").as_bytes(),
                None,
            ),
            ("my_mod/data.txt", b"v2-content", None),
        ],
    );
    let plan2 = prepare_install(&mods_dir, &v2_zip, &ArchiveLimits::default()).unwrap();
    let err = commit_install(
        plan2,
        CommitOptions {
            force: false,
            fail_before_rename_for_test: true,
        },
    )
    .unwrap_err();
    assert!(matches!(err, InstallError::InjectedBeforeRename));

    // Old version untouched and no extra folder created.
    assert_eq!(
        fs::read_to_string(mods_dir.join("my_mod/data.txt")).unwrap(),
        "v1-content"
    );
    assert_eq!(non_internal_entries(&mods_dir), vec!["my_mod"]);
    // Incoming staging dir cleaned up.
    let incoming_entries: Vec<_> = fs::read_dir(mods_dir.join("_incoming")).unwrap().collect();
    assert!(incoming_entries.is_empty());
}

#[test]
fn update_preserves_user_config_and_marker_guards_unmanaged_mods() {
    let tmp = TempDir::new().unwrap();
    let mods_dir = tmp.path().join("FableExtMods");
    fs::create_dir_all(mods_dir.join("_config")).unwrap();
    let cfg_path = mods_dir.join("_config/my_mod.toml");
    fs::write(&cfg_path, "difficulty = 3\n").unwrap();

    // Install v1 via built-in installer.
    let v1_zip = tmp.path().join("v1.zip");
    build_zip(
        &v1_zip,
        &[(
            "my_mod/manifest.json",
            sample_manifest("my_mod", "My Mod", "1.0.0").as_bytes(),
            None,
        )],
    );
    let plan1 = prepare_install(&mods_dir, &v1_zip, &ArchiveLimits::default()).unwrap();
    commit_install(plan1, CommitOptions::default()).unwrap();
    assert!(read_install_marker(&mods_dir.join("my_mod")).is_some());

    // Update to v2 succeeds and keeps _config/my_mod.toml.
    let v2_zip = tmp.path().join("v2.zip");
    build_zip(
        &v2_zip,
        &[(
            "my_mod/manifest.json",
            sample_manifest("my_mod", "My Mod", "2.0.0").as_bytes(),
            None,
        )],
    );
    let plan2 = prepare_install(&mods_dir, &v2_zip, &ArchiveLimits::default()).unwrap();
    if let PlannedPayload::Mods { mods, .. } = &plan2.payload {
        assert_eq!(mods[0].existing_version.as_deref(), Some("1.0.0"));
        assert!(mods[0].existing_has_marker);
    } else {
        panic!("expected Mods");
    }
    let outcome = commit_install(plan2, CommitOptions::default()).unwrap();
    let InstallOutcome::Mods(recs) = outcome else {
        panic!("expected Mods");
    };
    assert_eq!(recs[0].replaced_version.as_deref(), Some("1.0.0"));
    assert_eq!(fs::read_to_string(&cfg_path).unwrap(), "difficulty = 3\n");

    // Now simulate an unmanaged (hand-copied or MO2-deployed) mod without .fablex-install.json.
    let unmanaged_dir = mods_dir.join("manual_mod");
    fs::create_dir_all(&unmanaged_dir).unwrap();
    fs::write(
        unmanaged_dir.join("manifest.json"),
        sample_manifest("manual_mod", "Manual", "1.0.0"),
    )
    .unwrap();

    // Refused to remove without --force.
    let err = remove_mod(&mods_dir, "manual_mod", false).unwrap_err();
    assert!(matches!(err, InstallError::UnmanagedMod { .. }), "{err}");
    assert!(unmanaged_dir.is_dir());

    // Refused to replace without --force.
    let manual_v2 = tmp.path().join("manual_v2.zip");
    build_zip(
        &manual_v2,
        &[(
            "manual_mod/manifest.json",
            sample_manifest("manual_mod", "Manual", "2.0.0").as_bytes(),
            None,
        )],
    );
    let plan_m = prepare_install(&mods_dir, &manual_v2, &ArchiveLimits::default()).unwrap();
    let err = commit_install(plan_m, CommitOptions::default()).unwrap_err();
    assert!(matches!(err, InstallError::UnmanagedMod { .. }), "{err}");

    // Allowed with --force.
    let plan_m2 = prepare_install(&mods_dir, &manual_v2, &ArchiveLimits::default()).unwrap();
    commit_install(
        plan_m2,
        CommitOptions {
            force: true,
            fail_before_rename_for_test: false,
        },
    )
    .unwrap();
    assert!(read_install_marker(&unmanaged_dir).is_some());
    remove_mod(&mods_dir, "manual_mod", false).unwrap();
    assert!(!unmanaged_dir.exists());
}

#[test]
fn running_lock_refuses_install_and_remove_but_allows_switching() {
    let tmp = TempDir::new().unwrap();
    let mods_dir = tmp.path().join("FableExtMods");
    fs::create_dir_all(&mods_dir).unwrap();

    let zip_path = tmp.path().join("m.zip");
    build_zip(
        &zip_path,
        &[(
            "locked_mod/manifest.json",
            sample_manifest("locked_mod", "Locked", "1.0.0").as_bytes(),
            None,
        )],
    );
    let plan = prepare_install(&mods_dir, &zip_path, &ArchiveLimits::default()).unwrap();
    commit_install(plan, CommitOptions::default()).unwrap();

    assert!(!is_game_running(&mods_dir));
    let guard = acquire_running_lock(&mods_dir).expect("acquire running.lock");
    assert!(is_game_running(&mods_dir));

    // Install and remove refused while lock is held.
    let err = prepare_install(&mods_dir, &zip_path, &ArchiveLimits::default()).unwrap_err();
    assert!(matches!(err, InstallError::GameRunning));
    let err = remove_mod(&mods_dir, "locked_mod", false).unwrap_err();
    assert!(matches!(err, InstallError::GameRunning));

    // Switching on/off STILL works while the game runs!
    assert!(set_mod_enabled(&mods_dir, "locked_mod", false).unwrap());
    let report = list_mods(&mods_dir).unwrap();
    assert!(report.game_running);
    assert_eq!(report.mods[0].state, ModLoadState::OffByPlayer);

    // Release lock -> install and remove succeed again.
    drop(guard);
    assert!(!is_game_running(&mods_dir));
    remove_mod(&mods_dir, "locked_mod", false).unwrap();
    assert!(!mods_dir.join("locked_mod").exists());
}

#[test]
fn running_lock_released_when_holder_process_is_killed() {
    // Subprocess helper mode: hold running.lock until killed by parent.
    if let Ok(dir) = std::env::var("FABLEX_TEST_HOLD_LOCK_DIR") {
        let _guard = acquire_running_lock(Path::new(&dir)).expect("child acquire lock");
        println!("LOCKED");
        let _ = std::io::stdout().flush();
        std::thread::sleep(std::time::Duration::from_secs(30));
        return;
    }

    let tmp = TempDir::new().unwrap();
    let mods_dir = tmp.path().join("FableExtMods");
    fs::create_dir_all(&mods_dir).unwrap();

    let exe = std::env::current_exe().expect("current_exe");
    let mut child = std::process::Command::new(exe)
        .arg("--exact")
        .arg("running_lock_released_when_holder_process_is_killed")
        .arg("--nocapture")
        .env("FABLEX_TEST_HOLD_LOCK_DIR", &mods_dir)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("spawn child holder");

    let mut reader = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    use std::io::BufRead as _;
    loop {
        line.clear();
        let n = reader.read_line(&mut line).expect("read child stdout");
        assert!(n > 0, "child exited before acquiring lock");
        if line.contains("LOCKED") {
            break;
        }
    }

    assert!(is_game_running(&mods_dir));
    let zip_path = tmp.path().join("m.zip");
    build_zip(
        &zip_path,
        &[(
            "killed_ok/manifest.json",
            sample_manifest("killed_ok", "Killed OK", "1.0.0").as_bytes(),
            None,
        )],
    );
    assert!(matches!(
        prepare_install(&mods_dir, &zip_path, &ArchiveLimits::default()),
        Err(InstallError::GameRunning)
    ));

    // Kill the holder abruptly without graceful drop — OS must release running.lock.
    child.kill().expect("kill child");
    let _ = child.wait();

    assert!(!is_game_running(&mods_dir));
    let plan = prepare_install(&mods_dir, &zip_path, &ArchiveLimits::default()).unwrap();
    commit_install(plan, CommitOptions::default()).unwrap();
    assert!(mods_dir.join("killed_ok/manifest.json").is_file());
}

#[test]
fn spaces_and_non_ascii_paths_install_cleanly() {
    let tmp = TempDir::new().unwrap();
    let mods_dir = tmp
        .path()
        .join("My Fable Game — 日本語")
        .join("FableExtMods");
    fs::create_dir_all(&mods_dir).unwrap();

    let zip_dir = tmp.path().join("Downloads — héllo world");
    fs::create_dir_all(&zip_dir).unwrap();
    let zip_path = zip_dir.join("Über Mod v1.0 (test).zip");
    build_zip(
        &zip_path,
        &[
            (
                "unicode_mod/manifest.json",
                sample_manifest("unicode_mod", "Über Mod 日本語", "1.0.0").as_bytes(),
                None,
            ),
            (
                "unicode_mod/assets/readme — café.txt",
                "hello café".as_bytes(),
                None,
            ),
        ],
    );

    let plan = prepare_install(&mods_dir, &zip_path, &ArchiveLimits::default()).unwrap();
    commit_install(plan, CommitOptions::default()).unwrap();
    assert!(mods_dir.join("unicode_mod/manifest.json").is_file());
    assert!(mods_dir
        .join("unicode_mod/assets/readme — café.txt")
        .is_file());

    // Also test folder install with spaces & non-ASCII.
    let src_folder = zip_dir.join("Folder Mod — élan");
    fs::create_dir_all(&src_folder).unwrap();
    fs::write(
        src_folder.join("manifest.json"),
        sample_manifest("folder_mod", "Folder Mod", "1.2.3"),
    )
    .unwrap();
    let plan_f = prepare_install(&mods_dir, &src_folder, &ArchiveLimits::default()).unwrap();
    commit_install(plan_f, CommitOptions::default()).unwrap();
    assert!(mods_dir.join("folder_mod/manifest.json").is_file());
}

#[test]
fn id_table_zip_validated_and_installed_and_invalid_refused() {
    let tmp = TempDir::new().unwrap();
    let mods_dir = tmp.path().join("FableExtMods");
    fs::create_dir_all(&mods_dir).unwrap();

    let valid_table = fablex_addrlib::testing::sample_table_json();
    let valid_zip = tmp.path().join("fablex-ids-v1.zip");
    build_zip(
        &valid_zip,
        &[(
            "FableExtMods/_bin/fablex-ids.json",
            valid_table.as_bytes(),
            None,
        )],
    );

    let plan = prepare_install(&mods_dir, &valid_zip, &ArchiveLimits::default()).unwrap();
    assert!(matches!(plan.payload, PlannedPayload::IdTable(_)));
    let outcome = commit_install(plan, CommitOptions::default()).unwrap();
    assert!(matches!(outcome, InstallOutcome::IdTable { .. }));
    assert!(mods_dir.join("_bin/fablex-ids.json").is_file());

    // Invalid ID table JSON refused.
    let bad_zip = tmp.path().join("bad-ids.zip");
    build_zip(
        &bad_zip,
        &[(
            "FableExtMods/_bin/fablex-ids.json",
            b"{ \"format\": 999 }",
            None,
        )],
    );
    let err = prepare_install(&mods_dir, &bad_zip, &ArchiveLimits::default()).unwrap_err();
    assert!(matches!(err, InstallError::InvalidIdTable { .. }), "{err}");
}

#[test]
fn mods_state_unknown_keys_and_truncated_file_handled_gracefully() {
    let tmp = TempDir::new().unwrap();
    let mods_dir = tmp.path().join("FableExtMods");
    fs::create_dir_all(mods_dir.join("_config")).unwrap();

    // Unknown key + unknown mod ID: no warning, valid state.
    fs::write(
        mods_state_path(&mods_dir),
        r#"{ "schema_version": 1, "off": ["ghost_mod"], "future_flag": true }"#,
    )
    .unwrap();
    let (state, warn) = load_mods_state(&mods_dir);
    assert!(warn.is_none(), "unexpected warning: {warn:?}");
    assert!(state.off.contains("ghost_mod"));

    // Truncated / corrupt JSON: warning + empty state.
    fs::write(
        mods_state_path(&mods_dir),
        r#"{ "schema_version": 1, "off": ["#,
    )
    .unwrap();
    let (state, warn) = load_mods_state(&mods_dir);
    assert!(warn.is_some());
    assert!(state.off.is_empty());
}

#[test]
fn native_plugins_dir_elevates_trust_and_flags_native() {
    let tmp = TempDir::new().unwrap();
    let mods_dir = tmp.path().join("FableExtMods");
    fs::create_dir_all(&mods_dir).unwrap();

    let zip_path = tmp.path().join("native.zip");
    build_zip(
        &zip_path,
        &[
            (
                "native_mod/manifest.json",
                sample_manifest("native_mod", "Native", "1.0.0").as_bytes(),
                None,
            ),
            ("native_mod/plugins/helper.dll", b"MZ-stub", None),
        ],
    );

    let plan = prepare_install(&mods_dir, &zip_path, &ArchiveLimits::default()).unwrap();
    if let PlannedPayload::Mods { mods, .. } = &plan.payload {
        assert!(mods[0].has_native_files);
        assert_eq!(mods[0].trust_level, ModTrustLevel::Native);
    } else {
        panic!("expected Mods");
    }
}

#[cfg(windows)]
#[test]
fn motw_propagated_from_zip_to_extracted_dll_on_windows() {
    let tmp = TempDir::new().unwrap();
    let mods_dir = tmp.path().join("FableExtMods");
    fs::create_dir_all(&mods_dir).unwrap();

    let zip_path = tmp.path().join("downloaded_native.zip");
    build_zip(
        &zip_path,
        &[
            (
                "motw_mod/manifest.json",
                sample_manifest("motw_mod", "MOTW", "1.0.0").as_bytes(),
                None,
            ),
            ("motw_mod/plugins/test.dll", b"MZ-stub", None),
        ],
    );

    let mut ads_src = zip_path.as_os_str().to_os_string();
    ads_src.push(":Zone.Identifier");
    let zone_bytes = b"[ZoneTransfer]\r\nZoneId=3\r\n";
    if fs::write(PathBuf::from(&ads_src), zone_bytes).is_err() {
        // Non-NTFS test volume: skip gracefully.
        return;
    }

    let plan = prepare_install(&mods_dir, &zip_path, &ArchiveLimits::default()).unwrap();
    commit_install(plan, CommitOptions::default()).unwrap();

    let dll_path = mods_dir.join("motw_mod/plugins/test.dll");
    let mut ads_dst = dll_path.as_os_str().to_os_string();
    ads_dst.push(":Zone.Identifier");
    let propagated = fs::read(PathBuf::from(ads_dst)).expect("Zone.Identifier on extracted DLL");
    assert_eq!(propagated, zone_bytes);
}
