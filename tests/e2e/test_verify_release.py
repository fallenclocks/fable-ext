"""Tests for the release asset check (scripts/release/verify_release.py, issues #67, #275, #278, #288).

Builds small fake release folders: no network, no Windows, no real binaries.
"""

from __future__ import annotations

import hashlib
import importlib.util
import io
import struct
import subprocess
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
_stage = importlib.util.spec_from_file_location("stage_rust_sdk", ROOT / "scripts/release/stage_rust_sdk.py")
assert _stage and _stage.loader
staging = importlib.util.module_from_spec(_stage)
_stage.loader.exec_module(staging)

TAG = "v0.1.0-rc.1"
ECONOMY_FIXTURE = "examples/bxml-economy-rebalance/assets/Media/Data/Economy.bxml"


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
        "version.dll": fake_pe(salt=b"v", pdb_guid=_guid("version"), pdb_name="fablex_proxy_sledgehammer.pdb"),
        "INSTALL.txt": b"install",
        "fallback-winhttp/winhttp.dll": fake_pe(salt=b"w", pdb_guid=_guid("winhttp"), pdb_name="fablex_proxy_sledgehammer.pdb"),
        "FableExtMods/_bin/fablex_core.dll": fake_pe(salt=b"c", pdb_guid=_guid("core"), pdb_name="fablex_core.pdb"),
        "FableExtMods/_bin/fablex-ids.bundled.json": b'{"format": 1, "game": "fable", "table_version": 2, "ids": {}, "builds": {}}',
        "FableExtMods/_config/fablex.example.toml": b"[ui]\n# overlay_enabled = true\n[fablex]\n# recon = true\n",
        "FableExtMods/licenses/LICENSE-MPL-2.0": b"mpl",
        "FableExtMods/licenses/LICENSE-MIT": b"mit",
        "FableExtMods/licenses/THIRD-PARTY-NOTICES.html": b"<html>",
    }
    files["FableExtMods/SHA256SUMS.txt"] = sums_for(files)
    return files


def diagnostics_files() -> dict[str, bytes]:
    files = {
        "FableExtMods/_bin/fablex-crashwatch.exe": fake_pe(salt=b"cw", pdb_guid=_guid("cw"), pdb_name="fablex_crashwatch.pdb"),
        "FableExtMods/_bin/fablex.exe": fake_pe(salt=b"pcli", pdb_guid=_guid("player-cli"), pdb_name="fablex.pdb"),
        "FableExtMods/Run-FableExt-Doctor.cmd": b"@echo off",
        "FableExtMods/Start-FableExt-SafeMode.cmd": b"@echo off",
        "FableExtMods/Create-Support-Bundle.cmd": b"@echo off",
        "FableExtMods/DIAGNOSTICS.txt": b"diagnostics",
        "FableExtMods/licenses-diagnostics/LICENSE-MPL-2.0": b"mpl",
        "FableExtMods/licenses-diagnostics/LICENSE-MIT": b"mit",
        "FableExtMods/licenses-diagnostics/THIRD-PARTY-NOTICES.html": b"<html>",
    }
    files["FableExtMods/SHA256SUMS-diagnostics.txt"] = sums_for(files)
    return files


def sdk_bundle_stubs() -> dict[str, bytes]:
    """Files supplied by the release workflow outside the source staging step."""
    return {
        "fablex.exe": fake_pe(salt=b"cli", pdb_guid=_guid("cli"), pdb_name="fablex.pdb"),
        "fablex-mock.exe": fake_pe(salt=b"m", pdb_guid=_guid("mock"), pdb_name="fablex_mock.pdb"),
        "LICENSE-MIT": b"mit",
        "LICENSE-MPL-2.0": b"mpl",
        "THIRD-PARTY-NOTICES.html": b"<html>",
    }


def sdk_files() -> dict[str, bytes]:
    files = {
        **sdk_bundle_stubs(),
        "sdk-types/fablex_sdk.h": b"// h",
        "sdk-types/fablex_api.lua": b"-- lua",
        "sdk-types/fablex.hpp": b"// hpp",
        ECONOMY_FIXTURE: (ROOT / ECONOMY_FIXTURE).read_bytes(),
        "schemas/manifest.schema.json": b"{}",
        "README.md": (ROOT / "scripts/release/SDK-START.md").read_bytes(),
        "Cargo.toml": staging.workspace_manifest(ROOT).encode(),
    }
    for folder in ("crates/fablex-abi", "crates/fablex-sdk", "crates/fablex-bridge-api",
                   "examples/first-rust-mod", "examples/hero-morph-unlocker"):
        files[f"{folder}/Cargo.toml"] = (ROOT / folder / "Cargo.toml").read_bytes()
        files[f"{folder}/src/lib.rs"] = b"// synthetic source"
    files["SHA256SUMS.txt"] = sums_for(files)
    return files


