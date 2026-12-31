//! Release-mode CI performance regression gates for `fablex-scene` (VFS lookup, PatchEngine
//! composition, and LoadOrderSolver DAG resolution).
//!
//! Marked `#[ignore]` so `cargo test --workspace` stays fast in debug builds; CI executes
//! these in `--release` mode with generous ceilings designed to catch order-of-magnitude
//! (5x-10x) regressions without flaking on shared runners.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use fablex_bridge_api::{OverrideSource, VPath};
use fablex_scene::{
    DataDocument, DataNode, LoadOrderSolver, ModCandidate, ModManifest, ModPatch, PatchDocument,
    PatchEngine, SolveOptions, TypedValue, VfsRegistry,
};
use serde_json::json;

#[test]
#[ignore = "run in release mode via CI perf gate"]
fn perf_gate_vfs_10k_mount_and_50k_lookups() {
    let mut vfs = VfsRegistry::new();
    let vpaths: Vec<VPath> = (0..10_000)
        .map(|i| VPath::new(format!("Media/Assets/Region{:02}/Item_{i:05}.bxml", i % 20)).unwrap())
        .collect();

    let mount_start = Instant::now();
    for (idx, vp) in vpaths.iter().enumerate() {
        let mod_id = format!("mod_{:02}", idx % 50);
        vfs.mount_asset(
            &mod_id,
            vp.clone(),
            OverrideSource::file_path(PathBuf::from(format!("/mods/{mod_id}/item_{idx}.bxml"))),
        );
    }
    let mount_elapsed = mount_start.elapsed();

    let lookup_start = Instant::now();
    let mut hits = 0usize;
    for round in 0..5 {
        for (idx, vp) in vpaths.iter().enumerate() {
            if vfs.resolve(vp).is_some() {
                hits += 1;
            }
            if round == 0 && idx == 0 {
                assert!(vfs.resolve(vp).is_some());
            }
        }
    }
    let lookup_elapsed = lookup_start.elapsed();
    assert_eq!(hits, 50_000);

    let ns_per_lookup = lookup_elapsed.as_nanos() as f64 / 50_000.0;
    println!(
        "perf_gate_vfs: mount_10k_ms={:.2} lookup_50k_ms={:.2} ns_per_lookup={:.1}",
        mount_elapsed.as_secs_f64() * 1000.0,
        lookup_elapsed.as_secs_f64() * 1000.0,
        ns_per_lookup
    );

    assert!(
        mount_elapsed < Duration::from_secs(2),
        "VFS mount of 10,000 entries exceeded 2s budget: {mount_elapsed:?}"
    );
    assert!(
        lookup_elapsed < Duration::from_millis(500),
        "50,000 VFS lookups exceeded 500ms budget: {lookup_elapsed:?}"
    );
}

#[test]
#[ignore = "run in release mode via CI perf gate"]
fn perf_gate_patch_engine_1000_ops_on_500_nodes() {
    let mut children = Vec::with_capacity(500);
    for i in 0..500 {
        let mut attrs = BTreeMap::new();
        attrs.insert("id".to_owned(), TypedValue::String(format!("item_{i:04}")));
        attrs.insert("price".to_owned(), TypedValue::I32(100 + i));
        attrs.insert("damage".to_owned(), TypedValue::F32(10.0 + i as f32));
        children.push(DataNode {
            tag: "Item".to_owned(),
            attributes: attrs,
            children: Vec::new(),
            origin: Default::default(),
        });
    }
    let base_doc = DataDocument::new(DataNode {
        tag: "Economy".to_owned(),
        attributes: BTreeMap::new(),
        children,
        origin: Default::default(),
    });
    let target = VPath::new("Media/Data/Economy.bxml").unwrap();

    let mut patches = Vec::with_capacity(200);
    let mut loaded = BTreeSet::new();
    for m in 0..200 {
        let mod_id = format!("patch_mod_{m:03}");
        loaded.insert(mod_id.clone());
        let mut ops = Vec::with_capacity(5);
        for k in 0..5 {
            let item_idx = (m * 5 + k) % 500;
            ops.push(json!({
                "op": if k % 2 == 0 { "add" } else { "multiply" },
                "path": format!("Economy/Item[@id='item_{item_idx:04}']/@damage"),
                "value": if k % 2 == 0 { 1.5 } else { 1.01 },
            }));
        }
        let doc = PatchDocument::from_json_value(
            json!({
                "schema_version": 1,
                "target": "Media/Data/Economy.bxml",
                "operations": ops,
            }),
            &mod_id,
            Some("perf.patch.json"),
        )
        .unwrap();
        patches.push(ModPatch {
            mod_id,
            source_location: Some("perf.patch.json".to_owned()),
            document: doc,
        });
    }

    let start = Instant::now();
    let res = PatchEngine::apply_to_document(&target, &base_doc, &patches, &loaded, None);
    let elapsed = start.elapsed();

    assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
    assert!(res.document.is_some());
    println!(
        "perf_gate_patch_engine: apply_1000_ops_500_nodes_ms={:.2}",
        elapsed.as_secs_f64() * 1000.0
    );
    assert!(
        elapsed < Duration::from_secs(1),
        "PatchEngine composition of 1,000 ops over 500 nodes exceeded 1s budget: {elapsed:?}"
    );
}

#[test]
#[ignore = "run in release mode via CI perf gate"]
fn perf_gate_load_order_solver_250_mods() {
    let mut candidates = Vec::with_capacity(250);
    for i in 0..250 {
        let id = format!("mod_{i:03}");
        let mut depends = BTreeMap::new();
        let mut load_after = Vec::new();
        let mut load_before = Vec::new();
        if i > 0 {
            depends.insert(format!("mod_{:03}", i / 2), ">=1.0.0".to_owned());
        }
        if i > 5 && i % 4 == 0 {
            load_after.push(format!("mod_{:03}", i - 3));
        }
        if i + 3 < 250 && i % 7 == 0 {
            load_before.push(format!("mod_{:03}", i + 3));
        }
        let manifest_json = json!({
            "schema_version": 1,
            "mod_id": id,
            "name": format!("Perf Mod {i}"),
            "version": "1.0.0",
            "dependencies": depends,
            "load_after": load_after,
            "load_before": load_before,
        });
        let manifest = ModManifest::from_json_value(
            manifest_json,
            None,
            Some(&format!("mod_{i:03}/manifest.json")),
        )
        .expect("valid synthetic manifest");
        candidates.push(ModCandidate {
            manifest,
            mod_dir: Some(PathBuf::from(format!("/mods/mod_{i:03}"))),
            manifest_path: Some(PathBuf::from(format!("/mods/mod_{i:03}/manifest.json"))),
        });
    }

    let start = Instant::now();
    let solved = LoadOrderSolver::solve(&candidates, Vec::new(), &SolveOptions::default());
    let elapsed = start.elapsed();

    assert_eq!(solved.ordered_mods.len(), 250);
    println!(
        "perf_gate_solver: solve_250_mods_ms={:.2}",
        elapsed.as_secs_f64() * 1000.0
    );
    assert!(
        elapsed < Duration::from_secs(1),
        "LoadOrderSolver for 250 mods exceeded 1s budget: {elapsed:?}"
    );
}
