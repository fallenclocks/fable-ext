"""Tier 2 — Area 12: GitHub Actions CI/CD Security, OS Scoping, Secrets & Anti-Pattern Guards."""

from __future__ import annotations

import re
from pathlib import Path

import pytest

from _helpers import load_workflow

_CF_TOKEN_SECRET_RE = re.compile(
    r"\bsecrets(?:\.CLOUDFLARE_API_TOKEN|\[['\"]CLOUDFLARE_API_TOKEN['\"]\])"
)
_DEPLOY_BRANCH_GUARD_RE = re.compile(
    r"refs/heads/main"
    r"|github\.ref_name\s*==\s*['\"]main['\"]"
    r"|['\"]main['\"]\s*==\s*github\.ref_name"
    r"|github\.event_name\s*==\s*['\"]push['\"]"
    r"|['\"]push['\"]\s*==\s*github\.event_name"
    r"|workflow_dispatch"
    r"|!=\s*['\"]pull_request['\"]"
    r"|['\"]pull_request['\"]\s*!="
)
_PR_POSITIVE_RE = re.compile(
    r"(?:==\s*['\"]pull_request(?:_target)?['\"]|['\"]pull_request(?:_target)?['\"]\s*==)"
)
_PR_NEGATED_RE = re.compile(
    r"(?:!=\s*['\"]pull_request(?:_target)?['\"]|['\"]pull_request(?:_target)?['\"]\s*!=)"
    r"|!\s*(?:contains|startsWith|endsWith)\s*\([^)]*['\"]pull_request"
)


def _token_env_vars(env: dict[str, str]) -> set[str]:
    """Return all env variable names whose expression references ``secrets.CLOUDFLARE_API_TOKEN``."""
    return {k for k, v in env.items() if _CF_TOKEN_SECRET_RE.search(v)}


def _run_guards_token_var(run_script: str, var_names: set[str]) -> bool:
    """Return True iff ``run_script`` conditionally checks at least one variable in ``var_names``."""
    for var in var_names:
        esc = re.escape(var)
        if re.search(rf"-[zn]\s+[\"']?\$?\{{?{esc}\b", run_script):
            return True
        if re.search(rf"\$?\{{?{esc}\}}?[\"']?\s*(?:!=|==|-ne|-eq)\s*[\"'][\"']", run_script):
            return True
        if re.search(rf"\$\{{{esc}:\+[^}}]+\}}", run_script):
            return True
        if re.search(rf"\$env:{esc}\b", run_script) and re.search(
            r"\bif\s*\(|IsNullOrEmpty", run_script, flags=re.IGNORECASE
        ):
            return True
        if re.search(rf"\bif\s+\[[^\]]*\$?\{{?{esc}\b", run_script):
            return True
    return False


def _split_top_level_or(expr: str) -> list[str]:
    """Split a GHA expression on top-level ``||``, respecting quotes and parentheses."""
    s = expr.strip()
    if s.startswith("${{") and s.endswith("}}") and "}}" not in s[3:-2]:
        s = s[3:-2].strip()
    parts: list[str] = []
    buf: list[str] = []
    depth = 0
    in_single = False
    in_double = False
    i = 0
    n = len(s)
    while i < n:
        ch = s[i]
        if in_single:
            buf.append(ch)
            if ch == "'":
                if i + 1 < n and s[i + 1] == "'":
                    buf.append(s[i + 1])
                    i += 2
                    continue
                in_single = False
            i += 1
            continue
        if in_double:
            buf.append(ch)
            if ch == "\\" and i + 1 < n:
                buf.append(s[i + 1])
                i += 2
                continue
            if ch == '"':
                in_double = False
            i += 1
            continue
        if ch == "'":
            in_single = True
            buf.append(ch)
        elif ch == '"':
            in_double = True
            buf.append(ch)
        elif ch == "(":
            depth += 1
            buf.append(ch)
        elif ch == ")":
            if depth > 0:
                depth -= 1
            buf.append(ch)
        elif depth == 0 and s.startswith("||", i):
            parts.append("".join(buf).strip())
            buf = []
            i += 2
            continue
        else:
            buf.append(ch)
        i += 1
    parts.append("".join(buf).strip())
    return parts


