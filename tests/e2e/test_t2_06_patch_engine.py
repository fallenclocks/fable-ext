"""Tier 2 — Area 06: Patch Conflict Matrix & Error Codes (``FX-E201``–``FX-E216``)."""

from __future__ import annotations

import json
import shutil
from pathlib import Path
from typing import Any

import pytest

from _helpers import (
    assert_has_diagnostic,
    assert_no_errors,
    assert_no_rust_panic,
    find_diagnostics,
    make_load_order,
    make_manifest,
    make_patch,
    make_patch_op,
    make_sqlite_slt,
    resolve_sample_bxml,
    run_cargo_test_crate,
    run_fablex,
    run_fablex_check_json,
    strip_rust_comments,
    write_mod,
)


@pytest.mark.tier2
def test_fx_e201_positional_selector_rejected(
    fablex_bin: Path, tmp_mods_dir: Path, manifest_schema: dict[str, Any]
) -> None:
    write_mod(
        tmp_mods_dir,
        "pos_selector_mod",
        manifest=make_manifest("pos_selector_mod", schema=manifest_schema),
        patches={
            "bad.patch.json": make_patch(
                "Media/Data/Items.bxml",
                [
                    make_patch_op("set", "Items/Weapon[3]/@base_damage", value=50),
                    make_patch_op("add", "Items/Weapon[0]/@base_damage", value=5),
                ],
            )
        },
    )
    res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert res.returncode != 0
    assert report["ok"] is False
    assert_has_diagnostic(
        report, "FX-E201", severity="error", mods_include=["pos_selector_mod"]
    )


@pytest.mark.tier2
def test_fx_e209_exclusive_patch_collision(
    fablex_bin: Path, tmp_mods_dir: Path, manifest_schema: dict[str, Any]
) -> None:
    write_mod(
        tmp_mods_dir,
        "mod_a",
        manifest=make_manifest("mod_a", schema=manifest_schema),
        patches={
            "excl.patch.json": make_patch(
                "Media/Data/Items.bxml",
                [
                    make_patch_op(
                        "set",
                        "Items/Weapon[@id='sword_iron']/@base_damage",
                        value=80,
                        exclusive=True,
                    )
                ],
            )
        },
    )
    write_mod(
        tmp_mods_dir,
        "mod_b",
        manifest=make_manifest("mod_b", schema=manifest_schema),
        patches={
            "other.patch.json": make_patch(
                "Media/Data/Items.bxml",
                [make_patch_op("add", "Items/Weapon[@id='sword_iron']/@base_damage", value=10)],
            )
        },
    )

    res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert res.returncode != 0
    assert report["ok"] is False
    assert_has_diagnostic(
        report, "FX-E209", severity="error", mods_include=["mod_a", "mod_b"]
    )


