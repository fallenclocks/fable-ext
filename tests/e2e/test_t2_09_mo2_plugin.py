"""Tier 2 — Area 09: MO2 Companion Suite Edge Cases, Resilience & Live Error Surfacing."""

from __future__ import annotations

import json
import os
import shutil
import sys
from pathlib import Path
from typing import Any

import pytest

from _helpers import (
    FakeModInterface,
    FakeOrganizer,
    Mo2ShimEnvironment,
    assert_valid,
    build_file_tree,
    find_game_feature,
    make_manifest,
    make_mock_crash_report_zip,
    make_mock_mo2_tree,
    write_mod,
)


def _setup_game_and_org(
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
    game = next(
        (p for p in plugins if isinstance(p, fake_mobase.mobase.IPluginGame)),
        plugins[0],
    )
    org.register_plugin_defaults(game)
    org.set_managed_game(game)
    game.setGamePath(str(tree["game_dir"]))
    assert game.init(org) is True
    return (game, org)


@pytest.mark.tier2
def test_t2_09_01_mod_data_checker_rejects_invalid_and_empty_archives(
    repo_root: Path, fake_mobase: Mo2ShimEnvironment, tmp_path: Path
) -> None:
    tree = make_mock_mo2_tree(tmp_path)
    game, org = _setup_game_and_org(repo_root, fake_mobase, tree)
    mobase = fake_mobase.mobase
    checker = find_game_feature(game, org, mobase.ModDataChecker)
    assert checker is not None

    for paths in ([], ["README.txt"], ["docs/notes.txt", "random/junk.bin"]):
        ft = build_file_tree(paths)
        assert checker.dataLooksValid(ft) == mobase.ModDataChecker.INVALID, (
            f"Expected INVALID for unrecognized layout {paths!r}"
        )


@pytest.mark.tier2
def test_t2_09_02_game_plugin_steam_discovery_resilient_without_winreg(
    repo_root: Path,
    fake_mobase: Mo2ShimEnvironment,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setenv("HOME", str(tmp_path / "no_home"))
    monkeypatch.setenv("ProgramFiles(x86)", str(tmp_path / "no_pf86"))
    monkeypatch.setenv("ProgramFiles", str(tmp_path / "no_pf"))

    tree = make_mock_mo2_tree(tmp_path)
    game, _org = _setup_game_and_org(repo_root, fake_mobase, tree)
    qdir_cls = fake_mobase.modules["PyQt6.QtCore"].QDir

    game.detectGame()
    assert isinstance(game.isInstalled(), bool)
    empty_dir = tmp_path / "empty_game_dir"
    empty_dir.mkdir()
    assert game.looksValid(qdir_cls(empty_dir)) is False

    forced = game.executableForcedLoads()
    assert isinstance(forced, list)


@pytest.mark.tier2
def test_t2_09_03_mo2_sync_edge_cases_empty_disabled_separators_corrupt_manifest(
    repo_root: Path,
    fake_mobase: Mo2ShimEnvironment,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
    load_order_schema: dict[str, Any],
) -> None:
    mobase = fake_mobase.mobase

    # (a) Empty mod list -> schema-valid empty load order
    tree_empty = make_mock_mo2_tree(tmp_path / "empty_case")
    _game_e, org_e = _setup_game_and_org(repo_root, fake_mobase, tree_empty, mods=[])
    sync_e = fake_mobase.load_plugins(repo_root / "mo2-plugin" / "fablex_mo2_sync.py")[0]
    org_e.register_plugin_defaults(sync_e)
    assert sync_e.init(org_e) is True
    assert all(org_e.trigger_about_to_run("Fable.exe"))
    lo_e = json.loads((tree_empty["mo2_overwrite"] / "fablex_load_order.json").read_text(encoding="utf-8"))
    assert_valid(lo_e, load_order_schema, "empty-mo2-sync")
    assert lo_e["mods"] == []

    # (b) Mixed active valid, disabled, separator, and corrupt manifest
    tree_mix = make_mock_mo2_tree(tmp_path / "mix_case")
    valid_dir = tree_mix["mo2_mods"] / "Valid Mod"
    disabled_dir = tree_mix["mo2_mods"] / "Disabled Mod"
    sep_dir = tree_mix["mo2_mods"] / "Visuals_separator"
    corrupt_dir = tree_mix["mo2_mods"] / "Broken Mod"
    sep_dir.mkdir(parents=True)

    write_mod(valid_dir, "valid_mod", manifest=make_manifest("valid_mod", schema=manifest_schema))
    write_mod(disabled_dir, "disabled_mod", manifest=make_manifest("disabled_mod", schema=manifest_schema))
    write_mod(corrupt_dir, "broken_mod", manifest_raw="{not-valid-json")

    mods = [
        FakeModInterface("Visuals_separator", sep_dir, priority=0, is_separator=True),
        FakeModInterface("Valid Mod", valid_dir, priority=1, state=mobase.ModState.EXISTS | mobase.ModState.ACTIVE),
        FakeModInterface("Disabled Mod", disabled_dir, priority=2, state=mobase.ModState.EXISTS),
        FakeModInterface("Broken Mod", corrupt_dir, priority=3, state=mobase.ModState.EXISTS | mobase.ModState.ACTIVE),
    ]
    _game_m, org_m = _setup_game_and_org(repo_root, fake_mobase, tree_mix, mods=mods)
    sync_m = fake_mobase.load_plugins(repo_root / "mo2-plugin" / "fablex_mo2_sync.py")[0]
    org_m.register_plugin_defaults(sync_m)
    assert sync_m.init(org_m) is True
    assert all(org_m.trigger_about_to_run("Fable.exe"))

    lo_m_path = tree_mix["mo2_overwrite"] / "fablex_load_order.json"
    assert lo_m_path.is_file()
    assert not (tree_mix["game_dir"] / "fablex_load_order.json").exists()
    lo_m = json.loads(lo_m_path.read_text(encoding="utf-8"))
    assert_valid(lo_m, load_order_schema, "mixed-mo2-sync")
    enabled_ids = [m["mod_id"] for m in lo_m["mods"] if m.get("enabled", True)]
    assert "valid_mod" in enabled_ids
    assert "disabled_mod" not in enabled_ids


@pytest.mark.tier2
def test_t2_09_04_diagnose_missing_fablex_binary_resilience(
    repo_root: Path,
    fake_mobase: Mo2ShimEnvironment,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    empty_path_dir = tmp_path / "empty_bin"
    empty_path_dir.mkdir()
    monkeypatch.setenv("PATH", str(empty_path_dir))
    monkeypatch.delenv("FABLEX_BIN", raising=False)

    tree = make_mock_mo2_tree(tmp_path)
    mod_stage = tree["mo2_mods"] / "Healthy Mod"
    write_mod(mod_stage, "healthy_mod", manifest=make_manifest("healthy_mod", schema=manifest_schema))
    shutil.copytree(mod_stage / "healthy_mod", tree["fable_ext_mods"] / "healthy_mod")

    _game, org = _setup_game_and_org(
        repo_root,
        fake_mobase,
        tree,
        mods=[FakeModInterface("Healthy Mod", mod_stage, priority=0)],
    )

    diag = fake_mobase.load_plugins(repo_root / "mo2-plugin" / "fablex_diagnose.py")[0]
    org.register_plugin_defaults(diag)
    assert diag.init(org) is True

    problems = diag.activeProblems()
    assert len(problems) >= 1, "Expected diagnostic problem when fablex CLI binary is absent"
    combined = "\n".join(
        f"{diag.shortDescription(k)}\n{diag.fullDescription(k)}" for k in problems
    ).lower()
    assert "fablex" in combined, f"Expected missing-CLI guidance mentioning 'fablex':\n{combined}"


@pytest.mark.tier2
def test_t2_09_05_diagnose_detects_recent_crash_report_zip(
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

    mod_stage = tree["mo2_mods"] / "Clean Mod"
    write_mod(mod_stage, "clean_mod", manifest=make_manifest("clean_mod", schema=manifest_schema))
    shutil.copytree(mod_stage / "clean_mod", tree["fable_ext_mods"] / "clean_mod")

    # Place crash bundle under both FableExtMods/_runtime/crash_reports and Overwrite/_runtime/crash_reports
    crash_name = "crash_report_20270218_120000.zip"
    make_mock_crash_report_zip(
        tree["crash_reports"] / crash_name,
        mod_id="ci_faulty_native",
        error_code="FX-E405",
    )
    make_mock_crash_report_zip(
        tree["mo2_overwrite"] / "_runtime" / "crash_reports" / crash_name,
        mod_id="ci_faulty_native",
        error_code="FX-E405",
    )

    _game, org = _setup_game_and_org(
        repo_root,
        fake_mobase,
        tree,
        mods=[FakeModInterface("Clean Mod", mod_stage, priority=0)],
    )
    diag = fake_mobase.load_plugins(repo_root / "mo2-plugin" / "fablex_diagnose.py")[0]
    org.register_plugin_defaults(diag)
    assert diag.init(org) is True

    problems = diag.activeProblems()
    assert len(problems) >= 1, "Expected fablex_diagnose to surface recent crash_report_*.zip"
    combined = "\n".join(
        f"{diag.shortDescription(k)}\n{diag.fullDescription(k)}" for k in problems
    )
    assert any(
        tok in combined.lower() for tok in ("crash_report", "crash", "ci_faulty_native", "fx-e405")
    ), f"Expected crash report attribution in diagnose output:\n{combined}"


@pytest.mark.tier2
def test_t2_09_06_diagnose_surfaces_fx_e_errors_from_live_fablex_check(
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

    mod_a_stage = tree["mo2_mods"] / "Cycle A"
    mod_b_stage = tree["mo2_mods"] / "Cycle B"
    write_mod(
        mod_a_stage,
        "mod_a",
        manifest=make_manifest("mod_a", schema=manifest_schema, dependencies={"mod_b": "^1.0"}),
    )
    write_mod(
        mod_b_stage,
        "mod_b",
        manifest=make_manifest("mod_b", schema=manifest_schema, dependencies={"mod_a": "^1.0"}),
    )

    mods = [
        FakeModInterface("Cycle A", mod_a_stage, priority=0),
        FakeModInterface("Cycle B", mod_b_stage, priority=1),
    ]
    _game, org = _setup_game_and_org(repo_root, fake_mobase, tree, mods=mods)

    sync = fake_mobase.load_plugins(repo_root / "mo2-plugin" / "fablex_mo2_sync.py")[0]
    org.register_plugin_defaults(sync)
    assert sync.init(org) is True
    org.trigger_about_to_run("Fable.exe")

    shutil.copytree(mod_a_stage / "mod_a", tree["fable_ext_mods"] / "mod_a")
    shutil.copytree(mod_b_stage / "mod_b", tree["fable_ext_mods"] / "mod_b")
    shutil.copy2(
        tree["mo2_overwrite"] / "fablex_load_order.json",
        tree["fable_ext_mods"] / "fablex_load_order.json",
    )

    diag = fake_mobase.load_plugins(repo_root / "mo2-plugin" / "fablex_diagnose.py")[0]
    org.register_plugin_defaults(diag)
    assert diag.init(org) is True

    problems = diag.activeProblems()
    assert len(problems) >= 1, "Expected fablex_diagnose to surface FX-E104 dependency cycle"
    combined = "\n".join(
        f"{diag.shortDescription(k)}\n{diag.fullDescription(k)}" for k in problems
    )
    assert "FX-E104" in combined, f"Expected FX-E104 in diagnose descriptions:\n{combined}"
    assert "mod_a" in combined and "mod_b" in combined
