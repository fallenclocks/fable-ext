#!/usr/bin/env python3
"""Check a FableExt release's assets before they go to players (issue #67).

Usage (Python 3.11 or later):
    python scripts/release/verify_release.py <dir with the release assets> [--tag v0.1.0-rc.1]

Run it on the folder `gh release download <tag>` (or the release workflow's artifacts)
produced. It checks, without running anything it reads:

- SHA256SUMS.txt lists every archive in the folder, and every hash matches.
- Each archive's name carries the same tag (and `--tag`, when given).
- The runtime zip extracts into the game root as players expect: version.dll at the top,
  fablex_core.dll under FableExtMods/_bin/, no winhttp.dll beside version.dll, and the
  mock game and developer-only files left out.
- The runtime zip bundles the ID table as FableExtMods/_bin/fablex-ids.bundled.json (a
  valid table, so a fresh install needs one download), and never uses the standalone
  name fablex-ids.json, which is kept for the separate ID-table download that overrides it.
- The SHA256SUMS.txt inside each archive matches the DLLs and EXEs next to it, and lists
  all of them.
- Every DLL and EXE is a 64-bit (x64) PE file.
- Game file types are forbidden (see CLEAN_ROOM.md). The Windows SDK alone may
  include the handwritten economy example at its exact path and pinned SHA-256.
  Debug symbols belong only in the symbols archive.
- No archive holds the project's own in-game test mods: they change health and gold, and
  some crash the game on purpose.
- The Blender add-on (GPL) is its own download, `fablex_mesh_tools-<version>.zip`, with
  its manifest at the zip root and the GPL text, and no other archive bundles it.

Exit code 0 when everything passes, 1 when a check fails, 2 on bad usage.
"""

from __future__ import annotations

import argparse
import hashlib
import io
import json
import re
import struct
import sys
import tarfile
import tomllib
import zipfile
from dataclasses import dataclass, field
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from check_pe_imports import (
    PdbSignature,
    forbidden_vc_imports,
    pdb_file_signature,
    pe64_pdb_signature,
)

ARCHIVE_RE = re.compile(
    r"^fable-ext-(?P<tag>v[^/]+?)-(?P<kind>win64-runtime\.zip|win64-diagnostics\.zip|win64-sdk-cli\.zip|win64-symbols\.zip|mo2-plugin\.zip|vortex-extension\.zip|linux-x64-cli\.tar\.gz)$"
)
KINDS = {
    "win64-runtime.zip": "runtime",
    "win64-diagnostics.zip": "diagnostics",
    "win64-sdk-cli.zip": "sdk",
    "win64-symbols.zip": "symbols",
    "mo2-plugin.zip": "mo2",
    "vortex-extension.zip": "vortex",
    "linux-x64-cli.tar.gz": "linux",
}

# Game formats and dumps that must never ship (CLEAN_ROOM.md), plus debug symbols.
# Handwritten synthetic example data, pinned by the repository guard in ci.yml.
SDK_BINARY_EXAMPLES = {
    "examples/bxml-economy-rebalance/assets/Media/Data/Economy.bxml": (
        "7560e3f76a65f8d3a1eb9440b5c4540cc1d4f10bde154d4c65dc18936cae7187"
    ),
    "examples/texture-swap/assets/Media/Characters/Hero/cloak_diffuse.swatchbin": (
        "7e571ee18fe77de762b477a890ff04ede093464e76babfd8fbf1faa13d3678fd"
    ),
}

FORBIDDEN_SUFFIXES = (
    ".pak",
    ".modelbin",
    ".swatchbin",
    ".materialbin",
    ".shaderbin",
    ".bxml",
    ".dmp",
    ".pdb",
    ".key",
    ".pem",
    ".pfx",
)

# In-game test mods (tests/bench-mods, tests/selftest/mods) and their check list.
TEST_MOD_RE = re.compile(r"(?:^|/)(?:bench_[^/]*|bench-mods|bench-catalogue\.toml|fablex_selftest_[^/]*)(?:/|$)", re.IGNORECASE)

# Executables and shell scripts are excluded from the main player runtime archive so
# Nexus Mods does not quarantine runtime updates; they ship in win64-diagnostics.zip.
RUNTIME_FORBIDDEN_SUFFIXES = (".exe", ".cmd", ".bat", ".ps1")

