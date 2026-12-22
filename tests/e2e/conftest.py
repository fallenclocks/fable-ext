"""Shared opaque-box pytest fixtures for the FableExt Phase 0 E2E test suite."""

from __future__ import annotations

import json
import os
import shutil
import sys
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any

import pytest

from _helpers.cli_runner import (
    get_cargo_metadata,
    locate_or_build_fablex,
    run_cargo,
    run_npm,
)
from _helpers.mo2_shim import Mo2ShimEnvironment


@pytest.fixture(scope="session")
def repo_root() -> Path:
    """Resolve the target ``fallenclocks/fable-ext`` repository root."""
    env_root = os.environ.get("FABLEX_REPO_ROOT")
    if env_root:
        return Path(env_root).resolve()
    return Path(__file__).resolve().parents[2]


@pytest.fixture(scope="session")
def fablex_bin(repo_root: Path) -> Path:
    """Locate or build the compiled ``fablex`` CLI binary once per session."""
    return locate_or_build_fablex(repo_root)


@pytest.fixture(scope="session")
def cargo_metadata(repo_root: Path) -> dict[str, Any]:
    """Return full resolved ``cargo metadata --format-version 1`` JSON (cached per session)."""
    return get_cargo_metadata(repo_root, no_deps=False)


@pytest.fixture(scope="session")
def cargo_metadata_no_deps(repo_root: Path) -> dict[str, Any]:
    """Return workspace-only ``cargo metadata --no-deps --format-version 1`` JSON (cached per session)."""
    return get_cargo_metadata(repo_root, no_deps=True)


@pytest.fixture(scope="session")
def schemas(repo_root: Path) -> dict[str, dict[str, Any]]:
    """Load the 3 locked Draft 2020-12 JSON Schemas from ``schemas/``."""
    schemas_dir = repo_root / "schemas"
    loaded: dict[str, dict[str, Any]] = {}
    for key in ("manifest", "patch", "load_order"):
        schema_path = schemas_dir / f"{key}.schema.json"
        if not schema_path.is_file():
            msg = f"Required locked schema missing: {schema_path}"
            raise AssertionError(msg)
        loaded[key] = json.loads(schema_path.read_text(encoding="utf-8"))
    return loaded


@pytest.fixture(scope="session")
def manifest_schema(schemas: dict[str, dict[str, Any]]) -> dict[str, Any]:
    return schemas["manifest"]


@pytest.fixture(scope="session")
def patch_schema(schemas: dict[str, dict[str, Any]]) -> dict[str, Any]:
    return schemas["patch"]


@pytest.fixture(scope="session")
def load_order_schema(schemas: dict[str, dict[str, Any]]) -> dict[str, Any]:
    return schemas["load_order"]


@pytest.fixture
def tmp_mods_dir(tmp_path: Path) -> Path:
    """Create a fresh isolated ``FableExtMods/`` workspace per test."""
    mods_dir = tmp_path / "FableExtMods"
    (mods_dir / "_config").mkdir(parents=True, exist_ok=True)
    (mods_dir / "_runtime" / "crash_reports").mkdir(parents=True, exist_ok=True)
    return mods_dir


@pytest.fixture
def fake_mobase(tmp_path: Path) -> Iterator[Mo2ShimEnvironment]:
    """Install clean opaque-box ``mobase``/``PyQt6``/``basic_game`` shims into ``sys.modules``."""
    with Mo2ShimEnvironment(tmp_path / "_qt_stdpaths") as env:
        yield env


@pytest.fixture(scope="session")
def built_docs_dist(repo_root: Path, tmp_path_factory: pytest.TempPathFactory) -> Path:
    """Build the Astro 7.4 Starlight docs site once per session and return ``docs/dist``.

    Under pytest-xdist every worker has its own session, but they all share ``docs/``: the
    first worker to get the lock builds, the rest wait and reuse its ``dist``.
    """
    if os.environ.get("PYTEST_XDIST_WORKER") is None:
        return _build_docs_dist(repo_root)

    from filelock import FileLock

    shared_tmp = tmp_path_factory.getbasetemp().parent
    built_marker = shared_tmp / "docs_dist.built"
    with FileLock(str(shared_tmp / "docs_dist.lock")):
        if not built_marker.exists():
            _build_docs_dist(repo_root)
            built_marker.write_text("ok", encoding="utf-8")
    return repo_root / "docs" / "dist"


def _build_docs_dist(repo_root: Path) -> Path:
    docs_dir = repo_root / "docs"
    if not docs_dir.is_dir():
        msg = f"Docs directory missing: {docs_dir}"
        raise AssertionError(msg)

    if not (docs_dir / "node_modules").is_dir():
        ci_res = run_npm(docs_dir, ["ci"], timeout=180.0)
        if ci_res.returncode != 0:
            msg = (
                f"npm --prefix docs ci failed (rc={ci_res.returncode}):\n"
                f"stdout:\n{ci_res.stdout[-1500:]}\nstderr:\n{ci_res.stderr[-1500:]}"
            )
            raise AssertionError(msg)

    build_res = run_npm(docs_dir, ["run", "build"], timeout=180.0)
    if build_res.returncode != 0:
        msg = (
            f"npm --prefix docs run build failed (rc={build_res.returncode}):\n"
            f"stdout:\n{build_res.stdout[-1500:]}\nstderr:\n{build_res.stderr[-1500:]}"
        )
        raise AssertionError(msg)

    dist_dir = docs_dir / "dist"
    if not dist_dir.is_dir():
        msg = f"Astro build exited 0 but {dist_dir} does not exist"
        raise AssertionError(msg)
    return dist_dir


