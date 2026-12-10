"""Tier 2 — Area 11: Astro Starlight Docs Guardrails, Headers Syntax, Schema Parity & HTML Integrity."""

from __future__ import annotations

import json
import re
from pathlib import Path

import pytest

from _helpers import extract_html_text, strip_c_comments


def _parse_semver_floor(spec: str) -> tuple[int, int]:
    m = re.search(r"(\d+)\.(\d+)", spec)
    assert m is not None, f"Could not extract major.minor version from {spec!r}"
    return (int(m.group(1)), int(m.group(2)))


@pytest.mark.tier2
def test_t2_11_01_forbidden_cloudflare_adapter_and_mdbook_absent(repo_root: Path) -> None:
    docs_dir = repo_root / "docs"
    pkg = json.loads((docs_dir / "package.json").read_text(encoding="utf-8"))
    all_deps = {**pkg.get("dependencies", {}), **pkg.get("devDependencies", {})}
    assert "@astrojs/cloudflare" not in all_deps, (
        "@astrojs/cloudflare v14 dropped Cloudflare Pages support; static Astro output must not use it"
    )

    for cfg_name in ("astro.config.mjs", "astro.config.mts", "astro.config.ts", "astro.config.js"):
        cfg_path = docs_dir / cfg_name
        if cfg_path.is_file():
            cfg_clean = strip_c_comments(cfg_path.read_text(encoding="utf-8"))
            assert "@astrojs/cloudflare" not in cfg_clean
            assert not re.search(r"\badapter\s*:", cfg_clean), (
                f"Static Cloudflare Pages build in {cfg_name} should not configure an SSR adapter"
            )

    assert not (docs_dir / "book.toml").exists(), "Legacy mdBook docs/book.toml must not exist"
    assert not (repo_root / "book.toml").exists(), "Legacy mdBook book.toml must not exist"


@pytest.mark.tier2
def test_t2_11_02_no_legacy_astro4_content_config_and_peer_dep_compat(
    repo_root: Path,
) -> None:
    docs_dir = repo_root / "docs"
    assert not (docs_dir / "src" / "content" / "config.ts").exists(), (
        "Legacy Astro 4 docs/src/content/config.ts must not exist; use docs/src/content.config.ts"
    )
    assert (docs_dir / "src" / "content.config.ts").is_file()

    pkg = json.loads((docs_dir / "package.json").read_text(encoding="utf-8"))
    all_deps = {**pkg.get("dependencies", {}), **pkg.get("devDependencies", {})}

    astro_mm = _parse_semver_floor(str(all_deps.get("astro", "")))
    starlight_mm = _parse_semver_floor(str(all_deps.get("@astrojs/starlight", "")))
    links_mm = _parse_semver_floor(str(all_deps.get("starlight-links-validator", "")))

    assert astro_mm >= (7, 2), f"Expected astro >= 7.2, got {astro_mm}"
    assert starlight_mm >= (0, 42), f"Expected @astrojs/starlight >= 0.42, got {starlight_mm}"
    assert links_mm >= (0, 27), f"Expected starlight-links-validator >= 0.27, got {links_mm}"


@pytest.mark.tier2
def test_t2_11_03_cloudflare_headers_syntax_and_dist_parity(
    repo_root: Path, built_docs_dist: Path
) -> None:
    pub_headers = repo_root / "docs" / "public" / "_headers"
    dist_headers = built_docs_dist / "_headers"
    assert pub_headers.is_file() and dist_headers.is_file()

    raw_text = pub_headers.read_text(encoding="utf-8")
    in_rule = False
    rule_count = 0
    for line_no, raw_line in enumerate(raw_text.splitlines(), start=1):
        stripped = raw_line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        if not raw_line[0].isspace():
            assert stripped.startswith(("/", "http")), (
                f"Invalid Cloudflare _headers path rule on line {line_no}: {raw_line!r}"
            )
            in_rule = True
            rule_count += 1
        else:
            assert in_rule, f"Indented header before path rule on line {line_no}: {raw_line!r}"
            assert ":" in stripped, (
                f"Malformed Cloudflare _headers directive (missing ':') on line {line_no}: {raw_line!r}"
            )

    assert rule_count >= 1, "docs/public/_headers must define at least one path rule"
    assert dist_headers.read_text(encoding="utf-8") == raw_text


@pytest.mark.tier2
def test_t2_11_04_synced_public_schemas_parity_and_zero_empty_html(
    repo_root: Path, built_docs_dist: Path
) -> None:
    html_files = sorted(built_docs_dist.rglob("*.html"))
    assert html_files, f"No HTML files generated in {built_docs_dist}"
    empty_files = [str(p.relative_to(built_docs_dist)) for p in html_files if p.stat().st_size == 0]
    assert not empty_files, f"Zero-byte HTML files found in docs/dist: {empty_files}"

    dist_schemas = built_docs_dist / "schemas"
    if dist_schemas.is_dir():
        for name in ("manifest.schema.json", "patch.schema.json", "load_order.schema.json"):
            dst = dist_schemas / name
            src = repo_root / "schemas" / name
            assert dst.is_file(), f"Missing synced schema {dst}"
            assert json.loads(dst.read_text(encoding="utf-8")) == json.loads(
                src.read_text(encoding="utf-8")
            ), f"Synced schema {dst} diverged from {src}"


@pytest.mark.tier2
def test_t2_11_05_dist_html_integrity_no_leaked_mdx_or_unrendered_frontmatter(
    built_docs_dist: Path,
) -> None:
    html_files = sorted(built_docs_dist.rglob("*.html"))
    assert html_files

    frontmatter_leak_re = re.compile(r"(?m)^---\s*\n\s*title\s*:")
    mdx_import_leak_re = re.compile(
        r"import\s+\{[^}]+\}\s+from\s+['\"]@astrojs/starlight/components['\"]"
    )

    for html_path in html_files:
        raw = html_path.read_text(encoding="utf-8", errors="replace")
        low = raw.lower()
        assert "<html" in low and "</html>" in low, f"Malformed HTML structure in {html_path}"
        title, body = extract_html_text(raw)
        assert title.strip(), f"Empty <title> in {html_path}"
        assert not frontmatter_leak_re.search(body), f"Leaked YAML frontmatter in {html_path}"
        assert not mdx_import_leak_re.search(body), f"Leaked raw MDX import in {html_path}"
