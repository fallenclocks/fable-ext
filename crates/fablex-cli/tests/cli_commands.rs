//! End-to-end integration tests exercising all five `fablex` CLI subcommands
//! (`new`, `check`, `inspect`, `pack`, `codegen`).

#![forbid(unsafe_code)]

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::Command;

use fablex_formats::{BxmlDocument, BxmlNode};
use tempfile::TempDir;
use zip::ZipArchive;

fn fablex_exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_fablex"))
}

fn make_sample_bxml_bytes() -> Vec<u8> {
    let root = BxmlNode::new("Items").with_child(
        BxmlNode::new("Weapon")
            .with_attr("id", "sword_iron")
            .with_attr("base_damage", "25"),
    );
    BxmlDocument::new(root)
        .to_bytes()
        .expect("serialize sample bxml")
}

#[test]
fn cli_new_check_pack_roundtrip_all_tiers() {
    let tmp = TempDir::new().expect("tempdir");
    let mods_dir = tmp.path().join("mods");
    fs::create_dir_all(&mods_dir).expect("mkdir mods");

    for (mod_id, tier) in [
        ("asset_demo", "asset"),
        ("script_demo", "script"),
        ("native_demo", "native"),
    ] {
        let out = Command::new(fablex_exe())
            .args(["new", mod_id, "--tier", tier, "--dir"])
            .arg(&mods_dir)
            .output()
            .expect("run fablex new");
        assert!(
            out.status.success(),
            "fablex new {mod_id} ({tier}) failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // Check all three mods together with --json
    let chk = Command::new(fablex_exe())
        .args(["check"])
        .arg(&mods_dir)
        .arg("--json")
        .output()
        .expect("run fablex check --json");
    assert!(
        chk.status.success(),
        "fablex check --json failed: {}",
        String::from_utf8_lossy(&chk.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&chk.stdout).expect("stdout must be pure JSON");
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["ok"], true);
    assert_eq!(report["summary"]["errors"], 0);

    // Pack asset_demo with --fomod
    let zip_path = tmp.path().join("asset_demo.zip");
    let pack = Command::new(fablex_exe())
        .args(["pack"])
        .arg(mods_dir.join("asset_demo"))
        .arg("--fomod")
        .arg("--out")
        .arg(&zip_path)
        .output()
        .expect("run fablex pack");
    assert!(
        pack.status.success(),
        "fablex pack failed: {}",
        String::from_utf8_lossy(&pack.stderr)
    );
    assert!(zip_path.is_file());

    let f = File::open(&zip_path).expect("open packed zip");
    let mut zf = ZipArchive::new(f).expect("read zip");
    let names: Vec<String> = (0..zf.len())
        .map(|i| {
            zf.by_index(i)
                .expect("entry")
                .name()
                .expect("utf8 entry name")
                .into_owned()
        })
        .collect();
    assert!(names.contains(&"asset_demo/manifest.json".to_owned()));
    assert!(names.contains(&"fomod/info.xml".to_owned()));
    assert!(names.contains(&"fomod/ModuleConfig.xml".to_owned()));
}

#[test]
fn pack_checks_filtered_entries_and_settings_before_replacing_archives() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("mods");
    let dir = root.join("demo");
    fs::create_dir_all(dir.join("target/debug")).unwrap();
    fs::create_dir_all(dir.join("build")).unwrap();
    fs::create_dir_all(dir.join("plugins")).unwrap();
    let dll = fablex_scene::dll_deps::build_synthetic_pe64_with_imports(&["KERNEL32.dll"]);
    for name in [
        "target/debug/demo.dll",
        "build/extra.dll",
        "plugins/staged.dll",
    ] {
        fs::write(dir.join(name), &dll).unwrap();
    }
    let manifest = |plugins: &[&str]| {
        fs::write(
            dir.join("manifest.json"),
            serde_json::json!({
                "schema_version":1, "mod_id":"demo", "name":"Demo", "version":"0.1.0",
                "abi_version":"0.3", "tiers":{"plugins":plugins}
            })
            .to_string(),
        )
        .unwrap();
    };
    let archive = tmp.path().join("prior.zip");
    fs::write(&archive, b"previous release").unwrap();
    let reject = |messages: &[&str]| {
        for fomod in [false, true] {
            let mut cmd = Command::new(fablex_exe());
            cmd.arg("pack").arg(&dir).arg("--out").arg(&archive);
            if fomod {
                cmd.arg("--fomod");
            }
            let result = cmd.output().unwrap();
            let stderr = String::from_utf8_lossy(&result.stderr);
            assert!(!result.status.success(), "{stderr}");
            for message in messages {
                assert!(stderr.contains(message), "expected {message}: {stderr}");
            }
            assert_eq!(fs::read(&archive).unwrap(), b"previous release");
        }
    };
    manifest(&["plugins/demo.dll", "build/extra.dll", "plugins/staged.dll"]);
    reject(&["plugins/demo.dll", "build/extra.dll", "copy it to"]);
    manifest(&["plugins/staged.dll"]);
    for (file, code) in [
        ("config.defaults.toml", "FX-E114"),
        ("config.ui.toml", "FX-E113"),
    ] {
        fs::write(dir.join(file), "broken = [").unwrap();
        let result = Command::new(fablex_exe())
            .arg("check")
            .arg(&root)
            .arg("--json")
            .output()
            .unwrap();
        assert!(!result.status.success());
        let report = String::from_utf8_lossy(&result.stdout);
        assert!(report.contains(code), "{report}");
        reject(&[code, file]);
        fs::remove_file(dir.join(file)).unwrap();
    }
    // The settings themselves are valid. Only the comment exceeds the runtime limit.
    let defaults = dir.join("config.defaults.toml");
    let ui = dir.join("config.ui.toml");
    let padding = format!("#{}\n", "x".repeat(fablex_sdk::MAX_CONFIG_FILE_BYTES));
    let menu = r#"schema_version = 1
[[pages]]
id = "p"
label = "P"
[[pages.sections]]
id = "s"
label = "S"
[[pages.sections.settings]]
type = "int"
key = "level"
label = "L"
min = 0
max = 10
"#;
    fs::write(&defaults, "level = 5\n").unwrap();
    fs::write(&ui, format!("{padding}{menu}")).unwrap();
    let check = Command::new(fablex_exe())
        .arg("check")
        .arg(&root)
        .arg("--json")
        .output()
        .unwrap();
    assert!(!check.status.success());
    assert!(String::from_utf8_lossy(&check.stdout).contains("FX-E113"));
    reject(&["FX-E113", "config.ui.toml"]);
    fs::remove_file(ui).unwrap();
    fs::write(&defaults, format!("{padding}level = 5\n")).unwrap();
    reject(&["FX-E114", "config.defaults.toml"]);
    fs::remove_file(defaults).unwrap();

    #[cfg(unix)]
    {
        let duplicate = dir.join("plugins/STAGED.dll");
        if !duplicate.exists() {
            fs::write(&duplicate, b"second file").unwrap();
            reject(&["collide", "STAGED.dll", "staged.dll"]);
            fs::remove_file(duplicate).unwrap();
        }
        let invalid = dir.join(r"plugins\staged.dll");
        fs::write(&invalid, b"ambiguous separator").unwrap();
        reject(&["Invalid archive path"]);
        fs::remove_file(invalid).unwrap();
    }
    // A destination pointing at the plugin must never overwrite that source file.
    let staged = dir.join("plugins/staged.dll");
    let result = Command::new(fablex_exe())
        .arg("pack")
        .arg(&dir)
        .arg("--out")
        .arg(&staged)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert_eq!(fs::read(staged).unwrap(), dll);
}

#[test]
fn cli_new_rejects_invalid_ids_and_nonempty_dir() {
    let tmp = TempDir::new().expect("tempdir");
    let mods_dir = tmp.path().join("mods");
    fs::create_dir_all(mods_dir.join("existing_mod")).expect("mkdir");
    fs::write(mods_dir.join("existing_mod").join("keep.txt"), b"keep").expect("write");

    for bad_id in ["../escape", "Upper", "a"] {
        let out = Command::new(fablex_exe())
            .args(["new", bad_id, "--tier", "asset", "--dir"])
            .arg(&mods_dir)
            .output()
            .expect("run fablex new");
        assert!(!out.status.success(), "expected failure for '{bad_id}'");
    }

    let dup = Command::new(fablex_exe())
        .args(["new", "existing_mod", "--tier", "asset", "--dir"])
        .arg(&mods_dir)
        .output()
        .expect("run fablex new existing_mod");
    assert!(!dup.status.success(), "must refuse non-empty directory");
    assert_eq!(
        fs::read_to_string(mods_dir.join("existing_mod").join("keep.txt")).expect("read"),
        "keep"
    );
}

#[test]
fn cli_check_detects_corrupt_asset_fx_e203_and_lua_fx_e401_and_pack_aborts() {
    let tmp = TempDir::new().expect("tempdir");
    let mods_dir = tmp.path().join("mods");

    // Bad asset mod
    let bad_asset_dir = mods_dir.join("bad_asset_mod");
    fs::create_dir_all(bad_asset_dir.join("assets/Media/Models")).expect("mkdir");
    fs::write(
        bad_asset_dir.join("manifest.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "schema_version": 1,
            "mod_id": "bad_asset_mod",
            "name": "Bad Asset",
            "version": "1.0.0",
            "abi_version": "0.3"
        }))
        .expect("json"),
    )
    .expect("write");
    fs::write(
        bad_asset_dir.join("assets/Media/Models/bad.modelbin"),
        b"BAD!\x00\x00\x00\x00",
    )
    .expect("write");

    // Bad Lua mod
    let bad_lua_dir = mods_dir.join("bad_lua_mod");
    fs::create_dir_all(bad_lua_dir.join("scripts")).expect("mkdir");
    fs::write(
        bad_lua_dir.join("manifest.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "schema_version": 1,
            "mod_id": "bad_lua_mod",
            "name": "Bad Lua",
            "version": "1.0.0",
            "abi_version": "0.3"
        }))
        .expect("json"),
    )
    .expect("write");
    fs::write(
        bad_lua_dir.join("scripts/broken.lua"),
        b"function broken( do end",
    )
    .expect("write");

    let chk = Command::new(fablex_exe())
        .args(["check"])
        .arg(&mods_dir)
        .arg("--json")
        .output()
        .expect("run fablex check --json");
    assert!(!chk.status.success());
    let report: serde_json::Value = serde_json::from_slice(&chk.stdout).expect("pure JSON");
    assert_eq!(report["ok"], false);
    let codes: Vec<&str> = report["diagnostics"]
        .as_array()
        .expect("diagnostics array")
        .iter()
        .filter_map(|d| d["code"].as_str())
        .collect();
    assert!(codes.contains(&"FX-E203"), "missing FX-E203 in {codes:?}");
    assert!(codes.contains(&"FX-E401"), "missing FX-E401 in {codes:?}");

    // Pack must abort without creating ZIP
    let out_zip = tmp.path().join("should_not_exist.zip");
    let pack = Command::new(fablex_exe())
        .args(["pack"])
        .arg(&bad_asset_dir)
        .arg("--out")
        .arg(&out_zip)
        .output()
        .expect("run fablex pack");
    assert!(!pack.status.success());
    assert!(
        !out_zip.exists(),
        "ZIP must not be created on failed preflight"
    );
}

