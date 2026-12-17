"""Tests for the release asset check (scripts/release/verify_release.py, issues #67, #275, #278, #288).

Builds small fake release folders: no network, no Windows, no real binaries.
"""

from __future__ import annotations

import hashlib
import importlib.util
import io
import struct
import sys
import tarfile
import zipfile
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
_spec = importlib.util.spec_from_file_location("verify_release", ROOT / "scripts/release/verify_release.py")
assert _spec and _spec.loader
vr = importlib.util.module_from_spec(_spec)
sys.modules["verify_release"] = vr
_spec.loader.exec_module(vr)

TAG = "v0.1.0-rc.1"


def fake_pe(
    machine: int = 0x8664,
    salt: bytes = b"",
    *,
    imports: list[str] | None = None,
    pdb_guid: bytes | None = None,
    pdb_age: int = 1,
    pdb_name: str = "test.pdb",
) -> bytes:
    """Build a minimal valid PE32+ image with optional Import and RSDS Debug directories."""
    if machine != 0x8664:
        data = bytearray(0x80)
        data[:2] = b"MZ"
        struct.pack_into("<I", data, 0x3C, 0x40)
        data[0x40:0x44] = b"PE\0\0"
        struct.pack_into("<H", data, 0x44, machine)
        return bytes(data) + salt

    if pdb_guid is None:
        pdb_guid = hashlib.sha256(b"guid:" + salt + pdb_name.encode()).digest()[:16]

    pe_off = 0x40
    opt_off = pe_off + 24
    opt_size = 0xF0  # Standard PE32+ optional header with 16 data directories
    sec_off = opt_off + opt_size
    raw_ptr = 0x200
    vaddr = 0x1000

    # Build .rdata payload: import descriptors + DLL names + debug directory + RSDS record
    rdata = bytearray()
    imp_rva = 0
    imp_size = 0
    dll_names = imports if imports is not None else ["KERNEL32.dll"]
    if dll_names:
        imp_rva = vaddr + len(rdata)
        desc_table_len = (len(dll_names) + 1) * 20
        imp_size = desc_table_len
        name_rvas: list[int] = []
        strings = bytearray()
        for dll in dll_names:
            name_rvas.append(imp_rva + desc_table_len + len(strings))
            strings.extend(dll.encode("ascii") + b"\x00")
        for nrva in name_rvas:
            rdata.extend(struct.pack("<IIIII", 0, 0, 0, nrva, 0))
        rdata.extend(b"\x00" * 20)
        rdata.extend(strings)
        while len(rdata) % 4:
            rdata.append(0)

    dbg_rva = vaddr + len(rdata)
    dbg_size = 28
    rsds = b"RSDS" + pdb_guid + struct.pack("<I", pdb_age) + pdb_name.encode("utf-8") + b"\x00"
    rsds_rva = dbg_rva + dbg_size
    rsds_raw_ptr = raw_ptr + len(rdata) + dbg_size
    rdata.extend(
        struct.pack(
            "<IIHHIIII",
            0,  # Characteristics
            0,  # TimeDateStamp
            0,  # MajorVersion
            0,  # MinorVersion
            2,  # IMAGE_DEBUG_TYPE_CODEVIEW
            len(rsds),
            rsds_rva,
            rsds_raw_ptr,
        )
    )
    rdata.extend(rsds)
    rdata.extend(salt)

    buf = bytearray(raw_ptr + len(rdata))
    buf[:2] = b"MZ"
    struct.pack_into("<I", buf, 0x3C, pe_off)
    buf[pe_off : pe_off + 4] = b"PE\x00\x00"
    # COFF header: Machine, NumberOfSections=1, SizeOfOptionalHeader=0xF0
    struct.pack_into("<HHIIIHH", buf, pe_off + 4, machine, 1, 0, 0, 0, opt_size, 0x22)
    # Optional header: PE32+ magic, NumberOfRvaAndSizes=16
    struct.pack_into("<H", buf, opt_off, 0x20B)
    struct.pack_into("<I", buf, opt_off + 108, 16)
    # DataDirectory[1] = Import Table
    struct.pack_into("<II", buf, opt_off + 112 + 8, imp_rva, imp_size)
    # DataDirectory[6] = Debug Directory
    struct.pack_into("<II", buf, opt_off + 112 + 6 * 8, dbg_rva, dbg_size)
    # Section header ".rdata"
    buf[sec_off : sec_off + 6] = b".rdata"
    struct.pack_into("<IIII", buf, sec_off + 8, len(rdata), vaddr, len(rdata), raw_ptr)
    buf[raw_ptr : raw_ptr + len(rdata)] = rdata
    return bytes(buf)


