"""Tier 1 — Area 11: Astro 7.4 Starlight Docs on Cloudflare Pages."""

from __future__ import annotations

import json
import re
from pathlib import Path

import pytest

from _helpers import (
    LOCKED_FX_ERROR_CODES,
    aggregate_docs_dist_text,
    load_toml,
)


def _find_astro_config(docs_dir: Path) -> Path:
    for ext in (".mjs", ".ts", ".js", ".mts"):
        candidate = docs_dir / f"astro.config{ext}"
        if candidate.is_file():
            return candidate
    msg = f"Missing astro.config.{{mjs,ts,js}} in {docs_dir}"
    raise AssertionError(msg)


@pytest.mark.tier1
def test_t1_11_01_docs_package_and_astro_static_config(repo_root: Path) -> None:
    docs_dir = repo_root / "docs"
    pkg_path = docs_dir / "package.json"
    assert pkg_path.is_file(), f"Missing {pkg_path}"
    pkg = json.loads(pkg_path.read_text(encoding="utf-8"))

    assert pkg.get("type") == "module"
    all_deps = {**pkg.get("dependencies", {}), **pkg.get("devDependencies", {})}
    astro_ver = str(all_deps.get("astro", ""))
    starlight_ver = str(all_deps.get("@astrojs/starlight", ""))
    links_ver = str(all_deps.get("starlight-links-validator", ""))

    assert re.search(r"(^|[^\d])7\.", astro_ver), f"Expected Astro 7.x, got {astro_ver!r}"
    assert re.search(r"0\.43\.", starlight_ver) or re.search(r"0\.4[2-9]\.", starlight_ver), (
        f"Expected @astrojs/starlight 0.43.x, got {starlight_ver!r}"
    )
    assert re.search(r"0\.27\.", links_ver) or re.search(r"0\.2[7-9]\.", links_ver), (
        f"Expected starlight-links-validator 0.27.x, got {links_ver!r}"
    )

    build_script = str(pkg.get("scripts", {}).get("build", ""))
    assert "astro build" in build_script, f"scripts.build must invoke astro build, got {build_script!r}"

    cfg_text = _find_astro_config(docs_dir).read_text(encoding="utf-8")
    assert re.search(r"output\s*:\s*['\"]static['\"]", cfg_text), (
        "astro.config must explicitly set output: 'static'"
    )
    assert "@astrojs/starlight" in cfg_text
    assert "starlight-links-validator" in cfg_text


@pytest.mark.tier1
def test_t1_11_02_cloudflare_pages_deployment_files(repo_root: Path) -> None:
    docs_dir = repo_root / "docs"

    wrangler_path = docs_dir / "wrangler.toml"
    assert wrangler_path.is_file(), f"Missing {wrangler_path}"
    wrangler = load_toml(wrangler_path)
    assets_tbl = wrangler.get("assets")
    assets_dir = (
        str(assets_tbl.get("directory", "")).lstrip("./")
        if isinstance(assets_tbl, dict)
        else ""
    )
    pages_dir = str(wrangler.get("pages_build_output_dir", "")).lstrip("./")
    assert assets_dir == "dist" or pages_dir == "dist", (
        f"Expected assets.directory='dist' or pages_build_output_dir='dist', got {wrangler!r}"
    )
    assert str(wrangler.get("name", "")).strip(), "wrangler.toml must set non-empty project name"
    compat_date = str(wrangler.get("compatibility_date", ""))
    assert re.fullmatch(r"\d{4}-\d{2}-\d{2}", compat_date), (
        f"Invalid compatibility_date in wrangler.toml: {compat_date!r}"
    )

    node_ver = (docs_dir / ".node-version").read_text(encoding="utf-8").strip()
    assert node_ver.startswith("22"), f"Expected docs/.node-version starting with '22', got {node_ver!r}"

    headers_path = docs_dir / "public" / "_headers"
    assert headers_path.is_file() and headers_path.stat().st_size > 0

    content_cfg = docs_dir / "src" / "content.config.ts"
    assert content_cfg.is_file(), f"Missing Astro 5+/7 content config: {content_cfg}"
    cfg_src = content_cfg.read_text(encoding="utf-8")
    assert "docsLoader" in cfg_src and "docsSchema" in cfg_src

    assert (docs_dir / "package-lock.json").is_file(), "Missing docs/package-lock.json for deterministic npm ci"


