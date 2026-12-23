//! Clean-room ForzaTech Day-1 + Day-2 release rehearsal fixture suite.
//!
//! Validates all shipped Fable-EXT Day-1 artifacts together against synthetic ForzaTech-shaped
//! x64 PE builds (`Build v1 -> Build v2`) with zero real game files:
//!
//! 1. `sledgehammer.toml`, `engine-packs/forzatech.json`, and `run-directions/fable.json`
//!    parse, cross-validate (`Directions::check_pack`), recognize synthetic ForzaTech installs
//!    (`.modelbin` / `.swatchbin` / `.materialbin`) with zero false positives, and enforce
//!    hazard gating (`fh6` refuses discovery probes + requires firewall block; `fable` warns;
//!    unlisted titles refuse discovery probes).
//! 2. `fablex recon <Fable_v1.exe> --json` runs cleanly offline on a synthetic PE32+ image.
//! 3. Day-1 `fablex sync-preview --field-specs` applies onto the real empty
//!    `data/addrlib/fablex-ids.json` baseline (without mutating it), adding core lifecycle
//!    functions (`game.world_loaded`, `game.save_game`, `game.load_game`, `ui.pause_menu.open`)
//!    and a typed Day-1 `field_offset` (`character.health`, `f32`, `0x74`), resolving cleanly
//!    with `0` wrong bindings on Build v1.
//! 4. Day-2 Build v1 -> Build v2 patch rehearsal (`fablex sync-preview --parent-manifest` +
//!    `--field-specs`) handles moved functions, a `disp8 (0x74) -> disp32 (0x90)` shifted
//!    `field_offset`, and a fail-closed `held` tombstone (`ui.pause_menu.open`, `min_reader = 2`),
//!    preserving historical Build v1 resolution while resolving Build v2 with `0` wrong bindings.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use fablex_addrlib::testing::{section_rva, Blob, PeBuilder, SCN_CODE, SCN_DATA, SCN_RDATA};
use fablex_addrlib::{resolve, IdKind, IdTable, PeImage, ResolveOptions, Rva, Signature};
use fablex_bridge_api::ValueType;
use fablex_cli::commands::addrlib::sha256_hex;
use serde_json::{json, Value};
use sledgehammer_discover::engine_pack::identify::{identify, InstallFacts};
use sledgehammer_discover::engine_pack::pack::{Effect, Pack};
use sledgehammer_discover::shrt_writer::pack;
use sledgehammer_scan::{PeImage as ScanPeImage, RuntimeEntry, RuntimeTable, RUNTIME_TABLE_SCHEMA};
use tempfile::TempDir;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("fable-ext repo root")
}

fn readiness(table: &Path, exe: Option<&Path>, canary: Option<&Path>, expected: i32) -> Value {
    let mut cmd = Command::new(fablex_exe());
    cmd.args(["addrlib", "readiness", "--json", "--table"])
        .arg(table);
    if let Some(path) = exe {
        cmd.arg("--exe").arg(path);
    }
    if let Some(path) = canary {
        cmd.arg("--report").arg(path);
    }
    let out = cmd.output().unwrap();
    assert_eq!(out.status.code(), Some(expected), "{out:?}");
    let result: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(result["schema"], "fablex.addrlib-readiness/1");
    assert_eq!(result["passed"], expected == 0);
    assert!(!result.to_string().contains("Fable_v"));
    result
}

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

fn encode_mov_eax_rcx(disp: u32) -> Vec<u8> {
    if disp <= 0x7F {
        vec![0x8B, 0x41, disp as u8]
    } else {
        let mut v = vec![0x8B, 0x81];
        v.extend_from_slice(&disp.to_le_bytes());
        v
    }
}

struct SyntheticForzaBuild {
    bytes: Vec<u8>,
    sha256: String,
    world_loaded: u32,
    save_game: u32,
    load_game: u32,
    pause_open: u32,
    health_offset: u32,
}

