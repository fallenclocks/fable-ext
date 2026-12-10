"""Pure-Python 3.12 stdlib TOML, GitHub Actions YAML, and Valve VDF parsers.

Zero external pip dependencies: uses stdlib ``tomllib`` for TOML and a clean
indentation-aware YAML subset parser designed specifically for GitHub Actions
workflow files (supporting mappings, sequences, ``- key: val``, multiline
``|``/``|-``/``>``/``>-`` block scalars, flow lists/maps, quoted strings with
embedded colons/hashes, and strict tab-indentation rejection).
"""

from __future__ import annotations

import re
import tomllib
from collections.abc import Callable
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Literal


class YamlParseError(ValueError):
    """Raised when a workflow YAML file has invalid indentation (e.g., tabs) or syntax."""

    def __init__(self, line_no: int, message: str, *, source: str = "<string>") -> None:
        self.line_no = line_no
        self.source = source
        super().__init__(f"{source}:{line_no}: {message}")


def load_toml(path: Path) -> dict[str, Any]:
    """Load and parse a UTF-8 TOML file via Python 3.12 stdlib ``tomllib``."""
    return tomllib.loads(path.read_text(encoding="utf-8"))


# ---------------------------------------------------------------------------
# Pure-stdlib indentation-aware GitHub Actions YAML subset parser
# ---------------------------------------------------------------------------


_YAML_DOUBLE_ESCAPE_MAP: dict[str, str] = {
    '"': '"',
    "\\": "\\",
    "n": "\n",
    "r": "\r",
    "t": "\t",
    "/": "/",
    "0": "\0",
}


def _unescape_yaml_double(inner: str) -> str:
    """Single-pass YAML double-quoted escape decoder preserving Windows paths like ``C:\\\\new\\\\test``."""

    def _repl(match: re.Match[str]) -> str:
        return _YAML_DOUBLE_ESCAPE_MAP.get(match.group(1), match.group(0))

    return re.sub(r"\\(.)", _repl, inner)


def _strip_yaml_comment(line: str) -> str:
    """Strip an unquoted ``# ...`` comment from a single YAML line."""
    in_single = False
    in_double = False
    i = 0
    n = len(line)
    while i < n:
        ch = line[i]
        if in_double and ch == "\\":
            i += 2
            continue
        if ch == "'" and not in_double:
            if in_single and i + 1 < n and line[i + 1] == "'":
                i += 2
                continue
            in_single = not in_single
        elif ch == '"' and not in_single:
            in_double = not in_double
        elif ch == "#" and not in_single and not in_double and (i == 0 or line[i - 1].isspace()):
            return line[:i].rstrip()
        i += 1
    return line.rstrip()


def _find_colon_split(text: str) -> int:
    """Find the index of the mapping separator ``:`` outside quotes and brackets."""
    in_single = False
    in_double = False
    bracket_depth = 0
    brace_depth = 0
    i = 0
    n = len(text)
    while i < n:
        ch = text[i]
        if in_double and ch == "\\":
            i += 2
            continue
        if ch == "'" and not in_double:
            if in_single and i + 1 < n and text[i + 1] == "'":
                i += 2
                continue
            in_single = not in_single
        elif ch == '"' and not in_single:
            in_double = not in_double
        elif not in_single and not in_double:
            if ch == "[":
                bracket_depth += 1
            elif ch == "]" and bracket_depth > 0:
                bracket_depth -= 1
            elif ch == "{":
                brace_depth += 1
            elif ch == "}" and brace_depth > 0:
                brace_depth -= 1
            elif (
                ch == ":"
                and bracket_depth == 0
                and brace_depth == 0
                and (i + 1 == n or text[i + 1].isspace())
            ):
                return i
        i += 1
    return -1


