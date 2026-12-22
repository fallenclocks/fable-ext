#!/usr/bin/env python3
"""In-game test gate for pull requests.

Run by .github/workflows/ingame-test-gate.yml from the default branch's copy of this file,
never from the pull request's. It reads the pull request through the GitHub API only (it
never checks out or runs pull request code) and sets the "In-game test" commit status on
the pull request's head commit.

A report is the one-line JSON file the self-test runner writes (ingame-report.json),
pasted in a pull request comment by scripts/selftest/ingame-report.ps1. It is accepted
when:

- its commit is the PR head, or an earlier PR commit after which no risky path changed,
- its bundle hash matches a "Self-test bundle" CI build of that commit,
- it passed (verdict PASSED, "full" scenario run, bundle not modified).

A report signed with a key in .github/ingame-test/allowed_signers gets the
"verified in game" label. An unsigned report counts only when a maintainer posted it.
PRs that change no path in .github/ingame-test/required-paths.txt pass without a report.

The report proves which build was tested, not that the run was honest: anyone can edit a
file on their own PC. Signatures say which trusted tester vouches for it.

Standard library only. `--parse-only FILE` checks a comment or report file offline.
"""

from __future__ import annotations

import argparse
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.error
import urllib.parse
import urllib.request
import zipfile
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

REPORT_FORMAT = "fablex-ingame-report/1"
SIGN_NAMESPACE = "fablex-ingame-report"
MARKER = "<!-- fablex-ingame-report -->"
STATUS_CONTEXT = "In-game test"
LABEL_VERIFIED = "verified in game"
LABEL_WAIVED = "in-game test waived"
BUNDLE_WORKFLOW = "selftest-bundle.yml"
MANIFEST_ARTIFACT = "selftest-bundle-manifest"
TRUSTED_ASSOCIATIONS = {"OWNER", "MEMBER", "COLLABORATOR"}
REQUIRED_SCENARIOS = {"full"}
DOCS_URL_PATH = "blob/main/CONTRIBUTING.md#in-game-test-reports"

ROOT = Path(__file__).resolve().parents[2]
PATHS_FILE = ROOT / ".github" / "ingame-test" / "required-paths.txt"
SIGNERS_FILE = ROOT / ".github" / "ingame-test" / "allowed_signers"

_JSON_BLOCK = re.compile(r"^```json fablex-ingame-report[ \t]*\n(.*?)\n```", re.DOTALL | re.MULTILINE)
_SIG_BLOCK = re.compile(r"^```text fablex-ingame-signature[ \t]*\n(.*?)\n```", re.DOTALL | re.MULTILINE)
_HEX40 = re.compile(r"^[0-9a-f]{40}$")
_HEX64 = re.compile(r"^[0-9a-f]{64}$")


# --------------------------------------------------------------------------------------
# Paths
# --------------------------------------------------------------------------------------
def load_patterns(path: Path = PATHS_FILE) -> list[str]:
    out = []
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if line and not line.startswith("#"):
            out.append(line)
    return out


def glob_to_regex(pattern: str) -> re.Pattern[str]:
    """`**` matches across folders, `*` and `?` stay inside one folder."""
    i, out = 0, ""
    while i < len(pattern):
        c = pattern[i]
        if pattern.startswith("**/", i):
            out += "(?:.*/)?"
            i += 3
        elif pattern.startswith("**", i):
            out += ".*"
            i += 2
        elif c == "*":
            out += "[^/]*"
            i += 1
        elif c == "?":
            out += "[^/]"
            i += 1
        else:
            out += re.escape(c)
            i += 1
    return re.compile("^" + out + "$")


def risky_files(files: list[str], patterns: list[str]) -> list[str]:
    """Files matching a pattern and no `!pattern` exclusion."""
    include = [glob_to_regex(p) for p in patterns if not p.startswith("!")]
    exclude = [glob_to_regex(p[1:]) for p in patterns if p.startswith("!")]
    return [
        f for f in files if any(r.match(f) for r in include) and not any(r.match(f) for r in exclude)
    ]


