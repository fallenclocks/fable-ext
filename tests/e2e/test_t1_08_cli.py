"""Tier 1 — Area 08: Unified CLI (``fablex new``, ``check``, ``inspect``, ``pack``, ``codegen``)."""

from __future__ import annotations

import json
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path
from typing import Any

import pytest

from _helpers import (
    assert_no_errors,
    assert_valid,
    load_toml,
    run_cargo_test_crate,
    run_fablex,
    run_fablex_check_json,
)


@pytest.mark.tier1
def test_cli_help_and_version_advertise_all_subcommands(fablex_bin: Path) -> None:
    help_res = run_fablex(fablex_bin, ["--help"])
    assert help_res.returncode == 0, help_res.stderr
    for subcmd in ("new", "check", "inspect", "pack", "codegen"):
        assert subcmd in help_res.stdout, f"Subcommand {subcmd!r} missing from `fablex --help`"

    ver_res = run_fablex(fablex_bin, ["--version"])
    assert ver_res.returncode == 0, ver_res.stderr
    assert ver_res.stdout.strip()


@pytest.mark.tier1
def test_new_tier_asset_scaffold_and_check_roundtrip(
    fablex_bin: Path,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
    patch_schema: dict[str, Any],
) -> None:
    mods_dir = tmp_path / "mods"
    mods_dir.mkdir()
    res = run_fablex(
        fablex_bin, ["new", "test_asset_mod", "--tier", "asset", "--dir", mods_dir], cwd=tmp_path
    )
    assert res.returncode == 0, f"fablex new --tier asset failed:\n{res.stderr}"

    mod_dir = mods_dir / "test_asset_mod"
    mf = json.loads((mod_dir / "manifest.json").read_text(encoding="utf-8"))
    assert_valid(mf, manifest_schema, "scaffolded-asset-manifest")
    assert (mod_dir / "config.defaults.toml").is_file()
    load_toml(mod_dir / "config.defaults.toml")

    for patch_file in sorted(mod_dir.rglob("*.patch.json")):
        patch_doc = json.loads(patch_file.read_text(encoding="utf-8"))
        assert_valid(patch_doc, patch_schema, f"scaffolded-patch:{patch_file.name}")

    chk_res, report = run_fablex_check_json(fablex_bin, mods_dir)
    assert chk_res.returncode == 0
    assert_no_errors(report)


@pytest.mark.tier1
def test_new_tier_script_scaffold_and_check_roundtrip(
    fablex_bin: Path,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
) -> None:
    mods_dir = tmp_path / "mods"
    mods_dir.mkdir()
    res = run_fablex(
        fablex_bin, ["new", "test_script_mod", "--tier", "script", "--dir", mods_dir], cwd=tmp_path
    )
    assert res.returncode == 0, f"fablex new --tier script failed:\n{res.stderr}"

    mod_dir = mods_dir / "test_script_mod"
    mf = json.loads((mod_dir / "manifest.json").read_text(encoding="utf-8"))
    assert_valid(mf, manifest_schema, "scaffolded-script-manifest")
    assert (mod_dir / "config.defaults.toml").is_file()
    load_toml(mod_dir / "config.defaults.toml")

    lua_files = list(mod_dir.rglob("*.lua"))
    assert lua_files, "Expected at least one scaffolded .lua script in Tier 2 mod"

    luarc_path = mod_dir / ".luarc.json"
    assert luarc_path.is_file(), "Expected scaffolded .luarc.json in Tier 2 mod"
    luarc = json.loads(luarc_path.read_text(encoding="utf-8"))
    assert isinstance(luarc, dict)

    chk_res, report = run_fablex_check_json(fablex_bin, mods_dir)
    assert chk_res.returncode == 0
    assert_no_errors(report)


@pytest.mark.tier1
def test_new_tier_native_scaffold_and_check_roundtrip(
    fablex_bin: Path,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
) -> None:
    mods_dir = tmp_path / "mods"
    mods_dir.mkdir()
    res = run_fablex(
        fablex_bin, ["new", "test_native_mod", "--tier", "native", "--dir", mods_dir], cwd=tmp_path
    )
    assert res.returncode == 0, f"fablex new --tier native failed:\n{res.stderr}"

    mod_dir = mods_dir / "test_native_mod"
    mf = json.loads((mod_dir / "manifest.json").read_text(encoding="utf-8"))
    assert_valid(mf, manifest_schema, "scaffolded-native-manifest")
    assert (mod_dir / "config.defaults.toml").is_file()
    load_toml(mod_dir / "config.defaults.toml")

    all_text = "\n".join(
        p.read_text(encoding="utf-8", errors="replace")
        for p in sorted(mod_dir.rglob("*"))
        if p.is_file() and p.suffix in {".rs", ".c", ".cpp", ".toml"}
    )
    assert "MockEngineBridge" in all_text or "fablex_plugin_entry" in all_text or "export_fablex_plugin" in all_text, (
        "Expected Tier 3 native scaffold to include plugin entrypoint or MockEngineBridge test"
    )

    chk_res, report = run_fablex_check_json(fablex_bin, mods_dir)
    assert chk_res.returncode == 0
    assert_no_errors(report)