def _split_flow_items(inner: str) -> list[str]:
    """Split top-level comma-separated flow collection entries respecting quotes & nesting."""
    parts: list[str] = []
    buf: list[str] = []
    in_single = False
    in_double = False
    depth = 0
    i = 0
    n = len(inner)
    while i < n:
        ch = inner[i]
        if in_double and ch == "\\":
            buf.append(ch)
            if i + 1 < n:
                buf.append(inner[i + 1])
            i += 2
            continue
        if ch == "'" and not in_double:
            if in_single and i + 1 < n and inner[i + 1] == "'":
                buf.append("''")
                i += 2
                continue
            in_single = not in_single
            buf.append(ch)
        elif ch == '"' and not in_single:
            in_double = not in_double
            buf.append(ch)
        elif not in_single and not in_double:
            if ch in "[{":
                depth += 1
                buf.append(ch)
            elif ch in "]}":
                depth = max(0, depth - 1)
                buf.append(ch)
            elif ch == "," and depth == 0:
                item = "".join(buf).strip()
                if item:
                    parts.append(item)
                buf = []
            else:
                buf.append(ch)
        else:
            buf.append(ch)
        i += 1
    tail = "".join(buf).strip()
    if tail:
        parts.append(tail)
    return parts


def _parse_scalar(raw: str) -> Any:
    """Parse a YAML scalar or inline flow collection (``[...]`` / ``{...}``)."""
    val = raw.strip()
    if not val:
        return None

    # Single-quoted string ('' escapes ')
    if len(val) >= 2 and val[0] == "'" and val[-1] == "'":
        return val[1:-1].replace("''", "'")

    # Double-quoted string (single-pass escape decoding)
    if len(val) >= 2 and val[0] == '"' and val[-1] == '"':
        return _unescape_yaml_double(val[1:-1])

    # Inline flow sequence
    if val.startswith("[") and val.endswith("]"):
        inner = val[1:-1].strip()
        if not inner:
            return []
        return [_parse_scalar(item) for item in _split_flow_items(inner)]

    # Inline flow mapping
    if val.startswith("{") and val.endswith("}"):
        inner = val[1:-1].strip()
        if not inner:
            return {}
        out: dict[str, Any] = {}
        for item in _split_flow_items(inner):
            colon = _find_colon_split(item)
            if colon != -1:
                k = str(_parse_scalar(item[:colon]))
                v = _parse_scalar(item[colon + 1 :])
                out[k] = v
        return out

    lower = val.lower()
    if lower in ("null", "~"):
        return None
    if lower == "true":
        return True
    if lower == "false":
        return False

    # Integers & floats (avoid mangling strings like "01" or "1.0.0")
    if re.fullmatch(r"[+-]?(?:0|[1-9][0-9]*)", val):
        return int(val)
    if re.fullmatch(r"[+-]?(?:0|[1-9][0-9]*)\.[0-9]+", val):
        return float(val)

    return val


def _unquote_key(raw_key: str) -> str:
    key = raw_key.strip()
    if len(key) >= 2 and ((key[0] == '"' and key[-1] == '"') or (key[0] == "'" and key[-1] == "'")):
        return str(_parse_scalar(key))
    return key


@dataclass
class _YamlLine:
    line_no: int
    indent: int
    raw: str
    content: str


def _preprocess_yaml_lines(text: str, *, source: str) -> list[_YamlLine]:
    """Validate indentation (rejecting raw leading tabs) and normalize lines."""
    lines: list[_YamlLine] = []
    for idx, raw in enumerate(text.splitlines(), start=1):
        # Reject any leading tab indentation strictly (YAML 1.2 forbids tabs for indentation)
        leading = raw[: len(raw) - len(raw.lstrip(" \t"))]
        if "\t" in leading:
            raise YamlParseError(idx, "Tab character forbidden in YAML indentation", source=source)
        stripped = raw.lstrip(" ")
        indent = len(raw) - len(stripped)
        lines.append(_YamlLine(line_no=idx, indent=indent, raw=raw, content=stripped))
    return lines


