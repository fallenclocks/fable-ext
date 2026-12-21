"""Tests for reproducible release packaging, CycloneDX SBOM generation, PE VERSIONINFO
inspection, and Ed25519 ID table signing verification.
"""

from __future__ import annotations

import base64
import hashlib
import importlib.util
import json
import os
import shutil
import struct
import subprocess
import sys
import zipfile
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]


def _load_script(name: str, rel_path: str):
    spec = importlib.util.spec_from_file_location(name, ROOT / rel_path)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


det_zip = _load_script("deterministic_zip", "scripts/release/deterministic_zip.py")
gen_sbom = _load_script("generate_sbom", "scripts/release/generate_sbom.py")
pe_check = _load_script("check_pe_imports_sc", "scripts/release/check_pe_imports.py")


def _synthetic_pe64(*, with_rt_version: bool) -> bytes:
    """Build a minimal valid PE32+ image with an optional RT_VERSION (type 16) resource."""
    buf = bytearray(0x400)
    buf[0:2] = b"MZ"
    pe_off = 0x80
    struct.pack_into("<I", buf, 0x3C, pe_off)
    buf[pe_off : pe_off + 4] = b"PE\0\0"
    struct.pack_into("<H", buf, pe_off + 4, 0x8664)  # AMD64
    struct.pack_into("<H", buf, pe_off + 6, 1)  # NumberOfSections
    opt_size = 240
    struct.pack_into("<H", buf, pe_off + 20, opt_size)
    opt_off = pe_off + 24
    struct.pack_into("<H", buf, opt_off, 0x20B)  # PE32+
    struct.pack_into("<I", buf, opt_off + 108, 16)  # NumberOfRvaAndSizes

    rsrc_rva = 0x2000
    rsrc_raw = 0x200
    rsrc_size = 0x40
    if with_rt_version:
        # DataDirectory[2] = Resource Table
        struct.pack_into("<II", buf, opt_off + 112 + 2 * 8, rsrc_rva, rsrc_size)
        # IMAGE_RESOURCE_DIRECTORY: 0 named entries, 1 ID entry (RT_VERSION = 16)
        struct.pack_into("<HH", buf, rsrc_raw + 12, 0, 1)
        struct.pack_into("<II", buf, rsrc_raw + 16, 16, 0x8000_0020)

    # Single .rsrc section header at opt_off + opt_size
    sec_off = opt_off + opt_size
    buf[sec_off : sec_off + 8] = b".rsrc\x00\x00\x00"
    struct.pack_into("<IIII", buf, sec_off + 8, rsrc_size, rsrc_rva, rsrc_size, rsrc_raw)
    return bytes(buf)


def test_deterministic_zip_is_bit_for_bit_reproducible(tmp_path: Path) -> None:
    src = tmp_path / "stage"
    (src / "sub").mkdir(parents=True)
    (src / "b.txt").write_text("beta\n", encoding="utf-8")
    (src / "sub" / "a.txt").write_text("alpha\n", encoding="utf-8")
    (src / "__pycache__").mkdir()
    (src / "__pycache__" / "junk.pyc").write_bytes(b"\x00\x01")
    extra = tmp_path / "LICENSE"
    extra.write_text("GPL-3.0-or-later\n", encoding="utf-8")

    # Mutate mtimes so naive zip tools would emit different archives.
    os.utime(src / "b.txt", (1_700_000_000, 1_700_000_000))
    zip1 = tmp_path / "out1.zip"
    det_zip.build_deterministic_zip(
        zip1,
        src,
        prefix="pkg",
        extra_files=[(extra, "LICENSE")],
        exclude_names={"__pycache__"},
    )

    os.utime(src / "b.txt", (1_750_000_000, 1_750_000_000))
    zip2 = tmp_path / "out2.zip"
    det_zip.build_deterministic_zip(
        zip2,
        src,
        prefix="pkg",
        extra_files=[(extra, "LICENSE")],
        exclude_names={"__pycache__"},
    )

    assert hashlib.sha256(zip1.read_bytes()).hexdigest() == hashlib.sha256(zip2.read_bytes()).hexdigest()
    with zipfile.ZipFile(zip1) as zf:
        names = zf.namelist()
        assert names == ["LICENSE", "pkg/b.txt", "pkg/sub/a.txt"]
        for info in zf.infolist():
            assert info.date_time == det_zip.DEFAULT_TIMESTAMP