def symbols_files() -> dict[str, bytes]:
    return {
        "version/fablex_proxy_sledgehammer.pdb": fake_pdb7(_guid("version")),
        "fallback-winhttp/fablex_proxy_sledgehammer.pdb": fake_pdb7(_guid("winhttp")),
        "fablex_core.pdb": fake_pdb7(_guid("core")),
        "fablex_crashwatch.pdb": fake_pdb7(_guid("cw")),
        "player-cli/fablex.pdb": fake_pdb7(_guid("player-cli")),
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
    diagnostics: dict[str, bytes] | None = None,
    sdk: dict[str, bytes] | None = None,
    symbols: dict[str, bytes] | None = None,
    tag: str = TAG,
) -> Path:
    folder.mkdir(parents=True, exist_ok=True)
    write_zip(folder / f"fable-ext-{tag}-win64-runtime.zip", runtime or runtime_files())
    write_zip(folder / f"fable-ext-{tag}-win64-diagnostics.zip", diagnostics or diagnostics_files())
    write_zip(folder / f"fable-ext-{tag}-win64-sdk-cli.zip", sdk or sdk_files())
    write_zip(folder / f"fable-ext-{tag}-win64-symbols.zip", symbols if symbols is not None else symbols_files())
    write_zip(
        folder / f"fable-ext-{tag}-mo2-plugin.zip",
        {"fablex/game_fable.py": b"# py", "fablex/LICENSE-MPL-2.0": b"mpl"},
    )
    write_zip(
        folder / f"fable-ext-{tag}-vortex-extension.zip",
        {
            "info.json": b'{"name":"FableExt Diagnostics","version":"0.1.0"}',
            "index.js": b"// entry",
            "lib/check.js": b"// check",
            "lib/doctor.js": b"// doctor",
            "lib/installer.js": b"// installer",
            "lib/load_order.js": b"// load_order",
            "lib/logs.js": b"// logs",
            "lib/nexus.js": b"// nexus",
            "lib/runner.js": b"// runner",
            "README.md": b"# readme",
            "LICENSE": b"MIT",
        },
    )
    linux_sdk = {
        k: v
        for k, v in sdk_files().items()
        if k not in {"fablex.exe", "fablex-mock.exe", "SHA256SUMS.txt"}
    }
    linux_sdk["fablex"] = b"\x7fELF...fablex"
    linux_sdk["fablex-mock"] = b"\x7fELF...mock"
    linux_sdk["SHA256SUMS.txt"] = (
        f"{hashlib.sha256(linux_sdk['fablex']).hexdigest()}  fablex\n"
        f"{hashlib.sha256(linux_sdk['fablex-mock']).hexdigest()}  fablex-mock\n"
    ).encode()
    write_tar(
        folder / f"fable-ext-{tag}-linux-x64-cli.tar.gz",
        linux_sdk,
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


@pytest.mark.parametrize(
    "path",
    [ECONOMY_FIXTURE, ECONOMY_FIXTURE.lower(), "other/Economy.bxml", "other/Economy.BXML"],
)
def test_sdk_only_accepts_the_exact_synthetic_example(tmp_path: Path, path: str) -> None:
    sdk = sdk_files()
    original = sdk.pop(ECONOMY_FIXTURE)
    sdk[path] = original + b"changed" if path == ECONOMY_FIXTURE else original
    out = failures(make_release(tmp_path / "rel", sdk=sdk))
    assert any(f"{path} has a forbidden file type" in f for f in out), out


@pytest.mark.parametrize(
    "alias",
    ["cargo.toml", "/Cargo.toml", "C:Cargo.toml", "C:/Cargo.toml", "./Cargo.toml", "a/../Cargo.toml",
     "a//Cargo.toml", "a./Cargo.toml", "a /Cargo.toml", "Cargo.toml.", "Cargo.toml "],
)
def test_zip_rejects_windows_path_aliases(tmp_path: Path, alias: str) -> None:
    path = tmp_path / "aliases.zip"
    write_zip(path, {"Cargo.toml": b"first", alias: b"second"})
    with pytest.raises(zipfile.BadZipFile, match="duplicate or noncanonical"):
        vr.read_archive(path)


@pytest.mark.parametrize("child", ["src/lib.rs", "src/", "src/nested/"])
@pytest.mark.parametrize("file_first", [True, False])
def test_zip_rejects_file_directory_collisions(tmp_path: Path, child: str, file_first: bool) -> None:
    path = tmp_path / "collision.zip"
    entries = [("CRATES/fablex-sdk/SRC", b"file"), (f"crates/fablex-sdk/{child}", b"")]
    write_zip(path, dict(entries if file_first else reversed(entries)))
    with pytest.raises(zipfile.BadZipFile, match="used as directory|duplicate or noncanonical"):
        vr.read_archive(path)


def test_zip_keeps_same_named_symbols_in_separate_folders(tmp_path: Path) -> None:
    path = tmp_path / "symbols.zip"
    files = {"version/proxy.pdb": b"one", "fallback-winhttp/proxy.pdb": b"two"}
    write_zip(path, {"version/": b"", **files, "fallback-winhttp/": b"", "empty/": b""})
    assert vr.read_archive(path) == files


def test_duplicate_example_cannot_hide_a_substitution(tmp_path: Path) -> None:
    path = tmp_path / "duplicate.zip"
    with zipfile.ZipFile(path, "w") as zf:
        zf.writestr(ECONOMY_FIXTURE, b"replacement")
        with pytest.warns(UserWarning, match="Duplicate name"):
            zf.writestr(ECONOMY_FIXTURE, (ROOT / ECONOMY_FIXTURE).read_bytes())
    with pytest.raises(zipfile.BadZipFile, match="duplicate or noncanonical"):
        vr.read_archive(path)


def test_backslash_alias_of_example_is_rejected(tmp_path: Path) -> None:
    # zipfile normalizes separators when writing on Windows. Set the
    # archive member spelling directly in the local and central headers.
    path = tmp_path / "alias.zip"
    write_zip(path, {ECONOMY_FIXTURE: (ROOT / ECONOMY_FIXTURE).read_bytes()})
    name = ECONOMY_FIXTURE.encode()
    path.write_bytes(path.read_bytes().replace(name, name.replace(b"/", b"\\")))
    with pytest.raises(zipfile.BadZipFile, match="duplicate or noncanonical"):
        vr.read_archive(path)


@pytest.mark.parametrize("path", vr.SDK_BINARY_EXAMPLES)
def test_synthetic_example_is_forbidden_in_the_runtime(tmp_path: Path, path: str) -> None:
    runtime = runtime_files()
    runtime[path] = (ROOT / path).read_bytes()
    out = failures(make_release(tmp_path / "rel", runtime=runtime))
    assert any(f"{path} has a forbidden file type" in f for f in out), out


@pytest.mark.parametrize("path", vr.SDK_BINARY_EXAMPLES)
def test_sdk_accepts_only_the_pinned_bytes_of_a_synthetic_example(tmp_path: Path, path: str) -> None:
    sdk = sdk_files()
    sdk[path] = (ROOT / path).read_bytes()
    assert failures(make_release(tmp_path / "good", sdk=sdk)) == []
    sdk[path] += b"changed"
    out = failures(make_release(tmp_path / "bad", sdk=sdk))
    assert any(f"{path} has a forbidden file type" in f for f in out), out


@pytest.mark.parametrize(
    "path",
    ["FableExtMods/bench_vitals/manifest.json", "FableExtMods/_selftest/bench-catalogue.toml",
     "FableExtMods/fablex_selftest_lua/scripts/main.lua"],
)
def test_test_mods_never_ship(tmp_path: Path, path: str) -> None:
    rel = make_release(tmp_path / "rel", runtime=runtime_files() | {path: b"{}"})
    assert any(f"{path} belongs to an in-game test mod" in f for f in failures(rel))


def test_wrong_tag_and_missing_archive(tmp_path: Path) -> None:
    rel = make_release(tmp_path / "rel")
    (rel / f"fable-ext-{TAG}-mo2-plugin.zip").unlink()
    out = failures(rel, "v0.1.0")
    assert any("do not match --tag" in f for f in out)
    assert any("no mo2 archive" in f for f in out)
    assert any("not in the folder" in f for f in out)


def test_sums_file_that_lists_itself_fails(tmp_path: Path) -> None:
    rel = make_release(tmp_path / "rel")
    with (rel / "SHA256SUMS.txt").open("a") as f:
        f.write(f"{hashlib.sha256(b'').hexdigest()}  SHA256SUMS.txt\n")
    assert any("lists itself" in f for f in failures(rel))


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
            lambda f: f.__setitem__("FableExtMods/_config/fablex.example.toml", b"[ui]\noverlay_enabled = false\n"),
            "sets overlay_enabled = false",
        ),
        (
            lambda f: f.__setitem__("FableExtMods/_config/fablex.example.toml", b"[fablex]\nrecon = true\n"),
            "recon = true",
        ),
        (
            lambda f: f.__setitem__("FableExtMods/_bin/tool.exe", fake_pe()),
            "must not contain executable or script file",
        ),
        (
            lambda f: f.__setitem__("FableExtMods/Run-FableExt-Doctor.cmd", b"@echo off"),
            "must not contain executable or script file",
        ),
        (
            lambda f: f.__setitem__("FableExtMods/helper.bat", b"@echo off"),
            "must not contain executable or script file",
        ),
        (
            lambda f: f.__setitem__("FableExtMods/helper.ps1", b"Write-Host hi"),
            "must not contain executable or script file",
        ),
    ],
)
def test_runtime_layout_problems(tmp_path: Path, change, expected: str) -> None:  # type: ignore[no-untyped-def]
    files = runtime_files()
    change(files)
    rel = make_release(tmp_path / "rel", runtime=files)
    out = failures(rel)
    assert any(expected in f for f in out), out


