"""Stdlib HTMLParser helper for inspecting rendered Astro Starlight docs/dist HTML."""

from __future__ import annotations

from html.parser import HTMLParser
from pathlib import Path


class _VisibleTextExtractor(HTMLParser):
    """Extracts ``<title>`` and visible rendered text while ignoring script/style blocks."""

    def __init__(self) -> None:
        super().__init__(convert_charrefs=True)
        self._skip_depth = 0
        self._in_title = False
        self.title_parts: list[str] = []
        self.text_parts: list[str] = []

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        _ = attrs
        lower = tag.lower()
        if lower in {"script", "style"}:
            self._skip_depth += 1
        elif lower == "title":
            self._in_title = True

    def handle_endtag(self, tag: str) -> None:
        lower = tag.lower()
        if lower in {"script", "style"} and self._skip_depth > 0:
            self._skip_depth -= 1
        elif lower == "title":
            self._in_title = False
        elif lower in {"p", "div", "li", "tr", "td", "th", "h1", "h2", "h3", "h4", "h5", "h6", "br", "pre", "code"}:
            self.text_parts.append("\n")

    def handle_data(self, data: str) -> None:
        if self._skip_depth > 0:
            return
        if self._in_title:
            self.title_parts.append(data)
        self.text_parts.append(data)


def extract_html_text(html: str) -> tuple[str, str]:
    """Return ``(title, visible_text)`` extracted from an HTML document."""
    parser = _VisibleTextExtractor()
    parser.feed(html)
    parser.close()
    title = "".join(parser.title_parts).strip()
    text = "".join(parser.text_parts)
    return (title, text)


def aggregate_docs_dist_text(dist_dir: Path) -> dict[Path, tuple[str, str]]:
    """Map every HTML file (relative to ``dist_dir``) to ``(title, visible_text)``."""
    results: dict[Path, tuple[str, str]] = {}
    for html_path in sorted(dist_dir.rglob("*.html")):
        rel = html_path.relative_to(dist_dir)
        content = html_path.read_text(encoding="utf-8", errors="replace")
        results[rel] = extract_html_text(content)
    return results
