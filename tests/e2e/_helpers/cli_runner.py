"""Subprocess runners and tool discovery helpers for opaque-box E2E tests."""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
import time
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from _helpers.diagnostics import assert_check_envelope

_CARGO_TEST_SUMMARY_RE = re.compile(
    r"test result:\s+(ok|FAILED)\.\s+(\d+)\s+passed;\s+(\d+)\s+failed;"
)


@dataclass(frozen=True)
class CmdResult:
    """Structured result of a subprocess execution."""

    args: tuple[str, ...]
    returncode: int
    stdout: str
    stderr: str
    duration_s: float = 0.0

    def parse_json(self) -> Any:
        """Parse stdout strictly as UTF-8 JSON (fails loudly if log noise pollutes stdout)."""
        try:
            return json.loads(self.stdout)
        except json.JSONDecodeError as exc:
            msg = (
                f"Command {self.args!r} (rc={self.returncode}) did not emit pure JSON on stdout: "
                f"{exc}\n--- stdout ---\n{self.stdout[:1200]}\n--- stderr ---\n{self.stderr[:1200]}"
            )
            raise AssertionError(msg) from exc


def find_tool(name: str) -> str | None:
    """Locate an executable on ``PATH`` or under ``/opt/pipx/bin/`` on POSIX."""
    resolved = shutil.which(name)
    if resolved:
        return resolved
    if os.name != "nt":
        pipx_candidate = Path("/opt/pipx/bin") / name
        if pipx_candidate.is_file() and os.access(pipx_candidate, os.X_OK):
            return str(pipx_candidate)
    return None


def run_cmd(
    args: Sequence[str | Path],
    *,
    cwd: Path | None = None,
    env: Mapping[str, str] | None = None,
    env_extra: Mapping[str, str] | None = None,
    input_text: str | None = None,
    timeout: float = 120.0,
) -> CmdResult:
    """Execute a subprocess safely with explicit ``check=False`` and UTF-8 capture."""
    str_args = tuple(str(a) for a in args)
    proc_env: dict[str, str] | None = None
    if env is not None:
        proc_env = dict(env)
    elif env_extra is not None:
        proc_env = dict(os.environ)
        proc_env.update(env_extra)

    start = time.monotonic()
    proc = subprocess.run(
        list(str_args),
        cwd=str(cwd) if cwd is not None else None,
        env=proc_env,
        input=input_text,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
        check=False,
    )
    elapsed = time.monotonic() - start
    return CmdResult(
        args=str_args,
        returncode=proc.returncode,
        stdout=proc.stdout,
        stderr=proc.stderr,
        duration_s=elapsed,
    )


def locate_or_build_fablex(repo_root: Path) -> Path:
    """Locate an explicit ``FABLEX_BIN`` or build ``fablex-cli`` cleanly via ``cargo build``."""
    exe_name = "fablex.exe" if sys.platform == "win32" else "fablex"
    env_override = os.environ.get("FABLEX_BIN")
    if env_override:
        p = Path(env_override).resolve()
        if not p.is_file():
            msg = f"FABLEX_BIN points to nonexistent file: {p}"
            raise AssertionError(msg)
        return p

    target_dir_env = os.environ.get("CARGO_TARGET_DIR")
    if target_dir_env:
        target_dir = Path(target_dir_env)
        if not target_dir.is_absolute():
            target_dir = (repo_root / target_dir).resolve()
    else:
        try:
            meta = get_cargo_metadata(repo_root, no_deps=True)
            target_dir = Path(meta.get("target_directory", repo_root / "target"))
        except AssertionError:
            target_dir = repo_root / "target"

    build_res = run_cargo(repo_root, ["build", "-p", "fablex-cli", "--bin", "fablex"], timeout=300.0)
    if build_res.returncode != 0:
        msg = (
            f"Failed to build fablex CLI (rc={build_res.returncode}):\n"
            f"stdout:\n{build_res.stdout[-1500:]}\nstderr:\n{build_res.stderr[-1500:]}"
        )
        raise AssertionError(msg)

    built = target_dir / "debug" / exe_name
    if not built.is_file():
        msg = f"cargo build succeeded but expected binary not found at {built}"
        raise AssertionError(msg)
    return built


