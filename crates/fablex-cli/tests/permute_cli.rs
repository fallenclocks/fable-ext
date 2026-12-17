//! Integration tests for `fablex check --permute N --seed S` (`F-78`).

#![forbid(unsafe_code)]

use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::Value;
use tempfile::TempDir;

fn fablex_exe() -> &'static str {
    env!("CARGO_BIN_EXE_fablex")
}

fn write_patch_mod(root: &Path, mod_id: &str, op_json: &str) {
    let dir = root.join(mod_id);
    fs::create_dir_all(dir.join("patches")).unwrap();
    fs::write(
        dir.join("manifest.json"),
        serde_json::json!({
            "schema_version": 1,
            "mod_id": mod_id,
            "name": mod_id,
            "version": "1.0.0",
            "abi_version": format!("{}.{}", fablex_abi::FABLEX_ABI_MAJOR, fablex_abi::FABLEX_ABI_MINOR),
            "tiers": { "patches": ["patches/items.patch.json"] }
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        dir.join("patches/items.patch.json"),
        format!(
            r#"{{
              "schema_version": 1,
              "target": "Media/Data/Items.bxml",
              "operations": [{op_json}]
            }}"#
        ),
    )
    .unwrap();
}

#[test]
fn f78_undeclared_override_tie_fails_while_add_and_multiply_pass_100_permutations() {
    // 1. Two fixture mods with an undeclared equal-priority `set` override tie -> MUST fail.
    let tie_dir = TempDir::new().unwrap();
    write_patch_mod(
        tie_dir.path(),
        "price_low",
        r#"{ "op": "set", "path": "Items/Weapon[@id='sword_iron']/@base_price", "value": 40 }"#,
    );
    write_patch_mod(
        tie_dir.path(),
        "price_high",
        r#"{ "op": "set", "path": "Items/Weapon[@id='sword_iron']/@base_price", "value": 90 }"#,
    );

    let out_tie = Command::new(fablex_exe())
        .args(["check"])
        .arg(tie_dir.path())
        .args(["--permute", "10", "--seed", "42", "--json"])
        .output()
        .expect("run fablex check --permute on override tie");
    assert!(
        !out_tie.status.success(),
        "undeclared override tie must fail --permute: {}",
        String::from_utf8_lossy(&out_tie.stdout)
    );
    let tie_report: Value =
        serde_json::from_slice(&out_tie.stdout).expect("valid JSON check report");
    assert_eq!(tie_report["ok"], false);
    let diags = tie_report["diagnostics"].as_array().unwrap();
    assert!(
        diags.iter().any(|d| {
            d["code"] == "FX-E210"
                && d["what"]
                    .as_str()
                    .unwrap_or("")
                    .contains("Load-order dependent result")
        }),
        "expected FX-E210 permutation divergence diagnostic, got: {diags:#?}"
    );

    // 2. The same two mods using `add` and `multiply` -> MUST pass 100 permutations cleanly!
    let comm_dir = TempDir::new().unwrap();
    write_patch_mod(
        comm_dir.path(),
        "price_add",
        r#"{ "op": "add", "path": "Items/Weapon[@id='sword_iron']/@base_price", "value": 15 }"#,
    );
    write_patch_mod(
        comm_dir.path(),
        "price_mul",
        r#"{ "op": "multiply", "path": "Items/Weapon[@id='sword_iron']/@base_price", "value": 1.5 }"#,
    );

    let out_ok = Command::new(fablex_exe())
        .args(["check"])
        .arg(comm_dir.path())
        .args(["--permute", "100", "--seed", "42", "--json"])
        .output()
        .expect("run fablex check --permute 100 on commutative mods");
    assert!(
        out_ok.status.success(),
        "add + multiply must pass 100 permutations cleanly: stdout={} stderr={}",
        String::from_utf8_lossy(&out_ok.stdout),
        String::from_utf8_lossy(&out_ok.stderr)
    );
    let ok_report: Value = serde_json::from_slice(&out_ok.stdout).expect("valid JSON");
    assert_eq!(ok_report["ok"], true);
}

#[test]
fn f78_composite_github_action_exists() {
    let action_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.github/actions/fablex-permute/action.yml");
    let raw = fs::read_to_string(&action_path)
        .unwrap_or_else(|e| panic!("missing {}: {e}", action_path.display()));
    assert!(raw.contains("using: \"composite\""));
    assert!(raw.contains("--permute"));
}