def test_generate_sbom_emits_deterministic_cyclonedx_1_5(tmp_path: Path) -> None:
    fake_meta = {
        "workspace_members": ["path+file:///repo/crates/fablex-abi#0.1.0"],
        "packages": [
            {
                "id": "registry+https://github.com/rust-lang/crates.io-index#serde@1.0.219",
                "name": "serde",
                "version": "1.0.219",
                "license": "MIT OR Apache-2.0",
                "repository": "https://github.com/serde-rs/serde",
                "source": "registry+https://github.com/rust-lang/crates.io-index",
            },
            {
                "id": "path+file:///repo/crates/fablex-abi#0.1.0",
                "name": "fablex-abi",
                "version": "0.1.0",
                "license": "MIT",
                "repository": "https://github.com/fallenclocks/fable-ext",
                "source": None,
            },
        ],
        "resolve": {
            "nodes": [
                {
                    "id": "path+file:///repo/crates/fablex-abi#0.1.0",
                    "dependencies": [
                        "registry+https://github.com/rust-lang/crates.io-index#serde@1.0.219"
                    ],
                },
                {
                    "id": "registry+https://github.com/rust-lang/crates.io-index#serde@1.0.219",
                    "dependencies": [],
                },
            ]
        },
    }
    meta_file = tmp_path / "meta.json"
    meta_file.write_text(json.dumps(fake_meta), encoding="utf-8")
    out_file = tmp_path / "fable-ext-v0.1.0-sbom.cdx.json"

    rc = gen_sbom.main(["--metadata-json", str(meta_file), "--tag", "v0.1.0", "--out", str(out_file)])
    assert rc == 0
    doc = json.loads(out_file.read_text(encoding="utf-8"))
    assert doc["bomFormat"] == "CycloneDX"
    assert doc["specVersion"] == "1.5"
    assert [c["name"] for c in doc["components"]] == ["fablex-abi", "serde"]
    assert doc["components"][0]["group"] == "fable-ext"
    assert "/repo/" not in out_file.read_text(encoding="utf-8")


def test_pe64_has_version_info_detects_rt_version(tmp_path: Path) -> None:
    with_ver = _synthetic_pe64(with_rt_version=True)
    without_ver = _synthetic_pe64(with_rt_version=False)
    assert pe_check.pe64_has_version_info(with_ver) is True
    assert pe_check.pe64_has_version_info(without_ver) is False

    ok_path = tmp_path / "with_ver.dll"
    bad_path = tmp_path / "without_ver.dll"
    ok_path.write_bytes(with_ver)
    bad_path.write_bytes(without_ver)
    assert pe_check.main(["--require-versioninfo", str(ok_path)]) == 0
    assert pe_check.main(["--require-versioninfo", str(bad_path)]) == 1


def test_openssl_ed25519_signs_and_fablex_verifies_id_table(tmp_path: Path) -> None:
    if shutil.which("openssl") is None:
        pytest.skip("openssl CLI not available")

    fablex_bin = ROOT / "target" / "debug" / ("fablex.exe" if os.name == "nt" else "fablex")
    if not fablex_bin.is_file():
        subprocess.run(["cargo", "build", "-p", "fablex-cli"], cwd=ROOT, check=True)

    key_pem = tmp_path / "test_ed25519.pem"
    subprocess.run(
        ["openssl", "genpkey", "-algorithm", "ED25519", "-out", str(key_pem)],
        check=True,
        capture_output=True,
    )
    pub_der = subprocess.run(
        ["openssl", "pkey", "-in", str(key_pem), "-pubout", "-outform", "DER"],
        check=True,
        capture_output=True,
    ).stdout
    pub_hex = pub_der[-32:].hex()

    table_path = tmp_path / "fablex-ids.json"
    table_path.write_bytes((ROOT / "data" / "addrlib" / "fablex-ids.json").read_bytes())

    sig_raw = subprocess.run(
        ["openssl", "pkeyutl", "-sign", "-rawin", "-inkey", str(key_pem), "-in", str(table_path)],
        check=True,
        capture_output=True,
    ).stdout
    sig_path = tmp_path / "fablex-ids.json.sig"
    sig_path.write_text(base64.b64encode(sig_raw).decode("ascii") + "\n", encoding="utf-8")

    ok = subprocess.run(
        [
            str(fablex_bin),
            "addrlib",
            "verify-sig",
            "--table",
            str(table_path),
            "--pubkey",
            pub_hex,
            "--json",
        ],
        check=False,
        capture_output=True,
        text=True,
    )
    assert ok.returncode == 0, ok.stderr + ok.stdout
    payload = json.loads(ok.stdout)
    assert payload["ok"] is True
    assert payload["status"] == "verified"
    assert payload["key_fingerprint"] == pub_hex[:16]

    # Tamper with table -> must fail verification
    table_path.write_bytes(table_path.read_bytes() + b" ")
    bad = subprocess.run(
        [
            str(fablex_bin),
            "addrlib",
            "verify-sig",
            "--table",
            str(table_path),
            "--pubkey",
            pub_hex,
            "--json",
        ],
        check=False,
        capture_output=True,
        text=True,
    )
    assert bad.returncode != 0
    bad_payload = json.loads(bad.stdout)
    assert bad_payload["ok"] is False
    assert bad_payload["status"] == "invalid"