@pytest.mark.parametrize(
    ("change", "expected"),
    [
        (lambda f: f.pop("FableExtMods/_bin/fablex-crashwatch.exe"), "missing FableExtMods/_bin/fablex-crashwatch.exe"),
        (lambda f: f.pop("FableExtMods/_bin/fablex.exe"), "missing FableExtMods/_bin/fablex.exe"),
        (lambda f: f.__setitem__("DIAGNOSTICS.txt", b"stray"), "unexpected top-level entry 'DIAGNOSTICS.txt'"),
        (lambda f: f.__setitem__("FableExtMods/_bin/fablex_core.dll", fake_pe()), "must not contain FableExtMods/_bin/fablex_core.dll"),
        (lambda f: f.__setitem__("FableExtMods/SHA256SUMS.txt", b""), "must not contain FableExtMods/SHA256SUMS.txt"),
        (lambda f: f.__setitem__("FableExtMods/_bin/fablex-crashwatch.exe", fake_pe(salt=b"tampered")), "does not match its hash"),
    ],
)
def test_diagnostics_layout_problems(tmp_path: Path, change, expected: str) -> None:  # type: ignore[no-untyped-def]
    files = diagnostics_files()
    change(files)
    rel = make_release(tmp_path / "rel", diagnostics=files)
    out = failures(rel)
    assert any(expected in f for f in out), out


