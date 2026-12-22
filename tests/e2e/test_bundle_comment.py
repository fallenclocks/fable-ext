"""Tests for the sticky self-test bundle link comment (scripts/ingame-report/bundle_comment.py).

Pure Python; the GitHub API is faked.
"""

from __future__ import annotations

import importlib.util
import sys
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/ingame-report"))
_spec = importlib.util.spec_from_file_location("bundle_comment", ROOT / "scripts/ingame-report/bundle_comment.py")
assert _spec and _spec.loader
bc = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(bc)

HEAD = "a" * 40
SERVER = "https://github.com"


class FakeGH:
    repo = "o/r"

    def __init__(self, run: dict[str, Any], comments: list[dict[str, Any]] | None = None, artifacts: list[dict[str, Any]] | None = None, pulls: list[dict[str, Any]] | None = None, files: list[str] | None = None) -> None:
        self.run_data = run
        self.comments = comments or []
        self.artifacts = artifacts if artifacts is not None else [
            {"id": 55, "name": bc.BUNDLE_ARTIFACT, "expired": False, "size_in_bytes": 12 * 1024 * 1024, "expires_at": "2027-01-09T00:00:00Z"},
            {"id": 56, "name": "selftest-bundle-manifest", "expired": False},
        ]
        self.pulls = pulls if pulls is not None else [{"number": 7, "head": {"sha": HEAD}}, {"number": 8, "head": {"sha": "b" * 40}}]
        self.files = files if files is not None else ["crates/fablex-proxy/src/lib.rs", "README.md"]
        self.sent: list[tuple[str, str, Any]] = []

    def get(self, path: str) -> Any:
        assert path == f"actions/runs/{self.run_data['id']}"
        return self.run_data

    def try_get(self, path: str) -> Any:
        assert path.startswith(f"actions/runs/{self.run_data['id']}/artifacts")
        return {"artifacts": self.artifacts}

    def pages(self, path: str, key: str | None = None, limit: int = 30) -> list[Any]:
        if path == "pulls?state=open":
            return self.pulls
        if path == "issues/7/comments":
            return self.comments
        if path == "pulls/7/files":
            return [{"filename": f} for f in self.files]
        raise AssertionError(path)

    def send(self, method: str, path: str, body: Any = None) -> int:
        self.sent.append((method, path, body))
        return 200


def _run(status: str = "completed", conclusion: str | None = "success", event: str = "pull_request") -> dict[str, Any]:
    return {"id": 99, "run_attempt": 1, "event": event, "status": status, "conclusion": conclusion, "head_sha": HEAD}


def test_first_success_posts_one_comment_with_the_direct_link() -> None:
    gh = FakeGH(_run())
    assert bc.run(gh, 99, SERVER) == ["#7: posted"]  # type: ignore[arg-type]
    [(method, path, body)] = gh.sent
    assert (method, path) == ("POST", "issues/7/comments")
    text = body["body"]
    assert text.startswith(bc.STICKY_MARKER)
    assert "https://github.com/o/r/actions/runs/99/artifacts/55" in text
    assert "`aaaaaaaaaaaa`" in text and "12 MB" in text and "2027-01-09" in text
    # The in-game test gate must never treat this comment as a report.
    assert "fablex-ingame-report" not in text


def test_new_push_edits_the_existing_comment_in_place() -> None:
    old = {"id": 1234, "user": {"login": bc.BOT_LOGIN}, "body": bc.STICKY_MARKER + "\nold link"}
    gh = FakeGH(_run(), comments=[{"id": 1, "user": {"login": "someone"}, "body": bc.STICKY_MARKER}, old])
    assert bc.run(gh, 99, SERVER) == ["#7: updated"]  # type: ignore[arg-type]
    assert [(m, p) for m, p, _ in gh.sent] == [("PATCH", "issues/comments/1234")]


def test_same_body_is_not_rewritten() -> None:
    gh = FakeGH(_run())
    body = bc.render(gh.run_data, gh.artifacts[0], SERVER, "o/r")
    gh.comments = [{"id": 5, "user": {"login": bc.BOT_LOGIN}, "body": body}]
    assert bc.run(gh, 99, SERVER) == ["#7: unchanged"]  # type: ignore[arg-type]
    assert gh.sent == []