def _is_blank_or_comment(line: _YamlLine) -> bool:
    s = line.content.strip()
    return not s or s.startswith("#")


def _consume_block_scalar(
    lines: list[_YamlLine], start_idx: int, parent_indent: int, indicator: str
) -> tuple[str, int]:
    """Parse a YAML ``|``/``|-``/``|+``/``>``/``>-``/``>+`` block scalar."""
    folded = indicator.startswith(">")
    chomp = "clip"
    if indicator.endswith("-"):
        chomp = "strip"
    elif indicator.endswith("+"):
        chomp = "keep"

    idx = start_idx
    block_indent: int | None = None
    collected: list[str] = []

    while idx < len(lines):
        ln = lines[idx]
        if not ln.content.strip():
            collected.append("")
            idx += 1
            continue
        if block_indent is None:
            if ln.indent <= parent_indent:
                break
            block_indent = ln.indent
        elif ln.indent < block_indent:
            break
        collected.append(ln.raw[block_indent:])
        idx += 1

    # Trim trailing blank lines unless chomp == keep
    trailing_blanks = 0
    while collected and collected[-1] == "":
        collected.pop()
        trailing_blanks += 1

    if not collected:
        return ("", idx)

    if folded:
        paragraphs: list[str] = []
        current: list[str] = []
        for item in collected:
            if item == "":
                if current:
                    paragraphs.append(" ".join(current))
                    current = []
                paragraphs.append("")
            else:
                current.append(item)
        if current:
            paragraphs.append(" ".join(current))
        body = "\n".join(paragraphs)
    else:
        body = "\n".join(collected)

    if chomp == "strip":
        return (body, idx)
    if chomp == "keep":
        return (body + ("\n" * (trailing_blanks + 1)), idx)
    return (body + "\n", idx)


def _skip_empty(lines: list[_YamlLine], idx: int) -> int:
    while idx < len(lines) and _is_blank_or_comment(lines[idx]):
        idx += 1
    return idx


def _parse_block(lines: list[_YamlLine], idx: int, min_indent: int, source: str) -> tuple[Any, int]:
    idx = _skip_empty(lines, idx)
    if idx >= len(lines) or lines[idx].indent < min_indent:
        return (None, idx)

    ln = lines[idx]
    cleaned = _strip_yaml_comment(ln.content)
    if cleaned == "---":
        return _parse_block(lines, idx + 1, min_indent, source)
    if ln.indent == 0 and cleaned == "...":
        return (None, idx)
    if cleaned == "-" or cleaned.startswith("- "):
        return _parse_sequence(lines, idx, ln.indent, source)
    if _find_colon_split(cleaned) != -1:
        return _parse_mapping(lines, idx, ln.indent, source)
    return (_parse_scalar(cleaned), idx + 1)