# What the "Self-test bundle" workflow checks besides the binaries: its own scripts, test
# mods, the WARP host and this list. A pull request touching these builds the bundle even
# when the in-game test gate would not ask for a report, so the bundle's own CI still runs.
BUNDLE_EXTRA_PATTERNS = (
    ".github/ingame-test/**",
    ".github/workflows/selftest-bundle.yml",
    "scripts/selftest/**",
    "tests/selftest/**",
    "tests/bench-mods/**",
    "tests/dummy-dx12-host/**",
)


def bundle_files(files: list[str], patterns: list[str]) -> list[str]:
    """Files that make a pull request build the self-test bundle.

    The in-game test paths (`patterns`, from required-paths.txt) plus the bundle's own
    inputs. Used by the Self-test bundle workflow and its sticky link comment, so the bundle
    is built exactly when a report can be asked for and the two never drift apart.
    """
    return risky_files(files, [*patterns, *BUNDLE_EXTRA_PATTERNS])


def pr_files(gh: "GitHub", pr_number: int) -> list[str]:
    return [f["filename"] for f in gh.pages(f"pulls/{pr_number}/files")]


# --------------------------------------------------------------------------------------
# Reports
# --------------------------------------------------------------------------------------
def extract_blocks(body: str) -> tuple[str | None, str | None]:
    """Return (report JSON line, armored signature) from a comment body."""
    body = body.replace("\r\n", "\n")
    m = _JSON_BLOCK.search(body)
    if not m:
        return None, None
    report = m.group(1).strip()
    s = _SIG_BLOCK.search(body)
    sig = s.group(1).strip() if s else None
    return report, sig


def check_report(text: str) -> tuple[dict[str, Any] | None, list[str]]:
    """Schema and pass/fail checks that need nothing but the report itself."""
    try:
        data = json.loads(text)
    except json.JSONDecodeError as e:
        return None, [f"report is not valid JSON ({e.msg})"]
    if not isinstance(data, dict):
        return None, ["report is not a JSON object"]
    problems = []
    if data.get("format") != REPORT_FORMAT:
        problems.append(f"unknown report format {data.get('format')!r}")
    if not _HEX40.match(str(data.get("commit", ""))):
        problems.append("report has no full commit hash (bundle not built by CI?)")
    if not _HEX64.match(str(data.get("bundle_sha256", ""))):
        problems.append("report has no bundle hash")
    if data.get("bundle_modified") is not False:
        problems.append("the bundle was changed after CI built it")
    if data.get("verdict") != "PASSED":
        problems.append(f"the run did not pass (verdict {data.get('verdict')!r})")
    missing = REQUIRED_SCENARIOS - set(data.get("scenarios") or [])
    if missing:
        problems.append("scenario not run: " + ", ".join(sorted(missing)))
    return data, problems


def _ssh_keygen(args: list[str], data: bytes | None = None) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(["ssh-keygen", *args], input=data, capture_output=True, timeout=30, check=False)


def verify_signature(report: str, signature: str, signers: Path = SIGNERS_FILE) -> tuple[str | None, str]:
    """Return (trusted principal or None, explanation)."""
    if shutil.which("ssh-keygen") is None:
        return None, "ssh-keygen is not installed on the checker"
    data = report.encode("utf-8")
    with tempfile.TemporaryDirectory() as tmp:
        sig_path = Path(tmp, "report.sig")
        sig_path.write_text(signature + "\n", encoding="ascii", errors="replace")
        if signers.exists():
            found = _ssh_keygen(["-Y", "find-principals", "-s", str(sig_path), "-f", str(signers)])
            for principal in found.stdout.decode("utf-8", "replace").split():
                ok = _ssh_keygen(
                    ["-Y", "verify", "-f", str(signers), "-I", principal, "-n", SIGN_NAMESPACE, "-s", str(sig_path)],
                    data,
                )
                if ok.returncode == 0:
                    return principal, f"signed by trusted tester {principal}"
        raw = _ssh_keygen(["-Y", "check-novalidate", "-n", SIGN_NAMESPACE, "-s", str(sig_path)], data)
        if raw.returncode == 0:
            return None, "signed, but with a key that is not on the trusted tester list"
        return None, "the signature does not match this report"


