//! `fablex dev --once` / `--stop` against a fake game folder.

use std::fs;
use std::path::Path;
use std::process::Command;

fn fablex() -> Command {
    Command::new(env!("CARGO_BIN_EXE_fablex"))
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn author_mod(root: &Path) -> std::path::PathBuf {
    let dir = root.join("src").join("my_mod");
    let abi = format!(
        "{}.{}",
        fablex_abi::FABLEX_ABI_MAJOR,
        fablex_abi::FABLEX_ABI_MINOR
    );
    write(
        &dir.join("manifest.json"),
        &format!(
            r#"{{"schema_version":1,"mod_id":"my_mod","name":"My Mod","version":"1.0.0","abi_version":"{abi}","tiers":{{"scripts":["scripts/init.lua"]}}}}"#
        ),
    );
    write(&dir.join("scripts/init.lua"), "fablex.log.info('hi')\n");
    write(&dir.join("scripts/util.lua"), "return {}\n");
    write(&dir.join("AGENTS.md"), "notes for an assistant\n");
    write(&dir.join("target/debug/junk.txt"), "build output\n");
    dir
}

#[test]
fn dev_once_copies_checks_and_turns_on_hot_reload_then_stop_undoes_it() {
    let tmp = tempfile::tempdir().unwrap();
    let game = tmp.path().join("game");
    let mods = game.join("FableExtMods");
    write(
        &mods.join("_config/fablex.toml"),
        "# player settings\n[boot]\nstage1_fallback_seconds = 30\n",
    );
    let src = author_mod(tmp.path());

    let out = fablex()
        .arg("dev")
        .arg(&src)
        .arg("--game")
        .arg(&game)
        .arg("--once")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let target = mods.join("my_mod");
    assert!(target.join("manifest.json").is_file());
    assert!(target.join("scripts/init.lua").is_file());
    assert!(target.join(".fablex-dev").is_file());
    assert!(
        !target.join("AGENTS.md").exists(),
        "same files as fablex pack"
    );
    assert!(!target.join("target").exists());
    let cfg = fs::read_to_string(mods.join("_config/fablex.toml")).unwrap();
    assert!(cfg.starts_with("# player settings\n[boot]"), "{cfg}");
    assert!(cfg.contains("[dev]\nhot_reload = true"), "{cfg}");

    // A deleted source file disappears from the copy on the next sync.
    assert!(target.join("scripts/util.lua").is_file());
    fs::remove_file(src.join("scripts/util.lua")).unwrap();
    write(&src.join("scripts/main.lua"), "return 1\n");
    let out = fablex()
        .args(["dev", "--once", "--game"])
        .arg(&game)
        .arg(&src)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!target.join("scripts/util.lua").exists());
    assert!(target.join("scripts/main.lua").exists());

    let out = fablex()
        .args(["dev", "--stop", "--game"])
        .arg(&game)
        .arg(&src)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!target.exists());
    let cfg = fs::read_to_string(mods.join("_config/fablex.toml")).unwrap();
    assert!(cfg.contains("hot_reload = false"), "{cfg}");
}

#[test]
fn dev_refuses_to_overwrite_an_installed_copy_without_replace() {
    let tmp = tempfile::tempdir().unwrap();
    let game = tmp.path().join("game");
    let mods = game.join("FableExtMods");
    write(&mods.join("my_mod/manifest.json"), "{}");
    let src = author_mod(tmp.path());

    let out = fablex()
        .args(["dev", "--once", "--game"])
        .arg(&game)
        .arg(&src)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--replace"));
    assert_eq!(
        fs::read_to_string(mods.join("my_mod/manifest.json")).unwrap(),
        "{}"
    );

    let out = fablex()
        .args(["dev", "--once", "--replace", "--game"])
        .arg(&game)
        .arg(&src)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(mods.join("my_mod/.fablex-dev").exists());
}

#[test]
fn dev_needs_an_installed_game() {
    let tmp = tempfile::tempdir().unwrap();
    let src = author_mod(tmp.path());
    let out = fablex()
        .args(["dev", "--once", "--game"])
        .arg(tmp.path().join("nowhere"))
        .arg(&src)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("no FableExtMods folder"));
}
