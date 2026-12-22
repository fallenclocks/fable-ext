"""The threat model page only names tests that exist, and every promise names one."""

from __future__ import annotations

import re
from pathlib import Path

import pytest

PAGE = "docs/src/content/docs/architecture/threat-model.md"
TEST_LINK = re.compile(
    r"\[`(\w+)`\]\(https://github\.com/fallenclocks/fable-ext/blob/main/([\w./-]+)\)"
)


@pytest.mark.tier1
def test_every_promise_names_a_test_that_exists(repo_root: Path) -> None:
    text = (repo_root / PAGE).read_text(encoding="utf-8")
    promises = text.split("\n## Promises\n", 1)[1].split("\n## ", 1)[0]
    sections = promises.split("\n### ")[1:]
    assert sections, "no promises found on the page"
    for section in sections:
        title = section.splitlines()[0]
        links = TEST_LINK.findall(section)
        assert links, f"promise {title!r} names no test"
        for name, rel in links:
            source = repo_root / rel
            assert source.is_file(), f"{title!r} links to a missing file: {rel}"
            assert re.search(
                rf"^\s*(?:fn|def) {name}\(", source.read_text(encoding="utf-8"), re.MULTILINE
            ), f"{title!r} names a test that is not in {rel}: {name}"


@pytest.mark.tier1
def test_security_policy_links_to_the_page(repo_root: Path) -> None:
    policy = (repo_root / "SECURITY.md").read_text(encoding="utf-8")
    assert "https://fablex.dev/architecture/threat-model/" in policy