# --------------------------------------------------------------------------------------
# GitHub API
# --------------------------------------------------------------------------------------
class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args: Any, **kwargs: Any) -> None:
        return None


class GitHub:
    def __init__(self, repo: str, token: str, api: str = "https://api.github.com") -> None:
        self.repo, self.token, self.api = repo, token, api.rstrip("/")
        self._plain = urllib.request.build_opener(_NoRedirect)

    def _request(self, method: str, url: str, body: Any = None) -> tuple[int, bytes, Any]:
        if not url.startswith("http"):
            url = f"{self.api}/repos/{self.repo}/{url.lstrip('/')}"
        req = urllib.request.Request(url, method=method)
        req.add_header("Authorization", f"Bearer {self.token}")
        req.add_header("Accept", "application/vnd.github+json")
        req.add_header("X-GitHub-Api-Version", "2022-11-28")
        req.add_header("User-Agent", "fablex-ingame-test-gate")
        data = None
        if body is not None:
            data = json.dumps(body).encode()
            req.add_header("Content-Type", "application/json")
        try:
            with self._plain.open(req, data=data, timeout=60) as r:
                return r.status, r.read(), r.headers
        except urllib.error.HTTPError as e:
            return e.code, e.read(), e.headers

    def get(self, path: str) -> Any:
        code, raw, _ = self._request("GET", path)
        if code != 200:
            raise RuntimeError(f"GET {path}: HTTP {code} {raw[:200]!r}")
        return json.loads(raw)

    def try_get(self, path: str) -> Any | None:
        code, raw, _ = self._request("GET", path)
        return json.loads(raw) if code == 200 else None

    def pages(self, path: str, key: str | None = None, limit: int = 30) -> list[Any]:
        out: list[Any] = []
        sep = "&" if "?" in path else "?"
        for page in range(1, limit + 1):
            got = self.get(f"{path}{sep}per_page=100&page={page}")
            items = got[key] if key else got
            out.extend(items)
            if len(items) < 100:
                break
        return out

    def send(self, method: str, path: str, body: Any = None) -> int:
        code, raw, _ = self._request(method, path, body)
        if code >= 400:
            print(f"::warning::{method} {path}: HTTP {code} {raw[:200]!r}")
        return code

    def download(self, url: str) -> bytes | None:
        code, raw, headers = self._request("GET", url)
        if code in (301, 302, 303, 307, 308):
            # The artifact store rejects our token: fetch the signed URL without it.
            loc = headers.get("Location")
            with urllib.request.urlopen(loc, timeout=60) as r:
                return r.read()
        return raw if code == 200 else None


def bundle_digests(gh: GitHub, commit: str, cache: dict[str, set[str]]) -> set[str]:
    """Bundle hashes CI published for `commit` (any successful Self-test bundle run)."""
    if commit in cache:
        return cache[commit]
    found: set[str] = set()
    runs = gh.try_get(f"actions/workflows/{BUNDLE_WORKFLOW}/runs?head_sha={commit}&status=success&per_page=20")
    for run in (runs or {}).get("workflow_runs", []):
        arts = gh.try_get(f"actions/runs/{run['id']}/artifacts?per_page=100") or {}
        for art in arts.get("artifacts", []):
            if art.get("name") != MANIFEST_ARTIFACT or art.get("expired"):
                continue
            blob = gh.download(art["archive_download_url"])
            if not blob:
                continue
            try:
                with zipfile.ZipFile(io.BytesIO(blob)) as z:
                    build = json.loads(z.read("BUILD.json"))
            except (zipfile.BadZipFile, KeyError, json.JSONDecodeError):
                continue
            if build.get("commit") == commit and _HEX64.match(str(build.get("bundle_sha256", ""))):
                found.add(build["bundle_sha256"])
    cache[commit] = found
    return found


