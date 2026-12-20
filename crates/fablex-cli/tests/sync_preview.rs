//! Integration tests for `fablex sync-preview` (Sledgehammer Desktop `package-sync-v1`).
//!
//! Exercises Day-1 empty baselines, multi-release patch progression (`added`, `moved`,
//! `held`, `restored`, `unchanged`), historical build isolation (`min_reader = 2`),
//! pre-declared `field_offset` IDs, `--requirements`, and fail-closed security rejections
//! without touching real game files or mutating `--baseline`.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use fablex_addrlib::testing::{sample_game, Blob, PeBuilder, SCN_CODE, SCN_DATA};
use fablex_addrlib::{resolve, IdKind, IdTable, PeImage, ResolveOptions, Rva};
use fablex_cli::commands::addrlib::sha256_hex;
use serde_json::{json, Value};
use sledgehammer_discover::shrt_writer::pack;
use sledgehammer_scan::{RuntimeEntry, RuntimeTable, RUNTIME_TABLE_SCHEMA};
use tempfile::TempDir;

fn fablex_exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_fablex"))
}

struct SymbolSpec<'a> {
    key: &'a str,
    id: u64,
    kind: IdKind,
    domain: &'a str,
    contract_revision: u32,
    status: &'a str,
    rva: u32,
    owner: Option<&'a str>,
    width: Option<u64>,
    contract_sha256: Option<String>,
    record_sha256: Option<String>,
}

/// Builds a synthetic PE with two distinct functions and a global data singleton referenced via
/// `lea rax, [rip+disp32]`, shifted by `shift` bytes to simulate a patched build.
fn build_synthetic_exe(shift: u32) -> (Vec<u8>, u32, u32, u32) {
    let text_rva = fablex_addrlib::testing::section_rva(0);
    let data_rva = fablex_addrlib::testing::section_rva(1);

    let mut text = Blob::code(text_rva, 0x600);
    let mut data = Blob::data(data_rva, 0x200);

    let fn_tick_off = 0x20 + shift as usize;
    let fn_save_off = 0x100 + shift as usize;
    let singleton_off = 0x40 + shift as usize;

    let fn_tick_rva = text_rva + fn_tick_off as u32;
    let fn_save_rva = text_rva + fn_save_off as u32;
    let singleton_rva = data_rva + singleton_off as u32;

    // Distinct 20-byte function body for core.frame_tick + RIP-relative load of singleton.
    let lea_rva = fn_tick_rva + 4;
    let disp = (i64::from(singleton_rva) - i64::from(lea_rva + 7)) as i32;
    let mut tick_code = vec![
        0x48, 0x83, 0xEC, 0x28, // sub rsp, 0x28
        0x48, 0x8D, 0x05, 0, 0, 0, 0, // lea rax, [rip + disp32]
        0x8B, 0x40, 0x10, // mov eax, [rax + 0x10]
        0x48, 0x83, 0xC4, 0x28, // add rsp, 0x28
        0xC3, // ret
    ];
    tick_code[7..11].copy_from_slice(&disp.to_le_bytes());
    text.put(fn_tick_off, &tick_code);

    // Distinct 20-byte function body for core.save_load.
    let save_code = [
        0x40, 0x53, // push rbx
        0x48, 0x83, 0xEC, 0x30, // sub rsp, 0x30
        0x48, 0x8B, 0xD9, // mov rbx, rcx
        0x33, 0xC0, // xor eax, eax
        0xFF, 0xC0, // inc eax
        0x48, 0x83, 0xC4, 0x30, // add rsp, 0x30
        0x5B, // pop rbx
        0xC3, // ret
    ];
    text.put(fn_save_off, &save_code);

    // Non-zero bytes at singleton_rva inside .data.
    data.put(
        singleton_off,
        &[0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88],
    );

    let bytes = PeBuilder::new()
        .section(".text", SCN_CODE, text.bytes)
        .section(".data", SCN_DATA, data.bytes)
        .build_file();

    (bytes, fn_tick_rva, fn_save_rva, singleton_rva)
}

