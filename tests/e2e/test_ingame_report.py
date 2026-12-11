"""Tests for the in-game test gate (scripts/ingame-report/verify_report.py).

Pure Python plus ssh-keygen; no network and no game. The GitHub API is faked.
"""

from __future__ import annotations

import importlib.util
import io
import json
import shutil
import subprocess
import sys
import zipfile
from pathlib import Path
from typing import Any

import pytest

ROOT = Path(__file__).resolve().parents[2]
_spec = importlib.util.spec_from_file_location("verify_report", ROOT / "scripts/ingame-report/verify_report.py")
assert _spec and _spec.loader
vr = importlib.util.module_from_spec(_spec)
sys.modules["verify_report"] = vr
_spec.loader.exec_module(vr)

HEAD = "a" * 40
OLD = "b" * 40
BUNDLE = "c" * 64


def report(**over: Any) -> str:
    data = {
        "format": vr.REPORT_FORMAT,
        "commit": HEAD,
        "bundle_sha256": BUNDLE,
        "bundle_modified": False,
        "game": "Cyberpunk 2077",
        "game_build": "1",
        "exe_sha256": "0" * 64,
        "scenarios": ["full", "late-boot", "crash"],
        "verdict": "PASSED",
        "counts": {"pass": 2},
        "results": [["full", "boot.stage0", "PASS"]],
        "finished_at": "2026-12-10T00:00:00Z",
    }
    data.update(over)
    return json.dumps(data, separators=(",", ":"))


def comment(text: str, sig: str | None = None, crlf: bool = False) -> str:
    body = f"{vr.MARKER}\n### FableExt in-game test: PASSED\n\n```json fablex-ingame-report\n{text}\n```\n"
    if sig:
        body += f"\n```text fablex-ingame-signature\n{sig}\n```\n"
    return body.replace("\n", "\r\n") if crlf else body


# ------------------------------------------------------------------------------------
# Paths
# ------------------------------------------------------------------------------------
def test_required_paths_cover_risky_code_and_skip_docs() -> None:
    pats = vr.load_patterns()
    risky = [
        "crates/fablex-proxy/src/iat.rs",
        "crates/fablex-stage/src/boot.rs",
        "crates/fablex-stage/src/bin/crashwatch.rs",
        "crates/fablex-stage/src/seh_guard.c",
        "crates/forzatech-bridge/src/win32/hooks.rs",
        "crates/forzatech-bridge/src/vfs.rs",
        "crates/fablex-addrlib/src/resolver.rs",
        "data/addrlib/fablex-ids.json",
        "crates/fablex-scene/src/vfs.rs",
    ]
    safe = [
        "docs/src/content/docs/index.md",
        "CONTRIBUTING.md",
        "crates/fablex-script/src/bindings.rs",
        "crates/fablex-cli/src/main.rs",
        "crates/fablex-stage/tests/boot.rs",
        "crates/fablex-scene/src/solver.rs",
        "sdk-types/fablex.d.lua",
        "scripts/selftest/selftest.ps1",
        ".github/workflows/ci.yml",
        "crates/fablex-stage/src/mockgame.rs",
        "crates/fablex-stage/src/bin/mock.rs",
    ]
    assert vr.risky_files(risky, pats) == risky
    assert vr.risky_files(safe, pats) == []


def test_exclusion_lines_carve_files_back_out() -> None:
    pats = ["crates/a/src/**", "!crates/a/src/mock.rs"]
    files = ["crates/a/src/boot.rs", "crates/a/src/mock.rs"]
    assert vr.risky_files(files, pats) == ["crates/a/src/boot.rs"]


def test_glob_semantics() -> None:
    assert vr.glob_to_regex("a/**").match("a/b/c.rs")
    assert vr.glob_to_regex("a/*.rs").match("a/x.rs")
    assert not vr.glob_to_regex("a/*.rs").match("a/b/x.rs")
    assert vr.glob_to_regex("**/x.rs").match("x.rs")
    assert vr.glob_to_regex("**/x.rs").match("a/b/x.rs")
    assert not vr.glob_to_regex("crates/fablex-stage/src/**").match("crates/fablex-stage-other/src/a.rs")