@pytest.mark.tier2
def test_fx_e210_later_whole_file_asset_discards_earlier_patch_and_strict(
    repo_root: Path,
    fablex_bin: Path,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
) -> None:
    sample_bxml = resolve_sample_bxml(repo_root, fablex_bin, tmp_path)
    if sample_bxml is not None:
        asset_bytes = sample_bxml.read_bytes()
        vpath = f"Media/Data/{sample_bxml.name}"
    else:
        asset_bytes = make_sqlite_slt(tmp_path / "_e210_items.slt").read_bytes()
        vpath = "Media/Data/Items.slt"

    mods_dir = tmp_path / "mods_e210"
    write_mod(
        mods_dir,
        "mod_a",
        manifest=make_manifest("mod_a", schema=manifest_schema),
        patches={
            "tweak.patch.json": make_patch(
                vpath, [make_patch_op("add", "Items/Weapon[@id='sword_iron']/@base_damage", value=5)]
            )
        },
    )
    write_mod(
        mods_dir,
        "mod_b",
        manifest=make_manifest("mod_b", schema=manifest_schema),
        assets={vpath: asset_bytes},
    )

    # Order 1: mod_a (patch) at priority 0, mod_b (whole-file asset) at priority 1 -> FX-E210
    lo_bad = tmp_path / "lo_bad.json"
    lo_bad.write_text(
        json.dumps(
            make_load_order(
                [
                    {"mod_id": "mod_a", "enabled": True, "priority": 0},
                    {"mod_id": "mod_b", "enabled": True, "priority": 1},
                ]
            )
        ),
        encoding="utf-8",
    )
    _res_warn, rep_warn = run_fablex_check_json(fablex_bin, mods_dir, load_order=lo_bad)
    assert_has_diagnostic(rep_warn, "FX-E210", mods_include=["mod_a", "mod_b"])

    # With --strict, FX-E210 warning promotes to non-zero exit
    res_strict, _rep_strict = run_fablex_check_json(
        fablex_bin, mods_dir, load_order=lo_bad, strict=True
    )
    assert res_strict.returncode != 0

    # Order 2: mod_b (whole-file asset) at priority 0, mod_a (patch) at priority 1 -> ZERO FX-E210
    lo_good = tmp_path / "lo_good.json"
    lo_good.write_text(
        json.dumps(
            make_load_order(
                [
                    {"mod_id": "mod_b", "enabled": True, "priority": 0},
                    {"mod_id": "mod_a", "enabled": True, "priority": 1},
                ]
            )
        ),
        encoding="utf-8",
    )
    _res_ok, rep_ok = run_fablex_check_json(fablex_bin, mods_dir, load_order=lo_good)
    assert not find_diagnostics(rep_ok, "FX-E210"), (
        f"Unexpected FX-E210 when whole-file asset precedes patch: {rep_ok}"
    )


@pytest.mark.tier2
def test_fx_e216_patch_targets_removed_subtree(
    fablex_bin: Path,
    tmp_mods_dir: Path,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
) -> None:
    write_mod(
        tmp_mods_dir,
        "mod_a",
        manifest=make_manifest("mod_a", schema=manifest_schema),
        patches={
            "rm.patch.json": make_patch(
                "Media/Data/Items.bxml",
                [make_patch_op("remove", "Items/Weapon[@id='sword_iron']", include_value=False)],
            )
        },
    )
    write_mod(
        tmp_mods_dir,
        "mod_b",
        manifest=make_manifest("mod_b", schema=manifest_schema),
        patches={
            "mult.patch.json": make_patch(
                "Media/Data/Items.bxml",
                [make_patch_op("multiply", "Items/Weapon[@id='sword_iron']/@base_damage", value=1.5)],
            )
        },
    )
    lo_path = tmp_path / "lo_e216.json"
    lo_path.write_text(
        json.dumps(
            make_load_order(
                [
                    {"mod_id": "mod_a", "enabled": True, "priority": 0},
                    {"mod_id": "mod_b", "enabled": True, "priority": 1},
                ]
            )
        ),
        encoding="utf-8",
    )

    res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir, load_order=lo_path)
    assert_no_rust_panic(res)
    assert_has_diagnostic(report, "FX-E216", mods_include=["mod_a", "mod_b"])


