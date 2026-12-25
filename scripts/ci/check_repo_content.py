#!/usr/bin/env python3
"""Fail when git tracks something that looks like a game file or a program (CLEAN_ROOM.md).

The repository must never hold game code, binaries, extracted assets or keys. Only small,
hand-written fixtures are allowed: anything binary-looking must be listed in ``ALLOWED``
with the SHA-256 of its contents.

Standard-library only. ``tests/e2e/test_repo_content_guard.py`` plants forbidden files and
checks that this script refuses them.
"""

from __future__ import annotations

import argparse
import hashlib
import subprocess
import sys
from pathlib import Path

MAX_BYTES = 1024 * 1024

# Handwritten synthetic fixtures. The contents are pinned as well as the path.
ALLOWED: dict[str, str] = {
    "examples/bxml-economy-rebalance/assets/Media/Data/Economy.bxml": (
        "7560e3f76a65f8d3a1eb9440b5c4540cc1d4f10bde154d4c65dc18936cae7187"
    ),
    # Original artwork: examples/texture-swap/src/cloak.png, drawn by a script, exported as
    # BC1 with mipmaps and packed with `fablex texture pack --srgb`.
    "examples/texture-swap/assets/Media/Characters/Hero/cloak_diffuse.swatchbin": (
        "7e571ee18fe77de762b477a890ff04ede093464e76babfd8fbf1faa13d3678fd"
    ),
}

FORBIDDEN_SUFFIXES = (
    ".exe",
    ".dll",
    ".pdb",
    ".sys",
    ".pak",
    ".zip",
    ".minizip",
    ".slt",
    ".modelbin",
    ".swatchbin",
    ".materialbin",
    ".shaderbin",
    ".pb",
    ".str",
    ".bxml",
    ".dmp",
    ".key",
    ".pem",
    ".pfx",
)

# Windows (PE) and Linux (ELF) programs, under any name or extension.
PROGRAM_MAGIC = (b"MZ", b"\x7fELF")


def tracked_files(repo: Path) -> list[str]:
    out = subprocess.run(
        ["git", "-C", str(repo), "ls-files", "-z"], check=True, capture_output=True
    ).stdout
    return [p for p in out.decode("utf-8", "surrogateescape").split("\0") if p]


def find_problems(repo: Path) -> list[tuple[str, str]]:
    """Returns ``(path, reason)`` for every tracked file that must not be in the repository."""
    problems: list[tuple[str, str]] = []
    files = tracked_files(repo)
    for allowed in ALLOWED:
        if allowed not in files:
            problems.append((allowed, "allow-listed file is missing; update ALLOWED"))
    for rel in files:
        path = repo / rel
        if path.is_symlink() or not path.is_file():
            continue
        data = path.read_bytes()
        if rel in ALLOWED:
            if hashlib.sha256(data).hexdigest() != ALLOWED[rel]:
                problems.append((rel, "allow-listed file does not match its pinned SHA-256"))
        elif rel.lower().endswith(FORBIDDEN_SUFFIXES):
            problems.append((rel, "binary or game-format file is tracked in git"))
        elif data.startswith(PROGRAM_MAGIC):
            problems.append((rel, "file has an executable header (PE or ELF)"))
        if len(data) > MAX_BYTES and Path(rel).name != "package-lock.json":
            problems.append((rel, "file over 1 MiB is tracked in git"))
    return problems


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--repo", type=Path, default=Path("."), help="repository root")
    args = parser.parse_args(argv)
    problems = find_problems(args.repo)
    for rel, reason in problems:
        print(f"::error file={rel}::{reason}")
    if not problems:
        print("No game files, programs or large files are tracked.")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
