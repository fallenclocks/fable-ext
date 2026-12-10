"""Tier 1 — Area 06: Keyed-Path Patch Engine, Composable Algebra & Provenance Tracer."""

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
    extract_first_numeric_attr_target,
    extract_load_order_ids,
    make_load_order,
    make_manifest,
    make_patch,
    make_patch_op,
    resolve_sample_bxml,
    run_cargo_test_crate,
    run_fablex,
    run_fablex_check_json,
    strip_rust_comments,
    write_mod,
)


@pytest.mark.tier1
def test_composable_add_and_multiply_merge_cleanly(
    fablex_bin: Path,
    tmp_mods_dir: Path,
    manifest_schema: dict[str, Any],
) -> None:
    write_mod(
        tmp_mods_dir,
        "mod_a",
        manifest=make_manifest("mod_a", schema=manifest_schema),
        patches={
            "damage_mult.patch.json": make_patch(
                "Media/Data/Items.bxml",
                [make_patch_op("multiply", "Items/Weapon[@id='sword_iron']/@base_damage", value=1.2)],
            )
        },
    )
    write_mod(
        tmp_mods_dir,
        "mod_b",
        manifest=make_manifest("mod_b", schema=manifest_schema),
        patches={
            "damage_add.patch.json": make_patch(
                "Media/Data/Items.bxml",
                [make_patch_op("add", "Items/Weapon[@id='sword_iron']/@base_damage", value=10)],
            )
        },
    )

    res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert res.returncode == 0
    assert_no_errors(report)


@pytest.mark.tier1
def test_distinct_id_append_operations_compose_cleanly(
    fablex_bin: Path,
    tmp_mods_dir: Path,
    manifest_schema: dict[str, Any],
) -> None:
    write_mod(
        tmp_mods_dir,
        "mod_a",
        manifest=make_manifest("mod_a", schema=manifest_schema),
        patches={
            "add_sword_a.patch.json": make_patch(
                "Media/Data/Items.bxml",
                [make_patch_op("append", "Items/Weapons", value={"tag": "Weapon", "attrs": {"id": "sword_a"}})],
            )
        },
    )
    write_mod(
        tmp_mods_dir,
        "mod_b",
        manifest=make_manifest("mod_b", schema=manifest_schema),
        patches={
            "add_sword_b.patch.json": make_patch(
                "Media/Data/Items.bxml",
                [make_patch_op("append", "Items/Weapons", value={"tag": "Weapon", "attrs": {"id": "sword_b"}})],
            )
        },
    )

    res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert res.returncode == 0
    assert_no_errors(report)


@pytest.mark.tier1
def test_set_plus_set_lww_emits_fx_e205_info(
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
            "set_a.patch.json": make_patch(
                "Media/Data/Items.bxml",
                [make_patch_op("set", "Items/Weapon[@id='sword_iron']/@base_damage", value=40)],
            )
        },
    )
    write_mod(
        tmp_mods_dir,
        "mod_b",
        manifest=make_manifest("mod_b", schema=manifest_schema),
        patches={
            "set_b.patch.json": make_patch(
                "Media/Data/Items.bxml",
                [make_patch_op("set", "Items/Weapon[@id='sword_iron']/@base_damage", value=55)],
            )
        },
    )
    lo_path = tmp_path / "fablex_load_order.json"
    lo_path.write_text(
        json.dumps(
            make_load_order(
                [
                    {"mod_id": "mod_a", "enabled": True, "priority": 0},
                    {"mod_id": "mod_b", "enabled": True, "priority": 1},
                ]
            ),
            indent=2,
        ),
        encoding="utf-8",
    )

    res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir, load_order=lo_path)
    assert res.returncode == 0
    assert_no_errors(report)
    assert_has_diagnostic(
        report, "FX-E205", severity="info", mods_include=["mod_a", "mod_b"]
    )


