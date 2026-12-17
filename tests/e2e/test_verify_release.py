"""Tests for the release asset check (scripts/release/verify_release.py, issue #67).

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


def fake_pe(machine: int = 0x8664, salt: bytes = b"") -> bytes:
    data = bytearray(0x80)
    data[:2] = b"MZ"
    struct.pack_into("<I", data, 0x3C, 0x40)
    data[0x40:0x44] = b"PE\0\0"
    struct.pack_into("<H", data, 0x44, machine)
    return bytes(data) + salt


def sums_for(files: dict[str, bytes]) -> bytes:
    lines = [
        f"{hashlib.sha256(d).hexdigest()}  {p}"
        for p, d in sorted(files.items())
        if p.lower().endswith((".dll", ".exe"))
    ]
    return ("\n".join(lines) + "\n").encode()


def runtime_files() -> dict[str, bytes]:
    files = {
        "version.dll": fake_pe(salt=b"v"),
        "INSTALL.txt": b"install",
        "fallback-winhttp/winhttp.dll": fake_pe(salt=b"w"),
        "FableExtMods/_bin/fablex_core.dll": fake_pe(salt=b"c"),
        "FableExtMods/_bin/fablex-crashwatch.exe": fake_pe(salt=b"cw"),
        "FableExtMods/_bin/fablex.exe": fake_pe(salt=b"cli"),
        "FableExtMods/_bin/fablex-ids.bundled.json": b'{"format": 1, "game": "fable", "table_version": 2, "ids": {}, "builds": {}}',
        "FableExtMods/_config/fablex.toml": b"[ui]\noverlay_enabled = false\n[fablex]\nrecon = false\n",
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
        "fablex.exe": fake_pe(salt=b"s"),
        "fablex-mock.exe": fake_pe(salt=b"m"),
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
    tag: str = TAG,
) -> Path:
    folder.mkdir(parents=True, exist_ok=True)
    write_zip(folder / f"fable-ext-{tag}-win64-runtime.zip", runtime or runtime_files())
    write_zip(folder / f"fable-ext-{tag}-win64-sdk-cli.zip", sdk or sdk_files())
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
            lambda f: f.__setitem__("FableExtMods/_config/fablex.toml", b"[fablex]\nrecon = true\n"),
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