#[test]
fn cli_inspect_bxml_trace_provenance_and_error_handling() {
    let tmp = TempDir::new().expect("tempdir");
    let bxml_path = tmp.path().join("Media/Data/Items.bxml");
    fs::create_dir_all(bxml_path.parent().expect("parent")).expect("mkdir");
    fs::write(&bxml_path, make_sample_bxml_bytes()).expect("write bxml");

    let mods_dir = tmp.path().join("mods");
    for (mod_id, op_json, extra) in [
        (
            "mod_a",
            serde_json::json!({"op": "multiply", "path": "Items/Weapon[@id='sword_iron']/@base_damage", "value": 1.2}),
            serde_json::json!({}),
        ),
        (
            "mod_b",
            serde_json::json!({"op": "add", "path": "Items/Weapon[@id='sword_iron']/@base_damage", "value": 10}),
            serde_json::json!({"load_after": ["mod_a"]}),
        ),
    ] {
        let mdir = mods_dir.join(mod_id);
        fs::create_dir_all(mdir.join("patches")).expect("mkdir");
        let mut mf = serde_json::json!({
            "schema_version": 1,
            "mod_id": mod_id,
            "name": mod_id,
            "version": "1.0.0",
            "abi_version": "0.3"
        });
        if let Some(la) = extra.get("load_after") {
            mf["load_after"] = la.clone();
        }
        fs::write(
            mdir.join("manifest.json"),
            serde_json::to_string_pretty(&mf).expect("json"),
        )
        .expect("write");
        fs::write(
            mdir.join("patches/p.patch.json"),
            serde_json::to_string_pretty(&serde_json::json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [op_json]
            }))
            .expect("json"),
        )
        .expect("write");
    }

    let trace = Command::new(fablex_exe())
        .args(["inspect"])
        .arg(&bxml_path)
        .arg("--trace")
        .arg("--patches")
        .arg(&mods_dir)
        .arg("--json")
        .output()
        .expect("run inspect --trace");
    assert!(
        trace.status.success(),
        "inspect --trace failed: {}",
        String::from_utf8_lossy(&trace.stderr)
    );
    let payload: serde_json::Value = serde_json::from_slice(&trace.stdout).expect("pure JSON");
    assert_eq!(payload["load_order"], serde_json::json!(["mod_a", "mod_b"]));
    let chain = payload["provenance"]["chains"]["Items/Weapon[@id='sword_iron']/@base_damage"]
        .as_array()
        .expect("provenance chain");
    assert_eq!(chain.len(), 2);
    // Phased value law: Additive (mod_b +10) runs before Multiplicative (mod_a *1.2) -> (25+10)*1.2 = 42.
    assert_eq!(chain[0]["mod_id"], "mod_b");
    assert_eq!(chain[1]["mod_id"], "mod_a");
    assert_eq!(chain[1]["after"], "42");

    // Empty / truncated files fail cleanly without panics
    let empty_file = tmp.path().join("empty.modelbin");
    File::create(&empty_file)
        .expect("create")
        .write_all(b"")
        .expect("write");
    let empty_res = Command::new(fablex_exe())
        .args(["inspect"])
        .arg(&empty_file)
        .output()
        .expect("run inspect");
    assert!(!empty_res.status.success());
    let stderr = String::from_utf8_lossy(&empty_res.stderr);
    assert!(!stderr.contains("panicked at"));
}

