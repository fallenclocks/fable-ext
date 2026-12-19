//! Verifies strict workspace crate layer isolation, acyclic dependency DAG invariants,
//! zero Win32/DX12 leakage into core crates, and zero `unsafe` in `fablex-cli`.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn parse_toml(path: &Path) -> toml::Value {
    let raw = fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    toml::from_str::<toml::Value>(&raw)
        .unwrap_or_else(|e| panic!("failed to parse {}: {e}", path.display()))
}

fn collect_table_dep_names(table: Option<&toml::Value>) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    if let Some(toml::Value::Table(map)) = table {
        for key in map.keys() {
            out.insert(key.clone());
        }
    }
    out
}

fn collect_normal_and_build_deps(manifest: &toml::Value) -> BTreeSet<String> {
    let mut deps = BTreeSet::new();
    deps.extend(collect_table_dep_names(manifest.get("dependencies")));
    deps.extend(collect_table_dep_names(manifest.get("build-dependencies")));
    if let Some(toml::Value::Table(targets)) = manifest.get("target") {
        for target_cfg in targets.values() {
            deps.extend(collect_table_dep_names(target_cfg.get("dependencies")));
            deps.extend(collect_table_dep_names(
                target_cfg.get("build-dependencies"),
            ));
        }
    }
    deps
}

#[test]
fn core_crates_have_zero_os_dx12_or_forbidden_deps() {
    let root = repo_root();
    let core_crates = [
        "fablex-abi",
        "forzatech-formats",
        "fablex-sdk",
        "fablex-bridge-api",
        "fablex-addrlib",
        "fablex-scene",
        "fablex-character",
        "fablex-script",
        "fablex-settings-menu",
        "fablex-cli",
    ];
    let forbidden = [
        "windows",
        "windows-sys",
        "windows-core",
        "winapi",
        "d3d12",
        "dxgi",
        "minhook",
        "imgui",
        "retour",
        "bindgen",
    ];

    for crate_name in core_crates {
        let cargo_path = root.join("crates").join(crate_name).join("Cargo.toml");
        let parsed = parse_toml(&cargo_path);
        let deps = collect_normal_and_build_deps(&parsed);
        for bad in forbidden {
            assert!(
                !deps.contains(bad),
                "core crate '{crate_name}' must never depend on '{bad}'"
            );
        }
    }
}

#[test]
fn engine_agnostic_crates_do_not_depend_on_forzatech_formats() {
    let root = repo_root();
    for crate_name in [
        "fablex-abi",
        "fablex-sdk",
        "fablex-bridge-api",
        "fablex-scene",
        "fablex-install",
        "fablex-character",
        "fablex-script",
        "fablex-proxy",
        "fablex-proxy-sledgehammer",
    ] {
        let cargo_path = root.join("crates").join(crate_name).join("Cargo.toml");
        let parsed = parse_toml(&cargo_path);
        let deps = collect_normal_and_build_deps(&parsed);
        assert!(
            !deps.contains("forzatech-formats"),
            "crate '{crate_name}' must remain decoupled from forzatech-formats"
        );
    }
}