@pytest.fixture(scope="session")
def stage_dummy_dx12_runtime(
    repo_root: Path, tmp_path_factory: pytest.TempPathFactory
) -> Callable[[Path], dict[str, Path]]:
    """Build Windows x64 runtime binaries once on win32 and return a per-test staging helper."""
    if sys.platform != "win32":
        pytest.skip("Live Win32/DX12 runtime binaries require Windows x64")

    meta = get_cargo_metadata(repo_root, no_deps=True)

    built_cache = tmp_path_factory.mktemp("win32_runtime_bins")
    target_debug = Path(meta.get("target_directory", repo_root / "target")) / "debug"

    # 1. Build the proxy that ships, fablex-proxy-sledgehammer (winhttp variant first, copy aside, then default version variant)
    res_winhttp = run_cargo(
        repo_root,
        ["build", "-p", "fablex-proxy-sledgehammer", "--no-default-features", "--features", "proxy-winhttp"],
        timeout=300.0,
    )
    assert res_winhttp.returncode == 0, f"winhttp proxy build failed:\n{res_winhttp.stderr}"
    winhttp_src = target_debug / "fablex_proxy_sledgehammer.dll"
    assert winhttp_src.is_file(), f"Missing built winhttp proxy DLL at {winhttp_src}"
    winhttp_cached = built_cache / "winhttp.dll"
    shutil.copy2(winhttp_src, winhttp_cached)

    res_version = run_cargo(repo_root, ["build", "-p", "fablex-proxy-sledgehammer"], timeout=300.0)
    assert res_version.returncode == 0, f"version proxy build failed:\n{res_version.stderr}"
    version_src = target_debug / "fablex_proxy_sledgehammer.dll"
    assert version_src.is_file(), f"Missing built version proxy DLL at {version_src}"
    version_cached = built_cache / "version.dll"
    shutil.copy2(version_src, version_cached)

    # 2. Build fablex-stage (fablex_core.dll + fablex-crashwatch.exe)
    res_stage = run_cargo(repo_root, ["build", "-p", "fablex-stage"], timeout=300.0)
    assert res_stage.returncode == 0, f"fablex-stage build failed:\n{res_stage.stderr}"
    core_dll = target_debug / "fablex_core.dll"
    crashwatch_exe = target_debug / "fablex-crashwatch.exe"
    assert core_dll.is_file(), f"Missing {core_dll}"
    assert crashwatch_exe.is_file(), f"Missing {crashwatch_exe}"

    # 3. Build dummy-dx12-host & faulty-plugin (workspace member or standalone manifest)
    host_manifest = repo_root / "tests" / "dummy-dx12-host" / "Cargo.toml"
    faulty_manifest = repo_root / "tests" / "dummy-dx12-host" / "faulty-plugin" / "Cargo.toml"

    host_pkg = None
    for pkg in meta.get("packages", []):
        if Path(pkg["manifest_path"]).resolve() == host_manifest.resolve():
            host_pkg = pkg["name"]
            break

    if host_pkg is not None:
        res_host = run_cargo(repo_root, ["build", "-p", host_pkg], timeout=300.0)
        host_exe = target_debug / "dummy-dx12-host.exe"
    else:
        res_host = run_cargo(
            repo_root, ["build", "--manifest-path", host_manifest], timeout=300.0
        )
        host_exe = host_manifest.parent / "target" / "debug" / "dummy-dx12-host.exe"
    assert res_host.returncode == 0, f"dummy-dx12-host build failed:\n{res_host.stderr}"
    assert host_exe.is_file(), f"Missing {host_exe}"

    faulty_pkg = None
    for pkg in meta.get("packages", []):
        if Path(pkg["manifest_path"]).resolve() == faulty_manifest.resolve():
            faulty_pkg = pkg["name"]
            break

    if faulty_pkg is not None:
        res_faulty = run_cargo(repo_root, ["build", "-p", faulty_pkg], timeout=300.0)
        faulty_search = target_debug
    else:
        res_faulty = run_cargo(
            repo_root, ["build", "--manifest-path", faulty_manifest], timeout=300.0
        )
        faulty_search = faulty_manifest.parent / "target" / "debug"
    assert res_faulty.returncode == 0, f"faulty-plugin build failed:\n{res_faulty.stderr}"

    faulty_dlls = [
        p
        for p in sorted(faulty_search.glob("*.dll"))
        if "faulty" in p.stem.lower() or "ci_faulty" in p.stem.lower()
    ]
    assert faulty_dlls, f"No faulty-plugin DLL found in {faulty_search}"
    faulty_dll = faulty_dlls[0]

    def _stage(run_dir: Path) -> dict[str, Path]:
        run_dir.mkdir(parents=True, exist_ok=True)
        mods_dir = run_dir / "FableExtMods"
        bin_dir = mods_dir / "_bin"
        bin_dir.mkdir(parents=True, exist_ok=True)
        (mods_dir / "_runtime" / "crash_reports").mkdir(parents=True, exist_ok=True)
        (mods_dir / "_runtime" / "logs").mkdir(parents=True, exist_ok=True)

        staged_host = run_dir / "dummy-dx12-host.exe"
        staged_version = run_dir / "version.dll"
        staged_core = bin_dir / "fablex_core.dll"
        staged_crashwatch = bin_dir / "fablex-crashwatch.exe"

        shutil.copy2(host_exe, staged_host)
        shutil.copy2(version_cached, staged_version)
        shutil.copy2(core_dll, staged_core)
        shutil.copy2(crashwatch_exe, staged_crashwatch)

        return {
            "run_dir": run_dir,
            "mods_dir": mods_dir,
            "host_exe": staged_host,
            "version_dll": staged_version,
            "winhttp_dll": winhttp_cached,
            "core_dll": staged_core,
            "crashwatch_exe": staged_crashwatch,
            "faulty_dll": faulty_dll,
        }

    return _stage