RUNTIME_REQUIRED = (
    "version.dll",
    "INSTALL.txt",
    "fallback-winhttp/winhttp.dll",
    "FableExtMods/_bin/fablex_core.dll",
    "FableExtMods/_bin/fablex-ids.bundled.json",
    "FableExtMods/_config/fablex.example.toml",
    "FableExtMods/SHA256SUMS.txt",
    "FableExtMods/licenses/LICENSE-MPL-2.0",
    "FableExtMods/licenses/LICENSE-MIT",
    "FableExtMods/licenses/THIRD-PARTY-NOTICES.html",
)
# Only these may sit at the top of the runtime zip: it is extracted straight into the
# game folder, so anything else would land next to the game's EXE.
RUNTIME_TOP_LEVEL = {"version.dll", "INSTALL.txt", "fallback-winhttp", "FableExtMods"}
# The standalone ID-table name is reserved for the separate download, so it can override
# the bundled table without a file conflict in MO2 or Vortex.
# `fablex.toml` is forbidden so updating FableExt never resets a player's settings (#288).
RUNTIME_FORBIDDEN = (
    "winhttp.dll",
    "fablex-mock.exe",
    "FableExtMods/_bin/fablex-mock.exe",
    "FableExtMods/_bin/fablex-crashwatch.exe",
    "FableExtMods/_bin/fablex.exe",
    "FableExtMods/_bin/fablex-ids.json",
    "FableExtMods/_config/fablex.toml",
)
BUNDLED_TABLE = "FableExtMods/_bin/fablex-ids.bundled.json"

DIAGNOSTICS_REQUIRED = (
    "FableExtMods/_bin/fablex-crashwatch.exe",
    "FableExtMods/_bin/fablex.exe",
    "FableExtMods/Run-FableExt-Doctor.cmd",
    "FableExtMods/Start-FableExt-SafeMode.cmd",
    "FableExtMods/Create-Support-Bundle.cmd",
    "FableExtMods/DIAGNOSTICS.txt",
    "FableExtMods/SHA256SUMS-diagnostics.txt",
    "FableExtMods/licenses-diagnostics/LICENSE-MPL-2.0",
    "FableExtMods/licenses-diagnostics/LICENSE-MIT",
    "FableExtMods/licenses-diagnostics/THIRD-PARTY-NOTICES.html",
)
# Everything in the optional diagnostics zip sits under FableExtMods/ so nothing lands
# next to the game EXE and nothing overlaps with win64-runtime.zip.
DIAGNOSTICS_TOP_LEVEL = {"FableExtMods"}
DIAGNOSTICS_FORBIDDEN = (
    "version.dll",
    "winhttp.dll",
    "FableExtMods/_bin/fablex_core.dll",
    "FableExtMods/_bin/fablex-mock.exe",
    "FableExtMods/_bin/fablex-ids.json",
    "FableExtMods/_bin/fablex-ids.bundled.json",
    "FableExtMods/_config/fablex.toml",
    "FableExtMods/SHA256SUMS.txt",
)

SDK_CRATES = ("fablex-abi", "fablex-sdk", "fablex-bridge-api")
SDK_EXAMPLES = ("first-rust-mod", "hero-morph-unlocker")
SDK_REQUIRED = (
    "Cargo.toml",
    "LICENSE-MPL-2.0",
    *(f"crates/{crate}/{file}" for crate in SDK_CRATES for file in ("Cargo.toml", "src/lib.rs")),
    *(f"examples/{sample}/{file}" for sample in SDK_EXAMPLES for file in ("Cargo.toml", "src/lib.rs")),
    "fablex.exe",
    "fablex-mock.exe",
    "SHA256SUMS.txt",
    "sdk-types/fablex_sdk.h",
    "sdk-types/fablex.hpp",
    "sdk-types/fablex_api.lua",
    "schemas/manifest.schema.json",
    "README.md",
    "LICENSE-MIT",
    "THIRD-PARTY-NOTICES.html",
)
MO2_REQUIRED = ("fablex/game_fable.py", "fablex/LICENSE-MPL-2.0")
VORTEX_REQUIRED = (
    "info.json",
    "index.js",
    "lib/check.js",
    "lib/doctor.js",
    "lib/installer.js",
    "lib/load_order.js",
    "lib/logs.js",
    "lib/nexus.js",
    "lib/runner.js",
    "README.md",
    "LICENSE",
)
LINUX_REQUIRED = (
    "Cargo.toml",
    "LICENSE-MPL-2.0",
    *(f"crates/{crate}/{file}" for crate in SDK_CRATES for file in ("Cargo.toml", "src/lib.rs")),
    *(f"examples/{sample}/{file}" for sample in SDK_EXAMPLES for file in ("Cargo.toml", "src/lib.rs")),
    "fablex",
    "fablex-mock",
    "SHA256SUMS.txt",
    "sdk-types/fablex_sdk.h",
    "sdk-types/fablex.hpp",
    "sdk-types/fablex_api.lua",
    "schemas/manifest.schema.json",
    "README.md",
    "LICENSE-MIT",
    "THIRD-PARTY-NOTICES.html",
)