fn write_package(
    dir: &Path,
    library: &str,
    release: u32,
    build: &str,
    parent_sha256: Option<&str>,
    symbols: &[SymbolSpec<'_>],
) -> (String, String) {
    fs::create_dir_all(dir).expect("mkdir package");

    let mut entries = BTreeMap::new();
    let mut manifest_symbols = Vec::new();
    for s in symbols {
        let quarantined = s.status != "available";
        entries.insert(
            s.key.to_owned(),
            RuntimeEntry {
                kind: s.kind,
                value: if quarantined { 0 } else { s.rva },
                quarantined,
                prologue: None,
                domain: Some(s.domain.to_owned()),
                icf_shared: false,
                hook_mechanism: None,
            },
        );
        let default_contract =
            sha256_hex(format!("contract:{}:{}", s.key, s.contract_revision).as_bytes());
        let contract_sha = if quarantined {
            s.contract_sha256.clone()
        } else {
            Some(s.contract_sha256.clone().unwrap_or(default_contract))
        };
        let record_sha =
            if matches!(s.kind, IdKind::Function | IdKind::Vtable) && contract_sha.is_some() {
                Some(
                    s.record_sha256
                        .clone()
                        .unwrap_or_else(|| sha256_hex(format!("record:{}", s.key).as_bytes())),
                )
            } else {
                None
            };
        manifest_symbols.push(json!({
            "key": s.key,
            "id": s.id,
            "kind": s.kind,
            "domain": s.domain,
            "contract_revision": s.contract_revision,
            "status": s.status,
            "owner": s.owner,
            "width": s.width,
            "record_sha256": record_sha,
            "contract_sha256": contract_sha,
        }));
    }

    let shrt_bytes = pack(&RuntimeTable {
        schema: RUNTIME_TABLE_SCHEMA.to_owned(),
        build: build.to_owned(),
        table_version: release,
        entries,
    })
    .expect("pack shrt");
    let payload_sha256 = sha256_hex(&shrt_bytes);

    let manifest = json!({
        "schema": "sledgehammer.address-package/1",
        "library": library,
        "release": release,
        "parent_sha256": parent_sha256,
        "build": build,
        "database_sha256": sha256_hex(format!("db:{build}:{release}").as_bytes()),
        "target": "x86_64-pc-windows-msvc",
        "payload_sha256": payload_sha256,
        "symbols": manifest_symbols,
    });
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).expect("manifest json");
    let manifest_sha256 = sha256_hex(&manifest_bytes);

    fs::write(dir.join("manifest.json"), &manifest_bytes).expect("write manifest");
    fs::write(dir.join("table.shrt"), &shrt_bytes).expect("write shrt");
    (manifest_sha256, payload_sha256)
}

