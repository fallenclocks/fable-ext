"""Tier 1 — Area 01: Root Cargo Workspace, Strict Crate DAG & Public SDK Doc Enforcement."""

from __future__ import annotations

import json
import re
from collections import deque
from pathlib import Path
from typing import Any

import pytest

from _helpers import ci_rust_suite_already_verified, load_toml, run_cargo

EXPECTED_CRATES: frozenset[str] = frozenset(
    {
        "fablex-abi",
        "fablex-formats",
        "fablex-sdk",
        "fablex-spatial",
        "fablex-bridge-api",
        "fablex-scene",
        "fablex-script",
        "forzatech-bridge",
        "fablex-proxy",
        "fablex-stage",
        "fablex-cli",
        "fablex-bxml",
        "fablex-addrlib",
        "fablex-settings-menu",
        "fablex-character",
        "fablex-lua-debug",
    }
)

ALLOWED_DAG_EDGES: dict[str, frozenset[str]] = {
    "fablex-abi": frozenset(),
    "fablex-formats": frozenset(),
    "fablex-lua-debug": frozenset(),
    "fablex-sdk": frozenset({"fablex-abi"}),
    "fablex-spatial": frozenset({"fablex-sdk"}),
    "fablex-bridge-api": frozenset({"fablex-abi", "fablex-sdk"}),
    "fablex-addrlib": frozenset({"fablex-bridge-api"}),
    "fablex-scene": frozenset(
        {"fablex-abi", "fablex-sdk", "fablex-spatial", "fablex-bridge-api", "fablex-addrlib"}
    ),
    "fablex-character": frozenset({"fablex-sdk", "fablex-bridge-api", "fablex-scene"}),
    "fablex-script": frozenset(
        {
            "fablex-abi",
            "fablex-sdk",
            "fablex-bridge-api",
            "fablex-scene",
            "fablex-addrlib",
            "fablex-character",
            "fablex-lua-debug",
        }
    ),
    "fablex-cli": frozenset(
        {
            "fablex-abi",
            "fablex-sdk",
            "fablex-formats",
            "fablex-bridge-api",
            "fablex-scene",
            "fablex-character",
            "fablex-script",
            "fablex-bxml",
            "fablex-addrlib",
        }
    ),
    "fablex-bxml": frozenset({"fablex-bridge-api", "fablex-scene", "fablex-formats"}),
    "forzatech-bridge": frozenset(
        {"fablex-abi", "fablex-bridge-api", "fablex-formats", "fablex-addrlib"}
    ),
    "fablex-proxy": frozenset(),
    # Optional settings menu: only the runtime depends on it, never a core crate.
    "fablex-settings-menu": frozenset({"fablex-sdk", "fablex-bridge-api", "fablex-script"}),
    "fablex-stage": frozenset(
        {
            "fablex-abi",
            "fablex-formats",
            "fablex-sdk",
            "fablex-bridge-api",
            "fablex-scene",
            "fablex-script",
            "forzatech-bridge",
            "fablex-bxml",
            "fablex-addrlib",
            "fablex-settings-menu",
        }
    ),
}


@pytest.mark.tier1
def test_root_cargo_toml_conventions(repo_root: Path) -> None:
    cargo_path = repo_root / "Cargo.toml"
    assert cargo_path.is_file(), f"Missing root Cargo.toml at {cargo_path}"
    data = load_toml(cargo_path)

    ws = data.get("workspace", {})
    assert ws.get("resolver") == "2"

    ws_pkg = ws.get("package", {})
    assert ws_pkg.get("edition") == "2021"
    assert ws_pkg.get("license") == "MPL-2.0"

    lints = ws.get("lints", {})
    rust_lints = lints.get("rust", {})
    unsafe_rule = rust_lints.get("unsafe_code")
    assert unsafe_rule == "deny" or (
        isinstance(unsafe_rule, dict) and unsafe_rule.get("level") == "deny"
    ), f"Expected workspace unsafe_code = deny, got {unsafe_rule!r}"

    missing_dbg = rust_lints.get("missing_debug_implementations")
    assert missing_dbg == "warn" or (
        isinstance(missing_dbg, dict) and missing_dbg.get("level") == "warn"
    ), f"Expected workspace missing_debug_implementations = warn, got {missing_dbg!r}"

    clippy_all = lints.get("clippy", {}).get("all")
    assert clippy_all == "warn" or (
        isinstance(clippy_all, dict) and clippy_all.get("level") == "warn"
    ), f"Expected [workspace.lints.clippy] all = warn, got {clippy_all!r}"

    profiles = data.get("profile", {})
    assert "dev-fast" in profiles, "Missing [profile.dev-fast]"
    for prof_name in ("dev", "dev-fast", "release"):
        prof = profiles.get(prof_name, {})
        assert prof.get("panic") == "unwind", (
            f"[profile.{prof_name}] must set panic = 'unwind' for FFI catch_unwind safety"
        )

    ws_deps = ws.get("dependencies", {})
    mlua_spec = ws_deps.get("mlua")
    assert isinstance(mlua_spec, dict), f"Expected table for workspace.dependencies.mlua, got {mlua_spec!r}"
    mlua_features = set(mlua_spec.get("features", []))
    required_mlua_features = {"lua54", "vendored", "send", "serialize"}
    assert required_mlua_features.issubset(mlua_features), (
        f"mlua missing required features: {required_mlua_features - mlua_features}"
    )


