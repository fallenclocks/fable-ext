"""Unit tests for ``mo2-plugin/fablex_mo2_sync.py``."""

from __future__ import annotations

import importlib
import json
from pathlib import Path
from typing import Any


def _write_manifest(mod_root: Path, mod_id: str, raw: str | None = None) -> Path:
    sub = mod_root / mod_id
    sub.mkdir(parents=True, exist_ok=True)
    if raw is not None:
        (sub / "manifest.json").write_text(raw, encoding="utf-8")
    else:
        payload = {
            "schema_version": 1,
            "mod_id": mod_id,
            "name": mod_id.title(),
            "version": "1.0.0",
            "abi_version": "0.2",
        }
        (sub / "manifest.json").write_text(json.dumps(payload), encoding="utf-8")
    return sub


def _setup_sync(
    mo2_env: dict[str, Any],
    tmp_path: Path,
    mods: list[Any] | None = None,
    *,
    profile_name: str = "Default",
) -> tuple[Any, Any, dict[str, Path]]:
    game_dir = tmp_path / "Game"
    mods_dir = tmp_path / "MO2" / "mods"
    overwrite_dir = tmp_path / "MO2" / "overwrite"
    for d in (game_dir, game_dir / "FableExtMods", mods_dir, overwrite_dir):
        d.mkdir(parents=True, exist_ok=True)

    game_mod = importlib.import_module("game_fable")
    game = game_mod.createPlugin()
    game.setGamePath(str(game_dir))

    org = mo2_env["FakeOrganizer"](
        game_dir=game_dir,
        mods_path=mods_dir,
        overwrite_path=overwrite_dir,
        profile_name=profile_name,
        managed_game=game,
        mods=mods or [],
    )
    game.init(org)

    sync_mod = importlib.import_module("fablex_mo2_sync")
    sync = sync_mod.createPlugin()
    org.register_defaults(sync)
    assert sync.init(org) is True
    return (
        sync,
        org,
        {
            "game_dir": game_dir,
            "fable_ext_mods": game_dir / "FableExtMods",
            "mods_dir": mods_dir,
            "overwrite_dir": overwrite_dir,
        },
    )


def test_sync_writes_schema_valid_load_order_to_overwrite_only(
    mo2_env: dict[str, Any], tmp_path: Path
) -> None:
    sync_mod = importlib.import_module("fablex_mo2_sync")
    mods_base = tmp_path / "MO2" / "mods"
    sub_b = _write_manifest(mods_base / "Beta Display", "mod_beta")
    sub_a = _write_manifest(mods_base / "Alpha Display", "mod_alpha")

    fake_mod_cls = mo2_env["FakeModInterface"]
    mods = [
        fake_mod_cls("Alpha Display", mods_base / "Alpha Display", priority=2),
        fake_mod_cls("Beta Display", mods_base / "Beta Display", priority=0),
    ]
    sync, org, dirs = _setup_sync(mo2_env, tmp_path, mods=mods, profile_name="Heroic")
    assert sync.isActive() is True

    assert all(org.trigger_about_to_run("Fable.exe"))
    out_file = dirs["overwrite_dir"] / "fablex_load_order.json"
    assert out_file.is_file()
    assert not (dirs["game_dir"] / "fablex_load_order.json").exists()
    assert not (dirs["fable_ext_mods"] / "fablex_load_order.json").exists()

    payload = json.loads(out_file.read_text(encoding="utf-8"))
    assert sync_mod.validate_load_order_payload(payload) == []
    assert payload["schema_version"] == 1
    assert payload["generated_by"] == "mo2"
    assert payload["profile"] == "Heroic"
    assert Path(payload["game_root"]) == dirs["game_dir"].resolve()
    assert [m["mod_id"] for m in payload["mods"]] == ["mod_beta", "mod_alpha"]
    assert [m["priority"] for m in payload["mods"]] == [0, 1]
    assert Path(payload["mods"][0]["real_path"]) == sub_b.resolve()
    assert Path(payload["mods"][1]["real_path"]) == sub_a.resolve()
    assert payload["mods"][0]["staging_dir"] == "mod_beta"
    assert payload["mods"][0]["source_mod_name"] == "Beta Display"