#[test]
fn sync_preview_day1_to_patch_hold_and_restore_lifecycle() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();

    // Start from the exact empty Day-1 baseline committed in data/addrlib/fablex-ids.json.
    let baseline_path = root.join("fablex-ids.json");
    let empty_baseline = "{\n  \"format\": 1,\n  \"game\": \"fable\",\n  \"table_version\": 1,\n  \"ids\": {},\n  \"builds\": {}\n}\n";
    fs::write(&baseline_path, empty_baseline).expect("write baseline");
    let baseline_sha_v1 = sha256_hex(empty_baseline.as_bytes());

    // Build 1 (Day 1)
    let (exe1_bytes, tick1, save1, data1) = build_synthetic_exe(0);
    let exe1_path = root.join("Fable_v1.exe");
    fs::write(&exe1_path, &exe1_bytes).expect("write exe1");
    let build1 = sha256_hex(&exe1_bytes);

    let pkg1_dir = root.join("pkg-r1");
    let (m1_sha, p1_sha) = write_package(
        &pkg1_dir,
        "fablex.core",
        1,
        &build1,
        None,
        &[
            SymbolSpec {
                key: "core.frame_tick",
                id: 1,
                kind: IdKind::Function,
                domain: "cap.render",
                contract_revision: 1,
                status: "available",
                rva: tick1,
                owner: None,
                width: None,
                contract_sha256: None,
                record_sha256: None,
            },
            SymbolSpec {
                key: "core.save_load",
                id: 2,
                kind: IdKind::Function,
                domain: "cap.save",
                contract_revision: 1,
                status: "available",
                rva: save1,
                owner: None,
                width: None,
                contract_sha256: None,
                record_sha256: None,
            },
            SymbolSpec {
                key: "core.engine_state",
                id: 3,
                kind: IdKind::Data,
                domain: "cap.core",
                contract_revision: 1,
                status: "available",
                rva: data1,
                owner: None,
                width: None,
                contract_sha256: None,
                record_sha256: None,
            },
        ],
    );

    let cand1_path = root.join("stage/candidate-r1.json");
    let out1 = Command::new(fablex_exe())
        .args(["sync-preview", "--json", "--exe"])
        .arg(&exe1_path)
        .arg("--baseline")
        .arg(&baseline_path)
        .arg("--package")
        .arg(&pkg1_dir)
        .args(["--library", "fablex.core", "--manifest-sha256", &m1_sha])
        .arg("--out-candidate")
        .arg(&cand1_path)
        .output()
        .expect("run sync-preview r1");
    assert!(
        out1.status.success(),
        "sync-preview r1 failed: {}",
        String::from_utf8_lossy(&out1.stderr)
    );

    // Baseline must remain byte-for-byte untouched!
    assert_eq!(
        fs::read_to_string(&baseline_path).expect("read baseline"),
        empty_baseline
    );

    let report1: Value = serde_json::from_slice(&out1.stdout).expect("pure JSON stdout");
    let cand1_bytes = fs::read(&cand1_path).expect("read cand1");
    assert_eq!(report1["schema"], "sledgehammer.sync-preview/1");
    assert_eq!(report1["protocol"], "package-sync-v1");
    assert_eq!(report1["framework"], "fable-ext");
    assert_eq!(report1["library"], "fablex.core");
    assert_eq!(report1["build"], build1);
    assert_eq!(report1["release"], 1);
    assert_eq!(report1["manifest_sha256"], m1_sha);
    assert_eq!(report1["payload_sha256"], p1_sha);
    assert_eq!(report1["baseline_sha256"], baseline_sha_v1);
    assert_eq!(report1["candidate_sha256"], sha256_hex(&cand1_bytes));
    assert_eq!(report1["table_revision"], 2);
    assert_eq!(report1["min_reader"], 1);
    assert_eq!(
        report1["diff"]["added"],
        json!(["core.engine_state", "core.frame_tick", "core.save_load"])
    );
    assert_eq!(report1["diff"]["moved"], json!([]));
    assert_eq!(report1["diff"]["held"], json!([]));
    assert_eq!(report1["diff"]["restored"], json!([]));

    // Candidate must parse strictly and resolve every synthesized signature on Build 1!
    let table1 = IdTable::load(&cand1_path).expect("candidate 1 valid IdTable");
    assert_eq!(table1.builds[&build1].steam_build_id, None);
    assert!(table1.builds[&build1].exe_version.is_empty());
    assert_eq!(table1.ids.len(), 3);
    let img1 = PeImage::from_file_bytes(&exe1_bytes).expect("pe1");
    let res1 = resolve(&table1, &build1, &img1, &ResolveOptions::default());
    assert!(res1.failed.is_empty(), "failures: {:?}", res1.failed);
    assert_eq!(res1.resolved["core.frame_tick"].rva, Rva(tick1));
    assert_eq!(res1.resolved["core.save_load"].rva, Rva(save1));
    assert_eq!(res1.resolved["core.engine_state"].rva, Rva(data1));

    // Also verify synthesized fallback signatures work on an unknown shifted Build 2!
    let (exe2_bytes, tick2, save2, data2) = build_synthetic_exe(0x40);
    let exe2_path = root.join("Fable_v2.exe");
    fs::write(&exe2_path, &exe2_bytes).expect("write exe2");
    let build2 = sha256_hex(&exe2_bytes);
    let img2 = PeImage::from_file_bytes(&exe2_bytes).expect("pe2");
    let fallback_res = resolve(&table1, &build2, &img2, &ResolveOptions::default());
    assert!(
        fallback_res.failed.is_empty(),
        "synthesized fallback sigs failed on shifted build: {:?}",
        fallback_res.failed
    );
    assert_eq!(fallback_res.resolved["core.frame_tick"].rva, Rva(tick2));
    assert_eq!(fallback_res.resolved["core.save_load"].rva, Rva(save2));
    assert_eq!(fallback_res.resolved["core.engine_state"].rva, Rva(data2));

    // Release 2 on Build 2: core.frame_tick moved, core.save_load held, core.engine_state moved.
    let pkg2_dir = root.join("pkg-r2");
    let (m2_sha, _) = write_package(
        &pkg2_dir,
        "fablex.core",
        2,
        &build2,
        Some(&m1_sha),
        &[
            SymbolSpec {
                key: "core.frame_tick",
                id: 1,
                kind: IdKind::Function,
                domain: "cap.render",
                contract_revision: 1,
                status: "available",
                rva: tick2,
                owner: None,
                width: None,
                contract_sha256: None,
                record_sha256: None,
            },
            SymbolSpec {
                key: "core.save_load",
                id: 2,
                kind: IdKind::Function,
                domain: "cap.save",
                contract_revision: 1,
                status: "held",
                rva: 0,
                owner: None,
                width: None,
                contract_sha256: Some(sha256_hex(b"contract:core.save_load:1")),
                record_sha256: Some(sha256_hex(b"record:core.save_load")),
            },
            SymbolSpec {
                key: "core.engine_state",
                id: 3,
                kind: IdKind::Data,
                domain: "cap.core",
                contract_revision: 1,
                status: "available",
                rva: data2,
                owner: None,
                width: None,
                contract_sha256: None,
                record_sha256: None,
            },
        ],
    );

    let cand2_path = root.join("stage/candidate-r2.json");
    let out2 = Command::new(fablex_exe())
        .args(["sync-preview", "--json", "--exe"])
        .arg(&exe2_path)
        .arg("--baseline")
        .arg(&cand1_path)
        .arg("--package")
        .arg(&pkg2_dir)
        .args(["--library", "fablex.core", "--manifest-sha256", &m2_sha])
        .arg("--parent-manifest")
        .arg(pkg1_dir.join("manifest.json"))
        .arg("--out-candidate")
        .arg(&cand2_path)
        .args(["--steam-build-id", "12345", "--exe-version", "1.2.3"])
        .output()
        .expect("run sync-preview r2");
    assert!(
        out2.status.success(),
        "sync-preview r2 failed: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    let report2: Value = serde_json::from_slice(&out2.stdout).expect("report2 json");
    assert_eq!(report2["table_revision"], 3);
    assert_eq!(report2["min_reader"], 2);
    assert_eq!(
        report2["diff"]["moved"],
        json!(["core.engine_state", "core.frame_tick"])
    );
    assert_eq!(report2["diff"]["held"], json!(["core.save_load"]));
    assert_eq!(report2["diff"]["added"], json!([]));

    // Candidate 2 JSON must stamp top-level min_reader = 2 and refuse resolving core.save_load on Build 2!
    let cand2_val: Value =
        serde_json::from_slice(&fs::read(&cand2_path).expect("read cand2")).expect("json");
    assert_eq!(cand2_val["min_reader"], 2);
    let table2 = IdTable::load(&cand2_path).expect("table2 valid");
    assert_eq!(table2.builds[&build2].steam_build_id, Some(12345));
    assert_eq!(table2.builds[&build2].exe_version, "1.2.3");
    assert_eq!(table2.builds[&build1], table1.builds[&build1]);
    assert_eq!(fs::read(&cand1_path).unwrap(), cand1_bytes);
    let cand2_bytes = fs::read(&cand2_path).unwrap();
    assert_eq!(report2["candidate_sha256"], sha256_hex(&cand2_bytes));
    let res2 = resolve(&table2, &build2, &img2, &ResolveOptions::default());
    assert!(res2.failed.contains_key("core.save_load"));
    assert_eq!(res2.resolved["core.frame_tick"].rva, Rva(tick2));
    // Historical Build 1 must still resolve all 3 IDs untouched!
    let res1_after = resolve(&table2, &build1, &img1, &ResolveOptions::default());
    assert!(res1_after.failed.is_empty());

    // Release 3 on Build 2: restore core.save_load -> diff.restored, min_reader drops back to 1!
    let pkg3_dir = root.join("pkg-r3");
    let (m3_sha, _) = write_package(
        &pkg3_dir,
        "fablex.core",
        3,
        &build2,
        Some(&m2_sha),
        &[
            SymbolSpec {
                key: "core.frame_tick",
                id: 1,
                kind: IdKind::Function,
                domain: "cap.render",
                contract_revision: 1,
                status: "available",
                rva: tick2,
                owner: None,
                width: None,
                contract_sha256: None,
                record_sha256: None,
            },
            SymbolSpec {
                key: "core.save_load",
                id: 2,
                kind: IdKind::Function,
                domain: "cap.save",
                contract_revision: 1,
                status: "available",
                rva: save2,
                owner: None,
                width: None,
                contract_sha256: Some(sha256_hex(b"contract:core.save_load:1")),
                record_sha256: Some(sha256_hex(b"record:core.save_load")),
            },
            SymbolSpec {
                key: "core.engine_state",
                id: 3,
                kind: IdKind::Data,
                domain: "cap.core",
                contract_revision: 1,
                status: "available",
                rva: data2,
                owner: None,
                width: None,
                contract_sha256: None,
                record_sha256: None,
            },
        ],
    );
    let cand3_path = root.join("stage/candidate-r3.json");
    let run_r3 = |extra: &[&str]| {
        Command::new(fablex_exe())
            .args(["sync-preview", "--json", "--exe"])
            .arg(&exe2_path)
            .arg("--baseline")
            .arg(&cand2_path)
            .arg("--package")
            .arg(&pkg3_dir)
            .args(["--library", "fablex.core", "--manifest-sha256", &m3_sha])
            .arg("--parent-manifest")
            .arg(pkg2_dir.join("manifest.json"))
            .arg("--out-candidate")
            .arg(&cand3_path)
            .args(extra)
            .output()
            .expect("run sync-preview r3")
    };
    for (flag, value) in [
        ("--steam-build-id", "0"),
        ("--exe-version", "   "),
        ("--steam-build-id", "54321"),
        ("--exe-version", "1.2.4"),
    ] {
        let rejected = run_r3(&[flag, value]);
        assert!(!rejected.status.success());
        assert!(String::from_utf8_lossy(&rejected.stderr).contains(flag));
        assert!(!cand3_path.exists());
        assert_eq!(fs::read(&cand2_path).unwrap(), cand2_bytes);
    }
    let out3 = run_r3(&[]);
    assert!(
        out3.status.success(),
        "sync-preview r3 failed: {}",
        String::from_utf8_lossy(&out3.stderr)
    );
    let table3 = IdTable::load(&cand3_path).unwrap();
    assert_eq!(table3.builds[&build2].steam_build_id, Some(12345));
    assert_eq!(table3.builds[&build2].exe_version, "1.2.3");
    assert_eq!(fs::read(&cand2_path).unwrap(), cand2_bytes);
    let report3: Value = serde_json::from_slice(&out3.stdout).expect("report3 json");
    assert_eq!(report3["table_revision"], 4);
    assert_eq!(report3["min_reader"], 1);
    assert_eq!(report3["diff"]["restored"], json!(["core.save_load"]));
    assert_eq!(
        report3["diff"]["unchanged"],
        json!(["core.engine_state", "core.frame_tick"])
    );
    assert_eq!(report3["diff"]["held"], json!([]));
}

