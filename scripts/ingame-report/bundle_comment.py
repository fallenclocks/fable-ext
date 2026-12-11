#!/usr/bin/env python3
"""Sticky pull request comment that links to the self-test bundle for the PR's latest commit.

Run by .github/workflows/selftest-bundle-link.yml (workflow_run after "Self-test bundle")
from the default branch's copy of this file. It reads the bundle run and its artifacts
through the GitHub API and keeps ONE comment per pull request up to date: it is edited in
place on every new push, never posted again.

Pull requests that do not need the bundle (no in-game test or bundle paths changed, the
same check the workflow's first job makes) get no comment; one that already has the
comment from an earlier push gets it edited to say the bundle is not needed any more.

Security: nothing from the pull request reaches a shell or this comment except numbers
and commit SHAs from GitHub's own API. The run ID comes from the workflow_run event.
The comment never contains the in-game report marker, so the in-game test gate ignores it.

Standard library only; shares the API client with verify_report.py.
"""

from __future__ import annotations

import argparse
import os
import sys
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent))
from verify_report import (
    DOCS_URL_PATH,
    GitHub,
    bundle_files,
    load_patterns,
    pr_files,
    prs_for_head,
)

STICKY_MARKER = "<!-- fablex-selftest-bundle-link -->"
BUNDLE_ARTIFACT = "fable-ext-selftest-win64"
BOT_LOGIN = "github-actions[bot]"


def _short(sha: str) -> str:
    return sha[:12]


def _mb(size: int) -> str:
    return f"{size / (1024 * 1024):.0f} MB" if size >= 1024 * 1024 else f"{max(size // 1024, 1)} KB"


def render(run: dict[str, Any], artifact: dict[str, Any] | None, server: str, repo: str) -> str | None:
    """Comment body for the run's current state, or None when the comment should stay as is."""
    sha = run["head_sha"]
    run_url = f"{server}/{repo}/actions/runs/{run['id']}"
    docs = f"{server}/{repo}/{DOCS_URL_PATH}"
    lines = [STICKY_MARKER, "### Self-test bundle", ""]
    status, conclusion = run.get("status"), run.get("conclusion")

    if status != "completed":
        lines.append(
            f"Building the bundle for commit `{_short(sha)}`. This comment gets the download link when it "
            f"finishes (about 10 minutes). [Build log]({run_url})"
        )
    elif conclusion == "success" and artifact is not None:
        url = f"{server}/{repo}/actions/runs/{run['id']}/artifacts/{artifact['id']}"
        expires = str(artifact.get("expires_at") or "")[:10]
        until = f", available until {expires}" if expires else ""
        size = _mb(int(artifact.get("size_in_bytes") or 0))
        lines += [
            (
                f"**[Download {BUNDLE_ARTIFACT}.zip]({url})** for commit `{_short(sha)}` ({size}{until}). "
                "You need to be signed in to GitHub to download it."
            ),
            "",
            "1. Unblock the zip (right-click > Properties > Unblock), extract it and read `README.txt`.",
            "2. Double-click `Run-SelfTest.cmd` (Cyberpunk 2077 until Fable is out).",
            (
                "3. When it finishes it offers to post the result here with your own GitHub account "
                "(needs the GitHub CLI, `gh`, signed in). Otherwise paste the comment it copied to your clipboard."
            ),
            "",
            f"[Build log]({run_url}) · [About in-game test reports]({docs})",
        ]
    elif conclusion == "success":
        lines += [f"The build for commit `{_short(sha)}` finished but its bundle has expired or is missing. [Build log]({run_url})"]
    elif conclusion in ("failure", "timed_out", "startup_failure", "action_required"):
        lines.append(
            f"The bundle for commit `{_short(sha)}` did not build ({conclusion}), so there is nothing to test yet. "
            f"[Build log]({run_url})"
        )
    else:
        # cancelled, skipped, neutral, stale: usually a newer push superseded this run.
        return None
    lines += ["", f"<!-- run {run['id']} attempt {run.get('run_attempt', 1)} commit {sha} -->"]
    return "\n".join(lines) + "\n"


def render_not_needed(run: dict[str, Any], server: str, repo: str) -> str:
    sha = run["head_sha"]
    docs = f"{server}/{repo}/{DOCS_URL_PATH}"
    return (
        f"{STICKY_MARKER}\n### Self-test bundle\n\n"
        f"Not built for commit `{_short(sha)}`: this pull request no longer changes any in-game test path, "
        f"so no in-game test report is needed. [About in-game test reports]({docs})\n\n"
        f"<!-- run {run['id']} attempt {run.get('run_attempt', 1)} commit {sha} not-needed -->\n"
    )


def find_artifact(gh: GitHub, run_id: int) -> dict[str, Any] | None:
    got = gh.try_get(f"actions/runs/{run_id}/artifacts?per_page=100") or {}
    for art in got.get("artifacts", []):
        if art.get("name") == BUNDLE_ARTIFACT and not art.get("expired"):
            return art
    return None


def find_sticky(gh: GitHub, number: int) -> dict[str, Any] | None:
    for c in gh.pages(f"issues/{number}/comments"):
        if (c.get("user") or {}).get("login") == BOT_LOGIN and STICKY_MARKER in (c.get("body") or ""):
            return c
    return None


def upsert(gh: GitHub, number: int, body: str) -> str:
    existing = find_sticky(gh, number)
    if existing is None:
        gh.send("POST", f"issues/{number}/comments", {"body": body})
        return "posted"
    if existing.get("body") == body:
        return "unchanged"
    gh.send("PATCH", f"issues/comments/{existing['id']}", {"body": body})
    return "updated"


def run(gh: GitHub, run_id: int, server: str) -> list[str]:
    r = gh.get(f"actions/runs/{run_id}")
    if r.get("event") != "pull_request":
        return [f"run {run_id} is a {r.get('event')} run; nothing to do"]
    artifact = find_artifact(gh, run_id) if r.get("status") == "completed" else None
    body = render(r, artifact, server, gh.repo)
    if body is None:
        return [f"run {run_id} ended {r.get('conclusion')}; comment left as is"]
    # Only pull requests whose head is still this commit: an older build finishing late
    # never replaces the link to a newer one.
    out = []
    patterns = load_patterns()
    for number in prs_for_head(gh, r["head_sha"]):
        if bundle_files(pr_files(gh, number), patterns):
            out.append(f"#{number}: {upsert(gh, number, body)}")
        elif find_sticky(gh, number) is not None:
            out.append(f"#{number}: {upsert(gh, number, render_not_needed(r, server, gh.repo))}")
        else:
            out.append(f"#{number}: bundle not needed; no comment")
    return out or [f"no open pull request has head {r['head_sha']}; nothing to do"]


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--run-id", type=int, required=True, help="the Self-test bundle workflow run")
    args = ap.parse_args(argv)
    gh = GitHub(
        os.environ["GITHUB_REPOSITORY"],
        os.environ["GH_TOKEN"],
        os.environ.get("GITHUB_API_URL", "https://api.github.com"),
    )
    for line in run(gh, args.run_id, os.environ.get("GITHUB_SERVER_URL", "https://github.com")):
        print(line)
    return 0


if __name__ == "__main__":
    sys.exit(main())