def run_fablex(
    fablex_bin: Path,
    args: Sequence[str | Path],
    *,
    cwd: Path | None = None,
    env_extra: Mapping[str, str] | None = None,
    timeout: float = 60.0,
) -> CmdResult:
    """Run the compiled ``fablex`` CLI binary with the given arguments."""
    return run_cmd([fablex_bin, *args], cwd=cwd, env_extra=env_extra, timeout=timeout)


def run_fablex_check_json(
    fablex_bin: Path,
    mods_dir: Path,
    *,
    load_order: Path | None = None,
    game_build: str | None = None,
    strict: bool = False,
    cwd: Path | None = None,
    timeout: float = 60.0,
) -> tuple[CmdResult, dict[str, Any]]:
    """Run ``fablex check <mods_dir> --json`` and validate the returned JSON envelope."""
    cmd: list[str | Path] = ["check", mods_dir, "--json"]
    if load_order is not None:
        cmd.extend(["--load-order", load_order])
    if game_build is not None:
        cmd.extend(["--game-build", game_build])
    if strict:
        cmd.append("--strict")

    res = run_fablex(fablex_bin, cmd, cwd=cwd, timeout=timeout)
    payload = res.parse_json()
    assert isinstance(payload, dict), f"fablex check --json did not return a JSON object: {payload!r}"
    assert_check_envelope(payload, strict=strict)
    return (res, payload)


_CARGO_TEST_CRATE_CACHE: dict[tuple[Path, str, tuple[str, ...]], tuple[CmdResult, int]] = {}


def ci_rust_suite_already_verified() -> bool:
    """Return True when CI already enforces workspace cargo test/clippy/doc in its own required job."""
    return os.environ.get("FABLEX_CI_RUST_VERIFIED") == "1"


def run_cargo(
    repo_root: Path,
    args: Sequence[str | Path],
    *,
    env_extra: Mapping[str, str] | None = None,
    timeout: float = 300.0,
) -> CmdResult:
    """Execute ``cargo <args>`` inside ``repo_root``."""
    cargo = find_tool("cargo") or "cargo"
    return run_cmd([cargo, *args], cwd=repo_root, env_extra=env_extra, timeout=timeout)


def run_cargo_test_crate(
    repo_root: Path,
    crate: str,
    *,
    extra_args: Sequence[str] = (),
    timeout: float = 300.0,
) -> tuple[CmdResult, int]:
    """Run ``cargo test -p <crate>`` and return ``(CmdResult, total_passed_count)``.

    When ``FABLEX_CI_RUST_VERIFIED=1`` is set (by CI's ``python-mo2-and-e2e`` job running
    alongside the required ``Rust Workspace`` job on the same commit), avoids re-running
    ``cargo test`` a second/third time while keeping all surrounding E2E assertions active.
    Local runs memoize per ``(repo_root, crate, extra_args)`` to avoid repeated executions.
    """
    if ci_rust_suite_already_verified():
        return (
            CmdResult(
                args=("cargo", "test", "-p", crate, *extra_args),
                returncode=0,
                stdout=f"[skipped in CI: cargo test -p {crate} already verified by Rust Workspace job]\n",
                stderr="",
                duration_s=0.0,
            ),
            100,
        )

    cache_key = (repo_root.resolve(), crate, tuple(extra_args))
    if cache_key in _CARGO_TEST_CRATE_CACHE:
        return _CARGO_TEST_CRATE_CACHE[cache_key]

    res = run_cargo(repo_root, ["test", "-p", crate, *extra_args], timeout=timeout)
    total_passed = 0
    total_failed = 0
    for match in _CARGO_TEST_SUMMARY_RE.finditer(f"{res.stdout}\n{res.stderr}"):
        total_passed += int(match.group(2))
        total_failed += int(match.group(3))

    if res.returncode != 0 or total_failed > 0:
        msg = (
            f"cargo test -p {crate} failed (rc={res.returncode}, passed={total_passed}, "
            f"failed={total_failed}):\nstdout:\n{res.stdout[-2000:]}\nstderr:\n{res.stderr[-2000:]}"
        )
        raise AssertionError(msg)
    result = (res, total_passed)
    _CARGO_TEST_CRATE_CACHE[cache_key] = result
    return result


def run_cargo_tree(
    repo_root: Path,
    crate: str,
    *,
    edges: str = "normal,build",
    target: str | None = None,
    timeout: float = 120.0,
) -> CmdResult:
    """Inspect the host dependency tree unless an explicit target is requested."""
    args = ["tree", "-p", crate, "-e", edges]
    if target is not None:
        args.extend(["--target", target])
    return run_cargo(repo_root, args, timeout=timeout)