ADDON_RE = re.compile(r"^fablex_mesh_tools-(?P<version>\d+\.\d+\.\d+)\.zip$")
ADDON_REQUIRED = ("blender_manifest.toml", "__init__.py", "LICENSE")
SBOM_RE = re.compile(r"^fable-ext-(?P<tag>v[^/]+?)-sbom\.cdx\.json$")

IMAGE_FILE_MACHINE_AMD64 = 0x8664


@dataclass
class Report:
    failures: list[str] = field(default_factory=list)
    notes: list[str] = field(default_factory=list)

    def fail(self, msg: str) -> None:
        self.failures.append(msg)

    def ok(self, msg: str) -> None:
        self.notes.append(msg)


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def parse_sums(text: str, where: str, report: Report) -> dict[str, str]:
    sums: dict[str, str] = {}
    for n, line in enumerate(text.splitlines(), 1):
        if not line.strip():
            continue
        m = re.match(r"^([0-9a-fA-F]{64}) [ *](.+)$", line)
        if not m:
            report.fail(f"{where}:{n}: not in sha256sum format: {line!r}")
            continue
        path = m.group(2).removeprefix("./")
        sums[path] = m.group(1).lower()
    return sums


def pe_machine(data: bytes) -> int | None:
    """The PE header's Machine field, or None when the bytes are not a PE file."""
    if len(data) < 0x40 or data[:2] != b"MZ":
        return None
    (pe_off,) = struct.unpack_from("<I", data, 0x3C)
    if pe_off + 6 > len(data) or data[pe_off : pe_off + 4] != b"PE\0\0":
        return None
    (machine,) = struct.unpack_from("<H", data, pe_off + 4)
    return machine


def read_archive(path: Path) -> dict[str, bytes]:
    files: dict[str, bytes] = {}
    if path.name.endswith(".zip"):
        with zipfile.ZipFile(path) as zf:
            seen: set[str] = set()
            directories: set[str] = set()
            for info in zf.infolist():
                # Use the raw spelling before zipfile normalizes Windows separators
                # or truncates a name at NUL. Allow one directory marker slash.
                member = info.orig_filename.removesuffix("/")
                key = member.casefold()
                if (
                    key in seen or "\\" in member or ":" in member or "\0" in member
                    or any(not part or part.endswith((" ", ".")) for part in member.split("/"))
                ):
                    raise zipfile.BadZipFile(f"duplicate or noncanonical ZIP path: {member!r}")
                # A child reserves every parent as a directory, even without an
                # explicit marker. A later directory marker is still legitimate.
                parent = key.rpartition("/")[0]
                while parent and parent not in directories:
                    if parent in seen:
                        raise zipfile.BadZipFile(f"ZIP file used as directory: {parent!r}")
                    directories.add(parent)
                    parent = parent.rpartition("/")[0]
                seen.add(key)
                if info.is_dir():
                    directories.add(key)
                elif key in directories:
                    raise zipfile.BadZipFile(f"ZIP file used as directory: {member!r}")
                else:
                    files[member] = zf.read(info)
    else:
        with tarfile.open(path, "r:gz") as tf:
            for member in tf.getmembers():
                if member.isfile():
                    f = tf.extractfile(member)
                    assert f is not None
                    files[member.name.removeprefix("./")] = f.read()
    return files