/// Builds a synthetic ForzaTech-shaped PE32+ executable with 4 distinct gameplay functions
/// plus a `PlayerCharacter::health` field access that crosses `disp8 (0x74) -> disp32 (0x90)`
/// between Build v1 (`build2 == false`) and Build v2 (`build2 == true`).
fn build_synthetic_forzatech_exe(build2: bool) -> SyntheticForzaBuild {
    let text_rva = section_rva(0);
    let rdata_rva = section_rva(1);
    let data_rva = section_rva(2);

    let mut text = Blob::code(text_rva, 0x1000);
    // A `ret` without exception data: a leaf function nothing can confirm as a start.
    text.put(0xF00, &[0xC3]);
    let mut rdata = Blob::data(rdata_rva, 0x800);
    let data = Blob::data(data_rva, 0x400);

    let s_world = rdata.put_cstr(0x20, "ForzaTech::WorldLoaded");
    let s_save = rdata.put_cstr(0x60, "ForzaTech::SaveGame");
    let s_load = rdata.put_cstr(0xA0, "ForzaTech::LoadGame");
    let s_pause = rdata.put_cstr(
        0xE0,
        if build2 {
            "ForzaTech::PauseMenuRewritten"
        } else {
            "ForzaTech::PauseMenuOpen"
        },
    );

    let shift = if build2 { 0x80 } else { 0x00 };
    let health_offset: u32 = if build2 { 0x90 } else { 0x74 };

    // 1. game.world_loaded — references "ForzaTech::WorldLoaded" + reads PlayerCharacter::health
    let world_off = 0x40 + shift;
    let world_loaded = text.put(world_off, &[0x48, 0x83, 0xEC, 0x28]);
    text.put_lea_rcx(world_off + 4, s_world);
    // insn 0 (at lea): lea rcx, [rip + s_world]
    // insn 1: xor r8d, r8d
    // insn 2: mov r9d, 0x2468ACE0
    // insn 3: mov eax, [rcx + health_offset]
    let mut world_tail = vec![0x45, 0x31, 0xC0, 0x41, 0xB9, 0xE0, 0xAC, 0x68, 0x24];
    world_tail.extend_from_slice(&encode_mov_eax_rcx(health_offset));
    world_tail.extend_from_slice(&[0x48, 0x83, 0xC4, 0x28, 0xC3]);
    text.put(world_off + 11, &world_tail);

    // Save and load return another constant in Build v2, so patterns made on v1 miss there.
    let changed: u8 = if build2 { 0x10 } else { 0x00 };

    // 2. game.save_game
    let save_off = 0x180 + shift;
    let save_game = text.put(save_off, &[0x40, 0x53, 0x48, 0x83, 0xEC, 0x20]);
    text.put_lea_rcx(save_off + 6, s_save);
    text.put(
        save_off + 13,
        &[
            0xB8,
            changed | 0x01,
            0x00,
            0x00,
            0x00,
            0x48,
            0x83,
            0xC4,
            0x20,
            0x5B,
            0xC3,
        ],
    );

    // 3. game.load_game
    let load_off = 0x280 + shift;
    let load_game = text.put(load_off, &[0x40, 0x55, 0x48, 0x83, 0xEC, 0x20]);
    text.put_lea_rcx(load_off + 6, s_load);
    text.put(
        load_off + 13,
        &[
            0xB8,
            changed | 0x02,
            0x00,
            0x00,
            0x00,
            0x48,
            0x83,
            0xC4,
            0x20,
            0x5D,
            0xC3,
        ],
    );

    // 4. ui.pause_menu.open (present in Build v1, rewritten/held in Build v2)
    let pause_off = 0x380 + shift;
    let pause_open = text.put(pause_off, &[0x40, 0x57, 0x48, 0x83, 0xEC, 0x20]);
    text.put_lea_rcx(pause_off + 6, s_pause);
    text.put(
        pause_off + 13,
        &[
            0xB8, 0x03, 0x00, 0x00, 0x00, 0x48, 0x83, 0xC4, 0x20, 0x5F, 0xC3,
        ],
    );

    // The lifecycle audit requires positive function-start evidence.
    rdata.put_u32(0x700, 1); // UNWIND_INFO version 1, no chained entries.
    let pdata_rva = section_rva(3);
    let mut pdata = Blob::data(pdata_rva, 48);
    for (index, start) in [world_loaded, save_game, load_game, pause_open]
        .into_iter()
        .enumerate()
    {
        pdata.put_u32(index * 12, start);
        pdata.put_u32(index * 12 + 4, start + 32);
        pdata.put_u32(index * 12 + 8, rdata_rva + 0x700);
    }
    let bytes = PeBuilder::new()
        .section(".text", SCN_CODE, text.bytes)
        .section(".rdata", SCN_RDATA, rdata.bytes)
        .section(".data", SCN_DATA, data.bytes)
        .section(".pdata", SCN_RDATA, pdata.bytes)
        .data_directory(3, pdata_rva, 48)
        .build_file();
    let sha256 = sha256_hex(&bytes);

    SyntheticForzaBuild {
        bytes,
        sha256,
        world_loaded,
        save_game,
        load_game,
        pause_open,
        health_offset,
    }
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
fn forzatech_pack_directions_and_manifest_rehearsal() {
    let root = repo_root();

    // 1. Validate real sledgehammer.toml wiring.
    let manifest_raw = fs::read_to_string(root.join("sledgehammer.toml")).expect("read manifest");
    let manifest: toml::Value = toml::from_str(&manifest_raw).expect("parse sledgehammer.toml");
    assert_eq!(manifest["id"].as_str(), Some("fable-ext"));
    let profile = &manifest["profiles"].as_array().expect("profiles")[0];
    assert_eq!(profile["id"].as_str(), Some("fable"));
    assert_eq!(profile["exe"].as_str(), Some("Fable.exe"));
    assert_eq!(
        profile["engine_pack"].as_str(),
        Some("engine-packs/forzatech.json")
    );
    assert_eq!(
        profile["directions"].as_str(),
        Some("run-directions/fable.json")
    );
    assert_eq!(
        profile["sync"]["protocol"].as_str(),
        Some("package-sync-v1")
    );
    assert_eq!(profile["sync"]["library"].as_str(), Some("fablex.core"));
    assert_eq!(
        profile["sync"]["table_path"].as_str(),
        Some("data/addrlib/fablex-ids.json")
    );

    // 2. Parse real engine-packs/forzatech.json and run-directions/fable.json together.
    let pack_bytes =
        fs::read(root.join("engine-packs/forzatech.json")).expect("read forzatech.json");
    let pack = Pack::parse(&pack_bytes).expect("forzatech.json must pass Pack::parse");
    assert_eq!(pack.id, "forzatech");

    let dir_bytes = fs::read(root.join("run-directions/fable.json")).expect("read fable.json");
    let directions: Value =
        serde_json::from_slice(&dir_bytes).expect("fable.json must parse as valid JSON");
    assert_eq!(
        directions["schema"].as_str(),
        Some("sledgehammer.run-directions/1")
    );
    assert_eq!(directions["game"]["pack"].as_str(), Some(pack.id.as_str()));
    assert_eq!(directions["game"]["title"].as_str(), Some("fable"));
    assert_eq!(directions["game"]["exe"].as_str(), Some("Fable.exe"));
    assert!(pack.titles.iter().any(|t| t.id == "fable"));
    assert_eq!(
        directions["wishes"].as_array().expect("wishes array").len(),
        10
    );

    // 3. Verify ForzaTech recognition + hazard gating on synthetic install folders.
    let b1 = build_synthetic_forzatech_exe(false);
    let scan_img = ScanPeImage::from_file_bytes(&b1.bytes).expect("scan pe");
    let cat = sledgehammer_discover::catalog::harvest(&scan_img);

    let ft_dir = TempDir::new().expect("tempdir");
    let assets = ft_dir.path().join("media");
    fs::create_dir_all(&assets).expect("mkdir media");
    for i in 0..20 {
        fs::write(assets.join(format!("mesh_{i}.modelbin")), b"placeholder").expect("modelbin");
        fs::write(assets.join(format!("tex_{i}.swatchbin")), b"placeholder").expect("swatchbin");
    }
    for i in 0..5 {
        fs::write(assets.join(format!("mat_{i}.materialbin")), b"placeholder")
            .expect("materialbin");
    }

    let mut ft_facts = InstallFacts::from_image(&scan_img, &cat);
    ft_facts.add_install(ft_dir.path()).expect("add install");

    // Listed target `fable`: recognizes ForzaTech (score 5/3), emits Warn, does NOT refuse probes.
    let fable_id = identify(
        &b1.bytes,
        &scan_img,
        &ft_facts,
        true,
        std::slice::from_ref(&pack),
        "Fable.exe",
        Some("fable"),
    )
    .expect("identify fable");
    assert_eq!(fable_id.applies, vec!["forzatech"]);
    assert_eq!(fable_id.packs[0].score, 5);
    assert!(fable_id.packs[0].effects.contains(&Effect::Warn));
    assert!(!fable_id.packs[0]
        .effects
        .contains(&Effect::RefuseDiscoveryProbes));

    // Listed gate-only `fh6`: enforces BOTH RefuseDiscoveryProbes and RequireFirewallBlock.
    let fh6_id = identify(
        &b1.bytes,
        &scan_img,
        &ft_facts,
        true,
        std::slice::from_ref(&pack),
        "ForzaHorizon6.exe",
        Some("fh6"),
    )
    .expect("identify fh6");
    assert!(fh6_id.packs[0]
        .effects
        .contains(&Effect::RefuseDiscoveryProbes));
    assert!(fh6_id.packs[0]
        .effects
        .contains(&Effect::RequireFirewallBlock));

    // Unlisted ForzaTech title: refuses discovery probes by default.
    let unlisted_id = identify(
        &b1.bytes,
        &scan_img,
        &ft_facts,
        true,
        std::slice::from_ref(&pack),
        "UnknownForzaTech.exe",
        None,
    )
    .expect("identify unlisted");
    assert_eq!(unlisted_id.applies, vec!["forzatech"]);
    assert!(unlisted_id.packs[0]
        .effects
        .contains(&Effect::RefuseDiscoveryProbes));

    // Non-ForzaTech install (only 3 .modelbin files) must NOT false-positive.
    let other_dir = TempDir::new().expect("tempdir");
    for i in 0..3 {
        fs::write(other_dir.path().join(format!("m_{i}.modelbin")), b"x").expect("write");
    }
    let mut other_facts = InstallFacts::from_image(&scan_img, &cat);
    other_facts
        .add_install(other_dir.path())
        .expect("add other");
    let non_ft = identify(
        &b1.bytes,
        &scan_img,
        &other_facts,
        true,
        std::slice::from_ref(&pack),
        "OtherGame.exe",
        None,
    )
    .expect("identify non-ft");
    assert!(non_ft.applies.is_empty());
}

fn assert_candidate_readiness(
    baseline_path: &Path,
    cand1_path: &Path,
    exe1_path: &Path,
    exe2_path: &Path,
) {
    assert_eq!(
        readiness(baseline_path, None, None, 2)["ids"][0]["status"],
        "missing"
    );
    assert_eq!(
        readiness(cand1_path, None, None, 2)["scope"],
        "inventory_only"
    );
    assert_eq!(
        readiness(cand1_path, Some(exe2_path), None, 2)["ids"][0]["status"],
        "unknown_build"
    );
    let ready = readiness(cand1_path, Some(exe1_path), None, 0);
    assert_eq!(ready["canary"], "not_supplied");
    let warnings = ready["warnings"].to_string();
    assert!(warnings.contains("game.save_game: success_return"));
    assert!(!warnings.contains("game.load_game: success_return"));
    assert_eq!(ready["ids"][3]["required"], false);
    assert_eq!(ready["ids"][3]["status"], "missing");
}

fn assert_signature_readiness(
    table1: &IdTable,
    b1: &SyntheticForzaBuild,
    altered: &Path,
    exe1_path: &Path,
) {
    let id = "game.world_loaded";
    // Both starts are valid, but the signatures identify the opposite functions.
    let mut swapped = table1.clone();
    let offsets = &mut swapped.builds.get_mut(&b1.sha256).unwrap().offsets;
    offsets.insert(id.into(), Rva(b1.save_game));
    offsets.insert("game.save_game".into(), Rva(b1.world_loaded));
    fs::write(altered, swapped.to_json().unwrap()).unwrap();
    let audit = readiness(altered, Some(exe1_path), None, 2);
    assert_eq!(audit["ids"][0]["status"], "signature_mismatch");
    assert_eq!(audit["ids"][1]["status"], "signature_mismatch");
    assert!(audit["next_steps"].to_string().contains("Compare all hits"));

    let mut conflicting = table1.clone();
    conflicting
        .ids
        .get_mut(id)
        .unwrap()
        .signatures
        .push(table1.ids["game.save_game"].signatures[0].clone());
    fs::write(altered, conflicting.to_json().unwrap()).unwrap();
    let audit = readiness(altered, Some(exe1_path), None, 2);
    assert_eq!(audit["ids"][0]["status"], "signature_mismatch");

    let historical = Signature::StringRef {
        string: "EarlierFixtureOnly".into(),
        offset: 0,
        rip: None,
    };
    let mut prior = table1.clone();
    prior
        .ids
        .get_mut(id)
        .unwrap()
        .signatures
        .insert(0, historical.clone());
    fs::write(altered, prior.to_json().unwrap()).unwrap();
    let audit = readiness(altered, Some(exe1_path), None, 0);
    assert!(!audit["warnings"]
        .to_string()
        .contains("structural checks only"));
    assert_eq!(audit["ids"][0]["status"], "verified");
    prior.ids.get_mut(id).unwrap().signatures = vec![historical.clone()];
    fs::write(altered, prior.to_json().unwrap()).unwrap();
    let audit = readiness(altered, Some(exe1_path), None, 2);
    assert_eq!(audit["passed"], false);
    assert_eq!(audit["ids"][0]["status"], "structural_only");
    assert!(audit["next_steps"]
        .to_string()
        .contains("matching signature for this exact build"));
    assert!(audit["warnings"]
        .to_string()
        .contains("game.world_loaded: structural checks only"));

    // An absent signature list still fails the strict table reader.
    prior.ids.get_mut(id).unwrap().signatures.clear();
    let err = IdTable::from_json(&prior.to_json().unwrap()).unwrap_err();
    assert!(err
        .to_string()
        .contains("needs at least one fallback signature"));

    let mut optional = table1.clone();
    optional
        .ids
        .insert("game.update".into(), table1.ids[id].clone());
    optional
        .builds
        .get_mut(&b1.sha256)
        .unwrap()
        .offsets
        .insert("game.update".into(), Rva(b1.pause_open));
    fs::write(altered, optional.to_json().unwrap()).unwrap();
    let audit = readiness(altered, Some(exe1_path), None, 0);
    assert_eq!(audit["ids"][3]["status"], "signature_mismatch");

    optional.ids.get_mut("game.update").unwrap().signatures = vec![historical];
    fs::write(altered, optional.to_json().unwrap()).unwrap();
    let audit = readiness(altered, Some(exe1_path), None, 0);
    assert_eq!(audit["ids"][3]["status"], "structural_only");
    assert_eq!(audit["passed"], true);

    assert_resolution_failures(table1, altered, exe1_path);
}

fn assert_resolution_failures(table: &IdTable, altered: &Path, exe: &Path) {
    let id = "game.world_loaded";
    // Shared by the save and load prologues.
    let ambiguous: Signature = serde_json::from_value(json!({
        "kind": "pattern", "pattern": "48 83 EC 20 48 8D 0D"
    }))
    .unwrap();
    let invalid = Signature::StringRef {
        string: "ForzaTech::WorldLoaded".into(),
        offset: -0x10000,
        rip: None,
    };
    let mut candidate = table.clone();
    for (sig, status, advice) in [
        (ambiguous.clone(), "signature_ambiguous", "one unique match"),
        (invalid.clone(), "signature_invalid", "offset and operand"),
    ] {
        candidate.ids.get_mut(id).unwrap().signatures =
            vec![table.ids[id].signatures[0].clone(), sig];
        fs::write(altered, candidate.to_json().unwrap()).unwrap();
        let audit = readiness(altered, Some(exe), None, 2);
        assert_eq!(audit["ids"][0]["status"], status);
        assert!(audit["next_steps"].to_string().contains(advice));
        assert!(!audit["warnings"]
            .to_string()
            .contains("structural checks only"));
    }
    candidate.ids.get_mut(id).unwrap().signatures = vec![
        ambiguous,
        invalid,
        table.ids["game.save_game"].signatures[0].clone(),
    ];
    fs::write(altered, candidate.to_json().unwrap()).unwrap();
    let audit = readiness(altered, Some(exe), None, 2);
    assert_eq!(audit["ids"][0]["status"], "signature_mismatch");
    for detail in [
        "matches multiple locations",
        "out-of-bounds",
        "different address",
    ] {
        assert!(audit["warnings"].to_string().contains(detail));
    }
}

fn assert_invalid_candidates(
    table1: &IdTable,
    b1: &SyntheticForzaBuild,
    altered: &Path,
    exe1_path: &Path,
    baseline_path: &Path,
) {
    let id = "game.world_loaded";
    for status in [
        "unrecorded",
        "held",
        "invalid",
        "unconfirmed_start",
        "duplicate_rva",
        "wrong_kind",
        "sample",
    ] {
        let mut candidate = table1.clone();
        let build = candidate.builds.get_mut(&b1.sha256).unwrap();
        build.offsets.remove(id);
        match status {
            "unrecorded" => build.offsets.clear(),
            "held" => {
                build.held.insert(id.into());
            }
            "invalid" => {
                build.offsets.insert(id.into(), Rva(b1.world_loaded + 1));
            }
            "unconfirmed_start" => {
                build.offsets.insert(id.into(), Rva(section_rva(0) + 0xF00));
            }
            "duplicate_rva" => {
                build.offsets.insert(id.into(), Rva(b1.save_game));
            }
            "wrong_kind" => {
                candidate
                    .ids
                    .insert(id.into(), table1.ids["character.health"].clone());
            }
            _ => {
                build.offsets.insert(id.into(), Rva(b1.world_loaded));
                candidate
                    .ids
                    .insert("recon.sample_function".into(), table1.ids[id].clone());
            }
        }
        fs::write(altered, candidate.to_json().unwrap()).unwrap();
        let audit = readiness(altered, Some(exe1_path), None, 2);
        if status == "sample" {
            assert!(audit["blockers"]
                .to_string()
                .contains("recon.sample_function"));
        } else {
            assert_eq!(audit["ids"][0]["status"], status);
        }
        if status == "unrecorded" {
            for path in [altered, baseline_path] {
                let out = Command::new(fablex_exe())
                    .args(["addrlib", "validate"])
                    .arg(path)
                    .arg("--exe")
                    .arg(exe1_path)
                    .output()
                    .unwrap();
                assert!(!out.status.success());
                assert!(out.stdout.is_empty());
            }
        }
    }
}

#[test]
fn forzatech_day1_and_day2_patch_rehearsal_end_to_end() {
    let repo = repo_root();
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();

    let b1 = build_synthetic_forzatech_exe(false);
    let b2 = build_synthetic_forzatech_exe(true);
    let exe1_path = root.join("Fable_v1.exe");
    let exe2_path = root.join("Fable_v2.exe");
    fs::write(&exe1_path, &b1.bytes).expect("write v1 exe");
    fs::write(&exe2_path, &b2.bytes).expect("write v2 exe");

    // 1. Day-1 offline PE32+ triage via `fablex recon`.
    let recon = Command::new(fablex_exe())
        .args(["recon"])
        .arg(&exe1_path)
        .arg("--json")
        .output()
        .expect("run fablex recon");
    assert!(
        recon.status.success(),
        "fablex recon failed: {}",
        String::from_utf8_lossy(&recon.stderr)
    );
    let recon_json: Value = serde_json::from_slice(&recon.stdout).expect("recon json");
    assert!(recon_json.is_object());

    // 2. Copy the REAL shipped empty Day-1 baseline `data/addrlib/fablex-ids.json`.
    let real_empty_bytes =
        fs::read(repo.join("data/addrlib/fablex-ids.json")).expect("read real fablex-ids.json");
    let base_before_sha = sha256_hex(&real_empty_bytes);
    let baseline_path = root.join("fablex-ids.json");
    fs::write(&baseline_path, &real_empty_bytes).expect("copy baseline");

    // Displacement-width-resilient FieldInsn signature surviving 0x74 (disp8) -> 0x90 (disp32).
    let health_sig = json!({
        "kind": "field_insn",
        "string": "ForzaTech::WorldLoaded",
        "offset": 0,
        "insn_index": 3,
        "base_reg": 1
    });

    // --- Day 1 (Release 1 on Build v1): empty baseline -> 4 functions + 1 typed field_offset ---
    let pkg1_dir = root.join("pkg-r1");
    let pause_contract = sha256_hex(b"contract:ui.pause_menu.open:1");
    let pause_record = sha256_hex(b"record:ui.pause_menu.open");
    let (m1_sha, _) = write_package(
        &pkg1_dir,
        "fablex.core",
        1,
        &b1.sha256,
        None,
        &[
            SymbolSpec {
                key: "game.world_loaded",
                id: 1,
                kind: IdKind::Function,
                domain: "cap.world",
                contract_revision: 1,
                status: "available",
                rva: b1.world_loaded,
                owner: None,
                width: None,
                contract_sha256: None,
                record_sha256: None,
            },
            SymbolSpec {
                key: "game.save_game",
                id: 2,
                kind: IdKind::Function,
                domain: "cap.save",
                contract_revision: 1,
                status: "available",
                rva: b1.save_game,
                owner: None,
                width: None,
                contract_sha256: None,
                record_sha256: None,
            },
            SymbolSpec {
                key: "game.load_game",
                id: 3,
                kind: IdKind::Function,
                domain: "cap.save",
                contract_revision: 1,
                status: "available",
                rva: b1.load_game,
                owner: None,
                width: None,
                contract_sha256: None,
                record_sha256: None,
            },
            SymbolSpec {
                key: "ui.pause_menu.open",
                id: 4,
                kind: IdKind::Function,
                domain: "cap.ui",
                contract_revision: 1,
                status: "available",
                rva: b1.pause_open,
                owner: None,
                width: None,
                contract_sha256: Some(pause_contract.clone()),
                record_sha256: Some(pause_record.clone()),
            },
            SymbolSpec {
                key: "character.health",
                id: 5,
                kind: IdKind::FieldOffset,
                domain: "cap.character",
                contract_revision: 1,
                status: "available",
                rva: b1.health_offset,
                owner: Some("PlayerCharacter"),
                width: Some(4),
                contract_sha256: None,
                record_sha256: None,
            },
        ],
    );

    let specs1_bytes = serde_json::to_vec_pretty(&json!({
        "schema": "sledgehammer.field-specs/1",
        "library": "fablex.core",
        "build": b1.sha256,
        "fields": {
            "character.health": {
                "owner": "PlayerCharacter",
                "type": "f32",
                "width": 4,
                "offset": b1.health_offset,
                "signatures": [health_sig]
            }
        }
    }))
    .expect("specs1 json");
    let specs1_sha = sha256_hex(&specs1_bytes);
    let specs1_path = root.join("field-specs-v1.json");
    fs::write(&specs1_path, &specs1_bytes).expect("write specs1");

    let cand1_path = root.join("candidate-day1.json");
    let r1_out = Command::new(fablex_exe())
        .args(["sync-preview", "--json", "--exe"])
        .arg(&exe1_path)
        .arg("--baseline")
        .arg(&baseline_path)
        .arg("--package")
        .arg(&pkg1_dir)
        .args(["--library", "fablex.core", "--manifest-sha256", &m1_sha])
        .arg("--field-specs")
        .arg(&specs1_path)
        .args(["--field-specs-sha256", &specs1_sha])
        .arg("--out-candidate")
        .arg(&cand1_path)
        .output()
        .expect("run Day-1 sync-preview");
    assert!(
        r1_out.status.success(),
        "Day-1 sync-preview failed: {}",
        String::from_utf8_lossy(&r1_out.stderr)
    );
    // Baseline must remain untouched!
    assert_eq!(
        sha256_hex(&fs::read(&baseline_path).expect("re-read baseline")),
        base_before_sha
    );

    let r1_summary: Value = serde_json::from_slice(&r1_out.stdout).expect("r1 summary");
    assert_eq!(
        r1_summary["diff"]["added"],
        json!([
            "character.health",
            "game.load_game",
            "game.save_game",
            "game.world_loaded",
            "ui.pause_menu.open"
        ])
    );

    let table1 = IdTable::load(&cand1_path).expect("load Day-1 candidate table");
    assert_eq!(
        table1.ids["character.health"]
            .field
            .as_ref()
            .expect("field metadata")
            .value_type,
        ValueType::F32
    );
    assert_candidate_readiness(&baseline_path, &cand1_path, &exe1_path, &exe2_path);
    let altered = root.join("altered.json");
    assert_signature_readiness(&table1, &b1, &altered, &exe1_path);
    assert_invalid_candidates(&table1, &b1, &altered, &exe1_path, &baseline_path);

    let img1 = PeImage::from_file_bytes(&b1.bytes).expect("img1");
    let res1 = resolve(&table1, &b1.sha256, &img1, &ResolveOptions::default());
    assert!(res1.failed.is_empty());
    assert_eq!(res1.resolved["game.world_loaded"].rva, Rva(b1.world_loaded));
    assert_eq!(res1.resolved["game.save_game"].rva, Rva(b1.save_game));
    assert_eq!(res1.resolved["game.load_game"].rva, Rva(b1.load_game));
    assert_eq!(res1.resolved["ui.pause_menu.open"].rva, Rva(b1.pause_open));
    assert_eq!(res1.resolved["character.health"].rva, Rva(b1.health_offset));

    // --- Day 2 (Release 2 on Build v2): moved lifecycle fns + disp8->disp32 health + held pause ---
    let pkg2_dir = root.join("pkg-r2");
    let (m2_sha, _) = write_package(
        &pkg2_dir,
        "fablex.core",
        2,
        &b2.sha256,
        Some(&m1_sha),
        &[
            SymbolSpec {
                key: "game.world_loaded",
                id: 1,
                kind: IdKind::Function,
                domain: "cap.world",
                contract_revision: 1,
                status: "available",
                rva: b2.world_loaded,
                owner: None,
                width: None,
                contract_sha256: None,
                record_sha256: None,
            },
            SymbolSpec {
                key: "game.save_game",
                id: 2,
                kind: IdKind::Function,
                domain: "cap.save",
                contract_revision: 1,
                status: "available",
                rva: b2.save_game,
                owner: None,
                width: None,
                contract_sha256: None,
                record_sha256: None,
            },
            SymbolSpec {
                key: "game.load_game",
                id: 3,
                kind: IdKind::Function,
                domain: "cap.save",
                contract_revision: 1,
                status: "available",
                rva: b2.load_game,
                owner: None,
                width: None,
                contract_sha256: None,
                record_sha256: None,
            },
            SymbolSpec {
                key: "ui.pause_menu.open",
                id: 4,
                kind: IdKind::Function,
                domain: "cap.ui",
                contract_revision: 1,
                status: "held",
                rva: 0,
                owner: None,
                width: None,
                contract_sha256: Some(pause_contract),
                record_sha256: Some(pause_record),
            },
            SymbolSpec {
                key: "character.health",
                id: 5,
                kind: IdKind::FieldOffset,
                domain: "cap.character",
                contract_revision: 1,
                status: "available",
                rva: b2.health_offset,
                owner: Some("PlayerCharacter"),
                width: Some(4),
                contract_sha256: None,
                record_sha256: None,
            },
        ],
    );

    let specs2_bytes = serde_json::to_vec_pretty(&json!({
        "schema": "sledgehammer.field-specs/1",
        "library": "fablex.core",
        "build": b2.sha256,
        "fields": {
            "character.health": {
                "owner": "PlayerCharacter",
                "type": "f32",
                "width": 4,
                "offset": b2.health_offset,
                "signatures": [health_sig]
            }
        }
    }))
    .expect("specs2 json");
    let specs2_sha = sha256_hex(&specs2_bytes);
    let specs2_path = root.join("field-specs-v2.json");
    fs::write(&specs2_path, &specs2_bytes).expect("write specs2");

    let cand2_path = root.join("candidate-day2.json");
    let r2_out = Command::new(fablex_exe())
        .args(["sync-preview", "--json", "--exe"])
        .arg(&exe2_path)
        .arg("--baseline")
        .arg(&cand1_path)
        .arg("--package")
        .arg(&pkg2_dir)
        .args(["--library", "fablex.core", "--manifest-sha256", &m2_sha])
        .arg("--parent-manifest")
        .arg(pkg1_dir.join("manifest.json"))
        .arg("--field-specs")
        .arg(&specs2_path)
        .args(["--field-specs-sha256", &specs2_sha])
        .arg("--out-candidate")
        .arg(&cand2_path)
        .output()
        .expect("run Day-2 sync-preview");
    assert!(
        r2_out.status.success(),
        "Day-2 sync-preview failed: {}",
        String::from_utf8_lossy(&r2_out.stderr)
    );
    let r2_summary: Value = serde_json::from_slice(&r2_out.stdout).expect("r2 summary");
    assert_eq!(r2_summary["min_reader"], 2);
    assert_eq!(
        r2_summary["diff"]["moved"],
        json!([
            "character.health",
            "game.load_game",
            "game.save_game",
            "game.world_loaded"
        ])
    );
    assert_eq!(r2_summary["diff"]["held"], json!(["ui.pause_menu.open"]));

    // Resolve candidate-day2.json against BOTH Build v2 and historical Build v1 (0 wrong bindings!).
    let table2 = IdTable::load(&cand2_path).expect("load Day-2 candidate table");
    let img2 = PeImage::from_file_bytes(&b2.bytes).expect("img2");
    let res2 = resolve(&table2, &b2.sha256, &img2, &ResolveOptions::default());
    assert_eq!(res2.resolved["game.world_loaded"].rva, Rva(b2.world_loaded));
    assert_eq!(res2.resolved["game.save_game"].rva, Rva(b2.save_game));
    assert_eq!(res2.resolved["game.load_game"].rva, Rva(b2.load_game));
    assert_eq!(res2.resolved["character.health"].rva, Rva(b2.health_offset));
    assert!(
        res2.failed.contains_key("ui.pause_menu.open"),
        "held ID must be quarantined on Build v2"
    );

    // Historical Build v1 must stay 100% intact!
    let res1_after = resolve(&table2, &b1.sha256, &img1, &ResolveOptions::default());
    assert!(res1_after.failed.is_empty());
    assert_eq!(
        res1_after.resolved["ui.pause_menu.open"].rva,
        Rva(b1.pause_open)
    );
    assert_eq!(
        res1_after.resolved["character.health"].rva,
        Rva(b1.health_offset)
    );
    assert_ne!(b1.pause_open, b2.pause_open);

    // ── F-82 Closed-Loop Extension: ID catalogue codegen + mock boot + §8.4 canary gate ──
    // 1. Build v1: generate ID catalogue (fablex_ids.{lua,h,rs}), boot canary mod on mock,
    //    write canary report, verify publish gate PASSES, and verify broken links FAIL.
    let cat1_dir = root.join("sdk-types-v1");
    let cg1 = Command::new(fablex_exe())
        .args(["codegen", "--id-table"])
        .arg(&cand1_path)
        .arg("--out-dir")
        .arg(&cat1_dir)
        .output()
        .expect("codegen v1");
    assert!(
        cg1.status.success(),
        "v1 codegen failed: {}",
        String::from_utf8_lossy(&cg1.stderr)
    );
    let lua_ids1 = fs::read_to_string(cat1_dir.join("fablex_ids.lua")).unwrap();
    let h_ids1 = fs::read_to_string(cat1_dir.join("fablex_ids.h")).unwrap();
    let rs_ids1 = fs::read_to_string(cat1_dir.join("fablex_ids.rs")).unwrap();
    for id in [
        "game.world_loaded",
        "game.save_game",
        "game.load_game",
        "ui.pause_menu.open",
        "character.health",
    ] {
        assert!(lua_ids1.contains(id), "v1 lua catalogue missing {id}");
        assert!(h_ids1.contains(id), "v1 C header catalogue missing {id}");
        assert!(rs_ids1.contains(id), "v1 Rust catalogue missing {id}");
    }

    let canary1_path = root.join("canary-v1.json");
    let (rep1, resolved1) = run_mock_canary_for_table(&cand1_path, &b1.sha256, &canary1_path);
    assert_eq!(rep1["passed"], true);
    assert_eq!(resolved1, 5);

    let vc1 = Command::new(fablex_exe())
        .args(["addrlib", "verify-canary", "--table"])
        .arg(&cand1_path)
        .arg("--report")
        .arg(&canary1_path)
        .args(["--exe-sha256", &b1.sha256, "--json"])
        .output()
        .expect("verify-canary v1");
    assert!(
        vc1.status.success(),
        "v1 verify-canary failed: {}",
        String::from_utf8_lossy(&vc1.stderr)
    );

    // Negative link breaks on Build v1:
    // (a) Corrupt table digest (1 byte modified) -> publish gate MUST FAIL.
    let tampered_table1 = root.join("candidate-v1-tampered.json");
    fs::write(
        &tampered_table1,
        format!("{} ", fs::read_to_string(&cand1_path).unwrap()),
    )
    .unwrap();
    let bad_digest = Command::new(fablex_exe())
        .args(["addrlib", "verify-canary", "--table"])
        .arg(&tampered_table1)
        .arg("--report")
        .arg(&canary1_path)
        .output()
        .unwrap();
    assert!(
        !bad_digest.status.success(),
        "tampered table_digest must fail canary gate"
    );

    // (b) Single failed check inside canary report -> publish gate MUST FAIL.
    let mut bad_rep = rep1.clone();
    bad_rep["passed"] = json!(true);
    bad_rep["checks"][2]["passed"] = json!(false);
    let bad_rep_path = root.join("canary-v1-failed-check.json");
    fs::write(
        &bad_rep_path,
        serde_json::to_string_pretty(&bad_rep).unwrap(),
    )
    .unwrap();
    let bad_check = Command::new(fablex_exe())
        .args(["addrlib", "verify-canary", "--table"])
        .arg(&cand1_path)
        .arg("--report")
        .arg(&bad_rep_path)
        .output()
        .unwrap();
    assert!(
        !bad_check.status.success(),
        "failed canary check must fail publish gate"
    );

    // 2. Patched Build v2: codegen catalogue + mock canary (4 active non-held IDs) + gate.
    let cat2_dir = root.join("sdk-types-v2");
    let cg2 = Command::new(fablex_exe())
        .args(["codegen", "--id-table"])
        .arg(&cand2_path)
        .arg("--out-dir")
        .arg(&cat2_dir)
        .output()
        .expect("codegen v2");
    assert!(
        cg2.status.success(),
        "v2 codegen failed: {}",
        String::from_utf8_lossy(&cg2.stderr)
    );
    let lua_ids2 = fs::read_to_string(cat2_dir.join("fablex_ids.lua")).unwrap();
    assert!(lua_ids2.contains("character.health"));
    assert!(lua_ids2.contains("game.world_loaded"));

    let canary2_path = root.join("canary-v2.json");
    let (rep2, resolved2) = run_mock_canary_for_table(&cand2_path, &b2.sha256, &canary2_path);
    assert_eq!(rep2["passed"], true);
    assert_eq!(resolved2, 4);

    assert_eq!(
        readiness(&cand2_path, Some(&exe2_path), Some(&canary1_path), 2)["canary"],
        "failed"
    );
    // A passing mock canary cannot corroborate the retained v1 signatures on v2.
    let audit = readiness(&cand2_path, Some(&exe2_path), Some(&canary2_path), 2);
    assert_eq!(audit["canary"], "passed");
    for (row, id) in [(1, "game.save_game"), (2, "game.load_game")] {
        assert_eq!(audit["ids"][row]["id"], id);
        assert_eq!(audit["ids"][row]["status"], "structural_only");
        assert_eq!(table2.ids[id].signatures, table1.ids[id].signatures);
    }
    // The table contains both builds. A current table digest alone must not pass.
    assert_eq!(
        readiness(&cand2_path, Some(&exe1_path), Some(&canary2_path), 2)["canary"],
        "failed"
    );
    // Reusing Build v1's canary report for Build v2 MUST FAIL.
    let stale_v1_on_v2 = Command::new(fablex_exe())
        .args(["addrlib", "verify-canary", "--table"])
        .arg(&cand2_path)
        .arg("--report")
        .arg(&canary1_path)
        .args(["--exe-sha256", &b2.sha256])
        .output()
        .unwrap();
    assert!(
        !stale_v1_on_v2.status.success(),
        "Build v1 canary report must never unlock Build v2 publish gate"
    );

    // The unchanged v2 report passes standalone canary verification.
    let vc2 = Command::new(fablex_exe())
        .args(["addrlib", "verify-canary", "--table"])
        .arg(&cand2_path)
        .arg("--report")
        .arg(&canary2_path)
        .args(["--exe-sha256", &b2.sha256, "--json"])
        .output()
        .expect("verify-canary v2");
    assert!(
        vc2.status.success(),
        "v2 verify-canary failed: {}",
        String::from_utf8_lossy(&vc2.stderr)
    );

    assert_reviewed_patch(&table2, &b2, &exe1_path, &exe2_path, &canary2_path);
}

fn assert_reviewed_patch(
    candidate: &IdTable,
    build: &SyntheticForzaBuild,
    exe1: &Path,
    exe2: &Path,
    original_report: &Path,
) {
    let image = PeImage::from_file_bytes(&build.bytes).unwrap();
    let mut reviewed = candidate.clone();
    // Both synthetic functions reference a unique string six bytes after entry.
    for (id, anchor, start) in [
        ("game.save_game", "ForzaTech::SaveGame", build.save_game),
        ("game.load_game", "ForzaTech::LoadGame", build.load_game),
    ] {
        let sig = Signature::StringRef {
            string: anchor.into(),
            offset: -6,
            rip: None,
        };
        assert_eq!(sig.resolve(&image).unwrap(), Rva(start));
        assert_eq!(candidate.builds[&build.sha256].offsets[id], Rva(start));
        reviewed.ids.get_mut(id).unwrap().signatures.push(sig);
    }
    let revised = original_report.with_file_name("candidate-day2-reviewed.json");
    fs::write(&revised, reviewed.to_json().unwrap()).unwrap();
    assert_eq!(
        readiness(&revised, Some(exe2), Some(original_report), 2)["canary"],
        "failed"
    );

    let fresh = original_report.with_file_name("canary-v2-reviewed.json");
    let (report, resolved) = run_mock_canary_for_table(&revised, &build.sha256, &fresh);
    assert_eq!(report["passed"], true);
    assert_eq!(resolved, 4);
    assert_eq!(
        readiness(&revised, Some(exe2), Some(&fresh), 0)["canary"],
        "passed"
    );
    readiness(&revised, Some(exe1), None, 0);
    assert_release_evidence(&revised, [exe1, exe2], &fresh);
}

// Synthetic attestations exercise the file contract only. They are never published.
fn assert_release_evidence(table: &Path, executables: [&Path; 2], mock: &Path) {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let reports = root.join("canary");
    let records = root.join("evidence");
    fs::create_dir(&reports).unwrap();
    fs::create_dir(&records).unwrap();
    let trials = root.join("trials.json");
    let counts =
        json!({"total":6,"confirmed":3,"held":1,"ambiguous":1,"missed":1,"false_acceptances":0});
    fs::write(&trials, counts.to_string()).unwrap();
    let verify = |ok: bool| {
        let out = Command::new(fablex_exe())
            .args(["addrlib", "verify-release", "--table"])
            .arg(table)
            .arg("--canaries")
            .arg(&reports)
            .arg("--evidence")
            .arg(&records)
            .output()
            .unwrap();
        assert_eq!(out.status.success(), ok, "{out:?}");
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    let bytes = fs::read(table).unwrap();
    let digest = format!("sha256:{}", sha256_hex(&bytes));
    // Approve the newest first. The older build must also have its own pair.
    for (index, exe) in executables.into_iter().rev().enumerate() {
        let sha = sha256_hex(&fs::read(exe).unwrap());
        let report = reports.join(format!("{sha}.json"));
        let record = records.join(format!("{sha}.json"));
        let create = |input: &Path, reviewed: bool, ok: bool| {
            let mut cmd = Command::new(fablex_exe());
            cmd.args(["addrlib", "record-evidence", "--table"])
                .arg(table)
                .arg("--exe")
                .arg(exe)
                .arg("--report")
                .arg(input)
                .arg("--trials")
                .arg(&trials)
                .arg("--out")
                .arg(&record);
            if reviewed {
                cmd.arg("--reviewed-semantics");
            }
            let out = cmd.output().unwrap();
            assert_eq!(out.status.success(), ok, "{out:?}");
        };
        if index == 0 {
            create(mock, true, false);
        }
        let checks: Vec<_> = fablex_cli::commands::addrlib::REQUIRED_CANARY_CHECKS
            .iter()
            .map(|id| json!({"id":id,"passed":true}))
            .collect();
        let live = json!({"schema":"fablex.canary-report/1","origin":"live",
            "table_digest":digest,"exe_sha256":sha,"passed":true,"checks":checks});
        if index == 0 {
            // Offline checks pass for a matching fixture, but release is game-specific.
            let mut other = IdTable::load(table).unwrap();
            other.game = "fixture".to_owned();
            let other_bytes = other.to_json().unwrap();
            let mut matching = live.clone();
            matching["table_digest"] =
                json!(format!("sha256:{}", sha256_hex(other_bytes.as_bytes())));
            fs::write(table, other_bytes).unwrap();
            fs::write(&report, matching.to_string()).unwrap();
            assert_eq!(
                readiness(table, Some(exe), Some(&report), 0)["canary"],
                "passed"
            );
            create(&report, true, false);
            fs::write(table, &bytes).unwrap();

            // Even an otherwise matching live report cannot override a hold.
            let mut held = IdTable::load(table).unwrap();
            let build = held.builds.get_mut(&sha).unwrap();
            build.offsets.remove("game.load_game");
            build.held.insert("game.load_game".into());
            let held_bytes = held.to_json().unwrap();
            let mut matching = live.clone();
            matching["table_digest"] =
                json!(format!("sha256:{}", sha256_hex(held_bytes.as_bytes())));
            fs::write(table, held_bytes).unwrap();
            fs::write(&report, matching.to_string()).unwrap();
            assert_eq!(
                readiness(table, Some(exe), Some(&report), 2)["ids"][2]["status"],
                "held"
            );
            create(&report, true, false);
            fs::write(table, &bytes).unwrap();

            // A mod could write through this field, and it has only one signature.
            let mut unchecked = IdTable::load(table).unwrap();
            unchecked.ids.insert(
                "world.player".into(),
                serde_json::from_value(json!({
                    "kind": "data",
                    "signatures": [{ "kind": "pattern", "pattern": "48 8B 05 11 22 33 44" }]
                }))
                .unwrap(),
            );
            unchecked.gameplay = serde_json::from_value(json!({ "items": { "fable:gold": {
                "kind": "field", "object": ["world.player"], "field": "character.health"
            } } }))
            .unwrap();
            fs::write(table, unchecked.to_json().unwrap()).unwrap();
            let result = readiness(table, Some(exe), None, 2);
            assert!(
                result["blockers"]
                    .to_string()
                    .contains("two different signatures"),
                "{result}"
            );
            assert!(
                result["warnings"].to_string().contains("character.health"),
                "{result}"
            );
            create(&report, true, false);
            fs::write(table, &bytes).unwrap();

            let mut legacy = live.clone();
            legacy.as_object_mut().unwrap().remove("origin");
            fs::write(&report, legacy.to_string()).unwrap();
            assert_eq!(
                readiness(table, Some(exe), Some(&report), 0)["canary"],
                "passed"
            );
            create(&report, true, false);
            let mut bad = live.clone();
            bad["origin"] = json!("synthetic");
            fs::write(&report, bad.to_string()).unwrap();
            create(&report, true, false);
            let mut duplicate = live.clone();
            duplicate["checks"]
                .as_array_mut()
                .unwrap()
                .push(checks[0].clone());
            fs::write(&report, duplicate.to_string()).unwrap();
            create(&report, true, false);
        }
        fs::write(&report, live.to_string()).unwrap();
        create(&report, false, false);
        if index == 0 {
            let mut bad_counts = counts.clone();
            bad_counts["false_acceptances"] = json!(1);
            bad_counts["total"] = json!(7);
            fs::write(&trials, bad_counts.to_string()).unwrap();
            create(&report, true, false);
            fs::write(&trials, counts.to_string()).unwrap();
        }
        create(&report, true, true);
        let saved = fs::read(&record).unwrap();
        create(&report, true, false);
        assert_eq!(fs::read(&record).unwrap(), saved);
        verify(index == 1);
        if index == 1 {
            for (key, value) in [("total", 7), ("confirmed", 2), ("false_acceptances", 1)] {
                let mut bad: Value = serde_json::from_slice(&saved).unwrap();
                bad["trials"][key] = json!(value);
                if key == "false_acceptances" {
                    bad["trials"]["total"] = json!(7);
                }
                if key == "confirmed" {
                    bad["trials"]["total"] = json!(5);
                }
                fs::write(&record, bad.to_string()).unwrap();
                verify(false);
            }
            let mut bad: Value = serde_json::from_slice(&saved).unwrap();
            bad["verified_lifecycle"][1] = json!("game.world_loaded");
            fs::write(&record, bad.to_string()).unwrap();
            verify(false);
            fs::remove_file(&record).unwrap();
            verify(false);
            fs::write(&record, &saved).unwrap();
            let extra = records.join("copy.json");
            fs::write(&extra, &saved).unwrap();
            verify(false);
            fs::remove_file(extra).unwrap();
            fs::write(&report, format!("{live}\n")).unwrap();
            verify(false);
            fs::write(&report, live.to_string()).unwrap();
            fs::write(table, [bytes.as_slice(), b"\n"].concat()).unwrap();
            verify(false);
            fs::write(table, &bytes).unwrap();
            verify(true);
            let mut written: Value = serde_json::from_slice(&bytes).unwrap();
            written["ids"]["world.player"] = json!({
                "kind": "data",
                "signatures": [{ "kind": "pattern", "pattern": "48 8B 05 11 22 33 44" }]
            });
            written["gameplay"] = json!({ "items": { "fable:gold": {
                "kind": "field", "object": ["world.player"], "field": "character.health"
            } } });
            fs::write(table, written.to_string()).unwrap();
            let refused = verify(false);
            assert!(
                refused.contains("two different signatures: character.health"),
                "{refused}"
            );
            fs::write(table, &bytes).unwrap();
        }
    }
}

fn push_varint(buf: &mut Vec<u8>, mut v: u64) {
    loop {
        let mut byte = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        buf.push(byte);
        if v == 0 {
            break;
        }
    }
}

fn push_zigzag(buf: &mut Vec<u8>, v: i64) {
    let zz = ((v << 1) ^ (v >> 63)) as u64;
    push_varint(buf, zz);
}

fn push_str(buf: &mut Vec<u8>, s: &str) {
    push_varint(buf, s.len() as u64);
    buf.extend_from_slice(s.as_bytes());
}

fn build_synthetic_shtrace(exe_sha256: &str, base_qpc: u64, freq: u64) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"SHTRACE1");
    push_varint(&mut out, 2); // version
    push_varint(&mut out, 100); // window_ms
    push_str(&mut out, exe_sha256);

    // Event 0x03 at t=0: qpc_anchor "<base_qpc>:<freq>"
    out.push(0x03);
    push_zigzag(&mut out, 0);
    push_str(&mut out, "qpc_anchor");
    push_str(&mut out, &format!("{base_qpc}:{freq}"));

    // 400 windows of 100 ms each (40 seconds total) so 5 trials with 3s baselines fit cleanly.
    let mut prev_t: i64 = 0;
    for w in 0..400u64 {
        let t = (w * 100) as i64;
        out.push(0x01); // window
        push_zigzag(&mut out, t - prev_t);
        prev_t = t;
        push_varint(&mut out, 10); // samples
        push_varint(&mut out, 1); // 1 stack hit
        push_varint(&mut out, 0x1000); // rva delta
        push_varint(&mut out, 1); // count
        push_varint(&mut out, 1); // 1 leaf hit
        push_varint(&mut out, 0x1000);
        push_varint(&mut out, 1);
    }
    out
}