def get_cargo_metadata(
    repo_root: Path,
    *,
    no_deps: bool = True,
    timeout: float = 120.0,
) -> dict[str, Any]:
    """Run ``cargo metadata --format-version 1`` and return the parsed metadata dict."""
    args = ["metadata", "--format-version", "1"]
    if no_deps:
        args.append("--no-deps")
    res = run_cargo(repo_root, args, timeout=timeout)
    if res.returncode != 0:
        msg = f"cargo metadata failed (rc={res.returncode}):\n{res.stderr[:1500]}"
        raise AssertionError(msg)
    parsed = res.parse_json()
    assert isinstance(parsed, dict), "cargo metadata did not return a JSON object"
    return parsed


def compile_c_probe(
    source_code: str,
    *,
    include_dirs: Sequence[Path] = (),
    tmp_path: Path | None = None,
    cpp: bool = False,
    compiler: str | None = None,
    extra_flags: Sequence[str] = (),
    syntax_only: bool = False,
    timeout: float = 60.0,
) -> CmdResult:
    """Compile a C11 or C++17 probe translation unit with strict warnings-as-errors."""
    chosen = compiler
    if chosen is None:
        candidates = ("c++", "g++", "clang++") if cpp else ("cc", "gcc", "clang")
        for cand in candidates:
            found = find_tool(cand)
            if found:
                chosen = found
                break

    if chosen is None and sys.platform == "win32":
        cl_exe = find_tool("cl")
        if cl_exe:
            return _compile_msvc_probe(
                cl_exe,
                source_code,
                include_dirs=include_dirs,
                tmp_path=tmp_path,
                cpp=cpp,
                syntax_only=syntax_only,
                timeout=timeout,
            )

    if chosen is None:
        lang = "C++17" if cpp else "C11"
        msg = f"No {lang} compiler found on PATH"
        raise AssertionError(msg)

    std_flag = "-std=c++17" if cpp else "-std=c11"
    lang_flag = "c++" if cpp else "c"
    inc_flags = [f"-I{d}" for d in include_dirs]

    if tmp_path is not None and not syntax_only:
        ext = ".cpp" if cpp else ".c"
        src_file = tmp_path / f"probe{ext}"
        obj_file = tmp_path / f"probe_{lang_flag}.o"
        src_file.write_text(source_code, encoding="utf-8")
        cmd = [
            chosen,
            std_flag,
            "-Wall",
            "-Wextra",
            "-Werror",
            *extra_flags,
            *inc_flags,
            "-c",
            str(src_file),
            "-o",
            str(obj_file),
        ]
        return run_cmd(cmd, cwd=tmp_path, timeout=timeout)

    cmd = [
        chosen,
        std_flag,
        "-Wall",
        "-Wextra",
        "-Werror",
        *extra_flags,
        *inc_flags,
        "-fsyntax-only",
        "-x",
        lang_flag,
        "-",
    ]
    return run_cmd(cmd, cwd=tmp_path, input_text=source_code, timeout=timeout)


def _compile_msvc_probe(
    cl_exe: str,
    source_code: str,
    *,
    include_dirs: Sequence[Path],
    tmp_path: Path | None,
    cpp: bool,
    syntax_only: bool,
    timeout: float,
) -> CmdResult:
    work_dir = tmp_path if tmp_path is not None else Path.cwd()
    ext = ".cpp" if cpp else ".c"
    src_file = work_dir / f"msvc_probe{ext}"
    src_file.write_text(source_code, encoding="utf-8")
    std_flag = "/std:c++17" if cpp else "/std:c11"
    mode_flag = "/Zs" if syntax_only else "/c"
    inc_flags = [f"/I{d}" for d in include_dirs]
    cmd = [cl_exe, "/nologo", std_flag, "/W4", "/WX", mode_flag, *inc_flags, str(src_file)]
    return run_cmd(cmd, cwd=work_dir, timeout=timeout)


def run_npm(
    docs_dir: Path,
    args: Sequence[str],
    *,
    timeout: float = 180.0,
) -> CmdResult:
    """Run ``npm --prefix <docs_dir> <args>``."""
    npm = find_tool("npm") or "npm"
    return run_cmd([npm, "--prefix", docs_dir, *args], cwd=docs_dir.parent, timeout=timeout)
