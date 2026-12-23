#!/usr/bin/env python3
"""Classify changed PR files into CI job groups for `.github/workflows/ci.yml`.

Standard-library-only script designed to run in a ~4 s sparse-checkout `changes` gate job.
Outputs `rust`, `windows_runtime`, `onboarding`, `blender`, and `e2e` booleans (`true`/`false`)
to `$GITHUB_OUTPUT`. Pushes to `main`, `workflow_dispatch`, API errors, or truncated PR file
lists (>299 files) fail safe to `true` for every job so required checks are never skipped
unsafely.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import sys
import urllib.error
import urllib.request
from collections.abc import Iterable

# Shared patterns that affect every job (workspace manifest, toolchain, or ci.yml itself).
COMMON_PATTERNS: tuple[str, ...] = (
    "Cargo.toml",
    "Cargo.lock",
    ".cargo/**",
    "SLEDGEHAMMER_REV",
    ".github/workflows/ci.yml",
    "scripts/ci/**",
)

JOB_PATTERNS: dict[str, tuple[str, ...]] = {
    "rust": (
        *COMMON_PATTERNS,
        "crates/**",
        "tests/**",
        "sdk-types/**",
        "schemas/**",
        "data/**",
        "examples/**",
        "scripts/**",
        "deny.toml",
    ),
    "windows_runtime": (
        *COMMON_PATTERNS,
        "crates/fablex-proxy/**",
        "crates/fablex-proxy-sledgehammer/**",
        "crates/fablex-stage/**",
        "crates/forzatech-bridge/**",
        "crates/fablex-bridge-api/**",
        "crates/fablex-addrlib/**",
        "crates/fablex-abi/**",
        "crates/fablex-sdk/**",
        "crates/fablex-spatial/**",
        "crates/fablex-scene/**",
        "crates/fablex-script/**",
        "crates/fablex-lua-debug/**",
        "crates/fablex-bxml/**",
        "crates/fablex-character/**",
        "crates/fablex-settings-menu/**",
        "crates/fablex-formats/**",
        "tests/dummy-dx12-host/**",
        "scripts/release/check_pe_imports.py",
    ),
    "onboarding": (
        *COMMON_PATTERNS,
        "crates/**",
        "examples/**",
        "data/addrlib/**",
        "scripts/onboarding/**",
        "docs/src/content/docs/examples/gallery.md",
    ),
    "blender": (
        *COMMON_PATTERNS,
        "blender/**",
        "scripts/blender/**",
        "crates/fablex-cli/**",
        "crates/fablex-formats/**",
        "crates/fablex-character/**",
        "crates/fablex-abi/**",
        "crates/fablex-sdk/**",
        "crates/fablex-spatial/**",
        "crates/fablex-bridge-api/**",
        "crates/fablex-scene/**",
        "crates/fablex-bxml/**",
        "crates/fablex-script/**",
        "crates/fablex-lua-debug/**",
        "crates/fablex-addrlib/**",
    ),
    "e2e": (
        *COMMON_PATTERNS,
        "mo2-plugin/**",
        "vortex-extension/**",
        "tests/e2e/**",
        "schemas/**",
        "sdk-types/**",
        "crates/**",
        "docs/**",
        "scripts/**",
        ".github/workflows/**",
    ),
}


def _glob_to_regex(pattern: str) -> re.Pattern[str]:
    """Compile a repo-relative glob supporting `*` (single segment) and `**` (any depth)."""
    parts: list[str] = ["^"]
    i = 0
    n = len(pattern)
    while i < n:
        if pattern[i : i + 3] == "**/":
            parts.append("(?:.*/)?")
            i += 3
        elif pattern[i : i + 2] == "**":
            parts.append(".*")
            i += 2
        elif pattern[i] == "*":
            parts.append("[^/]*")
            i += 1
        elif pattern[i] == "?":
            parts.append("[^/]")
            i += 1
        else:
            parts.append(re.escape(pattern[i]))
            i += 1
    parts.append("$")
    return re.compile("".join(parts))


_COMPILED_PATTERNS: dict[str, tuple[re.Pattern[str], ...]] = {
    job: tuple(_glob_to_regex(p) for p in pats) for job, pats in JOB_PATTERNS.items()
}


def classify_files(files: Iterable[str]) -> dict[str, bool]:
    """Return `{job_group: should_run}` for the given list of repo-relative paths."""
    normalized = []
    for raw in files:
        cleaned = raw.strip().replace("\\", "/")
        while cleaned.startswith("./"):
            cleaned = cleaned[2:]
        cleaned = cleaned.lstrip("/")
        if cleaned:
            normalized.append(cleaned)
    if not normalized:
        return {job: True for job in JOB_PATTERNS}
    return {
        job: any(rx.match(path) is not None for path in normalized for rx in regexes)
        for job, regexes in _COMPILED_PATTERNS.items()
    }


def fetch_pr_files(repo: str, token: str, pr_number: int, api_url: str) -> list[str] | None:
    """Fetch changed file paths for a PR via GitHub REST API; returns None to fail safe."""
    files: list[str] = []
    headers = {
        "Accept": "application/vnd.github+json",
        "Authorization": f"Bearer {token}",
        "User-Agent": "fable-ext-ci-classifier",
        "X-GitHub-Api-Version": "2022-11-28",
    }
    base = api_url.rstrip("/")
    for page in range(1, 4):
        url = f"{base}/repos/{repo}/pulls/{pr_number}/files?per_page=100&page={page}"
        req = urllib.request.Request(url, headers=headers)
        try:
            with urllib.request.urlopen(req, timeout=20) as resp:
                chunk = json.loads(resp.read().decode("utf-8"))
        except (urllib.error.URLError, TimeoutError, json.JSONDecodeError, OSError):
            return None
        if not isinstance(chunk, list):
            return None
        for entry in chunk:
            if isinstance(entry, dict) and isinstance(entry.get("filename"), str):
                files.append(entry["filename"])
        if len(chunk) < 100:
            return files
    # 300+ files: fail safe and run everything rather than risking pagination truncation.
    return None


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--pr", type=int, help="Pull request number (fetches files via GitHub API)")
    ap.add_argument("--files", nargs="*", help="Explicit file list (for local testing)")
    args = ap.parse_args(argv)

    if args.files is not None:
        results = classify_files(args.files)
        source_note = f"{len(args.files)} explicit file(s)"
    elif args.pr is not None:
        files = fetch_pr_files(
            os.environ["GITHUB_REPOSITORY"],
            os.environ["GH_TOKEN"],
            args.pr,
            os.environ.get("GITHUB_API_URL", "https://api.github.com"),
        )
        if files is None:
            results = {job: True for job in JOB_PATTERNS}
            source_note = "fail-safe (API error or >=300 files)"
        else:
            results = classify_files(files)
            source_note = f"{len(files)} changed file(s) in PR #{args.pr}"
    else:
        results = {job: True for job in JOB_PATTERNS}
        source_note = "non-PR event (all jobs enabled)"

    lines = [f"CI change classification ({source_note}):"]
    for job, enabled in results.items():
        lines.append(f"- `{job}`: `{str(enabled).lower()}`")
    print("\n".join(lines))

    if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(summary, "a", encoding="utf-8") as fh:
            fh.write("## CI path filter\n\n" + "\n".join(lines) + "\n")
    if out := os.environ.get("GITHUB_OUTPUT"):
        with open(out, "a", encoding="utf-8") as fh:
            for job, enabled in results.items():
                fh.write(f"{job}={'true' if enabled else 'false'}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