@pytest.mark.tier1
def test_when_guards_mod_loaded_and_build_gte(
    fablex_bin: Path,
    tmp_mods_dir: Path,
    manifest_schema: dict[str, Any],
) -> None:
    write_mod(
        tmp_mods_dir,
        "mod_a",
        manifest=make_manifest("mod_a", schema=manifest_schema),
        patches={
            "a.patch.json": make_patch(
                "Media/Data/Items.bxml",
                [make_patch_op("multiply", "Items/Weapon[@id='sword_iron']/@base_damage", value=1.1)],
            )
        },
    )
    write_mod(
        tmp_mods_dir,
        "mod_b",
        manifest=make_manifest("mod_b", schema=manifest_schema),
        patches={
            "b.patch.json": make_patch(
                "Media/Data/Items.bxml",
                [
                    make_patch_op(
                        "set",
                        "Items/Weapon[@id='sword_iron']/@base_damage",
                        value=999,
                        exclusive=True,
                        when={"mod_loaded": "absent_mod"},
                    ),
                    make_patch_op(
                        "add",
                        "Items/Weapon[@id='sword_iron']/@base_damage",
                        value=5,
                        when={"build_gte": "1.0.0"},
                    ),
                ],
            )
        },
    )

    res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir, game_build="1.2.0")
    assert res.returncode == 0
    assert_no_errors(report)


@pytest.mark.tier1
def test_all_eleven_patch_ops_accepted_by_check(
    fablex_bin: Path,
    tmp_mods_dir: Path,
    manifest_schema: dict[str, Any],
) -> None:
    ops = [
        make_patch_op("set", "Items/Weapon[@id='w1']/@damage", value=10),
        make_patch_op("add", "Items/Weapon[@id='w2']/@damage", value=5),
        make_patch_op("multiply", "Items/Weapon[@id='w3']/@damage", value=1.5),
        make_patch_op("clamp", "Items/Weapon[@id='w4']/@damage", include_value=False, min=1, max=100),
        make_patch_op("append", "Items/Weapons", value={"tag": "Weapon", "attrs": {"id": "w_app"}}),
        make_patch_op("prepend", "Items/Weapons", value={"tag": "Weapon", "attrs": {"id": "w_pre"}}),
        make_patch_op("insert_before", "Items/Weapon[@id='w5']", value={"tag": "Weapon", "attrs": {"id": "w_bef"}}),
        make_patch_op("insert_after", "Items/Weapon[@id='w6']", value={"tag": "Weapon", "attrs": {"id": "w_aft"}}),
        make_patch_op("upsert", "Items/Weapon[@id='w7']", value={"tag": "Weapon", "attrs": {"id": "w7"}}),
        make_patch_op("merge_attrs", "Items/Weapon[@id='w8']", value={"rarity": "epic"}),
        make_patch_op("remove", "Items/Weapon[@id='w9']", include_value=False),
    ]
    write_mod(
        tmp_mods_dir,
        "all_ops_mod",
        manifest=make_manifest("all_ops_mod", schema=manifest_schema),
        patches={"all_ops.patch.json": make_patch("Media/Data/Items.bxml", ops)},
    )

    res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert res.returncode == 0
    assert_no_errors(report)