@pytest.mark.tier1
def test_workspace_members_complete(
    repo_root: Path, cargo_metadata_no_deps: dict[str, Any]
) -> None:
    pkgs = cargo_metadata_no_deps.get("packages", [])
    names = {pkg["name"] for pkg in pkgs}
    missing = EXPECTED_CRATES - names
    assert not missing, f"Workspace missing required crates: {sorted(missing)}"

    manifest_paths = {Path(pkg["manifest_path"]).resolve() for pkg in pkgs}
    dummy_manifest = (repo_root / "tests" / "dummy-dx12-host" / "Cargo.toml").resolve()
    faulty_manifest = (
        repo_root / "tests" / "dummy-dx12-host" / "faulty-plugin" / "Cargo.toml"
    ).resolve()
    assert dummy_manifest in manifest_paths, f"dummy-dx12-host not a workspace member: {dummy_manifest}"
    assert faulty_manifest in manifest_paths, f"faulty-plugin not a workspace member: {faulty_manifest}"


@pytest.mark.tier1
def test_strict_crate_dependency_dag(cargo_metadata_no_deps: dict[str, Any]) -> None:
    pkgs = {pkg["name"]: pkg for pkg in cargo_metadata_no_deps.get("packages", [])}
    workspace_names = set(pkgs.keys())

    adj: dict[str, set[str]] = {}
    indegree: dict[str, int] = dict.fromkeys(EXPECTED_CRATES, 0)

    for crate in EXPECTED_CRATES:
        assert crate in pkgs, f"Missing workspace crate {crate}"
        internal_deps = {
            dep["name"]
            for dep in pkgs[crate].get("dependencies", [])
            if dep["name"] in workspace_names and dep.get("kind") != "dev"
        }
        allowed = ALLOWED_DAG_EDGES[crate]
        unexpected = internal_deps - allowed
        assert not unexpected, (
            f"Crate {crate!r} violates DAG with disallowed internal deps: {sorted(unexpected)} "
            f"(allowed: {sorted(allowed)})"
        )
        adj[crate] = internal_deps & EXPECTED_CRATES

    for crate in ("fablex-abi", "fablex-formats", "fablex-proxy"):
        assert not adj[crate], f"Leaf crate {crate!r} must have zero internal deps, got {adj[crate]}"

    # Kahn's topological sort confirms zero cycles across the 10-crate graph
    for deps in adj.values():
        for dep in deps:
            indegree[dep] += 1

    queue = deque(c for c, deg in indegree.items() if deg == 0)
    visited = 0
    while queue:
        node = queue.popleft()
        visited += 1
        for dep in adj[node]:
            indegree[dep] -= 1
            if indegree[dep] == 0:
                queue.append(dep)
    assert visited == len(EXPECTED_CRATES), "Cycle detected in workspace crate DAG"


@pytest.mark.tier1
def test_dotfiles_and_workspace_config(repo_root: Path) -> None:
    required_files = [
        repo_root / ".gitignore",
        repo_root / ".gitattributes",
        repo_root / ".luarc.json",
        repo_root / ".vscode" / "settings.json",
        repo_root / ".vscode" / "extensions.json",
        repo_root / "README.md",
    ]
    for path in required_files:
        assert path.is_file(), f"Required workspace file missing: {path}"
        assert path.stat().st_size > 0, f"Required workspace file is empty: {path}"

    gitignore = (repo_root / ".gitignore").read_text(encoding="utf-8")
    assert "target" in gitignore
    assert "docs/dist" in gitignore or "dist" in gitignore

    gitattributes = (repo_root / ".gitattributes").read_text(encoding="utf-8")
    assert "eol=lf" in gitattributes

    luarc = json.loads((repo_root / ".luarc.json").read_text(encoding="utf-8"))
    luarc_dump = json.dumps(luarc)
    assert "Lua 5.4" in luarc_dump, ".luarc.json must target Lua 5.4"
    assert "sdk-types" in luarc_dump, ".luarc.json must reference sdk-types"

    for vscode_file in (
        repo_root / ".vscode" / "settings.json",
        repo_root / ".vscode" / "extensions.json",
    ):
        parsed = json.loads(vscode_file.read_text(encoding="utf-8"))
        assert isinstance(parsed, dict)


@pytest.mark.tier1
def test_public_sdk_missing_docs_enforcement(repo_root: Path) -> None:
    deny_re = re.compile(r"#!\[\s*deny\s*\([^)]*missing_docs[^)]*\)\s*\]")
    for crate in ("fablex-abi", "fablex-sdk", "fablex-bridge-api"):
        crate_dir = repo_root / "crates" / crate
        lib_rs = crate_dir / "src" / "lib.rs"
        cargo_toml = crate_dir / "Cargo.toml"
        assert lib_rs.is_file(), f"Missing {lib_rs}"
        assert cargo_toml.is_file(), f"Missing {cargo_toml}"

        lib_text = lib_rs.read_text(encoding="utf-8")
        toml_data = load_toml(cargo_toml)
        lint_rule = toml_data.get("lints", {}).get("rust", {}).get("missing_docs")
        has_cargo_deny = lint_rule == "deny" or (
            isinstance(lint_rule, dict) and lint_rule.get("level") == "deny"
        )
        assert deny_re.search(lib_text) or has_cargo_deny, (
            f"Public SDK crate {crate!r} must enforce #![deny(missing_docs)] in lib.rs or Cargo.toml"
        )


@pytest.mark.tier1
def test_workspace_rustdoc_zero_warnings(repo_root: Path) -> None:
    if ci_rust_suite_already_verified():
        pytest.skip("cargo doc --workspace --no-deps already enforced by Rust Workspace job in CI")
    res = run_cargo(
        repo_root,
        ["doc", "--workspace", "--no-deps"],
        env_extra={"RUSTDOCFLAGS": "-D warnings"},
        timeout=300.0,
    )
    assert res.returncode == 0, (
        f"cargo doc --workspace --no-deps failed with RUSTDOCFLAGS='-D warnings':\n"
        f"{res.stderr[-2500:]}"
    )
