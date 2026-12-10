"""Tier 3 — Pairwise Interactions (Group 2): Lua × Codegen × ABI/SDK × MO2 Sync/Diagnose × Co-Save."""

from __future__ import annotations

import json
import os
import shutil
import sys
import zipfile
from pathlib import Path
from typing import Any

import pytest

from _helpers import (
    FakeModInterface,
    FakeOrganizer,
    Mo2ShimEnvironment,
    adapt_required_domains,
    assert_has_diagnostic,
    assert_no_errors,
    assert_valid,
    build_file_tree,
    compile_c_probe,
    extract_load_order_ids,
    find_game_feature,
    load_toml,
    make_fxcs_cosave_bytes,
    make_lua_script,
    make_manifest,
    make_mock_crash_report_zip,
    make_mock_mo2_tree,
    make_sqlite_slt,
    run_cargo_test_crate,
    run_fablex,
    run_fablex_check_json,
    write_mod,
)


def _init_mo2_game(
    repo_root: Path,
    fake_mobase: Mo2ShimEnvironment,
    tree: dict[str, Path],
    mods: list[FakeModInterface] | None = None,
) -> tuple[Any, FakeOrganizer]:
    org = FakeOrganizer(
        game_dir=tree["game_dir"],
        mods_path=tree["mo2_mods"],
        overwrite_path=tree["mo2_overwrite"],
        mods=mods or [],
    )
    plugins = fake_mobase.load_plugins(repo_root / "mo2-plugin" / "game_fable.py")
    game = next((p for p in plugins if isinstance(p, fake_mobase.mobase.IPluginGame)), plugins[0])
    org.register_plugin_defaults(game)
    org.set_managed_game(game)
    game.setGamePath(str(tree["game_dir"]))
    assert game.init(org) is True
    return (game, org)


@pytest.mark.tier3
def test_t3_codegen_check_validates_c_header_and_luals_stubs_together(
    repo_root: Path, fablex_bin: Path, tmp_path: Path
) -> None:
    res = run_fablex(fablex_bin, ["codegen", "--check"], cwd=repo_root)
    assert res.returncode == 0, res.stderr

    sdk_dir = repo_root / "sdk-types"
    c_probe = '#include "fablex_sdk.h"\n_Static_assert(FABLEX_ABI_MAJOR == 1, "abi");\n'
    cpp_probe = '#include "fablex_sdk.h"\nstatic_assert(FABLEX_ABI_MAJOR == 1, "abi");\n'
    assert compile_c_probe(c_probe, include_dirs=[sdk_dir], tmp_path=tmp_path, cpp=False).returncode == 0
    assert compile_c_probe(cpp_probe, include_dirs=[sdk_dir], tmp_path=tmp_path, cpp=True).returncode == 0

    lua_stubs = (sdk_dir / "fablex_api.lua").read_text(encoding="utf-8")
    assert "---@meta" in lua_stubs
    for ns in ("log", "mod", "cosave", "events", "hooks", "domains"):
        assert f"fablex.{ns}" in lua_stubs or f"---@field {ns}" in lua_stubs


@pytest.mark.tier3
def test_t3_six_rpg_domains_consistent_across_c_abi_schema_and_lua(
    repo_root: Path, manifest_schema: dict[str, Any]
) -> None:
    domains = ("character", "ui", "economy", "npc_social", "combat", "world")
    c_structs = (
        "FablexCharacterV0",
        "FablexUiV0",
        "FablexEconomyV0",
        "FablexNpcSocialV0",
        "FablexCombatV0",
        "FablexWorldV0",
    )

    # 1. manifest.schema.json accepts all 6 domains
    mf = make_manifest(
        "six_domain_parity",
        schema=manifest_schema,
        required_domains=adapt_required_domains(domains, manifest_schema),
    )
    assert_valid(mf, manifest_schema, "six-domains-manifest")

    # 2. sdk-types/fablex_sdk.h declares all 6 vtable structs + query_domain
    header = (repo_root / "sdk-types" / "fablex_sdk.h").read_text(encoding="utf-8")
    assert "query_domain" in header
    for st in c_structs:
        assert st in header, f"Missing {st} in fablex_sdk.h"

    # 3. sdk-types/fablex_api.lua declares all 6 domain entries
    lua_stubs = (repo_root / "sdk-types" / "fablex_api.lua").read_text(encoding="utf-8")
    for dom in domains:
        assert dom in lua_stubs, f"Missing domain {dom!r} in fablex_api.lua"


