"""Tier 4 — 10 Realistic End-User Application Workflows Covering All 42 Phase 0 Features."""

from __future__ import annotations

import json
import os
import re
import shutil
import sys
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path, PurePosixPath
from typing import Any

import pytest

from _helpers import (
    LOCKED_FX_ERROR_CODES,
    VERSION_DLL_EXPORTS,
    WINHTTP_CORE_EXPORTS,
    FakeModInterface,
    FakeOrganizer,
    FakeProfile,
    Mo2ShimEnvironment,
    adapt_required_domains,
    aggregate_docs_dist_text,
    assert_check_envelope,
    assert_has_diagnostic,
    assert_no_errors,
    assert_no_rust_panic,
    assert_valid,
    build_file_tree,
    ci_rust_suite_already_verified,
    compile_c_probe,
    discover_repo_fixtures,
    extract_first_numeric_attr_target,
    extract_load_order_ids,
    find_def_files,
    find_game_feature,
    load_toml,
    load_workflow,
    make_corrupt_modelbin,
    make_encrypted_slt,
    make_forzatech_lzx_zip,
    make_fxcs_cosave_bytes,
    make_lua_script,
    make_manifest,
    make_mock_crash_report_zip,
    make_mock_mo2_tree,
    make_patch,
    make_patch_op,
    make_sqlite_slt,
    make_standard_zip,
    make_unsupported_abi_version,
    parse_def_exports,
    parse_vdf_paths,
    resolve_sample_bxml,
    run_cargo,
    run_cargo_test_crate,
    run_cmd,
    run_fablex,
    run_fablex_check_json,
    write_mod,
)


def _boot_mo2_game(
    repo_root: Path,
    fake_mobase: Mo2ShimEnvironment,
    tree: dict[str, Path],
    mods: list[FakeModInterface] | None = None,
    profile_name: str = "Default",
) -> tuple[Any, FakeOrganizer]:
    org = FakeOrganizer(
        game_dir=tree["game_dir"],
        mods_path=tree["mo2_mods"],
        overwrite_path=tree["mo2_overwrite"],
        profile_name=profile_name,
        mods=mods or [],
    )
    plugins = fake_mobase.load_plugins(repo_root / "mo2-plugin" / "game_fable.py")
    game = next((p for p in plugins if isinstance(p, fake_mobase.mobase.IPluginGame)), plugins[0])
    org.register_plugin_defaults(game)
    org.set_managed_game(game)
    game.setGamePath(str(tree["game_dir"]))
    assert game.init(org) is True
    return (game, org)


@pytest.mark.tier4
def test_t4_s01_tier1_asset_economy_authoring_lifecycle(
    repo_root: Path,
    fablex_bin: Path,
    fake_mobase: Mo2ShimEnvironment,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
    patch_schema: dict[str, Any],
) -> None:
    """Scenario 1: Author scaffolds Tier 1 asset mod, adds composable economy patch, checks, traces, packs FOMOD, and verifies MO2 acceptance."""
    mods_dir = tmp_path / "mods"
    mods_dir.mkdir()

    # 1. Scaffold Tier 1 asset mod
    new_res = run_fablex(
        fablex_bin, ["new", "oakvale_economy", "--tier", "asset", "--dir", mods_dir], cwd=tmp_path
    )
    assert new_res.returncode == 0, new_res.stderr
    mod_dir = mods_dir / "oakvale_economy"
    mf = json.loads((mod_dir / "manifest.json").read_text(encoding="utf-8"))
    assert_valid(mf, manifest_schema, "s01-manifest")

    # 2. Discover canonical .bxml if available and add composable economy patch with when guard
    sample_bxml = resolve_sample_bxml(repo_root, fablex_bin, tmp_path)
    target_vpath = f"Media/Data/{sample_bxml.name}" if sample_bxml else "Media/Data/Items.bxml"
    selector = "Items/Weapon[@id='sword_iron']/@base_damage"
    if sample_bxml is not None:
        staged_bxml = tmp_path / "Media" / "Data" / sample_bxml.name
        staged_bxml.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(sample_bxml, staged_bxml)
        base_insp = run_fablex(fablex_bin, ["inspect", target_vpath, "--json"], cwd=tmp_path)
        if base_insp.returncode == 0:
            found = extract_first_numeric_attr_target(base_insp.parse_json())
            if found is not None:
                selector = found[0]

    economy_patch = make_patch(
        target_vpath,
        [
            make_patch_op("multiply", selector, value=1.15, comment="Oakvale inflation"),
            make_patch_op(
                "add",
                selector,
                value=5,
                when={"build_gte": "1.0.0"},
                comment="Guild surcharge",
            ),
        ],
    )
    assert_valid(economy_patch, patch_schema, "s01-economy-patch")
    (mod_dir / "patches").mkdir(parents=True, exist_ok=True)
    (mod_dir / "patches" / "economy.patch.json").write_text(
        json.dumps(economy_patch, indent=2) + "\n", encoding="utf-8"
    )

    # 3. Validate mod via fablex check --json
    chk_res, report = run_fablex_check_json(fablex_bin, mods_dir, game_build="1.1.0")
    assert chk_res.returncode == 0
    assert_no_errors(report)

    # 4. Verify provenance trace when canonical .bxml is present, or --trace/--patches CLI contract
    if sample_bxml is not None:
        trace_res = run_fablex(
            fablex_bin, ["inspect", target_vpath, "--trace", "--patches", mods_dir], cwd=tmp_path
        )
        assert_no_rust_panic(trace_res)
        assert trace_res.returncode == 0, trace_res.stderr
        assert "oakvale_economy" in trace_res.stdout
    else:
        help_res = run_fablex(fablex_bin, ["inspect", "--help"], cwd=tmp_path)
        assert_no_rust_panic(help_res)
        assert help_res.returncode == 0
        help_text = f"{help_res.stdout}\n{help_res.stderr}"
        assert "--trace" in help_text and "--patches" in help_text

    # 5. Package with --fomod and verify MO2 ModDataChecker accepts archive as VALID
    out_zip = tmp_path / "oakvale_economy_fomod.zip"
    pack_res = run_fablex(
        fablex_bin, ["pack", mod_dir, "--fomod", "--out", out_zip], cwd=tmp_path
    )
    assert pack_res.returncode == 0, pack_res.stderr

    with zipfile.ZipFile(out_zip, "r") as zf:
        assert zf.testzip() is None
        names = zf.namelist()
        by_lower = {n.replace("\\", "/").lower(): n for n in names}
        assert "oakvale_economy/manifest.json" in by_lower
        assert "fomod/info.xml" in by_lower and "fomod/moduleconfig.xml" in by_lower
        ET.fromstring(zf.read(by_lower["fomod/info.xml"]))
        ET.fromstring(zf.read(by_lower["fomod/moduleconfig.xml"]))
        ft = build_file_tree(names)

    tree = make_mock_mo2_tree(tmp_path / "mo2")
    game, org = _boot_mo2_game(repo_root, fake_mobase, tree)
    checker = find_game_feature(game, org, fake_mobase.mobase.ModDataChecker)
    assert checker is not None
    assert checker.dataLooksValid(ft) == fake_mobase.mobase.ModDataChecker.VALID


