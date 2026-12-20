#!/usr/bin/env python3
"""Stage only the standalone SDK sources into a fresh Windows SDK bundle."""

from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import tomllib
from pathlib import Path

from verify_release import check_sdk_build_input

ROOT = Path(__file__).resolve().parents[2]
CRATES = ("fablex-abi", "fablex-sdk", "fablex-bridge-api")


def literal(value: object) -> str:
    """The workspace uses only simple values and inline dependency/lint tables."""
    if isinstance(value, dict):
        return "{ " + ", ".join(f"{k} = {literal(v)}" for k, v in value.items()) + " }"
    return json.dumps(value, ensure_ascii=False)


def workspace_manifest(root: Path) -> str:
    workspace = tomllib.loads((root / "Cargo.toml").read_text("utf-8"))["workspace"]
    members = [f"crates/{name}" for name in CRATES]
    inherited: set[str] = set()
    for member in members:
        manifest = tomllib.loads((root / member / "Cargo.toml").read_text("utf-8"))
        if member not in workspace["members"] or member != "crates/" + manifest["package"]["name"]:
            raise ValueError(f"SDK workspace membership changed: {member}")
        if "target" in manifest or "build-dependencies" in manifest or (root / member / "build.rs").exists():
            raise ValueError(f"Review new SDK build inputs in {member}")
        for section in ("dependencies", "dev-dependencies"):
            for name, spec in manifest.get(section, {}).items():
                if isinstance(spec, dict) and spec.get("workspace"):
                    inherited.add(name)
                elif not (isinstance(spec, dict) and spec.get("path") == "." and name == manifest["package"]["name"]):
                    raise ValueError(f"Review non-workspace SDK dependency {name} in {member}")

    deps = {name: workspace["dependencies"][name] for name in sorted(inherited)}
    for name, spec in deps.items():
        if isinstance(spec, dict) and ("git" in spec or ("path" in spec and spec["path"] not in members)):
            raise ValueError(f"SDK dependency {name} would leave the standalone workspace")

    sections = {
        "workspace": {"resolver": workspace["resolver"], "members": members},
        "workspace.package": workspace["package"],
        "workspace.dependencies": deps,
        **{f"workspace.lints.{tool}": rules for tool, rules in workspace["lints"].items()},
    }
    lines = []
    for section, values in sections.items():
        lines.append(f"[{section}]")
        lines.extend(f"{key} = {literal(value)}" for key, value in values.items())
        lines.append("")
    result = "\n".join(lines)
    tomllib.loads(result)
    return result


def stage(destination: Path, *, platform: str = "windows") -> None:
    if platform not in {"windows", "linux"}:
        raise ValueError(f"Unsupported SDK platform: {platform!r}")
    sources = ["examples", "sdk-types", "schemas"]
    for crate in CRATES:
        sources.extend([f"crates/{crate}/Cargo.toml", f"crates/{crate}/src"])
        for config in ("config", "config.toml"):
            if (ROOT / "crates" / crate / ".cargo" / config).exists():
                raise ValueError(f"Unexpected SDK Cargo configuration in {crate}")
    # Read the tracked paths from the index, and the actual bytes from this
    # checkout so locally regenerated bindings are included without build output.
    tracked = subprocess.check_output(
        ["git", "ls-files", "-z", "--", *sources], cwd=ROOT
    ).decode("utf-8").split("\0")
    # Examples are independent workspaces. Resolve both against the shipped
    # SDK instead of bundling an old checkout-specific example lockfile.
    files = [Path(name) for name in tracked if name and not name.endswith("/Cargo.lock")]
    for rel in files:
        if not (ROOT / rel).is_file() or (ROOT / rel).resolve() != ROOT / rel:
            raise ValueError(f"Missing or linked source: {rel}")
        if rel.name.casefold() in {"build.rs", "config", "config.toml"}:
            check_sdk_build_input(rel.as_posix(), (ROOT / rel).read_bytes())
        if {"build", "target"} & set(rel.parts) or rel.suffix.lower() in {".exe", ".dll", ".pdb", ".zip"}:
            raise ValueError(f"Unexpected build artifact: {rel}")
        if "plugins" in rel.parts and rel.name != ".gitkeep":
            raise ValueError(f"Unexpected example plugin: {rel}")
    for name in ["examples", "sdk-types", "schemas", "crates", "Cargo.toml", "README.md", "SDK-START.md", "SDK-START-LINUX.md", ".cargo", "build.rs"]:
        if (destination / name).exists():
            raise ValueError(f"Use a fresh SDK stage, already present: {destination / name}")

    manifest = workspace_manifest(ROOT)
    destination.mkdir(parents=True, exist_ok=True)
    for rel in files:
        target = destination / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / rel, target)
    (destination / "Cargo.toml").write_text(manifest, encoding="utf-8", newline="\n")
    readme_src = "SDK-START-LINUX.md" if platform == "linux" else "SDK-START.md"
    shutil.copyfile(Path(__file__).with_name(readme_src), destination / "README.md")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("destination", type=Path)
    parser.add_argument("--platform", choices=("windows", "linux"), default="windows")
    args = parser.parse_args()
    stage(args.destination, platform=args.platform)