def _parse_sequence(
    lines: list[_YamlLine], idx: int, seq_indent: int, source: str
) -> tuple[list[Any], int]:
    items: list[Any] = []
    while True:
        idx = _skip_empty(lines, idx)
        if idx >= len(lines):
            break
        ln = lines[idx]
        if ln.indent != seq_indent:
            break
        cleaned = _strip_yaml_comment(ln.content)
        if cleaned != "-" and not cleaned.startswith("- "):
            break

        rest = cleaned[1:].lstrip(" ")
        if not rest:
            val, idx = _parse_block(lines, idx + 1, seq_indent + 1, source)
            items.append(val)
            continue

        # Block scalar right after `- |` or `- >`
        if rest in ("|", "|-", "|+", ">", ">-", ">+"):
            val, idx = _consume_block_scalar(lines, idx + 1, seq_indent, rest)
            items.append(val)
            continue

        # Inline mapping item starting on the same line: `- key: val`
        colon = _find_colon_split(rest)
        if colon != -1 and not rest.startswith("{"):
            item_indent = seq_indent + (len(ln.content) - len(ln.content[1:].lstrip(" ")))
            item_map: dict[str, Any] = {}
            key = _unquote_key(rest[:colon])
            val_part = rest[colon + 1 :].strip()
            if val_part in ("|", "|-", "|+", ">", ">-", ">+"):
                val, idx = _consume_block_scalar(lines, idx + 1, item_indent, val_part)
                item_map[key] = val
            elif val_part:
                item_map[key] = _parse_scalar(val_part)
                idx += 1
            else:
                val, idx = _parse_block(lines, idx + 1, item_indent + 1, source)
                item_map[key] = val

            # Parse remaining sibling keys aligned at `item_indent`
            next_idx = _skip_empty(lines, idx)
            if next_idx < len(lines) and lines[next_idx].indent == item_indent:
                next_clean = _strip_yaml_comment(lines[next_idx].content)
                if not next_clean.startswith("- ") and _find_colon_split(next_clean) != -1:
                    extra_map, idx = _parse_mapping(lines, next_idx, item_indent, source)
                    item_map.update(extra_map)
            items.append(item_map)
            continue

        # Simple scalar item
        items.append(_parse_scalar(rest))
        idx += 1

    return (items, idx)


def _parse_mapping(
    lines: list[_YamlLine], idx: int, map_indent: int, source: str
) -> tuple[dict[str, Any], int]:
    mapping: dict[str, Any] = {}
    while True:
        idx = _skip_empty(lines, idx)
        if idx >= len(lines):
            break
        ln = lines[idx]
        if ln.indent != map_indent:
            break
        cleaned = _strip_yaml_comment(ln.content)
        if cleaned == "-" or cleaned.startswith("- "):
            break
        if map_indent == 0 and cleaned == "...":
            break
        colon = _find_colon_split(cleaned)
        if colon == -1:
            raise YamlParseError(
                ln.line_no, f"Expected mapping 'key: value', got {cleaned!r}", source=source
            )
        key = _unquote_key(cleaned[:colon])
        val_part = cleaned[colon + 1 :].strip()

        if val_part in ("|", "|-", "|+", ">", ">-", ">+"):
            scalar_val, idx = _consume_block_scalar(lines, idx + 1, map_indent, val_part)
            mapping[key] = scalar_val
        elif val_part:
            mapping[key] = _parse_scalar(val_part)
            idx += 1
        else:
            next_idx = _skip_empty(lines, idx + 1)
            if next_idx >= len(lines) or lines[next_idx].indent < map_indent:
                mapping[key] = None
                idx = next_idx
            elif lines[next_idx].indent == map_indent:
                next_clean = _strip_yaml_comment(lines[next_idx].content)
                # YAML allows sequences indented at the same level as their parent key
                if next_clean == "-" or next_clean.startswith("- "):
                    seq_val, idx = _parse_sequence(lines, next_idx, map_indent, source)
                    mapping[key] = seq_val
                else:
                    mapping[key] = None
                    idx = next_idx
            else:
                block_val, idx = _parse_block(lines, next_idx, map_indent + 1, source)
                mapping[key] = block_val

    return (mapping, idx)


def parse_yaml_text(text: str, *, source: str = "<string>") -> Any:
    """Parse a GitHub Actions YAML document into native Python objects."""
    lines = _preprocess_yaml_lines(text, source=source)
    if not lines:
        return {}
    data, idx = _parse_block(lines, 0, 0, source)
    idx = _skip_empty(lines, idx)
    if (
        idx < len(lines)
        and lines[idx].indent == 0
        and _strip_yaml_comment(lines[idx].content) == "..."
    ):
        idx = _skip_empty(lines, idx + 1)
    if idx < len(lines):
        ln = lines[idx]
        raise YamlParseError(
            ln.line_no,
            f"Unexpected trailing content or misaligned indentation at indent {ln.indent}: {ln.content!r}",
            source=source,
        )
    return data if data is not None else {}


