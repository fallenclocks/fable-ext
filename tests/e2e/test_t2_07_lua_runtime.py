"""Tier 2 — Area 07: Lua 5.4 Syntax Faults (``FX-E401``), Stub Drift & Limit Boundaries."""

from __future__ import annotations

import shutil
from pathlib import Path
from typing import Any

import pytest

from _helpers import (
    assert_has_diagnostic,
    assert_no_errors,
    make_lua_script,
    make_manifest,
    run_fablex,
    run_fablex_check_json,
    write_mod,
)


@pytest.mark.tier2
def test_fx_e401_lua_syntax_error_in_check(
    fablex_bin: Path, tmp_mods_dir: Path, manifest_schema: dict[str, Any]
) -> None:
    write_mod(
        tmp_mods_dir,
        "broken_lua_mod",
        manifest=make_manifest("broken_lua_mod", schema=manifest_schema),
        scripts={"broken.lua": make_lua_script("syntax_error")},
    )
    res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert res.returncode != 0
    assert report["ok"] is False
    diag = assert_has_diagnostic(
        report, "FX-E401", severity="error", mods_include=["broken_lua_mod"]
    )
    combined = f"{diag.get('what', '')} {diag.get('why', '')} {diag.get('location', '')}"
    assert "broken.lua" in combined or "line" in combined.lower(), (
        f"Expected FX-E401 diagnostic to reference script file or line number: {diag!r}"
    )


@pytest.mark.tier2
def test_fx_e401_syntax_error_scoped_to_offending_mod_only(
    fablex_bin: Path, tmp_mods_dir: Path, manifest_schema: dict[str, Any]
) -> None:
    write_mod(
        tmp_mods_dir,
        "healthy_lua",
        manifest=make_manifest("healthy_lua", schema=manifest_schema),
        scripts={"main.lua": make_lua_script("valid")},
    )
    write_mod(
        tmp_mods_dir,
        "broken_lua",
        manifest=make_manifest("broken_lua", schema=manifest_schema),
        scripts={"bad.lua": make_lua_script("syntax_error")},
    )

    res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert res.returncode != 0
    diag = assert_has_diagnostic(
        report, "FX-E401", severity="error", mods_include=["broken_lua"]
    )
    assert "healthy_lua" not in diag["mods"], (
        f"FX-E401 must blame only broken_lua, not healthy_lua: {diag!r}"
    )


@pytest.mark.tier2
def test_codegen_check_detects_fablex_api_lua_drift(
    repo_root: Path, fablex_bin: Path, tmp_path: Path
) -> None:
    tmp_sdk = tmp_path / "sdk_copy"
    shutil.copytree(repo_root / "sdk-types", tmp_sdk)
    lua_copy = tmp_sdk / "fablex_api.lua"
    lua_copy.write_text(lua_copy.read_text(encoding="utf-8") + "\n-- deliberate drift\n", encoding="utf-8")

    res = run_fablex(fablex_bin, ["codegen", "--out-dir", tmp_sdk, "--check"], cwd=repo_root)
    assert res.returncode != 0, (
        "Expected `fablex codegen --out-dir <tmp> --check` to detect fablex_api.lua drift"
    )


@pytest.mark.tier2
def test_empty_and_comment_only_lua_scripts_valid(
    fablex_bin: Path, tmp_mods_dir: Path, manifest_schema: dict[str, Any]
) -> None:
    write_mod(
        tmp_mods_dir,
        "empty_lua_mod",
        manifest=make_manifest("empty_lua_mod", schema=manifest_schema),
        scripts={
            "empty.lua": "",
            "comments.lua": "-- only comments\n--[[ multi-line comment ]]\n",
        },
    )
    res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert res.returncode == 0
    assert_no_errors(report)


@pytest.mark.tier2
def test_invalid_lua_limits_in_manifest_rejected(
    fablex_bin: Path, tmp_mods_dir: Path, manifest_schema: dict[str, Any]
) -> None:
    write_mod(
        tmp_mods_dir,
        "bad_limits_mod",
        manifest=make_manifest(
            "bad_limits_mod",
            schema=manifest_schema,
            lua_limits={"max_memory_bytes": -1, "max_instructions_per_call": "fast"},
        ),
        scripts={"main.lua": make_lua_script("valid")},
    )
    res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert res.returncode != 0
    assert_has_diagnostic(report, "FX-E101", severity="error")
