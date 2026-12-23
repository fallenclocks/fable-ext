"""Tier 2 — Area 01: Workspace Isolation, Forbidden Crates, Unsafe Lint Guards & Clippy."""

from __future__ import annotations

import re
from pathlib import Path
from typing import Any

import pytest

from _helpers import (
    ci_rust_suite_already_verified,
    load_toml,
    run_cargo,
    run_cargo_tree,
    strip_rust_comments,
)

# Host-specific dependencies (e.g. ZIP support on Windows) do not describe the Linux build.
LINUX_TARGET = "x86_64-unknown-linux-gnu"

CORE_CRATES: tuple[str, ...] = (
    "fablex-abi",
    "fablex-formats",
    "fablex-sdk",
    "fablex-spatial",
    "fablex-bridge-api",
    "fablex-addrlib",
    "fablex-scene",
    "fablex-character",
    "fablex-lua-debug",
    "fablex-script",
    "fablex-cli",
)

WIN32_CRATE_NAMES: frozenset[str] = frozenset(
    {"windows", "windows-sys", "windows-core", "winapi", "d3d12", "dxgi", "minhook", "imgui"}
)


def _tree_package_names(tree_stdout: str) -> set[str]:
    names: set[str] = set()
    for line in tree_stdout.splitlines():
        m = re.search(r"([A-Za-z0-9_-]+)\s+v\d+\.", line)
        if m:
            names.add(m.group(1))
    return names


@pytest.mark.tier2
def test_core_crates_zero_os_or_dx12_leakage(
    repo_root: Path, cargo_metadata_no_deps: dict[str, Any]
) -> None:
    pkgs = {pkg["name"]: pkg for pkg in cargo_metadata_no_deps.get("packages", [])}

    for crate in CORE_CRATES:
        assert crate in pkgs, f"Missing required core crate {crate!r} in workspace metadata"
        direct_deps = {
            dep["name"]
            for dep in pkgs[crate].get("dependencies", [])
            if dep.get("kind") != "dev"
        }
        leaked_direct = direct_deps & WIN32_CRATE_NAMES
        assert not leaked_direct, (
            f"Core crate {crate!r} directly depends on forbidden OS/DX12 crates: {sorted(leaked_direct)}"
        )

        tree_res = run_cargo_tree(repo_root, crate, target=LINUX_TARGET)
        assert tree_res.returncode == 0, f"cargo tree -p {crate} failed:\n{tree_res.stderr}"
        tree_pkgs = _tree_package_names(tree_res.stdout)
        leaked_tree = tree_pkgs & WIN32_CRATE_NAMES
        assert not leaked_tree, (
            f"Core crate {crate!r} leaks OS/DX12 crates in normal/build tree: {sorted(leaked_tree)}"
        )


@pytest.mark.tier2
def test_scene_and_script_zero_formats_leakage(repo_root: Path) -> None:
    no_formats_crates = (
        "fablex-abi",
        "fablex-sdk",
        "fablex-bridge-api",
        "fablex-scene",
        "fablex-script",
        "fablex-proxy",
    )
    for crate in no_formats_crates:
        tree_res = run_cargo_tree(repo_root, crate, edges="normal,build")
        assert tree_res.returncode == 0, f"cargo tree -p {crate} failed:\n{tree_res.stderr}"
        tree_pkgs = _tree_package_names(tree_res.stdout)
        assert "fablex-formats" not in tree_pkgs, (
            f"Crate {crate!r} must NEVER depend on fablex-formats (engine-agnostic core boundary)"
        )


