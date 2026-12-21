"""Unit tests for ``mo2-plugin/game_fable.py``."""

from __future__ import annotations

import hashlib
import importlib
import os
import sys
import zipfile
from pathlib import Path
from types import SimpleNamespace
from typing import Any, Self

import pytest  # type: ignore[import-not-found]


def _load_game_module() -> Any:
    return importlib.import_module("game_fable")


def _make_org(mo2_env: dict[str, Any], tmp_path: Path) -> tuple[Any, Any, Path]:
    game_dir = tmp_path / "SteamLibrary" / "steamapps" / "common" / "Fable"
    mods_dir = tmp_path / "MO2" / "mods"
    overwrite_dir = tmp_path / "MO2" / "overwrite"
    for d in (game_dir, mods_dir, overwrite_dir):
        d.mkdir(parents=True, exist_ok=True)
    (game_dir / "Fable.exe").write_bytes(b"MZ" + b"\x00" * 16)

    mod = _load_game_module()
    game = mod.createPlugin()
    org = mo2_env["FakeOrganizer"](
        game_dir=game_dir, mods_path=mods_dir, overwrite_path=overwrite_dir
    )
    org.register_defaults(game)
    org.set_managed_game(game)
    game.setGamePath(str(game_dir))
    assert game.init(org) is True
    return (game, org, game_dir)


def test_metadata_and_scoped_data_directory(
    mo2_env: dict[str, Any], tmp_path: Path
) -> None:
    game, _org, game_dir = _make_org(mo2_env, tmp_path)
    assert game.binaryName() == "Fable.exe"
    assert "fable" in game.gameName().lower()
    assert game.gameShortName().lower() == "fable"
    assert game.gameNexusName().lower() == "fable2027"
    assert {"fable", "fable2027"}.issubset({n.lower() for n in game.validShortNames()})
    assert game.steamAPPId().strip()

    data_dir = Path(game.dataDirectory().absolutePath())
    assert data_dir == (game_dir / "FableExtMods").resolve()
    assert game.looksValid(mo2_env["QDir"](game_dir)) is True

    empty = tmp_path / "empty"
    empty.mkdir()
    assert game.looksValid(mo2_env["QDir"](empty)) is False


