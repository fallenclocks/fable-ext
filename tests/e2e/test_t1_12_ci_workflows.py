"""Tier 1 — Area 12: GitHub Actions CI/CD Workflows (``.github/workflows/{ci.yml,docs.yml}``)."""

from __future__ import annotations

import re
from pathlib import Path

import pytest

from _helpers import JobSpec, StepSpec, load_workflow


def _combined_env_has(wf_env: dict[str, str], job: JobSpec, step: StepSpec, key: str, needle: str) -> bool:
    for mapping in (wf_env, job.env, step.env):
        if needle in mapping.get(key, ""):
            return True
    return False


@pytest.mark.tier1
def test_t1_12_01_workflow_files_exist_and_parse_cleanly(repo_root: Path) -> None:
    workflows_dir = repo_root / ".github" / "workflows"
    for fname in ("ci.yml", "docs.yml"):
        wf_path = workflows_dir / fname
        assert wf_path.is_file(), f"Missing workflow file: {wf_path}"
        wf = load_workflow(wf_path)
        assert wf.name.strip(), f"{fname} must declare a non-empty workflow name"
        triggers = wf.triggers()
        assert {"push", "pull_request"}.issubset(triggers), (
            f"{fname} must trigger on push and pull_request, got {triggers!r}"
        )
        jobs = wf.jobs()
        assert jobs, f"{fname} must define at least one job"
        for job_id, job in jobs.items():
            assert job.runs_on is not None, f"{fname} job {job_id!r} missing runs-on"
            assert job.steps, f"{fname} job {job_id!r} has no steps"
            for idx, step in enumerate(job.steps):
                assert step.uses or step.run, (
                    f"{fname} job {job_id!r} step #{idx} has neither 'uses' nor 'run'"
                )


@pytest.mark.tier1
def test_t1_12_02_ci_covers_dual_os_and_rust_quality_gates(repo_root: Path) -> None:
    ci = load_workflow(repo_root / ".github" / "workflows" / "ci.yml")
    all_runners = {r for job in ci.jobs().values() for r in job.resolved_runners}
    assert any("ubuntu" in r.lower() for r in all_runners), (
        f"ci.yml must include ubuntu-latest runner, got {all_runners!r}"
    )
    assert any("windows" in r.lower() for r in all_runners), (
        f"ci.yml must include windows-latest runner, got {all_runners!r}"
    )

    assert ci.find_steps(lambda _j, s: bool(s.run and "cargo test" in s.run)), (
        "ci.yml must run `cargo test`"
    )
    assert ci.find_steps(
        lambda _j, s: bool(s.run and "cargo clippy" in s.run and "-D warnings" in s.run)
    ), "ci.yml must run `cargo clippy ... -D warnings`"

    doc_steps = ci.find_steps(
        lambda j, s: bool(
            s.run
            and "cargo doc" in s.run
            and (
                "-D warnings" in s.run
                or _combined_env_has(ci.env, j, s, "RUSTDOCFLAGS", "-D warnings")
            )
        )
    )
    assert doc_steps, "ci.yml must run `cargo doc` with RUSTDOCFLAGS='-D warnings'"


@pytest.mark.tier1
def test_t1_12_03_ci_enforces_dag_isolation_and_c11_cpp17_header(repo_root: Path) -> None:
    ci = load_workflow(repo_root / ".github" / "workflows" / "ci.yml")

    dag_steps = ci.find_steps(
        lambda _j, s: bool(
            s.run and ("cargo tree" in s.run or "workspace_layers" in s.run)
        )
    )
    assert dag_steps, "ci.yml must enforce workspace DAG / OS isolation (cargo tree or workspace_layers)"

    all_run = "\n".join(s.run or "" for j in ci.jobs().values() for s in j.steps)
    assert "fablex_sdk.h" in all_run, "ci.yml must verify sdk-types/fablex_sdk.h"
    assert "-std=c11" in all_run or "/std:c11" in all_run, "ci.yml must compile-check C11"
    assert "-std=c++17" in all_run or "/std:c++17" in all_run, "ci.yml must compile-check C++17"


