//! Mods and installs in awkward or hostile places: non-ASCII and very long install paths,
//! links that point out of a mod, and link loops.

use std::fs;
use std::path::{Path, PathBuf};

use fablex_cli::commands::check::{collect_files_sorted, run_check_pipeline};

fn examples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples")
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let dst = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &dst);
        } else {
            fs::copy(entry.path(), dst).unwrap();
        }
    }
}

/// A Windows user name with accents and CJK, and a game folder deep enough that the full
/// path of a mod's asset is well past the old 260-character limit.
#[test]
fn non_ascii_and_long_install_paths_check_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    let mut mods = tmp.path().join("Users").join("José Müller 用户");
    for i in 0..3 {
        mods = mods.join(format!("SteamLibrary-{i}-{}", "x".repeat(60)));
    }
    let mods = mods.join("Fable").join("FableExtMods");
    for name in ["bxml-economy-rebalance", "lua-npc-inspector"] {
        copy_dir(&examples().join(name), &mods.join(name));
    }
    let deepest = collect_files_sorted(&mods)
        .into_iter()
        .map(|p| p.as_os_str().len())
        .max()
        .unwrap();
    assert!(deepest > 300, "test path is not long enough: {deepest}");

    let report = run_check_pipeline(&mods, None, None, false).unwrap();
    assert!(
        report.ok,
        "check failed under {}: {:#?}",
        mods.display(),
        report.diagnostics
    );
    assert_eq!(report.load_order.len(), 2, "{:?}", report.load_order);
}

#[cfg(unix)]
#[test]
fn links_in_a_mod_are_not_followed() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().unwrap();
    let outside = tmp.path().join("private");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("secret.txt"), b"not for mods").unwrap();

    let mods = tmp.path().join("FableExtMods");
    let mod_dir = mods.join("bxml-economy-rebalance");
    copy_dir(&examples().join("bxml-economy-rebalance"), &mod_dir);
    // A link out of the mod, and a link back to the mod's own folder (a loop).
    symlink(&outside, mod_dir.join("assets/Media/escape")).unwrap();
    symlink(&mod_dir, mod_dir.join("assets/Media/loop")).unwrap();
    symlink(
        outside.join("secret.txt"),
        mod_dir.join("assets/Media/secret.txt"),
    )
    .unwrap();

    let files = collect_files_sorted(&mod_dir);
    assert!(
        files
            .iter()
            .all(|p| !p.to_string_lossy().contains("secret")
                && !p.to_string_lossy().contains("loop")),
        "followed a link: {files:#?}"
    );

    let report = run_check_pipeline(&mods, None, None, false).unwrap();
    assert!(report.ok, "{:#?}", report.diagnostics);
}