def test_runtime_and_diagnostics_overlap_is_rejected(tmp_path: Path) -> None:
    diag = diagnostics_files()
    diag["FableExtMods/licenses/LICENSE-MIT"] = b"duplicate"
    out = failures(make_release(tmp_path / "rel", diagnostics=diag))
    assert any("must not overlap" in f and "fableextmods/licenses/license-mit" in f for f in out), out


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


def test_missing_diagnostics_pdb_in_symbols_archive_fails(tmp_path: Path) -> None:
    syms = symbols_files()
    del syms["player-cli/fablex.pdb"]
    rel = make_release(tmp_path / "rel", symbols=syms)
    out = failures(rel)
    assert any("has no matching PDB" in f and "fablex.exe" in f for f in out), out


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


def test_reports_that_the_example_does_not_pin_the_overlay(tmp_path: Path) -> None:
    rel = make_release(tmp_path / "rel")
    notes = vr.verify(rel, TAG).notes
    assert any("overlay_enabled is not set" in n for n in notes)


def test_reports_bundled_id_table(tmp_path: Path) -> None:
    rel = make_release(tmp_path / "rel")
    notes = vr.verify(rel, TAG).notes
    assert any("bundled ID table revision 2" in n for n in notes), notes


@pytest.mark.parametrize(
    "path",
    ["crates/fablex-sdk/src/lib.rs", "crates/fablex-bridge-api/Cargo.toml",
     "examples/first-rust-mod/src/lib.rs", "README.md", "LICENSE-MPL-2.0"],
)
def test_incomplete_rust_sdk_is_rejected(tmp_path: Path, path: str) -> None:
    files = sdk_files()
    del files[path]
    out = failures(make_release(tmp_path / "rel", sdk=files))
    assert any(f"missing {path}" in f for f in out), out