# ---------------------------------------------------------------------------
# High-level GitHub Actions Workflow Document API
# ---------------------------------------------------------------------------


_SECRET_EXPR_RE = re.compile(r"\bsecrets(?:\.[A-Za-z0-9_]+|\[['\"][A-Za-z0-9_]+['\"]\])")

_OS_CMP_RE = re.compile(
    r"(!\s*\(\s*)?"
    r"(?:"
    r"(?:runner\.os|matrix\.[A-Za-z0-9_.-]+)\s*(==|!=)\s*['\"]([^'\"]+)['\"]"
    r"|['\"]([^'\"]+)['\"]\s*(==|!=)\s*(?:runner\.os|matrix\.[A-Za-z0-9_.-]+)"
    r")",
    flags=re.IGNORECASE,
)
_OS_FUNC_RE = re.compile(
    r"(!\s*)?(?:contains|startsWith|endsWith)\s*\(\s*(?:runner\.os|matrix\.[A-Za-z0-9_.-]+)\s*,\s*['\"]([^'\"]+)['\"]\s*\)",
    flags=re.IGNORECASE,
)


def _os_token_kind(raw: str) -> str | None:
    low = raw.lower()
    if "windows" in low:
        return "windows"
    if "linux" in low or "ubuntu" in low:
        return "linux"
    if "macos" in low:
        return "macos"
    return None


def _strip_outer_gha_parens(expr: str) -> str:
    """Strip outer ``${{ ... }}`` and balanced enclosing ``(...)`` from a GHA expression."""
    s = expr.strip()
    if s.startswith("${{") and s.endswith("}}") and "}}" not in s[3:-2]:
        s = s[3:-2].strip()
    while s.startswith("(") and s.endswith(")"):
        depth = 0
        in_single = False
        in_double = False
        matches_outer = True
        i = 0
        n = len(s)
        while i < n:
            ch = s[i]
            if in_single:
                if ch == "'":
                    if i + 1 < n and s[i + 1] == "'":
                        i += 2
                        continue
                    in_single = False
            elif in_double:
                if ch == "\\" and i + 1 < n:
                    i += 2
                    continue
                if ch == '"':
                    in_double = False
            elif ch == "'":
                in_single = True
            elif ch == '"':
                in_double = True
            elif ch == "(":
                depth += 1
            elif ch == ")":
                depth -= 1
                if depth == 0 and i < n - 1:
                    matches_outer = False
                    break
            i += 1
        if matches_outer and depth == 0:
            s = s[1:-1].strip()
        else:
            break
    return s


def _split_top_level_op(expr: str, op: str) -> list[str]:
    """Split a GHA expression on top-level ``op`` (``||`` or ``&&``), respecting quotes and parens."""
    parts: list[str] = []
    buf: list[str] = []
    depth = 0
    in_single = False
    in_double = False
    i = 0
    n = len(expr)
    op_len = len(op)
    while i < n:
        ch = expr[i]
        if in_single:
            buf.append(ch)
            if ch == "'":
                if i + 1 < n and expr[i + 1] == "'":
                    buf.append(expr[i + 1])
                    i += 2
                    continue
                in_single = False
            i += 1
            continue
        if in_double:
            buf.append(ch)
            if ch == "\\" and i + 1 < n:
                buf.append(expr[i + 1])
                i += 2
                continue
            if ch == '"':
                in_double = False
            i += 1
            continue
        if ch == "'":
            in_single = True
            buf.append(ch)
            i += 1
            continue
        if ch == '"':
            in_double = True
            buf.append(ch)
            i += 1
            continue
        if ch == "(":
            depth += 1
            buf.append(ch)
            i += 1
            continue
        if ch == ")":
            if depth > 0:
                depth -= 1
            buf.append(ch)
            i += 1
            continue
        if depth == 0 and expr.startswith(op, i):
            parts.append("".join(buf).strip())
            buf = []
            i += op_len
            continue
        buf.append(ch)
        i += 1
    parts.append("".join(buf).strip())
    return parts


