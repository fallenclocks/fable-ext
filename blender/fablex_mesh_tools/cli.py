# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (c) 2026 FableExt contributors
"""Runs the fablex CLI and reads its JSON. No Blender imports, so it is testable with plain Python.

The add-on keeps no mesh logic of its own: every check, conversion and file format lives in
`fablex mesh`. This module only finds the program, runs it and turns its JSON into findings.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
from dataclasses import dataclass, field
from pathlib import Path

#: Oldest fablex this add-on works with (it needs `mesh build` and `mesh export`).
MIN_CLI_VERSION = (0, 1, 0)

#: Environment variable that overrides the fablex path (used by tests and CI).
ENV_VAR = "FABLEX"


class CliError(RuntimeError):
    """fablex could not be found or run, or printed something that is not the expected JSON."""


@dataclass
class Finding:
    """One diagnostic from `fablex mesh check` or `build`."""

    code: str
    severity: str
    what: str
    why: str = ""
    how_to_fix: str = ""
    #: Object (or bone) name after the `#` in the diagnostic's location, if any.
    target: str | None = None

    @property
    def is_error(self) -> bool:
        return self.severity == "error"


@dataclass
class Report:
    """Parsed `fablex check --json` envelope, plus the build block when there is one."""

    ok: bool
    findings: list[Finding] = field(default_factory=list)
    build: dict | None = None

    @property
    def errors(self) -> list[Finding]:
        return [f for f in self.findings if f.is_error]

    def codes(self) -> list[str]:
        return [f.code for f in self.findings]


def parse_version(text: str) -> tuple[int, int, int] | None:
    """`fablex 0.1.0` -> (0, 1, 0)."""
    m = re.search(r"(\d+)\.(\d+)\.(\d+)", text)
    if not m:
        return None
    return (int(m.group(1)), int(m.group(2)), int(m.group(3)))


def find_fablex(preferred: str = "") -> str:
    """Path of the fablex program: the add-on setting, then $FABLEX, then PATH."""
    for candidate in (preferred, os.environ.get(ENV_VAR, "")):
        if candidate:
            p = Path(bpy_abspath(candidate))
            if p.is_file():
                return str(p)
            raise CliError(f"fablex was not found at '{candidate}'. Fix the path in the add-on preferences.")
    found = shutil.which("fablex")
    if found:
        return found
    raise CliError(
        "fablex was not found. Install FableExt's tools and set the path to fablex "
        "in Edit > Preferences > Add-ons > FableExt Mesh Tools."
    )


def bpy_abspath(path: str) -> str:
    """Resolves Blender's `//` relative paths when running inside Blender."""
    if path.startswith("//"):
        try:
            import bpy  # noqa: PLC0415

            return bpy.path.abspath(path)
        except ImportError:
            return path[2:]
    return path


def _run(exe: str, args: list[str], timeout: float = 300.0) -> subprocess.CompletedProcess:
    try:
        return subprocess.run(  # noqa: S603 - fixed program, argument list, no shell
            [exe, *args],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout,
            check=False,
        )
    except OSError as e:
        raise CliError(f"could not run fablex ({exe}): {e}") from e
    except subprocess.TimeoutExpired as e:
        raise CliError(f"fablex did not finish within {timeout:.0f} seconds") from e


def check_version(exe: str) -> tuple[int, int, int]:
    """Returns the CLI version, or raises when it is too old or unreadable."""
    out = _run(exe, ["--version"], timeout=30)
    version = parse_version(out.stdout)
    if version is None:
        raise CliError(f"'{exe}' did not report a version; is it fablex?")
    if version < MIN_CLI_VERSION:
        need = ".".join(map(str, MIN_CLI_VERSION))
        have = ".".join(map(str, version))
        raise CliError(f"fablex {have} is too old for this add-on; it needs {need} or newer.")
    return version


def _target(location: str | None) -> str | None:
    if not location or "#" not in location:
        return None
    return location.rsplit("#", 1)[1] or None


def parse_report(envelope: dict, build: dict | None = None) -> Report:
    """Turns a `fablex check --json` envelope into a Report."""
    findings = [
        Finding(
            code=d.get("code", ""),
            severity=d.get("severity", ""),
            what=d.get("what", ""),
            why=d.get("why", ""),
            how_to_fix=d.get("how_to_fix", ""),
            target=_target(d.get("location")),
        )
        for d in envelope.get("diagnostics", [])
    ]
    return Report(ok=bool(envelope.get("ok")), findings=findings, build=build)


