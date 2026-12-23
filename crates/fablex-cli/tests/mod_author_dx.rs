//! Integration tests for PR 3 mod-author DX CLI workflows:
//! `fablex new` IDE scaffolding, `fablex sync-sdk`, `fablex test`, `fablex pack` with `fomod.toml`,
//! and `fablex conflicts`.

use std::fs;
use std::path::Path;
use std::process::Command;

fn fablex_bin() -> &'static str {
    env!("CARGO_BIN_EXE_fablex")
}

#[test]
fn scaffold_lua_includes_ide_files_and_passes_fablex_test_and_sync_sdk() {
    let tmp = tempfile::tempdir().unwrap();
    let out = Command::new(fablex_bin())
        .args(["new", "meadow_mod", "--lang", "lua", "--dir"])
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "fablex new failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let mod_dir = tmp.path().join("meadow_mod");
    assert!(mod_dir
        .join(".fablex/schemas/manifest.schema.json")
        .is_file());
    assert!(mod_dir.join(".fablex/schemas/patch.schema.json").is_file());
    assert!(mod_dir.join(".vscode/settings.json").is_file());
    assert!(mod_dir.join(".vscode/tasks.json").is_file());
    assert!(mod_dir.join("tests/smoke.test.lua").is_file());

    let mf: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(mod_dir.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(mf["$schema"], "./.fablex/schemas/manifest.schema.json");

    // Starter unit test passes out of the box.
    let test_out = Command::new(fablex_bin())
        .args(["test", "--json"])
        .arg(&mod_dir)
        .output()
        .unwrap();
    assert!(
        test_out.status.success(),
        "fablex test failed: stdout={} stderr={}",
        String::from_utf8_lossy(&test_out.stdout),
        String::from_utf8_lossy(&test_out.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&test_out.stdout).unwrap();
    assert_eq!(report["schema"], "fablex.test/1");
    assert_eq!(report["passed"], true);
    assert_eq!(report["passed_cases"], 2);

    // sync-sdk refreshes schemas, Lua stubs, and optional native headers.
    let sync_out = Command::new(fablex_bin())
        .args(["sync-sdk", "--native", "--json"])
        .arg(&mod_dir)
        .output()
        .unwrap();
    assert!(
        sync_out.status.success(),
        "fablex sync-sdk failed: {}",
        String::from_utf8_lossy(&sync_out.stderr)
    );
    let sync_json: serde_json::Value = serde_json::from_slice(&sync_out.stdout).unwrap();
    assert_eq!(sync_json["schema"], "fablex.sync-sdk/1");
    assert_eq!(sync_json["ok"], true);
    assert!(mod_dir.join("include/fablex_sdk.h").is_file());
    assert!(mod_dir.join("include/fablex.hpp").is_file());
}

#[test]
fn scaffold_asset_includes_docs_schemas_and_vscode_config() {
    let tmp = tempfile::tempdir().unwrap();
    let out = Command::new(fablex_bin())
        .args(["new", "market_tweak", "--tier", "asset", "--dir"])
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "fablex new --tier asset failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let mod_dir = tmp.path().join("market_tweak");
    for rel in [
        "README.md",
        "AGENTS.md",
        "CLAUDE.md",
        ".gitignore",
        ".vscode/settings.json",
        ".vscode/tasks.json",
        ".fablex/schemas/manifest.schema.json",
        ".fablex/schemas/patch.schema.json",
    ] {
        assert!(mod_dir.join(rel).is_file(), "missing {rel}");
    }
}

#[test]
fn flagship_guild_hud_toolkit_passes_test_and_compiles_fomod_toml_on_pack() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let example_dir = repo_root.join("examples/guild-hud-toolkit");

    let test_out = Command::new(fablex_bin())
        .args(["test", "--json"])
        .arg(&example_dir)
        .output()
        .unwrap();
    assert!(
        test_out.status.success(),
        "flagship fablex test failed: stdout={} stderr={}",
        String::from_utf8_lossy(&test_out.stdout),
        String::from_utf8_lossy(&test_out.stderr)
    );
    let test_json: serde_json::Value = serde_json::from_slice(&test_out.stdout).unwrap();
    assert_eq!(test_json["passed"], true);
    assert_eq!(test_json["passed_cases"], 3);

    let tmp = tempfile::tempdir().unwrap();
    let zip_path = tmp.path().join("guild_hud_toolkit.zip");
    let pack_out = Command::new(fablex_bin())
        .args(["pack", "--json", "--out"])
        .arg(&zip_path)
        .arg(&example_dir)
        .output()
        .unwrap();
    assert!(
        pack_out.status.success(),
        "flagship fablex pack failed: stdout={} stderr={}",
        String::from_utf8_lossy(&pack_out.stdout),
        String::from_utf8_lossy(&pack_out.stderr)
    );
    let pack_json: serde_json::Value = serde_json::from_slice(&pack_out.stdout).unwrap();
    assert_eq!(pack_json["ok"], true);
    assert_eq!(pack_json["fomod"], true);

    let file = fs::File::open(&zip_path).unwrap();
    let mut archive = zip::ZipArchive::new(file).unwrap();
    let names: Vec<String> = archive
        .file_names()
        .map(|r| r.unwrap().into_owned())
        .collect();
    assert!(names.contains(&"fomod/info.xml".to_owned()), "{names:?}");
    assert!(
        names.contains(&"fomod/ModuleConfig.xml".to_owned()),
        "{names:?}"
    );
    assert!(
        !names.iter().any(|n| n.ends_with("fomod.toml")),
        "fomod.toml should not be copied into the mod payload: {names:?}"
    );
    let mut cfg = String::new();
    std::io::Read::read_to_string(
        &mut archive.by_name("fomod/ModuleConfig.xml").unwrap(),
        &mut cfg,
    )
    .unwrap();
    assert!(cfg.contains("Optional Modules"), "{cfg}");
    assert!(cfg.contains("Include Bounty Multiplier Patch"), "{cfg}");
}

#[test]
fn conflicts_cli_reports_json_and_respects_fail_on_conflict() {
    let tmp = tempfile::tempdir().unwrap();
    let mod_a = tmp.path().join("alpha");
    let mod_b = tmp.path().join("beta");
    fs::create_dir_all(mod_a.join("assets/Media/Data")).unwrap();
    fs::create_dir_all(mod_b.join("assets/Media/Data")).unwrap();
    fs::write(
        mod_a.join("manifest.json"),
        r#"{"schema_version":1,"mod_id":"alpha","name":"Alpha","version":"1.0.0","tiers":{"assets":true}}"#,
    )
    .unwrap();
    fs::write(
        mod_b.join("manifest.json"),
        r#"{"schema_version":1,"mod_id":"beta","name":"Beta","version":"1.0.0","tiers":{"assets":true}}"#,
    )
    .unwrap();
    fs::write(mod_a.join("assets/Media/Data/Shared.bxml"), "a").unwrap();
    fs::write(mod_b.join("assets/Media/Data/Shared.bxml"), "b").unwrap();

    let out = Command::new(fablex_bin())
        .args(["conflicts", "--json", "--fail-on-conflict"])
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "expected non-zero exit with --fail-on-conflict"
    );
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["schema"], "fablex.conflicts/1");
    assert_eq!(report["has_conflicts"], true);
    assert_eq!(report["summary"]["vfs_overrides"], 1);
}

