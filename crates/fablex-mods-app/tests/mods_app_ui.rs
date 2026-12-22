//! Drives the window through its accessibility tree, so every control is also checked to have a
//! name a screen reader can use. The last tests cover the Windows calls and start the real program.

#![cfg(windows)]

use std::cell::RefCell;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, Instant};

use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;
use fablex_cli::mod_library::{delete_folder, InstallPlan};
use fablex_mods_app::app::{AppPlatform, ModsApp};
use fablex_mods_app::win_shell::{install_windows_fonts, is_game_running, recycle};
use tempfile::TempDir;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

#[derive(Debug, Default)]
struct Shell {
    archive: Option<PathBuf>,
    opened: Vec<PathBuf>,
    recycled: Vec<PathBuf>,
    running: bool,
}

#[derive(Debug, Default, Clone)]
struct FakePlatform(Rc<RefCell<Shell>>);

impl AppPlatform for FakePlatform {
    fn pick_mod_archive(&mut self) -> Option<PathBuf> {
        self.0.borrow_mut().archive.take()
    }
    fn pick_mod_folder(&mut self) -> Option<PathBuf> {
        None
    }
    fn open_local_path(&mut self, path: &Path) -> Result<(), String> {
        self.0.borrow_mut().opened.push(path.to_path_buf());
        Ok(())
    }
    fn is_game_running(&self, _mods_dir: &Path) -> bool {
        self.0.borrow().running
    }
    fn recycle(&self, path: &Path) -> Result<(), String> {
        self.0.borrow_mut().recycled.push(path.to_path_buf());
        delete_folder(path)
    }
}

struct Fixture {
    tmp: TempDir,
    game: PathBuf,
    mods: PathBuf,
    shell: FakePlatform,
}

impl Fixture {
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let game = tmp.path().join("Fable");
        let mods = game.join("FableExtMods");
        fs::create_dir_all(mods.join("_bin")).unwrap();
        fs::write(mods.join("_bin/fablex_core.dll"), "").unwrap();
        Self {
            tmp,
            game,
            mods,
            shell: FakePlatform::default(),
        }
    }

    fn zip(&self, id: &str, version: &str, extra: &str) -> PathBuf {
        let path = self.tmp.path().join(format!("{id}-{version}.zip"));
        let mut z = ZipWriter::new(File::create(&path).unwrap());
        z.start_file(format!("{id}/manifest.json"), SimpleFileOptions::default())
            .unwrap();
        write!(
            z,
            r#"{{"schema_version":1,"mod_id":"{id}","name":"Mod {id}","version":"{version}"{extra}}}"#
        )
        .unwrap();
        z.finish().unwrap();
        path
    }

    fn install(&self, id: &str) {
        InstallPlan::read(&self.zip(id, "1.0.0", ""), &self.mods)
            .unwrap()
            .stage()
            .unwrap()
            .commit(&delete_folder)
            .unwrap();
    }

    fn open(&self) -> Harness<'static, ModsApp> {
        let app = ModsApp::new(
            Some(self.game.clone()),
            Vec::new(),
            Box::new(self.shell.clone()),
        );
        let mut harness = Harness::builder()
            .with_size(egui::Vec2::new(960.0, 620.0))
            .with_context_setup(install_windows_fonts)
            .build_ui_state(|ui, app: &mut ModsApp| app.render(ui), app);
        settle(&mut harness);
        harness
    }
}

fn settle(h: &mut Harness<'static, ModsApp>) {
    h.step();
    h.state_mut().finish_jobs();
    h.run();
}

fn click(h: &mut Harness<'static, ModsApp>, label: &str) {
    h.get_by_label(label).click();
    settle(h);
}

fn disabled(h: &Harness<'static, ModsApp>, label: &str) -> bool {
    h.get_by_label(label).accesskit_node().is_disabled()
}

#[test]
fn switching_writes_the_list_the_game_reads() {
    let f = Fixture::new();
    f.install("alpha");
    let mut h = f.open();
    click(&mut h, "Mod alpha (alpha)");
    let list = fs::read_to_string(f.mods.join("_config/disabled_mods.toml")).unwrap();
    assert!(list.contains("\"alpha\""), "{list}");
    h.get_by_label_contains("Mod alpha is off from the next game start.");
    click(&mut h, "Mod alpha (alpha)");
    let list = fs::read_to_string(f.mods.join("_config/disabled_mods.toml")).unwrap();
    assert!(!list.contains("\"alpha\""), "{list}");
}

