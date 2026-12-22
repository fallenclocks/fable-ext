//! Shared install, remove, switch and list code behind `fablex install` / `mods` and the
//! FableExt Mods desktop app.

use std::cell::RefCell;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use fablex_cli::mod_library::{
    delete_folder, list_installed, read_install_marker, remove_mod, set_mod_enabled, InstallPlan,
    ModState,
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
