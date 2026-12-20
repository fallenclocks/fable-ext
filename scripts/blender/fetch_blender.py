"""Downloads and unpacks a Blender release. CI uses --pinned, local runs default to newest.

    python scripts/blender/fetch_blender.py 4.5 --dest ~/blender

Prints the path of the Blender program and, on GitHub Actions, writes `exe=<path>` and
`file=<archive name>` to $GITHUB_OUTPUT. Only download.blender.org is contacted.
"""

from __future__ import annotations

import argparse
import hashlib
import http.client
import os
import re
import shutil
import sys
import tarfile
import tempfile
import time
import urllib.error
import urllib.request
import zipfile
from pathlib import Path

BASE = "https://download.blender.org/release"
# download.blender.org sometimes answers 403 to Python's default User-Agent from CI
# runners, so send a plain one and retry transient refusals with backoff.
USER_AGENT = "Mozilla/5.0 (compatible; fablex-ci-fetch/1.0)"
RETRY_CODES = {403, 408, 429, 500, 502, 503, 504}
ATTEMPTS = 6


def urlopen(url: str, timeout: int):
    req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    for attempt in range(1, ATTEMPTS + 1):
        try:
            return urllib.request.urlopen(req, timeout=timeout)
        except urllib.error.HTTPError as e:
            if e.code not in RETRY_CODES or attempt == ATTEMPTS:
                raise
            reason = f"HTTP {e.code}"
        except (urllib.error.URLError, TimeoutError, ConnectionError) as e:
            if attempt == ATTEMPTS:
                raise
            reason = str(e)
        delay = 5 * 2 ** (attempt - 1)
        print(
            f"{url}: {reason}, retrying in {delay}s ({attempt}/{ATTEMPTS})",
            file=sys.stderr,
        )
        time.sleep(delay)
    raise AssertionError("unreachable")


def platform_suffix() -> str:
    if sys.platform.startswith("linux"):
        return "linux-x64.tar.xz"
    if sys.platform == "win32":
        return "windows-x64.zip"
    if sys.platform == "darwin":
        return "macos-arm64.dmg"
    raise SystemExit(f"unsupported platform {sys.platform}")


SUFFIXES = ("linux-x64.tar.xz", "windows-x64.zip")


def pins():
    try:
        import tomllib
    except ImportError as e:
        raise SystemExit("Blender pins require Python 3.11 or later (tomllib)") from e

    with Path(__file__).with_name("releases.toml").open("rb") as f:
        releases = tomllib.load(f)
    if not releases:
        raise SystemExit("empty Blender release manifest")
    for series, record in releases.items():
        if not (
            re.fullmatch(r"[0-9]+\.[0-9]+", series)
            and isinstance(record, dict)
            and record.keys() == {"patch", *SUFFIXES}
            and type(record["patch"]) is int
            and record["patch"] >= 0
            and all(
                isinstance(record[k], str) and re.fullmatch("[a-f0-9]{64}", record[k])
                for k in SUFFIXES
            )
        ):
            raise SystemExit(f"invalid Blender pin for {series}")
    return releases


def listing_for(series: str) -> str:
    with urlopen(f"{BASE}/Blender{series}/", timeout=60) as r:
        return r.read().decode("utf-8", "replace")


def newest_patch(series: str, suffix: str, listing: str) -> int:
    pattern = re.compile(
        rf'href="blender-{re.escape(series)}\.([0-9]+)-{re.escape(suffix)}"'
    )
    found = pattern.findall(listing)
    if not found:
        raise SystemExit(f"no Blender {series} build for {suffix}")
    return max(map(int, found))


def check_latest() -> int:
    status = 0
    for series, record in pins().items():
        try:
            listing = listing_for(series)
            latest = {
                suffix: newest_patch(series, suffix, listing) for suffix in SUFFIXES
            }
        except (OSError, http.client.HTTPException, SystemExit) as e:
            print(
                f"Blender {series} listing unavailable or incomplete: {e}",
                file=sys.stderr,
            )
            status = 2
            continue
        print(f"Pinned {series}.{record['patch']}")
        for suffix, number in latest.items():
            print(f"  {suffix}: {series}.{number}")
        if any(number != record["patch"] for number in latest.values()):
            status = max(status, 1)
        if len(set(latest.values())) > 1:
            status = 2
            print(f"Partial release for {series}", file=sys.stderr)
    return status


def verify(path: Path, digest: str) -> None:
    with path.open("rb") as f:
        if hashlib.file_digest(f, "sha256").hexdigest() != digest:
            raise SystemExit(f"SHA-256 mismatch for {path}")


def output(**values: str) -> None:
    if out := os.environ.get("GITHUB_OUTPUT"):
        with open(out, "a", encoding="utf-8") as f:
            f.writelines(f"{key}={value}\n" for key, value in values.items())


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument(
        "--check-latest", action="store_true", help="compare all pins against upstream"
    )
    ap.add_argument(
        "--pinned", action="store_true", help="use the reviewed release manifest"
    )
    ap.add_argument("series", nargs="?", help="major.minor, such as 4.5")
    ap.add_argument("--dest", default=str(Path.home() / "blender"))
    ap.add_argument(
        "--name-only", action="store_true", help="print the archive name and stop"
    )
    ap.add_argument(
        "--name",
        default="",
        help="archive name from an earlier --name-only run; skips the listing",
    )
    args = ap.parse_args()
    if args.check_latest:
        if args.series or args.name or args.pinned or args.name_only:
            ap.error("run --check-latest by itself")
        return check_latest()
    series = args.series
    if not series or not re.fullmatch(r"[0-9]+\.[0-9]+", series):
        ap.error("expected a major.minor series")
    suffix = platform_suffix()
    digest = None
    if args.pinned:
        record = pins().get(series)
        if args.name or not record or suffix not in SUFFIXES:
            ap.error(
                "--pinned requires a supported series and platform and excludes --name"
            )
        name = f"blender-{series}.{record['patch']}-{suffix}"
        digest = record[suffix]
    else:
        name = args.name
        if not name:
            number = newest_patch(series, suffix, listing_for(series))
            name = f"blender-{series}.{number}-{suffix}"
        if not re.fullmatch(
            rf"blender-{re.escape(series)}\.[0-9]+-{re.escape(suffix)}", name
        ):
            ap.error("invalid archive name for this series and platform")
    if args.name_only:
        if digest:
            output(file=name, sha256=digest)
        print(name)
        return 0
    dest = Path(args.dest).expanduser()
    dest.mkdir(parents=True, exist_ok=True)
    archive = dest / name
    if archive.is_file():
        if digest:
            verify(archive, digest)
    else:
        with tempfile.TemporaryDirectory(dir=dest) as staging:
            tmp = Path(staging) / name
            with (
                urlopen(f"{BASE}/Blender{series}/{name}", timeout=600) as r,
                tmp.open("wb") as f,
            ):
                shutil.copyfileobj(r, f, 1 << 20)
            if digest:
                verify(tmp, digest)
            tmp.replace(archive)
    if digest:
        dest = Path(tempfile.mkdtemp(dir=dest))
    folder = dest / name.removesuffix(".tar.xz").removesuffix(".zip")
    if not folder.is_dir():
        if name.endswith(".tar.xz"):
            with tarfile.open(archive) as t:
                t.extractall(dest, filter="data")
        else:
            with zipfile.ZipFile(archive) as z:
                z.extractall(dest)
    exe = folder / ("blender.exe" if sys.platform == "win32" else "blender")
    if not exe.is_file():
        raise SystemExit(f"{exe} not found after unpacking")
    exe = exe.as_posix()
    print(exe)
    output(exe=exe, file=name)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