@pytest.mark.tier1
def test_t1_11_03_architecture_handoff_updated_to_astro_starlight(repo_root: Path) -> None:
    handoff_path = repo_root / "docs" / "ARCHITECTURE_HANDOFF.md"
    assert handoff_path.is_file(), f"Missing {handoff_path}"
    text = handoff_path.read_text(encoding="utf-8")

    for term in ("Astro", "Starlight", "Cloudflare Pages", "fablex-formats"):
        assert term.lower() in text.lower(), (
            f"docs/ARCHITECTURE_HANDOFF.md must document {term!r}"
        )
    assert "mdBook compiles" not in text, (
        "docs/ARCHITECTURE_HANDOFF.md still declares mdBook compiles as the active build tool"
    )
    assert not re.search(r"[├└─│]\s*book\.toml", text), (
        "docs/ARCHITECTURE_HANDOFF.md still lists book.toml in the active directory layout tree"
    )


@pytest.mark.tier1
def test_t1_11_04_astro_build_succeeds_and_emits_static_artifacts(
    built_docs_dist: Path,
) -> None:
    index_html = built_docs_dist / "index.html"
    assert index_html.is_file(), f"Missing {index_html}"
    assert "FableExt" in index_html.read_text(encoding="utf-8", errors="replace")

    # Every page points link previews (Discord, Reddit) at this picture.
    assert 'property="og:image" content="https://fablex.dev/social-preview.png"' in index_html.read_text(
        encoding="utf-8"
    )
    assert (built_docs_dist / "social-preview.png").is_file(), "Missing the link preview picture"
    assert (built_docs_dist / "404.html").is_file(), "Missing docs/dist/404.html"
    assert (built_docs_dist / "_headers").is_file(), "Missing docs/dist/_headers"

    pagefind_dir = built_docs_dist / "pagefind"
    assert pagefind_dir.is_dir(), "Missing docs/dist/pagefind/ search index directory"
    assert list(pagefind_dir.glob("*.js")), "Missing Pagefind JS bundle in docs/dist/pagefind/"

    sitemaps = [
        p
        for p in (
            built_docs_dist / "sitemap-index.xml",
            built_docs_dist / "sitemap-0.xml",
        )
        if p.is_file()
    ]
    assert sitemaps, "Missing generated sitemap XML in docs/dist/"


@pytest.mark.tier1
def test_t1_11_05_rendered_docs_cover_required_sections_and_domains(
    built_docs_dist: Path,
) -> None:
    pages = aggregate_docs_dist_text(built_docs_dist)
    assert len(pages) >= 5, f"Expected multiple rendered documentation pages, found {len(pages)}"

    full_corpus = "\n".join(f"{title}\n{body}" for title, body in pages.values())
    corpus_lower = full_corpus.lower()

    required_topics = (
        "fablex new",
        "fablex check",
        "fablex inspect",
        "fablex pack",
        "manifest.schema.json",
        "patch.schema.json",
        "load_order.schema.json",
        "fablex_sdk.h",
        "fablex_api.lua",
        "tier 1",
        "tier 2",
        "tier 3",
        "internals",  # the sidebar section for architecture pages (#100)
        "mod organizer",
    )
    missing_topics = [t for t in required_topics if t not in corpus_lower]
    assert not missing_topics, f"Rendered docs/dist missing required topics: {missing_topics}"

    missing_domains = [
        d for d in ("character", "ui", "economy", "npc_social", "combat", "world") if d not in corpus_lower
    ]
    assert not missing_domains, f"Rendered docs/dist missing RPG domains: {missing_domains}"


@pytest.mark.tier1
def test_t1_11_06_rendered_docs_cover_every_locked_fx_error_code(
    built_docs_dist: Path,
) -> None:
    pages = aggregate_docs_dist_text(built_docs_dist)
    full_corpus = "\n".join(f"{title}\n{body}" for title, body in pages.values())
    missing = [code for code in LOCKED_FX_ERROR_CODES if code not in full_corpus]
    assert not missing, (
        f"Built docs/dist HTML is missing {len(missing)} locked FX-E* error code(s): {missing}"
    )
