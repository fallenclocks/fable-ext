#!/usr/bin/env python3
"""Decide whether a pull request needs the self-test bundle built.

Run by the first job of .github/workflows/selftest-bundle.yml. The bundle is needed when
the pull request changes a path on .github/ingame-test/required-paths.txt (the same list,
`!` exclusions included, that the in-game test gate uses to ask for a report) or one of
the bundle's own inputs (verify_report.BUNDLE_EXTRA_PATTERNS). Pushes to main and manual
runs always build; the workflow does not call this script for them.

Writes `needed=true|false` to $GITHUB_OUTPUT and the matching files to the job summary.
Standard library only; shares the API client and path matching with verify_report.py.
"""

from __future__ import annotations

import argparse
import os
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from verify_report import GitHub, bundle_files, load_patterns, pr_files


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--pr", type=int, required=True, help="pull request number")
    args = ap.parse_args(argv)
    gh = GitHub(
        os.environ["GITHUB_REPOSITORY"],
        os.environ["GH_TOKEN"],
        os.environ.get("GITHUB_API_URL", "https://api.github.com"),
    )
    files = pr_files(gh, args.pr)
    hits = bundle_files(files, load_patterns())
    needed = bool(hits)
    if needed:
        lines = [f"Bundle needed: {len(hits)} of {len(files)} changed files are on in-game test or bundle paths.", ""]
        lines += [f"- `{f}`" for f in hits[:20]]
    else:
        lines = [f"Bundle not needed: none of the {len(files)} changed files are on in-game test or bundle paths."]
    print("\n".join(lines))
    if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(summary, "a", encoding="utf-8") as fh:
            fh.write("## Self-test bundle\n\n" + "\n".join(lines) + "\n")
    if out := os.environ.get("GITHUB_OUTPUT"):
        with open(out, "a", encoding="utf-8") as fh:
            fh.write(f"needed={'true' if needed else 'false'}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
