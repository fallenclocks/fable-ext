"""Tier 3 — Pairwise Interactions (Group 3): Workspace DAG × Windows Runtime × Astro Docs × CI × Catalog."""

from __future__ import annotations

import json
import re
from pathlib import Path
from typing import Any

import pytest

from _helpers import (
    LOCKED_FX_ERROR_CODES,
    VERSION_DLL_EXPORTS,
    WINHTTP_CORE_EXPORTS,
    aggregate_docs_dist_text,
    assert_has_diagnostic,
    assert_no_rust_panic,
    ci_rust_suite_already_verified,
    discover_repo_fixtures,
    find_def_files,
    find_tool,
    load_toml,
    load_workflow,
    make_corrupt_modelbin,
    make_encrypted_slt,
    make_forzatech_lzx_zip,
    make_manifest,
    make_sqlite_slt,
    make_standard_zip,
    parse_def_exports,
    run_cargo,
    run_cargo_tree,
    run_cmd,
    run_fablex,
    run_fablex_check_json,
    write_mod,
)


def _tree_names(stdout: str) -> set[str]:
    return {m.group(1) for line in stdout.splitlines() if (m := re.search(r"([A-Za-z0-9_-]+)\s+v\d+\.", line))}


@pytest.mark.tier3
def test_t3_workspace_dag_isolates_core_from_win32_and_fablex_formats(
    repo_root: Path,
) -> None:
    core_crates = (
        "fablex-abi",
        "fablex-formats",
        "fablex-sdk",
        "fablex-spatial",
        "fablex-bridge-api",
        "fablex-addrlib",
        "fablex-scene",
        "fablex-character",
        "fablex-lua-debug",
        "fablex-script",
        "fablex-cli",
    )
    win32_forbidden = {"windows", "windows-sys", "windows-core", "winapi", "d3d12", "dxgi", "minhook", "imgui"}
    for crate in core_crates:
        res = run_cargo_tree(repo_root, crate, target="x86_64-unknown-linux-gnu")
        assert res.returncode == 0, res.stderr
        pkgs = _tree_names(res.stdout)
        assert not (pkgs & win32_forbidden), f"{crate} leaked Win32/DX12 deps: {pkgs & win32_forbidden}"

    for crate in ("fablex-abi", "fablex-sdk", "fablex-spatial", "fablex-bridge-api", "fablex-scene", "fablex-script"):
        res = run_cargo_tree(repo_root, crate, edges="normal,build")
        assert res.returncode == 0, res.stderr
        assert "fablex-formats" not in _tree_names(res.stdout)


@pytest.mark.tier3
def test_t3_public_sdk_missing_docs_and_workspace_rustdoc_clean(repo_root: Path) -> None:
    deny_re = re.compile(r"#!\[\s*deny\s*\([^)]*missing_docs[^)]*\)\s*\]")
    for crate in ("fablex-abi", "fablex-sdk", "fablex-bridge-api"):
        lib_text = (repo_root / "crates" / crate / "src" / "lib.rs").read_text(encoding="utf-8")
        toml_data = load_toml(repo_root / "crates" / crate / "Cargo.toml")
        has_toml = toml_data.get("lints", {}).get("rust", {}).get("missing_docs") == "deny"
        assert deny_re.search(lib_text) or has_toml

    if not ci_rust_suite_already_verified():
        doc_res = run_cargo(
            repo_root,
            ["doc", "--workspace", "--no-deps"],
            env_extra={"RUSTDOCFLAGS": "-D warnings"},
            timeout=300.0,
        )
        assert doc_res.returncode == 0, doc_res.stderr[-2000:]


