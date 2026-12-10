"""Comment-stripping static source scanners for Rust and C/C++ files.

These helpers preserve string and character literals accurately while removing
line and block comments so opaque-box static guards (e.g., forbidding
``NtCreateFile`` hooks or static ``XInputGetState`` links) never trigger false
positives on documentation comments.
"""

from __future__ import annotations


def strip_rust_comments(text: str) -> str:
    """Strip Rust ``//`` and nested ``/* ... */`` comments while preserving strings."""
    out: list[str] = []
    n = len(text)
    i = 0

    while i < n:
        ch = text[i]
        nxt = text[i + 1] if i + 1 < n else ""

        # Line comment: // ... \n
        if ch == "/" and nxt == "/":
            i += 2
            while i < n and text[i] != "\n":
                i += 1
            continue

        # Nested block comment: /* ... */
        if ch == "/" and nxt == "*":
            depth = 1
            i += 2
            while i < n and depth > 0:
                if text[i] == "\n":
                    out.append("\n")
                if i + 1 < n and text[i] == "/" and text[i + 1] == "*":
                    depth += 1
                    i += 2
                elif i + 1 < n and text[i] == "*" and text[i + 1] == "/":
                    depth -= 1
                    i += 2
                else:
                    i += 1
            out.append(" ")
            continue

        # Raw strings: r"...", r#"..."#, br#"..."#, cr#"..."#
        raw_start = _match_rust_raw_string_prefix(text, i)
        if raw_start is not None:
            quote_pos, hashes = raw_start
            out.append(text[i : quote_pos + 1])
            i = quote_pos + 1
            closing = '"' + ("#" * hashes)
            end = text.find(closing, i)
            if end == -1:
                out.append(text[i:])
                break
            out.append(text[i : end + len(closing)])
            i = end + len(closing)
            continue

        # Normal string literal (including byte/c-string prefixes b"...", c"...")
        if ch == '"':
            out.append(ch)
            i += 1
            while i < n:
                c = text[i]
                out.append(c)
                i += 1
                if c == "\\" and i < n:
                    out.append(text[i])
                    i += 1
                elif c == '"':
                    break
            continue

        # Character literal (distinguish from lifetimes like `'a` or `'static`)
        if ch == "'" and _is_rust_char_literal(text, i):
            end = _consume_rust_char_literal(text, i)
            out.append(text[i:end])
            i = end
            continue

        out.append(ch)
        i += 1

    return "".join(out)


def mask_rust_string_literals(text: str) -> str:
    """Replace contents of Rust normal and raw string literals with empty literals.

    Preserves code outside string literals, Rust character literals (such as ``'"'``),
    and comments so static call/import regexes never trigger false positives on log
    messages or raw strings (e.g. ``r#"Dynamically resolving "XInputGetState(0)""#``).
    """
    out: list[str] = []
    n = len(text)
    i = 0

    while i < n:
        ch = text[i]
        nxt = text[i + 1] if i + 1 < n else ""

        # Preserve line comments verbatim without treating quotes inside them as strings
        if ch == "/" and nxt == "/":
            start = i
            i += 2
            while i < n and text[i] != "\n":
                i += 1
            out.append(text[start:i])
            continue

        # Preserve nested block comments verbatim without treating quotes inside them as strings
        if ch == "/" and nxt == "*":
            start = i
            depth = 1
            i += 2
            while i < n and depth > 0:
                if i + 1 < n and text[i] == "/" and text[i + 1] == "*":
                    depth += 1
                    i += 2
                elif i + 1 < n and text[i] == "*" and text[i + 1] == "/":
                    depth -= 1
                    i += 2
                else:
                    i += 1
            out.append(text[start:i])
            continue

        # Raw strings: r"...", r#"..."#, br#"..."#, cr#"..."#
        raw_start = _match_rust_raw_string_prefix(text, i)
        if raw_start is not None:
            quote_pos, hashes = raw_start
            prefix = text[i : quote_pos + 1]
            closing = '"' + ("#" * hashes)
            end = text.find(closing, quote_pos + 1)
            out.append(prefix)
            out.append(closing)
            if end == -1:
                break
            i = end + len(closing)
            continue

        # Normal string literals (including after b / c prefixes)
        if ch == '"':
            out.append('""')
            i += 1
            while i < n:
                c = text[i]
                i += 1
                if c == "\\" and i < n:
                    i += 1
                elif c == '"':
                    break
            continue

        # Character literals (prevent `'"'` from opening a string)
        if ch == "'" and _is_rust_char_literal(text, i):
            end = _consume_rust_char_literal(text, i)
            out.append(text[i:end])
            i = end
            continue

        out.append(ch)
        i += 1

    return "".join(out)


