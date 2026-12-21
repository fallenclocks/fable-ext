"""Tier 1 — Area 10: Windows x64 Runtime (``fablex-proxy``, ``fablex-stage``, ``forzatech-bridge``, ``dummy-dx12-host``)."""

from __future__ import annotations

import sys
from collections.abc import Callable
from pathlib import Path
from typing import Any

import pytest

from _helpers import (
    VERSION_DLL_EXPORTS,
    WINHTTP_CORE_EXPORTS,
    ci_rust_suite_already_verified,
    find_def_files,
    load_toml,
    parse_def_exports,
    read_pe64_exports,
    run_cargo,
    run_cmd,
    strip_c_comments,
    strip_rust_comments,
)


def _concat_files(root: Path, pattern: str) -> str:
    if not root.is_dir():
        return ""
    return "\n".join(
        p.read_text(encoding="utf-8", errors="replace")
        for p in sorted(root.rglob(pattern))
        if p.is_file()
    )


@pytest.mark.tier1
def test_t1_10_01_proxy_def_exports_complete_version_and_winhttp(repo_root: Path) -> None:
    proxy_dir = repo_root / "crates" / "fablex-proxy"
    def_files = find_def_files(proxy_dir)
    assert "version" in def_files, f"Missing *version*.def under {proxy_dir}"
    assert "winhttp" in def_files, f"Missing *winhttp*.def under {proxy_dir}"

    ver_parsed = parse_def_exports(def_files["version"])
    assert set(ver_parsed.exports) == VERSION_DLL_EXPORTS, (
        f"version.def mismatch. Missing: {VERSION_DLL_EXPORTS - set(ver_parsed.exports)}, "
        f"Extra: {set(ver_parsed.exports) - VERSION_DLL_EXPORTS}"
    )

    wh_parsed = parse_def_exports(def_files["winhttp"])
    wh_set = set(wh_parsed.exports)
    assert len(wh_set) >= 53, f"Expected >= 53 winhttp.dll exports, got {len(wh_set)}"
    missing_core = WINHTTP_CORE_EXPORTS - wh_set
    assert not missing_core, f"winhttp.def missing core exports: {sorted(missing_core)}"


@pytest.mark.tier1
def test_t1_10_02_windows_crates_cfg_gating_and_targets(
    repo_root: Path, cargo_metadata_no_deps: dict[str, Any]
) -> None:
    pkgs = {pkg["name"]: pkg for pkg in cargo_metadata_no_deps.get("packages", [])}

    # fablex-proxy
    proxy_toml = load_toml(repo_root / "crates" / "fablex-proxy" / "Cargo.toml")
    proxy_lib = proxy_toml.get("lib", {})
    assert "cdylib" in proxy_lib.get("crate-type", [])
    proxy_feats = proxy_toml.get("features", {})
    assert "proxy-version" in proxy_feats and "proxy-winhttp" in proxy_feats
    assert "proxy-version" in proxy_feats.get("default", [])
    assert not (
        {"windows", "windows-sys", "windows-core", "winapi"}
        & set(proxy_toml.get("dependencies", {}).keys())
    ), "fablex-proxy must gate Windows deps under [target.'cfg(windows)'.dependencies]"

    # fablex-stage
    stage_toml = load_toml(repo_root / "crates" / "fablex-stage" / "Cargo.toml")
    stage_pkg = pkgs["fablex-stage"]
    stage_targets = stage_pkg.get("targets", [])
    has_core_cdylib = any(
        t.get("name") == "fablex_core" and "cdylib" in t.get("crate_types", [])
        for t in stage_targets
    )
    has_crashwatch_bin = any(
        t.get("name") == "fablex-crashwatch" and "bin" in t.get("kind", [])
        for t in stage_targets
    )
    assert has_core_cdylib, "fablex-stage must expose cdylib target 'fablex_core'"
    assert has_crashwatch_bin, "fablex-stage must expose bin target 'fablex-crashwatch'"
    assert not (
        {"windows", "windows-sys", "windows-core", "winapi"}
        & set(stage_toml.get("dependencies", {}).keys())
    ), "fablex-stage must gate Windows deps under [target.'cfg(windows)'.dependencies]"

    # forzatech-bridge
    bridge_toml = load_toml(repo_root / "crates" / "forzatech-bridge" / "Cargo.toml")
    unconditional_bridge_deps = set(bridge_toml.get("dependencies", {}).keys())
    assert not (
        {"windows", "windows-core", "imgui", "minhook"} & unconditional_bridge_deps
    ), f"forzatech-bridge must cfg(windows)-gate {unconditional_bridge_deps}"

    # tests/dummy-dx12-host & faulty-plugin
    host_toml = load_toml(repo_root / "tests" / "dummy-dx12-host" / "Cargo.toml")
    assert not (
        {"windows", "windows-core"} & set(host_toml.get("dependencies", {}).keys())
    ), "dummy-dx12-host must cfg(windows)-gate Windows dependencies"

    faulty_toml_path = repo_root / "tests" / "dummy-dx12-host" / "faulty-plugin" / "Cargo.toml"
    assert faulty_toml_path.is_file(), f"Missing {faulty_toml_path}"
    faulty_toml = load_toml(faulty_toml_path)
    assert "cdylib" in faulty_toml.get("lib", {}).get("crate-type", [])
    assert "fablex-abi" in faulty_toml.get("dependencies", {})