#[test]
fn cli_codegen_check_and_drift_detection() {
    let tmp = TempDir::new().expect("tempdir");
    let out_dir = tmp.path().join("sdk-types");

    let gen = Command::new(fablex_exe())
        .args(["codegen", "--out-dir"])
        .arg(&out_dir)
        .output()
        .expect("run codegen");
    assert!(
        gen.status.success(),
        "codegen failed: {}",
        String::from_utf8_lossy(&gen.stderr)
    );

    let chk_ok = Command::new(fablex_exe())
        .args(["codegen", "--out-dir"])
        .arg(&out_dir)
        .arg("--check")
        .output()
        .expect("run codegen --check");
    assert!(chk_ok.status.success());

    // Introduce drift
    let header_path = out_dir.join("fablex_sdk.h");
    let mut header = fs::read_to_string(&header_path).expect("read");
    header.push_str("\n/* drift */\n");
    fs::write(&header_path, header).expect("write");

    let chk_fail = Command::new(fablex_exe())
        .args(["codegen", "--out-dir"])
        .arg(&out_dir)
        .arg("--check")
        .output()
        .expect("run codegen --check");
    assert!(!chk_fail.status.success());
}

#[test]
fn cli_check_reports_config_ui_errors_fx_e113_and_fx_e114() {
    let tmp = TempDir::new().expect("tempdir");
    let mods_dir = tmp.path().join("mods");
    let write_mod = |id: &str, defaults: &str, ui: &str| {
        let dir = mods_dir.join(id);
        fs::create_dir_all(&dir).expect("mkdir");
        fs::write(
            dir.join("manifest.json"),
            serde_json::to_string_pretty(&serde_json::json!({
                "schema_version": 1, "mod_id": id, "name": id,
                "version": "1.0.0", "abi_version": "1.0"
            }))
            .expect("json"),
        )
        .expect("write");
        fs::write(dir.join("config.defaults.toml"), defaults).expect("write");
        fs::write(dir.join("config.ui.toml"), ui).expect("write");
    };
    let header = "schema_version = 1\n[[pages]]\nid = \"p\"\nlabel = \"P\"\n[[pages.sections]]\nid = \"s\"\nlabel = \"S\"\n[[pages.sections.settings]]\n";

    // Good mod.
    write_mod(
        "good_ui",
        "level = 5\n",
        &format!("{header}type = \"int\"\nkey = \"level\"\nlabel = \"L\"\nmin = 0\nmax = 10\n"),
    );
    // Schema violation (unknown type).
    write_mod(
        "bad_schema",
        "level = 5\n",
        &format!("{header}type = \"slider\"\nkey = \"level\"\nlabel = \"L\"\n"),
    );
    // Default out of bounds + missing key.
    write_mod(
        "bad_defaults",
        "level = 50\n",
        &format!(
            "{header}type = \"int\"\nkey = \"level\"\nlabel = \"L\"\nmin = 0\nmax = 10\n\
             [[pages.sections.settings]]\ntype = \"bool\"\nkey = \"ghost\"\nlabel = \"G\"\n"
        ),
    );

    let out = Command::new(fablex_exe())
        .args(["check"])
        .arg(&mods_dir)
        .arg("--json")
        .output()
        .expect("run fablex check --json");
    assert!(!out.status.success());
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).expect("pure JSON");
    let diags = report["diagnostics"].as_array().expect("array");
    let for_mod = |code: &str, id: &str| {
        diags
            .iter()
            .filter(|d| d["code"] == code && d["mods"][0] == id)
            .count()
    };
    assert_eq!(for_mod("FX-E113", "bad_schema"), 1, "{diags:?}");
    assert_eq!(for_mod("FX-E114", "bad_defaults"), 2, "{diags:?}");
    assert_eq!(
        for_mod("FX-E113", "good_ui") + for_mod("FX-E114", "good_ui"),
        0
    );
}

