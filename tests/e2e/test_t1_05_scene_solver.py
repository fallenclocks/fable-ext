"""Tier 1 — Area 05: Load-Order Solver, VFS Registry & Transactional Rollback (``fablex-scene``)."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest

from _helpers import (
    assert_no_errors,
    extract_load_order_ids,
    make_load_order,
    make_manifest,
    make_sqlite_slt,
    run_cargo_test_crate,
    run_fablex_check_json,
    write_mod,
)


@pytest.mark.tier1
def test_mo2_load_order_priority_and_disabled_filter(
    fablex_bin: Path,
    tmp_mods_dir: Path,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
) -> None:
    for mod_id in ("alpha_mod", "beta_mod", "zebra_mod"):
        write_mod(tmp_mods_dir, mod_id, manifest=make_manifest(mod_id, schema=manifest_schema))

    lo_path = tmp_path / "fablex_load_order.json"
    lo_path.write_text(
        json.dumps(
            make_load_order(
                [
                    {"mod_id": "zebra_mod", "enabled": True, "priority": 0},
                    {"mod_id": "alpha_mod", "enabled": True, "priority": 1},
                    {"mod_id": "beta_mod", "enabled": False, "priority": 2},
                ]
            ),
            indent=2,
        ),
        encoding="utf-8",
    )

    res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir, load_order=lo_path)
    assert res.returncode == 0
    assert_no_errors(report)
    assert extract_load_order_ids(report) == ["zebra_mod", "alpha_mod"]


@pytest.mark.tier1
def test_standalone_topological_fallback_deps_and_load_after(
    fablex_bin: Path,
    tmp_mods_dir: Path,
    manifest_schema: dict[str, Any],
) -> None:
    write_mod(
        tmp_mods_dir,
        "mod_a",
        manifest=make_manifest("mod_a", version="1.2.0", schema=manifest_schema),
    )
    write_mod(
        tmp_mods_dir,
        "mod_b",
        manifest=make_manifest(
            "mod_b",
            version="1.0.0",
            schema=manifest_schema,
            dependencies={"mod_a": "^1.0"},
        ),
    )
    write_mod(
        tmp_mods_dir,
        "mod_c",
        manifest=make_manifest(
            "mod_c",
            version="1.0.0",
            schema=manifest_schema,
            load_after=["mod_b"],
        ),
    )

    res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert res.returncode == 0
    assert_no_errors(report)
    assert extract_load_order_ids(report) == ["mod_a", "mod_b", "mod_c"]


@pytest.mark.tier1
def test_standalone_lexicographical_tie_break_determinism(
    fablex_bin: Path,
    tmp_mods_dir: Path,
    manifest_schema: dict[str, Any],
) -> None:
    for mod_id in ("charlie_mod", "alpha_mod", "bravo_mod"):
        write_mod(tmp_mods_dir, mod_id, manifest=make_manifest(mod_id, schema=manifest_schema))

    res1, rep1 = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    res2, rep2 = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert res1.returncode == 0 and res2.returncode == 0
    assert_no_errors(rep1)
    assert_no_errors(rep2)

    order1 = extract_load_order_ids(rep1)
    order2 = extract_load_order_ids(rep2)
    assert order1 == ["alpha_mod", "bravo_mod", "charlie_mod"]
    assert order1 == order2


@pytest.mark.tier1
def test_optional_dependencies_absent_and_present(
    fablex_bin: Path,
    tmp_mods_dir: Path,
    manifest_schema: dict[str, Any],
) -> None:
    write_mod(
        tmp_mods_dir,
        "mod_main",
        manifest=make_manifest(
            "mod_main",
            schema=manifest_schema,
            optional_dependencies={"opt_lib": "^1.0"},
        ),
    )

    # Subcase A: optional dependency absent -> clean pass
    res_a, rep_a = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert res_a.returncode == 0
    assert_no_errors(rep_a)
    assert extract_load_order_ids(rep_a) == ["mod_main"]

    # Subcase B: optional dependency present -> opt_lib precedes mod_main
    write_mod(
        tmp_mods_dir,
        "opt_lib",
        manifest=make_manifest("opt_lib", version="1.1.0", schema=manifest_schema),
    )
    res_b, rep_b = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert res_b.returncode == 0
    assert_no_errors(rep_b)
    order_b = extract_load_order_ids(rep_b)
    assert order_b.index("opt_lib") < order_b.index("mod_main")


@pytest.mark.tier1
def test_game_build_range_compatible_and_vfs_shared_override(
    fablex_bin: Path,
    tmp_mods_dir: Path,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
) -> None:
    slt_bytes = make_sqlite_slt(tmp_path / "shared_db.slt").read_bytes()
    for mod_id in ("shared_a", "shared_b"):
        write_mod(
            tmp_mods_dir,
            mod_id,
            manifest=make_manifest(
                mod_id,
                schema=manifest_schema,
                game_build_range=">=1.0.0",
            ),
            assets={"Media/Data/db.slt": slt_bytes},
        )

    res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir, game_build="1.2.0")
    assert res.returncode == 0
    assert_no_errors(report)


@pytest.mark.tier1
def test_fablex_scene_multiplexer_and_rollback_tests_pass(repo_root: Path) -> None:
    _res, passed = run_cargo_test_crate(repo_root, "fablex-scene")
    assert passed >= 5, (
        f"Expected >= 5 passing tests in fablex-scene (solver, patch engine, ArcSwap multiplexer, "
        f"VFS registry, transactional rollback), got {passed}"
    )