def _branch_guards_token_env_var(branch: str, var_names: set[str]) -> bool:
    """Return True iff a single ``||``-free conjunction branch guards an ``env.<VAR>`` as non-empty."""
    for var in var_names:
        esc = re.escape(var)
        ref = rf"(?:\benv\.{esc}\b|\benv\[['\"]{esc}['\"]\])"
        if not re.search(ref, branch):
            continue
        # Reject inverted emptiness or negation guards (e.g., `env.CF_TOKEN == ''`, `!env.CF_TOKEN`)
        if re.search(rf"{ref}\s*==\s*(?:['\"]['\"]|null\b|false\b)", branch):
            continue
        if re.search(rf"(?:['\"]['\"]|null\b|false\b)\s*==\s*{ref}", branch):
            continue
        if re.search(rf"!\s*\(?\s*{ref}", branch):
            continue
        # Explicit non-empty comparison (`env.V != ''`, `'' != env.V`, `env.V != null`)
        if re.search(rf"{ref}\s*!=\s*(?:['\"]['\"]|null\b|false\b)", branch):
            return True
        if re.search(rf"(?:['\"]['\"]|null\b|false\b)\s*!=\s*{ref}", branch):
            return True
        # Bare truthiness (`env.V`, `cond && env.V`, `(env.V)`)
        for match in re.finditer(ref, branch):
            before = branch[: match.start()].rstrip()
            after = branch[match.end() :].lstrip()
            ok_before = before == "" or before.endswith(("&&", "(", "${{"))
            ok_after = after == "" or after.startswith(("&&", ")", "}}"))
            if ok_before and ok_after:
                return True
    return False


def _if_guards_token_env_var(if_expr: str, var_names: set[str]) -> bool:
    """Return True iff every top-level ``||`` branch of ``if_expr`` guards an ``env.<VAR>`` as non-empty."""
    if not var_names:
        return False
    branches = _split_top_level_or(if_expr)
    return bool(branches) and all(_branch_guards_token_env_var(b, var_names) for b in branches)


@pytest.mark.tier2
def test_t2_12_01_docs_deploy_secret_guarded_and_never_runs_on_pr(
    repo_root: Path,
) -> None:
    docs_wf = load_workflow(repo_root / ".github" / "workflows" / "docs.yml")
    jobs = docs_wf.jobs()
    deploy_steps = docs_wf.find_steps(
        lambda _j, s: bool(
            (s.run and ("pages deploy" in s.run or ("wrangler" in s.run and "deploy" in s.run)))
            or (s.uses and ("wrangler-action" in s.uses or "pages-action" in s.uses))
        )
    )
    assert deploy_steps, "Missing Cloudflare deploy step in docs.yml"

    assert _CF_TOKEN_SECRET_RE.search(docs_wf.raw_text), (
        "docs.yml must reference secrets.CLOUDFLARE_API_TOKEN"
    )

    for job, step in deploy_steps:
        combined_if = f"{job.if_expr or ''} {step.if_expr or ''}"
        assert not _PR_POSITIVE_RE.search(combined_if), (
            f"Deploy job/step must never positively match pull_request: if={combined_if!r}"
        )
        if "pull_request" in combined_if:
            assert _PR_NEGATED_RE.search(combined_if), (
                f"Deploy job/step referencing pull_request must explicitly negate it: if={combined_if!r}"
            )
        assert _DEPLOY_BRANCH_GUARD_RE.search(combined_if), (
            f"Deploy job/step must be explicitly gated to push/main/workflow_dispatch, got {combined_if!r}"
        )

        merged_env = {**docs_wf.env, **job.env, **step.env}
        direct_token_vars = _token_env_vars(merged_env)
        # GitHub Actions excludes `step.env` from `step.if` evaluation scope.
        if_scoped_token_vars = _token_env_vars({**docs_wf.env, **job.env})

        # Path A: direct shell guard on the env-mapped token variable inside the deploy step itself
        guarded = bool(step.run and _run_guards_token_var(step.run, direct_token_vars))

        # Path B: preceding step in the same job checks the token and its output gates this deploy step
        if not guarded and step.if_expr:
            referenced_ids = set(
                re.findall(r"\bsteps\.([A-Za-z0-9_-]+)\.outputs\.[A-Za-z0-9_-]+", step.if_expr)
            )
            step_idx = job.steps.index(step)
            for prev in job.steps[:step_idx]:
                if prev.step_id in referenced_ids and prev.run:
                    prev_vars = _token_env_vars({**docs_wf.env, **job.env, **prev.env})
                    if (
                        prev_vars
                        and _run_guards_token_var(prev.run, prev_vars)
                        and "GITHUB_OUTPUT" in prev.run
                    ):
                        guarded = True
                        break

        # Path C: upstream `needs` job checks the token and its output gates this deploy job/step
        if not guarded:
            referenced_jobs = set(
                re.findall(r"\bneeds\.([A-Za-z0-9_-]+)\.outputs\.[A-Za-z0-9_-]+", combined_if)
            )
            for up_id in referenced_jobs:
                if up_id in job.needs and up_id in jobs:
                    up_job = jobs[up_id]
                    for up_step in up_job.steps:
                        if not up_step.run:
                            continue
                        up_vars = _token_env_vars({**docs_wf.env, **up_job.env, **up_step.env})
                        if (
                            up_vars
                            and _run_guards_token_var(up_step.run, up_vars)
                            and "GITHUB_OUTPUT" in up_step.run
                        ):
                            guarded = True
                            break
                if guarded:
                    break

        # Path D: step `if:` checks workflow/job-scoped `env.<VAR>` for non-emptiness
        if (
            not guarded
            and step.if_expr
            and _if_guards_token_env_var(step.if_expr, if_scoped_token_vars)
        ):
            guarded = True

        assert guarded, (
            f"Deploy step {step.name!r} in job {job.id!r} must guard CLOUDFLARE_API_TOKEN "
            "conditionally via env-mapped shell check or a referencing output gate "
            "so builds without configured secrets exit 0 cleanly"
        )


