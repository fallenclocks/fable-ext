//! Accessibility-tree (`egui_kittest`) UI tests and no-network dependency guard for
//! `FableExt Mods.exe` (`#287`).

#![cfg(windows)]

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;
use fablex_install::{
    acquire_running_lock, commit_install, load_mods_state, prepare_install, ArchiveLimits,
    CommitOptions,
};
use fablex_mods_app::{install_windows_fonts, AppPlatform, ModsApp};
use tempfile::TempDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

#[derive(Debug, Default)]
struct MockPlatform {
    next_archive: Option<PathBuf>,
    next_folder: Option<PathBuf>,
    opened_paths: Vec<PathBuf>,
}

impl AppPlatform for MockPlatform {
    fn pick_mod_archive(&mut self) -> Option<PathBuf> {
        self.next_archive.take()
    }

    fn pick_mod_folder(&mut self) -> Option<PathBuf> {
        self.next_folder.take()
    }

    fn open_local_path(&mut self, path: &Path) -> Result<(), String> {
        self.opened_paths.push(path.to_path_buf());
        Ok(())
    }
}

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

fn build_mod_zip(path: &Path, mod_id: &str, name: &str, version: &str) {
    let file = File::create(path).unwrap();
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    zip.start_file(format!("{mod_id}/manifest.json"), opts)
        .unwrap();
    zip.write_all(sample_manifest(mod_id, name, version).as_bytes())
        .unwrap();
    zip.finish().unwrap();
}

fn make_harness(game_dir: PathBuf, platform: MockPlatform) -> Harness<'static, ModsApp> {
    let mut app = ModsApp::new(Some(game_dir), Vec::new(), Box::new(platform));
    app.set_auto_refresh(false);
    Harness::builder()
        .with_size(egui::Vec2::new(960.0, 620.0))
        .with_context_setup(install_windows_fonts)
        .build_ui_state(|ui, app| app.render(ui), app)
}

#[test]
fn mod_list_switch_unmanaged_guard_and_confirm_install_via_accessibility_tree() {
    let tmp = TempDir::new().unwrap();
    let game_dir = tmp.path().join("Fable");
    let mods_dir = game_dir.join("FableExtMods");
    fs::create_dir_all(&mods_dir).unwrap();

    // 1. Install one managed mod via fablex-install.
    let alpha_zip = tmp.path().join("alpha.zip");
    build_mod_zip(&alpha_zip, "mod_alpha", "Alpha Mod", "1.0.0");
    let plan = prepare_install(&mods_dir, &alpha_zip, &ArchiveLimits::default()).unwrap();
    commit_install(plan, CommitOptions::default()).unwrap();

    // 2. Place one unmanaged (hand-copied) mod without `.fablex-install.json`.
    let manual_dir = mods_dir.join("manual_mod");
    fs::create_dir_all(&manual_dir).unwrap();
    fs::write(
        manual_dir.join("manifest.json"),
        sample_manifest("manual_mod", "Manual Mod", "1.0.0"),
    )
    .unwrap();

    // 3. Prepare a second zip to install through the UI confirm flow.
    let beta_zip = tmp.path().join("beta.zip");
    build_mod_zip(&beta_zip, "mod_beta", "Beta Mod", "2.0.0");

    let platform = MockPlatform {
        next_archive: Some(beta_zip),
        ..Default::default()
    };

    let mut harness = make_harness(game_dir.clone(), platform);
    harness.run();

    // Both mods appear in the accessibility tree by name.
    let alpha_switch = harness.get_by_label("Alpha Mod (mod_alpha)");
    assert!(!alpha_switch.accesskit_node().is_disabled());
    let _manual_switch = harness.get_by_label("Manual Mod (manual_mod)");

    // Managed mod's Remove button is enabled; unmanaged mod's Remove button is DISABLED.
    let alpha_remove = harness.get_by_label("Remove mod_alpha");
    assert!(!alpha_remove.accesskit_node().is_disabled());
    let manual_remove = harness.get_by_label("Remove manual_mod");
    assert!(
        manual_remove.accesskit_node().is_disabled(),
        "unmanaged mod without .fablex-install.json must not be removable"
    );

    // Click Alpha Mod switch -> writes `off: ["mod_alpha"]` to `_config/fablex_mods.json`.
    harness.get_by_label("Alpha Mod (mod_alpha)").click();
    harness.run();
    let (state, warn) = load_mods_state(&mods_dir);
    assert!(warn.is_none());
    assert!(
        state.off.contains("mod_alpha"),
        "clicking switch must persist mod_alpha to off list"
    );

    // Install flow: click "Install mod…" -> Confirm modal opens -> NOT installed yet!
    harness.get_by_label("Install mod…").click();
    harness.run();
    assert!(
        !mods_dir.join("mod_beta").exists(),
        "mod_beta must not be installed before clicking Confirm install"
    );
    let confirm_btn = harness.get_by_label("Confirm install");
    assert!(!confirm_btn.accesskit_node().is_disabled());

    // Confirm install -> mod_beta is installed and appears in the list!
    harness.get_by_label("Confirm install").click();
    harness.run();
    assert!(
        mods_dir.join("mod_beta/manifest.json").is_file(),
        "mod_beta must be installed after confirming"
    );
    let _beta_switch = harness.get_by_label("Beta Mod (mod_beta)");
}

