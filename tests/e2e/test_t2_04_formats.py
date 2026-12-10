"""Tier 2 — Area 04: Corrupt, Truncated, Empty & Encrypted ForzaTech Formats (``FX-E203``, Clean-IP)."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest

from _helpers import (
    assert_has_diagnostic,
    assert_no_rust_panic,
    make_corrupt_modelbin,
    make_encrypted_slt,
    make_forzatech_lzx_zip,
    make_manifest,
    make_sqlite_slt,
    make_standard_zip,
    run_fablex,
    run_fablex_check_json,
    write_mod,
)

ALL_FORZATECH_EXTENSIONS: tuple[str, ...] = (
    ".modelbin",
    ".swatchbin",
    ".pb",
    ".materialbin",
    ".shaderbin",
    ".bxml",
    ".str",
    ".zip",
    ".minizip",
    ".slt",
)


_CLI_FAILURE_MARKERS: tuple[str, ...] = (
    "no such file",
    "cannot find",
    "cannot open",
    "unexpected argument",
    "unrecognized subcommand",
    "usage:",
)


@pytest.mark.tier2
def test_inspect_encrypted_tfit_slt_clean_detection(fablex_bin: Path, tmp_path: Path) -> None:
    enc_slt = make_encrypted_slt(tmp_path / "fixture_a.slt", size=256)
    res = run_fablex(fablex_bin, ["inspect", "fixture_a.slt"], cwd=tmp_path)
    assert_no_rust_panic(res)
    combined = f"{res.stdout}\n{res.stderr}".lower()
    for err_tok in _CLI_FAILURE_MARKERS:
        assert err_tok not in combined, (
            f"fablex inspect failed with CLI/IO error instead of parsing file:\n{combined[:1200]}"
        )
    cleaned = (
        combined.replace(str(enc_slt).lower(), "")
        .replace(str(tmp_path).lower(), "")
        .replace(enc_slt.name.lower(), "")
    )
    assert any(tok in cleaned for tok in ("encrypt", "tfit", "sqlite", "unsupported")), (
        f"Expected clean encrypted/non-SQLite .slt report, got:\n{combined[:1200]}"
    )


@pytest.mark.tier2
def test_inspect_forzatech_lzx_encrypted_method22_zip(fablex_bin: Path, tmp_path: Path) -> None:
    lzx22 = make_forzatech_lzx_zip(
        tmp_path / "fixture_b.zip",
        entry_name="Media/Data/payload.bin",
        payload=b"\x55" * 48,
        method=22,
    )
    res = run_fablex(fablex_bin, ["inspect", "fixture_b.zip"], cwd=tmp_path)
    assert_no_rust_panic(res)
    combined = f"{res.stdout}\n{res.stderr}".lower()
    for err_tok in _CLI_FAILURE_MARKERS:
        assert err_tok not in combined, (
            f"fablex inspect failed with CLI/IO error instead of parsing file:\n{combined[:1200]}"
        )
    cleaned = (
        combined.replace(str(lzx22).lower(), "")
        .replace(str(tmp_path).lower(), "")
        .replace(lzx22.name.lower(), "")
    )
    assert any(tok in cleaned for tok in ("22", "lzx", "encrypt")), (
        f"Expected method 22 / LZX / encrypted report, got:\n{combined[:1200]}"
    )


@pytest.mark.tier2
def test_check_emits_fx_e203_on_corrupt_forzatech_assets(
    fablex_bin: Path,
    tmp_mods_dir: Path,
    manifest_schema: dict[str, Any],
) -> None:
    write_mod(
        tmp_mods_dir,
        "corrupt_asset_mod",
        manifest=make_manifest("corrupt_asset_mod", schema=manifest_schema),
        assets={
            "Media/Models/bad.modelbin": make_corrupt_modelbin(),
            "Media/Textures/bad.swatchbin": b"JUNK_INVALID_SWATCH_0123456789AB",
        },
    )
    res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert_no_rust_panic(res)
    assert res.returncode != 0
    assert report["ok"] is False
    assert_has_diagnostic(
        report, "FX-E203", severity="error", mods_include=["corrupt_asset_mod"]
    )


@pytest.mark.tier2
def test_inspect_truncated_and_empty_all_formats_no_panic(
    fablex_bin: Path, tmp_path: Path
) -> None:
    failures: list[str] = []
    for ext in ALL_FORZATECH_EXTENSIONS:
        for label, payload in (("empty", b""), ("trunc3", b"bur")):
            fpath = tmp_path / f"sample_{label}{ext}"
            fpath.write_bytes(payload)
            res = run_fablex(fablex_bin, ["inspect", fpath], cwd=tmp_path)
            assert_no_rust_panic(res)
            if res.returncode == 0:
                failures.append(f"{fpath.name} unexpectedly exited 0")
    assert not failures, f"Truncated/empty ForzaTech files should fail cleanly: {failures}"


@pytest.mark.tier2
def test_inspect_empty_sqlite_slt_and_empty_zip_boundaries(
    fablex_bin: Path, tmp_path: Path
) -> None:
    empty_slt = make_sqlite_slt(tmp_path / "empty_tables.slt", tables={})
    res_slt = run_fablex(fablex_bin, ["inspect", empty_slt, "--json"], cwd=tmp_path)
    assert_no_rust_panic(res_slt)
    assert res_slt.returncode == 0, res_slt.stderr
    res_slt.parse_json()

    empty_zip = make_standard_zip(tmp_path / "empty.zip", {})
    res_zip = run_fablex(fablex_bin, ["inspect", empty_zip, "--json"], cwd=tmp_path)
    assert_no_rust_panic(res_zip)
    assert res_zip.returncode == 0, res_zip.stderr
    res_zip.parse_json()


@pytest.mark.tier2
def test_inspect_nonexistent_and_bad_grub_magic_modelbin(
    fablex_bin: Path, tmp_path: Path
) -> None:
    missing_res = run_fablex(
        fablex_bin, ["inspect", tmp_path / "does_not_exist.modelbin"], cwd=tmp_path
    )
    assert_no_rust_panic(missing_res)
    assert missing_res.returncode != 0
    assert (missing_res.stderr or missing_res.stdout).strip()

    trunc_grub = tmp_path / "trunc_grub.modelbin"
    trunc_grub.write_bytes(b"burG\x01")
    grub_res = run_fablex(fablex_bin, ["inspect", trunc_grub], cwd=tmp_path)
    assert_no_rust_panic(grub_res)
    assert grub_res.returncode != 0
    assert (grub_res.stderr or grub_res.stdout).strip()
