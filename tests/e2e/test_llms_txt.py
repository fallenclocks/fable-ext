"""Docs for AI coding assistants: /llms.txt, /llms-full.txt and the Lua API files.

They are generated from the docs source at build time; these checks make sure every page is
there, MDX was turned into plain Markdown, tutorial code was inlined, and the API JSON served
by the site is the committed one.
"""

from __future__ import annotations

import re
from pathlib import Path

SITE = "https://fable-ext-docs.pages.dev"
COMPONENT_TAG = re.compile(r"<(?:Code|Aside|Card|CardGrid|LinkCard|Steps|Tabs|TabItem)\b")


def _sidebar_slugs(repo_root: Path) -> list[str]:
    text = (repo_root / "docs" / "src" / "sidebar.mjs").read_text(encoding="utf-8")
    slugs = re.findall(r"slug:\s*'([^']+)'", text)
    assert len(slugs) > 20, "sidebar.mjs should list the docs pages"
    return slugs


def _url(slug: str) -> str:
    return f"{SITE}/{slug}/"


def _outside_fences(text: str) -> list[str]:
    lines, fenced = [], False
    for line in text.splitlines():
        if line.lstrip().startswith("```"):
            fenced = not fenced
            continue
        if not fenced:
            lines.append(line)
    return lines


def test_llms_txt_lists_every_sidebar_page(repo_root: Path, built_docs_dist: Path) -> None:
    text = (built_docs_dist / "llms.txt").read_text(encoding="utf-8")
    assert text.startswith("# FableExt\n")
    for slug in _sidebar_slugs(repo_root):
        assert f"]({_url(slug)})" in text, f"llms.txt is missing {slug}"
    for link in re.findall(r"\]\((https://[^)]+)\)", text):
        path = link.removeprefix(SITE).strip("/")
        target = built_docs_dist / path
        assert (target / "index.html").is_file() or target.is_file(), f"dead link {link}"


def test_llms_full_txt_is_plain_markdown_with_code_inlined(
    repo_root: Path, built_docs_dist: Path
) -> None:
    text = (built_docs_dist / "llms-full.txt").read_text(encoding="utf-8")
    for slug in _sidebar_slugs(repo_root):
        assert f"Source: {_url(slug)} " in text, f"llms-full.txt is missing {slug}"

    prose = _outside_fences(text)
    leftovers = [line for line in prose if line.startswith("import ") or COMPONENT_TAG.search(line)]
    assert not leftovers, f"MDX left in llms-full.txt: {leftovers[:5]}"
    assert not [line for line in prose if "](/" in line], "relative links should be absolute"

    for example in (
        "examples/first-lua-mod/scripts/init.lua",
        "examples/first-rust-mod/src/lib.rs",
        "examples/first-cpp-mod/src/plugin.cpp",
    ):
        code = (repo_root / example).read_text(encoding="utf-8").rstrip("\n")
        assert code in text, f"{example} should be inlined in llms-full.txt"


def test_site_serves_the_committed_lua_api(repo_root: Path, built_docs_dist: Path) -> None:
    for name in ("fablex_api.json", "fablex_api.lua"):
        served = (built_docs_dist / "api" / name).read_bytes()
        assert served == (repo_root / "sdk-types" / name).read_bytes(), name
