"""Tier 1 — Area 09: MO2 Python Companion Suite (``mo2-plugin/``)."""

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
    find_tool,
    make_fxcs_cosave_bytes,
    make_manifest,
    make_mock_mo2_tree,
    run_cmd,
    write_mod,
)


def _init_game_plugin(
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


@pytest.mark.tier1
def test_t1_09_01_game_plugin_metadata_and_data_directory(
    repo_root: Path, fake_mobase: Mo2ShimEnvironment, tmp_path: Path
) -> None:
    tree = make_mock_mo2_tree(tmp_path)
    game, _org = _init_game_plugin(repo_root, fake_mobase, tree)

    assert game.binaryName().lower() == "fable.exe"
    data_dir = game.dataDirectory()
    assert Path(data_dir.absolutePath()).name == "FableExtMods" or data_dir.path().endswith(
        "FableExtMods"
    ), f"Expected dataDirectory FableExtMods, got {data_dir.path()!r}"
    assert "fable" in game.gameName().lower()

    short_names = {
        str(game.gameShortName()).lower(),
        str(game.gameNexusName()).lower(),
        *(str(n).lower() for n in game.validShortNames()),
    }
    assert "fable" in short_names and "fable2027" in short_names, (
        f"Expected 'fable' and 'fable2027' covered by short/nexus names, got {short_names!r}"
    )
    assert str(game.steamAPPId()).strip(), "Expected non-empty steamAPPId()"


@pytest.mark.tier1
def test_t1_09_02_mod_data_checker_valid_and_fix_unwrap(
    repo_root: Path, fake_mobase: Mo2ShimEnvironment, tmp_path: Path
) -> None:
    tree = make_mock_mo2_tree(tmp_path)
    game, org = _init_game_plugin(repo_root, fake_mobase, tree)
    mobase = fake_mobase.mobase

    checker = find_game_feature(game, org, mobase.ModDataChecker)
    assert checker is not None, "game_fable.py must register a ModDataChecker feature"

    valid_root = build_file_tree(["oakvale_eco/manifest.json", "oakvale_eco/config.defaults.toml"])
    assert checker.dataLooksValid(valid_root) == mobase.ModDataChecker.VALID

    valid_fomod = build_file_tree(["fomod/ModuleConfig.xml", "fomod/info.xml"])
    assert checker.dataLooksValid(valid_fomod) == mobase.ModDataChecker.VALID

    wrapped = build_file_tree(
        [
            "FableExtMods/oakvale_eco/manifest.json",
            "FableExtMods/oakvale_eco/config.defaults.toml",
        ]
    )
    assert checker.dataLooksValid(wrapped) == mobase.ModDataChecker.FIXABLE
    fixed = checker.fix(wrapped)
    assert fixed is not None
    assert checker.dataLooksValid(fixed) == mobase.ModDataChecker.VALID
    assert fixed.exists("oakvale_eco/manifest.json")


@pytest.mark.tier1
def test_t1_09_03_local_savegames_and_cosave_sidecar(
    repo_root: Path, fake_mobase: Mo2ShimEnvironment, tmp_path: Path
) -> None:
    tree = make_mock_mo2_tree(tmp_path)
    game, org = _init_game_plugin(repo_root, fake_mobase, tree)
    mobase = fake_mobase.mobase
    qdir_cls = fake_mobase.modules["PyQt6.QtCore"].QDir

    local_saves = find_game_feature(game, org, mobase.LocalSavegames)
    assert local_saves is not None, "game_fable.py must register a LocalSavegames feature"

    profile_saves = tree["mo2_saves"]
    mappings = local_saves.mappings(qdir_cls(profile_saves))
    assert mappings, "LocalSavegames.mappings() returned empty list"
    assert any(getattr(m, "is_directory", False) for m in mappings), (
        "Expected at least one directory Mapping for per-profile save isolation"
    )

    # Seed native save(s) respecting plugin-declared GameSaveExtension plus fallbacks + .fablex sidecar
    declared_ext = str(getattr(game, "GameSaveExtension", "") or "").lstrip(".")
    exts = [e for e in dict.fromkeys([declared_ext, "sav", "fablesave"]) if e]
    for idx, ext in enumerate(exts):
        stem = f"slot_{idx}"
        (profile_saves / f"{stem}.{ext}").write_bytes(b"SAVE_DATA_PAYLOAD")
        (profile_saves / f"{stem}.fablex").write_bytes(
            make_fxcs_cosave_bytes({"oakvale_eco:gold": b"500"})
        )

    listed = game.listSaves(qdir_cls(profile_saves))
    assert listed, "game.listSaves() returned no saves"
    bundled_sidecar = any(
        any(Path(f).suffix.lower() == ".fablex" for f in save.allFiles())
        for save in listed
    )
    assert bundled_sidecar, (
        "Expected ISaveGame.allFiles() to bundle matching <stem>.fablex co-save sidecar"
    )


@pytest.mark.tier1
def test_t1_09_04_mo2_sync_writes_schema_valid_load_order_to_overwrite(
    repo_root: Path,
    fake_mobase: Mo2ShimEnvironment,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
    load_order_schema: dict[str, Any],
) -> None:
    tree = make_mock_mo2_tree(tmp_path)
    mod_a_dir = tree["mo2_mods"] / "Mod Alpha"
    mod_b_dir = tree["mo2_mods"] / "Mod Beta"
    write_mod(mod_a_dir, "mod_alpha", manifest=make_manifest("mod_alpha", schema=manifest_schema))
    write_mod(mod_b_dir, "mod_beta", manifest=make_manifest("mod_beta", schema=manifest_schema))

    mods = [
        FakeModInterface("Mod Beta", mod_b_dir, priority=0),
        FakeModInterface("Mod Alpha", mod_a_dir, priority=1),
    ]
    _game, org = _init_game_plugin(repo_root, fake_mobase, tree, mods=mods)

    sync_plugins = fake_mobase.load_plugins(repo_root / "mo2-plugin" / "fablex_mo2_sync.py")
    assert sync_plugins
    sync = sync_plugins[0]
    org.register_plugin_defaults(sync)
    assert sync.init(org) is True

    results = org.trigger_about_to_run("Fable.exe")
    assert results and all(results)

    overwrite_lo = tree["mo2_overwrite"] / "fablex_load_order.json"
    assert overwrite_lo.is_file(), f"fablex_mo2_sync did not write {overwrite_lo}"
    # Must NEVER pollute <game_dir> directly (USVFS Steam guard)
    assert not (tree["game_dir"] / "fablex_load_order.json").exists()
    assert not (tree["fable_ext_mods"] / "fablex_load_order.json").exists()

    payload = json.loads(overwrite_lo.read_text(encoding="utf-8"))
    assert_valid(payload, load_order_schema, "mo2-sync-load-order")
    assert payload["generated_by"] == "mo2"
    enabled_mods = [m for m in payload["mods"] if m.get("enabled", True)]
    assert [m["mod_id"] for m in enabled_mods] == ["mod_beta", "mod_alpha"]
    priorities = [m["priority"] for m in enabled_mods]
    assert priorities == sorted(priorities)
    for entry in enabled_mods:
        if entry.get("real_path"):
            assert Path(entry["real_path"]).exists()


@pytest.mark.tier1
def test_t1_09_05_live_sync_to_fablex_check_to_diagnose_pipeline(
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

    mod_a_stage = tree["mo2_mods"] / "Mod A"
    mod_b_stage = tree["mo2_mods"] / "Mod B"
    write_mod(mod_a_stage, "mod_alpha", manifest=make_manifest("mod_alpha", schema=manifest_schema))
    write_mod(mod_b_stage, "mod_beta", manifest=make_manifest("mod_beta", schema=manifest_schema))

    mods = [
        FakeModInterface("Mod A", mod_a_stage, priority=0),
        FakeModInterface("Mod B", mod_b_stage, priority=1),
    ]
    _game, org = _init_game_plugin(repo_root, fake_mobase, tree, mods=mods)

    sync = fake_mobase.load_plugins(repo_root / "mo2-plugin" / "fablex_mo2_sync.py")[0]
    org.register_plugin_defaults(sync)
    assert sync.init(org) is True
    org.trigger_about_to_run("Fable.exe")

    # Project virtualized USVFS view into FableExtMods/ after verifying Overwrite isolation
    shutil.copytree(mod_a_stage / "mod_alpha", tree["fable_ext_mods"] / "mod_alpha")
    shutil.copytree(mod_b_stage / "mod_beta", tree["fable_ext_mods"] / "mod_beta")
    shutil.copy2(
        tree["mo2_overwrite"] / "fablex_load_order.json",
        tree["fable_ext_mods"] / "fablex_load_order.json",
    )

    diag = fake_mobase.load_plugins(repo_root / "mo2-plugin" / "fablex_diagnose.py")[0]
    mobase = fake_mobase.mobase
    assert isinstance(diag, mobase.IPlugin)
    assert isinstance(diag, mobase.IPluginDiagnose)
    org.register_plugin_defaults(diag)
    assert diag.init(org) is True

    # This tree stages mods but not the runtime (no version.dll / fablex_core.dll), so the
    # real `fablex doctor` must report the install and nothing about the mods themselves.
    install_only = [diag.shortDescription(k) for k in diag.activeProblems()]
    assert install_only and all(s.startswith("FableExt install: ") for s in install_only), install_only
    assert any("version.dll" in s for s in install_only), install_only

    org.setPluginSetting(diag.name(), "run_install_doctor", False)
    problems = diag.activeProblems()
    assert problems == [], (
        f"Expected 0 active problems on clean staged mods, got: "
        f"{[(k, diag.shortDescription(k)) for k in problems]}"
    )


@pytest.mark.tier1
def test_t1_09_06_mo2_plugin_internal_pytest_ruff_mypy_gates(repo_root: Path) -> None:
    mo2_dir = repo_root / "mo2-plugin"
    assert mo2_dir.is_dir(), f"Missing {mo2_dir}"

    pytest_bin = find_tool("pytest")
    ruff_bin = find_tool("ruff")
    mypy_bin = find_tool("mypy")
    assert pytest_bin, "pytest binary not found"
    assert ruff_bin, "ruff binary not found"
    assert mypy_bin, "mypy binary not found"

    p_res = run_cmd([pytest_bin, mo2_dir / "tests", "-v"], cwd=repo_root, timeout=120.0)
    assert p_res.returncode == 0, f"pytest mo2-plugin/tests failed:\n{p_res.stdout}\n{p_res.stderr}"
    assert "passed" in p_res.stdout

    r_res = run_cmd([ruff_bin, "check", mo2_dir], cwd=repo_root, timeout=60.0)
    assert r_res.returncode == 0, f"ruff check mo2-plugin failed:\n{r_res.stdout}\n{r_res.stderr}"

    m_res = run_cmd([mypy_bin, mo2_dir], cwd=repo_root, timeout=120.0)
    assert m_res.returncode == 0, f"mypy mo2-plugin failed:\n{m_res.stdout}\n{m_res.stderr}"