#[test]
fn shipped_example_settings_files_pass_check() {
    let examples = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let schemas = fablex_cli::schemas::SchemaSuite::compile().expect("schemas");
    for name in ["bxml-economy-rebalance", "hero-morph-unlocker"] {
        let mut diags = Vec::new();
        fablex_cli::commands::check::validate_config_ui(
            &schemas,
            name,
            &examples.join(name),
            &mut diags,
        );
        assert!(diags.is_empty(), "{name}: {diags:?}");
        assert!(examples.join(name).join("config.ui.toml").is_file());
    }
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("repo root")
        .to_path_buf()
}

#[test]
fn cli_new_lang_scaffolds_lua_rust_and_cpp() {
    let tmp = TempDir::new().expect("tempdir");
    let mods_dir = tmp.path().join("mods");
    fs::create_dir_all(&mods_dir).expect("mkdir mods");

    for (mod_id, lang) in [
        ("lua_demo", "lua"),
        ("rust-demo", "rust"),
        ("cpp_demo", "cpp"),
    ] {
        let mut cmd = Command::new(fablex_exe());
        cmd.args(["new", mod_id, "--lang", lang, "--dir"])
            .arg(&mods_dir);
        if lang == "rust" {
            cmd.arg("--sdk-path").arg(repo_root());
        }
        let out = cmd.output().expect("run fablex new");
        assert!(
            out.status.success(),
            "fablex new {mod_id} --lang {lang} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // Lua: correct API calls, editor types shipped with the mod and wired into LuaLS.
    let lua = mods_dir.join("lua_demo");
    let init = fs::read_to_string(lua.join("scripts/init.lua")).unwrap();
    assert!(init.contains("fablex.log.info") && !init.contains("__MOD_ID__"));
    assert_eq!(
        fs::read_to_string(lua.join(".fablex/types/fablex_api.lua")).unwrap(),
        fs::read_to_string(repo_root().join("sdk-types/fablex_api.lua")).unwrap(),
        "scaffolded Lua types must match sdk-types/fablex_api.lua"
    );
    assert_eq!(
        fs::read_to_string(lua.join(".fablex/types/fablex_api.json")).unwrap(),
        fs::read_to_string(repo_root().join("sdk-types/fablex_api.json")).unwrap(),
        "scaffolded API JSON must match sdk-types/fablex_api.json"
    );
    let luarc: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(lua.join(".luarc.json")).unwrap()).unwrap();
    assert_eq!(luarc["workspace.library"][0], ".fablex/types");

    let tasks_path = ".vscode/tasks.json";
    let config: serde_json::Value =
        serde_json::from_slice(&fs::read(lua.join(tasks_path)).unwrap()).unwrap();
    assert_eq!(config["version"], "2.0.0");
    let tasks = config["tasks"].as_array().unwrap();
    let expected = [
        ("Run in mock game", vec!["run", "."]),
        ("Watch in mock game", vec!["run", ".", "--watch"]),
        ("Run Lua unit tests", vec!["test", "."]),
        ("Check mod", vec!["check", ".."]),
        ("Package for FOMOD", vec!["pack", ".", "--fomod"]),
    ];
    assert_eq!(tasks.len(), expected.len());
    for (task, (label, args)) in tasks.iter().zip(expected) {
        assert_eq!(task["label"], format!("FableExt: {label}"));
        assert_eq!(task["type"], "process");
        assert_eq!(task["command"], "fablex");
        assert_eq!(task["args"], serde_json::json!(args));
        assert_eq!(task["options"]["cwd"], "${workspaceFolder}");
        assert!(task.get("runOptions").is_none());
    }
    for dir in ["rust-demo", "cpp_demo"] {
        assert!(mods_dir.join(dir).join(tasks_path).is_file());
        assert!(mods_dir.join(dir).join(".vscode/settings.json").is_file());
        assert!(mods_dir
            .join(dir)
            .join(".fablex/schemas/manifest.schema.json")
            .is_file());
    }

    // Every scaffold carries notes for coding assistants, filled in for this mod.
    for (dir, mod_id) in [
        ("lua_demo", "lua_demo"),
        ("rust-demo", "rust-demo"),
        ("cpp_demo", "cpp_demo"),
    ] {
        let agents = fs::read_to_string(mods_dir.join(dir).join("AGENTS.md")).unwrap();
        assert!(
            agents.contains(&format!("`{mod_id}`")),
            "{dir}/AGENTS.md names the mod"
        );
        assert!(
            !agents.contains("__"),
            "{dir}/AGENTS.md has an unfilled placeholder"
        );
        assert!(
            agents.contains("fablex run . --expect"),
            "{dir}/AGENTS.md gives the check loop"
        );
        let claude = fs::read_to_string(mods_dir.join(dir).join("CLAUDE.md")).unwrap();
        assert!(
            claude.contains("@AGENTS.md"),
            "{dir}/CLAUDE.md imports AGENTS.md"
        );
    }

    // Rust: path dependency on this checkout, cdylib named after the plugin in the manifest.
    let rust = mods_dir.join("rust-demo");
    let cargo = fs::read_to_string(rust.join("Cargo.toml")).unwrap();
    let parsed: toml::Table = toml::from_str(&cargo).unwrap();
    assert_eq!(parsed["lib"]["name"].as_str(), Some("rust_demo"));
    let sdk = parsed["dependencies"]["fablex-sdk"]["path"]
        .as_str()
        .unwrap();
    assert_eq!(
        fs::canonicalize(sdk).unwrap(),
        fs::canonicalize(repo_root().join("crates/fablex-sdk")).unwrap()
    );
    let mf: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(rust.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(mf["tiers"]["plugins"][0], "plugins/rust_demo.dll");

    // C++: the C header ships with the mod.
    let cpp = mods_dir.join("cpp_demo");
    assert_eq!(
        fs::read_to_string(cpp.join("include/fablex_sdk.h")).unwrap(),
        fs::read_to_string(repo_root().join("sdk-types/fablex_sdk.h")).unwrap()
    );
    assert!(fs::read_to_string(cpp.join("src/plugin.cpp"))
        .unwrap()
        .contains("fablex_plugin_entry"));

    let chk = Command::new(fablex_exe())
        .arg("check")
        .arg(&mods_dir)
        .output()
        .expect("run fablex check");
    assert!(
        chk.status.success(),
        "fablex check failed: {}",
        String::from_utf8_lossy(&chk.stdout)
    );

    // Pack leaves the editor-only files out.
    for fomod in [false, true] {
        let zip_path = tmp.path().join(format!("lua_demo-{fomod}.zip"));
        let mut cmd = Command::new(fablex_exe());
        cmd.current_dir(&lua).args(["pack", "."]);
        if fomod {
            cmd.arg("--fomod");
        }
        let pack = cmd
            .arg("--out")
            .arg(&zip_path)
            .output()
            .expect("run fablex pack");
        assert!(
            pack.status.success(),
            "{}",
            String::from_utf8_lossy(&pack.stderr)
        );
        let mut zf = ZipArchive::new(File::open(&zip_path).unwrap()).unwrap();
        let names: Vec<String> = (0..zf.len())
            .map(|i| zf.by_index(i).unwrap().name().unwrap().into_owned())
            .collect();
        assert!(names.iter().any(|n| n.ends_with("scripts/init.lua")));
        assert_eq!(names.iter().any(|n| n == "fomod/info.xml"), fomod);
        assert!(
            !names.iter().any(|n| n.contains(".fablex/")
                || n.contains(".vscode/")
                || n.ends_with(".luarc.json")
                || n.ends_with("AGENTS.md")
                || n.ends_with("CLAUDE.md")),
            "editor files must not be packed: {names:?}"
        );
    }
}

#[test]
fn rust_pack_and_dev_omit_only_root_cargo_metadata() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let sdk = root.join("local-sdk-marker");
    let crate_dir = sdk.join("crates/fablex-sdk");
    fs::create_dir_all(&crate_dir).unwrap();
    fs::write(crate_dir.join("Cargo.toml"), "").unwrap();
    let run = |cmd: &mut Command| {
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run(Command::new(fablex_exe())
        .args(["new", "demo", "--lang", "rust", "--sdk-path"])
        .arg(&sdk)
        .arg("--dir")
        .arg(root));
    let src = root.join("demo");
    let manifest = fs::read_to_string(src.join("Cargo.toml")).unwrap();
    assert!(manifest.contains("local-sdk-marker"));
    let dll = fablex_scene::dll_deps::build_synthetic_pe64_with_imports(&["KERNEL32.dll"]);
    fs::write(src.join("plugins/demo.dll"), dll).unwrap();
    let excluded = [
        "Cargo.toml",
        ".cargo/config.toml",
        "CaRgO.LoCk",
        ".CARGO/sub/local.toml",
        "src/lib.rs",
        "CMakeLists.txt",
        "include/fablex_sdk.h",
        ".gitignore",
    ];
    let shipped = [
        "plugins/demo.dll",
        "LICENSE",
        "data/Cargo.toml",
        "data/Cargo.lock",
        "data/.cargo/config.toml",
    ];
    for name in excluded[2..].iter().chain(&shipped[1..]) {
        let path = src.join(name);
        if !path.exists() {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "# fixture").unwrap();
        }
    }
    for fomod in [false, true] {
        let path = root.join(if fomod { "installer.zip" } else { "plain.zip" });
        let mut cmd = Command::new(fablex_exe());
        cmd.arg("pack").arg(&src).arg("--out").arg(&path);
        if fomod {
            cmd.arg("--fomod");
        }
        run(&mut cmd);
        let mut zip = ZipArchive::new(File::open(path).unwrap()).unwrap();
        let mut names = Vec::new();
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i).unwrap();
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            assert!(!String::from_utf8_lossy(&bytes).contains("local-sdk-marker"));
            names.push(entry.name().unwrap().into_owned());
        }
        for name in shipped {
            assert!(names.contains(&format!("demo/{name}")), "missing {name}");
        }
        for name in excluded {
            assert!(
                !names
                    .iter()
                    .any(|n| n.eq_ignore_ascii_case(&format!("demo/{name}"))),
                "packed {name}"
            );
        }
    }

    let deployed = root.join("FableExtMods/demo");
    fs::create_dir(root.join("FableExtMods")).unwrap();
    run(Command::new(fablex_exe())
        .args(["dev", "--once", "--game"])
        .arg(root)
        .arg(&src));
    for name in shipped {
        assert_eq!(
            fs::read(deployed.join(name)).unwrap(),
            fs::read(src.join(name)).unwrap()
        );
    }
    for name in excluded {
        assert!(src.join(name).is_file());
        assert!(!deployed.join(name).exists());
    }
    assert_eq!(
        fs::read_to_string(src.join("Cargo.toml")).unwrap(),
        manifest
    );
}

