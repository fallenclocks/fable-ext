//! Install, remove, switch and list code behind `fablex install` and `fablex mods`.

use std::cell::RefCell;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use fablex_cli::mod_library::{
    delete_folder, list_installed, read_install_marker, remove_mod, set_mod_enabled, IdTablePlan,
    InstallPlan, ModState,
};
use tempfile::TempDir;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

fn manifest(id: &str, version: &str, extra: &str) -> String {
    format!(
        r#"{{"schema_version":1,"mod_id":"{id}","name":"Name of {id}","version":"{version}"{extra}}}"#
    )
}

fn zip(path: &Path, entries: &[(&str, &str)]) -> PathBuf {
    let mut z = ZipWriter::new(File::create(path).unwrap());
    for (name, data) in entries {
        z.start_file(*name, SimpleFileOptions::default()).unwrap();
        z.write_all(data.as_bytes()).unwrap();
    }
    z.finish().unwrap();
    path.to_path_buf()
}

struct Fixture {
    tmp: TempDir,
    mods: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let mods = tmp.path().join("Gäme folder/FableExtMods");
        fs::create_dir_all(&mods).unwrap();
        Self { tmp, mods }
    }

    fn mod_zip(&self, id: &str, version: &str, extra: &str) -> PathBuf {
        zip(
            &self.tmp.path().join(format!("{id}-{version}.zip")),
            &[(
                &format!("{id}/manifest.json"),
                &manifest(id, version, extra),
            )],
        )
    }

    fn install(&self, id: &str, version: &str, extra: &str) {
        let source = self.mod_zip(id, version, extra);
        InstallPlan::read(&source, &self.mods)
            .unwrap()
            .stage()
            .unwrap()
            .commit(&delete_folder)
            .unwrap();
    }

    /// Everything in the mods folder, hidden staging folders included.
    fn entries(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.mods)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn state(&self, id: &str) -> ModState {
        list_installed(&self.mods)
            .into_iter()
            .find(|m| m.mod_id == id)
            .unwrap_or_else(|| panic!("{id} is not listed"))
            .state
    }
}

#[test]
fn install_marks_the_folder_and_an_update_disposes_of_the_old_copy() {
    let f = Fixture::new();
    f.install("alpha", "1.0.0", "");
    let marker = read_install_marker(&f.mods.join("alpha")).unwrap();
    assert_eq!(marker.source_name, "alpha-1.0.0.zip");

    let plan = InstallPlan::read(&f.mod_zip("alpha", "2.0.0", ""), &f.mods).unwrap();
    let existing = plan.mods()[0].existing.clone().unwrap();
    assert_eq!(existing.version.as_deref(), Some("1.0.0"));
    assert!(existing.managed);

    let disposed = RefCell::new(Vec::new());
    plan.stage()
        .unwrap()
        .commit(&|old| {
            let text = fs::read_to_string(old.join("manifest.json")).unwrap();
            assert!(text.contains("1.0.0"));
            disposed
                .borrow_mut()
                .push(old.file_name().unwrap().to_owned());
            delete_folder(old)
        })
        .unwrap();
    assert_eq!(*disposed.borrow(), ["alpha"]);
    assert_eq!(list_installed(&f.mods)[0].version, "2.0.0");
    assert_eq!(f.entries(), ["alpha"]);
}

#[test]
fn a_cancelled_or_failed_install_changes_nothing() {
    let f = Fixture::new();
    f.install("alpha", "1.0.0", "");

    let staged = InstallPlan::read(&f.mod_zip("alpha", "2.0.0", ""), &f.mods)
        .unwrap()
        .stage()
        .unwrap();
    assert_eq!(f.entries().len(), 2, "staged beside the installed mod");
    assert_eq!(list_installed(&f.mods).len(), 1, "but not listed");
    drop(staged);
    assert_eq!(f.entries(), ["alpha"]);
    assert_eq!(list_installed(&f.mods)[0].version, "1.0.0");

    // The new folder vanishes before the rename: the old version comes back.
    let staged = InstallPlan::read(&f.mod_zip("alpha", "2.0.0", ""), &f.mods)
        .unwrap()
        .stage()
        .unwrap();
    let hidden = f.entries().into_iter().find(|n| n != "alpha").unwrap();
    fs::remove_dir_all(f.mods.join(hidden)).unwrap();
    assert!(staged.commit(&delete_folder).is_err());
    assert_eq!(f.entries(), ["alpha"]);
    assert_eq!(list_installed(&f.mods)[0].version, "1.0.0");
}