def check_inner_sums(name: str, files: dict[str, bytes], sums_path: str, base: str, report: Report) -> None:
    """`sums_path` lists binaries with paths relative to `base` (a folder in the archive)."""
    if sums_path not in files:
        report.fail(f"{name}: no {sums_path}")
        return
    sums = parse_sums(files[sums_path].decode("utf-8", "replace"), f"{name}/{sums_path}", report)
    prefix = f"{base}/" if base else ""
    for rel, digest in sums.items():
        full = prefix + rel
        if full not in files:
            report.fail(f"{name}: {sums_path} lists {rel}, which is not in the archive")
        elif sha256(files[full]) != digest:
            report.fail(f"{name}: {rel} does not match its hash in {sums_path}")
    for full in files:
        is_binary = full.lower().endswith((".dll", ".exe")) and full.startswith(prefix)
        if is_binary and full[len(prefix) :] not in sums:
            report.fail(f"{name}: {full} is missing from {sums_path}")


def check_binaries(
    name: str, files: dict[str, bytes], report: Report, *, kind: str
) -> None:
    for path, data in files.items():
        if path.lower().endswith((".dll", ".exe")):
            machine = pe_machine(data)
            if machine is None:
                report.fail(f"{name}: {path} is not a PE file")
            elif machine != IMAGE_FILE_MACHINE_AMD64:
                report.fail(f"{name}: {path} is not x64 (machine 0x{machine:04x})")
            else:
                bad_vc = forbidden_vc_imports(data)
                if bad_vc:
                    report.fail(
                        f"{name}: {path} imports dynamic VC++ runtime ({', '.join(bad_vc)}); "
                        "build with +crt-static (.cargo/config.toml, #275)"
                    )
        forbidden = (
            tuple(s for s in FORBIDDEN_SUFFIXES if s != ".pdb")
            if kind == "symbols"
            else FORBIDDEN_SUFFIXES
        )
        if kind in {"sdk", "linux"} and SDK_BINARY_EXAMPLES.get(path) == sha256(data):
            continue
        if path.lower().endswith(forbidden):
            report.fail(f"{name}: {path} has a forbidden file type (CLEAN_ROOM.md)")
        if path.rsplit("/", 1)[-1] == "blender_manifest.toml" and not ADDON_RE.match(name):
            report.fail(f"{name}: bundles the Blender add-on ({path}); it ships as its own download")


def check_addon(path: Path, sums: dict[str, str], report: Report) -> None:
    data = path.read_bytes()
    expected = sums.get(path.name)
    if expected is None:
        report.fail(f"{path.name} is not listed in SHA256SUMS.txt")
    elif sha256(data) != expected:
        report.fail(f"{path.name} does not match SHA256SUMS.txt")
    try:
        files = read_archive(path)
    except (zipfile.BadZipFile, OSError) as e:
        report.fail(f"{path.name}: cannot read archive: {e}")
        return
    check_binaries(path.name, files, report, kind="addon")
    require(path.name, files, ADDON_REQUIRED, report)
    manifest = files.get("blender_manifest.toml", b"").decode("utf-8", "replace")
    version = ADDON_RE.match(path.name).group("version")  # type: ignore[union-attr]
    if not re.search(rf'(?m)^version\s*=\s*"{re.escape(version)}"', manifest):
        report.fail(f"{path.name}: blender_manifest.toml version does not match the file name")
    if "GPL-3.0-or-later" not in manifest:
        report.fail(f"{path.name}: blender_manifest.toml does not declare GPL-3.0-or-later")
    for p in files:
        if p.lower().endswith((".dll", ".exe")):
            report.fail(f"{path.name}: the add-on must not contain binaries ({p})")
    report.ok(f"{path.name}: {len(files)} files, sha256 {sha256(data)[:16]}...")


def require(name: str, files: dict[str, bytes], required: tuple[str, ...], report: Report) -> None:
    for req in required:
        if req not in files:
            report.fail(f"{name}: missing {req}")


def check_sdk_build_input(path: str, data: bytes) -> None:
    """Cargo discovers build scripts and configuration even without manifest entries."""
    parts = path.casefold().split("/")
    if parts[-1] == "build.rs" and (len(parts) == 1 or (len(parts) == 3 and parts[0] in {"crates", "examples"})):
        raise ValueError(f"unexpected SDK build script: {path}")
    if parts[-2:] not in ([".cargo", "config"], [".cargo", "config.toml"]):
        return
    # The two shipped Rust examples explicitly select the static MSVC runtime (#275).
    allowed = {f"examples/{sample}/.cargo/config.toml" for sample in SDK_EXAMPLES}
    expected = {"target": {"x86_64-pc-windows-msvc": {"rustflags": ["-C", "target-feature=+crt-static"]}}}
    if path not in allowed or tomllib.loads(data.decode()) != expected:
        raise ValueError(f"unexpected SDK Cargo configuration: {path}")


