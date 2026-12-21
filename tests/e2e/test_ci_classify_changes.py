"""Unit tests for ``scripts/ci/classify_changes.py`` path-based CI job gating."""

from __future__ import annotations

import importlib.util
import sys
from pathlib import Path

import pytest


def _load_classifier(repo_root: Path):
    script = repo_root / "scripts" / "ci" / "classify_changes.py"
    spec = importlib.util.spec_from_file_location("ci_classify_changes", script)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = mod
    spec.loader.exec_module(mod)
    return mod


@pytest.mark.tier1
def test_docs_only_pr_skips_rust_windows_onboarding_and_blender(repo_root: Path) -> None:
    mod = _load_classifier(repo_root)
    res = mod.classify_files(["docs/package.json", "docs/package-lock.json"])
    assert res == {
        "rust": False,
        "windows_runtime": False,
        "onboarding": False,
        "blender": False,
        "e2e": True,
    }


@pytest.mark.tier1
def test_release_workflow_only_pr_skips_heavy_rust_jobs(repo_root: Path) -> None:
    mod = _load_classifier(repo_root)
    res = mod.classify_files([".github/workflows/release.yml", ".github/workflows/addrlib-publish.yml"])
    assert res == {
        "rust": False,
        "windows_runtime": False,
        "onboarding": False,
        "blender": False,
        "e2e": True,
    }


@pytest.mark.tier1
def test_blender_only_pr_runs_only_blender(repo_root: Path) -> None:
    mod = _load_classifier(repo_root)
    res = mod.classify_files(["blender/fablex_mesh_tools/__init__.py"])
    assert res == {
        "rust": False,
        "windows_runtime": False,
        "onboarding": False,
        "blender": True,
        "e2e": False,
    }


@pytest.mark.tier1
def test_vortex_or_mo2_only_pr_runs_only_e2e(repo_root: Path) -> None:
    mod = _load_classifier(repo_root)
    res = mod.classify_files(["vortex-extension/index.js", "mo2-plugin/game_fable.py"])
    assert res == {
        "rust": False,
        "windows_runtime": False,
        "onboarding": False,
        "blender": False,
        "e2e": True,
    }


@pytest.mark.tier1
def test_cargo_toml_and_ci_yml_trigger_everything(repo_root: Path) -> None:
    mod = _load_classifier(repo_root)
    for critical in ("Cargo.toml", "Cargo.lock", ".github/workflows/ci.yml"):
        res = mod.classify_files([critical])
        assert all(res.values()), f"{critical} must trigger all CI job groups: {res}"


@pytest.mark.tier1
def test_empty_file_list_fails_safe_to_all_true(repo_root: Path) -> None:
    mod = _load_classifier(repo_root)
    assert all(mod.classify_files([]).values())
