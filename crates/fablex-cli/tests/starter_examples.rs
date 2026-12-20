//! End-to-end integration tests verifying all three reference starter mods under
//! `examples/` (`bxml-economy-rebalance`, `lua-npc-inspector`, `hero-morph-unlocker`):
//! - `fablex check examples --json`
//! - `fablex inspect examples/bxml-economy-rebalance/assets/Media/Data/Economy.bxml --trace --patches examples --diff --json`
//! - `fablex pack examples/<mod> --fomod` for all 3 starter mods

#![forbid(unsafe_code)]

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;
use zip::ZipArchive;

fn fablex_exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_fablex"))
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

#[test]
fn examples_check_validates_all_three_starter_mods_cleanly() {
    let examples_dir = repo_root().join("examples");

    let out = Command::new(fablex_exe())
        .args(["check"])
        .arg(&examples_dir)
        .arg("--json")
        .output()
        .expect("run fablex check examples --json");

    assert!(
        out.status.success(),
        "fablex check examples --json failed (exit {:?}):\nstdout: {}\nstderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let report: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("check stdout must be pure JSON");
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["ok"], true);
    assert_eq!(report["summary"]["errors"], 0);

    let load_order = report["load_order"]
        .as_array()
        .expect("load_order array")
        .iter()
        .filter_map(|v| v.as_str())
        .collect::<Vec<_>>();

    for expected_mod in [
        "bxml-economy-rebalance",
        "lua-npc-inspector",
        "hero-morph-unlocker",
    ] {
        assert!(
            load_order.contains(&expected_mod),
            "expected starter mod '{expected_mod}' in load_order {load_order:?}"
        );
    }
}

/// `fablex new` tells authors to run `fablex check .` inside the new mod's folder.
#[test]
fn check_accepts_a_single_mod_folder() {
    let tmp = TempDir::new().unwrap();
    let out = Command::new(fablex_exe())
        .args(["new", "my-prices", "--tier", "asset"])
        .current_dir(tmp.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = Command::new(fablex_exe())
        .args(["check", ".", "--json"])
        .current_dir(tmp.path().join("my-prices"))
        .output()
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["ok"], true, "{report:#}");
    assert_eq!(report["load_order"], serde_json::json!(["my-prices"]));
}

#[test]
fn examples_inspect_trace_diff_applies_bxml_economy_rebalance() {
    let root = repo_root();
    let examples_dir = root.join("examples");
    let economy_bxml = examples_dir.join("bxml-economy-rebalance/assets/Media/Data/Economy.bxml");

    let out = Command::new(fablex_exe())
        .args(["inspect"])
        .arg(&economy_bxml)
        .args(["--trace", "--patches"])
        .arg(&examples_dir)
        .args(["--diff", "--json"])
        .output()
        .expect("run fablex inspect --trace --patches --diff --json");

    assert!(
        out.status.success(),
        "fablex inspect --trace --diff --json failed (exit {:?}):\nstdout: {}\nstderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let payload: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("inspect stdout must be pure JSON");
    assert_eq!(payload["format"], "bxml");
    assert_eq!(payload["target"], "Media/Data/Economy.bxml");

    let diff = payload["diff"].as_array().expect("diff array");
    assert!(
        !diff.is_empty(),
        "expected non-empty diff entries from bowerstone_economy.patch.json"
    );
    assert!(
        diff.iter().any(|d| {
            d["kind"] == "changed_attribute"
                && d["attribute"] == "base_price"
                && d["before"]["value"] == 120
                && d["after"]["value"] == 150
        }),
        "expected Iron Sword base_price 120 -> 150 in diff: {diff:#?}"
    );
    assert!(
        diff.iter().any(|d| {
            d["kind"] == "added_node"
                && d["path"]
                    == r#"Economy/Shop[@id="bowerstone_blacksmith"]/Item[@id="whetstone_oil"]"#
        }),
        "expected upserted whetstone_oil node in diff: {diff:#?}"
    );

    let chains = payload["provenance"]["chains"]
        .as_object()
        .expect("provenance chains object");
    assert!(
        !chains.is_empty(),
        "expected non-empty provenance chains for Economy.bxml"
    );
    let sword_chain = chains
        .get("Economy/Shop[@id='bowerstone_blacksmith']/Item[@id='sword_iron']/@base_price")
        .and_then(|v| v.as_array())
        .expect("Iron Sword base_price provenance chain");
    assert_eq!(sword_chain.len(), 1);
    assert_eq!(sword_chain[0]["mod_id"], "bxml-economy-rebalance");
    assert_eq!(sword_chain[0]["after"], "150");
}

#[test]
fn examples_pack_fomod_produces_valid_archives_for_all_three_tiers() {
    let examples_dir = repo_root().join("examples");
    let tmp = TempDir::new().expect("tempdir");

    for mod_id in [
        "bxml-economy-rebalance",
        "lua-npc-inspector",
        "hero-morph-unlocker",
    ] {
        let mut mod_dir = examples_dir.join(mod_id);
        if mod_id == "hero-morph-unlocker" {
            // Keep the source tree pristine. CI runs real release libraries in check_examples.py.
            let staged = tmp.path().join(mod_id);
            fs::create_dir_all(staged.join("plugins")).unwrap();
            fs::copy(mod_dir.join("manifest.json"), staged.join("manifest.json")).unwrap();
            fs::write(
                staged.join("plugins/hero_morph_unlocker.dll"),
                fablex_scene::dll_deps::build_synthetic_pe64_with_imports(&["KERNEL32.dll"]),
            )
            .unwrap();
            mod_dir = staged;
        }
        let out_zip = tmp.path().join(format!("{mod_id}.zip"));

        let out = Command::new(fablex_exe())
            .args(["pack"])
            .arg(&mod_dir)
            .args(["--fomod", "--out"])
            .arg(&out_zip)
            .output()
            .unwrap_or_else(|e| panic!("run fablex pack for {mod_id}: {e}"));

        assert!(
            out.status.success(),
            "fablex pack {mod_id} --fomod failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out_zip.is_file(), "expected archive {}", out_zip.display());

        let file = File::open(&out_zip).expect("open packed zip");
        let mut archive = ZipArchive::new(file).expect("parse packed zip");
        let entry_names: Vec<String> = (0..archive.len())
            .map(|i| {
                archive
                    .by_index(i)
                    .expect("zip entry")
                    .name()
                    .expect("utf-8 zip entry name")
                    .into_owned()
            })
            .collect();

        if mod_id == "hero-morph-unlocker" {
            assert!(entry_names.contains(&format!("{mod_id}/plugins/hero_morph_unlocker.dll")));
        }
        assert!(
            entry_names.contains(&"fomod/info.xml".to_owned()),
            "{mod_id}.zip missing fomod/info.xml: {entry_names:?}"
        );
        assert!(
            entry_names.contains(&"fomod/ModuleConfig.xml".to_owned()),
            "{mod_id}.zip missing fomod/ModuleConfig.xml: {entry_names:?}"
        );
        assert!(
            entry_names.contains(&format!("{mod_id}/manifest.json")),
            "{mod_id}.zip missing {mod_id}/manifest.json: {entry_names:?}"
        );
    }
}