def _match_rust_raw_string_prefix(text: str, pos: int) -> tuple[int, int] | None:
    """If ``pos`` starts a Rust raw string (``r#*"``, ``br#*"``, ``cr#*"``), return ``(quote_pos, hash_count)``."""
    n = len(text)
    ch = text[pos]
    # Ensure prefix isn't the tail of an identifier (e.g. `foo_r"..."` doesn't exist, `bar` does)
    if pos > 0 and (text[pos - 1].isalnum() or text[pos - 1] == "_"):
        return None
    j = pos
    if ch in ("b", "c") and j + 1 < n and text[j + 1] == "r":
        j += 2
    elif ch == "r":
        j += 1
    else:
        return None

    hashes = 0
    while j < n and text[j] == "#":
        hashes += 1
        j += 1
    if j < n and text[j] == '"':
        return (j, hashes)
    return None


def _is_rust_char_literal(text: str, pos: int) -> bool:
    """Heuristically distinguish Rust char literals (``'a'``, ``'\\n'``) from lifetimes (``'static``)."""
    n = len(text)
    if pos + 2 >= n:
        return False
    if text[pos + 1] == "\\":
        # Escaped char literal like '\n', '\x7f', '\u{1234}'
        end = text.find("'", pos + 3)
        return end != -1 and (end - pos) <= 12 and "\n" not in text[pos:end]
    return text[pos + 2] == "'" and text[pos + 1] != "'"


def _consume_rust_char_literal(text: str, pos: int) -> int:
    """Return index immediately after a Rust char literal starting at ``pos``."""
    n = len(text)
    i = pos + 1
    while i < n:
        if text[i] == "\\" and i + 1 < n:
            i += 2
            continue
        if text[i] == "'":
            return i + 1
        i += 1
    return n


def strip_c_comments(text: str) -> str:
    """Strip C/C++ ``//`` and ``/* ... */`` comments while preserving string/char literals."""
    out: list[str] = []
    n = len(text)
    i = 0

    while i < n:
        ch = text[i]
        nxt = text[i + 1] if i + 1 < n else ""

        # Line comment: // ... (respects LF and CRLF line continuation `\` at EOL)
        if ch == "/" and nxt == "/":
            i += 2
            while i < n:
                if text[i] == "\\":
                    if i + 2 < n and text[i + 1] == "\r" and text[i + 2] == "\n":
                        out.append("\r\n")
                        i += 3
                        continue
                    if i + 1 < n and text[i + 1] == "\n":
                        out.append("\n")
                        i += 2
                        continue
                if text[i] == "\n":
                    break
                i += 1
            continue

        # Block comment: /* ... */
        if ch == "/" and nxt == "*":
            i += 2
            while i < n:
                if text[i] == "\n":
                    out.append("\n")
                if i + 1 < n and text[i] == "*" and text[i + 1] == "/":
                    i += 2
                    break
                i += 1
            out.append(" ")
            continue

        # String or character literal
        if ch in ('"', "'"):
            quote = ch
            out.append(ch)
            i += 1
            while i < n:
                c = text[i]
                out.append(c)
                i += 1
                if c == "\\" and i < n:
                    out.append(text[i])
                    i += 1
                elif c == quote:
                    break
            continue

        out.append(ch)
        i += 1

    return "".join(out)
