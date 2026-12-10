"""Tier 3 — Pairwise Interactions (Group 1): CLI × Schemas × Formats × Solver × Patch Engine × VFS."""

from __future__ import annotations

import json
import shutil
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path
from typing import Any

import pytest

from _helpers import (
    assert_has_diagnostic,
    assert_no_errors,
    assert_no_rust_panic,
    assert_valid,
    extract_first_numeric_attr_target,
    extract_load_order_ids,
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
    write_mod,
)


@pytest.mark.tier3
def test_t3_new_asset_scaffold_conforms_to_schemas_and_passes_check(
    fablex_bin: Path,
    tmp_mods_dir: Path,
    manifest_schema: dict[str, Any],
    patch_schema: dict[str, Any],
) -> None:
    res = run_fablex(
        fablex_bin, ["new", "t3_asset_mod", "--tier", "asset", "--dir", tmp_mods_dir]
    )
    assert res.returncode == 0, res.stderr

    mod_dir = tmp_mods_dir / "t3_asset_mod"
    mf = json.loads((mod_dir / "manifest.json").read_text(encoding="utf-8"))
    assert_valid(mf, manifest_schema, "t3-asset-manifest")

    for patch_file in sorted(mod_dir.rglob("*.patch.json")):
        patch_doc = json.loads(patch_file.read_text(encoding="utf-8"))
        assert_valid(patch_doc, patch_schema, f"t3-asset-patch:{patch_file.name}")

    chk_res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert chk_res.returncode == 0
    assert_no_errors(report)
    assert "t3_asset_mod" in extract_load_order_ids(report)


@pytest.mark.tier3
def test_t3_new_script_scaffold_conforms_to_schema_and_lua_check(
    fablex_bin: Path,
    tmp_mods_dir: Path,
    manifest_schema: dict[str, Any],
) -> None:
    res = run_fablex(
        fablex_bin, ["new", "t3_script_mod", "--tier", "script", "--dir", tmp_mods_dir]
    )
    assert res.returncode == 0, res.stderr

    mod_dir = tmp_mods_dir / "t3_script_mod"
    mf = json.loads((mod_dir / "manifest.json").read_text(encoding="utf-8"))
    assert_valid(mf, manifest_schema, "t3-script-manifest")

    luarc_text = (mod_dir / ".luarc.json").read_text(encoding="utf-8")
    luarc = json.loads(luarc_text)
    assert "Lua 5.4" in json.dumps(luarc)
    assert list(mod_dir.rglob("*.lua")), "Expected Lua script in Tier 2 scaffold"

    chk_res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert chk_res.returncode == 0
    assert_no_errors(report)


@pytest.mark.tier3
def test_t3_new_native_scaffold_conforms_to_schema_and_passes_check(
    fablex_bin: Path,
    tmp_mods_dir: Path,
    manifest_schema: dict[str, Any],
) -> None:
    res = run_fablex(
        fablex_bin, ["new", "t3_native_mod", "--tier", "native", "--dir", tmp_mods_dir]
    )
    assert res.returncode == 0, res.stderr

    mod_dir = tmp_mods_dir / "t3_native_mod"
    mf = json.loads((mod_dir / "manifest.json").read_text(encoding="utf-8"))
    assert_valid(mf, manifest_schema, "t3-native-manifest")

    corpus = "\n".join(
        p.read_text(encoding="utf-8", errors="replace")
        for p in sorted(mod_dir.rglob("*"))
        if p.is_file() and p.suffix in {".rs", ".c", ".cpp", ".toml"}
    )
    assert "MockEngineBridge" in corpus or "fablex_plugin_entry" in corpus or "export_fablex_plugin" in corpus

    chk_res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert chk_res.returncode == 0
    assert_no_errors(report)


