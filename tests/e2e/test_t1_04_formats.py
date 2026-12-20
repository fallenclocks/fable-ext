"""Tier 1 — Area 04: ForzaTech Binary & SQLite Formats (``forzatech-formats``)."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest

from _helpers import (
    assert_no_errors,
    assert_no_rust_panic,
    make_forzatech_lzx_zip,
    make_manifest,
    make_sqlite_slt,
    make_standard_zip,
    run_cargo_test_crate,
    run_fablex,
    run_fablex_check_json,
    write_mod,
)


@pytest.mark.tier1
def test_inspect_sqlite_slt_schema_dump(fablex_bin: Path, tmp_path: Path) -> None:
    slt = make_sqlite_slt(
        tmp_path / "economy.slt",
        tables={
            "Items": [
                ("id", "INTEGER PRIMARY KEY"),
                ("name", "TEXT NOT NULL"),
                ("base_price", "REAL"),
            ],
            "Shops": [
                ("shop_id", "INTEGER PRIMARY KEY"),
                ("markup", "REAL"),
            ],
        },
    )
    res = run_fablex(fablex_bin, ["inspect", slt], cwd=tmp_path)
    assert_no_rust_panic(res)
    assert res.returncode == 0, f"fablex inspect on valid SQLite .slt failed:\n{res.stderr}"
    assert "Items" in res.stdout and "Shops" in res.stdout, (
        f"Expected SQLite table names Items & Shops in inspect output:\n{res.stdout}"
    )


@pytest.mark.tier1
def test_inspect_sqlite_slt_json_output(fablex_bin: Path, tmp_path: Path) -> None:
    slt = make_sqlite_slt(
        tmp_path / "economy.slt",
        tables={
            "Items": [("id", "INTEGER PRIMARY KEY"), ("base_price", "REAL")],
            "Shops": [("shop_id", "INTEGER PRIMARY KEY"), ("markup", "REAL")],
        },
    )
    res = run_fablex(fablex_bin, ["inspect", slt, "--json"], cwd=tmp_path)
    assert_no_rust_panic(res)
    assert res.returncode == 0, f"fablex inspect --json on SQLite .slt failed:\n{res.stderr}"
    data = res.parse_json()
    dumped = json.dumps(data)
    assert "Items" in dumped and "Shops" in dumped


@pytest.mark.tier1
def test_inspect_standard_zip_archive(fablex_bin: Path, tmp_path: Path) -> None:
    zpath = make_standard_zip(
        tmp_path / "assets_pack.zip",
        {
            "Media/Data/items.txt": b"iron_sword=10\n",
            "Media/Models/hero.dat": b"\x01\x02\x03\x04",
        },
    )
    res = run_fablex(fablex_bin, ["inspect", zpath, "--json"], cwd=tmp_path)
    assert_no_rust_panic(res)
    assert res.returncode == 0, f"fablex inspect --json on standard .zip failed:\n{res.stderr}"
    dumped = json.dumps(res.parse_json())
    assert "Media/Data/items.txt" in dumped
    assert "Media/Models/hero.dat" in dumped


@pytest.mark.tier1
def test_inspect_forzatech_lzx_method21_zip(fablex_bin: Path, tmp_path: Path) -> None:
    lzx_zip = make_forzatech_lzx_zip(
        tmp_path / "archive_a.zip",
        entry_name="Media/Data/payload.bin",
        payload=b"\xaa" * 64,
        method=21,
    )
    res = run_fablex(fablex_bin, ["inspect", "archive_a.zip", "--json"], cwd=tmp_path)
    assert_no_rust_panic(res)
    assert res.returncode == 0, f"fablex inspect failed on LZX method 21 .zip:\n{res.stderr}"
    dumped = json.dumps(res.parse_json()).lower()
    cleaned = (
        dumped.replace(str(lzx_zip).lower(), "")
        .replace(str(tmp_path).lower(), "")
        .replace(lzx_zip.name.lower(), "")
    )
    assert "payload.bin" in cleaned
    assert "21" in cleaned or "lzx" in cleaned, (
        f"Expected method 21 / LZX detection in inspect output:\n{dumped}"
    )


@pytest.mark.tier1
@pytest.mark.serial_e2e
def test_forzatech_formats_crate_suite_passes(repo_root: Path) -> None:
    _res, passed = run_cargo_test_crate(repo_root, "forzatech-formats")
    assert passed >= 6, (
        f"Expected >= 6 passing tests in forzatech-formats across binary/SQLite formats, got {passed}"
    )


@pytest.mark.tier1
def test_check_accepts_valid_slt_and_zip_in_mod_assets(
    fablex_bin: Path,
    tmp_mods_dir: Path,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
) -> None:
    slt_bytes = make_sqlite_slt(tmp_path / "gamedb.slt").read_bytes()
    zip_bytes = make_standard_zip(
        tmp_path / "pack.zip", {"Media/Data/info.txt": b"ok"}
    ).read_bytes()

    write_mod(
        tmp_mods_dir,
        "valid_assets_mod",
        manifest=make_manifest("valid_assets_mod", schema=manifest_schema),
        assets={
            "Media/Data/gamedb.slt": slt_bytes,
            "Media/Data/pack.zip": zip_bytes,
        },
    )
    res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert res.returncode == 0, f"Unexpected check error on valid assets:\n{report}"
    assert_no_errors(report)