#[test]
fn install_asks_first_and_cancel_leaves_nothing_behind() {
    let f = Fixture::new();
    let mut h = f.open();
    let zip = f.zip(
        "alpha",
        "1.0.0",
        r#","dependencies":{"gone":"*"},"tiers":{"plugins":["plugins/a.dll"]}"#,
    );
    for confirm in [false, true] {
        f.shell.0.borrow_mut().archive = Some(zip.clone());
        click(&mut h, "Install mod…");
        assert!(!f.mods.join("alpha").exists());
        h.get_by_label("Version 1.0.0");
        h.get_by_label_contains("Contains native code");
        h.get_by_label_contains("(FX-E102)");
        if confirm {
            click(&mut h, "Confirm install");
        } else {
            click(&mut h, "Cancel install");
            let left = fs::read_dir(&f.mods).unwrap().count();
            assert_eq!(left, 1, "only _bin is left");
        }
    }
    assert!(f.mods.join("alpha/manifest.json").is_file());
    h.get_by_label("Installed Mod alpha 1.0.0.");
}

#[test]
fn an_update_shows_both_versions_and_recycles_the_old_folder() {
    let f = Fixture::new();
    f.install("alpha");
    let mut h = f.open();
    f.shell.0.borrow_mut().archive = Some(f.zip("alpha", "2.0.0", ""));
    click(&mut h, "Install mod…");
    h.get_by_label("Replaces version 1.0.0 with 2.0.0");
    click(&mut h, "Confirm install");
    h.get_by_label("2.0.0");
    assert_eq!(f.shell.0.borrow().recycled.len(), 1);
}

#[test]
fn mods_from_elsewhere_can_be_switched_but_not_removed_or_replaced() {
    let f = Fixture::new();
    f.install("alpha");
    fs::remove_file(f.mods.join("alpha/.fablex-install.json")).unwrap();
    let mut h = f.open();
    assert!(!disabled(&h, "Mod alpha (alpha)"));
    assert!(disabled(&h, "Remove alpha"));
    f.shell.0.borrow_mut().archive = Some(f.zip("alpha", "2.0.0", ""));
    click(&mut h, "Install mod…");
    assert!(disabled(&h, "Confirm install"));
    h.get_by_label_contains("not by this app: Mod alpha");
}

#[test]
fn removing_asks_first_and_uses_the_recycle_bin() {
    let f = Fixture::new();
    f.install("alpha");
    let mut h = f.open();
    click(&mut h, "Remove alpha");
    click(&mut h, "Cancel remove");
    assert!(f.mods.join("alpha").exists());
    click(&mut h, "Remove alpha");
    click(&mut h, "Confirm remove");
    assert!(!f.mods.join("alpha").exists());
    assert_eq!(f.shell.0.borrow().recycled, [f.mods.join("alpha")]);
}

#[test]
fn while_the_game_runs_only_switches_work() {
    let f = Fixture::new();
    f.install("alpha");
    f.shell.0.borrow_mut().running = true;
    let mut h = f.open();
    h.get_by_label_contains("The game is running.");
    for label in ["Install mod…", "Install folder…", "Remove alpha"] {
        assert!(disabled(&h, label), "{label}");
    }
    click(&mut h, "Mod alpha (alpha)");
    assert!(f.mods.join("_config/disabled_mods.toml").is_file());

    // The game starts while the question is open.
    f.shell.0.borrow_mut().running = false;
    click(&mut h, "Refresh");
    f.shell.0.borrow_mut().archive = Some(f.zip("beta", "1.0.0", ""));
    click(&mut h, "Install mod…");
    f.shell.0.borrow_mut().running = true;
    click(&mut h, "Confirm install");
    assert!(!f.mods.join("beta").exists());
    h.get_by_label("Close the game before you install mods.");
}