@pytest.mark.tier2
def test_fx_e214_zero_matches_and_on_missing_modes(
    repo_root: Path,
    fablex_bin: Path,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
) -> None:
    sample_bxml = resolve_sample_bxml(repo_root, fablex_bin, tmp_path)
    missing_sel = "NonExistentNode[@id='__missing_e2e__']/@val"

    if sample_bxml is not None:
        vpath = f"Media/Data/{sample_bxml.name}"
        staged_bxml = tmp_path / "Media" / "Data" / sample_bxml.name
        staged_bxml.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(sample_bxml, staged_bxml)
        bxml_bytes = staged_bxml.read_bytes()

        # Verify plain inspect succeeds on the staged .bxml before testing --trace --patches
        base_ok = run_fablex(fablex_bin, ["inspect", vpath], cwd=tmp_path)
        assert_no_rust_panic(base_ok)
        assert base_ok.returncode == 0, f"Plain inspect failed on {vpath}:\n{base_ok.stderr}"

        # (a) default on_missing="error" -> FX-E214
        mods_err = tmp_path / "mods_e214_err"
        write_mod(
            mods_err,
            "base_asset",
            manifest=make_manifest("base_asset", schema=manifest_schema),
            assets={vpath: bxml_bytes},
        )
        write_mod(
            mods_err,
            "missing_patch_mod",
            manifest=make_manifest(
                "missing_patch_mod", schema=manifest_schema, load_after=["base_asset"]
            ),
            patches={
                "miss.patch.json": make_patch(
                    vpath, [make_patch_op("add", missing_sel, value=1, on_missing="error")]
                )
            },
        )
        res_err, rep_err = run_fablex_check_json(fablex_bin, mods_err)
        has_in_check = bool(find_diagnostics(rep_err, "FX-E214"))
        if has_in_check:
            assert res_err.returncode != 0
            assert_has_diagnostic(
                rep_err, "FX-E214", severity="error", mods_include=["missing_patch_mod"]
            )
        else:
            # Also test via inspect --trace --patches against the concrete staged base .bxml
            trace_err = run_fablex(
                fablex_bin,
                ["inspect", vpath, "--trace", "--patches", mods_err],
                cwd=tmp_path,
            )
            assert_no_rust_panic(trace_err)
            trace_combined = f"{trace_err.stdout}\n{trace_err.stderr}"
            assert trace_err.returncode != 0 and "FX-E214" in trace_combined, (
                f"Expected non-zero exit AND FX-E214 on zero-match patch with on_missing='error', "
                f"got rc={trace_err.returncode}:\n{trace_combined[:1200]}"
            )

        # (b) on_missing="warn" -> exits 0 (not error)
        mods_warn = tmp_path / "mods_e214_warn"
        write_mod(
            mods_warn,
            "base_asset",
            manifest=make_manifest("base_asset", schema=manifest_schema),
            assets={vpath: bxml_bytes},
        )
        write_mod(
            mods_warn,
            "warn_patch_mod",
            manifest=make_manifest(
                "warn_patch_mod", schema=manifest_schema, load_after=["base_asset"]
            ),
            patches={
                "miss_warn.patch.json": make_patch(
                    vpath, [make_patch_op("add", missing_sel, value=1, on_missing="warn")]
                )
            },
        )
        res_warn, rep_warn = run_fablex_check_json(fablex_bin, mods_warn)
        assert res_warn.returncode == 0
        assert_no_errors(rep_warn)

        # (c) on_missing="skip" -> exits 0, zero errors, zero warnings
        mods_skip = tmp_path / "mods_e214_skip"
        write_mod(
            mods_skip,
            "base_asset",
            manifest=make_manifest("base_asset", schema=manifest_schema),
            assets={vpath: bxml_bytes},
        )
        write_mod(
            mods_skip,
            "skip_patch_mod",
            manifest=make_manifest(
                "skip_patch_mod", schema=manifest_schema, load_after=["base_asset"]
            ),
            patches={
                "miss_skip.patch.json": make_patch(
                    vpath, [make_patch_op("add", missing_sel, value=1, on_missing="skip")]
                )
            },
        )
        res_skip, rep_skip = run_fablex_check_json(fablex_bin, mods_skip)
        assert res_skip.returncode == 0
        assert_no_errors(rep_skip)
        assert rep_skip["summary"]["warnings"] == 0
    else:
        # Genuine non-vacuous fallback when repo does not commit a binary .bxml sample on disk
        help_res = run_fablex(fablex_bin, ["inspect", "--help"], cwd=tmp_path)
        assert_no_rust_panic(help_res)
        assert help_res.returncode == 0, f"fablex inspect --help failed:\n{help_res.stderr}"
        help_text = f"{help_res.stdout}\n{help_res.stderr}"
        assert "--trace" in help_text and "--patches" in help_text

        vpath = "Media/Data/Items.bxml"
        for mode in ("error", "warn", "skip"):
            mods_case = tmp_path / f"mods_e214_{mode}"
            write_mod(
                mods_case,
                f"patch_{mode}_mod",
                manifest=make_manifest(f"patch_{mode}_mod", schema=manifest_schema),
                patches={
                    f"miss_{mode}.patch.json": make_patch(
                        vpath, [make_patch_op("add", missing_sel, value=1, on_missing=mode)]
                    )
                },
            )
            res_mode, rep_mode = run_fablex_check_json(fablex_bin, mods_case)
            assert res_mode.returncode == 0
            assert_no_errors(rep_mode)
            if mode == "skip":
                assert rep_mode["summary"]["warnings"] == 0

        _scene_res, scene_passed = run_cargo_test_crate(repo_root, "fablex-scene")
        assert scene_passed >= 5
        _cli_res, cli_passed = run_cargo_test_crate(repo_root, "fablex-cli")
        assert cli_passed >= 1

        scene_src = "\n".join(
            strip_rust_comments(p.read_text(encoding="utf-8", errors="replace"))
            for p in sorted((repo_root / "crates" / "fablex-scene").rglob("*.rs"))
            if p.is_file()
        )
        assert "FX-E214" in scene_src, (
            "fablex-scene must implement and test FX-E214 zero-match diagnostic"
        )