#[test]
fn strict_workspace_crate_dag_is_acyclic_and_matches_contract() {
    let root = repo_root();
    let allowed: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::from([
        ("fablex-abi", BTreeSet::new()),
        ("forzatech-formats", BTreeSet::new()),
        ("fablex-sdk", BTreeSet::from(["fablex-abi"])),
        (
            "fablex-bridge-api",
            BTreeSet::from(["fablex-abi", "fablex-sdk"]),
        ),
        ("fablex-addrlib", BTreeSet::from(["fablex-bridge-api"])),
        (
            "fablex-scene",
            BTreeSet::from([
                "fablex-abi",
                "fablex-sdk",
                "fablex-bridge-api",
                "fablex-addrlib",
            ]),
        ),
        (
            "fablex-character",
            BTreeSet::from(["fablex-sdk", "fablex-bridge-api", "fablex-scene"]),
        ),
        (
            "fablex-script",
            BTreeSet::from([
                "fablex-abi",
                "fablex-sdk",
                "fablex-bridge-api",
                "fablex-addrlib",
                "fablex-scene",
                "fablex-character",
            ]),
        ),
        (
            "fablex-install",
            BTreeSet::from([
                "fablex-addrlib",
                "fablex-bridge-api",
                "fablex-scene",
                "fablex-sdk",
            ]),
        ),
        (
            "fablex-cli",
            BTreeSet::from([
                "fablex-abi",
                "fablex-sdk",
                "forzatech-formats",
                "fablex-bridge-api",
                "fablex-addrlib",
                "fablex-scene",
                "fablex-install",
                "fablex-character",
                "fablex-script",
                "fablex-bxml",
            ]),
        ),
        (
            "fablex-bxml",
            BTreeSet::from(["fablex-scene", "forzatech-formats"]),
        ),
        (
            "forzatech-bridge",
            BTreeSet::from([
                "fablex-abi",
                "fablex-bridge-api",
                "fablex-addrlib",
                "forzatech-formats",
            ]),
        ),
        ("fablex-proxy", BTreeSet::new()),
        // Same proxy on sledgehammer-proxy (an external git dependency, no internal crates).
        ("fablex-proxy-sledgehammer", BTreeSet::new()),
        // Optional settings menu: only the runtime depends on it, never a core crate.
        (
            "fablex-settings-menu",
            BTreeSet::from(["fablex-sdk", "fablex-bridge-api", "fablex-script"]),
        ),
        // Windows desktop mod installer app (`#287`): links `fablex-install` + `fablex-cli`
        // (doctor/codes) directly, never duplicating install logic.
        (
            "fablex-mods-app",
            BTreeSet::from(["fablex-cli", "fablex-install", "fablex-scene"]),
        ),
        (
            "fablex-stage",
            BTreeSet::from([
                "fablex-abi",
                "fablex-sdk",
                "fablex-bridge-api",
                "fablex-addrlib",
                "fablex-scene",
                "fablex-install",
                "fablex-script",
                "forzatech-bridge",
                "fablex-bxml",
                "fablex-settings-menu",
            ]),
        ),
    ]);

    let all_crates: BTreeSet<&str> = allowed.keys().copied().collect();
    let mut adj: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut indegree: BTreeMap<&str, usize> = all_crates.iter().map(|&c| (c, 0usize)).collect();

    for &crate_name in &all_crates {
        let cargo_path = root.join("crates").join(crate_name).join("Cargo.toml");
        let parsed = parse_toml(&cargo_path);
        let deps = collect_normal_and_build_deps(&parsed);

        let mut internal = Vec::new();
        for dep in &deps {
            if let Some(&dep_static) = all_crates.get(dep.as_str()) {
                assert!(
                    allowed[crate_name].contains(dep_static),
                    "crate '{crate_name}' declares disallowed internal dependency '{dep_static}'"
                );
                internal.push(dep_static);
                *indegree.get_mut(dep_static).expect("in map") += 1;
            }
        }
        adj.insert(crate_name, internal);
    }

    let mut queue: VecDeque<&str> = indegree
        .iter()
        .filter_map(|(&k, &deg)| (deg == 0).then_some(k))
        .collect();
    let mut visited = 0usize;
    while let Some(node) = queue.pop_front() {
        visited += 1;
        for &dep in &adj[node] {
            let deg = indegree.get_mut(dep).expect("in map");
            *deg -= 1;
            if *deg == 0 {
                queue.push_back(dep);
            }
        }
    }

    assert_eq!(
        visited,
        all_crates.len(),
        "cycle detected in workspace dependency DAG"
    );
}

#[test]
fn cli_runtime_constants_and_forzatech_link_ready() {
    assert_eq!(fablex_cli::CRATE_NAME, "fablex-cli");
    assert!(fablex_cli::format_detection_ready());
    let expected: BTreeSet<&str> = BTreeSet::from([
        "fablex-abi",
        "fablex-sdk",
        "forzatech-formats",
        "fablex-bridge-api",
        "fablex-addrlib",
        "fablex-scene",
        "fablex-install",
        "fablex-character",
        "fablex-script",
        "fablex-bxml",
    ]);
    let actual: BTreeSet<&str> = fablex_cli::WORKSPACE_DEPS.iter().copied().collect();
    assert_eq!(actual, expected);
}