#[test]
fn unreadable_sources_and_missing_folders_are_explained() {
    let f = Fixture::new();
    let rar = f.tmp.path().join("mod.rar");
    fs::write(&rar, "x").unwrap();
    let mut h = f.open();
    f.shell.0.borrow_mut().archive = Some(rar);
    click(&mut h, "Install mod…");
    h.get_by_label_contains("cannot open .rar files");

    fs::remove_file(f.mods.join("_bin/fablex_core.dll")).unwrap();
    click(&mut h, "Refresh");
    h.get_by_label_contains("FableExt itself is not installed in this folder");

    let app = ModsApp::new(None, Vec::new(), Box::new(f.shell.clone()));
    let mut h = Harness::builder()
        .with_context_setup(install_windows_fonts)
        .build_ui_state(|ui, app: &mut ModsApp| app.render(ui), app);
    settle(&mut h);
    h.get_by_label("Game folder not found");
    assert!(disabled(&h, "Install mod…"));
}

#[test]
fn doctor_report_and_folder_buttons_work() {
    let f = Fixture::new();
    let mut h = f.open();
    click(&mut h, "Run doctor");
    h.get_by_label_contains("FableExt doctor");
    click(&mut h, "Close report");
    click(&mut h, "Open mods folder");
    click(&mut h, "Open log");
    let opened = f.shell.0.borrow().opened.clone();
    assert_eq!(
        opened,
        [f.mods.clone(), f.mods.join("_runtime/logs/fablex.jsonl")]
    );
}

#[test]
fn a_loaded_runtime_dll_means_the_game_is_running() {
    let tmp = TempDir::new().unwrap();
    let core = tmp.path().join("_bin/fablex_core.dll");
    assert!(!is_game_running(tmp.path()), "no FableExt at all");
    fs::create_dir_all(core.parent().unwrap()).unwrap();
    let system = PathBuf::from(std::env::var_os("WINDIR").unwrap()).join("System32/version.dll");
    fs::copy(system, &core).unwrap();
    assert!(!is_game_running(tmp.path()));
    #[allow(unsafe_code)]
    // SAFETY: A copy of a Windows DLL without start-up side effects.
    let loaded = unsafe { libloading::Library::new(&core) }.unwrap();
    assert!(is_game_running(tmp.path()));
    drop(loaded);
    assert!(!is_game_running(tmp.path()));
}

#[test]
fn recycling_removes_the_folder() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join("mod with ünïcode");
    fs::create_dir_all(dir.join("scripts")).unwrap();
    fs::write(dir.join("scripts/main.lua"), "").unwrap();
    recycle(&dir).unwrap();
    assert!(!dir.exists());
    assert!(recycle(&dir).is_err(), "a missing folder is an error");
}

#[test]
fn no_network_code_is_linked() {
    let out = Command::new(env!("CARGO"))
        .args(["tree", "-p", "fablex-mods-app", "--edges", "normal"])
        .args(["--prefix", "none", "--format", "{p}"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let tree = String::from_utf8(out.stdout).unwrap();
    assert!(tree.contains("egui"), "the tree covers the real app");
    for krate in [
        "reqwest",
        "ureq",
        "hyper",
        "rustls",
        "native-tls",
        "openssl",
        "curl",
        "isahc",
        "socket2",
        "tokio",
    ] {
        assert!(
            !tree.lines().any(|l| l.split(' ').next() == Some(krate)),
            "{krate} is linked into the app"
        );
    }
}

/// Starts the real program and waits for its window, which only opens once DirectX 12 works.
#[test]
fn the_real_program_opens_its_window() {
    let f = Fixture::new();
    let mut child = Command::new(env!("CARGO_BIN_EXE_fablex-mods"))
        .arg("--game-dir")
        .arg(&f.game)
        .spawn()
        .unwrap();
    let started = Instant::now();
    let mut title = String::new();
    while started.elapsed() < Duration::from_secs(60) && title != "FableExt Mods" {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("the program ended early: {status}");
        }
        std::thread::sleep(Duration::from_millis(500));
        let script = format!("(Get-Process -Id {}).MainWindowTitle", child.id());
        let out = Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .output()
            .unwrap();
        title = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    }
    std::thread::sleep(Duration::from_secs(2));
    let ended = child.try_wait().unwrap();
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(title, "FableExt Mods");
    assert!(ended.is_none(), "the program ended early: {ended:?}");
}
