#!/usr/bin/env python3
"""Generate a deterministic CycloneDX 1.5 JSON SBOM from Cargo workspace metadata.

Reads ``cargo metadata --locked --format-version 1`` (or an existing JSON file via
``--metadata-json``) and writes a sorted, path-free CycloneDX 1.5 BOM listing every
workspace crate and resolved dependency. Zero external Python dependencies.
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path
from typing import Any


def _purl_for(pkg: dict[str, Any]) -> str:
    name = pkg["name"]
    version = pkg["version"]
    source = pkg.get("source")
    if isinstance(source, str) and source.startswith("git+"):
        # Strip query params/fragment cleanly into a VCS qualifier without local paths.
        repo_part = source.removeprefix("git+")
        vcs_url = repo_part.split("#", 1)[0]
        rev = repo_part.split("#", 1)[1] if "#" in repo_part else ""
        if rev:
            return f"pkg:cargo/{name}@{version}?vcs_url={vcs_url}%23{rev}"
        return f"pkg:cargo/{name}@{version}?vcs_url={vcs_url}"
    return f"pkg:cargo/{name}@{version}"


def _bom_ref(pkg_id: str, pkg_map: dict[str, dict[str, Any]]) -> str:
    pkg = pkg_map[pkg_id]
    return _purl_for(pkg)


def build_cyclonedx_sbom(metadata: dict[str, Any], *, release_tag: str) -> dict[str, Any]:
    """Build a deterministic CycloneDX 1.5 BOM dict from ``cargo metadata`` JSON."""
    packages: list[dict[str, Any]] = metadata.get("packages", [])
    workspace_members = set(metadata.get("workspace_members", []))
    pkg_map = {pkg["id"]: pkg for pkg in packages}

    components: list[dict[str, Any]] = []
    for pkg in sorted(packages, key=lambda p: (p["name"], p["version"], p["id"])):
        purl = _purl_for(pkg)
        is_workspace = pkg["id"] in workspace_members
        comp: dict[str, Any] = {
            "bom-ref": purl,
            "name": pkg["name"],
            "purl": purl,
            "scope": "required",
            "type": "library",
            "version": pkg["version"],
        }
        if is_workspace:
            comp["group"] = "fable-ext"
        lic = pkg.get("license")
        if isinstance(lic, str) and lic.strip():
            comp["licenses"] = [{"expression": lic.strip()}]
        ext_refs: list[dict[str, str]] = []
        repo = pkg.get("repository")
        if isinstance(repo, str) and repo.strip():
            ext_refs.append({"type": "vcs", "url": repo.strip()})
        homepage = pkg.get("homepage")
        if isinstance(homepage, str) and homepage.strip() and homepage.strip() != (repo or "").strip():
            ext_refs.append({"type": "website", "url": homepage.strip()})
        if ext_refs:
            comp["externalReferences"] = ext_refs
        components.append(comp)

    dependencies: list[dict[str, Any]] = []
    resolve_nodes = (metadata.get("resolve") or {}).get("nodes", [])
    dep_rows: list[tuple[str, list[str]]] = []
    for node in resolve_nodes:
        node_id = node.get("id")
        if node_id not in pkg_map:
            continue
        ref = _bom_ref(node_id, pkg_map)
        deps = sorted(
            {_bom_ref(dep_id, pkg_map) for dep_id in node.get("dependencies", []) if dep_id in pkg_map}
        )
        dep_rows.append((ref, deps))
    dep_rows.sort(key=lambda row: row[0])
    for ref, deps in dep_rows:
        dependencies.append({"dependsOn": deps, "ref": ref})

    app_version = release_tag.lstrip("v") if release_tag else "0.0.0"
    return {
        "$schema": "http://cyclonedx.org/schema/bom-1.5.schema.json",
        "bomFormat": "CycloneDX",
        "components": components,
        "dependencies": dependencies,
        "metadata": {
            "component": {
                "bom-ref": f"pkg:github/fallenclocks/fable-ext@{release_tag or app_version}",
                "licenses": [{"expression": "MPL-2.0 AND MIT"}],
                "name": "fable-ext",
                "purl": f"pkg:github/fallenclocks/fable-ext@{release_tag or app_version}",
                "type": "application",
                "version": release_tag or app_version,
            },
            "tools": [
                {
                    "name": "fable-ext-generate-sbom",
                    "vendor": "FableExt contributors",
                    "version": "1.0",
                }
            ],
        },
        "specVersion": "1.5",
        "version": 1,
    }


def load_cargo_metadata(manifest_path: Path | None = None) -> dict[str, Any]:
    cmd = ["cargo", "metadata", "--locked", "--format-version", "1"]
    if manifest_path is not None:
        cmd.extend(["--manifest-path", str(manifest_path)])
    proc = subprocess.run(cmd, check=True, capture_output=True, text=True)
    return json.loads(proc.stdout)


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--out", required=True, type=Path, help="Output CycloneDX JSON path")
    ap.add_argument("--tag", default="v0.0.0-snapshot", help="Release tag label")
    ap.add_argument(
        "--manifest-path",
        type=Path,
        default=None,
        help="Optional Cargo.toml path for cargo metadata",
    )
    ap.add_argument(
        "--metadata-json",
        type=Path,
        default=None,
        help="Read pre-generated cargo metadata JSON instead of invoking cargo",
    )
    args = ap.parse_args(argv)

    if args.metadata_json is not None:
        metadata = json.loads(args.metadata_json.read_text("utf-8"))
    else:
        metadata = load_cargo_metadata(args.manifest_path)

    sbom = build_cyclonedx_sbom(metadata, release_tag=args.tag)
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(sbom, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(
        f"generate_sbom: wrote {args.out} "
        f"({len(sbom['components'])} components, {len(sbom['dependencies'])} dependency nodes)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