# --------------------------------------------------------------------------------------
# Decision
# --------------------------------------------------------------------------------------
@dataclass
class Candidate:
    url: str
    author: str
    trusted_author: bool
    commit: str
    signer: str | None
    notes: list[str] = field(default_factory=list)


@dataclass
class Decision:
    state: str
    description: str
    verified: bool
    log: list[str]


def evaluate(gh: GitHub, pr_number: int, patterns: list[str]) -> tuple[dict[str, Any], Decision]:
    pr = gh.get(f"pulls/{pr_number}")
    head = pr["head"]["sha"]
    labels = {lb["name"] for lb in pr.get("labels", [])}
    files = pr_files(gh, pr_number)
    risky = risky_files(files, patterns)
    log = [f"Head `{head[:12]}`; {len(files)} changed files, {len(risky)} on in-game test paths."]
    log += [f"- `{f}`" for f in risky[:20]]

    digests: dict[str, set[str]] = {}
    accepted: list[Candidate] = []
    for c in gh.pages(f"issues/{pr_number}/comments"):
        body = c.get("body") or ""
        if "fablex-ingame-report" not in body:
            continue
        who = c["user"]["login"]
        where = f"[comment by @{who}]({c['html_url']})"
        text, sig = extract_blocks(body)
        if text is None:
            log.append(f"{where}: no report block found")
            continue
        data, problems = check_report(text)
        if data is None or problems:
            log.append(f"{where}: rejected: " + "; ".join(problems))
            continue
        commit = data["commit"]
        if commit != head:
            cmp = gh.try_get(f"compare/{commit}...{head}")
            if not cmp or cmp.get("status") != "ahead" or cmp.get("behind_by", 1) != 0:
                log.append(
                    f"{where}: rejected: report is for `{commit[:12]}`, which is not an earlier commit of this PR"
                )
                continue
            later = [f["filename"] for f in cmp.get("files", [])]
            if len(later) >= 300:
                log.append(f"{where}: rejected: too many changes since `{commit[:12]}` to check")
                continue
            later_risky = risky_files(later, patterns)
            if later_risky:
                log.append(
                    f"{where}: stale: commits after `{commit[:12]}` change "
                    + ", ".join(f"`{f}`" for f in later_risky[:5])
                )
                continue
        if data["bundle_sha256"] not in bundle_digests(gh, commit, digests):
            log.append(
                f"{where}: rejected: bundle `{data['bundle_sha256'][:12]}` is not a Self-test bundle CI built "
                f"from `{commit[:12]}` (or its manifest expired)"
            )
            continue
        signer, sig_note = (None, "unsigned")
        if sig:
            signer, sig_note = verify_signature(text, sig)
        trusted_author = c.get("author_association") in TRUSTED_ASSOCIATIONS
        accepted.append(Candidate(c["html_url"], who, trusted_author, commit, signer))
        log.append(f"{where}: matches `{commit[:12]}`, passed, {sig_note}")

    signed = next((a for a in accepted if a.signer), None)
    by_maintainer = next((a for a in accepted if a.trusted_author), None)
    if signed:
        d = Decision("success", f"Verified in game: signed by {signed.signer} for {signed.commit[:7]}", True, log)
    elif not risky:
        d = Decision("success", "Not required: no hook, boot, crash, proxy or asset loading paths changed", False, log)
    elif LABEL_WAIVED in labels:
        d = Decision("success", f"Waived by a maintainer ({LABEL_WAIVED!r} label)", False, log)
    elif by_maintainer:
        d = Decision(
            "success",
            f"Unsigned report from maintainer @{by_maintainer.author} for {by_maintainer.commit[:7]}",
            False,
            log,
        )
    elif accepted:
        d = Decision(
            "failure",
            f"Unsigned report from @{accepted[0].author}: needs a trusted tester's signature or a maintainer",
            False,
            log,
        )
    else:
        d = Decision(
            "failure", f"Needs an in-game test report for {head[:7]} ({len(risky)} files on test paths)", False, log
        )
    return pr, d