def check_sdk_manifests(files: dict[str, bytes], members: set[str]) -> None:
    """Check the small set of Cargo manifest forms emitted by stage_rust_sdk.py."""
    root = tomllib.loads(files["Cargo.toml"].decode())
    workspace = root["workspace"]
    if set(root) != {"workspace"} or sorted(workspace["members"]) != sorted(members):
        raise ValueError("incorrect SDK workspace members")
    deps = workspace["dependencies"]
    if not {"fablex-abi", "fablex-sdk"}.issubset(deps):
        raise ValueError("missing local SDK workspace dependencies")
    for dep, spec in deps.items():
        if dep in SDK_CRATES:
            if spec.get("path") != f"crates/{dep}" or "git" in spec or "package" in spec:
                raise ValueError(f"incorrect workspace path for {dep}")
        else:
            if isinstance(spec, dict):
                if {"path", "git", "workspace"} & spec.keys():
                    raise ValueError(f"unexpected dependency source for {dep}")
                spec = spec.get("version")
            if not isinstance(spec, str) or not spec.strip():
                raise ValueError(f"missing registry version for {dep}")

    projects = members | {f"examples/{sample}" for sample in SDK_EXAMPLES}
    expected_manifests = {"Cargo.toml", *(f"{directory}/Cargo.toml" for directory in projects)}
    if any(path.endswith("/Cargo.toml") and path not in expected_manifests for path in files):
        raise ValueError("unexpected Cargo manifest in SDK")
    for directory in sorted(projects):
        name = directory.split("/")[1]
        manifest = tomllib.loads(files[f"{directory}/Cargo.toml"].decode())
        package = manifest["package"]
        if package["name"] != name:
            raise ValueError(f"incorrect package name for {directory}")
        if {"target", "build-dependencies", "patch", "replace", "bin", "test", "bench", "example"} & manifest.keys():
            raise ValueError(f"unexpected build inputs in {name}")
        if {"workspace", "build", "readme", "license-file"} & package.keys() or "path" in manifest.get("lib", {}):
            raise ValueError(f"unexpected local path in {name}")
        if directory in members:
            if "workspace" in manifest:
                raise ValueError(f"unexpected nested workspace in {name}")
            for key in ("version", "edition", "license", "repository"):
                value = package[key]
                if value == {"workspace": True}:
                    value = workspace["package"][key]
                if not isinstance(value, str) or not value.strip():
                    raise ValueError(f"invalid package {key} in {name}")
            if manifest.get("lints", {}).get("workspace") and not workspace.get("lints"):
                raise ValueError(f"missing inherited lints for {name}")
        elif manifest["workspace"] != {}:
            raise ValueError(f"expected standalone example workspace in {name}")

        local = set()
        for section in ("dependencies", "dev-dependencies"):
            for dep, spec in manifest.get(section, {}).items():
                if directory in members:
                    if (dep == name and section == "dev-dependencies" and spec.get("path") == "."
                            and not ({"git", "package", "workspace"} & spec.keys())):
                        continue
                    if spec != {"workspace": True} or dep not in deps:
                        raise ValueError(f"invalid or missing inherited dependency {dep} in {name}")
                elif dep in SDK_CRATES:
                    if spec.get("path") != f"../../crates/{dep}" or "package" in spec or "git" in spec:
                        raise ValueError(f"incorrect {dep} path in {name}")
                    local.add((section, dep))
                elif isinstance(spec, dict) and {"git", "path", "workspace"} & spec.keys():
                    raise ValueError(f"unexpected dependency source for {dep} in {name}")
        if name in SDK_EXAMPLES:
            required = {("dependencies", "fablex-sdk")}
            if name == "hero-morph-unlocker":
                required.update({("dependencies", "fablex-abi"), ("dev-dependencies", "fablex-bridge-api")})
            if not required.issubset(local):
                raise ValueError(f"missing local SDK dependency in {name}")