def fake_pdb7(guid: bytes, age: int = 1) -> bytes:
    """Build a minimal valid MSF 7.00 PDB with stream 1 carrying ``guid`` and ``age``."""
    block_size = 4096
    # Blocks:
    # 0 = superblock, 1 = block map (lists block 2), 2 = stream directory, 3 = stream 1 (PDB info)
    num_blocks = 4
    stream1 = struct.pack("<III", 20000404, 0, age) + guid + b"\x00" * 16
    # Directory: num_streams=2, size[0]=0, size[1]=len(stream1), stream1 blocks=[3]
    directory = struct.pack("<IIII", 2, 0, len(stream1), 3)
    buf = bytearray(block_size * num_blocks)
    magic = b"Microsoft C/C++ MSF 7.00\r\n\x1aDS\x00\x00\x00"
    buf[: len(magic)] = magic
    struct.pack_into("<IIIIII", buf, 32, block_size, 1, num_blocks, len(directory), 0, 1)
    struct.pack_into("<I", buf, 1 * block_size, 2)  # block map -> dir block 2
    buf[2 * block_size : 2 * block_size + len(directory)] = directory
    buf[3 * block_size : 3 * block_size + len(stream1)] = stream1
    return bytes(buf)


def sums_for(files: dict[str, bytes]) -> bytes:
    lines = [
        f"{hashlib.sha256(d).hexdigest()}  {p}"
        for p, d in sorted(files.items())
        if p.lower().endswith((".dll", ".exe"))
    ]
    return ("\n".join(lines) + "\n").encode()


def _guid(tag: str) -> bytes:
    return hashlib.sha256(tag.encode()).digest()[:16]


def runtime_files() -> dict[str, bytes]:
    files = {
        "version.dll": fake_pe(salt=b"v", pdb_guid=_guid("version"), pdb_name="fablex_proxy.pdb"),
        "INSTALL.txt": b"install",
        "fallback-winhttp/winhttp.dll": fake_pe(salt=b"w", pdb_guid=_guid("winhttp"), pdb_name="fablex_proxy.pdb"),
        "FableExtMods/_bin/fablex_core.dll": fake_pe(salt=b"c", pdb_guid=_guid("core"), pdb_name="fablex_core.pdb"),
        "FableExtMods/_bin/fablex-crashwatch.exe": fake_pe(salt=b"cw", pdb_guid=_guid("cw"), pdb_name="fablex_crashwatch.pdb"),
        "FableExtMods/_bin/fablex.exe": fake_pe(salt=b"cli", pdb_guid=_guid("cli"), pdb_name="fablex.pdb"),
        "FableExtMods/_bin/fablex-ids.bundled.json": b'{"format": 1, "game": "fable", "table_version": 2, "ids": {}, "builds": {}}',
        "FableExtMods/_config/fablex.example.toml": b"[ui]\noverlay_enabled = false\n[fablex]\nrecon = false\n",
        "FableExtMods/Run-FableExt-Doctor.cmd": b"@echo off",
        "FableExtMods/Start-FableExt-SafeMode.cmd": b"@echo off",
        "FableExtMods/licenses/LICENSE-MPL-2.0": b"mpl",
        "FableExtMods/licenses/LICENSE-MIT": b"mit",
        "FableExtMods/licenses/THIRD-PARTY-NOTICES.html": b"<html>",
    }
    files["FableExtMods/SHA256SUMS.txt"] = sums_for(files)
    return files


def sdk_files() -> dict[str, bytes]:
    files = {
        "fablex.exe": fake_pe(salt=b"cli", pdb_guid=_guid("cli"), pdb_name="fablex.pdb"),
        "fablex-mock.exe": fake_pe(salt=b"m", pdb_guid=_guid("mock"), pdb_name="fablex_mock.pdb"),
        "sdk-types/fablex_sdk.h": b"// h",
        "sdk-types/fablex_api.lua": b"-- lua",
        "sdk-types/fablex.hpp": b"// hpp",
        "schemas/manifest.schema.json": b"{}",
        "README.md": b"# r",
        "LICENSE-MIT": b"mit",
        "THIRD-PARTY-NOTICES.html": b"<html>",
    }
    files["SHA256SUMS.txt"] = sums_for(files)
    return files