def _json_or_error(proc: subprocess.CompletedProcess, what: str) -> dict:
    try:
        return json.loads(proc.stdout)
    except json.JSONDecodeError:
        msg = (proc.stderr or proc.stdout).strip().splitlines()
        raise CliError(f"{what} failed: {msg[-1] if msg else 'no output'}") from None


def _common(sidecar: str | None, skeleton: str | None, mod_dir: str | None) -> list[str]:
    args: list[str] = []
    if sidecar:
        args += ["--sidecar", sidecar]
    if skeleton:
        args += ["--skeleton", skeleton]
    if mod_dir:
        args += ["--mod", mod_dir]
    return args


def check(
    exe: str,
    gltf: str,
    sidecar: str | None = None,
    skeleton: str | None = None,
    mod_dir: str | None = None,
) -> Report:
    """`fablex mesh check <gltf> --json`."""
    proc = _run(exe, ["mesh", "check", gltf, "--json", *_common(sidecar, skeleton, mod_dir)])
    return parse_report(_json_or_error(proc, "fablex mesh check"))


def build(
    exe: str,
    gltf: str,
    out: str | None = None,
    layout: str | None = None,
    sidecar: str | None = None,
    skeleton: str | None = None,
    mod_dir: str | None = None,
) -> Report:
    """`fablex mesh build <gltf> --json`. The report's `build` is None when nothing was written."""
    args = ["mesh", "build", gltf, "--json", *_common(sidecar, skeleton, mod_dir)]
    if out:
        args += ["--out", out]
    if layout:
        args += ["--layout", layout]
    proc = _run(exe, args)
    data = _json_or_error(proc, "fablex mesh build")
    return parse_report(data.get("check", {}), data.get("build"))


def export(exe: str, modelbin: str, out: str, skeleton_only: bool = False) -> None:
    """`fablex mesh export <modelbin> -o <out> [--skeleton-only]`."""
    args = ["mesh", "export", modelbin, "--out", out]
    if skeleton_only:
        args.append("--skeleton-only")
    proc = _run(exe, args)
    if proc.returncode != 0:
        msg = (proc.stderr or proc.stdout).strip().splitlines()
        raise CliError(msg[-1] if msg else "fablex mesh export failed")


def layouts(exe: str) -> list[dict]:
    """`fablex mesh layouts --json`."""
    return _json_or_error(_run(exe, ["mesh", "layouts", "--json"], timeout=30), "fablex mesh layouts")


def parse_fits(raw: str) -> list[str]:
    """Splits comma/whitespace-separated body family IDs, preserving order without duplicates."""
    seen: set[str] = set()
    out: list[str] = []
    for part in re.split(r"[\s,]+", raw.strip()):
        if part and part not in seen:
            seen.add(part)
            out.append(part)
    return out


def layout_enum_items(raw_layouts: list[dict] | None) -> list[tuple[str, str, str]]:
    """Converts `fablex mesh layouts --json` output into Blender EnumProperty items."""
    items: list[tuple[str, str, str]] = [
        ("GAME", "Game layout", "The game's default layout (auto-selected by fablex)"),
    ]
    seen = {"GAME"}
    source = (
        raw_layouts
        if raw_layouts
        else [
            {
                "id": "synthetic-v1",
                "summary": "Test layout: checks the whole pipeline, the game cannot load it",
                "loads_in_game": False,
            }
        ]
    )
    for entry in source:
        lid = str(entry.get("id", "")).strip()
        if not lid or lid in seen:
            continue
        seen.add(lid)
        loads = bool(entry.get("loads_in_game"))
        label = lid if loads else f"{lid} (test)"
        summary = str(entry.get("summary", ""))
        items.append((lid, label, summary))
    return items


def write_sidecar(path: str, data: dict) -> None:
    """Writes a `<name>.fablex.json` sidecar (schema 1), leaving out empty values."""
    clean = {"schema": 1}
    for key in ("target", "family", "fits", "slot", "materials", "morphs", "skeleton", "reference", "max_influences"):
        value = data.get(key)
        if value not in (None, "", [], {}, 0):
            clean[key] = value
    Path(path).write_text(json.dumps(clean, indent=2) + "\n", encoding="utf-8")