def test_a_user_comment_with_the_marker_is_not_hijacked() -> None:
    gh = FakeGH(_run(), comments=[{"id": 1, "user": {"login": "someone"}, "body": bc.STICKY_MARKER}])
    bc.run(gh, 99, SERVER)  # type: ignore[arg-type]
    assert [(m, p) for m, p, _ in gh.sent] == [("POST", "issues/7/comments")]


def test_building_state_has_no_download_link() -> None:
    gh = FakeGH(_run(status="in_progress", conclusion=None))
    bc.run(gh, 99, SERVER)  # type: ignore[arg-type]
    text = gh.sent[0][2]["body"]
    assert "Building the bundle" in text and "/artifacts/" not in text


def test_failed_build_says_so() -> None:
    gh = FakeGH(_run(conclusion="failure"))
    bc.run(gh, 99, SERVER)  # type: ignore[arg-type]
    assert "did not build (failure)" in gh.sent[0][2]["body"]


def test_cancelled_run_leaves_the_comment_alone() -> None:
    gh = FakeGH(_run(conclusion="cancelled"))
    assert "left as is" in bc.run(gh, 99, SERVER)[0]  # type: ignore[arg-type]
    assert gh.sent == []


def test_stale_commit_and_push_runs_do_nothing() -> None:
    gh = FakeGH(_run(), pulls=[{"number": 7, "head": {"sha": "b" * 40}}])
    assert "no open pull request" in bc.run(gh, 99, SERVER)[0]  # type: ignore[arg-type]
    gh = FakeGH(_run(event="push"))
    assert "push run" in bc.run(gh, 99, SERVER)[0]  # type: ignore[arg-type]
    assert gh.sent == []


def test_missing_artifact_is_reported() -> None:
    gh = FakeGH(_run(), artifacts=[])
    bc.run(gh, 99, SERVER)  # type: ignore[arg-type]
    assert "expired or is missing" in gh.sent[0][2]["body"]


def test_pr_without_in_game_test_paths_gets_no_comment() -> None:
    for status, conclusion in (("queued", None), ("completed", "success")):
        gh = FakeGH(_run(status=status, conclusion=conclusion), artifacts=[], files=["docs/src/content/docs/index.mdx"])
        assert bc.run(gh, 99, SERVER) == ["#7: bundle not needed; no comment"]  # type: ignore[arg-type]
        assert gh.sent == []


def test_excluded_paths_do_not_need_the_bundle() -> None:
    gh = FakeGH(_run(), files=["crates/fablex-stage/src/mockgame.rs"])
    assert bc.run(gh, 99, SERVER) == ["#7: bundle not needed; no comment"]  # type: ignore[arg-type]


def test_bundle_inputs_need_the_bundle_even_off_the_gate_list() -> None:
    gh = FakeGH(_run(), files=["scripts/selftest/selftest.ps1"])
    assert bc.run(gh, 99, SERVER) == ["#7: posted"]  # type: ignore[arg-type]


def test_existing_comment_says_not_needed_once_the_risky_change_is_gone() -> None:
    old = {"id": 1234, "user": {"login": bc.BOT_LOGIN}, "body": bc.STICKY_MARKER + "\nold link"}
    gh = FakeGH(_run(), comments=[old], files=["README.md"])
    assert bc.run(gh, 99, SERVER) == ["#7: updated"]  # type: ignore[arg-type]
    [(method, path, body)] = gh.sent
    assert (method, path) == ("PATCH", "issues/comments/1234")
    assert "Not built" in body["body"] and "/artifacts/" not in body["body"]
    assert "fablex-ingame-report" not in body["body"]


def test_bundle_paths_are_the_gate_list_plus_bundle_inputs() -> None:
    import verify_report as vr

    patterns = vr.load_patterns()
    files = [
        "crates/fablex-proxy/src/lib.rs",
        "crates/fablex-stage/src/mockgame.rs",
        "tests/selftest/mods/x/init.lua",
        "tests/bench-mods/x/scripts/main.lua",
        "docs/README.md",
    ]
    assert vr.bundle_files(files, patterns) == [
        "crates/fablex-proxy/src/lib.rs",
        "tests/selftest/mods/x/init.lua",
        "tests/bench-mods/x/scripts/main.lua",
    ]
    # Everything the gate asks a report for is built.
    assert set(vr.risky_files(files, patterns)) <= set(vr.bundle_files(files, patterns))
