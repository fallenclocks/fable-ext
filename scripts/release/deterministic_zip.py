#!/usr/bin/env python3
"""Create bit-for-bit reproducible ZIP archives across Windows and Linux.

Normalizes entry ordering (sorted UTF-8 POSIX paths), timestamps (fixed UTC or
``SOURCE_DATE_EPOCH``), compression level, and file permissions so identical build
inputs produce the exact same archive SHA-256 on any runner.
"""

from __future__ import annotations

import argparse
import datetime
import os
import stat
import sys
import zipfile
from pathlib import Path

# Default fixed ZIP timestamp: 2026-01-01T00:00:00Z (ZIP supports years >= 1980).
DEFAULT_TIMESTAMP = (2026, 1, 1, 0, 0, 0)


def resolve_timestamp(source_date_epoch: str | None = None) -> tuple[int, int, int, int, int, int]:
    """Resolve a 6-tuple ZIP timestamp from ``SOURCE_DATE_EPOCH`` or the fixed default."""
    raw = source_date_epoch if source_date_epoch is not None else os.environ.get("SOURCE_DATE_EPOCH")
    if not raw or not raw.strip():
        return DEFAULT_TIMESTAMP
    epoch = int(raw.strip())
    dt = datetime.datetime.fromtimestamp(epoch, tz=datetime.UTC)
    if dt.year < 1980:
        return (1980, 1, 1, 0, 0, 0)
    return (dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second)


def _normalize_arcname(name: str) -> str:
    cleaned = name.replace("\\", "/").lstrip("/")
    if not cleaned or ".." in cleaned.split("/"):
        raise ValueError(f"invalid archive path: {name!r}")
    return cleaned


def _external_attr_for(path: Path) -> int:
    """Return normalized Unix permissions in the upper 16 bits of ZipInfo.external_attr."""
    mode = 0o644
    try:
        st = path.stat()
        if os.name != "nt" and (st.st_mode & stat.S_IXUSR):
            mode = 0o755
    except OSError:
        pass
    if path.suffix.lower() in {".exe", ".dll", ".cmd", ".bat", ".sh", ".ps1"}:
        mode = 0o755
    return (stat.S_IFREG | mode) << 16


def build_deterministic_zip(
    output_zip: Path,
    source_dir: Path,
    *,
    prefix: str = "",
    extra_files: list[tuple[Path, str]] | None = None,
    exclude_names: set[str] | None = None,
    timestamp: tuple[int, int, int, int, int, int] | None = None,
) -> list[str]:
    """Write a deterministic ZIP archive and return the sorted list of archived paths."""
    if not source_dir.is_dir():
        raise FileNotFoundError(f"source directory does not exist: {source_dir}")

    ts = timestamp or resolve_timestamp()
    excluded = exclude_names or set()
    entries: dict[str, Path] = {}

    clean_prefix = prefix.strip("/\\").replace("\\", "/")
    for path in sorted(source_dir.rglob("*")):
        if not path.is_file():
            continue
        rel_parts = path.relative_to(source_dir).parts
        if any(part in excluded for part in rel_parts):
            continue
        if path.suffix.lower() == ".pyc":
            continue
        rel_posix = "/".join(rel_parts)
        arcname = f"{clean_prefix}/{rel_posix}" if clean_prefix else rel_posix
        arcname = _normalize_arcname(arcname)
        entries[arcname] = path

    for disk_path, raw_arcname in extra_files or []:
        if not disk_path.is_file():
            raise FileNotFoundError(f"extra file does not exist: {disk_path}")
        arcname = _normalize_arcname(raw_arcname)
        entries[arcname] = disk_path

    sorted_names = sorted(entries.keys(), key=lambda s: s.encode("utf-8"))
    output_zip.parent.mkdir(parents=True, exist_ok=True)

    with zipfile.ZipFile(
        output_zip,
        mode="w",
        compression=zipfile.ZIP_DEFLATED,
        compresslevel=9,
    ) as zf:
        for arcname in sorted_names:
            src = entries[arcname]
            data = src.read_bytes()
            info = zipfile.ZipInfo(filename=arcname, date_time=ts)
            info.compress_type = zipfile.ZIP_DEFLATED
            info.create_system = 3  # Unix for consistent external_attr interpretation
            info.external_attr = _external_attr_for(src)
            zf.writestr(info, data, compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)

    return sorted_names


def _parse_extra(spec: str) -> tuple[Path, str]:
    # Split on the LAST ':' so Windows drive paths like `C:\foo\LICENSE:LICENSE` parse cleanly.
    idx = spec.rfind(":")
    if idx <= 0 or idx == len(spec) - 1:
        raise argparse.ArgumentTypeError(
            f"expected DISK_PATH:ARCHIVE_PATH for --extra-file, got {spec!r}"
        )
    return Path(spec[:idx]), spec[idx + 1 :]


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("output", type=Path, help="Output .zip file path")
    ap.add_argument("source_dir", type=Path, help="Directory whose files will be archived")
    ap.add_argument(
        "--prefix",
        default="",
        help="Optional top-level folder prefix inside the ZIP archive",
    )
    ap.add_argument(
        "--extra-file",
        action="append",
        default=[],
        type=_parse_extra,
        help="Additional file mapping as DISK_PATH:ARCHIVE_PATH (repeatable)",
    )
    ap.add_argument(
        "--exclude",
        action="append",
        default=["__pycache__"],
        help="Directory or file name to skip (repeatable; defaults to __pycache__)",
    )
    args = ap.parse_args(argv)
    archived = build_deterministic_zip(
        args.output,
        args.source_dir,
        prefix=args.prefix,
        extra_files=args.extra_file,
        exclude_names=set(args.exclude),
    )
    print(f"deterministic_zip: wrote {args.output} ({len(archived)} files)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