@pytest.mark.tier3
def test_t3_composable_patch_chain_and_inspect_trace_provenance(
    repo_root: Path,
    fablex_bin: Path,
    tmp_mods_dir: Path,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
) -> None:
    sample_bxml = resolve_sample_bxml(repo_root, fablex_bin, tmp_path)

    if sample_bxml is not None:
        target_vpath = f"Media/Data/{sample_bxml.name}"
        staged_bxml = tmp_path / "Media" / "Data" / sample_bxml.name
        staged_bxml.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(sample_bxml, staged_bxml)

        base_inspect = run_fablex(fablex_bin, ["inspect", target_vpath, "--json"], cwd=tmp_path)
        assert base_inspect.returncode == 0, base_inspect.stderr
        discovered = extract_first_numeric_attr_target(base_inspect.parse_json())
        selector = discovered[0] if discovered else "Items/Weapon[@id='sword_iron']/@base_damage"

        write_mod(
            tmp_mods_dir,
            "mod_a",
            manifest=make_manifest("mod_a", schema=manifest_schema),
            patches={"m.patch.json": make_patch(target_vpath, [make_patch_op("multiply", selector, value=1.2)])},
        )
        write_mod(
            tmp_mods_dir,
            "mod_b",
            manifest=make_manifest("mod_b", schema=manifest_schema, load_after=["mod_a"]),
            patches={"a.patch.json": make_patch(target_vpath, [make_patch_op("add", selector, value=10)])},
        )

        chk_res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
        assert chk_res.returncode == 0
        assert_no_errors(report)

        trace_res = run_fablex(
            fablex_bin,
            ["inspect", target_vpath, "--trace", "--patches", tmp_mods_dir],
            cwd=tmp_path,
        )
        assert_no_rust_panic(trace_res)
        assert trace_res.returncode == 0, trace_res.stderr
        assert "mod_a" in trace_res.stdout and "mod_b" in trace_res.stdout
        assert trace_res.stdout.find("mod_a") < trace_res.stdout.find("mod_b")
    else:
        help_res = run_fablex(fablex_bin, ["inspect", "--help"], cwd=tmp_path)
        assert_no_rust_panic(help_res)
        assert help_res.returncode == 0
        help_text = f"{help_res.stdout}\n{help_res.stderr}"
        assert "--trace" in help_text and "--patches" in help_text

        target_vpath = "Media/Data/Items.bxml"
        selector = "Items/Weapon[@id='sword_iron']/@base_damage"
        write_mod(
            tmp_mods_dir,
            "mod_a",
            manifest=make_manifest("mod_a", schema=manifest_schema),
            patches={"m.patch.json": make_patch(target_vpath, [make_patch_op("multiply", selector, value=1.2)])},
        )
        write_mod(
            tmp_mods_dir,
            "mod_b",
            manifest=make_manifest("mod_b", schema=manifest_schema, load_after=["mod_a"]),
            patches={"a.patch.json": make_patch(target_vpath, [make_patch_op("add", selector, value=10)])},
        )

        chk_res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
        assert chk_res.returncode == 0
        assert_no_errors(report)
        assert extract_load_order_ids(report) == ["mod_a", "mod_b"]

        assert run_cargo_test_crate(repo_root, "fablex-scene")[1] >= 5
        assert run_cargo_test_crate(repo_root, "fablex-cli")[1] >= 1


@pytest.mark.tier3
def test_t3_load_order_priority_flips_lww_set_winner_fx_e205(
    fablex_bin: Path,
    tmp_mods_dir: Path,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
    load_order_schema: dict[str, Any],
) -> None:
    write_mod(
        tmp_mods_dir,
        "mod_a",
        manifest=make_manifest("mod_a", schema=manifest_schema),
        patches={
            "s.patch.json": make_patch(
                "Media/Data/Items.bxml",
                [make_patch_op("set", "Items/Weapon[@id='sword_iron']/@base_damage", value=30)],
            )
        },
    )
    write_mod(
        tmp_mods_dir,
        "mod_b",
        manifest=make_manifest("mod_b", schema=manifest_schema),
        patches={
            "s.patch.json": make_patch(
                "Media/Data/Items.bxml",
                [make_patch_op("set", "Items/Weapon[@id='sword_iron']/@base_damage", value=60)],
            )
        },
    )

    lo_ab = make_load_order(
        [
            {"mod_id": "mod_a", "enabled": True, "priority": 0},
            {"mod_id": "mod_b", "enabled": True, "priority": 1},
        ]
    )
    lo_ba = make_load_order(
        [
            {"mod_id": "mod_b", "enabled": True, "priority": 0},
            {"mod_id": "mod_a", "enabled": True, "priority": 1},
        ]
    )
    assert_valid(lo_ab, load_order_schema)
    assert_valid(lo_ba, load_order_schema)

    p_ab = tmp_path / "lo_ab.json"
    p_ba = tmp_path / "lo_ba.json"
    p_ab.write_text(json.dumps(lo_ab), encoding="utf-8")
    p_ba.write_text(json.dumps(lo_ba), encoding="utf-8")

    r_ab, rep_ab = run_fablex_check_json(fablex_bin, tmp_mods_dir, load_order=p_ab)
    r_ba, rep_ba = run_fablex_check_json(fablex_bin, tmp_mods_dir, load_order=p_ba)
    assert r_ab.returncode == 0 and r_ba.returncode == 0
    assert extract_load_order_ids(rep_ab) == ["mod_a", "mod_b"]
    assert extract_load_order_ids(rep_ba) == ["mod_b", "mod_a"]
    assert_has_diagnostic(rep_ab, "FX-E205", severity="info", mods_include=["mod_a", "mod_b"])
    assert_has_diagnostic(rep_ba, "FX-E205", severity="info", mods_include=["mod_a", "mod_b"])


