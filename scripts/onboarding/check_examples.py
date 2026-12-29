#!/usr/bin/env python3
"""Build and run every example mod and every `fablex new` template in the mock game.

This is what keeps the tutorials honest: the code the docs show is the code CI runs.

    python3 scripts/onboarding/check_examples.py              # examples + scaffolds
    python3 scripts/onboarding/check_examples.py --examples   # only examples/gallery.toml
    python3 scripts/onboarding/check_examples.py --scaffolds  # only fablex new lua/rust/cpp
    python3 scripts/onboarding/check_examples.py --write-docs # regenerate the gallery page
    python3 scripts/onboarding/check_examples.py --check-docs # fail if the page is stale

It needs `fablex` and `fablex-mock` built first (the script prints the cargo commands if
they are missing), plus cargo for Rust examples and CMake with a C++ compiler for C++ ones.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

import tomllib

REPO = Path(__file__).resolve().parents[2]
EXAMPLES = REPO / "examples"
GALLERY = EXAMPLES / "gallery.toml"
GALLERY_PAGE = REPO / "docs" / "src" / "content" / "docs" / "examples" / "gallery.md"
EXE = ".exe" if os.name == "nt" else ""
GITHUB_TREE = "https://github.com/fallenclocks/fable-ext/tree/main/examples"

LANGUAGES = ("Lua", "Rust", "C++", "Data", "Mixed")
BUILDS = ("cargo", "cmake")


def fail(msg: str) -> None:
    print(f"FAIL  {msg}", file=sys.stderr)
    sys.exit(1)


def run(cmd: list[str | Path], cwd: Path | None = None) -> None:
    shown = " ".join(str(c) for c in cmd)
    print(f"$ {shown}", flush=True)
    res = subprocess.run([str(c) for c in cmd], cwd=cwd, check=False)
    if res.returncode != 0:
        fail(f"command failed ({res.returncode}): {shown}")


def tools(target_dir: Path) -> tuple[Path, Path]:
    fablex = target_dir / f"fablex{EXE}"
    mock = target_dir / f"fablex-mock{EXE}"
    if not fablex.is_file() or not mock.is_file():
        fail(
            f"missing {fablex.name} or {mock.name} in {target_dir}. Build them with:\n"
            "  cargo build -p fablex-cli\n"
            "  cargo build -p fablex-stage --features mockgame --bin fablex-mock"
        )
    return fablex, mock


def load_gallery() -> list[dict]:
    data = tomllib.loads(GALLERY.read_text(encoding="utf-8"))
    entries = data.get("example", [])
    seen: set[str] = set()
    for e in entries:
        d = e.get("dir", "")
        for key in ("dir", "title", "language", "level", "summary"):
            if not e.get(key):
                fail(f"gallery.toml: entry {d or '?'} has no '{key}'")
        if e["language"] not in LANGUAGES:
            fail(f"gallery.toml: {d}: language must be one of {LANGUAGES}")
        if e.get("build") and e["build"] not in BUILDS:
            fail(f"gallery.toml: {d}: build must be one of {BUILDS}")
        if d in seen:
            fail(f"gallery.toml: {d} is listed twice")
        seen.add(d)
        for other in e.get("with", []):
            if not (EXAMPLES / other / "manifest.json").is_file():
                fail(f"gallery.toml: {d}: 'with' names examples/{other}, which does not exist")
        if not (EXAMPLES / d / "manifest.json").is_file():
            fail(f"gallery.toml: examples/{d}/manifest.json does not exist")
    on_disk = {p.parent.name for p in EXAMPLES.glob("*/manifest.json")}
    unlisted = sorted(on_disk - seen)
    if unlisted:
        fail(f"examples not listed in examples/gallery.toml: {', '.join(unlisted)}")
    return entries


def build(mod_dir: Path, kind: str | None) -> None:
    if kind == "cargo":
        # Only this example tracks Cargo.lock. Fail instead of rewriting it during onboarding.
        locked = ["--locked"] if mod_dir == EXAMPLES / "first-rust-mod" else []
        run(["cargo", "build", *locked, "--manifest-path", mod_dir / "Cargo.toml"])
    elif kind == "cmake":
        build_dir = mod_dir / "build"
        run(["cmake", "-S", mod_dir, "-B", build_dir])
        run(["cmake", "--build", build_dir])


def mock_run(
    fablex: Path, mod_dir: Path, expect: list[str], frames: int, needs: tuple[Path, ...] = ()
) -> None:
    cmd: list[str | Path] = [fablex, "run", *needs, mod_dir, "--frames", str(frames)]
    for e in expect:
        cmd += ["--expect", e]
    run(cmd)


def check_examples(fablex: Path, only: str | None) -> None:
    for e in load_gallery():
        if only and e["dir"] != only:
            continue
        print(f"\n== {e['dir']} ({e['language']})", flush=True)
        mod_dir = EXAMPLES / e["dir"]
        build(mod_dir, e.get("build"))
        needs = tuple(EXAMPLES / other for other in e.get("with", []))
        mock_run(fablex, mod_dir, e.get("expect", []), int(e.get("frames", 120)), needs)
        if (mod_dir / "tests").is_dir():
            run([fablex, "test", mod_dir])


def check_cpp_wrapper() -> None:
    """Unit tests for the header-only C++ wrapper, sdk-types/fablex.hpp."""
    print("\n== sdk-types/fablex.hpp unit tests", flush=True)
    with tempfile.TemporaryDirectory(prefix="fablex-hpp-") as tmp:
        build_dir = Path(tmp) / "build"
        run(["cmake", "-S", REPO / "sdk-types" / "tests" / "cpp", "-B", build_dir])
        run(["cmake", "--build", build_dir, "--config", "Debug"])
        run(["ctest", "--test-dir", build_dir, "-C", "Debug", "--output-on-failure"])


def check_first_run(fablex: Path, mock: Path) -> None:
    """Paste the printed first command with only an unpacked SDK available."""
    windows = os.name == "nt"
    shell = shutil.which("pwsh" if windows else "sh")
    if not shell:
        fail("PowerShell 7 on Windows or sh on Unix is required for the first-run test")
    with tempfile.TemporaryDirectory(prefix="fablex-first-") as tmp:
        root = Path(tmp)
        sdk = root / "SDK [1] ' & $test 雪"
        mods = root / "mod’s [2] ' ; $(echo test) & café"
        sdk.mkdir()
        cli = Path(shutil.copy2(fablex, sdk))
        shutil.copy2(mock, sdk)
        env = os.environ.copy()
        env.pop("FABLEX_MOCK", None)
        env["PATH"] = str(root / "no-global-tools")
        created = subprocess.run(
            [cli, "new", "campfire", "--lang", "lua", "--dir", mods.name],
            cwd=root, env=env, check=True, capture_output=True, encoding="utf-8", timeout=60,
        )
        lines = created.stdout.splitlines()
        label = "Next (PowerShell 7):" if windows else "Next (sh):"
        first = lines[lines.index(label) + 1]
        if "--frames 120" not in first or "--watch" in first:
            fail("the printed first command must finish without user input")
        args = ["-NoProfile", "-NonInteractive", "-Command"] if windows else ["-c"]
        # Run from a different directory so a relative path cannot pass by chance.
        result = subprocess.run(
            [shell, *args, first], cwd=mods, env=env, capture_output=True,
            encoding="utf-8", errors="replace", timeout=60,
        )
        log = result.stdout + result.stderr
        if result.returncode or not all(s in log for s in ("Hello from campfire!", "The world is ready.", "PASS")):
            fail(f"printed command failed: {first}\n{log}")
        print("PASS  printed first run from an unpacked SDK", flush=True)


def stage_starter(mod_dir: Path, kind: str) -> None:
    """Stage a release build explicitly. Unix tests declare the actual host library."""
    manifest = mod_dir / "manifest.json"
    data = json.loads(manifest.read_text(encoding="utf-8"))
    declared = Path(data["tiers"]["plugins"][0])
    stem = declared.stem
    extension = ".dll" if os.name == "nt" else ".dylib" if sys.platform == "darwin" else ".so"
    if kind == "cargo":
        target = mod_dir / "target"
        run(["cargo", "build", "--release", "--manifest-path", mod_dir / "Cargo.toml",
             "--target-dir", target])
        filename = ("" if os.name == "nt" else "lib") + stem + extension
        source = target / "release" / filename
    else:
        build_dir = mod_dir / "build"
        run(["cmake", "-S", mod_dir, "-B", build_dir, "-DCMAKE_BUILD_TYPE=Release"])
        run(["cmake", "--build", build_dir, "--config", "Release"])
        source = build_dir / "Release" / (stem + extension)
        if not source.is_file():  # Single-configuration generators.
            source = build_dir / (stem + extension)
    if os.name != "nt":
        declared = declared.with_name(source.name)
        data["tiers"]["plugins"] = [declared.as_posix()]
        manifest.write_text(json.dumps(data), encoding="utf-8")
    shutil.copyfile(source, mod_dir / declared)


def check_archives(fablex: Path, mod_dir: Path, expect: list[str]) -> None:
    """Only extracted files are visible to the mock's mod-relative plugin search."""
    for fomod in (False, True):
        with tempfile.TemporaryDirectory(prefix="fablex-install-") as tmp:
            root = Path(tmp)
            archive = root / "starter.zip"
            command: list[str | Path] = [fablex, "pack", mod_dir, "--out", archive]
            if fomod:
                command.append("--fomod")
            run(command)
            with zipfile.ZipFile(archive) as bundle:
                if ("fomod/ModuleConfig.xml" in bundle.namelist()) != fomod:
                    fail(f"unexpected installer layout in {archive}")
                bundle.extractall(root)
            installed = root / mod_dir.name
            for folder in ("target", "build"):
                if (installed / folder).exists():
                    fail(f"development output leaked into {archive}")
            manifest = json.loads((installed / "manifest.json").read_text(encoding="utf-8"))
            for entry in manifest["tiers"].get("plugins", []):
                if (installed / entry).read_bytes() != (mod_dir / entry).read_bytes():
                    fail(f"packaged plugin differs from staged library: {entry}")
            mock_run(fablex, installed, expect, 10)