def _cargo_failure_context(stdout: str, stderr: str) -> str:
    def excerpt(stream: str) -> str:
        tail_start = max(0, len(stream) - 1500)
        panic = stream.find("panicked at")
        if panic < 0 or panic >= tail_start:
            return stream[tail_start:]
        start = max(0, panic - 120)
        end = panic + 750
        if end >= tail_start:
            return stream[start:]
        return f"{stream[start:end]}\n...\n{stream[tail_start:]}"

    return f"{excerpt(stdout)}\n{excerpt(stderr)}"


@pytest.mark.selfcheck
def test_cargo_failure_context_preserves_first_panic_and_tail() -> None:
    first = "thread 'nested' panicked at lib.rs:1\nmissing FX-W003"
    last = "thread 'outer' panicked at join"
    output = "x" * 3000 + first + "y" * 3000 + last
    context = _cargo_failure_context(output, "cargo failed")
    assert first in context
    assert context.endswith(output[-1500:] + "\ncargo failed")
    assert len(context) < 2500

    overlap = "x" * 2000 + first + "y" * 1600
    context = _cargo_failure_context(overlap, "")
    assert context.count(first) == 1
    assert context.endswith(overlap[-1500:] + "\n")
    assert context.count("y") == 1600


@pytest.mark.selfcheck
def test_cargo_failure_context_handles_streams_independently() -> None:
    assert (
        _cargo_failure_context("short", "panicked at test") == "short\npanicked at test"
    )
    no_panic = "discard" + "z" * 1500
    assert _cargo_failure_context(no_panic, "") == no_panic[-1500:] + "\n"
    stdout = "panicked at stdout" + "a" * 3000
    stderr = "panicked at stderr" + "b" * 3000
    context = _cargo_failure_context(stdout, stderr)
    assert "panicked at stdout" in context
    assert "panicked at stderr" in context
    assert len(context) < 5000


@pytest.mark.tier1
def test_t1_10_03_windows_crates_compile_and_pass_cargo_test_cross_platform(
    repo_root: Path,
) -> None:
    if not ci_rust_suite_already_verified():
        test_res = run_cargo(
            repo_root,
            ["test", "-p", "fablex-proxy", "-p", "fablex-stage", "-p", "forzatech-bridge"],
            timeout=300.0,
        )
        assert test_res.returncode == 0, (
            f"Cross-platform cargo test failed for Windows runtime crates:\n"
            f"{_cargo_failure_context(test_res.stdout, test_res.stderr)}"
        )

    winhttp_chk = run_cargo(
        repo_root,
        [
            "check",
            "-p",
            "fablex-proxy",
            "--no-default-features",
            "--features",
            "proxy-winhttp",
        ],
        timeout=180.0,
    )
    assert winhttp_chk.returncode == 0, (
        f"cargo check --features proxy-winhttp failed:\n{winhttp_chk.stderr[-1500:]}"
    )


@pytest.mark.tier1
def test_t1_10_04_stage_lifecycle_exports_and_seh_fail_fast_contract(
    repo_root: Path,
) -> None:
    stage_dir = repo_root / "crates" / "fablex-stage"
    stage_rs = strip_rust_comments(_concat_files(stage_dir / "src", "*.rs"))
    for sym in (
        "fablex_bootstrap",
        "fablex_tick",
        "fablex_shutdown",
        "fablex_is_bootstrapped",
    ):
        assert sym in stage_rs, f"Missing lifecycle export {sym!r} in fablex-stage"
    assert "no_mangle" in stage_rs, "Expected #[no_mangle] on fablex-stage C lifecycle exports"

    c_files = list(stage_dir.rglob("*.c"))
    assert c_files, "Expected C SEH attribution shim (*.c) inside crates/fablex-stage"
    c_src = strip_c_comments(
        "\n".join(p.read_text(encoding="utf-8", errors="replace") for p in c_files)
    )
    assert "__try" in c_src and "__except" in c_src, "C SEH shim must use MSVC __try/__except"
    assert "EXCEPTION_CONTINUE_SEARCH" in c_src, (
        "C SEH shim must return EXCEPTION_CONTINUE_SEARCH for fail-fast"
    )

    assert "PollWatcher" in stage_rs or "poll" in stage_rs.lower(), (
        "fablex-stage must implement USVFS-safe polling hot-reloader"
    )
    assert "real_path" in stage_rs, "fablex-stage hot-reloader must support real_path from load order"

    bridge_rs = strip_rust_comments(
        _concat_files(repo_root / "crates" / "forzatech-bridge" / "src", "*.rs")
    )
    assert "recon.log" in bridge_rs or "recon" in bridge_rs.lower(), (
        "forzatech-bridge must implement recon mode foundation"
    )