@pytest.mark.tier4
def test_t4_s02_multi_mod_nexus_conflict_resolution_and_mo2_priority(
    repo_root: Path,
    fablex_bin: Path,
    fake_mobase: Mo2ShimEnvironment,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
    load_order_schema: dict[str, Any],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Scenario 2: 4 realistic Nexus mods combining clean compose, LWW FX-E205, VFS FX-E210, removed subtree FX-E216, and exclusive FX-E209 across MO2 sync -> CLI check -> MO2 diagnose."""
    tree = make_mock_mo2_tree(tmp_path)
    bin_dir = tree["fable_ext_mods"] / "_bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    exe_name = "fablex.exe" if sys.platform == "win32" else "fablex"
    shutil.copy2(fablex_bin, bin_dir / exe_name)
    monkeypatch.setenv("PATH", f"{bin_dir}{os.pathsep}{os.environ.get('PATH', '')}")

    sample_bxml = resolve_sample_bxml(repo_root, fablex_bin, tmp_path)
    if sample_bxml is not None:
        shops_bytes = sample_bxml.read_bytes()
        shops_vpath = "Media/Data/Shops.bxml"
    else:
        shops_bytes = make_sqlite_slt(tmp_path / "_s02_shops.slt").read_bytes()
        shops_vpath = "Media/Data/Shops.slt"

    stages = {
        "base_overhaul": tree["mo2_mods"] / "Base Overhaul",
        "economy_tweak": tree["mo2_mods"] / "Economy Tweak",
        "weapon_pack": tree["mo2_mods"] / "Weapon Pack",
        "strict_balance": tree["mo2_mods"] / "Strict Balance",
    }

    # 1. base_overhaul: sets sword_iron, removes rusty_blade, patches Shops asset, appends sword_a
    write_mod(
        stages["base_overhaul"],
        "base_overhaul",
        manifest=make_manifest("base_overhaul", schema=manifest_schema),
        patches={
            "items.patch.json": make_patch(
                "Media/Data/Items.bxml",
                [
                    make_patch_op("set", "Items/Weapon[@id='sword_iron']/@base_damage", value=25),
                    make_patch_op("remove", "Items/Weapon[@id='rusty_blade']", include_value=False),
                    make_patch_op("append", "Items/Weapons", value={"tag": "Weapon", "attrs": {"id": "sword_a"}}),
                ],
            ),
            "shops.patch.json": make_patch(
                shops_vpath,
                [make_patch_op("multiply", "Shops/Shop[@id='oakvale']/@markup", value=1.2)],
            ),
        },
    )

    # 2. economy_tweak: composes add on Shops + LWW set on sword_iron (FX-E205) + exclusive on bow_oak (FX-E209)
    write_mod(
        stages["economy_tweak"],
        "economy_tweak",
        manifest=make_manifest("economy_tweak", schema=manifest_schema),
        patches={
            "eco.patch.json": make_patch(
                "Media/Data/Items.bxml",
                [
                    make_patch_op("set", "Items/Weapon[@id='sword_iron']/@base_damage", value=35),
                    make_patch_op("set", "Items/Weapon[@id='bow_oak']/@base_damage", value=20, exclusive=True),
                    make_patch_op("append", "Items/Weapons", value={"tag": "Weapon", "attrs": {"id": "sword_b"}}),
                ],
            )
        },
    )

    # 3. weapon_pack: ships whole-file Shops asset AFTER earlier patch (FX-E210) + targets removed rusty_blade (FX-E216)
    write_mod(
        stages["weapon_pack"],
        "weapon_pack",
        manifest=make_manifest("weapon_pack", schema=manifest_schema),
        assets={shops_vpath: shops_bytes},
        patches={
            "rusty.patch.json": make_patch(
                "Media/Data/Items.bxml",
                [make_patch_op("multiply", "Items/Weapon[@id='rusty_blade']/@base_damage", value=1.5)],
            )
        },
    )

    # 4. strict_balance: modifies bow_oak colliding with economy_tweak's exclusive op (FX-E209)
    write_mod(
        stages["strict_balance"],
        "strict_balance",
        manifest=make_manifest("strict_balance", schema=manifest_schema),
        patches={
            "bal.patch.json": make_patch(
                "Media/Data/Items.bxml",
                [make_patch_op("add", "Items/Weapon[@id='bow_oak']/@base_damage", value=4)],
            )
        },
    )

    mo2_mods = [
        FakeModInterface("Base Overhaul", stages["base_overhaul"], priority=0),
        FakeModInterface("Economy Tweak", stages["economy_tweak"], priority=1),
        FakeModInterface("Weapon Pack", stages["weapon_pack"], priority=2),
        FakeModInterface("Strict Balance", stages["strict_balance"], priority=3),
    ]
    _game, org = _boot_mo2_game(repo_root, fake_mobase, tree, mods=mo2_mods)

    # Run MO2 sync -> validate Overwrite/fablex_load_order.json against schema
    sync = fake_mobase.load_plugins(repo_root / "mo2-plugin" / "fablex_mo2_sync.py")[0]
    org.register_plugin_defaults(sync)
    assert sync.init(org) is True
    assert all(org.trigger_about_to_run("Fable.exe"))

    overwrite_lo = tree["mo2_overwrite"] / "fablex_load_order.json"
    assert_valid(json.loads(overwrite_lo.read_text(encoding="utf-8")), load_order_schema, "s02-lo")

    # Project virtualized USVFS tree and run live fablex check --load-order --json
    for mod_id, stage_dir in stages.items():
        shutil.copytree(stage_dir / mod_id, tree["fable_ext_mods"] / mod_id)
    shutil.copy2(overwrite_lo, tree["fable_ext_mods"] / "fablex_load_order.json")

    res, report = run_fablex_check_json(
        fablex_bin, tree["fable_ext_mods"], load_order=overwrite_lo
    )
    assert res.returncode != 0
    assert_check_envelope(report)
    assert extract_load_order_ids(report) == [
        "base_overhaul",
        "economy_tweak",
        "weapon_pack",
        "strict_balance",
    ]
    assert_has_diagnostic(report, "FX-E205", severity="info", mods_include=["base_overhaul", "economy_tweak"])
    assert_has_diagnostic(report, "FX-E209", severity="error", mods_include=["economy_tweak", "strict_balance"])
    assert_has_diagnostic(report, "FX-E210", mods_include=["base_overhaul", "weapon_pack"])
    assert_has_diagnostic(report, "FX-E216", mods_include=["base_overhaul", "weapon_pack"])

    # Feed into MO2 diagnose plugin and confirm actionable problem surfacing
    diag = fake_mobase.load_plugins(repo_root / "mo2-plugin" / "fablex_diagnose.py")[0]
    org.register_plugin_defaults(diag)
    assert diag.init(org) is True
    problems = diag.activeProblems()
    assert problems, "MO2 diagnose must report conflicts surfaced by fablex check --json"
    diag_text = "\n".join(f"{diag.shortDescription(k)}\n{diag.fullDescription(k)}" for k in problems)
    assert "FX-E209" in diag_text
    assert "economy_tweak" in diag_text and "strict_balance" in diag_text


@pytest.mark.tier4
def test_t4_s03_standalone_vortex_fallback_without_load_order_json(
    fablex_bin: Path, tmp_mods_dir: Path, manifest_schema: dict[str, Any]
) -> None:
    """Scenario 3: 5-mod standalone Vortex/manual install with zero fablex_load_order.json resolves deterministically and idempotently."""
    write_mod(
        tmp_mods_dir,
        "core_lib",
        manifest=make_manifest("core_lib", version="1.3.0", schema=manifest_schema),
    )
    write_mod(
        tmp_mods_dir,
        "zebra_patch",
        manifest=make_manifest(
            "zebra_patch", schema=manifest_schema, dependencies={"core_lib": "^1.0"}
        ),
    )
    write_mod(
        tmp_mods_dir,
        "alpha_patch",
        manifest=make_manifest(
            "alpha_patch", schema=manifest_schema, dependencies={"core_lib": "^1.0"}
        ),
    )
    write_mod(
        tmp_mods_dir,
        "opt_consumer",
        manifest=make_manifest(
            "opt_consumer",
            schema=manifest_schema,
            optional_dependencies={"core_lib": "^1.0", "not_installed_addon": "^1.0"},
        ),
    )
    write_mod(
        tmp_mods_dir,
        "late_tweaks",
        manifest=make_manifest(
            "late_tweaks", schema=manifest_schema, load_after=["zebra_patch", "alpha_patch"]
        ),
    )

    assert not (tmp_mods_dir / "fablex_load_order.json").exists()
    r1, rep1 = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    r2, rep2 = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert r1.returncode == 0 and r2.returncode == 0
    assert_no_errors(rep1)
    assert_no_errors(rep2)

    order1 = extract_load_order_ids(rep1)
    order2 = extract_load_order_ids(rep2)
    assert order1 == order2, "Standalone topological fallback must be 100% deterministic"
    assert order1.index("core_lib") < order1.index("alpha_patch")
    assert order1.index("core_lib") < order1.index("zebra_patch")
    assert order1.index("core_lib") < order1.index("opt_consumer")
    assert order1.index("alpha_patch") < order1.index("zebra_patch")
    assert order1.index("zebra_patch") < order1.index("late_tweaks")


@pytest.mark.tier4
def test_t4_s04_tier2_lua54_authoring_stubs_sandbox_and_quarantine(
    repo_root: Path, fablex_bin: Path, tmp_path: Path
) -> None:
    """Scenario 4: Tier 2 Lua 5.4 authoring workflow — scaffold, .luarc.json, codegen stubs, FX-E401 syntax check, fix, and live VM sandbox/quota suite."""
    mods_dir = tmp_path / "mods"
    mods_dir.mkdir()
    assert (
        run_fablex(fablex_bin, ["new", "village_rumors", "--tier", "script", "--dir", mods_dir]).returncode
        == 0
    )

    mod_dir = mods_dir / "village_rumors"
    assert (mod_dir / ".luarc.json").is_file()
    assert run_fablex(fablex_bin, ["codegen", "--check"], cwd=repo_root).returncode == 0

    stubs = (repo_root / "sdk-types" / "fablex_api.lua").read_text(encoding="utf-8")
    for tok in ("---@meta", "log", "mod", "cosave", "events", "hooks", "domains", "character", "ui", "economy", "npc_social", "combat", "world"):
        assert tok in stubs

    # Clean scaffold passes check
    r_ok1, rep_ok1 = run_fablex_check_json(fablex_bin, mods_dir)
    assert r_ok1.returncode == 0
    assert_no_errors(rep_ok1)

    # Inject syntax error -> FX-E401
    broken_script = mod_dir / "scripts" / "rumors_broken.lua"
    broken_script.write_text(make_lua_script("syntax_error"), encoding="utf-8")
    r_bad, rep_bad = run_fablex_check_json(fablex_bin, mods_dir)
    assert r_bad.returncode != 0
    assert_has_diagnostic(rep_bad, "FX-E401", severity="error", mods_include=["village_rumors"])

    # Repair script -> passes again
    broken_script.write_text(make_lua_script("valid"), encoding="utf-8")
    r_ok2, rep_ok2 = run_fablex_check_json(fablex_bin, mods_dir)
    assert r_ok2.returncode == 0
    assert_no_errors(rep_ok2)

    # Live VM sandbox, FX-E402 quotas, event bus, and hot-reload suite
    _res, passed = run_cargo_test_crate(repo_root, "fablex-script")
    assert passed >= 5


@pytest.mark.tier4
def test_t4_s05_tier3_native_c11_cpp17_abi_and_sdk_layering(
    repo_root: Path, tmp_path: Path
) -> None:
    """Scenario 5: Tier 3 native plugin author compiles external C11 & C++17 translation units against fablex_sdk.h and runs ABI/SDK/Bridge test suites."""
    sdk_dir = repo_root / "sdk-types"
    c11_src = r"""
    #include "fablex_sdk.h"
    #include <stdint.h>
    _Static_assert(FABLEX_ABI_MAJOR == 0 && FABLEX_ABI_MINOR == 3, "abi");
    _Static_assert(sizeof(FablexStatus) == 4, "status");
    FablexStatus demo_plugin_entry(const FablexHostApi *host, FablexPluginVTable *out_vt) {
        (void)host->query_domain;
        (void)out_vt->on_register;
        (void)out_vt->on_tick;
        const FablexCharacterV0 *c = 0; (void)c;
        const FablexUiV0 *u = 0; (void)u;
        const FablexEconomyV0 *e = 0; (void)e;
        const FablexNpcSocialV0 *n = 0; (void)n;
        const FablexCombatV0 *cb = 0; (void)cb;
        const FablexWorldV0 *w = 0; (void)w;
        return (FablexStatus)0;
    }
    """
    cpp17_src = r"""
    #include "fablex_sdk.h"
    #include <cstdint>
    static_assert(FABLEX_ABI_MAJOR == 0 && FABLEX_ABI_MINOR == 3);
    extern "C" FablexStatus demo_cpp_entry(const FablexHostApi *host, FablexPluginVTable *out_vt) {
        (void)host->query_domain;
        (void)out_vt->on_world_ready;
        (void)out_vt->on_unload;
        return static_cast<FablexStatus>(0);
    }
    """
    c_res = compile_c_probe(c11_src, include_dirs=[sdk_dir], tmp_path=tmp_path, cpp=False)
    assert c_res.returncode == 0, c_res.stderr
    cpp_res = compile_c_probe(cpp17_src, include_dirs=[sdk_dir], tmp_path=tmp_path, cpp=True)
    assert cpp_res.returncode == 0, cpp_res.stderr

    for crate, min_tests in (("fablex-abi", 1), ("fablex-sdk", 3), ("fablex-bridge-api", 2)):
        _res, passed = run_cargo_test_crate(repo_root, crate)
        assert passed >= min_tests


@pytest.mark.tier4
def test_t4_s06_mo2_profile_switch_save_isolation_and_post_crash_diagnosis(
    repo_root: Path,
    fablex_bin: Path,
    fake_mobase: Mo2ShimEnvironment,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
    load_order_schema: dict[str, Any],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Scenario 6: Full MO2 user workflow — Steam VDF, archive unwrapping, profile switch without Steam pollution, .fablex co-save isolation, and post-crash zip diagnosis."""
    tree = make_mock_mo2_tree(tmp_path)
    assert parse_vdf_paths(tree["vdf"].read_text(encoding="utf-8"))

    bin_dir = tree["fable_ext_mods"] / "_bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    exe_name = "fablex.exe" if sys.platform == "win32" else "fablex"
    shutil.copy2(fablex_bin, bin_dir / exe_name)
    monkeypatch.setenv("PATH", f"{bin_dir}{os.pathsep}{os.environ.get('PATH', '')}")

    m1 = tree["mo2_mods"] / "VanillaPlus"
    m2 = tree["mo2_mods"] / "HardcoreEconomy"
    write_mod(m1, "vanilla_plus", manifest=make_manifest("vanilla_plus", schema=manifest_schema))
    write_mod(m2, "hardcore_eco", manifest=make_manifest("hardcore_eco", schema=manifest_schema))

    game, org = _boot_mo2_game(
        repo_root,
        fake_mobase,
        tree,
        mods=[
            FakeModInterface("VanillaPlus", m1, priority=0),
            FakeModInterface("HardcoreEconomy", m2, priority=1),
        ],
        profile_name="VanillaPlus",
    )
    mobase = fake_mobase.mobase
    qdir_cls = fake_mobase.modules["PyQt6.QtCore"].QDir

    # 1. Verify ModDataChecker unwraps nested FableExtMods/<mod_id>/ & accepts FOMOD
    checker = find_game_feature(game, org, mobase.ModDataChecker)
    assert checker is not None
    wrapped = build_file_tree(["FableExtMods/vanilla_plus/manifest.json"])
    assert checker.dataLooksValid(wrapped) == mobase.ModDataChecker.FIXABLE
    assert checker.fix(wrapped).exists("vanilla_plus/manifest.json")
    assert checker.dataLooksValid(build_file_tree(["fomod/ModuleConfig.xml"])) == mobase.ModDataChecker.VALID

    # 2. Verify save isolation & .fablex co-save bundling
    declared_ext = str(getattr(game, "GameSaveExtension", "") or "").lstrip(".")
    exts = [e for e in dict.fromkeys([declared_ext, "sav", "fablesave"]) if e]
    for idx, ext in enumerate(exts):
        stem = f"slot_{idx}"
        (tree["mo2_saves"] / f"{stem}.{ext}").write_bytes(b"SAVE")
        (tree["mo2_saves"] / f"{stem}.fablex").write_bytes(
            make_fxcs_cosave_bytes({"vanilla_plus:day": b"7"})
        )
    saves = game.listSaves(qdir_cls(tree["mo2_saves"]))
    assert any(any(Path(fp).suffix.lower() == ".fablex" for fp in s.allFiles()) for s in saves)

    # 3. Profile switch + mo2_sync writes ONLY to Overwrite (Steam game root stays clean!)
    sync = fake_mobase.load_plugins(repo_root / "mo2-plugin" / "fablex_mo2_sync.py")[0]
    org.register_plugin_defaults(sync)
    assert sync.init(org) is True
    assert all(org.trigger_about_to_run("Fable.exe"))

    hardcore_profile = FakeProfile("HardcoreEconomy", tree["mo2_profiles"] / "HardcoreEconomy")
    org.set_profile(hardcore_profile)
    assert all(org.trigger_about_to_run("Fable.exe"))

    assert not (tree["game_dir"] / "fablex_load_order.json").exists()
    lo_doc = json.loads((tree["mo2_overwrite"] / "fablex_load_order.json").read_text(encoding="utf-8"))
    assert_valid(lo_doc, load_order_schema, "s06-lo")
    assert lo_doc.get("profile") == "HardcoreEconomy"

    # 4. Drop crash_report_*.zip and verify fablex_diagnose surfaces FX-E405 / ci_faulty_native
    crash_name = "crash_report_20261209_120000.zip"
    make_mock_crash_report_zip(tree["crash_reports"] / crash_name, mod_id="ci_faulty_native", error_code="FX-E405")
    make_mock_crash_report_zip(
        tree["mo2_overwrite"] / "_runtime" / "crash_reports" / crash_name,
        mod_id="ci_faulty_native",
        error_code="FX-E405",
    )
    shutil.copytree(m1 / "vanilla_plus", tree["fable_ext_mods"] / "vanilla_plus")
    shutil.copytree(m2 / "hardcore_eco", tree["fable_ext_mods"] / "hardcore_eco")

    diag = fake_mobase.load_plugins(repo_root / "mo2-plugin" / "fablex_diagnose.py")[0]
    org.register_plugin_defaults(diag)
    assert diag.init(org) is True
    problems = diag.activeProblems()
    assert problems
    diag_text = "\n".join(f"{diag.shortDescription(k)}\n{diag.fullDescription(k)}" for k in problems).lower()
    assert any(tok in diag_text for tok in ("crash", "ci_faulty_native", "fx-e405"))


@pytest.mark.tier4
def test_t4_s07_forzatech_multiformat_inspection_and_clean_ip_safety(
    repo_root: Path,
    fablex_bin: Path,
    tmp_mods_dir: Path,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
) -> None:
    """Scenario 7: Multi-format ForzaTech workspace inspection (SQLite/TFIT .slt, Deflate/LZX-21/22 .zip, discovered fixtures, corrupt FX-E203) respecting BR-09."""
    valid_slt = make_sqlite_slt(tmp_path / "weapons.slt")
    enc_slt = make_encrypted_slt(tmp_path / "tfit_enc.slt")
    std_zip = make_standard_zip(tmp_path / "pack.zip", {"Media/Data/readme.txt": b"forzatech"})
    lzx21_zip = make_forzatech_lzx_zip(tmp_path / "lzx21.zip", "Media/Data/blob.bin", method=21)
    lzx22_zip = make_forzatech_lzx_zip(tmp_path / "lzx22.zip", "Media/Data/enc.bin", method=22)

    # Inspect standardized valid formats cleanly as JSON
    r_slt = run_fablex(fablex_bin, ["inspect", valid_slt, "--json"], cwd=tmp_path)
    assert_no_rust_panic(r_slt)
    assert r_slt.returncode == 0
    assert "Weapons" in json.dumps(r_slt.parse_json())

    for zf in (std_zip, lzx21_zip):
        rz = run_fablex(fablex_bin, ["inspect", zf, "--json"], cwd=tmp_path)
        assert_no_rust_panic(rz)
        assert rz.returncode == 0
        rz.parse_json()

    # Inspect encrypted clean-IP formats without panics or bundled decryption keys
    for enc in (enc_slt, lzx22_zip):
        re_res = run_fablex(fablex_bin, ["inspect", enc], cwd=tmp_path)
        assert_no_rust_panic(re_res)

    # Inspect any discovered canonical .bxml / .modelbin fixtures from repo/CLI
    sample_bxml = resolve_sample_bxml(repo_root, fablex_bin, tmp_path)
    if sample_bxml is not None:
        rb = run_fablex(fablex_bin, ["inspect", sample_bxml, "--json"], cwd=tmp_path)
        assert_no_rust_panic(rb)
        assert rb.returncode == 0
        rb.parse_json()

    for model_fix in discover_repo_fixtures(repo_root).get(".modelbin", []):
        rm = run_fablex(fablex_bin, ["inspect", model_fix, "--json"], cwd=tmp_path)
        assert_no_rust_panic(rm)
        assert rm.returncode == 0
        rm.parse_json()

    # Corrupt binary asset header inside a mod triggers FX-E203 cleanly
    write_mod(
        tmp_mods_dir,
        "corrupt_forza_mod",
        manifest=make_manifest("corrupt_forza_mod", schema=manifest_schema),
        assets={
            "Media/Models/broken.modelbin": make_corrupt_modelbin(),
            "Media/Textures/broken.swatchbin": b"NOT_A_SWATCHBIN",
        },
    )
    chk_res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert_no_rust_panic(chk_res)
    assert chk_res.returncode != 0
    assert_has_diagnostic(report, "FX-E203", severity="error", mods_include=["corrupt_forza_mod"])


@pytest.mark.tier4
def test_t4_s08_game_patch_day_graceful_degradation_and_safe_mode(
    repo_root: Path,
    fablex_bin: Path,
    tmp_mods_dir: Path,
    manifest_schema: dict[str, Any],
    built_docs_dist: Path,
) -> None:
    """Scenario 8: Steam game patch bumps build to 2.0.0 — flags FX-E103 & FX-E108 while keeping healthy mods valid, plus verifies rollback (FX-E407), degraded domains (FX-E302), and safe-mode (FX-E310) contracts."""
    write_mod(
        tmp_mods_dir,
        "outdated_mod",
        manifest=make_manifest(
            "outdated_mod", schema=manifest_schema, game_build_range=">=1.0.0, <2.0.0"
        ),
    )
    write_mod(
        tmp_mods_dir,
        "future_abi_mod",
        manifest=make_manifest(
            "future_abi_mod",
            abi_version=make_unsupported_abi_version(manifest_schema, major=2),
            tiers={"plugins": ["plugins/future_abi_mod.dll"]},
            schema=manifest_schema,
        ),
    )
    write_mod(
        tmp_mods_dir,
        "healthy_mod",
        manifest=make_manifest(
            "healthy_mod",
            schema=manifest_schema,
            game_build_range=">=1.0.0",
            required_domains=adapt_required_domains(["economy"], manifest_schema),
        ),
    )

    res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir, game_build="2.0.0")
    assert res.returncode != 0
    assert_has_diagnostic(report, "FX-E103", mods_include=["outdated_mod"])
    assert_has_diagnostic(report, "FX-E108", severity="error", mods_include=["future_abi_mod"])
    # Healthy mod must NOT be blamed for outdated_mod or future_abi_mod errors
    for diag in report["diagnostics"]:
        if diag["code"] in {"FX-E103", "FX-E108"}:
            assert "healthy_mod" not in diag["mods"]

    # Rollback (FX-E407) and degraded bridge domain (FX-E302) suites pass
    assert run_cargo_test_crate(repo_root, "fablex-scene")[1] >= 5
    assert run_cargo_test_crate(repo_root, "fablex-bridge-api")[1] >= 2

    # Safe-mode FX-E310 and degraded-domain FX-E302 documented in built site
    pages = aggregate_docs_dist_text(built_docs_dist)
    corpus = "\n".join(f"{t}\n{b}" for t, b in pages.values())
    assert "FX-E302" in corpus and "FX-E310" in corpus and "FX-E407" in corpus


