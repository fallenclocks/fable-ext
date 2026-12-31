"""Rehearse Sledgehammer's synthetic A/B/C update and the FableExt Lua handoff."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
EXPORT = "address_reuse_and_field_movement_require_fresh_evidence"
GAMEPLAY = "synthetic_health_from_exported_patch_previews"
BASELINE = {"format": 1, "game": "fable", "table_version": 1, "ids": {}, "builds": {}}


def run(*args: str | Path, **env: str) -> bytes:
    return subprocess.run(
        args,
        cwd=ROOT,
        check=True,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        env={**os.environ, "GIT_TERMINAL_PROMPT": "0", **env},
    ).stdout


def checkout(path: Path | None) -> tuple[Path, str]:
    with (ROOT / "Cargo.toml").open("rb") as manifest:
        deps = tomllib.load(manifest)["workspace"]["dependencies"]
    pin = deps["sledgehammer-discover"]["rev"]
    if path is None:
        metadata = json.loads(run("cargo", "metadata", "--locked", "--format-version", "1"))
        matches = [
            Path(p["manifest_path"]).parents[2]
            for p in metadata["packages"]
            if p["name"] == "sledgehammer-discover"
        ]
        if len(matches) != 1:
            raise RuntimeError("Cannot locate the pinned dependency. Use --sledgehammer PATH.")
        path = matches[0]
    path = path.resolve()
    head = run("git", "-C", path, "rev-parse", "HEAD").decode().strip()
    if head != pin:
        raise RuntimeError(f"Expected Sledgehammer {pin}, found {head}. Check the checkout.")
    status = run(
        "git",
        "--no-optional-locks",
        "-C",
        path,
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
    )
    if status not in (b"", b"?? .cargo-ok\0"):
        raise RuntimeError("Sledgehammer checkout has local changes. Use a clean checkout.")
    print(f"Sledgehammer {pin}", flush=True)
    return path, head


def exact_test(name: str, *args: str | Path, ignored: bool = False, **env: str) -> None:
    flags = ["--ignored"] if ignored else []
    output = run(
        "cargo",
        "test",
        "--locked",
        *args,
        "--",
        *flags,
        "--color",
        "never",
        "--format",
        "pretty",
        "--exact",
        name,
        **env,
    )
    if f"test {name} ... ok".encode() not in output.splitlines():
        raise RuntimeError(f"Expected a passing test named {name}. Check the test filter.")


def check_build(build: str, expected: dict, table: dict, scan: dict, digest: str) -> None:
    ids = {"health.get", "health.set", "health.value"}
    field = 40 if build == "C" else 32
    if set(expected) != ids or expected["health.value"] != field:
        raise RuntimeError(f"{build}: unexpected health fixture or field movement")
    if expected["health.get"] == expected["health.set"]:
        raise RuntimeError(f"{build}: getter and setter must be distinct")
    if digest not in table["builds"] or scan["exe_sha256"] != digest or not scan["known_build"]:
        raise RuntimeError(f"{build}: preview or scan does not identify this sample")
    actual = table["builds"][digest]["offsets"]
    resolved = {key: row["rva"] for key, row in scan["resolved"].items()}
    if scan["failed"] or set(table["ids"]) != set(expected):
        raise RuntimeError(f"{build}: unresolved or unexpected IDs")
    for source, rows in (("preview", actual), ("scan", resolved)):
        if {key: int(value, 16) for key, value in rows.items()} != expected:
            raise RuntimeError(f"{build}: {source} offsets differ from truth.json")


def previews(cli: Path, fixtures: Path) -> None:
    previous = fixtures / "empty.json"
    previous.write_text(json.dumps(BASELINE), encoding="utf-8")
    builds = {}
    prior_truth = {}
    historical = []
    for build in "ABC":
        folder = fixtures / build
        exe = folder / "sample.exe"
        table = folder / "table.json"
        raw = run(
            cli,
            "addrlib",
            "preview-review",
            "--table",
            previous,
            "--exe",
            exe,
            "--bundle",
            folder / "bundle.json",
            "--selection",
            folder / "selection.json",
            "--review",
            folder / "review.json",
        )
        candidate = json.loads(raw)
        table.write_bytes(raw)
        run(cli, "addrlib", "validate", table, "--exe", exe)
        scan = json.loads(run(cli, "addrlib", "scan", "--table", table, "--exe", exe, "--json"))
        expected = json.loads((folder / "truth.json").read_bytes())
        with exe.open("rb") as sample:
            digest = hashlib.file_digest(sample, "sha256").hexdigest()
        check_build(build, expected, candidate, scan, digest)
        # A's distinct getter and setter guarantee that this reuse moves the getter.
        if build == "B" and expected["health.get"] != prior_truth["health.set"]:
            raise RuntimeError("B: getter must reuse the former A setter address")
        if build == "C" and expected["health.get"] != prior_truth["health.get"]:
            raise RuntimeError("C: getter must retain the B getter address")
        if build != "C":
            historical.append((build, exe, expected, digest))
        prior_truth = expected
        current = candidate["builds"][digest]
        if digest in builds or candidate["builds"] != {**builds, digest: current}:
            raise RuntimeError(f"{build}: expected one new build and unchanged prior builds")
        builds = candidate["builds"]
        previous = table
        print(
            f"{build}: preview, validation and scan passed. "
            f"Getter {expected['health.get']:#x}, setter {expected['health.set']:#x}, "
            f"field +{expected['health.value']}.",
            flush=True,
        )

    # Shared signatures may change even when all historical offsets survive.
    for build, exe, expected, digest in historical:
        scan = json.loads(run(cli, "addrlib", "scan", "--table", previous, "--exe", exe, "--json"))
        check_build(build, expected, candidate, scan, digest)
    print("A and B resolved correctly against the final C table.", flush=True)


def rehearse(path: Path | None, cli: Path | None) -> None:
    source, revision = checkout(path)
    if cli is None:
        print("Building the debug CLI...", flush=True)
        run(
            "cargo",
            "build",
            "--locked",
            "-p",
            "fablex-cli",
            "--bin",
            "fablex",
            "--target-dir",
            ROOT / "target",
        )
        cli = ROOT / "target/debug" / ("fablex.exe" if os.name == "nt" else "fablex")
    cli = cli.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="fablex-patch-") as tmp:
        # The exporter creates its own root with create_dir, so pass a new child path.
        fixtures = Path(tmp).resolve() / "fixtures"
        print("Exporting synthetic A/B/C fixtures...", flush=True)
        exact_test(
            EXPORT,
            "--manifest-path",
            source / "Cargo.toml",
            "--target-dir",
            # Cargo can reuse a path dependency from a previous checkout of the same workspace.
            ROOT / "target/pinned-sledgehammer" / revision,
            "-p",
            "sledgehammer-discover",
            "--test",
            "patch_review",
            SLEDGEHAMMER_PATCH_FIXTURES=str(fixtures),
        )
        previews(cli, fixtures)
        print("Checking read-only Lua health access...", flush=True)
        exact_test(
            GAMEPLAY,
            "-p",
            "fablex-script",
            "--test",
            "gameplay_suite",
            ignored=True,
            FABLEX_PATCH_FIXTURES=str(fixtures),
        )
    print("Synthetic patch rehearsal passed. No game or live ID table was used.")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--sledgehammer", type=Path, help="Pinned checkout root (default: Cargo metadata)"
    )
    parser.add_argument(
        "--cli", type=Path, help="Existing fablex executable (default: build debug CLI)"
    )
    args = parser.parse_args()
    try:
        rehearse(args.sledgehammer, args.cli)
    except (
        OSError,
        subprocess.CalledProcessError,
        RuntimeError,
        ValueError,
        KeyError,
        TypeError,
    ) as exc:
        print(f"Patch rehearsal failed: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