#[test]
fn running_lock_banner_disables_install_and_remove_while_keeping_switches_enabled() {
    let tmp = TempDir::new().unwrap();
    let game_dir = tmp.path().join("Fable");
    let mods_dir = game_dir.join("FableExtMods");
    fs::create_dir_all(&mods_dir).unwrap();

    let alpha_zip = tmp.path().join("alpha.zip");
    build_mod_zip(&alpha_zip, "mod_alpha", "Alpha Mod", "1.0.0");
    let plan = prepare_install(&mods_dir, &alpha_zip, &ArchiveLimits::default()).unwrap();
    commit_install(plan, CommitOptions::default()).unwrap();

    // Hold `_runtime/running.lock` simulating a running game.
    let _lock = acquire_running_lock(&mods_dir).expect("acquire running.lock");

    let mut harness = make_harness(game_dir, MockPlatform::default());
    harness.run();

    // Banner text is present in the accessibility tree.
    let _banner = harness.get_by_label_contains("The game is running.");

    // Install and Remove buttons are disabled while the lock is held.
    assert!(harness
        .get_by_label("Install mod…")
        .accesskit_node()
        .is_disabled());
    assert!(harness
        .get_by_label("Install folder…")
        .accesskit_node()
        .is_disabled());
    assert!(harness
        .get_by_label("Remove mod_alpha")
        .accesskit_node()
        .is_disabled());

    // Switches STILL work while the game is running!
    let switch = harness.get_by_label("Alpha Mod (mod_alpha)");
    assert!(!switch.accesskit_node().is_disabled());
    switch.click();
    harness.run();
    let (state, _) = load_mods_state(&mods_dir);
    assert!(state.off.contains("mod_alpha"));
}

#[test]
fn no_http_or_tls_dependencies_in_fablex_mods_app() {
    let output = std::process::Command::new("cargo")
        .args(["tree", "-p", "fablex-mods-app", "--edges", "normal"])
        .output()
        .expect("run cargo tree");
    assert!(
        output.status.success(),
        "cargo tree failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let tree = String::from_utf8_lossy(&output.stdout);
    let forbidden = [
        "reqwest",
        "ureq",
        "hyper",
        "rustls",
        "native-tls",
        "openssl",
        "winhttp",
        "curl",
        "surf",
        "isahc",
        "attohttpc",
    ];
    for crate_name in forbidden {
        let needle = format!("{crate_name} v");
        assert!(
            !tree.contains(&needle),
            "fablex-mods-app must never pull network/HTTP/TLS crate '{crate_name}'"
        );
    }
}
