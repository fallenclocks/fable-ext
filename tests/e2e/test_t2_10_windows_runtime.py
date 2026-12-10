"""Tier 2 — Area 10: Windows Runtime Safety Guards (No Static XInput/NtCreateFile/Swallowed SEH) & Live SEH Crash Zip."""

from __future__ import annotations

import json
import re
import shutil
import sys
import zipfile
from collections.abc import Callable
from pathlib import Path, PurePosixPath
from typing import Any

import pytest

from _helpers import (
    find_def_files,
    load_toml,
    make_manifest,
    mask_rust_string_literals,
    parse_def_exports,
    run_cmd,
    strip_c_comments,
    strip_rust_comments,
    write_mod,
)


def _read_stripped_rust(src_dir: Path) -> str:
    if not src_dir.is_dir():
        return ""
    parts = [
        strip_rust_comments(p.read_text(encoding="utf-8", errors="replace"))
        for p in sorted(src_dir.rglob("*.rs"))
        if p.is_file()
    ]
    return "\n".join(parts)


@pytest.mark.tier2
def test_t2_10_01_forbidden_crates_retour_and_bindgen_absent(
    repo_root: Path, cargo_metadata: dict[str, Any]
) -> None:
    forbidden = {"retour", "bindgen"}
    for toml_path in sorted(repo_root.rglob("Cargo.toml")):
        if "target" in toml_path.parts or ".git" in toml_path.parts:
            continue
        raw = load_toml(toml_path)
        serialized = json.dumps(raw)
        for bad in forbidden:
            assert f'"{bad}"' not in serialized, (
                f"Forbidden crate {bad!r} referenced in {toml_path}"
            )

    resolved_names = {pkg["name"] for pkg in cargo_metadata.get("packages", [])}
    hit = resolved_names & forbidden
    assert not hit, f"Forbidden crate(s) resolved in cargo metadata: {sorted(hit)}"


@pytest.mark.tier2
def test_t2_10_02_no_static_xinput_link_in_forzatech_bridge(repo_root: Path) -> None:
    stripped = _read_stripped_rust(repo_root / "crates" / "forzatech-bridge" / "src")
    assert stripped, "crates/forzatech-bridge/src/ has no Rust source files"

    # Reject static `use ...::XInputGetState`, `XboxController::XInputGetState`, or direct/glob `XInputGetState(`
    no_strings = mask_rust_string_literals(stripped)
    assert not re.search(r"use\s+[^;]*\bXInputGetState\b", no_strings), (
        "Static XInputGetState import breaks Windows systems lacking xinput1_4.dll"
    )
    assert not re.search(r"XboxController\s*::\s*XInputGetState", no_strings), (
        "Direct XboxController::XInputGetState call triggers static raw-dylib import"
    )
    assert not re.search(r"\bXInputGetState\s*\(", no_strings), (
        "Direct/glob-imported XInputGetState(...) call triggers static link; resolve via GetProcAddress"
    )

    if "XInputGetState" in stripped:
        assert "GetModuleHandleW" in no_strings and "GetProcAddress" in no_strings, (
            "XInputGetState must be resolved dynamically via GetModuleHandleW + GetProcAddress"
        )


@pytest.mark.tier2
def test_t2_10_03_no_ntcreatefile_hook_in_forzatech_bridge(repo_root: Path) -> None:
    stripped = _read_stripped_rust(repo_root / "crates" / "forzatech-bridge" / "src")
    assert stripped, "crates/forzatech-bridge/src/ has no Rust source files"

    assert "NtCreateFile" not in stripped, (
        "forzatech-bridge must NEVER reference or hook NtCreateFile (breaks MO2 USVFS ntdll hooks)"
    )
    assert "TL_IN_HOOK" in stripped, (
        "forzatech-bridge VFS hooks must guard re-entrancy with TL_IN_HOOK thread-local"
    )


@pytest.mark.tier2
def test_t2_10_04_proxy_def_has_no_hardcoded_system_paths_and_loader_lock_hygiene(
    repo_root: Path,
) -> None:
    proxy_dir = repo_root / "crates" / "fablex-proxy"
    def_files = find_def_files(proxy_dir)
    assert "version" in def_files and "winhttp" in def_files

    for label, path in def_files.items():
        parsed = parse_def_exports(path)
        assert not parsed.duplicates, f"Duplicate exports in {label}.def: {parsed.duplicates}"
        uncommented_lower = "\n".join(
            line.split(";", 1)[0] for line in path.read_text(encoding="utf-8").splitlines()
        ).lower()
        assert "c:\\windows" not in uncommented_lower and "system32" not in uncommented_lower, (
            f"{label}.def must NOT hardcode C:\\Windows\\System32 forwarders"
        )
        for fwd in parsed.forwarders:
            fwd_low = fwd.lower()
            assert "c:\\windows" not in fwd_low and "system32" not in fwd_low, (
                f"{label}.def forwarder {fwd!r} must NOT hardcode C:\\Windows\\System32 paths"
            )

    proxy_rs = _read_stripped_rust(proxy_dir / "src")
    assert "GetSystemDirectoryW" in proxy_rs, "fablex-proxy must resolve System32 via GetSystemDirectoryW"
    assert "DisableThreadLibraryCalls" in proxy_rs, "fablex-proxy DllMain must call DisableThreadLibraryCalls"
    assert "version_chain" in proxy_rs or "_chain.dll" in proxy_rs, (
        "fablex-proxy must support version_chain.dll chaining"
    )