# ------------------------------------------------------------------------------------
# Report parsing
# ------------------------------------------------------------------------------------
def test_extract_blocks_handles_browser_crlf() -> None:
    text, sig = vr.extract_blocks(
        comment(report(), "-----BEGIN SSH SIGNATURE-----\nAAAA\n-----END SSH SIGNATURE-----", crlf=True)
    )
    assert text == report()
    assert sig and sig.startswith("-----BEGIN SSH SIGNATURE-----") and "\r" not in sig


def test_extract_blocks_without_report() -> None:
    assert vr.extract_blocks("looks good, ran it, all fine") == (None, None)


def test_check_report_accepts_a_passing_run() -> None:
    data, problems = vr.check_report(report())
    assert data and problems == []


@pytest.mark.parametrize(
    ("over", "needle"),
    [
        ({"verdict": "FAILED"}, "did not pass"),
        ({"bundle_modified": True}, "changed after CI"),
        ({"commit": "abc123"}, "full commit hash"),
        ({"scenarios": ["crash"]}, "scenario not run: full"),
        ({"format": "other/9"}, "unknown report format"),
        ({"bundle_sha256": ""}, "no bundle hash"),
    ],
)
def test_check_report_rejects(over: dict[str, Any], needle: str) -> None:
    _, problems = vr.check_report(report(**over))
    assert any(needle in p for p in problems), problems