@pytest.mark.tier3
def test_t3_mo2_sync_emits_schema_valid_load_order_consumed_by_cli(
    repo_root: Path,
    fablex_bin: Path,
    fake_mobase: Mo2ShimEnvironment,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
    load_order_schema: dict[str, Any],
) -> None:
    tree = make_mock_mo2_tree(tmp_path)
    staged_specs = [("Mod Gamma", "mod_gamma", 0), ("Mod Alpha", "mod_alpha", 1), ("Mod Beta", "mod_beta", 2)]
    mo2_mods: list[FakeModInterface] = []

    for display_name, mod_id, prio in staged_specs:
        stage_dir = tree["mo2_mods"] / display_name
        write_mod(stage_dir, mod_id, manifest=make_manifest(mod_id, schema=manifest_schema))
        shutil.copytree(stage_dir / mod_id, tree["fable_ext_mods"] / mod_id)
        mo2_mods.append(FakeModInterface(display_name, stage_dir, priority=prio))

    _game, org = _init_mo2_game(repo_root, fake_mobase, tree, mods=mo2_mods)
    sync = fake_mobase.load_plugins(repo_root / "mo2-plugin" / "fablex_mo2_sync.py")[0]
    org.register_plugin_defaults(sync)
    assert sync.init(org) is True
    assert all(org.trigger_about_to_run("Fable.exe"))

    lo_path = tree["mo2_overwrite"] / "fablex_load_order.json"
    lo_doc = json.loads(lo_path.read_text(encoding="utf-8"))
    assert_valid(lo_doc, load_order_schema, "mo2-sync-to-cli")
    assert lo_doc["generated_by"] == "mo2"

    res, report = run_fablex_check_json(fablex_bin, tree["fable_ext_mods"], load_order=lo_path)
    assert res.returncode == 0
    assert_no_errors(report)
    assert extract_load_order_ids(report) == ["mod_gamma", "mod_alpha", "mod_beta"]