@pytest.mark.tier1
def test_inspect_bxml_trace_provenance_chain(
    repo_root: Path,
    fablex_bin: Path,
    tmp_mods_dir: Path,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
) -> None:
    sample_bxml = resolve_sample_bxml(repo_root, fablex_bin, tmp_path)

    if sample_bxml is not None:
        # Stage a copy under Media/Data/<name> so relative-path, suffix, and basename matchers all align
        target_vpath = f"Media/Data/{sample_bxml.name}"
        staged_bxml = tmp_path / "Media" / "Data" / sample_bxml.name
        staged_bxml.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(sample_bxml, staged_bxml)

        # Inspect the base .bxml dynamically to discover a real keyed numeric attribute target
        inspect_base = run_fablex(fablex_bin, ["inspect", target_vpath, "--json"], cwd=tmp_path)
        assert_no_rust_panic(inspect_base)
        assert inspect_base.returncode == 0, f"fablex inspect on sample .bxml failed:\n{inspect_base.stderr}"
        base_json = inspect_base.parse_json()
        discovered = extract_first_numeric_attr_target(base_json)
        target_selector = (
            discovered[0] if discovered is not None else "Items/Weapon[@id='sword_iron']/@base_damage"
        )

        write_mod(
            tmp_mods_dir,
            "mod_a",
            manifest=make_manifest("mod_a", schema=manifest_schema),
            patches={
                "mult.patch.json": make_patch(
                    target_vpath, [make_patch_op("multiply", target_selector, value=1.2)]
                )
            },
        )
        write_mod(
            tmp_mods_dir,
            "mod_b",
            manifest=make_manifest("mod_b", schema=manifest_schema, load_after=["mod_a"]),
            patches={
                "add.patch.json": make_patch(
                    target_vpath, [make_patch_op("add", target_selector, value=10)]
                )
            },
        )

        trace_human = run_fablex(
            fablex_bin,
            ["inspect", target_vpath, "--trace", "--patches", tmp_mods_dir],
            cwd=tmp_path,
        )
        assert_no_rust_panic(trace_human)
        assert trace_human.returncode == 0, f"inspect --trace failed:\n{trace_human.stderr}"
        pos_a = trace_human.stdout.find("mod_a")
        pos_b = trace_human.stdout.find("mod_b")
        assert pos_a != -1 and pos_b != -1, (
            f"Expected mod_a and mod_b in provenance trace:\n{trace_human.stdout}"
        )
        assert pos_a < pos_b, f"Expected mod_a before mod_b in provenance trace:\n{trace_human.stdout}"

        trace_json_res = run_fablex(
            fablex_bin,
            ["inspect", target_vpath, "--trace", "--patches", tmp_mods_dir, "--json"],
            cwd=tmp_path,
        )
        assert_no_rust_panic(trace_json_res)
        assert trace_json_res.returncode == 0, f"inspect --trace --json failed:\n{trace_json_res.stderr}"
        dumped = json.dumps(trace_json_res.parse_json())
        assert "mod_a" in dumped and "mod_b" in dumped
    else:
        # Genuine non-vacuous fallback when repo does not commit a binary .bxml sample on disk
        help_res = run_fablex(fablex_bin, ["inspect", "--help"], cwd=tmp_path)
        assert_no_rust_panic(help_res)
        assert help_res.returncode == 0, f"fablex inspect --help failed:\n{help_res.stderr}"
        help_text = f"{help_res.stdout}\n{help_res.stderr}"
        assert "--trace" in help_text and "--patches" in help_text, (
            f"Expected --trace and --patches in `fablex inspect --help`:\n{help_text}"
        )

        target_vpath = "Media/Data/Items.bxml"
        target_selector = "Items/Weapon[@id='sword_iron']/@base_damage"
        write_mod(
            tmp_mods_dir,
            "mod_a",
            manifest=make_manifest("mod_a", schema=manifest_schema),
            patches={
                "mult.patch.json": make_patch(
                    target_vpath, [make_patch_op("multiply", target_selector, value=1.2)]
                )
            },
        )
        write_mod(
            tmp_mods_dir,
            "mod_b",
            manifest=make_manifest("mod_b", schema=manifest_schema, load_after=["mod_a"]),
            patches={
                "add.patch.json": make_patch(
                    target_vpath, [make_patch_op("add", target_selector, value=10)]
                )
            },
        )
        chk_res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
        assert chk_res.returncode == 0
        assert_no_errors(report)
        assert extract_load_order_ids(report) == ["mod_a", "mod_b"]

        _scene_res, scene_passed = run_cargo_test_crate(repo_root, "fablex-scene")
        assert scene_passed >= 5
        _cli_res, cli_passed = run_cargo_test_crate(repo_root, "fablex-cli")
        assert cli_passed >= 1

        scene_src = "\n".join(
            strip_rust_comments(p.read_text(encoding="utf-8", errors="replace"))
            for p in sorted((repo_root / "crates" / "fablex-scene").rglob("*.rs"))
            if p.is_file()
        ).lower()
        assert "provenance" in scene_src, (
            "fablex-scene must implement provenance tracking for patch chains"
        )
