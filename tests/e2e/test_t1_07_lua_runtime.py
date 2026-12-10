"""Tier 1 — Area 07: Tier 2 Lua 5.4 Sandbox, Quotas, Event Bus & LuaLS Stubs."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest

from _helpers import (
    assert_no_errors,
    make_lua_script,
    make_manifest,
    run_cargo_test_crate,
    run_fablex,
    run_fablex_check_json,
    write_mod,
)


@pytest.mark.tier1
def test_fablex_api_lua_luacats_metadata_and_core_namespaces(repo_root: Path) -> None:
    lua_api = repo_root / "sdk-types" / "fablex_api.lua"
    assert lua_api.is_file(), f"Missing generated LuaLS stub file: {lua_api}"
    raw = lua_api.read_bytes()
    assert b"\r\n" not in raw, "sdk-types/fablex_api.lua must use LF-only line endings"
    text = raw.decode("utf-8")

    for tag in ("---@meta", "---@class", "---@param", "---@return"):
        assert tag in text, f"Missing LuaCATS annotation {tag!r} in sdk-types/fablex_api.lua"

    for ns in ("log", "mod", "cosave", "events", "hooks", "domains"):
        assert f"fablex.{ns}" in text or f"---@field {ns}" in text, (
            f"Missing core namespace {ns!r} in sdk-types/fablex_api.lua"
        )


@pytest.mark.tier1
def test_fablex_api_lua_all_six_rpg_domains_and_methods(repo_root: Path) -> None:
    lua_api = repo_root / "sdk-types" / "fablex_api.lua"
    assert lua_api.is_file(), f"Missing {lua_api}"
    text = lua_api.read_text(encoding="utf-8")

    for domain in ("character", "ui", "economy", "npc_social", "combat", "world"):
        assert domain in text, f"Domain {domain!r} missing from sdk-types/fablex_api.lua"

    for log_lvl in ("trace", "debug", "info", "warn", "error"):
        assert log_lvl in text, f"Log level {log_lvl!r} missing from sdk-types/fablex_api.lua"

    for cosave_op in ("get", "set", "delete"):
        assert cosave_op in text, f"Co-save op {cosave_op!r} missing from sdk-types/fablex_api.lua"

    for ev_op in ("on", "off", "emit"):
        assert ev_op in text, f"Event bus op {ev_op!r} missing from sdk-types/fablex_api.lua"


@pytest.mark.tier1
def test_fablex_api_lua_codegen_zero_drift(
    repo_root: Path, fablex_bin: Path, tmp_path: Path
) -> None:
    check_res = run_fablex(fablex_bin, ["codegen", "--check"], cwd=repo_root)
    assert check_res.returncode == 0, f"fablex codegen --check failed:\n{check_res.stderr}"

    gen_dir = tmp_path / "sdk_gen"
    gen_res = run_fablex(fablex_bin, ["codegen", "--out-dir", gen_dir], cwd=repo_root)
    assert gen_res.returncode == 0, f"fablex codegen --out-dir failed:\n{gen_res.stderr}"

    committed = (repo_root / "sdk-types" / "fablex_api.lua").read_bytes()
    generated = (gen_dir / "fablex_api.lua").read_bytes()
    assert generated == committed, "Generated fablex_api.lua drifted from sdk-types/fablex_api.lua"


@pytest.mark.tier1
def test_fablex_check_accepts_valid_lua54_mod(
    fablex_bin: Path,
    tmp_mods_dir: Path,
    manifest_schema: dict[str, Any],
) -> None:
    write_mod(
        tmp_mods_dir,
        "valid_lua54_mod",
        manifest=make_manifest("valid_lua54_mod", schema=manifest_schema),
        scripts={"main.lua": make_lua_script("valid")},
    )
    res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert res.returncode == 0
    assert_no_errors(report)


@pytest.mark.tier1
def test_fablex_script_crate_runtime_tests_pass(repo_root: Path) -> None:
    _res, passed = run_cargo_test_crate(repo_root, "fablex-script")
    assert passed >= 5, (
        f"Expected >= 5 passing tests in fablex-script (per-mod VMs, sandbox stripping, "
        f"RAM/instruction quotas FX-E401/E402, fablex.events bus, hot-reload), got {passed}"
    )


@pytest.mark.tier1
def test_fablex_check_accepts_multi_script_lua_mod_with_limits(
    fablex_bin: Path,
    tmp_mods_dir: Path,
    manifest_schema: dict[str, Any],
) -> None:
    write_mod(
        tmp_mods_dir,
        "multi_lua_mod",
        manifest=make_manifest(
            "multi_lua_mod",
            schema=manifest_schema,
            lua_limits={
                "max_memory_bytes": 8_388_608,
                "max_instructions_per_call": 500_000,
            },
        ),
        scripts={
            "main.lua": make_lua_script("valid"),
            "helper.lua": "local M = {}\nfunction M.double(x) return x * 2 end\nreturn M\n",
        },
    )
    res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert res.returncode == 0
    assert_no_errors(report)