#[test]
fn cli_new_requires_a_language_or_tier_and_rejects_mismatches() {
    let tmp = TempDir::new().expect("tempdir");
    for args in [
        vec!["new", "no_lang"],
        vec!["new", "mismatch", "--lang", "lua", "--tier", "native"],
        vec!["new", "sdk_on_lua", "--lang", "lua", "--sdk-path", "."],
    ] {
        let out = Command::new(fablex_exe())
            .args(&args)
            .arg("--dir")
            .arg(tmp.path())
            .output()
            .expect("run fablex new");
        assert!(!out.status.success(), "{args:?} should fail");
    }
}

#[test]
fn cli_run_explains_how_to_get_the_mock_game_when_missing() {
    let out = Command::new(fablex_exe())
        .args(["run", "."])
        .env("FABLEX_MOCK", "/definitely/not/here")
        .output()
        .expect("run fablex run");
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("fablex-mock"));
}

fn fablex_ok(args: &[&str]) -> String {
    let out = Command::new(fablex_exe())
        .args(args)
        .output()
        .expect("run fablex");
    assert!(
        out.status.success(),
        "fablex {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf-8 output")
}

#[test]
fn cli_api_looks_up_functions_callbacks_and_types() {
    let one = fablex_ok(&["api", "set_health"]);
    assert!(one.starts_with("fablex.player.set_health(health)"), "{one}");
    assert!(one.contains("Parameters:") && one.contains("Returns:"));
    assert!(!one.contains("Experimental"), "{one}");
    let experimental = fablex_ok(&["api", "fablex.bodies.assign"]);
    assert!(
        experimental.contains("Experimental: does nothing in Fable yet"),
        "{experimental}"
    );

    let qualified = fablex_ok(&["api", "config.get"]);
    assert!(
        qualified.starts_with("fablex.config.get(key, default)"),
        "{qualified}"
    );

    let many = fablex_ok(&["api", "fablex.hooks."]);
    assert!(
        many.contains("matches") && many.contains("fablex.hooks.on("),
        "{many}"
    );

    assert!(fablex_ok(&["api", "on_tick"]).contains("dt_seconds"));
    assert!(fablex_ok(&["api", "FablexHookPoint"]).contains("world_ready"));

    let all: serde_json::Value = serde_json::from_str(&fablex_ok(&["api", "--json"])).unwrap();
    assert_eq!(all["schema"], "fablex-lua-api/1");
    assert!(all["functions"].as_array().unwrap().len() > 40);

    let hit: serde_json::Value =
        serde_json::from_str(&fablex_ok(&["api", "fablex.after", "--json"])).unwrap();
    assert_eq!(hit[0]["kind"], "function");
    assert_eq!(hit[0]["path"], "fablex.after");

    let missing = Command::new(fablex_exe())
        .args(["api", "definitely_not_a_function"])
        .output()
        .expect("run fablex api");
    assert!(!missing.status.success());
}