def test_parse_only_cli(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    f = tmp_path / "pr-comment.md"
    f.write_text(comment(report()), encoding="utf-8")
    assert vr.main(["--parse-only", str(f)]) == 0
    f.write_text("nothing here", encoding="utf-8")
    assert vr.main(["--parse-only", str(f)]) == 1


# ------------------------------------------------------------------------------------
# Signatures
# ------------------------------------------------------------------------------------
needs_ssh = pytest.mark.skipif(shutil.which("ssh-keygen") is None, reason="ssh-keygen not installed")


def _key(tmp: Path, name: str) -> Path:
    key = tmp / name
    subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", name, "-f", str(key)], check=True)
    return key


def _sign(tmp: Path, key: Path, text: str, namespace: str = vr.SIGN_NAMESPACE) -> str:
    f = tmp / "ingame-report.json"
    f.write_bytes(text.encode())  # no trailing newline, as the runner writes it
    sig = tmp / "ingame-report.json.sig"
    sig.unlink(missing_ok=True)
    subprocess.run(
        ["ssh-keygen", "-q", "-Y", "sign", "-f", str(key), "-n", namespace, str(f)], check=True, capture_output=True
    )
    return sig.read_text().strip()


def _signers(tmp: Path, *entries: tuple[str, Path]) -> Path:
    p = tmp / "allowed_signers"
    lines = ["# comment line"]
    for who, key in entries:
        pub = (key.with_suffix(".pub") if key.suffix else Path(str(key) + ".pub")).read_text().strip()
        lines.append(f'{who} namespaces="{vr.SIGN_NAMESPACE}" {pub}')
    p.write_text("\n".join(lines) + "\n")
    return p


@needs_ssh
def test_signature_from_trusted_tester(tmp_path: Path) -> None:
    key = _key(tmp_path, "tester")
    text = report()
    sig = _sign(tmp_path, key, text)
    principal, note = vr.verify_signature(text, sig, _signers(tmp_path, ("maintainer", key)))
    assert principal == "maintainer", note


@needs_ssh
def test_signature_from_unknown_key(tmp_path: Path) -> None:
    trusted, stranger = _key(tmp_path, "trusted"), _key(tmp_path, "stranger")
    text = report()
    principal, note = vr.verify_signature(
        text, _sign(tmp_path, stranger, text), _signers(tmp_path, ("maintainer", trusted))
    )
    assert principal is None and "not on the trusted tester list" in note


@needs_ssh
def test_signature_over_edited_report_fails(tmp_path: Path) -> None:
    key = _key(tmp_path, "tester")
    sig = _sign(tmp_path, key, report(verdict="FAILED"))
    principal, note = vr.verify_signature(report(), sig, _signers(tmp_path, ("maintainer", key)))
    assert principal is None and "does not match" in note


@needs_ssh
def test_signature_with_wrong_namespace_fails(tmp_path: Path) -> None:
    key = _key(tmp_path, "tester")
    text = report()
    principal, _ = vr.verify_signature(text, _sign(tmp_path, key, text, "git"), _signers(tmp_path, ("maintainer", key)))
    assert principal is None


@needs_ssh
def test_shipped_allowed_signers_parses(tmp_path: Path) -> None:
    key = _key(tmp_path, "tester")
    text = report()
    principal, note = vr.verify_signature(text, _sign(tmp_path, key, text))
    assert principal is None and "not on the trusted tester list" in note


# ------------------------------------------------------------------------------------
# Decisions, against a fake GitHub API
# ------------------------------------------------------------------------------------
def _manifest(commit: str, digest: str) -> bytes:
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as z:
        z.writestr("BUILD.json", json.dumps({"commit": commit, "bundle_sha256": digest}))
    return buf.getvalue()


class FakeGH:
    repo = "o/r"

    def __init__(
        self,
        files: list[str],
        comments: list[dict[str, Any]],
        labels: list[str] | None = None,
        compare: dict[str, Any] | None = None,
        bundles: dict[str, str] | None = None,
    ) -> None:
        self.files, self.comments, self.labels = files, comments, labels or []
        self.compare = compare
        self.bundles = {HEAD: BUNDLE} if bundles is None else bundles
        self.sent: list[tuple[str, str, Any]] = []

    def get(self, path: str) -> Any:
        assert path == "pulls/7"
        return {"number": 7, "state": "open", "head": {"sha": HEAD}, "labels": [{"name": n} for n in self.labels]}

    def pages(self, path: str, key: str | None = None, limit: int = 30) -> list[Any]:
        if path == "pulls/7/files":
            return [{"filename": f} for f in self.files]
        if path == "issues/7/comments":
            return self.comments
        raise AssertionError(path)

    def try_get(self, path: str) -> Any:
        if path.startswith("compare/"):
            return self.compare
        if path.startswith("actions/workflows/"):
            sha = path.split("head_sha=")[1].split("&")[0]
            return {"workflow_runs": [{"id": sha}] if sha in self.bundles else []}
        if path.startswith("actions/runs/"):
            sha = path.split("/")[2]
            return {"artifacts": [{"name": vr.MANIFEST_ARTIFACT, "expired": False, "archive_download_url": sha}]}
        raise AssertionError(path)

    def download(self, url: str) -> bytes:
        return _manifest(url, self.bundles[url])

    def send(self, method: str, path: str, body: Any = None) -> int:
        self.sent.append((method, path, body))
        return 201


def _c(body: str, who: str = "stranger", assoc: str = "NONE") -> dict[str, Any]:
    return {"body": body, "user": {"login": who}, "author_association": assoc, "html_url": f"https://x/{who}"}


RISKY = ["crates/fablex-stage/src/boot.rs"]


def _decide(gh: FakeGH) -> Any:
    return vr.evaluate(gh, 7, vr.load_patterns())[1]


def test_docs_only_pr_passes_without_a_report() -> None:
    d = _decide(FakeGH(["docs/a.md"], []))
    assert d.state == "success" and "Not required" in d.description and not d.verified


def test_risky_pr_without_report_fails() -> None:
    d = _decide(FakeGH(RISKY, []))
    assert d.state == "failure" and "Needs an in-game test report" in d.description


def test_unsigned_report_from_stranger_is_not_enough() -> None:
    d = _decide(FakeGH(RISKY, [_c(comment(report()))]))
    assert d.state == "failure" and "Unsigned report from @stranger" in d.description


def test_unsigned_report_from_maintainer_passes_without_label() -> None:
    d = _decide(FakeGH(RISKY, [_c(comment(report()), "owner", "OWNER")]))
    assert d.state == "success" and not d.verified


def test_waived_label_passes() -> None:
    d = _decide(FakeGH(RISKY, [], labels=[vr.LABEL_WAIVED]))
    assert d.state == "success" and "Waived" in d.description


def test_report_with_foreign_bundle_is_rejected() -> None:
    d = _decide(FakeGH(RISKY, [_c(comment(report(bundle_sha256="d" * 64)), "owner", "OWNER")]))
    assert d.state == "failure" and any("is not a Self-test bundle" in line for line in d.log)


def test_report_for_unrelated_commit_is_rejected() -> None:
    d = _decide(
        FakeGH(
            RISKY, [_c(comment(report(commit=OLD)), "owner", "OWNER")], compare={"status": "diverged", "behind_by": 3}
        )
    )
    assert d.state == "failure" and any("not an earlier commit" in line for line in d.log)


def test_earlier_report_survives_safe_follow_up_commits() -> None:
    gh = FakeGH(
        RISKY,
        [_c(comment(report(commit=OLD)), "owner", "OWNER")],
        compare={"status": "ahead", "behind_by": 0, "files": [{"filename": "docs/a.md"}]},
        bundles={OLD: BUNDLE},
    )
    assert _decide(gh).state == "success"


def test_earlier_report_goes_stale_after_risky_commits() -> None:
    gh = FakeGH(
        RISKY,
        [_c(comment(report(commit=OLD)), "owner", "OWNER")],
        compare={"status": "ahead", "behind_by": 0, "files": [{"filename": "crates/fablex-proxy/src/iat.rs"}]},
        bundles={OLD: BUNDLE},
    )
    d = _decide(gh)
    assert d.state == "failure" and any("stale" in line for line in d.log)


@needs_ssh
def test_signed_report_verifies_and_labels(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    key = _key(tmp_path, "tester")
    text = report()
    monkeypatch.setattr(vr, "SIGNERS_FILE", _signers(tmp_path, ("maintainer", key)))
    monkeypatch.setattr(vr.verify_signature, "__defaults__", (vr.SIGNERS_FILE,))
    gh = FakeGH(RISKY, [_c(comment(text, _sign(tmp_path, key, text)))], labels=[])
    pr, d = vr.evaluate(gh, 7, vr.load_patterns())
    assert d.state == "success" and d.verified and "maintainer" in d.description
    vr.apply(gh, pr, d, "https://github.com")
    status = next(b for m, p, b in gh.sent if p == f"statuses/{HEAD}")
    assert status["context"] == vr.STATUS_CONTEXT and status["state"] == "success"
    assert ("POST", "issues/7/labels", {"labels": [vr.LABEL_VERIFIED]}) in gh.sent


def test_label_removed_when_no_longer_verified() -> None:
    gh = FakeGH(RISKY, [], labels=[vr.LABEL_VERIFIED])
    pr, d = vr.evaluate(gh, 7, vr.load_patterns())
    vr.apply(gh, pr, d, "https://github.com")
    assert any(m == "DELETE" and p.startswith("issues/7/labels/") for m, p, _ in gh.sent)


def test_prs_for_head_matches_fork_and_branch_prs() -> None:
    class PullsGH:
        def pages(self, path: str, key: str | None = None, limit: int = 30) -> list[Any]:
            assert path == "pulls?state=open"
            return [
                {"number": 9, "head": {"sha": HEAD}},
                {"number": 3, "head": {"sha": "b" * 40}},
                {"number": 5, "head": {"sha": HEAD}},
            ]

    assert vr.prs_for_head(PullsGH(), HEAD) == [5, 9]  # type: ignore[arg-type]
    with pytest.raises(SystemExit):
        vr.prs_for_head(PullsGH(), "main")  # type: ignore[arg-type]