@pytest.mark.parametrize(
    "path",
    ["examples/first-rust-mod/target/debug/test.txt", "examples/first-cpp-mod/build/cache.txt",
     "examples/first-rust-mod/plugins/debug.dll", "crates/fablex-stage/src/lib.rs"],
)
def test_sdk_rejects_unrelated_sources_and_artifacts(tmp_path: Path, path: str) -> None:
    files = sdk_files()
    files[path] = b"unrelated"
    out = failures(make_release(tmp_path / "rel", sdk=files))
    assert any("unexpected" in f and path in f for f in out), out


@pytest.mark.parametrize(
    "path",
    [*(f"crates/{name}/build.rs" for name in vr.SDK_CRATES),
     *(f"examples/{name}/build.rs" for name in vr.SDK_EXAMPLES),
     "crates/fablex-sdk/BUILD.RS", ".cargo/config", "crates/.cargo/config.toml",
     "examples/first-rust-mod/.cargo/config.toml", "examples/hero-morph-unlocker/.CARGO/CONFIG"],
)
def test_sdk_rejects_implicit_build_inputs(tmp_path: Path, path: str) -> None:
    files = sdk_files()
    files[path] = b'[build]\nrustflags = ["-C", "opt-level=1"]'
    out = failures(make_release(tmp_path / "rel", sdk=files))
    assert any("unexpected SDK" in failure and path in failure for failure in out), out


@pytest.mark.parametrize("leaf", ["build.rs", ".cargo/config", ".cargo/config.toml"])
def test_staging_rejects_unexpected_example_build_inputs(tmp_path: Path, monkeypatch, leaf: str) -> None:
    source = f"examples/first-rust-mod/{leaf}"
    path = tmp_path / source
    path.parent.mkdir(parents=True)
    path.write_bytes(b"[build]")
    monkeypatch.setattr(staging, "ROOT", tmp_path)
    monkeypatch.setattr(staging.subprocess, "check_output", lambda *args, **kwargs: source.encode())
    with pytest.raises(ValueError, match="unexpected SDK"):
        staging.stage(tmp_path / "stage")
    assert not (tmp_path / "stage").exists()


def test_stage_rust_sdk_is_self_contained_and_refuses_stale_sources(tmp_path: Path) -> None:
    stage = tmp_path / "SDK path with spaces"
    command = [sys.executable, str(ROOT / "scripts/release/stage_rust_sdk.py"), str(stage)]
    subprocess.run(command, check=True)
    files = sdk_bundle_stubs()
    files.update({p.relative_to(stage).as_posix(): p.read_bytes() for p in stage.rglob("*") if p.is_file()})
    files["SHA256SUMS.txt"] = sums_for(files)
    # Include every tracked module, even ones outside the verifier's required entry points.
    roots = [f"crates/{crate}/src" for crate in vr.SDK_CRATES]
    roots.extend(f"examples/{example}/src" for example in vr.SDK_EXAMPLES)
    tracked = subprocess.check_output(["git", "ls-files", "-z", "--", *roots], cwd=ROOT)
    for name in tracked.decode("utf-8").split("\0"):
        if name:
            assert files[name] == (ROOT / name).read_bytes()
    assert failures(make_release(tmp_path / "rel", sdk=files)) == []
    assert files["README.md"] == (ROOT / "scripts/release/SDK-START.md").read_bytes()
    assert "SDK-START.md" not in files
    assert not list(stage.rglob("Cargo.lock"))
    assert "sledgehammer" not in (stage / "Cargo.toml").read_text("utf-8")
    assert {p.name for p in (stage / "crates").iterdir()} == {"fablex-abi", "fablex-sdk", "fablex-bridge-api"}
    result = subprocess.run(command, check=False, capture_output=True, text=True)
    assert result.returncode != 0 and "fresh SDK stage" in result.stderr