def _eval_os_leaf(base_os: set[str], expr: str) -> set[str]:
    """Narrow ``base_os`` for a single non-compound GHA ``if:`` clause."""
    result = set(base_os)
    positive: set[str] = set()
    negated: set[str] = set()

    for match in _OS_CMP_RE.finditer(expr):
        outer_bang = bool(match.group(1))
        if match.group(2) is not None:
            op = match.group(2)
            val = match.group(3)
        else:
            val = match.group(4)
            op = match.group(5)
        kind = _os_token_kind(val)
        if kind is None:
            continue
        is_neg = (op == "!=") ^ outer_bang
        if is_neg:
            negated.add(kind)
        else:
            positive.add(kind)

    for match in _OS_FUNC_RE.finditer(expr):
        is_neg = bool(match.group(1))
        kind = _os_token_kind(match.group(2))
        if kind is None:
            continue
        if is_neg:
            negated.add(kind)
        else:
            positive.add(kind)

    if positive:
        result &= positive
    if negated:
        result -= negated
    return result


def _is_pure_os_leaf(expr: str) -> bool:
    s = _strip_outer_gha_parens(expr)
    return bool(_OS_CMP_RE.fullmatch(s) or _OS_FUNC_RE.fullmatch(s))


def _eval_os_if_expr(base_os: set[str], expr: str) -> set[str]:
    """Evaluate the set of OSes on which a GHA ``if:`` expression can evaluate true."""
    s = _strip_outer_gha_parens(expr)
    if not s:
        return set(base_os)

    or_parts = _split_top_level_op(s, "||")
    if len(or_parts) > 1:
        union_os: set[str] = set()
        for part in or_parts:
            union_os |= _eval_os_if_expr(base_os, part)
        return union_os

    and_parts = _split_top_level_op(s, "&&")
    if len(and_parts) > 1:
        inter_os = set(base_os)
        for part in and_parts:
            inter_os &= _eval_os_if_expr(base_os, part)
        return inter_os

    if s.startswith("!"):
        rest = s[1:].strip()
        if rest.startswith("(") and rest.endswith(")"):
            inner = _strip_outer_gha_parens(rest)
            if inner != rest:
                inner_or = _split_top_level_op(inner, "||")
                if all(_is_pure_os_leaf(p) for p in inner_or):
                    return set(base_os) - _eval_os_if_expr(base_os, inner)
                return set(base_os)

    return _eval_os_leaf(base_os, s)


def _apply_os_if_filter(os_set: set[str], if_expr: str | None) -> None:
    """Narrow ``os_set`` using OS comparison clauses in a GitHub Actions ``if:`` expression."""
    if not if_expr:
        return
    narrowed = _eval_os_if_expr(os_set, if_expr)
    os_set.clear()
    os_set.update(narrowed)


@dataclass(frozen=True)
class StepSpec:
    """Structured representation of a single GitHub Actions job step."""

    name: str
    step_id: str | None
    uses: str | None
    run: str | None
    if_expr: str | None
    shell: str | None
    working_directory: str | None
    with_map: dict[str, Any] = field(default_factory=dict)
    env: dict[str, str] = field(default_factory=dict)
    continue_on_error: bool = False

    def effective_os_scope(self, job: JobSpec) -> Literal["linux", "windows", "both", "other"]:
        """Infer effective OS scope from job runners/matrix plus job and step ``if:`` guards."""
        os_set = set(job.resolved_os_set)
        if not os_set:
            return "other"

        _apply_os_if_filter(os_set, job.if_expr)
        _apply_os_if_filter(os_set, self.if_expr)

        has_lin = "linux" in os_set
        has_win = "windows" in os_set
        if has_lin and has_win:
            return "both"
        if has_win:
            return "windows"
        if has_lin:
            return "linux"
        return "other"