@pytest.mark.tier1
def test_t1_12_04_ci_runs_python_mo2_pytest_ruff_mypy(repo_root: Path) -> None:
    ci = load_workflow(repo_root / ".github" / "workflows" / "ci.yml")
    all_run = "\n".join(s.run or "" for j in ci.jobs().values() for s in j.steps)

    assert "mo2-plugin" in all_run, "ci.yml must target mo2-plugin"
    for tool in ("pytest", "ruff", "mypy"):
        assert tool in all_run, f"ci.yml must run {tool!r} on mo2-plugin"


@pytest.mark.tier1
def test_t1_12_05_ci_windows_verifies_dumpbin_exports_and_warp_4_modes(
    repo_root: Path,
) -> None:
    ci = load_workflow(repo_root / ".github" / "workflows" / "ci.yml")
    win_runs = "\n".join(
        s.run or ""
        for j in ci.jobs().values()
        for s in j.steps
        if s.effective_os_scope(j) == "windows"
    )
    win_lower = win_runs.lower()

    assert "dumpbin" in win_lower and "/exports" in win_lower, (
        "Windows CI must verify DLL exports via dumpbin /exports"
    )
    assert "proxy-winhttp" in win_runs, "Windows CI must build & verify proxy-winhttp variant"
    assert "fablex-proxy" in win_runs or "version.dll" in win_lower

    assert "dummy-dx12-host" in win_runs, "Windows CI must execute dummy-dx12-host"
    for mode in ("hdr-resize", "hot-reload", "safe-mode", "seh-crash"):
        assert mode in win_runs, f"Windows CI missing dummy-dx12-host mode {mode!r}"


@pytest.mark.tier1
def test_t1_12_06_docs_workflow_builds_astro_on_node22_and_deploys_cf_pages(
    repo_root: Path,
) -> None:
    docs_wf = load_workflow(repo_root / ".github" / "workflows" / "docs.yml")
    all_runners = {r for j in docs_wf.jobs().values() for r in j.resolved_runners}
    assert any("ubuntu" in r.lower() for r in all_runners)

    node_steps = docs_wf.find_steps(
        lambda _j, s: bool(
            s.uses
            and "setup-node" in s.uses
            and (
                "22" in str(s.with_map.get("node-version", ""))
                or ".node-version" in str(s.with_map.get("node-version-file", ""))
            )
        )
    )
    assert node_steps, "docs.yml must configure Node 22 via actions/setup-node"

    all_runs = "\n".join(s.run or "" for j in docs_wf.jobs().values() for s in j.steps)
    assert "npm ci" in all_runs or "npm --prefix docs ci" in all_runs, "docs.yml must run npm ci"
    assert "npm run build" in all_runs or "npm --prefix docs run build" in all_runs, (
        "docs.yml must run npm run build"
    )

    deploy_steps = docs_wf.find_steps(
        lambda _j, s: bool(
            (s.run and ("pages deploy" in s.run or ("wrangler" in s.run and "deploy" in s.run)))
            or (s.uses and ("wrangler-action" in s.uses or "pages-action" in s.uses))
        )
    )
    assert deploy_steps, "docs.yml must define a Cloudflare deploy step"
    deploy_blob = "\n".join(
        f"{s.run or ''}\n{s.with_map}" for _j, s in deploy_steps
    )
    assert "dist" in deploy_blob, "Cloudflare deploy step must publish 'dist'"


@pytest.mark.tier1
def test_rust_checks_are_reported_when_no_rust_path_changed(repo_root: Path) -> None:
    """A skipped matrix job reports no expanded names, so a second job must report them."""
    text = (repo_root / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
    jobs = {
        job_id: re.search(rf"^  {job_id}:\n((?:(?:    .*)?\n)+)", text, re.MULTILINE)
        for job_id in ("rust-core", "rust-core-not-needed")
    }
    assert all(jobs.values()), "ci.yml must have both Rust jobs"
    real, stand_in = (m.group(1) for m in jobs.values())

    def part(body: str, pattern: str) -> str:
        found = re.search(pattern, body, re.MULTILINE)
        assert found, f"missing {pattern!r}"
        return found.group(1)

    name = r"^    name: (.+)$"
    systems = r"^        os:\n((?:          - .+\n)+)"
    condition = r"^    if: (.+)$"
    assert part(real, name) == part(stand_in, name)
    assert part(real, systems) == part(stand_in, systems)
    assert part(real, condition) == "needs.changes.outputs.rust == 'true'"
    assert part(stand_in, condition) == "needs.changes.outputs.rust == 'false'"