@pytest.mark.tier2
def test_t2_12_02_workflows_avoid_invalid_secrets_in_if_expressions(
    repo_root: Path,
) -> None:
    workflows_dir = repo_root / ".github" / "workflows"
    for fname in ("ci.yml", "docs.yml"):
        wf = load_workflow(workflows_dir / fname)
        violations = wf.secrets_in_if_expressions()
        assert not violations, (
            f"{fname} illegally references `secrets.*` directly in `if:` expressions "
            f"(GitHub Actions rejects this syntax): {violations}"
        )


@pytest.mark.tier2
def test_t2_12_03_ci_windows_only_tools_never_run_on_linux(repo_root: Path) -> None:
    ci = load_workflow(repo_root / ".github" / "workflows" / "ci.yml")
    win_only_markers = ("dumpbin", "msvc-dev-cmd", "dummy-dx12-host")

    for job in ci.jobs().values():
        for step in job.steps:
            blob = f"{step.uses or ''}\n{step.run or ''}".lower()
            if any(marker in blob for marker in win_only_markers):
                scope = step.effective_os_scope(job)
                assert scope == "windows", (
                    f"Windows-only step {step.name!r} in job {job.id!r} has scope={scope!r} "
                    f"(must be strictly 'windows')"
                )


@pytest.mark.tier2
def test_t2_12_04_workflows_have_no_mdbook_or_forbidden_tools_and_no_tabs(
    repo_root: Path,
) -> None:
    workflows_dir = repo_root / ".github" / "workflows"
    for fname in ("ci.yml", "docs.yml"):
        path = workflows_dir / fname
        raw = path.read_text(encoding="utf-8")
        for line_no, line in enumerate(raw.splitlines(), start=1):
            leading = line[: len(line) - len(line.lstrip(" \t"))]
            assert "\t" not in leading, f"Raw tab indentation found in {fname}:{line_no}"

        wf = load_workflow(path)
        all_cmds = "\n".join(
            f"{s.uses or ''}\n{s.run or ''}" for j in wf.jobs().values() for s in j.steps
        ).lower()
        for forbidden in ("mdbook", "retour", "bindgen-cli"):
            assert forbidden not in all_cmds, (
                f"Forbidden legacy tool {forbidden!r} found in {fname}"
            )


@pytest.mark.tier2
def test_t2_12_05_ci_does_not_silence_critical_failures_with_continue_on_error(
    repo_root: Path,
) -> None:
    critical_cmds = (
        "cargo test",
        "cargo clippy",
        "cargo doc",
        "pytest",
        "ruff",
        "mypy",
        "dumpbin",
        "dummy-dx12-host",
        "npm run build",
        "astro build",
    )
    npm_build_re = re.compile(r"\bnpm\b[^\n]*\brun\s+build\b")
    workflows_dir = repo_root / ".github" / "workflows"
    for fname in ("ci.yml", "docs.yml"):
        wf = load_workflow(workflows_dir / fname)
        for job in wf.jobs().values():
            for step in job.steps:
                run_low = (step.run or "").lower()
                if any(cmd in run_low for cmd in critical_cmds) or npm_build_re.search(run_low):
                    assert not step.continue_on_error, (
                        f"Critical check step {step.name!r} in {fname} must NOT set continue-on-error: true"
                    )