def check_sdk(name: str, files: dict[str, bytes], report: Report) -> None:
    require(name, files, SDK_REQUIRED, report)
    check_inner_sums(name, files, "SHA256SUMS.txt", "", report)
    members = {f"crates/{crate}" for crate in SDK_CRATES}
    for path in files:
        parts = path.split("/")
        if parts[0] == "crates" and "/".join(parts[:2]) not in members:
            report.fail(f"{name}: unexpected framework crate in SDK: {path}")
        if parts[0] in {"crates", "examples", "sdk-types", "schemas"} and (
            {"build", "target"} & set(parts) or path.lower().endswith((".dll", ".exe", ".zip"))
            or ("plugins" in parts and parts[-1] != ".gitkeep")
        ):
            report.fail(f"{name}: unexpected build artifact in SDK: {path}")

    if "SDK-START.md" in files or b"new demo --lang rust --sdk-path" not in files.get("README.md", b""):
        report.fail(f"{name}: expected the SDK quickstart as README.md only")
    # Inspect archive contents only. Never execute Cargo or the downloaded SDK.
    try:
        for path, data in files.items():
            check_sdk_build_input(path, data)
        check_sdk_manifests(files, members)
    except (AttributeError, KeyError, TypeError, ValueError) as exc:
        report.fail(f"{name}: invalid SDK workspace or Rust example manifest: {exc}")


def check_runtime(name: str, files: dict[str, bytes], report: Report) -> None:
    require(name, files, RUNTIME_REQUIRED, report)
    top = {p.split("/", 1)[0] for p in files}
    for extra in sorted(top - RUNTIME_TOP_LEVEL):
        report.fail(f"{name}: unexpected top-level entry {extra!r}; it would land next to the game EXE")
    for bad in RUNTIME_FORBIDDEN:
        if bad in files:
            report.fail(f"{name}: must not contain {bad}")
    for path in sorted(files):
        if path.lower().endswith(RUNTIME_FORBIDDEN_SUFFIXES):
            report.fail(
                f"{name}: runtime archive must not contain executable or script file {path} "
                "(ship in win64-diagnostics.zip instead)"
            )
    check_inner_sums(name, files, "FableExtMods/SHA256SUMS.txt", "", report)
    check_bundled_table(name, files, report)
    toml = files.get("FableExtMods/_config/fablex.example.toml", b"").decode("utf-8", "replace")
    m = re.search(r"(?m)^\s*overlay_enabled\s*=\s*(true|false)", toml)
    if m:
        report.fail(
            f"{name}: fablex.example.toml sets overlay_enabled = {m.group(1)}; leave it commented so the built-in default applies"
        )
    else:
        report.ok(f"{name}: overlay_enabled is not set, so the built-in default applies")
    if re.search(r"(?m)^\s*recon\s*=\s*true", toml):
        report.fail(f"{name}: fablex.example.toml ships with recon = true")


def check_diagnostics(name: str, files: dict[str, bytes], report: Report) -> None:
    require(name, files, DIAGNOSTICS_REQUIRED, report)
    top = {p.split("/", 1)[0] for p in files}
    for extra in sorted(top - DIAGNOSTICS_TOP_LEVEL):
        report.fail(f"{name}: unexpected top-level entry {extra!r}; diagnostics files must sit under FableExtMods/")
    for bad in DIAGNOSTICS_FORBIDDEN:
        if bad in files:
            report.fail(f"{name}: must not contain {bad}")
    check_inner_sums(name, files, "FableExtMods/SHA256SUMS-diagnostics.txt", "", report)


def check_bundled_table(name: str, files: dict[str, bytes], report: Report) -> None:
    data = files.get(BUNDLED_TABLE)
    if data is None:
        return  # reported by require()
    try:
        table = json.loads(data.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError) as e:
        report.fail(f"{name}: {BUNDLED_TABLE} is not valid JSON: {e}")
        return
    version = table.get("table_version") if isinstance(table, dict) else None
    if (
        not isinstance(table, dict)
        or table.get("game") != "fable"
        or not isinstance(table.get("ids"), dict)
        or not isinstance(version, int)
        or isinstance(version, bool)
        or version < 1
    ):
        report.fail(f"{name}: {BUNDLED_TABLE} is not a FableExt ID table (game, ids, table_version)")
        return
    builds = table.get("builds") or {}
    report.ok(f"{name}: bundled ID table revision {version}, {len(table['ids'])} IDs, {len(builds)} game build(s)")