def apply(gh: GitHub, pr: dict[str, Any], d: Decision, server: str) -> None:
    head = pr["head"]["sha"]
    number = pr["number"]
    labels = {lb["name"] for lb in pr.get("labels", [])}
    gh.send(
        "POST",
        f"statuses/{head}",
        {
            "state": d.state,
            "context": STATUS_CONTEXT,
            "description": d.description[:140],
            "target_url": f"{server}/{gh.repo}/{DOCS_URL_PATH}",
        },
    )
    if d.verified and LABEL_VERIFIED not in labels:
        if gh.send("POST", f"issues/{number}/labels", {"labels": [LABEL_VERIFIED]}) >= 400:
            gh.send(
                "POST",
                "labels",
                {
                    "name": LABEL_VERIFIED,
                    "color": "1f7a3a",
                    "description": "A trusted tester's signed in-game report matches this PR",
                },
            )
            gh.send("POST", f"issues/{number}/labels", {"labels": [LABEL_VERIFIED]})
    elif not d.verified and LABEL_VERIFIED in labels:
        gh.send("DELETE", f"issues/{number}/labels/{urllib.parse.quote(LABEL_VERIFIED)}")


# --------------------------------------------------------------------------------------
# CLI
# --------------------------------------------------------------------------------------
def parse_only(path: Path) -> int:
    text = path.read_text(encoding="utf-8-sig")
    report, sig = extract_blocks(text) if "```" in text else (text.strip(), None)
    if report is None:
        print("no report block found")
        return 1
    data, problems = check_report(report)
    if data is None:
        print("; ".join(problems))
        return 1
    print(
        f"parsed: commit={data.get('commit')!r} verdict={data.get('verdict')} results={len(data.get('results') or [])} signed={bool(sig)}"
    )
    for p in problems:
        print(f"note (would be rejected on a PR): {p}")
    return 0


def prs_for_head(gh: GitHub, head_sha: str) -> list[int]:
    """Open pull requests whose head is `head_sha` (fork PRs included).

    workflow_run events list their pull requests only for same-repository branches, so the
    gate looks them up itself. The head SHA comes from GitHub's event payload, not from
    anything a pull request author wrote.
    """
    if not _HEX40.match(head_sha):
        raise SystemExit(f"--head-sha: not a full commit SHA: {head_sha!r}")
    return sorted(p["number"] for p in gh.pages("pulls?state=open") if p["head"]["sha"] == head_sha)


def run_one(gh: GitHub, number: int, dry_run: bool) -> None:
    pr, d = evaluate(gh, number, load_patterns())
    if pr.get("state") != "open":
        print(f"pull request #{number} is closed; nothing to do")
        return
    lines = [f"## {STATUS_CONTEXT} (#{number}): {d.state}", "", d.description, "", *d.log]
    print("\n".join(lines))
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a", encoding="utf-8") as fh:
            fh.write("\n".join(lines) + "\n")
    if not dry_run:
        apply(gh, pr, d, os.environ.get("GITHUB_SERVER_URL", "https://github.com"))


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--pr", type=int, help="pull request number")
    ap.add_argument("--head-sha", help="check every open pull request whose head is this commit")
    ap.add_argument("--dry-run", action="store_true", help="print the decision, change nothing")
    ap.add_argument("--parse-only", type=Path, help="check a pasted comment or ingame-report.json offline")
    args = ap.parse_args(argv)
    if args.parse_only:
        return parse_only(args.parse_only)
    if not args.pr and not args.head_sha:
        ap.error("--pr or --head-sha is required")
    gh = GitHub(
        os.environ["GITHUB_REPOSITORY"],
        os.environ["GH_TOKEN"],
        os.environ.get("GITHUB_API_URL", "https://api.github.com"),
    )
    numbers = [args.pr] if args.pr else prs_for_head(gh, args.head_sha)
    if not numbers:
        print(f"no open pull request has head {args.head_sha}; nothing to do")
    for number in numbers:
        run_one(gh, number, args.dry_run)
    return 0

if __name__ == "__main__":
    sys.exit(main())