@dataclass(frozen=True)
class JobSpec:
    """Structured representation of a GitHub Actions workflow job."""

    id: str
    name: str
    runs_on: Any
    resolved_runners: tuple[str, ...]
    resolved_os_set: frozenset[str]
    needs: tuple[str, ...]
    if_expr: str | None
    env: dict[str, str]
    working_directory: str | None
    steps: tuple[StepSpec, ...]


def _classify_runner_os(runner: str) -> str:
    low = runner.lower()
    if "windows" in low:
        return "windows"
    if "ubuntu" in low or "linux" in low:
        return "linux"
    if "macos" in low:
        return "macos"
    return "other"


def _resolve_job_runners(job_raw: dict[str, Any]) -> tuple[tuple[str, ...], frozenset[str]]:
    runs_on = job_raw.get("runs-on")
    runners: list[str] = []

    strategy = job_raw.get("strategy")
    matrix = strategy.get("matrix") if isinstance(strategy, dict) else None

    if isinstance(runs_on, str):
        # Resolve matrix expression like `${{ matrix.os }}` or `${{ matrix.runner }}`
        m = re.search(r"\$\{\{\s*matrix\.([A-Za-z0-9_-]+)\s*\}\}", runs_on)
        if m and isinstance(matrix, dict):
            var_name = m.group(1)
            raw_vals = matrix.get(var_name)
            if isinstance(raw_vals, list):
                for item in raw_vals:
                    if isinstance(item, str):
                        runners.append(item)
            # Also scan matrix.include entries
            inc = matrix.get("include")
            if isinstance(inc, list):
                for entry in inc:
                    if isinstance(entry, dict) and isinstance(entry.get(var_name), str):
                        runners.append(entry[var_name])
        else:
            runners.append(runs_on)
    elif isinstance(runs_on, list):
        for item in runs_on:
            if isinstance(item, str):
                runners.append(item)

    deduped = tuple(dict.fromkeys(runners))
    os_set = frozenset(_classify_runner_os(r) for r in deduped)
    return (deduped, os_set)


def _str_dict(raw: Any) -> dict[str, str]:
    if not isinstance(raw, dict):
        return {}
    return {str(k): "" if v is None else str(v) for k, v in raw.items()}