#[test]
fn sync_preview_field_offset_requirements_and_fail_closed_checks() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();

    let game = sample_game(0, false, false);
    let exe_bytes = game.builder.build_file();
    let exe_path = root.join("Fable.exe");
    fs::write(&exe_path, &exe_bytes).expect("write exe");
    let build = sha256_hex(&exe_bytes);

    // Pre-declared baseline with a field_offset ID.
    let baseline_path = root.join("fablex-ids.json");
    let baseline_json = json!({
        "format": 1,
        "game": "fable",
        "table_version": 1,
        "ids": {
            "character.health": {
                "kind": "field_offset",
                "description": "Character health float",
                "field": { "owner": ".?AVCharacter@@", "type": "f32" },
                "signatures": [
                    { "kind": "field_disp", "pattern": "F3 0F 10 81 ?? ?? ?? ??", "offset": 0, "disp_at": 4, "size": 4 }
                ]
            }
        },
        "builds": {}
    });
    fs::write(
        &baseline_path,
        format!(
            "{}\n",
            serde_json::to_string_pretty(&baseline_json).unwrap()
        ),
    )
    .expect("write baseline");

    let pkg_dir = root.join("pkg");
    let (m_sha, _) = write_package(
        &pkg_dir,
        "fablex.core",
        1,
        &build,
        None,
        &[SymbolSpec {
            key: "character.health",
            id: 1,
            kind: IdKind::FieldOffset,
            domain: "cap.stats",
            contract_revision: 1,
            status: "available",
            rva: 0x130,
            owner: Some("Character"),
            width: Some(4),
            contract_sha256: None,
            record_sha256: None,
        }],
    );

    let req_ok = root.join("req-ok.json");
    fs::write(
        &req_ok,
        serde_json::to_vec(&json!({
            "library": "fablex.core",
            "features": [{
                "name": "health-hud",
                "dependencies": [{
                    "key": "character.health",
                    "kind": "field_offset",
                    "domain": "cap.stats",
                    "contract_revision": 1
                }]
            }]
        }))
        .unwrap(),
    )
    .expect("write req-ok");

    let cand_path = root.join("candidate.json");
    let ok = Command::new(fablex_exe())
        .args(["sync-preview", "--json", "--exe"])
        .arg(&exe_path)
        .arg("--baseline")
        .arg(&baseline_path)
        .arg("--package")
        .arg(&pkg_dir)
        .args(["--library", "fablex.core", "--manifest-sha256", &m_sha])
        .arg("--requirements")
        .arg(&req_ok)
        .arg("--out-candidate")
        .arg(&cand_path)
        .output()
        .expect("run sync-preview with field_offset");
    assert!(
        ok.status.success(),
        "expected success: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let updated = IdTable::load(&cand_path).expect("valid candidate");
    assert_eq!(
        updated.builds[&build].offsets["character.health"],
        Rva(0x130)
    );

    // 1. Refuse overwriting --baseline with --out-candidate.
    let overwrite = Command::new(fablex_exe())
        .args(["sync-preview", "--json", "--exe"])
        .arg(&exe_path)
        .arg("--baseline")
        .arg(&baseline_path)
        .arg("--package")
        .arg(&pkg_dir)
        .args(["--library", "fablex.core", "--manifest-sha256", &m_sha])
        .arg("--out-candidate")
        .arg(&baseline_path)
        .output()
        .expect("run overwrite check");
    assert!(!overwrite.status.success());

    // 2. Refuse tampered --manifest-sha256.
    let bad_pin = Command::new(fablex_exe())
        .args(["sync-preview", "--json", "--exe"])
        .arg(&exe_path)
        .arg("--baseline")
        .arg(&baseline_path)
        .arg("--package")
        .arg(&pkg_dir)
        .args([
            "--library",
            "fablex.core",
            "--manifest-sha256",
            &"0".repeat(64),
        ])
        .arg("--out-candidate")
        .arg(root.join("bad-pin.json"))
        .output()
        .expect("run bad pin");
    assert!(!bad_pin.status.success());
    assert!(!root.join("bad-pin.json").exists());

    // 3. Refuse undeclared brand-new field_offset ID.
    let empty_base = root.join("empty.json");
    fs::write(
        &empty_base,
        "{\n  \"format\": 1,\n  \"game\": \"fable\",\n  \"table_version\": 1,\n  \"ids\": {},\n  \"builds\": {}\n}\n",
    )
    .expect("write empty");
    let new_field = Command::new(fablex_exe())
        .args(["sync-preview", "--json", "--exe"])
        .arg(&exe_path)
        .arg("--baseline")
        .arg(&empty_base)
        .arg("--package")
        .arg(&pkg_dir)
        .args(["--library", "fablex.core", "--manifest-sha256", &m_sha])
        .arg("--out-candidate")
        .arg(root.join("new-field.json"))
        .output()
        .expect("run undeclared field_offset");
    assert!(!new_field.status.success());
    assert!(!root.join("new-field.json").exists());

    // 4. Refuse unsatisfied required dependency in --requirements.
    let req_bad = root.join("req-bad.json");
    fs::write(
        &req_bad,
        serde_json::to_vec(&json!({
            "library": "fablex.core",
            "features": [{
                "name": "missing-feature",
                "dependencies": [{
                    "key": "character.stamina",
                    "kind": "field_offset",
                    "domain": "cap.stats",
                    "contract_revision": 1
                }]
            }]
        }))
        .unwrap(),
    )
    .expect("write req-bad");
    let bad_req = Command::new(fablex_exe())
        .args(["sync-preview", "--json", "--exe"])
        .arg(&exe_path)
        .arg("--baseline")
        .arg(&baseline_path)
        .arg("--package")
        .arg(&pkg_dir)
        .args(["--library", "fablex.core", "--manifest-sha256", &m_sha])
        .arg("--requirements")
        .arg(&req_bad)
        .arg("--out-candidate")
        .arg(root.join("bad-req.json"))
        .output()
        .expect("run bad req");
    assert!(!bad_req.status.success());

    // 5. Refuse UTF-8 BOM baseline cleanly.
    let bom_base = root.join("bom.json");
    let mut bom = vec![0xEF, 0xBB, 0xBF];
    bom.extend_from_slice(
        b"{\"format\":1,\"game\":\"fable\",\"table_version\":1,\"ids\":{},\"builds\":{}}\n",
    );
    fs::write(&bom_base, bom).expect("write bom");
    let bom_res = Command::new(fablex_exe())
        .args(["sync-preview", "--json", "--exe"])
        .arg(&exe_path)
        .arg("--baseline")
        .arg(&bom_base)
        .arg("--package")
        .arg(&pkg_dir)
        .args(["--library", "fablex.core", "--manifest-sha256", &m_sha])
        .arg("--out-candidate")
        .arg(root.join("bom-cand.json"))
        .output()
        .expect("run bom check");
    assert!(!bom_res.status.success());
    assert!(
        String::from_utf8_lossy(&bom_res.stderr).contains("UTF-8 BOM"),
        "expected BOM hint, got: {}",
        String::from_utf8_lossy(&bom_res.stderr)
    );
}