def check_scaffolds(fablex: Path) -> None:
    with tempfile.TemporaryDirectory(prefix="fablex-scaffolds-") as tmp:
        root = Path(tmp)
        for lang, mod_id, kind in (
            ("lua", "hello_lua", None),
            ("rust", "hello-rust", "cargo"),
            ("cpp", "hello_cpp", "cmake"),
        ):
            print(f"\n== fablex new --lang {lang}", flush=True)
            cmd: list[str | Path] = [fablex, "new", mod_id, "--lang", lang, "--dir", root]
            if lang == "rust":
                cmd += ["--sdk-path", REPO]
            run(cmd)
            mod_dir = root / mod_id
            expected = [f"Hello from {mod_id}!", "The world is ready."]
            if kind:
                stage_starter(mod_dir, kind)
            mock_run(fablex, mod_dir, expected, 10)
            check_archives(fablex, mod_dir, expected)
        print("\n== fablex check over all scaffolds", flush=True)
        run([fablex, "check", root])
        check_assistant_loop(fablex, root / "hello_lua")


def run_json(cmd: list[str | Path]) -> tuple[int, object]:
    shown = " ".join(str(c) for c in cmd)
    print(f"$ {shown}", flush=True)
    res = subprocess.run([str(c) for c in cmd], capture_output=True, text=True, check=False)
    try:
        return res.returncode, json.loads(res.stdout)
    except json.JSONDecodeError:
        fail(f"{shown} did not print JSON on stdout:\n{res.stdout}\n{res.stderr}")
        raise