@pytest.mark.tier3
def test_t3_vfs_override_vs_patch_order_layering_and_fx_e210(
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
        asset_bytes = make_sqlite_slt(tmp_path / "_e210_t3.slt").read_bytes()
        vpath = "Media/Data/Items.slt"

    mods_dir = tmp_path / "mods_vfs_layer"
    write_mod(
        mods_dir,
        "override_mod",
        manifest=make_manifest("override_mod", schema=manifest_schema),
        assets={vpath: asset_bytes},
    )
    write_mod(
        mods_dir,
        "patch_mod",
        manifest=make_manifest("patch_mod", schema=manifest_schema),
        patches={
            "p.patch.json": make_patch(
                vpath, [make_patch_op("add", "Items/Weapon[@id='sword_iron']/@base_damage", value=5)]
            )
        },
    )

    # Order A: override_mod (0) then patch_mod (10) -> clean layering, zero FX-E210
    lo_clean = tmp_path / "lo_clean.json"
    lo_clean.write_text(
        json.dumps(
            make_load_order(
                [
                    {"mod_id": "override_mod", "enabled": True, "priority": 0},
                    {"mod_id": "patch_mod", "enabled": True, "priority": 10},
                ]
            )
        ),
        encoding="utf-8",
    )
    _r_ok, rep_ok = run_fablex_check_json(fablex_bin, mods_dir, load_order=lo_clean)
    assert not find_diagnostics(rep_ok, "FX-E210")

    # Order B: patch_mod (0) then override_mod (10) -> FX-E210
    lo_warn = tmp_path / "lo_warn.json"
    lo_warn.write_text(
        json.dumps(
            make_load_order(
                [
                    {"mod_id": "patch_mod", "enabled": True, "priority": 0},
                    {"mod_id": "override_mod", "enabled": True, "priority": 10},
                ]
            )
        ),
        encoding="utf-8",
    )
    _r_w, rep_w = run_fablex_check_json(fablex_bin, mods_dir, load_order=lo_warn)
    assert_has_diagnostic(rep_w, "FX-E210", mods_include=["patch_mod", "override_mod"])


@pytest.mark.tier3
def test_t3_patch_remove_followed_by_dependent_patch_emits_fx_e216(
    fablex_bin: Path, tmp_mods_dir: Path, manifest_schema: dict[str, Any]
) -> None:
    write_mod(
        tmp_mods_dir,
        "mod_a",
        manifest=make_manifest("mod_a", schema=manifest_schema),
        patches={
            "rm.patch.json": make_patch(
                "Media/Data/Items.bxml",
                [make_patch_op("remove", "Items/Weapon[@id='rusty']", include_value=False)],
            )
        },
    )
    write_mod(
        tmp_mods_dir,
        "mod_b",
        manifest=make_manifest("mod_b", schema=manifest_schema, load_after=["mod_a"]),
        patches={
            "dep.patch.json": make_patch(
                "Media/Data/Items.bxml",
                [make_patch_op("multiply", "Items/Weapon[@id='rusty']/@base_damage", value=2.0)],
            )
        },
    )

    _res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert_has_diagnostic(report, "FX-E216", mods_include=["mod_a", "mod_b"])


@pytest.mark.tier3
def test_t3_when_guard_interacts_with_loaded_mods_and_game_build(
    fablex_bin: Path,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
    patch_schema: dict[str, Any],
) -> None:
    patch_doc = make_patch(
        "Media/Data/Items.bxml",
        [
            make_patch_op(
                "add",
                "Items/Weapon[@id='sword_iron']/@base_damage",
                value=15,
                when={
                    "all": [
                        {"mod_loaded": "companion_mod"},
                        {"build_gte": "1.2.0"},
                    ]
                },
            )
        ],
    )
    assert_valid(patch_doc, patch_schema)

    mods_dir = tmp_path / "mods_when"
    write_mod(
        mods_dir,
        "guarded_mod",
        manifest=make_manifest(
            "guarded_mod", schema=manifest_schema, game_build_range=">=1.1.0"
        ),
        patches={"guarded.patch.json": patch_doc},
    )

    # Game build 1.0.0 violates game_build_range -> FX-E103
    res_old, rep_old = run_fablex_check_json(fablex_bin, mods_dir, game_build="1.0.0")
    assert res_old.returncode != 0
    assert_has_diagnostic(rep_old, "FX-E103", mods_include=["guarded_mod"])

    # Game build 1.2.0 without companion_mod -> clean pass (when guard inactive)
    res_no_comp, rep_no_comp = run_fablex_check_json(fablex_bin, mods_dir, game_build="1.2.0")
    assert res_no_comp.returncode == 0
    assert_no_errors(rep_no_comp)

    # Add companion_mod + build 1.2.0 -> clean pass (when guard active)
    write_mod(
        mods_dir,
        "companion_mod",
        manifest=make_manifest("companion_mod", schema=manifest_schema),
    )
    res_with_comp, rep_with_comp = run_fablex_check_json(fablex_bin, mods_dir, game_build="1.2.0")
    assert res_with_comp.returncode == 0
    assert_no_errors(rep_with_comp)


@pytest.mark.tier3
def test_t3_pack_fomod_preflight_gate_rejects_broken_then_packs_fixed(
    fablex_bin: Path, tmp_path: Path, manifest_schema: dict[str, Any]
) -> None:
    mod_dir = write_mod(
        tmp_path / "mods",
        "preflight_mod",
        manifest=make_manifest("preflight_mod", schema=manifest_schema),
        patches={
            "items.patch.json": make_patch(
                "Media/Data/Items.bxml",
                [make_patch_op("set", "Items/Weapon[0]/@damage", value=10)],
            )
        },
    )
    out_zip = tmp_path / "preflight_mod.zip"

    # Step 1: Broken positional selector fails preflight and creates no ZIP
    fail_res = run_fablex(fablex_bin, ["pack", mod_dir, "--fomod", "--out", out_zip], cwd=tmp_path)
    assert fail_res.returncode != 0
    assert not out_zip.exists()

    # Step 2: Fix selector to keyed predicate -> pack --fomod succeeds with valid FOMOD XML
    (mod_dir / "patches" / "items.patch.json").write_text(
        json.dumps(
            make_patch(
                "Media/Data/Items.bxml",
                [make_patch_op("set", "Items/Weapon[@id='sword_iron']/@damage", value=10)],
            ),
            indent=2,
        ),
        encoding="utf-8",
    )
    ok_res = run_fablex(fablex_bin, ["pack", mod_dir, "--fomod", "--out", out_zip], cwd=tmp_path)
    assert ok_res.returncode == 0, ok_res.stderr
    assert out_zip.is_file()

    with zipfile.ZipFile(out_zip, "r") as zf:
        assert zf.testzip() is None
        by_lower = {n.replace("\\", "/").lower(): n for n in zf.namelist()}
        assert "preflight_mod/manifest.json" in by_lower
        assert "fomod/info.xml" in by_lower
        assert "fomod/moduleconfig.xml" in by_lower
        ET.fromstring(zf.read(by_lower["fomod/info.xml"]))
        ET.fromstring(zf.read(by_lower["fomod/moduleconfig.xml"]))