@pytest.mark.tier4
def test_t4_s09_astro_starlight_docs_build_links_and_cloudflare_pages_readiness(
    repo_root: Path, built_docs_dist: Path
) -> None:
    """Scenario 9: Astro 7.4 + Starlight 0.43 + starlight-links-validator static build & Cloudflare Pages deployment readiness."""
    docs_dir = repo_root / "docs"
    pkg = json.loads((docs_dir / "package.json").read_text(encoding="utf-8"))
    deps = {**pkg.get("dependencies", {}), **pkg.get("devDependencies", {})}
    assert re.search(r"(^|[^\d])7\.", str(deps.get("astro", "")))
    assert "@astrojs/starlight" in deps and "starlight-links-validator" in deps
    assert "@astrojs/cloudflare" not in deps
    assert not (docs_dir / "book.toml").exists() and not (repo_root / "book.toml").exists()

    assert (docs_dir / ".node-version").read_text(encoding="utf-8").strip().startswith("22")
    wrangler = load_toml(docs_dir / "wrangler.toml")
    assets_tbl = wrangler.get("assets")
    assets_dir = (
        str(assets_tbl.get("directory", "")).lstrip("./")
        if isinstance(assets_tbl, dict)
        else ""
    )
    assert assets_dir == "dist" or str(wrangler.get("pages_build_output_dir", "")).lstrip("./") == "dist"
    assert (docs_dir / "public" / "_headers").is_file()

    handoff = (docs_dir / "ARCHITECTURE_HANDOFF.md").read_text(encoding="utf-8").lower()
    assert "astro" in handoff and "starlight" in handoff and "cloudflare pages" in handoff and "forzatech-formats" in handoff

    # Verify built dist artifacts and full 24-code FX-E* coverage
    assert (built_docs_dist / "index.html").is_file()
    assert (built_docs_dist / "404.html").is_file()
    assert (built_docs_dist / "_headers").is_file()
    assert (built_docs_dist / "pagefind").is_dir()
    assert (built_docs_dist / "sitemap-index.xml").is_file() or (built_docs_dist / "sitemap-0.xml").is_file()

    pages = aggregate_docs_dist_text(built_docs_dist)
    corpus = "\n".join(f"{t}\n{b}" for t, b in pages.values())
    missing_codes = [c for c in LOCKED_FX_ERROR_CODES if c not in corpus]
    assert not missing_codes, f"Built Astro docs missing locked FX-E* codes: {missing_codes}"