@pytest.mark.tier2
def test_windows_crates_cfg_gated_on_linux(
    repo_root: Path, cargo_metadata_no_deps: dict[str, Any]
) -> None:
    pkgs = {pkg["name"]: pkg for pkg in cargo_metadata_no_deps.get("packages", [])}
    win_crates = ("forzatech-bridge", "fablex-proxy", "fablex-stage", "dummy-dx12-host")
    gated_deps = WIN32_CRATE_NAMES

    for crate in win_crates:
        assert crate in pkgs, f"Missing required Windows crate {crate!r} in workspace metadata"
        for dep in pkgs[crate].get("dependencies", []):
            if dep["name"] in gated_deps:
                target_cfg = str(dep.get("target") or "")
                assert "windows" in target_cfg.lower(), (
                    f"Dependency {dep['name']!r} in {crate!r} must have cfg(windows) target, "
                    f"got target={dep.get('target')!r}"
                )

        tree_res = run_cargo_tree(repo_root, crate, target=LINUX_TARGET)
        assert tree_res.returncode == 0, f"cargo tree -p {crate} failed on Linux:\n{tree_res.stderr}"
        tree_pkgs = _tree_package_names(tree_res.stdout)
        leaked = tree_pkgs & gated_deps
        assert not leaked, (
            f"Windows crate {crate!r} leaked {sorted(leaked)} into Linux cargo tree"
        )


@pytest.mark.tier2
def test_forbidden_crates_absent_workspace_wide(
    repo_root: Path, cargo_metadata: dict[str, Any]
) -> None:
    forbidden = {"retour", "bindgen"}
    all_pkg_names = {pkg["name"] for pkg in cargo_metadata.get("packages", [])}
    found = all_pkg_names & forbidden
    assert not found, f"Workspace resolved graph contains forbidden crates: {sorted(found)}"

    workspace_member_ids = set(cargo_metadata.get("workspace_members", []))
    for pkg in cargo_metadata.get("packages", []):
        if pkg.get("id") not in workspace_member_ids:
            continue
        dep_names = {d["name"] for d in pkg.get("dependencies", [])}
        hit = dep_names & forbidden
        assert not hit, f"Workspace crate {pkg['name']!r} declares forbidden crate(s): {sorted(hit)}"

    root_toml = load_toml(repo_root / "Cargo.toml")
    for prof_name, prof_cfg in root_toml.get("profile", {}).items():
        if isinstance(prof_cfg, dict):
            assert prof_cfg.get("panic") != "abort", (
                f"Profile {prof_name!r} sets panic='abort', breaking FFI catch_unwind safety"
            )


@pytest.mark.tier2
def test_zero_unsafe_crates_strict_lint_inheritance(repo_root: Path) -> None:
    zero_unsafe_crates = (
        "fablex-formats",
        "fablex-bridge-api",
        "fablex-scene",
        "fablex-script",
        "fablex-cli",
    )
    allow_unsafe_re = re.compile(r"#!?\s*\[\s*allow\s*\([^)]*unsafe_code[^)]*\)\s*\]")

    for crate in zero_unsafe_crates:
        crate_dir = repo_root / "crates" / crate
        toml_data = load_toml(crate_dir / "Cargo.toml")
        lints = toml_data.get("lints", {})
        inherits_ws = lints.get("workspace") is True
        direct_deny = lints.get("rust", {}).get("unsafe_code") == "deny"
        assert inherits_ws or direct_deny, (
            f"Zero-unsafe crate {crate!r} must inherit [lints] workspace = true or deny unsafe_code"
        )

        for rs_file in sorted((crate_dir / "src").rglob("*.rs")):
            cleaned = strip_rust_comments(rs_file.read_text(encoding="utf-8", errors="replace"))
            assert not allow_unsafe_re.search(cleaned), (
                f"Forbidden allow(unsafe_code) override found in {rs_file}"
            )


@pytest.mark.tier2
def test_fablex_abi_zero_heavy_deps_and_clippy_clean(repo_root: Path) -> None:
    abi_tree = run_cargo_tree(repo_root, "fablex-abi", edges="normal")
    assert abi_tree.returncode == 0, abi_tree.stderr
    abi_pkgs = _tree_package_names(abi_tree.stdout)
    heavy = {"mlua", "serde_json", "rusqlite", "zip", "clap", "tokio", "windows", "windows-sys"}
    leaked = abi_pkgs & heavy
    assert not leaked, f"fablex-abi must stay minimal; unexpected normal deps: {sorted(leaked)}"

    if not ci_rust_suite_already_verified():
        clippy = run_cargo(
            repo_root,
            ["clippy", "--workspace", "--all-targets", "--", "-D", "warnings"],
            timeout=300.0,
        )
        assert clippy.returncode == 0, (
            f"cargo clippy --workspace --all-targets -- -D warnings failed:\n{clippy.stderr[-2500:]}"
        )