def verify(folder: Path, tag: str | None) -> Report:
    report = Report()
    sums_file = folder / "SHA256SUMS.txt"
    if not sums_file.is_file():
        report.fail("SHA256SUMS.txt is missing")
        return report
    sums = parse_sums(sums_file.read_text("utf-8"), "SHA256SUMS.txt", report)

    archives = sorted(p for p in folder.iterdir() if p.is_file() and ARCHIVE_RE.match(p.name))
    tags = {ARCHIVE_RE.match(p.name).group("tag") for p in archives}  # type: ignore[union-attr]
    if tag is not None and tags != {tag}:
        report.fail(f"archive tags {sorted(tags)} do not match --tag {tag}")
    elif len(tags) > 1:
        report.fail(f"archives from more than one tag: {sorted(tags)}")

    kinds = {KINDS[ARCHIVE_RE.match(p.name).group("kind")] for p in archives}  # type: ignore[union-attr]
    for kind in sorted(set(KINDS.values()) - kinds):
        report.fail(f"no {kind} archive")

    addons = sorted(p for p in folder.iterdir() if p.is_file() and ADDON_RE.match(p.name))
    if len(addons) != 1:
        report.fail(f"expected one Blender add-on zip (fablex_mesh_tools-<version>.zip), found {len(addons)}")
    for addon in addons:
        check_addon(addon, sums, report)

    sboms = sorted(p for p in folder.iterdir() if p.is_file() and SBOM_RE.match(p.name))
    for sbom_path in sboms:
        m = SBOM_RE.match(sbom_path.name)
        assert m is not None
        if tag is not None and m.group("tag") != tag:
            report.fail(f"{sbom_path.name}: SBOM tag {m.group('tag')} does not match --tag {tag}")
        sbom_bytes = sbom_path.read_bytes()
        expected = sums.get(sbom_path.name)
        if expected is None:
            report.fail(f"{sbom_path.name} is not listed in SHA256SUMS.txt")
        elif sha256(sbom_bytes) != expected:
            report.fail(f"{sbom_path.name} does not match SHA256SUMS.txt")
        try:
            doc = json.loads(sbom_bytes.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError) as e:
            report.fail(f"{sbom_path.name}: invalid CycloneDX JSON: {e}")
        else:
            if (
                not isinstance(doc, dict)
                or doc.get("bomFormat") != "CycloneDX"
                or not isinstance(doc.get("components"), list)
                or len(doc["components"]) == 0
            ):
                report.fail(f"{sbom_path.name}: expected CycloneDX BOM with non-empty components list")
            else:
                report.ok(f"{sbom_path.name}: CycloneDX {doc.get('specVersion')} SBOM ({len(doc['components'])} components)")

    if "SHA256SUMS.txt" in sums:
        report.fail("SHA256SUMS.txt lists itself, so `sha256sum -c` always fails")
    for listed in sums:
        if not (folder / listed).is_file():
            report.fail(f"SHA256SUMS.txt lists {listed}, which is not in the folder")
    shipped_pe_bins: list[tuple[str, str, bytes]] = []
    pdb_index: dict[bytes, tuple[str, PdbSignature]] = {}
    symbols_archive_name: str | None = None
    runtime_entries: set[str] | None = None
    diagnostics_entries: set[str] | None = None

    for archive in archives:
        data = archive.read_bytes()
        expected = sums.get(archive.name)
        if expected is None:
            report.fail(f"{archive.name} is not listed in SHA256SUMS.txt")
        elif sha256(data) != expected:
            report.fail(f"{archive.name} does not match SHA256SUMS.txt")

        try:
            files = read_archive(archive)
        except (zipfile.BadZipFile, tarfile.TarError, OSError) as e:
            report.fail(f"{archive.name}: cannot read archive: {e}")
            continue
        kind = KINDS[ARCHIVE_RE.match(archive.name).group("kind")]  # type: ignore[union-attr]
        check_binaries(archive.name, files, report, kind=kind)
        for path in sorted(files):
            if TEST_MOD_RE.search(path):
                report.fail(f"{archive.name}: {path} belongs to an in-game test mod and must never ship")
        if kind == "runtime":
            check_runtime(archive.name, files, report)
            runtime_entries = {p.casefold() for p in files}
            for rel, blob in files.items():
                if rel.lower().endswith((".dll", ".exe")):
                    shipped_pe_bins.append((archive.name, rel, blob))
        elif kind == "diagnostics":
            check_diagnostics(archive.name, files, report)
            diagnostics_entries = {p.casefold() for p in files}
            for rel, blob in files.items():
                if rel.lower().endswith((".dll", ".exe")):
                    shipped_pe_bins.append((archive.name, rel, blob))
        elif kind == "sdk":
            check_sdk(archive.name, files, report)
            for rel, blob in files.items():
                if rel.lower().endswith((".dll", ".exe")):
                    shipped_pe_bins.append((archive.name, rel, blob))
        elif kind == "symbols":
            symbols_archive_name = archive.name
            pdb_count = 0
            for rel, blob in files.items():
                if rel.lower().endswith(".pdb"):
                    pdb_count += 1
                    sig = pdb_file_signature(blob)
                    if sig is None:
                        report.fail(f"{archive.name}: {rel} is not a valid MSF 7.00 PDB file")
                    else:
                        pdb_index[sig.guid] = (rel, sig)
            if pdb_count == 0:
                report.fail(f"{archive.name}: symbols archive contains no .pdb files")
        elif kind == "mo2":
            require(archive.name, files, MO2_REQUIRED, report)
        elif kind == "vortex":
            require(archive.name, files, VORTEX_REQUIRED, report)
            for p in files:
                if p.lower().endswith((".dll", ".exe")):
                    report.fail(f"{archive.name}: the Vortex extension must not contain binaries ({p})")
        elif kind == "linux":
            require(archive.name, files, LINUX_REQUIRED, report)
            check_inner_sums(archive.name, files, "SHA256SUMS.txt", "", report)
            for bin_name in ("fablex", "fablex-mock"):
                if bin_name in files and not files[bin_name].startswith(b"\x7fELF"):
                    report.fail(f"{archive.name}: {bin_name} is not an ELF binary")
            members = {f"crates/{crate}" for crate in SDK_CRATES}
            if "SDK-START.md" in files or "SDK-START-LINUX.md" in files or b"new demo --lang rust --sdk-path" not in files.get("README.md", b""):
                report.fail(f"{archive.name}: expected the Linux SDK quickstart as README.md only")
            try:
                for path, blob in files.items():
                    check_sdk_build_input(path, blob)
                check_sdk_manifests(files, members)
            except (AttributeError, KeyError, TypeError, ValueError) as exc:
                report.fail(f"{archive.name}: invalid Linux SDK workspace or Rust example manifest: {exc}")
        report.ok(f"{archive.name}: {len(files)} files, {len(data)} bytes, sha256 {sha256(data)[:16]}...")

    if runtime_entries is not None and diagnostics_entries is not None:
        overlap = sorted(runtime_entries & diagnostics_entries)
        if overlap:
            report.fail(
                f"win64-runtime.zip and win64-diagnostics.zip must not overlap ({', '.join(overlap)})"
            )

    if symbols_archive_name is not None:
        matched_bins = 0
        for arch_name, rel, blob in shipped_pe_bins:
            pe_sig = pe64_pdb_signature(blob)
            if pe_sig is None:
                report.fail(
                    f"{arch_name}: {rel} has no RSDS CodeView debug record (expected PDB match in {symbols_archive_name}, #278)"
                )
                continue
            found = pdb_index.get(pe_sig.guid)
            if found is None:
                report.fail(
                    f"{arch_name}: {rel} has no matching PDB in {symbols_archive_name} "
                    f"(guid {pe_sig.guid_hex}, {pe_sig.pdb_name})"
                )
            else:
                pdb_rel, pdb_sig = found
                if pdb_sig.age < pe_sig.age:
                    report.fail(
                        f"{arch_name}: {rel} PDB age mismatch with {pdb_rel} "
                        f"(binary age {pe_sig.age} > pdb age {pdb_sig.age})"
                    )
                else:
                    matched_bins += 1
        report.ok(f"{symbols_archive_name}: verified matching PDB signatures for {matched_bins} shipped PE binary(ies)")
    return report


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("folder", type=Path)
    ap.add_argument("--tag")
    args = ap.parse_args(argv)
    if not args.folder.is_dir():
        print(f"not a folder: {args.folder}", file=sys.stderr)
        return 2
    report = verify(args.folder, args.tag)
    out = io.StringIO()
    for note in report.notes:
        print(f"ok    {note}", file=out)
    for failure in report.failures:
        print(f"FAIL  {failure}", file=out)
    verdict = "FAILED" if report.failures else "passed"
    print(f"Release check {verdict}: {len(report.failures)} problem(s).", file=out)
    print(out.getvalue(), end="")
    return 1 if report.failures else 0


if __name__ == "__main__":
    sys.exit(main())