def check_assistant_loop(fablex: Path, lua_mod: Path) -> None:
    """The loop AGENTS.md tells coding assistants to follow: look up, run, explain."""
    print("\n== coding-assistant loop (AGENTS.md)", flush=True)
    for name in ("AGENTS.md", "CLAUDE.md"):
        if not (lua_mod / name).is_file():
            fail(f"fablex new did not write {name}")

    code, api = run_json([fablex, "api", "fablex.log.info", "--json"])
    if code != 0 or api[0]["path"] != "fablex.log.info":
        fail(f"fablex api lookup failed: {api}")

    code, report = run_json([fablex, "run", lua_mod, "--json", "--expect", "Hello from hello_lua!"])
    if code != 0 or report.get("passed") is not True:
        fail(f"fablex run --json should pass: {report}")

    init = lua_mod / "scripts" / "init.lua"
    good = init.read_text(encoding="utf-8")
    init.write_text(good + "\nlocal broken = = 1\n", encoding="utf-8")
    try:
        code, report = run_json([fablex, "run", lua_mod, "--json"])
    finally:
        init.write_text(good, encoding="utf-8")
    errors = report.get("errors") or []
    if code == 0 or report.get("passed") is not False or not errors:
        fail(f"a syntax error should fail fablex run --json: {report}")
    fx = errors[0].split()[0]
    code, help_ = run_json([fablex, "explain", fx, "--json"])
    if code != 0 or help_.get("code") != fx:
        fail(f"fablex explain {fx} --json failed: {help_}")
    print(f"  ok: lookup, run --json, and explain {fx}", flush=True)