@pytest.mark.tier4
@pytest.mark.serial_e2e
def test_t4_s10_prelaunch_windows_runtime_and_ci_acceptance_pipeline(
    repo_root: Path,
    cargo_metadata: dict[str, Any],
    tmp_path: Path,
    manifest_schema: dict[str, Any],
    request: pytest.FixtureRequest,
) -> None:
    """Scenario 10: Pre-launch Windows runtime contract & CI acceptance pipeline (cross-OS + live Win32 4-mode execution on Windows)."""
    # 1. Cross-platform: proxy .def export tables (17 version + >=53 winhttp)
    def_files = find_def_files(repo_root / "crates" / "fablex-proxy")
    assert "version" in def_files and "winhttp" in def_files
    assert set(parse_def_exports(def_files["version"]).exports) == VERSION_DLL_EXPORTS
    wh_exports = set(parse_def_exports(def_files["winhttp"]).exports)
    assert len(wh_exports) >= 53 and WINHTTP_CORE_EXPORTS.issubset(wh_exports)

    # 2. Cross-platform: zero forbidden crates & workspace cargo test passes cleanly
    resolved_names = {pkg["name"] for pkg in cargo_metadata.get("packages", [])}
    assert not (resolved_names & {"retour", "bindgen"})
    if not ci_rust_suite_already_verified():
        ws_test = run_cargo(repo_root, ["test", "--workspace"], timeout=300.0)
        assert ws_test.returncode == 0, (
            f"cargo test --workspace failed:\n"
            f"--- stdout ---\n{ws_test.stdout[-2000:]}\n"
            f"--- stderr ---\n{ws_test.stderr[-2000:]}"
        )

    # 3. Cross-platform: CI workflows wire dual-OS matrix, dumpbin, 4 WARP modes & secret-guarded docs deploy
    ci = load_workflow(repo_root / ".github" / "workflows" / "ci.yml")
    docs_wf = load_workflow(repo_root / ".github" / "workflows" / "docs.yml")
    assert ci.secrets_in_if_expressions() == [] and docs_wf.secrets_in_if_expressions() == []
    win_runs = "\n".join(
        s.run or ""
        for j in ci.jobs().values()
        for s in j.steps
        if s.effective_os_scope(j) == "windows"
    )
    assert "dumpbin" in win_runs.lower()
    for mode in ("hdr-resize", "hot-reload", "safe-mode", "seh-crash"):
        assert mode in win_runs

    # 4. Windows-only live execution across all 4 dummy-dx12-host modes
    if sys.platform == "win32":
        stage_fn = request.getfixturevalue("stage_dummy_dx12_runtime")
        staged = stage_fn(tmp_path / "s10_win32_run")

        for ok_mode in ("hdr-resize", "hot-reload", "safe-mode"):
            res = run_cmd(
                [staged["host_exe"], "--mode", ok_mode, "--mods-dir", staged["mods_dir"]],
                cwd=staged["run_dir"],
                timeout=90.0,
            )
            assert res.returncode == 0, f"dummy-dx12-host --mode {ok_mode} failed:\n{res.stderr}"

        # Stage ci_faulty_native + faulty-plugin DLL under plugins/ for seh-crash mode
        faulty_dll_name = staged["faulty_dll"].name
        faulty_mod = write_mod(
            staged["mods_dir"],
            "ci_faulty_native",
            manifest=make_manifest(
                "ci_faulty_native",
                schema=manifest_schema,
                tiers={"plugins": [f"plugins/{faulty_dll_name}"]},
            ),
        )
        plugins_dir = faulty_mod / "plugins"
        plugins_dir.mkdir(parents=True, exist_ok=True)
        shutil.copy2(staged["faulty_dll"], plugins_dir / faulty_dll_name)

        crash_res = run_cmd(
            [staged["host_exe"], "--mode", "seh-crash", "--mods-dir", staged["mods_dir"]],
            cwd=staged["run_dir"],
            timeout=60.0,
        )
        assert crash_res.returncode != 0

        zips = sorted((staged["mods_dir"] / "_runtime" / "crash_reports").glob("crash_report_*.zip"))
        assert zips, "Expected crash_report_*.zip from --mode seh-crash"
        with zipfile.ZipFile(zips[-1], "r") as zf:
            assert zf.testzip() is None
            by_base = {PurePosixPath(n.replace("\\", "/")).name: n for n in zf.namelist()}
            assert by_base.get("crash.dmp") and zf.read(by_base["crash.dmp"]).startswith(b"MDMP")
            attr = json.loads(zf.read(by_base["attribution.json"]).decode("utf-8"))
            assert "ci_faulty_native" in json.dumps(attr) and "FX-E405" in json.dumps(attr)
            assert "load_order.json" in by_base or "fablex_load_order.json" in by_base
            for extra in ("mod_graph.json", "domains.json", "environment.json", "recent_logs.jsonl"):
                assert extra in by_base