#[test]
fn unsafe_archives_are_refused_before_anything_is_written() {
    let f = Fixture::new();
    let mf = manifest("evil", "1.0.0", "");
    for (n, bad) in [
        "evil/../../escape.txt",
        "C:/escape.txt",
        "evil/readme.txt:stream",
        "evil/NUL.txt",
        "evil/what?.txt",
        "evil/trailing.",
        "evil/MANIFEST.json",
        "_bin/fablex_core.dll",
        "version.dll",
    ]
    .iter()
    .enumerate()
    {
        let source = zip(
            &f.tmp.path().join(format!("evil{n}.zip")),
            &[("evil/manifest.json", &mf), (bad, "x")],
        );
        assert!(InstallPlan::read(&source, &f.mods).is_err(), "{bad}");
    }
    let twice = zip(
        &f.tmp.path().join("twice.zip"),
        &[("a/manifest.json", &mf), ("b/manifest.json", &mf)],
    );
    let err = InstallPlan::read(&twice, &f.mods).unwrap_err();
    assert!(err.contains("twice"), "{err}");
    assert!(f.entries().is_empty());
}

#[test]
fn a_marker_inside_the_archive_is_not_trusted() {
    let f = Fixture::new();
    let source = zip(
        &f.tmp.path().join("m.zip"),
        &[
            ("alpha/manifest.json", &manifest("alpha", "1.0.0", "")),
            ("alpha/.fablex-install.json", "not ours"),
        ],
    );
    InstallPlan::read(&source, &f.mods)
        .unwrap()
        .stage()
        .unwrap()
        .commit(&delete_folder)
        .unwrap();
    assert_eq!(
        read_install_marker(&f.mods.join("alpha"))
            .unwrap()
            .source_name,
        "m.zip"
    );
}