def gallery_entry(e: dict) -> list[str]:
    url = f"{GITHUB_TREE}/{e['dir']}"
    meta = f"**{e['level']}** · [`examples/{e['dir']}`]({url})"
    if e.get("tutorial"):
        meta += f" · [Tutorial]({e['tutorial']})"
    out = [f"### {e['title']}", "", meta, "", e["summary"], ""]
    if e.get("teaches"):
        out += ["Shows: " + ", ".join(f"`{t}`" for t in e["teaches"]) + ".", ""]
    frames = f" --frames {e['frames']}" if e.get("frames") else ""
    if e.get("build") == "cargo":
        out += ["```bash", f"cargo build --manifest-path examples/{e['dir']}/Cargo.toml",
                f"fablex run examples/{e['dir']}{frames}", "```", ""]
    elif e.get("build") == "cmake":
        out += ["```bash", f"cmake -S examples/{e['dir']} -B examples/{e['dir']}/build",
                f"cmake --build examples/{e['dir']}/build", f"fablex run examples/{e['dir']}",
                "```", ""]
    elif e.get("with"):
        folders = " ".join(f"examples/{d}" for d in [*e["with"], e["dir"]])
        out += ["```bash", f"fablex run {folders}", "```", ""]
    return out


def gallery_markdown(entries: list[dict]) -> str:
    out = [
        "---",
        "title: Example gallery",
        "description: Small, complete FableExt mods in Lua, Rust and C++ that CI builds and runs on every change.",
        "---",
        "",
        "<!-- Generated from examples/gallery.toml by scripts/onboarding/check_examples.py --write-docs. Do not edit. -->",
        "",
        "Every mod here is complete and MIT licensed: copy any of them as a starting point.",
        "CI builds each one and runs it in the [mock game](/reference/cli/#fablex-run) on every",
        "change, so the code always works with the current FableExt.",
        "",
        "Run one yourself from a FableExt checkout:",
        "",
        "```bash",
        "fablex run examples/first-lua-mod",
        "```",
        "",
    ]
    ready = [e for e in entries if not e.get("experimental")]
    for lang in LANGUAGES:
        group = [e for e in ready if e["language"] == lang]
        if not group:
            continue
        heading = {"Data": "Patches and assets (no code)",
                   "Mixed": "Patches, Lua and Rust in one mod"}.get(lang, lang)
        out += [f"## {heading}", ""]
        for e in group:
            out += gallery_entry(e)
    experimental = [e for e in entries if e.get("experimental")]
    if experimental:
        out += ["## Experimental (not in Fable yet)", "",
                "These mods run in the mock game, but the features they show do nothing in Fable yet.",
                "See [Experimental features](/reference/experimental/) before you copy one.", ""]
        for e in experimental:
            out += gallery_entry(e)
    out += [
        "## Add your example",
        "",
        "Make a mod folder under `examples/`, add an `[[example]]` entry to",
        "`examples/gallery.toml` with the log lines that prove it works (`expect`), then run",
        "`python3 scripts/onboarding/check_examples.py --write-docs` to refresh this page.",
        "",
    ]
    return "\n".join(out)


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--examples", action="store_true", help="only build and run the gallery examples")
    ap.add_argument("--scaffolds", action="store_true", help="only scaffold, build and run fablex new")
    ap.add_argument("--only", help="run a single example by folder name")
    ap.add_argument("--write-docs", action="store_true", help="regenerate the docs gallery page")
    ap.add_argument("--check-docs", action="store_true", help="fail if the docs gallery page is stale")
    ap.add_argument("--target-dir", type=Path, default=REPO / "target" / "debug",
                    help="where fablex and fablex-mock were built (default: target/debug)")
    args = ap.parse_args()

    if args.write_docs or args.check_docs:
        page = gallery_markdown(load_gallery())
        if args.write_docs:
            GALLERY_PAGE.parent.mkdir(parents=True, exist_ok=True)
            GALLERY_PAGE.write_text(page, encoding="utf-8", newline="\n")
            print(f"wrote {GALLERY_PAGE.relative_to(REPO)}")
        elif GALLERY_PAGE.read_text(encoding="utf-8") != page:
            fail(f"{GALLERY_PAGE.relative_to(REPO)} is stale: run check_examples.py --write-docs")
        else:
            print("gallery page is up to date")
        return

    fablex, mock = tools(args.target_dir.resolve())
    os.environ["FABLEX_MOCK"] = str(mock)
    if shutil.which("cargo") is None:
        fail("cargo is not on PATH")
    both = not args.examples and not args.scaffolds
    if args.examples or both or args.only:
        check_examples(fablex, args.only)
    if (args.examples or both) and not args.only:
        check_cpp_wrapper()
    if (args.scaffolds or both) and not args.only:
        check_first_run(fablex, mock)
        check_scaffolds(fablex)
    print("\nPASS  every example and scaffold built and ran in the mock game")


if __name__ == "__main__":
    main()