@pytest.mark.tier2
def test_t2_10_05_stage_seh_shim_never_swallows_and_crashwatch_client_pointers(
    repo_root: Path,
) -> None:
    stage_dir = repo_root / "crates" / "fablex-stage"
    c_files = sorted(stage_dir.rglob("*.c"))
    assert c_files, f"Missing C SEH attribution shim (*.c) in {stage_dir}"

    stripped_c = "\n".join(
        strip_c_comments(p.read_text(encoding="utf-8", errors="replace")) for p in c_files
    )
    assert "EXCEPTION_CONTINUE_SEARCH" in stripped_c, (
        "C SEH shim must propagate hardware faults via EXCEPTION_CONTINUE_SEARCH"
    )
    assert "EXCEPTION_EXECUTE_HANDLER" not in stripped_c, (
        "C SEH shim must NEVER swallow hardware faults with EXCEPTION_EXECUTE_HANDLER"
    )

    stage_rs = _read_stripped_rust(stage_dir / "src")
    assert re.search(
        r"ClientPointers\s*[:=]\s*(?:true\.into\(\)|(?:[A-Za-z0-9_]+::)*BOOL(?:\s*\(\s*1\s*\)|::from\s*\(\s*true\s*\))|(?:[A-Za-z0-9_]+::)*TRUE\b|1\b)",
        stage_rs,
    ), "fablex-crashwatch must set MINIDUMP_EXCEPTION_INFORMATION.ClientPointers = TRUE"
    assert "250" in stage_rs, "fablex-crashwatch must enforce the 250-log ring buffer cap"


@pytest.mark.tier2
@pytest.mark.windows_runtime
@pytest.mark.skipif(sys.platform != "win32", reason="Live Win32 SEH crash bundle requires Windows x64")
def test_t2_10_06_win32_dummy_host_seh_crash_produces_attributed_zip(
    stage_dummy_dx12_runtime: Callable[[Path], dict[str, Path]],
    tmp_path: Path,
    manifest_schema: dict[str, Any],
) -> None:
    staged = stage_dummy_dx12_runtime(tmp_path / "run_seh_crash")
    mods_dir = staged["mods_dir"]
    faulty_dll_name = staged["faulty_dll"].name

    faulty_mod_dir = write_mod(
        mods_dir,
        "ci_faulty_native",
        manifest=make_manifest(
            "ci_faulty_native",
            schema=manifest_schema,
            tiers={"plugins": [f"plugins/{faulty_dll_name}"]},
        ),
    )
    plugins_dir = faulty_mod_dir / "plugins"
    plugins_dir.mkdir(parents=True, exist_ok=True)
    shutil.copy2(staged["faulty_dll"], plugins_dir / faulty_dll_name)

    res = run_cmd(
        [staged["host_exe"], "--mode", "seh-crash", "--mods-dir", mods_dir],
        cwd=staged["run_dir"],
        timeout=60.0,
    )
    assert res.returncode != 0, "Expected fail-fast non-zero exit on deliberate Tier 3 SEH fault"

    crash_dir = mods_dir / "_runtime" / "crash_reports"
    zips = sorted(crash_dir.glob("crash_report_*.zip"))
    assert zips, f"Expected crash_report_*.zip in {crash_dir}"

    with zipfile.ZipFile(zips[-1], "r") as zf:
        assert zf.testzip() is None
        by_base = {PurePosixPath(n.replace("\\", "/")).name: n for n in zf.namelist()}

        for required in (
            "crash.dmp",
            "attribution.json",
            "mod_graph.json",
            "domains.json",
            "environment.json",
            "recent_logs.jsonl",
        ):
            assert required in by_base, f"Missing {required!r} in crash zip {list(by_base)}"

        # Accept either load_order.json or fablex_load_order.json (Spec Caveat #2)
        lo_key = (
            "load_order.json"
            if "load_order.json" in by_base
            else "fablex_load_order.json"
            if "fablex_load_order.json" in by_base
            else None
        )
        assert lo_key is not None, f"Missing load_order.json / fablex_load_order.json in {list(by_base)}"

        dmp_bytes = zf.read(by_base["crash.dmp"])
        assert len(dmp_bytes) >= 4 and dmp_bytes.startswith(b"MDMP"), (
            "crash.dmp must be non-empty Windows Minidump starting with 'MDMP'"
        )

        attr = json.loads(zf.read(by_base["attribution.json"]).decode("utf-8"))
        attr_dump = json.dumps(attr)
        assert "ci_faulty_native" in attr_dump
        assert "FX-E405" in attr_dump

        for json_entry in (lo_key, "mod_graph.json", "domains.json", "environment.json"):
            json.loads(zf.read(by_base[json_entry]).decode("utf-8"))

        log_lines = [
            line
            for line in zf.read(by_base["recent_logs.jsonl"]).decode("utf-8").splitlines()
            if line.strip()
        ]
        assert 1 <= len(log_lines) <= 250
        for line in log_lines:
            json.loads(line)