def test_sync_skips_disabled_separators_foreign_corrupt_and_dedups(
    mo2_env: dict[str, Any], tmp_path: Path
) -> None:
    sync_mod = importlib.import_module("fablex_mo2_sync")
    mods_base = tmp_path / "MO2" / "mods"
    _write_manifest(mods_base / "Mod One", "mod_one")
    _write_manifest(mods_base / "Mod Disabled", "mod_disabled")
    _write_manifest(mods_base / "Mod Corrupt", "mod_corrupt", raw="{broken")
    _write_manifest(mods_base / "Mod Duplicate", "mod_one")
    sep_dir = mods_base / "Core_separator"
    sep_dir.mkdir(parents=True)

    fake_mod_cls = mo2_env["FakeModInterface"]
    mod_state = mo2_env["ModState"]
    mods = [
        fake_mod_cls("Core_separator", sep_dir, priority=0, is_separator=True),
        fake_mod_cls("Mod One", mods_base / "Mod One", priority=1),
        fake_mod_cls(
            "Mod Disabled",
            mods_base / "Mod Disabled",
            priority=2,
            state=mod_state.EXISTS,
        ),
        fake_mod_cls("Mod Corrupt", mods_base / "Mod Corrupt", priority=3),
        fake_mod_cls("Mod Duplicate", mods_base / "Mod Duplicate", priority=4),
        fake_mod_cls("Foreign", sep_dir, priority=5, is_foreign=True),
        fake_mod_cls("Backup", sep_dir, priority=6, is_backup=True),
        fake_mod_cls("Overwrite", sep_dir, priority=7, is_overwrite=True),
    ]
    sync, org, dirs = _setup_sync(mo2_env, tmp_path, mods=mods)
    assert all(org.trigger_about_to_run("Fable.exe"))

    payload = json.loads((dirs["overwrite_dir"] / "fablex_load_order.json").read_text(encoding="utf-8"))
    assert sync_mod.validate_load_order_payload(payload) == []
    # Default include_disabled_mods=True preserves unchecked mods with enabled=False so their
    # co-save data survives across saves (#286).
    by_id = {m["mod_id"]: m for m in payload["mods"]}
    assert set(by_id) == {"mod_one", "mod_disabled"}
    assert by_id["mod_one"]["enabled"] is True
    assert by_id["mod_one"]["source_mod_name"] == "Mod Duplicate"
    assert by_id["mod_disabled"]["enabled"] is False

    # Verify include_disabled_mods=False & include_real_paths=False toggles
    org.set_setting(sync.name(), "include_disabled_mods", False)
    org.set_setting(sync.name(), "include_real_paths", False)
    assert all(org.trigger_about_to_run("Fable.exe"))
    payload2 = json.loads(
        (dirs["overwrite_dir"] / "fablex_load_order.json").read_text(encoding="utf-8")
    )
    assert sync_mod.validate_load_order_payload(payload2) == []
    assert len(payload2["mods"]) == 1
    assert payload2["mods"][0]["mod_id"] == "mod_one"
    assert "real_path" not in payload2["mods"][0]


def test_sync_empty_mods_and_validator_rejects_bad_payloads(
    mo2_env: dict[str, Any], tmp_path: Path
) -> None:
    sync_mod = importlib.import_module("fablex_mo2_sync")
    _sync, org, dirs = _setup_sync(mo2_env, tmp_path, mods=[])
    assert all(org.trigger_about_to_run("Fable.exe"))

    payload = json.loads((dirs["overwrite_dir"] / "fablex_load_order.json").read_text(encoding="utf-8"))
    assert payload["mods"] == []
    assert sync_mod.validate_load_order_payload(payload) == []

    bad_payload = {
        "schema_version": 2,
        "generated_by": "unknown",
        "generated_at": "not-a-timestamp",
        "extra_key": True,
        "mods": [
            {
                "mod_id": "_bad_id",
                "enabled": "yes",
                "priority": -1,
                "staging_dir": "../escape",
            }
        ],
    }
    errors = sync_mod.validate_load_order_payload(bad_payload)
    assert len(errors) >= 6


def _write_nexus_manifest(mod_root: Path, mod_id: str, nexus_id: Any, version: str = "1.4.2") -> None:
    payload = {
        "schema_version": 1,
        "mod_id": mod_id,
        "name": mod_id,
        "version": version,
        "abi_version": "0.2",
        "nexus_mod_id": nexus_id,
    }
    _write_manifest(mod_root, mod_id, json.dumps(payload))


def test_fills_nexus_id_for_manually_installed_mods_only(
    mo2_env: dict[str, Any], tmp_path: Path
) -> None:
    mods_base = tmp_path / "MO2" / "mods"
    _write_nexus_manifest(mods_base / "Manual", "manual_mod", 4321)
    _write_nexus_manifest(mods_base / "From Nexus", "nexus_mod", 4321)
    _write_nexus_manifest(mods_base / "Bad Id", "bad_mod", "4321")
    _write_manifest(mods_base / "No Id", "plain_mod")

    fake = mo2_env["FakeModInterface"]
    manual = fake("Manual", mods_base / "Manual")
    from_nexus = fake("From Nexus", mods_base / "From Nexus")
    from_nexus.setNexusID(999)
    from_nexus.setGameName("fable2027")
    bad = fake("Bad Id", mods_base / "Bad Id")
    plain = fake("No Id", mods_base / "No Id")
    sync, _org, _dirs = _setup_sync(mo2_env, tmp_path, mods=[manual, from_nexus, bad, plain])

    assert sync.fill_all_nexus_info() == ["Manual"]
    assert manual.nexusId() == 4321
    assert manual.gameName() == "fable2027"
    assert manual.version().canonicalString() == "1.4.2"
    # What MO2 got from Nexus is never overwritten.
    assert from_nexus.nexusId() == 999
    assert bad.nexusId() == 0
    assert plain.nexusId() == 0
    # A second pass changes nothing.
    assert sync.fill_all_nexus_info() == []


def test_fills_nexus_id_on_install_and_respects_setting(
    mo2_env: dict[str, Any], tmp_path: Path
) -> None:
    mods_base = tmp_path / "MO2" / "mods"
    _write_nexus_manifest(mods_base / "New", "new_mod", 77)
    fake = mo2_env["FakeModInterface"]
    sync, org, _dirs = _setup_sync(mo2_env, tmp_path, mods=[])
    callbacks = org.modList().installed_callbacks
    assert len(callbacks) == 1

    off = fake("New", mods_base / "New")
    org.set_setting(sync.name(), "fill_nexus_ids", False)
    callbacks[0](off)
    assert off.nexusId() == 0

    org.set_setting(sync.name(), "fill_nexus_ids", True)
    on = fake("New", mods_base / "New")
    callbacks[0](on)
    assert on.nexusId() == 77