#[test]
fn day1_field_offset_sync_via_verified_field_specs_and_tamper_rejections() {
    use fablex_bridge_api::ValueType;

    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();

    // `tick_code` in `build_synthetic_exe(0)` has `mov eax, [rax + 0x10]` (`8B 40 10`)
    // right after `lea rax, [rip + disp32]` (`48 8D 05 ?? ?? ?? ??`).
    let (exe_bytes, _, _, _) = build_synthetic_exe(0);
    let build = sha256_hex(&exe_bytes);
    let exe_path = root.join("Fable.exe");
    fs::write(&exe_path, &exe_bytes).expect("write exe");

    let empty_base = root.join("empty-ids.json");
    fs::write(
        &empty_base,
        "{\n  \"format\": 1,\n  \"game\": \"fable\",\n  \"table_version\": 1,\n  \"ids\": {},\n  \"builds\": {}\n}\n",
    )
    .expect("write empty baseline");

    let pkg_dir = root.join("pkg-field-day1");
    let (m_sha, _) = write_package(
        &pkg_dir,
        "fablex.core",
        1,
        &build,
        None,
        &[SymbolSpec {
            key: "player.health",
            id: 1,
            kind: IdKind::FieldOffset,
            domain: "cap.player",
            contract_revision: 1,
            status: "available",
            rva: 0x10,
            owner: Some("PlayerCharacter"),
            width: Some(4),
            contract_sha256: None,
            record_sha256: None,
        }],
    );

    let field_insn_sig = json!({
        "kind": "field_insn",
        "pattern": "48 83 EC 28 48 8D 05 ?? ?? ?? ?? 8B 40 ?? 48 83 C4 28 C3",
        "offset": 0,
        "insn_index": 2,
        "base_reg": 0
    });

    let valid_specs = json!({
        "schema": "sledgehammer.field-specs/1",
        "library": "fablex.core",
        "build": build,
        "fields": {
            "player.health": {
                "owner": ".?AVPlayerCharacter@@",
                "type": "f32",
                "width": 4,
                "offset": 0x10,
                "signatures": [field_insn_sig]
            }
        }
    });
    let specs_bytes = serde_json::to_vec_pretty(&valid_specs).unwrap();
    let specs_sha = sha256_hex(&specs_bytes);
    let specs_path = root.join("field-specs.json");
    fs::write(&specs_path, &specs_bytes).expect("write field-specs");

    // 1. Happy path: verified --field-specs declares brand-new Day-1 field_offset on empty baseline!
    let cand_path = root.join("candidate-day1-field.json");
    let ok = Command::new(fablex_exe())
        .args(["sync-preview", "--json", "--exe"])
        .arg(&exe_path)
        .arg("--baseline")
        .arg(&empty_base)
        .arg("--package")
        .arg(&pkg_dir)
        .args(["--library", "fablex.core", "--manifest-sha256", &m_sha])
        .arg("--field-specs")
        .arg(&specs_path)
        .args(["--field-specs-sha256", &specs_sha])
        .arg("--out-candidate")
        .arg(&cand_path)
        .output()
        .expect("run day1 field_offset sync-preview");
    assert!(
        ok.status.success(),
        "expected day1 field_offset success, stderr={}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let summary: Value = serde_json::from_slice(&ok.stdout).expect("json summary");
    assert_eq!(summary["diff"]["added"], json!(["player.health"]));

    let table = IdTable::load(&cand_path).expect("candidate IdTable validates cleanly");
    let entry = &table.ids["player.health"];
    assert_eq!(entry.kind, IdKind::FieldOffset);
    let field = entry.field.as_ref().expect("field metadata populated");
    assert_eq!(field.owner, ".?AVPlayerCharacter@@");
    assert_eq!(field.value_type, ValueType::F32);
    assert_eq!(entry.signatures.len(), 1);
    assert_eq!(table.builds[&build].offsets["player.health"], Rva(0x10));

    // Verify fallback resolution works cleanly on the EXE without stored build offsets too!
    let img = PeImage::from_file_bytes(&exe_bytes).expect("pe image");
    let mut scan_only = table.clone();
    scan_only.builds.clear();
    let res = resolve(&scan_only, &build, &img, &ResolveOptions::default());
    assert_eq!(
        res.resolved.get("player.health").map(|r| r.rva),
        Some(Rva(0x10))
    );

    // 2. Tampered --field-specs-sha256 fails closed without writing output.
    let bad_sha_out = root.join("bad-sha.json");
    let bad_sha = Command::new(fablex_exe())
        .args(["sync-preview", "--json", "--exe"])
        .arg(&exe_path)
        .arg("--baseline")
        .arg(&empty_base)
        .arg("--package")
        .arg(&pkg_dir)
        .args(["--library", "fablex.core", "--manifest-sha256", &m_sha])
        .arg("--field-specs")
        .arg(&specs_path)
        .args(["--field-specs-sha256", &"f".repeat(64)])
        .arg("--out-candidate")
        .arg(&bad_sha_out)
        .output()
        .expect("run bad specs sha");
    assert!(!bad_sha.status.success());
    assert!(!bad_sha_out.exists());

    // 3. Mismatched field type width (f64 = 8B vs manifest width = 4B) fails closed.
    let bad_width_doc = json!({
        "schema": "sledgehammer.field-specs/1",
        "library": "fablex.core",
        "build": build,
        "fields": {
            "player.health": {
                "owner": "PlayerCharacter",
                "type": "f64",
                "width": 8,
                "offset": 0x10,
                "signatures": [field_insn_sig]
            }
        }
    });
    let bw_bytes = serde_json::to_vec_pretty(&bad_width_doc).unwrap();
    let bw_sha = sha256_hex(&bw_bytes);
    let bw_path = root.join("bad-width-specs.json");
    fs::write(&bw_path, &bw_bytes).unwrap();
    let bad_width = Command::new(fablex_exe())
        .args(["sync-preview", "--json", "--exe"])
        .arg(&exe_path)
        .arg("--baseline")
        .arg(&empty_base)
        .arg("--package")
        .arg(&pkg_dir)
        .args(["--library", "fablex.core", "--manifest-sha256", &m_sha])
        .arg("--field-specs")
        .arg(&bw_path)
        .args(["--field-specs-sha256", &bw_sha])
        .arg("--out-candidate")
        .arg(root.join("bad-width-out.json"))
        .output()
        .expect("run bad width");
    assert!(!bad_width.status.success());

    // 4. Signature resolving to wrong offset (or non-field signature) fails closed.
    let bad_sig_doc = json!({
        "schema": "sledgehammer.field-specs/1",
        "library": "fablex.core",
        "build": build,
        "fields": {
            "player.health": {
                "owner": "PlayerCharacter",
                "type": "f32",
                "width": 4,
                "offset": 0x10,
                "signatures": [{ "kind": "pattern", "pattern": "48 83 EC 28 48 8D 05", "offset": 0 }]
            }
        }
    });
    let bs_bytes = serde_json::to_vec_pretty(&bad_sig_doc).unwrap();
    let bs_sha = sha256_hex(&bs_bytes);
    let bs_path = root.join("bad-sig-specs.json");
    fs::write(&bs_path, &bs_bytes).unwrap();
    let bad_sig = Command::new(fablex_exe())
        .args(["sync-preview", "--json", "--exe"])
        .arg(&exe_path)
        .arg("--baseline")
        .arg(&empty_base)
        .arg("--package")
        .arg(&pkg_dir)
        .args(["--library", "fablex.core", "--manifest-sha256", &m_sha])
        .arg("--field-specs")
        .arg(&bs_path)
        .args(["--field-specs-sha256", &bs_sha])
        .arg("--out-candidate")
        .arg(root.join("bad-sig-out.json"))
        .output()
        .expect("run bad sig");
    assert!(!bad_sig.status.success());
}