def symbols_files() -> dict[str, bytes]:
    return {
        "version/fablex_proxy.pdb": fake_pdb7(_guid("version")),
        "fallback-winhttp/fablex_proxy.pdb": fake_pdb7(_guid("winhttp")),
        "fablex_core.pdb": fake_pdb7(_guid("core")),
        "fablex_crashwatch.pdb": fake_pdb7(_guid("cw")),
        "fablex.pdb": fake_pdb7(_guid("cli")),
        "fablex_mock.pdb": fake_pdb7(_guid("mock")),
    }


def write_zip(path: Path, files: dict[str, bytes]) -> None:
    with zipfile.ZipFile(path, "w") as zf:
        for name, data in files.items():
            zf.writestr(name, data)


def write_tar(path: Path, files: dict[str, bytes]) -> None:
    with tarfile.open(path, "w:gz") as tf:
        for name, data in files.items():
            info = tarfile.TarInfo(name)
            info.size = len(data)
            tf.addfile(info, io.BytesIO(data))


def make_release(
    folder: Path,
    runtime: dict[str, bytes] | None = None,
    sdk: dict[str, bytes] | None = None,
    symbols: dict[str, bytes] | None = None,
    tag: str = TAG,
) -> Path:
    folder.mkdir(parents=True, exist_ok=True)
    write_zip(folder / f"fable-ext-{tag}-win64-runtime.zip", runtime or runtime_files())
    write_zip(folder / f"fable-ext-{tag}-win64-sdk-cli.zip", sdk or sdk_files())
    write_zip(folder / f"fable-ext-{tag}-win64-symbols.zip", symbols if symbols is not None else symbols_files())
    write_zip(
        folder / f"fable-ext-{tag}-mo2-plugin.zip",
        {"fablex/game_fable.py": b"# py", "fablex/LICENSE-MPL-2.0": b"mpl"},
    )
    write_tar(
        folder / f"fable-ext-{tag}-linux-x64-cli.tar.gz",
        {"fablex": b"\x7fELF...", "SHA256SUMS.txt": b"", "sdk-types/fablex_sdk.h": b"", "LICENSE-MIT": b""},
    )
    write_zip(
        folder / "fablex_mesh_tools-0.1.0.zip",
        {
            "__init__.py": b"# add-on",
            "blender_manifest.toml": b'id = "fablex_mesh_tools"\nversion = "0.1.0"\nlicense = ["SPDX:GPL-3.0-or-later"]\n',
            "LICENSE": b"GPL",
        },
    )
    lines = [
        f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.name}"
        for p in sorted(folder.iterdir())
        if p.name != "SHA256SUMS.txt"
    ]
    (folder / "SHA256SUMS.txt").write_text("\n".join(lines) + "\n")
    return folder


def failures(folder: Path, tag: str | None = TAG) -> list[str]:
    return vr.verify(folder, tag).failures


def test_good_release_passes(tmp_path: Path) -> None:
    rel = make_release(tmp_path / "rel")
    assert failures(rel) == []
    assert vr.main([str(rel), "--tag", TAG]) == 0


def test_wrong_tag_and_missing_archive(tmp_path: Path) -> None:
    rel = make_release(tmp_path / "rel")
    (rel / f"fable-ext-{TAG}-mo2-plugin.zip").unlink()
    out = failures(rel, "v0.1.0")
    assert any("do not match --tag" in f for f in out)
    assert any("no mo2 archive" in f for f in out)
    assert any("not in the folder" in f for f in out)


def test_tampered_archive_fails_outer_sums(tmp_path: Path) -> None:
    rel = make_release(tmp_path / "rel")
    with (rel / f"fable-ext-{TAG}-win64-sdk-cli.zip").open("ab") as f:
        f.write(b"x")
    assert any("does not match SHA256SUMS.txt" in f for f in failures(rel))