@pytest.mark.tier1
def test_t1_10_05_dummy_dx12_host_structure_and_modes_declared(repo_root: Path) -> None:
    host_rs = strip_rust_comments(_concat_files(repo_root / "tests" / "dummy-dx12-host" / "src", "*.rs"))
    for mode in ("hdr-resize", "hot-reload", "safe-mode", "seh-crash"):
        assert mode in host_rs, f"CLI mode {mode!r} missing from tests/dummy-dx12-host/src/"

    assert any(sym in host_rs for sym in VERSION_DLL_EXPORTS), (
        "Expected dummy-dx12-host to statically import at least one version.dll export symbol"
    )
    for marker in (
        "SetErrorMode",
        "EnumWarpAdapter",
        "D3D12_COMMAND_LIST_TYPE_COPY",
        "D3D12_COMMAND_LIST_TYPE_DIRECT",
    ):
        assert marker in host_rs, f"Expected Win32/DX12 marker {marker!r} in dummy-dx12-host"

    faulty_rs = strip_rust_comments(
        _concat_files(repo_root / "tests" / "dummy-dx12-host" / "faulty-plugin" / "src", "*.rs")
    )
    assert "fablex_plugin_entry" in faulty_rs or "export_fablex_plugin" in faulty_rs, (
        "faulty-plugin must export fablex_plugin_entry"
    )


@pytest.mark.tier1
@pytest.mark.windows_runtime
@pytest.mark.skipif(sys.platform != "win32", reason="Live Win32/DX12 PE execution requires Windows x64")
def test_t1_10_06_win32_dummy_host_hdr_resize_and_hot_reload(
    stage_dummy_dx12_runtime: Callable[[Path], dict[str, Path]], tmp_path: Path
) -> None:
    staged = stage_dummy_dx12_runtime(tmp_path / "run_hdr_hot")

    # Verify compiled PE64 Export Address Tables directly (independent of dumpbin on PATH)
    ver_exports = set(read_pe64_exports(staged["version_dll"]))
    assert ver_exports == VERSION_DLL_EXPORTS

    wh_exports = set(read_pe64_exports(staged["winhttp_dll"]))
    assert len(wh_exports) >= 53
    assert WINHTTP_CORE_EXPORTS.issubset(wh_exports)

    core_exports = set(read_pe64_exports(staged["core_dll"]))
    assert {
        "fablex_bootstrap",
        "fablex_tick",
        "fablex_shutdown",
        "fablex_is_bootstrapped",
    }.issubset(core_exports)

    res_hdr = run_cmd(
        [staged["host_exe"], "--mode", "hdr-resize", "--mods-dir", staged["mods_dir"]],
        cwd=staged["run_dir"],
        timeout=90.0,
    )
    assert res_hdr.returncode == 0, f"hdr-resize failed:\n{res_hdr.stdout}\n{res_hdr.stderr}"
    assert "DXGI_ERROR_DEVICE_REMOVED" not in f"{res_hdr.stdout}\n{res_hdr.stderr}"

    res_hot = run_cmd(
        [staged["host_exe"], "--mode", "hot-reload", "--mods-dir", staged["mods_dir"]],
        cwd=staged["run_dir"],
        timeout=90.0,
    )
    assert res_hot.returncode == 0, f"hot-reload failed:\n{res_hot.stdout}\n{res_hot.stderr}"


@pytest.mark.tier1
@pytest.mark.windows_runtime
@pytest.mark.skipif(sys.platform != "win32", reason="Live Win32/DX12 PE execution requires Windows x64")
def test_t1_10_07_win32_dummy_host_safe_mode_emits_fx_e310(
    stage_dummy_dx12_runtime: Callable[[Path], dict[str, Path]], tmp_path: Path
) -> None:
    staged = stage_dummy_dx12_runtime(tmp_path / "run_safe_mode")
    res = run_cmd(
        [staged["host_exe"], "--mode", "safe-mode", "--mods-dir", staged["mods_dir"]],
        cwd=staged["run_dir"],
        timeout=90.0,
    )
    assert res.returncode == 0, f"safe-mode failed:\n{res.stdout}\n{res.stderr}"

    logs_dir = staged["mods_dir"] / "_runtime" / "logs"
    log_text = "\n".join(
        p.read_text(encoding="utf-8", errors="replace")
        for p in sorted(logs_dir.rglob("*"))
        if p.is_file()
    ) if logs_dir.is_dir() else ""
    combined = f"{res.stdout}\n{res.stderr}\n{log_text}"
    assert "FX-E310" in combined, f"Expected FX-E310 safe-mode diagnostic in output/logs:\n{combined[:1500]}"