#[test]
fn f73_action_marks_import_into_sledgehammer_plan() {
    use fablex_script::action_marks::{ActionMarkConfig, ActionMarkController, MarkClock};
    use sledgehammer_discover::marks::{
        import_marks_to_plan, parse_action_marks, ImportMarksOptions,
    };
    use sledgehammer_discover::run_directions::Directions;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    struct StepClock {
        qpc: AtomicU64,
        freq: u64,
    }
    impl MarkClock for StepClock {
        fn now_qpc(&self) -> u64 {
            self.qpc.load(Ordering::Relaxed)
        }
        fn qpc_frequency(&self) -> u64 {
            self.freq
        }
    }

    let root = repo_root();
    let dir_bytes = fs::read(root.join("run-directions/fable.json")).expect("read fable.json");
    // Real run-directions/fable.json must pass Sledgehammer's own Directions::parse!
    let directions = Directions::parse(&dir_bytes).expect("Directions::parse fable.json");

    let tmp = TempDir::new().expect("tempdir");
    let exe_sha = "4b1e7c0a9d2f3e5a6b7c8d9e0f1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c";
    let freq = 10_000_000u64;
    let base_qpc = 900_000_000_000u64;
    let clock = Arc::new(StepClock {
        qpc: AtomicU64::new(base_qpc + 5_000_000), // t = 500 ms
        freq,
    });
    let marks_path = tmp.path().join("session.jsonl");
    let dir_str = std::str::from_utf8(&dir_bytes).expect("utf8 fable.json");
    let config =
        ActionMarkConfig::from_directions_json(marks_path.clone(), exe_sha.to_owned(), dir_str)
            .expect("ActionMarkConfig");
    let mut ctrl = ActionMarkController::new(config, Arc::clone(&clock) as Arc<dyn MarkClock>);

    // Record 5 full trials of `buy_item` (baseline + action) via ActionMarkController.
    let mut frame = 100u64;
    for t in 0..5u64 {
        let start_ms = 500 + t * 5_000;
        clock
            .qpc
            .store(base_qpc + start_ms * (freq / 1000), Ordering::Relaxed);
        ctrl.start("buy_item", frame).expect("start buy_item");
        // Advance 3.1 seconds past baseline window -> transitions to awaiting action end.
        clock.qpc.store(
            base_qpc + (start_ms + 3_100) * (freq / 1000),
            Ordering::Relaxed,
        );
        frame += 186;
        let _ = ctrl.tick(3.1, frame).expect("baseline tick");
        // Perform action and end trial 500 ms later.
        clock.qpc.store(
            base_qpc + (start_ms + 3_600) * (freq / 1000),
            Ordering::Relaxed,
        );
        frame += 30;
        let _ = ctrl.press_key(frame).expect("end trial");
    }

    let marks_bytes = fs::read(&marks_path).expect("read marks.jsonl");
    let parsed = parse_action_marks(&marks_bytes).expect("Sledgehammer parse_action_marks");
    let trace_bytes = build_synthetic_shtrace(exe_sha, base_qpc, freq);

    let imported = import_marks_to_plan(
        &parsed,
        &directions,
        &trace_bytes,
        "buy_item",
        &ImportMarksOptions::default(),
    )
    .expect("import_marks_to_plan must accept FableExt marks file");
    assert!(imported.trace_had_qpc_anchor);
    assert_eq!(imported.positive_trials, 5);
    assert_eq!(imported.negative_trials, 5);
}