class WorkflowDoc:
    """High-level query wrapper over a parsed GitHub Actions workflow file."""

    def __init__(self, path: Path, raw_text: str, data: dict[str, Any]) -> None:
        self.path = path
        self.raw_text = raw_text
        self.data = data

    @property
    def name(self) -> str:
        val = self.data.get("name")
        return str(val) if val is not None else ""

    @property
    def env(self) -> dict[str, str]:
        return _str_dict(self.data.get("env"))

    def triggers(self) -> set[str]:
        """Return workflow trigger event names (e.g., ``{'push', 'pull_request'}``)."""
        on_val = self.data.get("on")
        if isinstance(on_val, str):
            return {on_val}
        if isinstance(on_val, list):
            return {str(item) for item in on_val if item is not None}
        if isinstance(on_val, dict):
            return {str(k) for k in on_val}
        return set()

    def jobs(self) -> dict[str, JobSpec]:
        """Return mapping of job ID to parsed ``JobSpec``."""
        raw_jobs = self.data.get("jobs")
        if not isinstance(raw_jobs, dict):
            return {}
        result: dict[str, JobSpec] = {}
        for job_id, job_raw in raw_jobs.items():
            if not isinstance(job_raw, dict):
                continue
            resolved_runners, resolved_os = _resolve_job_runners(job_raw)
            needs_raw = job_raw.get("needs")
            needs: tuple[str, ...]
            if isinstance(needs_raw, str):
                needs = (needs_raw,)
            elif isinstance(needs_raw, list):
                needs = tuple(str(n) for n in needs_raw)
            else:
                needs = ()

            defaults = job_raw.get("defaults")
            default_wd: str | None = None
            if isinstance(defaults, dict):
                run_def = defaults.get("run")
                if isinstance(run_def, dict) and isinstance(run_def.get("working-directory"), str):
                    default_wd = run_def["working-directory"]

            raw_steps = job_raw.get("steps")
            steps: list[StepSpec] = []
            if isinstance(raw_steps, list):
                for s in raw_steps:
                    if not isinstance(s, dict):
                        continue
                    wd = s.get("working-directory")
                    if wd is None:
                        wd = default_wd
                    with_raw = s.get("with")
                    steps.append(
                        StepSpec(
                            name=str(s.get("name", "")),
                            step_id=str(s["id"]) if s.get("id") is not None else None,
                            uses=str(s["uses"]) if s.get("uses") is not None else None,
                            run=str(s["run"]) if s.get("run") is not None else None,
                            if_expr=str(s["if"]) if s.get("if") is not None else None,
                            shell=str(s["shell"]) if s.get("shell") is not None else None,
                            working_directory=str(wd) if wd is not None else None,
                            with_map=dict(with_raw) if isinstance(with_raw, dict) else {},
                            env=_str_dict(s.get("env")),
                            continue_on_error=s.get("continue-on-error") is True,
                        )
                    )

            result[str(job_id)] = JobSpec(
                id=str(job_id),
                name=str(job_raw.get("name", job_id)),
                runs_on=job_raw.get("runs-on"),
                resolved_runners=resolved_runners,
                resolved_os_set=resolved_os,
                needs=needs,
                if_expr=str(job_raw["if"]) if job_raw.get("if") is not None else None,
                env=_str_dict(job_raw.get("env")),
                working_directory=default_wd,
                steps=tuple(steps),
            )
        return result

    def find_steps(
        self, predicate: Callable[[JobSpec, StepSpec], bool]
    ) -> list[tuple[JobSpec, StepSpec]]:
        """Search all jobs/steps matching ``predicate(job, step)``."""
        matches: list[tuple[JobSpec, StepSpec]] = []
        for job in self.jobs().values():
            for step in job.steps:
                if predicate(job, step):
                    matches.append((job, step))
        return matches

    def secrets_in_if_expressions(self) -> list[tuple[str, str]]:
        """Return ``(location, if_expr)`` for any job/step ``if:`` directly referencing ``secrets.``."""
        violations: list[tuple[str, str]] = []
        for job in self.jobs().values():
            if job.if_expr and _SECRET_EXPR_RE.search(job.if_expr):
                violations.append((f"job:{job.id}", job.if_expr))
            for idx, step in enumerate(job.steps):
                if step.if_expr and _SECRET_EXPR_RE.search(step.if_expr):
                    label = step.name or f"step#{idx}"
                    violations.append((f"job:{job.id}/{label}", step.if_expr))
        return violations

    def secrets_referenced(self) -> set[str]:
        """Return all ``secrets.<NAME>`` names referenced anywhere in the workflow."""
        return set(_SECRET_EXPR_RE.findall(self.raw_text))


def load_workflow(path: Path) -> WorkflowDoc:
    """Load and parse a GitHub Actions workflow YAML file."""
    raw_text = path.read_text(encoding="utf-8")
    parsed = parse_yaml_text(raw_text, source=str(path))
    if not isinstance(parsed, dict):
        raise YamlParseError(1, "Workflow root must be a YAML mapping", source=str(path))
    return WorkflowDoc(path=path, raw_text=raw_text, data=parsed)


def parse_vdf_paths(text: str) -> list[str]:
    """Extract ``"path"`` values from a Valve KeyValues ``libraryfolders.vdf`` file."""
    paths: list[str] = []
    for match in re.finditer(r'"path"\s+"([^"]+)"', text, flags=re.IGNORECASE):
        raw = match.group(1).replace("\\\\", "\\")
        paths.append(raw)
    return paths
