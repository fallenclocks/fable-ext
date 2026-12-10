#!/usr/bin/env python3
"""Standalone, CWD-independent Python 3.12 E2E test runner for FableExt Phase 0.

Usage examples:
    python3 tests/e2e/run_e2e.py --selfcheck
    python3 tests/e2e/run_e2e.py --tier 1
    python3 tests/e2e/run_e2e.py --tier 2
    python3 tests/e2e/run_e2e.py --tier 3
    python3 tests/e2e/run_e2e.py --tier 4
    python3 tests/e2e/run_e2e.py --all
    python3 tests/e2e/run_e2e.py --list [--tier 1|--all|--selfcheck]
"""

from __future__ import annotations

import argparse
import importlib.util
import os
import shlex
import shutil
import subprocess
import sys
from collections.abc import Sequence
from pathlib import Path

E2E_DIR: Path = Path(__file__).resolve().parent
DEFAULT_REPO_ROOT: Path = Path(__file__).resolve().parents[2]
PYTEST_INI: Path = E2E_DIR / "pytest.ini"


def resolve_pytest_cmd() -> list[str] | None:
    """Resolve an executable ``pytest`` command cleanly across Linux pipx and Windows venvs."""
    override = os.environ.get("FABLEX_PYTEST")
    if override is not None and override.strip():
        raw_override = override.strip()
        if Path(raw_override).is_file():
            return [raw_override]
        try:
            parts = shlex.split(raw_override, posix=(os.name != "nt"))
        except ValueError:
            return None
        if not parts:
            return None
        exe = parts[0]
        if Path(exe).is_file() or shutil.which(exe) is not None:
            return parts
        return None

    which_pytest = shutil.which("pytest")
    if which_pytest:
        return [which_pytest]

    if os.name != "nt":
        pipx_pytest = Path("/opt/pipx/bin/pytest")
        if pipx_pytest.is_file() and os.access(pipx_pytest, os.X_OK):
            return [str(pipx_pytest)]

    if importlib.util.find_spec("pytest") is not None:
        return [sys.executable, "-m", "pytest"]

    return None


def build_parser() -> argparse.ArgumentParser:
    """Construct the CLI argument parser for ``run_e2e.py``."""
    parser = argparse.ArgumentParser(
        prog="run_e2e.py",
        description=(
            "Run FableExt opaque-box E2E test tiers (defaults to --all when no "
            "selection flag or --list is supplied). Any unrecognized flags are "
            "forwarded directly to pytest."
        ),
    )
    group = parser.add_mutually_exclusive_group()
    group.add_argument(
        "--tier",
        action="append",
        type=int,
        choices=(1, 2, 3, 4),
        help="Run a single E2E tier (1=Core, 2=Edge/BVA/FX-E*, 3=Pairwise, 4=Scenarios).",
    )
    group.add_argument(
        "--all",
        action="store_true",
        help="Run all 4 E2E tiers (tier1 or tier2 or tier3 or tier4).",
    )
    group.add_argument(
        "--selfcheck",
        action="store_true",
        help="Run only the standalone harness self-check tests.",
    )
    parser.add_argument(
        "--list",
        action="store_true",
        dest="list_only",
        help="Collect and list matching tests without executing them (--collect-only -q).",
    )
    parser.add_argument(
        "--repo-root",
        type=Path,
        default=DEFAULT_REPO_ROOT,
        help="Path to the fable-ext repository root (default: auto-detected from script location).",
    )
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    """CLI entrypoint mirroring pytest exit codes verbatim (including 5 for 0 collected)."""
    parser = build_parser()
    args, passthrough = parser.parse_known_args(argv)

    selected_tier: int | None = None
    if args.tier is not None:
        if len(args.tier) > 1:
            parser.error("--tier may only be specified once")
        selected_tier = args.tier[0]

    if passthrough and passthrough[0] == "--":
        passthrough = passthrough[1:]

    repo_root = args.repo_root.resolve()
    if not repo_root.is_dir():
        print(f"error: --repo-root does not exist or is not a directory: {repo_root}", file=sys.stderr)
        return 2

    pytest_cmd = resolve_pytest_cmd()
    if pytest_cmd is None:
        print(
            "error: could not locate pytest (checked $FABLEX_PYTEST, PATH, /opt/pipx/bin/pytest, "
            "and current interpreter).",
            file=sys.stderr,
        )
        return 2

    marker_args: list[str] = []
    if args.selfcheck:
        marker_args = ["-m", "selfcheck"]
    elif selected_tier is not None:
        marker_args = ["-m", f"tier{selected_tier}"]
    elif args.all or not args.list_only:
        marker_args = ["-m", "tier1 or tier2 or tier3 or tier4"]

    list_args = ["--collect-only", "-q"] if args.list_only else []

    cmd = [
        *pytest_cmd,
        "-c",
        str(PYTEST_INI),
        f"--rootdir={E2E_DIR}",
        str(E2E_DIR),
        *marker_args,
        *list_args,
        *passthrough,
    ]

    env = dict(os.environ)
    env["FABLEX_REPO_ROOT"] = str(repo_root)

    try:
        proc = subprocess.run(cmd, env=env, check=False)
    except OSError as exc:
        print(f"error: failed to execute pytest command {cmd!r}: {exc}", file=sys.stderr)
        return 2
    return proc.returncode


if __name__ == "__main__":
    raise SystemExit(main())