@pytest.mark.tier1
def test_pack_standard_nexus_zip_layout(fablex_bin: Path, tmp_path: Path) -> None:
    mods_dir = tmp_path / "mods"
    mods_dir.mkdir()
    new_res = run_fablex(
        fablex_bin, ["new", "pack_mod", "--tier", "asset", "--dir", mods_dir], cwd=tmp_path
    )
    assert new_res.returncode == 0, new_res.stderr

    out_zip = tmp_path / "pack_mod.zip"
    pack_res = run_fablex(
        fablex_bin, ["pack", mods_dir / "pack_mod", "--out", out_zip], cwd=tmp_path
    )
    assert pack_res.returncode == 0, f"fablex pack failed:\n{pack_res.stderr}"
    assert out_zip.is_file()

    with zipfile.ZipFile(out_zip, "r") as zf:
        assert zf.testzip() is None
        names = {n.replace("\\", "/") for n in zf.namelist()}
        assert "pack_mod/manifest.json" in names, f"Missing pack_mod/manifest.json in {names}"
        assert "pack_mod/config.defaults.toml" in names, (
            f"Missing pack_mod/config.defaults.toml in {names}"
        )


@pytest.mark.tier1
def test_pack_with_fomod_valid_xml_metadata(fablex_bin: Path, tmp_path: Path) -> None:
    mods_dir = tmp_path / "mods"
    mods_dir.mkdir()
    new_res = run_fablex(
        fablex_bin, ["new", "fomod_mod", "--tier", "asset", "--dir", mods_dir], cwd=tmp_path
    )
    assert new_res.returncode == 0, new_res.stderr

    out_zip = tmp_path / "fomod_mod.zip"
    pack_res = run_fablex(
        fablex_bin, ["pack", mods_dir / "fomod_mod", "--out", out_zip, "--fomod"], cwd=tmp_path
    )
    assert pack_res.returncode == 0, f"fablex pack --fomod failed:\n{pack_res.stderr}"
    assert out_zip.is_file()

    with zipfile.ZipFile(out_zip, "r") as zf:
        assert zf.testzip() is None
        by_lower = {n.replace("\\", "/").lower(): n for n in zf.namelist()}
        assert "fomod/info.xml" in by_lower, f"Missing fomod/info.xml in {list(by_lower)}"
        assert "fomod/moduleconfig.xml" in by_lower, (
            f"Missing fomod/ModuleConfig.xml in {list(by_lower)}"
        )
        # Both XML files must parse cleanly via ElementTree
        info_root = ET.fromstring(zf.read(by_lower["fomod/info.xml"]))
        cfg_root = ET.fromstring(zf.read(by_lower["fomod/moduleconfig.xml"]))
        assert info_root.tag
        assert cfg_root.tag


@pytest.mark.tier1
def test_codegen_out_dir_and_cli_workspace_parity_tests(
    repo_root: Path, fablex_bin: Path, tmp_path: Path
) -> None:
    out_dir = tmp_path / "sdk_out"
    gen_res = run_fablex(fablex_bin, ["codegen", "--out-dir", out_dir], cwd=repo_root)
    assert gen_res.returncode == 0, gen_res.stderr

    chk_res = run_fablex(fablex_bin, ["codegen", "--out-dir", out_dir, "--check"], cwd=repo_root)
    assert chk_res.returncode == 0, chk_res.stderr

    for fname in ("fablex_sdk.h", "fablex_api.lua"):
        assert (out_dir / fname).read_bytes() == (repo_root / "sdk-types" / fname).read_bytes()

    _res, passed = run_cargo_test_crate(repo_root, "fablex-cli")
    assert passed >= 2, f"Expected >= 2 passing tests in fablex-cli (workspace_layers/schema_parity), got {passed}"