@pytest.mark.tier3
def test_t3_mo2_diagnose_surfaces_live_fablex_check_errors(
    repo_root: Path,
    fablex_bin: Path,
    fake_mobase: Mo2ShimEnvironment,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    tree = make_mock_mo2_tree(tmp_path)
    bin_dir = tree["fable_ext_mods"] / "_bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    exe_name = "fablex.exe" if sys.platform == "win32" else "fablex"
    shutil.copy2(fablex_bin, bin_dir / exe_name)
    monkeypatch.setenv("PATH", f"{bin_dir}{os.pathsep}{os.environ.get('PATH', '')}")

    slt_bytes = make_sqlite_slt(tmp_path / "shared.slt").read_bytes()
    s1 = tree["mo2_mods"] / "Excl A"
    s2 = tree["mo2_mods"] / "Excl B"
    write_mod(
        s1,
        "excl_a",
        manifest=make_manifest("excl_a", schema=manifest_schema, exclusive_paths=["Media/Data/shared.slt"]),
        assets={"Media/Data/shared.slt": slt_bytes},
    )
    write_mod(
        s2,
        "excl_b",
        manifest=make_manifest("excl_b", schema=manifest_schema),
        assets={"Media/Data/shared.slt": slt_bytes},
    )
    shutil.copytree(s1 / "excl_a", tree["fable_ext_mods"] / "excl_a")
    shutil.copytree(s2 / "excl_b", tree["fable_ext_mods"] / "excl_b")

    _game, org = _init_mo2_game(
        repo_root,
        fake_mobase,
        tree,
        mods=[
            FakeModInterface("Excl A", s1, priority=0),
            FakeModInterface("Excl B", s2, priority=1),
        ],
    )
    diag = fake_mobase.load_plugins(repo_root / "mo2-plugin" / "fablex_diagnose.py")[0]
    org.register_plugin_defaults(diag)
    assert diag.init(org) is True

    problems = diag.activeProblems()
    assert problems
    combined = "\n".join(f"{diag.shortDescription(k)}\n{diag.fullDescription(k)}" for k in problems)
    assert "FX-E209" in combined
    assert "excl_a" in combined and "excl_b" in combined


@pytest.mark.tier3
def test_t3_mo2_diagnose_combines_check_diagnostics_and_crash_zip(
    repo_root: Path,
    fablex_bin: Path,
    fake_mobase: Mo2ShimEnvironment,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    tree = make_mock_mo2_tree(tmp_path)
    bin_dir = tree["fable_ext_mods"] / "_bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    exe_name = "fablex.exe" if sys.platform == "win32" else "fablex"
    shutil.copy2(fablex_bin, bin_dir / exe_name)
    monkeypatch.setenv("PATH", f"{bin_dir}{os.pathsep}{os.environ.get('PATH', '')}")

    # Stage a Lua syntax error (FX-E401) AND a recent crash_report_*.zip (FX-E405)
    s1 = tree["mo2_mods"] / "Bad Lua"
    write_mod(
        s1,
        "bad_lua_mod",
        manifest=make_manifest("bad_lua_mod", schema=manifest_schema),
        scripts={"bad.lua": make_lua_script("syntax_error")},
    )
    shutil.copytree(s1 / "bad_lua_mod", tree["fable_ext_mods"] / "bad_lua_mod")

    crash_name = "crash_report_20261209_120000.zip"
    make_mock_crash_report_zip(tree["crash_reports"] / crash_name, mod_id="ci_faulty_native", error_code="FX-E405")
    make_mock_crash_report_zip(
        tree["mo2_overwrite"] / "_runtime" / "crash_reports" / crash_name,
        mod_id="ci_faulty_native",
        error_code="FX-E405",
    )

    _game, org = _init_mo2_game(
        repo_root, fake_mobase, tree, mods=[FakeModInterface("Bad Lua", s1, priority=0)]
    )
    diag = fake_mobase.load_plugins(repo_root / "mo2-plugin" / "fablex_diagnose.py")[0]
    org.register_plugin_defaults(diag)
    assert diag.init(org) is True

    problems = diag.activeProblems()
    assert len(problems) >= 2, f"Expected both check error and crash zip problems, got {problems}"
    combined = "\n".join(f"{diag.shortDescription(k)}\n{diag.fullDescription(k)}" for k in problems)
    assert "FX-E401" in combined
    assert any(tok in combined.lower() for tok in ("crash", "ci_faulty_native", "fx-e405"))


@pytest.mark.tier3
def test_t3_fablex_pack_output_accepted_by_mo2_mod_data_checker(
    repo_root: Path,
    fablex_bin: Path,
    fake_mobase: Mo2ShimEnvironment,
    tmp_path: Path,
) -> None:
    mods_src = tmp_path / "src_mods"
    mods_src.mkdir()
    assert run_fablex(fablex_bin, ["new", "packed_mod", "--tier", "asset", "--dir", mods_src]).returncode == 0

    std_zip = tmp_path / "std.zip"
    fomod_zip = tmp_path / "fomod.zip"
    assert run_fablex(fablex_bin, ["pack", mods_src / "packed_mod", "--out", std_zip]).returncode == 0
    assert run_fablex(fablex_bin, ["pack", mods_src / "packed_mod", "--fomod", "--out", fomod_zip]).returncode == 0

    tree = make_mock_mo2_tree(tmp_path / "mo2")
    game, org = _init_mo2_game(repo_root, fake_mobase, tree)
    mobase = fake_mobase.mobase
    checker = find_game_feature(game, org, mobase.ModDataChecker)
    assert checker is not None

    for zpath in (std_zip, fomod_zip):
        with zipfile.ZipFile(zpath, "r") as zf:
            ft = build_file_tree(zf.namelist())
        assert checker.dataLooksValid(ft) == mobase.ModDataChecker.VALID, (
            f"MO2 ModDataChecker rejected packed archive {zpath.name}"
        )

    wrapped = build_file_tree(["FableExtMods/packed_mod/manifest.json"])
    assert checker.dataLooksValid(wrapped) == mobase.ModDataChecker.FIXABLE
    fixed = checker.fix(wrapped)
    assert fixed is not None and fixed.exists("packed_mod/manifest.json")


@pytest.mark.tier3
def test_t3_lua_syntax_check_in_cli_pairs_with_script_sandbox_and_quotas(
    repo_root: Path,
    fablex_bin: Path,
    tmp_mods_dir: Path,
    manifest_schema: dict[str, Any],
) -> None:
    mod_dir = write_mod(
        tmp_mods_dir,
        "lua_pair_mod",
        manifest=make_manifest("lua_pair_mod", schema=manifest_schema),
        scripts={"main.lua": make_lua_script("syntax_error")},
    )
    res_bad, rep_bad = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert res_bad.returncode != 0
    assert_has_diagnostic(rep_bad, "FX-E401", severity="error", mods_include=["lua_pair_mod"])

    (mod_dir / "scripts" / "main.lua").write_text(make_lua_script("valid"), encoding="utf-8")
    res_ok, rep_ok = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert res_ok.returncode == 0
    assert_no_errors(rep_ok)

    _res, passed = run_cargo_test_crate(repo_root, "fablex-script")
    assert passed >= 5


@pytest.mark.tier3
def test_t3_cosave_sidecar_contract_aligned_with_mo2_save_isolation(
    repo_root: Path, fake_mobase: Mo2ShimEnvironment, tmp_path: Path
) -> None:
    tree = make_mock_mo2_tree(tmp_path)
    game, _org = _init_mo2_game(repo_root, fake_mobase, tree)
    qdir_cls = fake_mobase.modules["PyQt6.QtCore"].QDir

    declared_ext = str(getattr(game, "GameSaveExtension", "") or "").lstrip(".")
    exts = [e for e in dict.fromkeys([declared_ext, "sav", "fablesave"]) if e]
    for idx, ext in enumerate(exts):
        stem = f"hero_slot_{idx}"
        (tree["mo2_saves"] / f"{stem}.{ext}").write_bytes(b"VANILLA_SAVE")
        (tree["mo2_saves"] / f"{stem}.fablex").write_bytes(
            make_fxcs_cosave_bytes({"oakvale_eco:guild_gold": b"9999"})
        )

    saves = game.listSaves(qdir_cls(tree["mo2_saves"]))
    assert saves
    assert any(
        any(Path(fp).suffix.lower() == ".fablex" for fp in sv.allFiles())
        for sv in saves
    ), "MO2 save helper must bundle matching .fablex co-save sidecar"

    _res, passed = run_cargo_test_crate(repo_root, "fablex-sdk")
    assert passed >= 3


@pytest.mark.tier3
def test_t3_layered_config_defaults_vs_overwrite_and_mo2_data_dir(
    repo_root: Path,
    fablex_bin: Path,
    fake_mobase: Mo2ShimEnvironment,
    tmp_path: Path,
) -> None:
    tree = make_mock_mo2_tree(tmp_path)
    game, _org = _init_mo2_game(repo_root, fake_mobase, tree)
    assert Path(game.dataDirectory().absolutePath()).name == "FableExtMods"

    mods_dir = tree["fable_ext_mods"]
    assert run_fablex(fablex_bin, ["new", "cfg_pair_mod", "--tier", "script", "--dir", mods_dir]).returncode == 0
    defaults_path = mods_dir / "cfg_pair_mod" / "config.defaults.toml"
    assert defaults_path.is_file()
    parsed = load_toml(defaults_path)
    assert isinstance(parsed, dict)

    _res, passed = run_cargo_test_crate(repo_root, "fablex-sdk")
    assert passed >= 3
