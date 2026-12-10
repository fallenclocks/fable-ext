"""Tier 2 — Area 08: Unified CLI Error Handling, Preflight Gates, JSON Purity & Boundaries."""

from __future__ import annotations

import json
import zipfile
from pathlib import Path
from typing import Any

import pytest

from _helpers import (
    assert_check_envelope,
    assert_no_rust_panic,
    make_load_order,
    make_lua_script,
    make_manifest,
    make_patch,
    make_patch_op,
    make_sqlite_slt,
    resolve_sample_bxml,
    run_fablex,
    run_fablex_check_json,
    write_mod,
)


@pytest.mark.tier2
def test_new_rejects_invalid_mod_ids_and_tiers(fablex_bin: Path, tmp_path: Path) -> None:
    mods_dir = tmp_path / "mods"
    mods_dir.mkdir()

    bad_invocations = [
        ["new", "../escape", "--tier", "asset", "--dir", mods_dir],
        ["new", "BadName", "--tier", "asset", "--dir", mods_dir],
        ["new", "a", "--tier", "asset", "--dir", mods_dir],
        ["new", "valid_mod", "--tier", "bogus", "--dir", mods_dir],
    ]
    for args in bad_invocations:
        res = run_fablex(fablex_bin, args, cwd=tmp_path)
        assert_no_rust_panic(res)
        assert res.returncode != 0, f"Expected non-zero exit for `fablex {args!r}`"

    assert not (tmp_path / "escape").exists()
    assert not (mods_dir / "BadName").exists()
    assert not (mods_dir / "a").exists()
    assert not (mods_dir / "valid_mod").exists()


@pytest.mark.tier2
def test_new_refuses_overwrite_existing_nonempty_dir(
    fablex_bin: Path, tmp_path: Path
) -> None:
    mods_dir = tmp_path / "mods"
    existing = mods_dir / "dup_mod"
    existing.mkdir(parents=True)
    sentinel = existing / "sentinel.txt"
    sentinel.write_text("keep-me", encoding="utf-8")

    res = run_fablex(
        fablex_bin, ["new", "dup_mod", "--tier", "asset", "--dir", mods_dir], cwd=tmp_path
    )
    assert_no_rust_panic(res)
    assert res.returncode != 0, "fablex new must refuse to overwrite an existing non-empty directory"
    assert sentinel.read_text(encoding="utf-8") == "keep-me"


@pytest.mark.tier2
def test_pack_aborts_on_check_errors(
    fablex_bin: Path, tmp_path: Path, manifest_schema: dict[str, Any]
) -> None:
    # Case 1: invalid manifest.json
    bad_mf_dir = write_mod(tmp_path / "case1", "bad_mf", manifest_raw="{invalid_json")
    out_zip_1 = tmp_path / "bad_1.zip"
    res_1 = run_fablex(fablex_bin, ["pack", bad_mf_dir, "--out", out_zip_1], cwd=tmp_path)
    assert_no_rust_panic(res_1)
    assert res_1.returncode != 0
    assert not out_zip_1.exists(), "fablex pack must NOT create ZIP when manifest check fails"

    # Case 2: positional selector patch (FX-E201)
    bad_patch_dir = write_mod(
        tmp_path / "case2",
        "bad_patch",
        manifest=make_manifest("bad_patch", schema=manifest_schema),
        patches={
            "bad.patch.json": make_patch(
                "Media/Data/Items.bxml",
                [make_patch_op("set", "Items/Weapon[0]/@damage", value=10)],
            )
        },
    )
    out_zip_2 = tmp_path / "bad_2.zip"
    res_2 = run_fablex(fablex_bin, ["pack", bad_patch_dir, "--out", out_zip_2], cwd=tmp_path)
    assert_no_rust_panic(res_2)
    assert res_2.returncode != 0
    assert not out_zip_2.exists(), "fablex pack must NOT create ZIP when patch check fails"