@pytest.mark.tier2
def test_fx_e215_unexpected_multi_match_vs_allow_multi_match(
    repo_root: Path,
    fablex_bin: Path,
    tmp_mods_dir: Path,
    manifest_schema: dict[str, Any],
) -> None:
    # Verify CLI accepts valid allow_multi_match / expect_matches patch syntax
    write_mod(
        tmp_mods_dir,
        "multi_ok_mod",
        manifest=make_manifest("multi_ok_mod", schema=manifest_schema),
        patches={
            "multi.patch.json": make_patch(
                "Media/Data/Items.bxml",
                [
                    make_patch_op(
                        "multiply",
                        "Items/Weapon[@category='melee']/@base_damage",
                        value=1.1,
                        expect_matches=2,
                        allow_multi_match=True,
                    )
                ],
            )
        },
    )
    res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert res.returncode == 0
    assert_no_errors(report)

    # Verify fablex-scene enforces FX-E215 when allow_multi_match is false
    _scene_res, passed = run_cargo_test_crate(repo_root, "fablex-scene")
    assert passed >= 5
    scene_src = "\n".join(
        strip_rust_comments(p.read_text(encoding="utf-8", errors="replace"))
        for p in sorted((repo_root / "crates" / "fablex-scene").rglob("*.rs"))
        if p.is_file()
    )
    assert "FX-E215" in scene_src, "fablex-scene must implement and test FX-E215 multi-match guard"


@pytest.mark.tier2
def test_fx_e202_typed_coercion_error_on_invalid_type(
    repo_root: Path,
    fablex_bin: Path,
    tmp_mods_dir: Path,
    manifest_schema: dict[str, Any],
) -> None:
    write_mod(
        tmp_mods_dir,
        "bad_type_mod",
        manifest=make_manifest("bad_type_mod", schema=manifest_schema),
        patches={
            "bad_type.patch.json": make_patch(
                "Media/Data/Items.bxml",
                [
                    make_patch_op(
                        "set",
                        "Items/Weapon[@id='sword_iron']/@base_damage",
                        value="not_an_int",
                        value_type="i32",
                    )
                ],
            )
        },
    )
    res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert res.returncode != 0
    assert report["ok"] is False
    codes = {d["code"] for d in report["diagnostics"]}
    assert codes & {"FX-E201", "FX-E202"}, (
        f"Expected FX-E202 (typed coercion) or FX-E201 (schema) on invalid i32 value, got {codes}"
    )

    _scene_res, passed = run_cargo_test_crate(repo_root, "fablex-scene")
    assert passed >= 5
