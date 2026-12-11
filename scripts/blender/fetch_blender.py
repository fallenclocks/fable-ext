"""Downloads and unpacks the newest release of a Blender series for CI.

    python scripts/blender/fetch_blender.py 4.5 --dest ~/blender

Prints the path of the Blender program and, on GitHub Actions, writes `exe=<path>` and
`file=<archive name>` to $GITHUB_OUTPUT. Only download.blender.org is contacted.
"""

from __future__ import annotations

import argparse
import os
import re
import shutil
import sys
import tarfile
import urllib.request
import zipfile
from pathlib import Path

BASE = "https://download.blender.org/release"


def platform_suffix() -> str:
    if sys.platform.startswith("linux"):
        return "linux-x64.tar.xz"
    if sys.platform == "win32":
        return "windows-x64.zip"
    if sys.platform == "darwin":
        return "macos-arm64.dmg"
    raise SystemExit(f"unsupported platform {sys.platform}")


def newest(series: str, suffix: str) -> str:
    with urllib.request.urlopen(f"{BASE}/Blender{series}/", timeout=60) as r:
        listing = r.read().decode("utf-8", "replace")
    pattern = re.compile(
        rf'href="(blender-{re.escape(series)}\.(\d+)-{re.escape(suffix)})"'
    )
    found = sorted({(int(m.group(2)), m.group(1)) for m in pattern.finditer(listing)})
    if not found:
        raise SystemExit(f"no Blender {series} build for {suffix}")
    return found[-1][1]


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("series", help="major.minor, such as 4.5")
    ap.add_argument("--dest", default=str(Path.home() / "blender"))
    ap.add_argument(
        "--name-only", action="store_true", help="print the archive name and stop"
    )
    args = ap.parse_args()
    suffix = platform_suffix()
    name = newest(args.series, suffix)
    if args.name_only:
        print(name)
        return 0
    dest = Path(args.dest).expanduser()
    dest.mkdir(parents=True, exist_ok=True)
    archive = dest / name
    if not archive.is_file():
        tmp = archive.with_suffix(archive.suffix + ".part")
        with (
            urllib.request.urlopen(
                f"{BASE}/Blender{args.series}/{name}", timeout=600
            ) as r,
            open(tmp, "wb") as f,
        ):
            shutil.copyfileobj(r, f, 1 << 20)
        tmp.rename(archive)
    folder = dest / name.replace(".tar.xz", "").replace(".zip", "")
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
    out = os.environ.get("GITHUB_OUTPUT")
    if out:
        with open(out, "a", encoding="utf-8") as f:
            f.write(f"exe={exe}\nfile={name}\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