/// Runs the dev-only canary mod (`tests/canary-mod`) against a `MockEngineBridge` seeded with
/// `table_path`, runs all four §8.4 checks, and writes a `fablex.canary-report/1` file.
fn run_mock_canary_for_table(
    table_path: &Path,
    exe_sha256: &str,
    canary_out: &Path,
) -> (Value, usize) {
    use fablex_addrlib::{Addressing, MockAddressing, MockWorld};
    use fablex_bridge_api::{EngineBridge, MockEngineBridge, OverrideSource, VPath};
    use fablex_cli::commands::addrlib::CANARY_REPORT_SCHEMA;
    use fablex_script::{ScriptHost, ScriptHostOptions};
    use std::sync::{Arc, Mutex};

    let table_bytes = fs::read(table_path).expect("read candidate table");
    let table_digest = format!("sha256:{}", sha256_hex(&table_bytes));
    let table = IdTable::load(table_path).expect("load candidate table");

    let bridge = Arc::new(
        MockEngineBridge::new()
            .with_all_mock_domains()
            .with_mock_actuators()
            .with_cosave_isolation(),
    );
    let world = Arc::new(MockWorld::new(0, 0));
    let addressing: Arc<dyn Addressing> = Arc::new(MockAddressing::with_extra_table(world, &table));

    let host = ScriptHost::new(ScriptHostOptions {
        engine_bridge: Arc::clone(&bridge) as Arc<dyn EngineBridge>,
        multiplexer: Arc::new(fablex_scene::CallbackMultiplexer::new()),
        cosave: Arc::new(Mutex::new(fablex_sdk::CoSaveStore::new())),
        config_override_dir: None,
    });
    host.set_addressing(Some(Arc::clone(&addressing)));

    let canary_result: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
    {
        let slot = Arc::clone(&canary_result);
        host.event_bus()
            .subscribe(
                "canary_harness",
                "fablex_canary:result",
                Arc::new(move |_, payload| {
                    *slot.lock().unwrap() = Some(payload.clone());
                }),
            )
            .unwrap();
    }

    let canary_mod_dir = repo_root().join("tests/canary-mod");
    let script_src =
        fs::read_to_string(canary_mod_dir.join("scripts/init.lua")).expect("read canary script");
    host.load_inline_mod(
        "fablex_canary",
        "scripts/init.lua",
        &script_src,
        None,
        Some(&canary_mod_dir),
    )
    .expect("load canary mod");

    assert!(host.dispatch_lifecycle_global("on_init", None).is_empty());
    assert!(host
        .dispatch_lifecycle_global("on_world_pre_init", None)
        .is_empty());
    assert!(host
        .dispatch_lifecycle_global("on_world_ready", None)
        .is_empty());
    for _ in 0..5 {
        let _ = host.run_frame(1.0 / 60.0);
    }
    assert!(
        host.quarantined_mods().is_empty(),
        "canary mod must not quarantine"
    );

    // 1. `ids.resolve_all`: every non-held ID in the table resolves on this build.
    let build_entry = table.builds.get(exe_sha256);
    let mut ids_total = 0usize;
    let mut ids_resolved = 0usize;
    for id_name in table.ids.keys() {
        if build_entry.is_some_and(|b| b.held.contains(id_name)) {
            continue;
        }
        ids_total += 1;
        if addressing.is_resolved(id_name).is_ok() {
            ids_resolved += 1;
        }
    }
    let ids_ok = ids_total > 0 && ids_resolved == ids_total;

    // 2 & 3. `hero.health.read` & `gold.adjust_round_trip` from canary Lua mod.
    let ev = canary_result
        .lock()
        .unwrap()
        .clone()
        .expect("canary mod must emit fablex_canary:result");
    let health_ok = ev["hero_health_ok"].as_bool().unwrap_or(false);
    let gold_ok = ev["gold_round_trip_ok"].as_bool().unwrap_or(false);

    // 4. `vfs.override_served`: mount `assets/canary_probe.txt` and verify bridge tracks it.
    let probe_bytes =
        fs::read(canary_mod_dir.join("assets/canary_probe.txt")).expect("read canary_probe.txt");
    let vpath = VPath::new("media/canary/probe.txt").unwrap();
    let handle = bridge
        .mount_virtual_override(&vpath, OverrideSource::in_memory(probe_bytes))
        .expect("mount canary VFS override");
    let vfs_ok = bridge
        .mounted_overrides()
        .iter()
        .any(|m| m.handle == handle && m.vpath == vpath);

    let report = json!({
        "schema": CANARY_REPORT_SCHEMA,
        "origin": "mock",
        "exe_sha256": exe_sha256,
        "table_digest": table_digest,
        "passed": ids_ok && health_ok && gold_ok && vfs_ok,
        "checks": [
            { "id": "ids.resolve_all", "passed": ids_ok, "detail": format!("{ids_resolved} of {ids_total}") },
            { "id": "hero.health.read", "passed": health_ok },
            { "id": "gold.adjust_round_trip", "passed": gold_ok },
            { "id": "vfs.override_served", "passed": vfs_ok },
        ]
    });
    fs::write(
        canary_out,
        serde_json::to_string_pretty(&report).unwrap() + "\n",
    )
    .expect("write canary report");
    (report, ids_resolved)
}