@pytest.mark.tier2
def test_check_json_stdout_purity_on_errors(
    fablex_bin: Path, tmp_mods_dir: Path, manifest_schema: dict[str, Any]
) -> None:
    write_mod(tmp_mods_dir, "err_e101", manifest_raw="{broken")
    write_mod(
        tmp_mods_dir,
        "err_e201",
        manifest=make_manifest("err_e201", schema=manifest_schema),
        patches={
            "bad.patch.json": make_patch(
                "Media/Data/Items.bxml",
                [make_patch_op("set", "Items/Weapon[0]/@damage", value=1)],
            )
        },
    )
    write_mod(
        tmp_mods_dir,
        "err_e401",
        manifest=make_manifest("err_e401", schema=manifest_schema),
        scripts={"bad.lua": make_lua_script("syntax_error")},
    )

    res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert_no_rust_panic(res)
    assert res.returncode != 0
    assert_check_envelope(report)
    assert report["ok"] is False
    assert report["summary"]["errors"] >= 3


@pytest.mark.tier2
def test_check_human_readable_output_and_strict_mode(
    repo_root: Path,
    fablex_bin: Path,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
) -> None:
    # Human-readable error output
    err_mods = tmp_path / "err_mods"
    write_mod(err_mods, "bad_lua", manifest=make_manifest("bad_lua", schema=manifest_schema), scripts={"bad.lua": make_lua_script("syntax_error")})
    human_res = run_fablex(fablex_bin, ["check", err_mods], cwd=tmp_path)
    assert_no_rust_panic(human_res)
    assert human_res.returncode != 0
    assert "FX-E401" in f"{human_res.stdout}\n{human_res.stderr}"

    # Warning-only mods dir (FX-E210): exit 0 normally, non-zero with --strict
    sample_bxml = resolve_sample_bxml(repo_root, fablex_bin, tmp_path)
    if sample_bxml is not None:
        asset_bytes = sample_bxml.read_bytes()
        vpath = f"Media/Data/{sample_bxml.name}"
    else:
        asset_bytes = make_sqlite_slt(tmp_path / "_e210_cli.slt").read_bytes()
        vpath = "Media/Data/Items.slt"

    warn_mods = tmp_path / "warn_mods"
    write_mod(
        warn_mods,
        "mod_patch",
        manifest=make_manifest("mod_patch", schema=manifest_schema),
        patches={
            "p.patch.json": make_patch(
                vpath,
                [make_patch_op("add", "Items/Weapon[@id='sword_iron']/@base_damage", value=5)],
            )
        },
    )
    write_mod(
        warn_mods,
        "mod_asset",
        manifest=make_manifest("mod_asset", schema=manifest_schema),
        assets={vpath: asset_bytes},
    )
    lo = tmp_path / "lo_warn.json"
    lo.write_text(
        json.dumps(
            make_load_order(
                [
                    {"mod_id": "mod_patch", "enabled": True, "priority": 0},
                    {"mod_id": "mod_asset", "enabled": True, "priority": 1},
                ]
            )
        ),
        encoding="utf-8",
    )

    res_normal = run_fablex(fablex_bin, ["check", warn_mods, "--load-order", lo], cwd=tmp_path)
    assert res_normal.returncode == 0, f"Warning-only check should exit 0 without --strict:\n{res_normal.stdout}\n{res_normal.stderr}"

    res_strict = run_fablex(
        fablex_bin, ["check", warn_mods, "--load-order", lo, "--strict"], cwd=tmp_path
    )
    assert res_strict.returncode != 0, "Warning-only check must exit non-zero with --strict"


@pytest.mark.tier2
def test_pack_default_out_path_and_invalid_cli_args(
    fablex_bin: Path, tmp_path: Path
) -> None:
    mods_dir = tmp_path / "mods"
    mods_dir.mkdir()
    new_res = run_fablex(
        fablex_bin, ["new", "default_pack_mod", "--tier", "asset", "--dir", mods_dir], cwd=tmp_path
    )
    assert new_res.returncode == 0, new_res.stderr

    pack_res = run_fablex(fablex_bin, ["pack", mods_dir / "default_pack_mod"], cwd=tmp_path)
    assert_no_rust_panic(pack_res)
    assert pack_res.returncode == 0, pack_res.stderr

    zips = list(tmp_path.glob("*.zip")) + list(mods_dir.glob("*.zip"))
    assert zips, f"Expected default output .zip in {tmp_path} or {mods_dir}"
    with zipfile.ZipFile(zips[0], "r") as zf:
        assert zf.testzip() is None

    for bad_args in (["unknown-subcmd"], ["inspect"]):
        bad_res = run_fablex(fablex_bin, bad_args, cwd=tmp_path)
        assert_no_rust_panic(bad_res)
        assert bad_res.returncode != 0