/// The assistant notes must only name commands and Lua functions that exist, or an assistant
/// following them gets stuck.
#[test]
fn agents_md_templates_name_only_real_commands_and_functions() {
    let api: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(repo_root().join("sdk-types/fablex_api.json")).unwrap(),
    )
    .unwrap();
    let paths: Vec<String> = api["functions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap().to_owned())
        .collect();
    let help = fablex_ok(&["--help"]);

    for lang in ["lua", "rust", "cpp"] {
        let path = repo_root().join(format!("crates/fablex-cli/templates/{lang}/AGENTS.md"));
        let text = fs::read_to_string(&path).unwrap();

        // `fablex <subcommand>` in backticks must be a real subcommand.
        for chunk in text.split('`').skip(1).step_by(2) {
            let Some(rest) = chunk.strip_prefix("fablex ") else {
                continue;
            };
            let sub = rest.split_whitespace().next().unwrap_or_default();
            assert!(
                help.contains(&format!("  {sub} ")),
                "{lang}/AGENTS.md mentions `fablex {sub}`, which is not a subcommand"
            );
            // `fablex api <name>` examples must resolve.
            if sub == "api" {
                let args: Vec<&str> = rest
                    .split_whitespace()
                    .filter(|a| !a.starts_with('<'))
                    .collect();
                fablex_ok(&args);
            }
        }

        // `fablex.x.y` names must be a function, or a table holding functions.
        let mut i = 0;
        while let Some(pos) = text[i..].find("fablex.") {
            let start = i + pos;
            let name: String = text[start..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '.')
                .collect();
            let name = name.trim_end_matches('.');
            i = start + name.len().max(1);
            if start > 0
                && text[..start]
                    .ends_with(|c: char| c.is_ascii_alphanumeric() || c == '/' || c == '-')
            {
                continue; // a URL or file name, not a Lua name
            }
            assert!(
                paths
                    .iter()
                    .any(|p| p == name || p.starts_with(&format!("{name}."))),
                "{lang}/AGENTS.md mentions `{name}`, which is not in the Lua API"
            );
        }
    }
}

#[test]
fn cli_run_accepts_json_flag() {
    let out = Command::new(fablex_exe())
        .args(["run", ".", "--json", "--watch"])
        .output()
        .expect("run fablex run");
    assert!(!out.status.success(), "--json conflicts with --watch");
}