@pytest.mark.parametrize(
    ("change", "expected"),
    [
        (lambda f: f.pop("version.dll"), "missing version.dll"),
        (lambda f: f.__setitem__("winhttp.dll", fake_pe()), "must not contain winhttp.dll"),
        (lambda f: f.__setitem__("readme.txt", b"x"), "unexpected top-level entry 'readme.txt'"),
        (lambda f: f.__setitem__("FableExtMods/_bin/fablex_core.dll", fake_pe(salt=b"other")), "does not match its hash"),
        (lambda f: f.__setitem__("FableExtMods/_bin/extra.dll", fake_pe()), "missing from FableExtMods/SHA256SUMS.txt"),
        (lambda f: f.__setitem__("FableExtMods/_bin/fablex_core.dll", fake_pe(0x14C)), "is not x64"),
        (lambda f: f.__setitem__("FableExtMods/_bin/fablex_core.pdb", b"pdb"), "forbidden file type"),
        (lambda f: f.__setitem__("FableExtMods/x/body.modelbin", b"m"), "forbidden file type"),
        (lambda f: f.pop("FableExtMods/_bin/fablex-ids.bundled.json"), "missing FableExtMods/_bin/fablex-ids.bundled.json"),
        (
            lambda f: f.__setitem__("FableExtMods/_bin/fablex-ids.bundled.json", b"{ nope"),
            "fablex-ids.bundled.json is not valid JSON",
        ),
        (
            lambda f: f.__setitem__("FableExtMods/_bin/fablex-ids.bundled.json", b'{"game": "other"}'),
            "is not a FableExt ID table",
        ),
        (
            lambda f: f.__setitem__("FableExtMods/_bin/fablex-ids.json", b"{}"),
            "must not contain FableExtMods/_bin/fablex-ids.json",
        ),
        (
            lambda f: f.__setitem__("FableExtMods/_config/fablex.toml", b"[ui]\noverlay_enabled = false\n"),
            "must not contain FableExtMods/_config/fablex.toml",
        ),
        (
            lambda f: f.pop("FableExtMods/_config/fablex.example.toml"),
            "missing FableExtMods/_config/fablex.example.toml",
        ),
        (
            lambda f: f.__setitem__("FableExtMods/_config/fablex.example.toml", b"[fablex]\nrecon = true\n"),
            "recon = true",
        ),
    ],
)
def test_runtime_layout_problems(tmp_path: Path, change, expected: str) -> None:  # type: ignore[no-untyped-def]
    files = runtime_files()
    change(files)
    rel = make_release(tmp_path / "rel", runtime=files)
    out = failures(rel)
    assert any(expected in f for f in out), out


def test_dynamic_vc_runtime_import_is_rejected(tmp_path: Path) -> None:
    files = runtime_files()
    files["FableExtMods/_bin/fablex_core.dll"] = fake_pe(
        salt=b"c",
        imports=["KERNEL32.dll", "VCRUNTIME140.dll"],
        pdb_guid=_guid("core"),
        pdb_name="fablex_core.pdb",
    )
    files["FableExtMods/SHA256SUMS.txt"] = sums_for(files)
    rel = make_release(tmp_path / "rel", runtime=files)
    out = failures(rel)
    assert any("VCRUNTIME140.dll" in f for f in out), out


def test_missing_or_mismatched_pdb_in_symbols_archive_fails(tmp_path: Path) -> None:
    syms = symbols_files()
    syms["fablex_core.pdb"] = fake_pdb7(_guid("wrong-core"))
    rel = make_release(tmp_path / "rel", symbols=syms)
    out = failures(rel)
    assert any("has no matching PDB" in f and "fablex_core.dll" in f for f in out), out


def test_unpacking_runtime_zip_over_existing_install_keeps_player_fablex_toml(tmp_path: Path) -> None:
    rel = make_release(tmp_path / "rel")
    game_dir = tmp_path / "game"
    cfg = game_dir / "FableExtMods" / "_config" / "fablex.toml"
    cfg.parent.mkdir(parents=True)
    cfg.write_text("[ui]\noverlay_enabled = true\n", encoding="utf-8")

    with zipfile.ZipFile(rel / f"fable-ext-{TAG}-win64-runtime.zip") as zf:
        zf.extractall(game_dir)

    assert "overlay_enabled = true" in cfg.read_text(encoding="utf-8")
    assert (game_dir / "FableExtMods" / "_config" / "fablex.example.toml").is_file()


def test_reports_shipped_overlay_default(tmp_path: Path) -> None:
    rel = make_release(tmp_path / "rel")
    notes = vr.verify(rel, TAG).notes
    assert any("overlay_enabled = false" in n for n in notes)


def test_reports_bundled_id_table(tmp_path: Path) -> None:
    rel = make_release(tmp_path / "rel")
    notes = vr.verify(rel, TAG).notes
    assert any("bundled ID table revision 2" in n for n in notes), notes


def test_blender_addon_is_its_own_download(tmp_path: Path) -> None:
    rel = make_release(tmp_path / "rel")
    (rel / "fablex_mesh_tools-0.1.0.zip").unlink()
    assert any("expected one Blender add-on zip" in f for f in failures(rel))


def test_blender_addon_bundled_in_sdk_fails(tmp_path: Path) -> None:
    files = sdk_files()
    files["blender/fablex_mesh_tools/blender_manifest.toml"] = b'version = "0.1.0"\n'
    rel = make_release(tmp_path / "rel", sdk=files)
    assert any("bundles the Blender add-on" in f for f in failures(rel))