def test_parse_libraryfolders_vdf_and_steam_discovery(
    mo2_env: dict[str, Any], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    mod = _load_game_module()
    steam_lib = tmp_path / "CustomSteamLib"
    steamapps = steam_lib / "steamapps"
    game_dir = steamapps / "common" / "Fable"
    game_dir.mkdir(parents=True)
    (game_dir / "Fable.exe").write_bytes(b"MZ")

    primary_steam = tmp_path / "Steam"
    (primary_steam / "steamapps").mkdir(parents=True)
    escaped = str(steam_lib).replace("\\", "\\\\")
    vdf_text = (
        '"libraryfolders"\n'
        "{\n"
        '  "0"\n'
        "  {\n"
        f'    "path" "{escaped}"\n'
        '    "apps"\n'
        "    {\n"
        '      "2769570" "100000"\n'
        "    }\n"
        "  }\n"
        "}\n"
    )
    (primary_steam / "steamapps" / "libraryfolders.vdf").write_text(
        vdf_text, encoding="utf-8"
    )

    parsed = mod.parse_libraryfolders_vdf(vdf_text)
    assert steam_lib in parsed

    monkeypatch.setenv("FABLE_STEAM_DIR", str(primary_steam))
    monkeypatch.delenv("STEAM_DIR", raising=False)
    monkeypatch.setenv("HOME", str(tmp_path / "no_home"))

    game = mod.createPlugin()
    game.detectGame()
    assert Path(game.gameDirectory().absolutePath()) == game_dir.resolve()


def test_steam_discovery_handles_acf_installdir(
    mo2_env: dict[str, Any], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _ = mo2_env
    mod = _load_game_module()
    steam_root = tmp_path / "SteamRoot"
    steamapps = steam_root / "steamapps"
    custom_dir = steamapps / "common" / "Fable_Custom_Folder"
    custom_dir.mkdir(parents=True)
    (custom_dir / "Fable.exe").write_bytes(b"MZ")
    (steamapps / "appmanifest_2769570.acf").write_text(
        '"AppState"\n{\n  "appid" "2769570"\n  "installdir" "Fable_Custom_Folder"\n}\n',
        encoding="utf-8",
    )

    monkeypatch.setenv("STEAM_DIR", str(steam_root))
    monkeypatch.delenv("FABLE_STEAM_DIR", raising=False)
    found = mod.discover_fable_steam_path("Fable.exe")
    assert found == custom_dir


def test_mod_data_checker_valid_fomod_fixable_and_invalid(
    mo2_env: dict[str, Any], tmp_path: Path
) -> None:
    game, _org, _game_dir = _make_org(mo2_env, tmp_path)
    mobase = mo2_env["mobase"]
    checker = game.feature(mobase.ModDataChecker)
    assert checker is not None
    build_tree = mo2_env["build_tree"]

    assert (
        checker.dataLooksValid(build_tree(["oakvale_eco/manifest.json"]))
        == mobase.ModDataChecker.VALID
    )
    assert (
        checker.dataLooksValid(build_tree(["fomod/ModuleConfig.xml", "fomod/info.xml"]))
        == mobase.ModDataChecker.VALID
    )

    wrapped = build_tree(
        [
            "FableExtMods/oakvale_eco/manifest.json",
            "FableExtMods/oakvale_eco/scripts/main.lua",
        ]
    )
    assert checker.dataLooksValid(wrapped) == mobase.ModDataChecker.FIXABLE
    fixed = checker.fix(wrapped)
    assert fixed is not None
    assert checker.dataLooksValid(fixed) == mobase.ModDataChecker.VALID
    assert fixed.exists("oakvale_eco/manifest.json")
    assert fixed.exists("oakvale_eco/scripts/main.lua")

    double_wrapped = build_tree(["ModArchive_v1/FableExtMods/my_mod/manifest.json"])
    assert checker.dataLooksValid(double_wrapped) == mobase.ModDataChecker.FIXABLE
    fixed_double = checker.fix(double_wrapped)
    assert fixed_double is not None
    assert checker.dataLooksValid(fixed_double) == mobase.ModDataChecker.VALID
    assert fixed_double.exists("my_mod/manifest.json")

    single_wrapper = build_tree(["ModArchive_v1/my_mod/manifest.json"])
    assert checker.dataLooksValid(single_wrapper) == mobase.ModDataChecker.FIXABLE
    fixed_single = checker.fix(single_wrapper)
    assert fixed_single is not None
    assert fixed_single.exists("my_mod/manifest.json")

    # The FableExt runtime zip: version.dll and friends go in the game root by hand, the
    # FableExtMods/ part installs as a mod.
    runtime = build_tree(
        [
            "version.dll",
            "INSTALL.txt",
            "fallback-winhttp/winhttp.dll",
            "FableExtMods/_bin/fablex_core.dll",
            "FableExtMods/_bin/fablex.exe",
            "FableExtMods/_bin/fablex-ids.bundled.json",
            "FableExtMods/_config/fablex.toml",
            "FableExtMods/Run-FableExt-Doctor.cmd",
            "FableExtMods/SHA256SUMS.txt",
        ]
    )
    assert checker.dataLooksValid(runtime) == mobase.ModDataChecker.FIXABLE
    fixed_runtime = checker.fix(runtime)
    assert fixed_runtime is not None
    assert checker.dataLooksValid(fixed_runtime) == mobase.ModDataChecker.VALID
    assert fixed_runtime.exists("_bin/fablex_core.dll")
    assert fixed_runtime.exists("_config/fablex.toml")
    # The bundled table keeps its own name, so a separate ID table never conflicts with it.
    assert fixed_runtime.exists("_bin/fablex-ids.bundled.json")
    assert not fixed_runtime.exists("_bin/fablex-ids.json")
    assert fixed_runtime.exists("Run-FableExt-Doctor.cmd")
    assert not fixed_runtime.exists("version.dll")
    assert not fixed_runtime.exists("INSTALL.txt")
    assert not fixed_runtime.exists("fallback-winhttp/winhttp.dll")

    # The separate ID table zip (fablex-ids-<build>.zip), installed after a game update.
    ids = build_tree(["FableExtMods/_bin/fablex-ids.json"])
    assert checker.dataLooksValid(ids) == mobase.ModDataChecker.FIXABLE
    fixed_ids = checker.fix(ids)
    assert fixed_ids is not None
    assert fixed_ids.exists("_bin/fablex-ids.json")
    assert (
        checker.dataLooksValid(build_tree(["_bin/fablex-ids.json"]))
        == mobase.ModDataChecker.VALID
    )

    for bad_paths in (
        [],
        ["README.txt"],
        ["docs/notes.txt"],
        ["FableExtMods/random/junk.bin"],
        ["FableExtMods/_runtime/logs/x.log"],
    ):
        assert (
            checker.dataLooksValid(build_tree(bad_paths))
            == mobase.ModDataChecker.INVALID
        )


def test_local_savegames_and_cosave_sidecar_isolation(
    mo2_env: dict[str, Any], tmp_path: Path
) -> None:
    game, _org, _game_dir = _make_org(mo2_env, tmp_path)
    mobase = mo2_env["mobase"]
    qdir_cls = mo2_env["QDir"]

    local_saves = game.feature(mobase.LocalSavegames)
    assert local_saves is not None
    profile_saves = tmp_path / "MO2" / "profiles" / "Default" / "saves"
    profile_saves.mkdir(parents=True)

    mappings = local_saves.mappings(qdir_cls(profile_saves))
    assert len(mappings) == 1
    assert mappings[0].is_directory is True
    assert mappings[0].source == str(profile_saves.resolve())
    assert local_saves.prepareProfile(mo2_env["FakeProfile"](local_saves=True)) is True
    assert (
        local_saves.prepareProfile(mo2_env["FakeProfile"](local_saves=False)) is False
    )

    (profile_saves / "slot_01.sav").write_bytes(b"SAV")
    (profile_saves / "slot_01.fablex").write_bytes(b"FXCS")
    (profile_saves / "slot_02.fablesave").write_bytes(b"SAV2")
    (profile_saves / "orphan.fablex").write_bytes(b"FXCS")

    listed = game.listSaves(qdir_cls(profile_saves))
    assert len(listed) == 2
    by_name = {Path(s.getFilepath()).name: s.allFiles() for s in listed}
    assert any(Path(p).name == "slot_01.fablex" for p in by_name["slot_01.sav"])
    assert by_name["slot_02.fablesave"] == [str(profile_saves / "slot_02.fablesave")]


def test_usvfs_steam_launch_guard(
    mo2_env: dict[str, Any], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.delenv("SteamAppId", raising=False)
    monkeypatch.delenv("SteamGameId", raising=False)

    game, org, game_dir = _make_org(mo2_env, tmp_path)
    assert game.executableForcedLoads() == []
    assert len(game.executables()) == 1

    # Non-game exe should not create steam_appid.txt
    assert all(org.trigger_about_to_run("fablex.exe"))
    assert not (game_dir / "steam_appid.txt").exists()

    # Launching Fable.exe creates steam_appid.txt and sets Steam env vars
    assert all(org.trigger_about_to_run("Fable.exe"))
    appid_txt = game_dir / "steam_appid.txt"
    assert appid_txt.is_file()
    assert appid_txt.read_text(encoding="utf-8").strip() == game.steamAPPId()
    assert os.environ.get("SteamAppId") == game.steamAPPId()
    assert os.environ.get("SteamGameId") == game.steamAPPId()


def test_data_checker_accepts_runtime_zip_with_example_toml_only(
    mo2_env: dict[str, Any],
) -> None:
    """Issue #288: DLL-only runtime zip ships _config/fablex.example.toml (no fablex.toml, no EXEs)."""
    from game_fable import FableModDataChecker

    checker = FableModDataChecker()
    mobase = mo2_env["mobase"]
    tree = mo2_env["build_tree"](
        [
            "version.dll",
            "INSTALL.txt",
            "fallback-winhttp/winhttp.dll",
            "FableExtMods/_bin/fablex_core.dll",
            "FableExtMods/_bin/fablex-ids.bundled.json",
            "FableExtMods/_config/fablex.example.toml",
            "FableExtMods/SHA256SUMS.txt",
        ]
    )
    assert checker.dataLooksValid(tree) == mobase.ModDataChecker.FIXABLE
    fixed = checker.fix(tree)
    assert fixed is not None
    assert checker.dataLooksValid(fixed) == mobase.ModDataChecker.VALID
    assert fixed.exists("_config/fablex.example.toml")
    assert not fixed.exists("_config/fablex.toml")
    assert not fixed.exists("version.dll")
    assert not fixed.exists("_bin/version.dll")

    # Optional Diagnostics & Crash Watcher zip installs as its own non-overlapping mod.
    diag = mo2_env["build_tree"](
        [
            "FableExtMods/_bin/fablex-crashwatch.exe",
            "FableExtMods/_bin/fablex.exe",
            "FableExtMods/Run-FableExt-Doctor.cmd",
            "FableExtMods/Start-FableExt-SafeMode.cmd",
            "FableExtMods/Create-Support-Bundle.cmd",
            "FableExtMods/DIAGNOSTICS.txt",
            "FableExtMods/SHA256SUMS-diagnostics.txt",
        ]
    )
    assert checker.dataLooksValid(diag) == mobase.ModDataChecker.FIXABLE
    fixed_diag = checker.fix(diag)
    assert fixed_diag is not None
    assert checker.dataLooksValid(fixed_diag) == mobase.ModDataChecker.VALID
    assert fixed_diag.exists("_bin/fablex-crashwatch.exe")
    assert fixed_diag.exists("_bin/fablex.exe")
    assert fixed_diag.exists("Run-FableExt-Doctor.cmd")
    assert fixed_diag.exists("SHA256SUMS-diagnostics.txt")


def test_configurable_settings_and_userdata_saves(
    mo2_env: dict[str, Any], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    game, org, game_dir = _make_org(mo2_env, tmp_path)
    # Custom Steam AppID + custom save extension via MO2 plugin settings
    org.set_setting(game.name(), "steam_app_id", "9998887")
    org.set_setting(game.name(), "save_extensions", "sav,fablesave,slot")
    assert game.steamAPPId() == "9998887"

    # Steam Cloud userdata/<uid>/<appid>/remote fallback when Documents/My Games/Fable/Saves is absent
    steam_root = tmp_path / "SteamCloudRoot"
    remote_saves = steam_root / "userdata" / "12345678" / "9998887" / "remote"
    remote_saves.mkdir(parents=True)
    (remote_saves / "autosave.slot").write_bytes(b"SLOTDATA")
    (remote_saves / "autosave.fablex").write_bytes(b"FXCS")
    monkeypatch.setenv("FABLE_STEAM_DIR", str(steam_root))

    resolved_saves = Path(game.savesDirectory().absolutePath())
    assert resolved_saves == remote_saves.resolve()
    saves = game.listSaves(game.savesDirectory())
    assert len(saves) == 1
    assert any(Path(f).name == "autosave.fablex" for f in saves[0].allFiles())

    assert not (game_dir / "version.dll").exists()
    assert all(org.trigger_about_to_run("Fable.exe"))
    assert not (game_dir / "version.dll").exists()
    assert (game_dir / "steam_appid.txt").read_text(
        encoding="utf-8"
    ).strip() == "9998887"


@pytest.mark.parametrize("legacy", [None, False, True, "yes"])
def test_launch_never_deploys_from_mod_priority(
    mo2_env: dict[str, Any], tmp_path: Path, legacy: object
) -> None:
    game, org, root = _make_org(mo2_env, tmp_path)
    org.set_setting(game.name(), "auto_deploy_proxy_dll", legacy)
    for order, label in enumerate(("Runtime", "Other")):
        mod = Path(org.modsPath()) / label
        (mod / "_bin").mkdir(parents=True)
        for path in (mod / "_bin/version.dll", mod / "version.dll"):
            path.write_bytes(label.encode())
        org._mod_list._mods[label] = mo2_env["FakeModInterface"](
            label, mod, priority=order
        )
    direct = root / "FableExtMods/_bin"
    direct.mkdir(parents=True)
    (direct / "version.dll").write_bytes(b"also unrelated")
    proxy = root / "version.dll"
    for initial in (None, b"manual proxy", b"Runtime", None):
        if initial is None:
            proxy.unlink(missing_ok=True)
        else:
            proxy.write_bytes(initial)
        assert all(org.trigger_about_to_run("Fable.exe"))
        assert (proxy.read_bytes() if proxy.exists() else None) == initial


def _runtime_zip(
    archive: Path, fault: str = "", *, payload: bytes = b"inert proxy fixture"
) -> None:
    digest = hashlib.sha256(payload).hexdigest()
    with zipfile.ZipFile(archive, "w") as bundle:
        proxy = zipfile.ZipInfo("version.dll" + ("\\" if fault == "directory" else ""))
        if fault == "symlink":
            proxy.external_attr = 0o120777 << 16
        if fault == "reparse":
            proxy.external_attr = 0x400
        bundle.writestr(proxy, b"tampered" if fault == "checksum" else payload)
        if fault == "stream":
            bundle.writestr("version.dll:other", b"fixture")
        if fault == "duplicates":
            bundle.writestr("VERSION.DLL", b"different")
        if fault == "unrelated":
            return
        for member in ("fablex_core.dll", "fablex-ids.bundled.json"):
            bundle.writestr(f"FableExtMods/_bin/{member}", b"fixture")
        bundle.writestr("FableExtMods/SHA256SUMS.txt", f"{digest}  version.dll\n")


@pytest.mark.parametrize(
    "case",
    [
        "install",
        "update",
        "cancel",
        "decline",
        "unrelated",
        "duplicates",
        "directory",
        "symlink",
        "reparse",
        "stream",
        "corrupt",
        "checksum",
        "existing",
        "fallback",
        "race",
        "failure",
        "stale",
        "invalid",
    ],
)
def test_proxy_installer_is_explicit_and_one_shot(
    mo2_env: dict[str, Any], tmp_path: Path, monkeypatch: pytest.MonkeyPatch, case: str
) -> None:
    game, org, root = _make_org(mo2_env, tmp_path)
    proxy = root / "version.dll"
    archive = tmp_path / "trusted runtime.zip"
    _runtime_zip(archive, case)
    if case == "corrupt":
        archive.write_bytes(
            archive.read_bytes().replace(b"inert proxy fixture", b"INERT proxy fixture")
        )
    if case == "invalid":
        archive.write_bytes(b"broken ZIP")
    if case == "existing":
        proxy.write_bytes(b"existing")
    if case == "fallback":
        (root / "winhttp.dll").write_bytes(b"fallback")
    calls: list[str] = []

    def choose(*args: Any) -> tuple[str, str]:
        calls.append("choose")
        return ("" if case == "cancel" else str(archive), "")

    def confirm(*args: Any) -> int:
        assert args[-1] == 2  # No is the default.
        assert str(archive) in args[2] and str(proxy) in args[2]
        calls.append("confirm")
        if case == "race":
            proxy.write_bytes(b"existing")
        return 2 if case == "decline" else 1

    def fail_link(*args: Any) -> None:
        raise OSError("hard links unavailable")

    if case == "failure":
        monkeypatch.setattr(os, "link", fail_link)
    widgets = SimpleNamespace(
        QFileDialog=SimpleNamespace(getOpenFileName=choose),
        QMessageBox=SimpleNamespace(
            StandardButton=SimpleNamespace(Yes=1, No=2),
            question=confirm,
            warning=lambda *args: calls.append("warning"),
        ),
    )
    monkeypatch.setitem(sys.modules, "PyQt6.QtWidgets", widgets)
    monkeypatch.setattr(
        org,
        "setPluginSetting",
        org.set_setting if case != "stale" else lambda *args: None,
        raising=False,
    )
    org.set_setting(game.name(), "install_proxy_once", True)
    assert all(org.trigger_about_to_run("other.exe"))
    assert not calls
    assert all(org.trigger_about_to_run("Fable.exe")) == (case in ("install", "update"))
    assert ("warning" in calls) == (
        case not in ("install", "update", "cancel", "decline")
    )
    if case in ("install", "update"):
        assert proxy.read_bytes() == b"inert proxy fixture"
        if case == "update":
            backup = proxy.rename(tmp_path / "previous.dll")
            archive = tmp_path / "updated runtime.zip"
            _runtime_zip(archive, payload=b"updated inert fixture")
            calls.clear()
            assert all(org.trigger_about_to_run("Fable.exe"))
            assert not calls and not proxy.exists()
            org.set_setting(game.name(), "install_proxy_once", True)
            assert all(org.trigger_about_to_run("Fable.exe"))
            assert calls == ["choose", "confirm"]
            assert proxy.read_bytes() == b"updated inert fixture"
            assert backup.read_bytes() == b"inert proxy fixture"
        proxy.unlink()
    elif case in ("race", "existing"):
        assert proxy.read_bytes() == b"existing"
        proxy.unlink()
    assert not proxy.exists() and not list(root.glob("*.tmp"))
    if case == "stale":
        assert calls == ["warning"]
    else:
        assert org.pluginSetting(game.name(), "install_proxy_once") is False
        calls.clear()
        assert all(org.trigger_about_to_run("Fable.exe"))
        assert not calls and not proxy.exists()


def test_runtime_zip_cannot_be_selected_via_link(
    mo2_env: dict[str, Any], tmp_path: Path
) -> None:
    mod = _load_game_module()
    archive = tmp_path / "runtime.zip"
    _runtime_zip(archive)
    linked = tmp_path / "linked.zip"
    try:
        linked.symlink_to(archive)
    except OSError:
        pytest.skip("symlinks unavailable")
    with pytest.raises(ValueError, match="Linked"):
        mod._runtime_proxy(linked)


def test_missing_dialogs_consume_install_request(
    mo2_env: dict[str, Any], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    game, org, root = _make_org(mo2_env, tmp_path)
    monkeypatch.setattr(org, "setPluginSetting", org.set_setting, raising=False)
    monkeypatch.setitem(sys.modules, "PyQt6.QtWidgets", None)
    org.set_setting(game.name(), "install_proxy_once", True)
    assert not all(org.trigger_about_to_run("Fable.exe"))
    assert org.pluginSetting(game.name(), "install_proxy_once") is False
    assert all(org.trigger_about_to_run("Fable.exe"))
    assert not (root / "version.dll").exists()


def test_partial_proxy_write_leaves_no_files(
    mo2_env: dict[str, Any], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    mod = _load_game_module()

    class PartialWrite:
        name = str(tmp_path / "partial.tmp")

        def __enter__(self) -> Self:
            return self

        def __exit__(self, *args: object) -> None:
            pass

        def write(self, payload: bytes) -> None:
            Path(self.name).write_bytes(payload[:1])
            raise OSError("disk full")

    monkeypatch.setattr(
        mod.tempfile, "NamedTemporaryFile", lambda **kwargs: PartialWrite()
    )
    with pytest.raises(OSError, match="disk full"):
        mod._publish_proxy(tmp_path / "version.dll", b"fixture")
    assert not (tmp_path / "version.dll").exists()
    assert not list(tmp_path.glob("*.tmp"))