@pytest.mark.tier3
def test_t3_fx_error_catalog_parity_across_cli_and_built_astro_docs(
    repo_root: Path, built_docs_dist: Path
) -> None:
    src_corpus = "\n".join(
        p.read_text(encoding="utf-8", errors="replace")
        for p in sorted((repo_root / "docs" / "src" / "content" / "docs").rglob("*"))
        if p.is_file() and p.suffix in {".md", ".mdx"}
    )
    pages = aggregate_docs_dist_text(built_docs_dist)
    dist_corpus = "\n".join(f"{t}\n{b}" for t, b in pages.values())

    missing_src = [c for c in LOCKED_FX_ERROR_CODES if c not in src_corpus]
    missing_dist = [c for c in LOCKED_FX_ERROR_CODES if c not in dist_corpus]
    assert not missing_src, f"Docs source missing FX-E* codes: {missing_src}"
    assert not missing_dist, f"Built docs/dist HTML missing FX-E* codes: {missing_dist}"


@pytest.mark.tier3
def test_t3_docs_static_sync_publishes_identical_schemas_in_dist(
    repo_root: Path, built_docs_dist: Path
) -> None:
    dist_schemas = built_docs_dist / "schemas"
    assert dist_schemas.is_dir(), f"Expected synced schemas dir at {dist_schemas}"
    for name in ("manifest.schema.json", "patch.schema.json", "load_order.schema.json"):
        src = repo_root / "schemas" / name
        dst = dist_schemas / name
        assert dst.is_file(), f"Missing synced schema {dst}"
        assert json.loads(dst.read_text(encoding="utf-8")) == json.loads(
            src.read_text(encoding="utf-8")
        )


@pytest.mark.tier3
def test_t3_proxy_def_export_tables_match_ci_dumpbin_verification(repo_root: Path) -> None:
    def_files = find_def_files(repo_root / "crates" / "fablex-proxy")
    assert "version" in def_files and "winhttp" in def_files

    ver = parse_def_exports(def_files["version"])
    wh = parse_def_exports(def_files["winhttp"])
    assert set(ver.exports) == VERSION_DLL_EXPORTS
    assert len(set(wh.exports)) >= 53 and WINHTTP_CORE_EXPORTS.issubset(wh.exports)

    ci = load_workflow(repo_root / ".github" / "workflows" / "ci.yml")
    win_runs = "\n".join(
        s.run or ""
        for j in ci.jobs().values()
        for s in j.steps
        if s.effective_os_scope(j) == "windows"
    )
    assert "dumpbin" in win_runs.lower()
    assert "proxy-winhttp" in win_runs


@pytest.mark.tier3
def test_t3_dummy_dx12_host_four_modes_wired_in_windows_ci(repo_root: Path) -> None:
    ci = load_workflow(repo_root / ".github" / "workflows" / "ci.yml")
    win_runs = "\n".join(
        s.run or ""
        for j in ci.jobs().values()
        for s in j.steps
        if s.effective_os_scope(j) == "windows"
    )
    for target in ("fablex-proxy", "fablex-stage", "dummy-dx12-host"):
        assert target in win_runs, f"Windows CI missing build/run step for {target!r}"
    for mode in ("hdr-resize", "hot-reload", "safe-mode", "seh-crash"):
        assert mode in win_runs, f"Windows CI missing dummy-dx12-host mode {mode!r}"


@pytest.mark.tier3
def test_t3_astro_cloudflare_pages_config_matches_docs_ci_workflow(repo_root: Path) -> None:
    docs_dir = repo_root / "docs"
    node_ver = (docs_dir / ".node-version").read_text(encoding="utf-8").strip()
    assert node_ver.startswith("22")

    wrangler = load_toml(docs_dir / "wrangler.toml")
    assets_tbl = wrangler.get("assets")
    assets_dir = (
        str(assets_tbl.get("directory", "")).lstrip("./")
        if isinstance(assets_tbl, dict)
        else ""
    )
    assert assets_dir == "dist" or str(wrangler.get("pages_build_output_dir", "")).lstrip("./") == "dist"

    pkg = json.loads((docs_dir / "package.json").read_text(encoding="utf-8"))
    all_deps = {**pkg.get("dependencies", {}), **pkg.get("devDependencies", {})}
    assert "@astrojs/cloudflare" not in all_deps

    docs_wf = load_workflow(repo_root / ".github" / "workflows" / "docs.yml")
    assert docs_wf.secrets_in_if_expressions() == []
    wf_runs = "\n".join(s.run or "" for j in docs_wf.jobs().values() for s in j.steps)
    assert "npm ci" in wf_runs or "npm --prefix docs ci" in wf_runs
    assert "npm run build" in wf_runs or "npm --prefix docs run build" in wf_runs
    assert "CLOUDFLARE_API_TOKEN" in docs_wf.raw_text