#[test]
fn preview_reports_only_problems_of_the_new_mod() {
    let f = Fixture::new();
    f.install("broken_already", "1.0.0", r#","dependencies":{"gone":"*"}"#);
    let staged = InstallPlan::read(
        &f.mod_zip(
            "needs_base",
            "1.0.0",
            r#","dependencies":{"base":">=1.0.0"}"#,
        ),
        &f.mods,
    )
    .unwrap()
    .stage()
    .unwrap();
    let diags = staged.preview();
    assert_eq!(diags.len(), 1, "{diags:?}");
    assert_eq!(diags[0].code.as_str(), "FX-E102");
    assert_eq!(diags[0].mods, ["needs_base"]);
    drop(staged);

    f.install("base", "1.0.0", "");
    let staged = InstallPlan::read(
        &f.mod_zip(
            "needs_base",
            "1.0.0",
            r#","dependencies":{"base":">=1.0.0"}"#,
        ),
        &f.mods,
    )
    .unwrap()
    .stage()
    .unwrap();
    assert!(staged.preview().is_empty());
}

#[test]
fn list_gives_each_mod_its_state_and_switches_share_the_in_game_list() {
    let f = Fixture::new();
    f.install("base", "1.0.0", "");
    f.install("child", "1.0.0", r#","dependencies":{"base":"*"}"#);
    fs::create_dir_all(f.mods.join("not_a_mod")).unwrap();
    fs::create_dir_all(f.mods.join("by_hand")).unwrap();
    fs::write(
        f.mods.join("by_hand/manifest.json"),
        manifest("by_hand", "1.0.0", ""),
    )
    .unwrap();

    let mods = list_installed(&f.mods);
    let ids: Vec<&str> = mods.iter().map(|m| m.mod_id.as_str()).collect();
    assert_eq!(ids, ["base", "by_hand", "child", "not_a_mod"]);
    assert_eq!(mods[0].state, ModState::On);
    assert!(mods[0].managed && !mods[1].managed);
    assert!(!mods[3].readable && matches!(mods[3].state, ModState::Blocked { .. }));

    let off = set_mod_enabled(&f.mods, "base", false).unwrap();
    assert_eq!(off.dependents, ["child"]);
    // The file the runtime and the F10 menu read.
    let toml = fs::read_to_string(f.mods.join("_config/disabled_mods.toml")).unwrap();
    assert!(toml.contains("\"base\""), "{toml}");
    assert_eq!(f.state("base"), ModState::Off);
    let child = f.state("child");
    assert!(
        matches!(&child, ModState::Blocked { code, .. } if code == "FX-E102"),
        "{child:?}"
    );
    set_mod_enabled(&f.mods, "base", true).unwrap();
    assert_eq!(f.state("child"), ModState::On);

    fs::write(
        f.mods.join("fablex_load_order.json"),
        r#"{"schema_version":1,"generated_by":"mo2","generated_at":"2026-12-22T00:00:00Z",
            "mods":[{"mod_id":"base","enabled":true,"priority":0},
                    {"mod_id":"by_hand","enabled":false,"priority":1}]}"#,
    )
    .unwrap();
    assert_eq!(f.state("base"), ModState::On);
    assert_eq!(f.state("by_hand"), ModState::OffInManager);
    assert_eq!(f.state("child"), ModState::NotInLoadOrder);
}

#[test]
fn a_mod_whose_plugin_crashed_the_game_is_off_until_it_is_switched_on_or_updated() {
    use fablex_scene::plugin_crashes::{PluginCrash, PluginCrashes};
    let f = Fixture::new();
    f.install("alpha", "1.0.0", "");
    let crash = || {
        let mut file = PluginCrashes::default();
        file.set_aside.insert(
            "alpha".to_owned(),
            PluginCrash {
                digest: "d".to_owned(),
                report: "crash_report_1.zip".to_owned(),
                site: "on_tick".to_owned(),
            },
        );
        file.save(&f.mods).unwrap();
        let state = f.state("alpha");
        assert!(
            matches!(&state, ModState::Blocked { code, reason }
                if code == "FX-W432" && reason.contains("crash_report_1.zip")),
            "{state:?}"
        );
    };
    crash();
    assert!(set_mod_enabled(&f.mods, "alpha", true).unwrap().changed);
    assert_eq!(f.state("alpha"), ModState::On);
    crash();
    f.install("alpha", "1.0.1", "");
    assert_eq!(f.state("alpha"), ModState::On);
}

#[test]
fn removing_a_mod_keeps_its_settings_and_clears_its_switch() {
    let f = Fixture::new();
    f.install("alpha", "1.0.0", "");
    set_mod_enabled(&f.mods, "alpha", false).unwrap();
    fs::write(f.mods.join("_config/alpha.toml"), "x = 1\n").unwrap();

    remove_mod(&f.mods, "alpha", &delete_folder).unwrap();
    assert!(!f.mods.join("alpha").exists());
    assert!(f.mods.join("_config/alpha.toml").is_file());
    f.install("alpha", "1.0.0", "");
    assert_eq!(f.state("alpha"), ModState::On);
}

#[test]
fn an_id_table_download_replaces_the_installed_table() {
    let f = Fixture::new();
    let table = |version: u32| {
        format!(
            r#"{{"format":1,"game":"fable","table_version":{version},"ids":{{}},"builds":{{}}}}"#
        )
    };
    let target = f.mods.join("_bin/fablex-ids.json");
    for version in [3, 4] {
        let source = zip(
            &f.tmp.path().join(format!("fablex-ids-{version}.zip")),
            &[
                ("FableExtMods/_bin/fablex-ids.json", &table(version)),
                ("SHA256SUMS.txt", "x"),
            ],
        );
        let plan = IdTablePlan::read(&source, &f.mods).unwrap().unwrap();
        assert_eq!(plan.table_version, version);
        plan.commit().unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), table(version));
    }

    let damaged = zip(
        &f.tmp.path().join("damaged.zip"),
        &[("FableExtMods/_bin/fablex-ids.json", "{\"format\":")],
    );
    let err = IdTablePlan::read(&damaged, &f.mods).unwrap_err();
    assert!(err.contains("damaged"), "{err}");

    // A mod cannot bring its own table.
    let smuggled = zip(
        &f.tmp.path().join("smuggled.zip"),
        &[
            ("FableExtMods/_bin/fablex-ids.json", &table(9)),
            (
                "FableExtMods/evil/manifest.json",
                &manifest("evil", "1.0.0", ""),
            ),
        ],
    );
    assert!(IdTablePlan::read(&smuggled, &f.mods).unwrap().is_none());
    assert!(InstallPlan::read(&smuggled, &f.mods).is_err());
    assert_eq!(fs::read_to_string(&target).unwrap(), table(4));
    assert_eq!(f.entries(), ["_bin"]);
}