fn fablex(args: &[&str], dir: &Path) -> (bool, String) {
    let out = Command::new(fablex_bin())
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

#[test]
fn an_invalid_mod_id_comes_with_a_valid_one() {
    let tmp = tempfile::tempdir().unwrap();
    for (typed, suggested) in [
        ("My Mod", "my_mod"),
        ("MyMod", "mymod"),
        ("my.mod", "my_mod"),
        ("Better  Swords!", "better_swords"),
    ] {
        let (ok, text) = fablex(&["new", typed, "--lang", "lua"], tmp.path());
        assert!(!ok);
        assert!(text.contains(&format!("Try '{suggested}'")), "{text}");
        assert_eq!(text.matches("invalid mod_id").count(), 1, "{text}");
    }
    // Nothing usable is left of these, so no suggestion.
    for typed in ["a", "___"] {
        let (ok, text) = fablex(&["new", typed, "--lang", "lua"], tmp.path());
        assert!(!ok);
        assert!(!text.contains("Try '"), "{text}");
    }
}

#[test]
fn check_warns_when_a_patch_targets_the_mods_own_assets_folder() {
    let tmp = tempfile::tempdir().unwrap();
    assert!(fablex(&["new", "prices", "--tier", "asset"], tmp.path()).0);
    let patch = tmp.path().join("prices/patches/sample.patch.json");
    let raw = fs::read_to_string(&patch).unwrap();
    fs::write(
        &patch,
        raw.replace(
            "\"Media/Data/Sample.bxml\"",
            "\"assets/Media/Data/Sample.bxml\"",
        ),
    )
    .unwrap();
    let (_, text) = fablex(&["check", "prices"], tmp.path());
    assert!(
        text.contains("Set \"target\" to \"Media/Data/Sample.bxml\""),
        "{text}"
    );
}

#[test]
fn check_names_the_wrong_word_in_a_setting() {
    let tmp = tempfile::tempdir().unwrap();
    assert!(fablex(&["new", "menu", "--lang", "lua"], tmp.path()).0);
    let dir = tmp.path().join("menu");
    fs::write(dir.join("config.defaults.toml"), "bonus = 5\n").unwrap();
    fs::write(
        dir.join("config.ui.toml"),
        r#"schema_version = 1
[[pages]]
id = "general"
label = "General"
[[pages.sections]]
id = "basics"
label = "Basics"
[[pages.sections.settings]]
type = "slider"
key = "bonus"
label = "Bonus"
"#,
    )
    .unwrap();
    let (ok, text) = fablex(&["check", "menu"], tmp.path());
    assert!(!ok);
    assert!(text.contains("unknown variant `slider`"), "{text}");
    assert!(!text.contains("oneOf"), "{text}");
}

#[test]
fn check_and_run_name_callbacks_that_never_run() {
    let tmp = tempfile::tempdir().unwrap();
    assert!(fablex(&["new", "names", "--lang", "lua"], tmp.path()).0);
    fs::write(
        tmp.path().join("names/scripts/init.lua"),
        "function OnWorldReady() end\nlocal function on_tick(dt) end\n",
    )
    .unwrap();
    let (ok, text) = fablex(&["check", "names"], tmp.path());
    assert!(ok, "a warning only: {text}");
    assert_eq!(text.matches("[FX-W415 warning]").count(), 2, "{text}");
    assert!(text.contains("Rename it to 'on_world_ready'"), "{text}");
    assert!(
        text.contains("Remove 'local' in front of 'on_tick'"),
        "{text}"
    );
}

#[test]
fn pack_refuses_a_file_that_is_no_dll() {
    let tmp = tempfile::tempdir().unwrap();
    assert!(fablex(&["new", "native", "--lang", "cpp"], tmp.path()).0);
    let plugins = tmp.path().join("native/plugins");
    fs::create_dir_all(&plugins).unwrap();
    let dll = plugins.join("native.dll");
    let mut other_machine = fablex_scene::dll_deps::build_synthetic_pe64_with_imports(&[]);
    let pe = u32::from_le_bytes(other_machine[0x3c..0x40].try_into().unwrap()) as usize;
    other_machine[pe + 4..pe + 6].copy_from_slice(&0x014c_u16.to_le_bytes());
    for (bytes, reason) in [
        (b"just text".to_vec(), "it is not a Windows DLL"),
        (other_machine, "it is a 32-bit DLL"),
    ] {
        fs::write(&dll, bytes).unwrap();
        for command in ["pack", "check"] {
            let (ok, text) = fablex(&[command, "native"], tmp.path());
            assert!(!ok && text.contains(reason), "{command}: {text}");
        }
    }
    assert!(!tmp.path().join("native.zip").exists());
}

#[test]
fn pack_warns_about_leftovers_and_an_old_plugin() {
    let tmp = tempfile::tempdir().unwrap();
    assert!(fablex(&["new", "prices", "--tier", "asset"], tmp.path()).0);
    fs::write(tmp.path().join("prices/assets/sword.PNG"), "x").unwrap();
    let (ok, text) = fablex(&["pack", "prices"], tmp.path());
    assert!(ok, "{text}");
    for expected in [
        "The author is still 'FableExt Mod Author'",
        "The sample file from `fablex new` is still in the mod",
        "The sample patch from `fablex new` is still in the mod",
        "The game cannot load '.PNG' files",
    ] {
        assert!(text.contains(expected), "{expected}: {text}");
    }

    assert!(fablex(&["new", "native", "--lang", "cpp"], tmp.path()).0);
    let dir = tmp.path().join("native");
    let packed = dir.join("plugins/native.dll");
    let built = dir.join("build/Release/native.dll");
    fs::create_dir_all(packed.parent().unwrap()).unwrap();
    fs::create_dir_all(built.parent().unwrap()).unwrap();
    let dll = |imports: &[&str]| fablex_scene::dll_deps::build_synthetic_pe64_with_imports(imports);
    fs::write(&packed, dll(&[])).unwrap();
    fs::write(&built, dll(&["KERNEL32.dll"])).unwrap();
    let hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    let set_time = |file: &std::path::Path, time| {
        fs::File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(time)
            .unwrap();
    };
    set_time(&packed, hour_ago);
    let (ok, text) = fablex(&["pack", "native"], tmp.path());
    assert!(ok, "{text}");
    assert!(text.contains("is older than your last build"), "{text}");

    // The same build, copied with an older time, is fine.
    fs::write(&packed, dll(&["KERNEL32.dll"])).unwrap();
    set_time(&packed, hour_ago);
    let (_, text) = fablex(&["pack", "native"], tmp.path());
    assert!(!text.contains("is older than"), "{text}");
}
