"""Tier 2 — Area 05: Solver & VFS Error Codes (``FX-E101``–``FX-E112``, ``FX-E209``) & Boundaries."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest

from _helpers import (
    assert_has_diagnostic,
    assert_no_errors,
    assert_no_rust_panic,
    extract_load_order_ids,
    make_manifest,
    make_sqlite_slt,
    make_unsupported_abi_version,
    run_fablex,
    run_fablex_check_json,
    write_mod,
)


@pytest.mark.tier2
def test_fx_e101_invalid_manifest_and_bad_mod_id(
    fablex_bin: Path, tmp_path: Path, manifest_schema: dict[str, Any]
) -> None:
    # Subcase A: malformed JSON manifest
    mods_a = tmp_path / "mods_malformed"
    write_mod(mods_a, "broken_json_mod", manifest_raw="{not-valid-json")
    res_a, rep_a = run_fablex_check_json(fablex_bin, mods_a)
    assert res_a.returncode != 0
    assert rep_a["ok"] is False
    assert_has_diagnostic(rep_a, "FX-E101", severity="error")

    # Subcase B: invalid mod_id / missing required fields
    mods_b = tmp_path / "mods_bad_id"
    bad_mf = make_manifest("../escape", schema=manifest_schema)
    bad_mf.pop("version", None)
    write_mod(mods_b, "bad_id_dir", manifest=bad_mf)
    res_b, rep_b = run_fablex_check_json(fablex_bin, mods_b)
    assert res_b.returncode != 0
    assert rep_b["ok"] is False
    assert_has_diagnostic(rep_b, "FX-E101", severity="error")


@pytest.mark.tier2
def test_fx_e102_missing_and_incompatible_dependency(
    fablex_bin: Path, tmp_path: Path, manifest_schema: dict[str, Any]
) -> None:
    # Subcase A: missing dependency
    mods_a = tmp_path / "mods_missing_dep"
    write_mod(
        mods_a,
        "mod_a",
        manifest=make_manifest(
            "mod_a", schema=manifest_schema, dependencies={"nonexistent_lib": "^1.0"}
        ),
    )
    res_a, rep_a = run_fablex_check_json(fablex_bin, mods_a)
    assert res_a.returncode != 0
    assert_has_diagnostic(rep_a, "FX-E102", severity="error", mods_include=["mod_a"])

    # Subcase B: incompatible semver range
    mods_b = tmp_path / "mods_semver_mismatch"
    write_mod(
        mods_b,
        "lib_core",
        manifest=make_manifest("lib_core", version="1.0.0", schema=manifest_schema),
    )
    write_mod(
        mods_b,
        "mod_a",
        manifest=make_manifest(
            "mod_a", schema=manifest_schema, dependencies={"lib_core": "^2.0"}
        ),
    )
    res_b, rep_b = run_fablex_check_json(fablex_bin, mods_b)
    assert res_b.returncode != 0
    assert_has_diagnostic(rep_b, "FX-E102", severity="error", mods_include=["mod_a"])


@pytest.mark.tier2
def test_fx_e103_game_build_range_mismatch(
    fablex_bin: Path, tmp_mods_dir: Path, manifest_schema: dict[str, Any]
) -> None:
    write_mod(
        tmp_mods_dir,
        "future_game_mod",
        manifest=make_manifest(
            "future_game_mod", schema=manifest_schema, game_build_range=">=2.0.0"
        ),
    )
    res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir, game_build="1.5.0")
    assert res.returncode != 0
    assert_has_diagnostic(report, "FX-E103", mods_include=["future_game_mod"])


@pytest.mark.tier2
def test_fx_e104_dependency_cycle_2node_and_3node(
    fablex_bin: Path, tmp_path: Path, manifest_schema: dict[str, Any]
) -> None:
    # 2-node cycle
    mods_2 = tmp_path / "cycle_2"
    write_mod(
        mods_2,
        "mod_a",
        manifest=make_manifest("mod_a", schema=manifest_schema, dependencies={"mod_b": "^1.0"}),
    )
    write_mod(
        mods_2,
        "mod_b",
        manifest=make_manifest("mod_b", schema=manifest_schema, dependencies={"mod_a": "^1.0"}),
    )
    res_2, rep_2 = run_fablex_check_json(fablex_bin, mods_2)
    assert res_2.returncode != 0
    assert rep_2["ok"] is False
    assert_has_diagnostic(
        rep_2, "FX-E104", severity="error", mods_include=["mod_a", "mod_b"]
    )

    # 3-node cycle
    mods_3 = tmp_path / "cycle_3"
    write_mod(
        mods_3,
        "mod_a",
        manifest=make_manifest("mod_a", schema=manifest_schema, dependencies={"mod_b": "^1.0"}),
    )
    write_mod(
        mods_3,
        "mod_b",
        manifest=make_manifest("mod_b", schema=manifest_schema, dependencies={"mod_c": "^1.0"}),
    )
    write_mod(
        mods_3,
        "mod_c",
        manifest=make_manifest("mod_c", schema=manifest_schema, dependencies={"mod_a": "^1.0"}),
    )
    res_3, rep_3 = run_fablex_check_json(fablex_bin, mods_3)
    assert res_3.returncode != 0
    assert rep_3["ok"] is False
    assert_has_diagnostic(
        rep_3, "FX-E104", severity="error", mods_include=["mod_a", "mod_b", "mod_c"]
    )


@pytest.mark.tier2
def test_fx_e108_unsupported_abi_version(
    fablex_bin: Path, tmp_mods_dir: Path, manifest_schema: dict[str, Any]
) -> None:
    write_mod(
        tmp_mods_dir,
        "future_abi_mod",
        manifest=make_manifest(
            "future_abi_mod",
            abi_version=make_unsupported_abi_version(manifest_schema, major=99),
            tiers={"plugins": ["plugins/future_abi_mod.dll"]},
            schema=manifest_schema,
        ),
    )
    res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert res.returncode != 0
    assert_has_diagnostic(report, "FX-E108", severity="error", mods_include=["future_abi_mod"])


@pytest.mark.tier2
def test_fx_e112_invalid_load_order_file(
    fablex_bin: Path,
    tmp_mods_dir: Path,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
) -> None:
    write_mod(tmp_mods_dir, "ok_mod", manifest=make_manifest("ok_mod", schema=manifest_schema))

    # Malformed JSON load order
    bad_json_lo = tmp_path / "malformed_lo.json"
    bad_json_lo.write_text("{broken_json", encoding="utf-8")
    res_1, rep_1 = run_fablex_check_json(fablex_bin, tmp_mods_dir, load_order=bad_json_lo)
    assert res_1.returncode != 0
    assert_has_diagnostic(rep_1, "FX-E112", severity="error")

    # Schema-invalid load order (bad generator + missing generated_at)
    bad_schema_lo = tmp_path / "invalid_schema_lo.json"
    bad_schema_lo.write_text(
        json.dumps({"schema_version": 1, "generated_by": "unknown", "mods": []}),
        encoding="utf-8",
    )
    res_2, rep_2 = run_fablex_check_json(fablex_bin, tmp_mods_dir, load_order=bad_schema_lo)
    assert res_2.returncode != 0
    assert_has_diagnostic(rep_2, "FX-E112", severity="error")


@pytest.mark.tier2
def test_fx_e209_exclusive_vfs_path_collision(
    fablex_bin: Path,
    tmp_mods_dir: Path,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
) -> None:
    # Use a 100%-valid SQLite .slt so FX-E203 never masks FX-E209 (BR-13)
    slt_bytes = make_sqlite_slt(tmp_path / "exclusive_db.slt").read_bytes()
    write_mod(
        tmp_mods_dir,
        "mod_a",
        manifest=make_manifest(
            "mod_a", schema=manifest_schema, exclusive_paths=["Media/Data/db.slt"]
        ),
        assets={"Media/Data/db.slt": slt_bytes},
    )
    write_mod(
        tmp_mods_dir,
        "mod_b",
        manifest=make_manifest("mod_b", schema=manifest_schema),
        assets={"Media/Data/db.slt": slt_bytes},
    )

    res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert res.returncode != 0
    assert_has_diagnostic(
        report, "FX-E209", severity="error", mods_include=["mod_a", "mod_b"]
    )


@pytest.mark.tier2
def test_empty_mods_dir_and_nonexistent_dir_boundaries(
    fablex_bin: Path, tmp_path: Path
) -> None:
    empty_dir = tmp_path / "empty_mods"
    empty_dir.mkdir()
    res_empty, rep_empty = run_fablex_check_json(fablex_bin, empty_dir)
    assert res_empty.returncode == 0
    assert_no_errors(rep_empty)
    assert extract_load_order_ids(rep_empty) == []

    missing_res = run_fablex(fablex_bin, ["check", tmp_path / "does_not_exist", "--json"])
    assert_no_rust_panic(missing_res)
    assert missing_res.returncode != 0