@pytest.mark.tier3
def test_t3_mo2_python_suite_quality_matches_ci_python_job(repo_root: Path) -> None:
    mo2_dir = repo_root / "mo2-plugin"
    for tool_name, args in (
        ("pytest", [mo2_dir / "tests"]),
        ("ruff", ["check", mo2_dir]),
        ("mypy", [mo2_dir]),
    ):
        tool = find_tool(tool_name)
        assert tool is not None, f"Missing {tool_name}"
        res = run_cmd([tool, *args], cwd=repo_root, timeout=120.0)
        assert res.returncode == 0, f"{tool_name} failed on mo2-plugin:\n{res.stdout}\n{res.stderr}"

    ci = load_workflow(repo_root / ".github" / "workflows" / "ci.yml")
    ci_runs = "\n".join(s.run or "" for j in ci.jobs().values() for s in j.steps)
    assert "mo2-plugin" in ci_runs
    assert "pytest" in ci_runs and "ruff" in ci_runs and "mypy" in ci_runs


@pytest.mark.tier3
def test_t3_fablex_formats_inspect_and_check_mixed_assets_pipeline(
    repo_root: Path,
    fablex_bin: Path,
    tmp_mods_dir: Path,
    tmp_path: Path,
    manifest_schema: dict[str, Any],
) -> None:
    # Respects BR-09: construct standardized SQLite/TFIT .slt, Deflate/LZX-21/LZX-22 .zip,
    # corrupt .modelbin, and inspect any repo-discovered canonical .modelbin/.bxml fixtures.
    slt_ok = make_sqlite_slt(tmp_path / "valid.slt")
    slt_enc = make_encrypted_slt(tmp_path / "encrypted.slt")
    zip_ok = make_standard_zip(tmp_path / "std.zip", {"Media/Data/a.txt": b"data"})
    zip_21 = make_forzatech_lzx_zip(tmp_path / "lzx21.zip", "Media/Data/m.bin", method=21)
    zip_22 = make_forzatech_lzx_zip(tmp_path / "lzx22.zip", "Media/Data/e.bin", method=22)

    for good_file in (slt_ok, zip_ok, zip_21):
        res = run_fablex(fablex_bin, ["inspect", good_file, "--json"], cwd=tmp_path)
        assert_no_rust_panic(res)
        assert res.returncode == 0, f"inspect failed on {good_file.name}: {res.stderr}"
        res.parse_json()

    for enc_file in (slt_enc, zip_22):
        res = run_fablex(fablex_bin, ["inspect", enc_file], cwd=tmp_path)
        assert_no_rust_panic(res)

    # Also inspect any canonical .modelbin fixtures discovered in the repo (zero speculative byte guessing)
    for model_fixture in discover_repo_fixtures(repo_root).get(".modelbin", []):
        res = run_fablex(fablex_bin, ["inspect", model_fixture, "--json"], cwd=tmp_path)
        assert_no_rust_panic(res)
        assert res.returncode == 0, res.stderr
        res.parse_json()

    # Corrupt .modelbin inside a mod triggers FX-E203 cleanly without panic
    write_mod(
        tmp_mods_dir,
        "mixed_assets_mod",
        manifest=make_manifest("mixed_assets_mod", schema=manifest_schema),
        assets={
            "Media/Data/valid.slt": slt_ok.read_bytes(),
            "Media/Data/std.zip": zip_ok.read_bytes(),
            "Media/Models/corrupt.modelbin": make_corrupt_modelbin(),
        },
    )
    chk_res, report = run_fablex_check_json(fablex_bin, tmp_mods_dir)
    assert_no_rust_panic(chk_res)
    assert chk_res.returncode != 0
    assert_has_diagnostic(report, "FX-E203", severity="error", mods_include=["mixed_assets_mod"])