#[test]
fn downloads_this_command_cannot_install_say_what_to_do() {
    let f = Fixture::new();
    let mf = manifest("alpha", "1.0.0", "");
    let refusal = |name: &str, entries: &[(&str, &str)]| {
        let source = zip(&f.tmp.path().join(name), entries);
        InstallPlan::read(&source, &f.mods).unwrap_err()
    };

    let runtime = [
        ("version.dll", "MZ"),
        ("FableExtMods/_bin/fablex_core.dll", "MZ"),
    ];
    let err = refusal("runtime.zip", &runtime);
    assert!(err.contains("FableExt itself"), "{err}");

    let choices = "<config><installSteps><installStep/></installSteps></config>";
    let fomod = [
        ("fomod/ModuleConfig.xml", choices),
        ("alpha/manifest.json", &mf),
    ];
    let err = refusal("choices.zip", &fomod);
    assert!(err.contains("installer with choices"), "{err}");

    // An installer without choices is fine.
    let plain = zip(
        &f.tmp.path().join("plain.zip"),
        &[
            ("fomod/ModuleConfig.xml", "<config/>"),
            ("alpha/manifest.json", &mf),
        ],
    );
    assert_eq!(InstallPlan::read(&plain, &f.mods).unwrap().mods().len(), 1);
}

#[test]
fn links_and_zip_bombs_are_refused() {
    let f = Fixture::new();
    let mf = manifest("alpha", "1.0.0", "");
    let archive = |name: &str, fill: &dyn Fn(&mut ZipWriter<File>)| {
        let path = f.tmp.path().join(name);
        let mut z = ZipWriter::new(File::create(&path).unwrap());
        z.start_file("alpha/manifest.json", SimpleFileOptions::default())
            .unwrap();
        z.write_all(mf.as_bytes()).unwrap();
        fill(&mut z);
        z.finish().unwrap();
        InstallPlan::read(&path, &f.mods).unwrap_err()
    };
    let err = archive("link.zip", &|z| {
        z.add_symlink("alpha/data", "../../secret", SimpleFileOptions::default())
            .unwrap();
    });
    assert!(err.contains("is a link"), "{err}");
    let err = archive("bomb.zip", &|z| {
        z.start_file("alpha/zeros.bin", SimpleFileOptions::default())
            .unwrap();
        let block = vec![0u8; 1024 * 1024];
        for _ in 0..65 {
            z.write_all(&block).unwrap();
        }
    });
    assert!(err.contains("zip bomb"), "{err}");
    assert!(f.entries().is_empty());
}

/// Windows keeps a loaded DLL from being written to; the exclusive handle stands in for that.
#[cfg(windows)]
#[test]
fn nothing_is_installed_or_removed_while_the_game_runs() {
    use std::os::windows::fs::OpenOptionsExt;

    use fablex_cli::mod_library::refuse_while_game_runs;

    let f = Fixture::new();
    fs::create_dir_all(f.mods.join("_bin")).unwrap();
    let core = f.mods.join("_bin/fablex_core.dll");
    fs::write(&core, "MZ").unwrap();
    refuse_while_game_runs(&f.mods).unwrap();
    let loaded = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&core)
        .unwrap();
    let err = refuse_while_game_runs(&f.mods).unwrap_err();
    assert!(err.contains("the game is running"), "{err}");
    drop(loaded);
    refuse_while_game_runs(&f.mods).unwrap();
}