@pytest.mark.parametrize(
    ("path", "old", "new"),
    [
        ("Cargo.toml", b"serde_json = ", b"unrelated = "),
        ("Cargo.toml", b"cbindgen = ", b"unused_tool = "),
        ("Cargo.toml", b'path = "crates/fablex-sdk"', b'path = "../fablex-sdk"'),
        ("Cargo.toml", b"[workspace.dependencies]", b'[workspace.dependencies]\nextra = { path = "../unrelated" }'),
        ("crates/fablex-abi/Cargo.toml", b'name = "fablex-abi"', b'name = "wrong"'),
        ("crates/fablex-sdk/Cargo.toml", b'path = "."', b'path = "../../../unrelated"'),
        ("crates/fablex-bridge-api/Cargo.toml", b"serde.workspace = true", b'serde = { path = "../../other" }'),
        ("examples/first-rust-mod/Cargo.toml", b"[dependencies]", b'[dependencies]\nextra = { path = "../../../other" }'),
    ],
)
def test_sdk_rejects_invalid_workspace_links(tmp_path: Path, path: str, old: bytes, new: bytes) -> None:
    files = sdk_files()
    assert old in files[path]
    files[path] = files[path].replace(old, new)
    out = failures(make_release(tmp_path / "rel", sdk=files))
    assert any("invalid SDK workspace" in failure for failure in out), out


@pytest.mark.parametrize("crate", vr.SDK_CRATES)
@pytest.mark.parametrize("contents", [b"", b"[package", b'[package]\nname = "wrong"'])
def test_sdk_requires_valid_member_manifests(tmp_path: Path, crate: str, contents: bytes) -> None:
    files = sdk_files()
    files[f"crates/{crate}/Cargo.toml"] = contents
    out = failures(make_release(tmp_path / "rel", sdk=files))
    assert any("invalid SDK workspace" in failure for failure in out), out


@pytest.mark.parametrize("path", ["SDK-START.md", "README.md"])
def test_sdk_requires_a_single_quickstart(tmp_path: Path, path: str) -> None:
    files = sdk_files()
    files[path] = b"# Repository overview"
    out = failures(make_release(tmp_path / "rel", sdk=files))
    assert any("expected the SDK quickstart" in failure for failure in out), out


def test_sdk_stage_preserves_existing_readme(tmp_path: Path) -> None:
    readme = tmp_path / "README.md"
    readme.write_bytes(b"existing")
    with pytest.raises(ValueError, match="fresh SDK stage"):
        staging.stage(tmp_path)
    assert readme.read_bytes() == b"existing"


@pytest.mark.parametrize("example", vr.SDK_EXAMPLES)
def test_example_sdk_dependency_cannot_be_dev_only(tmp_path: Path, example: str) -> None:
    files = sdk_files()
    path = f"examples/{example}/Cargo.toml"
    lines = files[path].splitlines(keepends=True)
    sdk = next(line for line in lines if line.startswith(b"fablex-sdk = "))
    lines.remove(sdk)
    manifest = b"".join(lines)
    if b"[dev-dependencies]" not in manifest:
        manifest = manifest.replace(b"[workspace]", b"[dev-dependencies]\n\n[workspace]")
    files[path] = manifest.replace(b"[dev-dependencies]", b"[dev-dependencies]\n" + sdk)
    out = failures(make_release(tmp_path / "rel", sdk=files))
    assert any(f"missing local SDK dependency in {example}" in failure for failure in out), out


def test_example_must_reference_the_packaged_sdk(tmp_path: Path) -> None:
    files = sdk_files()
    path = "examples/first-rust-mod/Cargo.toml"
    files[path] = files[path].replace(b"../../crates/", b"../../../unrelated/")
    out = failures(make_release(tmp_path / "rel", sdk=files))
    assert any("incorrect fablex-sdk path in first-rust-mod" in f for f in out), out


def test_blender_addon_is_its_own_download(tmp_path: Path) -> None:
    rel = make_release(tmp_path / "rel")
    (rel / "fablex_mesh_tools-0.1.0.zip").unlink()
    assert any("expected one Blender add-on zip" in f for f in failures(rel))


def test_blender_addon_bundled_in_sdk_fails(tmp_path: Path) -> None:
    files = sdk_files()
    files["blender/fablex_mesh_tools/blender_manifest.toml"] = b'version = "0.1.0"\n'
    rel = make_release(tmp_path / "rel", sdk=files)
    assert any("bundles the Blender add-on" in f for f in failures(rel))
