"""Fault checks for ``scripts/ci/check_repo_content.py``: plant a forbidden file, expect a refusal.

Every planted file is made up here; none comes from a game.
"""

from __future__ import annotations

import shutil
import subprocess
import sys
from pathlib import Path

import pytest

SCRIPT = Path("scripts/ci/check_repo_content.py")
ALLOWED = Path("examples/bxml-economy-rebalance/assets/Media/Data/Economy.bxml")
ALSO_ALLOWED = Path("examples/texture-swap/assets/Media/Characters/Hero/cloak_diffuse.swatchbin")


@pytest.fixture
def repo(repo_root: Path, tmp_path: Path) -> Path:
    """A small git repository that passes the guard."""
    root = tmp_path / "repo"
    for rel in (ALLOWED, ALSO_ALLOWED):
        (root / rel).parent.mkdir(parents=True)
        shutil.copyfile(repo_root / rel, root / rel)
    subprocess.run(["git", "init", "-q", str(root)], check=True)
    assert _guard(repo_root, root).returncode == 0
    return root


def _guard(repo_root: Path, repo: Path) -> subprocess.CompletedProcess[str]:
    subprocess.run(["git", "-C", str(repo), "add", "-A", "-f"], check=True)
    return subprocess.run(
        [sys.executable, str(repo_root / SCRIPT), "--repo", str(repo)],
        capture_output=True,
        text=True,
        check=False,
    )


def _plant(repo: Path, rel: str, data: bytes) -> None:
    path = repo / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)


@pytest.mark.tier1
def test_this_repository_passes_the_guard(repo_root: Path) -> None:
    res = subprocess.run(
        [sys.executable, str(repo_root / SCRIPT), "--repo", str(repo_root)],
        capture_output=True,
        text=True,
        check=False,
    )
    assert res.returncode == 0, res.stdout + res.stderr


@pytest.mark.tier1
@pytest.mark.parametrize(
    "name",
    ["Fable.exe", "core.DLL", "Media/data.pak", "hero.modelbin", "Media/Other.bxml", "sign.pfx"],
)
def test_forbidden_file_types_are_refused(repo_root: Path, repo: Path, name: str) -> None:
    _plant(repo, name, b"made up")
    res = _guard(repo_root, repo)
    assert res.returncode == 1
    assert f"file={name}::" in res.stdout


@pytest.mark.tier1
@pytest.mark.parametrize("header", [b"MZ\x90\x00", b"\x7fELF"])
def test_a_renamed_program_is_refused(repo_root: Path, repo: Path, header: bytes) -> None:
    _plant(repo, "notes.txt", header + b"made up")
    res = _guard(repo_root, repo)
    assert res.returncode == 1
    assert "executable header" in res.stdout


@pytest.mark.tier1
def test_a_large_file_is_refused(repo_root: Path, repo: Path) -> None:
    _plant(repo, "table.json", b" " * (1024 * 1024 + 1))
    res = _guard(repo_root, repo)
    assert res.returncode == 1
    assert "over 1 MiB" in res.stdout


@pytest.mark.tier1
def test_a_changed_allowed_file_is_refused(repo_root: Path, repo: Path) -> None:
    with (repo / ALLOWED).open("ab") as f:
        f.write(b"x")
    res = _guard(repo_root, repo)
    assert res.returncode == 1
    assert "pinned SHA-256" in res.stdout


@pytest.mark.tier1
def test_a_forbidden_name_with_non_ascii_letters_is_refused(repo_root: Path, repo: Path) -> None:
    _plant(repo, "Média/h\u00e9ros.pak", b"made up")
    assert _guard(repo_root, repo).returncode == 1