#[test]
fn a_new_mod_joins_an_existing_load_order_and_is_checked_with_it() {
    let f = Fixture::new();
    f.install("alpha", "1.0.0", "");
    let order = f.mods.join("fablex_load_order.json");
    fs::write(
        &order,
        r#"{"schema_version":1,"generated_by":"cli","generated_at":"2026-12-23T00:00:00Z","mods":[{"mod_id":"alpha","enabled":true,"priority":0}]}"#,
    )
    .unwrap();
    f.install("beta", "1.0.0", "");
    assert_eq!(f.state("beta"), ModState::On);
    assert_eq!(f.state("alpha"), ModState::On);

    let needy = f.mod_zip("gamma", "1.0.0", r#","dependencies":{"missing":">=1.0.0"}"#);
    let staged = InstallPlan::read(&needy, &f.mods).unwrap().stage().unwrap();
    assert!(!staged.preview().is_empty(), "gamma needs a missing mod");
    drop(staged);
    assert_eq!(f.entries(), ["alpha", "beta", "fablex_load_order.json"]);

    fs::write(&order, "{ broken").unwrap();
    let ModState::Blocked { code, reason } = f.state("alpha") else {
        panic!("a broken load order stops every mod");
    };
    assert_eq!(code, "FX-E112");
    assert!(reason.contains("Delete it"), "{reason}");
}

#[test]
fn a_mod_unpacked_by_hand_under_another_name_is_not_installed_twice() {
    let f = Fixture::new();
    let by_hand = f.mods.join("alpha-1.0");
    fs::create_dir_all(&by_hand).unwrap();
    fs::write(
        by_hand.join("manifest.json"),
        manifest("alpha", "1.0.0", ""),
    )
    .unwrap();
    let err = InstallPlan::read(&f.mod_zip("alpha", "2.0.0", ""), &f.mods).unwrap_err();
    assert!(err.contains("'alpha-1.0'"), "{err}");
}

#[test]
fn other_archive_types_are_named() {
    let f = Fixture::new();
    for (head, kind) in [
        (&b"7z\xBC\xAF\x27\x1C.."[..], "7z"),
        (b"Rar!\x1A\x07..", "RAR"),
    ] {
        let source = f.tmp.path().join("mod.bin");
        fs::write(&source, head).unwrap();
        let err = InstallPlan::read(&source, &f.mods).unwrap_err();
        assert!(err.contains(kind) && err.contains("Unpack it"), "{err}");
    }
}

#[test]
fn the_newest_of_several_copies_loads_and_the_others_are_reported() {
    let f = Fixture::new();
    for (folder, version) in [
        ("alpha", "1.9.0"),
        ("alpha-1.10", "1.10.0"),
        ("old", "1.0.0"),
    ] {
        let dir = f.mods.join(folder);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("manifest.json"), manifest("alpha", version, "")).unwrap();
    }
    let on: Vec<String> = list_installed(&f.mods)
        .iter()
        .filter(|m| m.state == ModState::On)
        .map(|m| m.version.clone())
        .collect();
    assert_eq!(on, ["1.10.0"]);

    let report = check_json(&f.mods);
    assert_eq!(report["ok"], true);
    assert_eq!(report["load_order"], serde_json::json!(["alpha"]));
    assert!(report.get("switched_off").is_none(), "{report}");
    let d = &report["diagnostics"][0];
    assert_eq!(
        (&d["code"], &d["severity"]),
        (&"FX-E101".into(), &"warning".into())
    );
    let fix = d["how_to_fix"].as_str().unwrap();
    assert!(
        fix.contains("'alpha' (1.9.0)") && fix.contains("'old' (1.0.0)") && !fix.contains("1.10.0"),
        "{fix}"
    );
}

#[test]
fn check_json_says_which_mods_will_be_off_and_which_one_stays() {
    let f = Fixture::new();
    for (id, extra) in [
        ("alpha", ""),
        ("beta", r#","conflicts":{"alpha":"*"}"#),
        ("needy", r#","dependencies":{"beta":">=1.0.0"}"#),
    ] {
        let dir = f.mods.join(id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("manifest.json"), manifest(id, "1.0.0", extra)).unwrap();
    }
    let off = check_json(&f.mods)["switched_off"].clone();
    assert_eq!(off["beta"]["code"], "FX-E209", "{off}");
    assert_eq!(off["beta"]["kept"], "alpha");
    assert_eq!(off["needy"]["code"], "FX-E102");
    assert!(
        off["needy"].get("kept").is_none() && off.get("alpha").is_none(),
        "{off}"
    );

    // With the first mod switched off by the player, the others load.
    set_mod_enabled(&f.mods, "alpha", false).unwrap();
    assert!(check_json(&f.mods).get("switched_off").is_none());
}

fn check_json(mods: &Path) -> serde_json::Value {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_fablex"))
        .arg("check")
        .arg(mods)
        .arg("--json")
        .output()
        .unwrap();
    serde_json::from_slice(&out.stdout).unwrap()
}
