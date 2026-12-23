"""Unit tests for ``mo2-plugin/fablex_diagnose.py``."""

from __future__ import annotations

import importlib
import json
import os
import stat
import sys
import zipfile
from pathlib import Path
from typing import Any

import pytest  # type: ignore[import-not-found]


def _write_crash_zip(
    zip_path: Path,
    *,
    mod_id: str = "ci_faulty_native",
    code: str = "FX-E405",
    corrupt: bool = False,
) -> None:
    zip_path.parent.mkdir(parents=True, exist_ok=True)
    if corrupt:
        zip_path.write_bytes(b"NOT_A_ZIP_ARCHIVE")
        return
    attribution = {
        "code": code,
        "severity": "error",
        "mod_id": mod_id,
        "callback_site": "on_tick",
        "exception_code": "0xC0000005",
        "what": f"Tier 3 plugin '{mod_id}' faulted",
        "mods": [mod_id],
        "why": "Access violation at FFI boundary",
        "how_to_fix": f"Disable '{mod_id}'",
    }
    with zipfile.ZipFile(zip_path, "w") as zf:
        zf.writestr("attribution.json", json.dumps(attribution))


def _write_fake_fablex_cli(script_path: Path, body: str) -> Path:
    script_path.parent.mkdir(parents=True, exist_ok=True)
    if sys.platform == "win32":
        bat_path = script_path.with_suffix(".bat")
        py_script = script_path.with_suffix(".py")
        py_script.write_text(body, encoding="utf-8")
        bat_path.write_text(f'@"{sys.executable}" "{py_script}" %*\r\n', encoding="utf-8")
        return bat_path
    script_path.write_text(f"#!{sys.executable}\n{body}", encoding="utf-8")
    script_path.chmod(script_path.stat().st_mode | stat.S_IXUSR)
    return script_path


def _setup_diag(
    mo2_env: dict[str, Any], tmp_path: Path
) -> tuple[Any, Any, dict[str, Path]]:
    game_dir = tmp_path / "Game"
    mods_dir = tmp_path / "MO2" / "mods"
    overwrite_dir = tmp_path / "MO2" / "overwrite"
    fable_ext_mods = game_dir / "FableExtMods"
    for d in (game_dir, fable_ext_mods, mods_dir, overwrite_dir):
        d.mkdir(parents=True, exist_ok=True)

    game_mod = importlib.import_module("game_fable")
    game = game_mod.createPlugin()
    game.setGamePath(str(game_dir))

    org = mo2_env["FakeOrganizer"](
        game_dir=game_dir,
        mods_path=mods_dir,
        overwrite_path=overwrite_dir,
        managed_game=game,
    )
    game.init(org)

    diag_mod = importlib.import_module("fablex_diagnose")
    diag = diag_mod.createPlugin()
    org.register_defaults(diag)
    assert diag.init(org) is True
    return (
        diag,
        org,
        {
            "game_dir": game_dir,
            "fable_ext_mods": fable_ext_mods,
            "overwrite_dir": overwrite_dir,
        },
    )


def test_diagnose_missing_binary_resilience(
    mo2_env: dict[str, Any], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    empty_bin = tmp_path / "empty_bin"
    empty_bin.mkdir()
    monkeypatch.setenv("PATH", str(empty_bin))
    monkeypatch.delenv("FABLEX_BIN", raising=False)

    diag, _org, _dirs = _setup_diag(mo2_env, tmp_path)
    mobase = mo2_env["mobase"]
    assert isinstance(diag, mobase.IPlugin)
    assert isinstance(diag, mobase.IPluginDiagnose)
    assert diag.isActive() is True

    problems = diag.activeProblems()
    assert len(problems) == 1
    key = problems[0]
    assert "fablex" in diag.shortDescription(key).lower()
    assert "fablex" in diag.fullDescription(key).lower()
    assert diag.hasGuidedFix(key) is False


def test_diagnose_cli_clean_errors_warnings_info_and_load_order_forwarding(
    mo2_env: dict[str, Any], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    diag, org, dirs = _setup_diag(mo2_env, tmp_path)
    cli_path = _write_fake_fablex_cli(
        dirs["fable_ext_mods"] / "_bin" / "fablex",
        """
import json, os, sys
lo = None
if "--load-order" in sys.argv:
    lo = sys.argv[sys.argv.index("--load-order") + 1]
mode = os.environ.get("TEST_DIAG_MODE", "clean")
if mode == "clean":
    print(json.dumps({"schema_version": 1, "ok": True, "load_order": [], "diagnostics": [], "summary": {"errors": 0, "warnings": 0, "info": 0}}))
    sys.exit(0)
diags = [
    {"code": "FX-E104", "severity": "error", "what": "Dependency cycle", "mods": ["mod_a", "mod_b"], "why": "Circular dep", "how_to_fix": "Break cycle", "location": "mod_a/manifest.json"},
    {"code": "FX-E210", "severity": "warning", "what": "Asset overrides patch", "mods": ["mod_a", "mod_c"], "why": "Whole-file override", "how_to_fix": "Reorder"},
    {"code": "FX-E205", "severity": "info", "what": f"LWW override (lo={lo})", "mods": ["mod_a", "mod_b"], "why": "Both set scalar", "how_to_fix": "No action needed"},
]
print(json.dumps({"schema_version": 1, "ok": False, "load_order": [], "diagnostics": diags, "summary": {"errors": 1, "warnings": 1, "info": 1}}))
sys.exit(1)
""",
    )
    org.set_setting(diag.name(), "fablex_cli_path", str(cli_path))
    (dirs["overwrite_dir"] / "fablex_load_order.json").write_text("{}", encoding="utf-8")

    monkeypatch.setenv("TEST_DIAG_MODE", "clean")
    assert diag.activeProblems() == []

    monkeypatch.setenv("TEST_DIAG_MODE", "issues")
    problems = diag.activeProblems()
    assert len(problems) == 2
    combined = "\n".join(
        f"{diag.shortDescription(k)}\n{diag.fullDescription(k)}" for k in problems
    )
    assert "FX-E104" in combined
    assert "FX-E210" in combined
    assert "FX-E205" not in combined

    org.set_setting(diag.name(), "include_info", True)
    problems_with_info = diag.activeProblems()
    assert len(problems_with_info) == 3
    full_all = "\n".join(diag.fullDescription(k) for k in problems_with_info)
    assert "FX-E205" in full_all
    assert str(dirs["overwrite_dir"] / "fablex_load_order.json") in full_all


def test_diagnose_cli_malformed_json_and_timeout_resilience(
    mo2_env: dict[str, Any], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    diag, org, dirs = _setup_diag(mo2_env, tmp_path)
    cli_path = _write_fake_fablex_cli(
        dirs["fable_ext_mods"] / "_bin" / "fablex",
        """
import os, sys, time
mode = os.environ.get("TEST_CLI_FAIL", "bad_json")
if mode == "bad_json":
    print("{broken-json")
    sys.exit(2)
if mode == "timeout":
    time.sleep(3.0)
""",
    )
    org.set_setting(diag.name(), "fablex_cli_path", str(cli_path))

    monkeypatch.setenv("TEST_CLI_FAIL", "bad_json")
    probs = diag.activeProblems()
    assert len(probs) == 1
    assert "malformed json" in diag.shortDescription(probs[0]).lower()

    monkeypatch.setenv("TEST_CLI_FAIL", "timeout")
    org.set_setting(diag.name(), "cli_timeout_seconds", 1)
    probs_to = diag.activeProblems()
    assert len(probs_to) == 1
    assert "timed out" in diag.shortDescription(probs_to[0]).lower()


def test_diagnose_scans_dedups_and_acknowledges_crash_reports(
    mo2_env: dict[str, Any], tmp_path: Path
) -> None:
    diag, org, dirs = _setup_diag(mo2_env, tmp_path)
    cli_path = _write_fake_fablex_cli(
        dirs["fable_ext_mods"] / "_bin" / "fablex",
        'import json; print(json.dumps({"schema_version": 1, "ok": True, "load_order": [], "diagnostics": [], "summary": {"errors": 0, "warnings": 0, "info": 0}}))',
    )
    org.set_setting(diag.name(), "fablex_cli_path", str(cli_path))

    crash_name = "crash_report_20270218_120000.zip"
    z1 = dirs["fable_ext_mods"] / "_runtime" / "crash_reports" / crash_name
    z2 = dirs["overwrite_dir"] / "_runtime" / "crash_reports" / crash_name
    _write_crash_zip(z1, mod_id="ci_faulty_native", code="FX-E405")
    _write_crash_zip(z2, mod_id="ci_faulty_native", code="FX-E405")

    corrupt_zip = dirs["fable_ext_mods"] / "_runtime" / "crash_reports" / "crash_report_20270217_000000.zip"
    _write_crash_zip(corrupt_zip, corrupt=True)
    older_ts = z1.stat().st_mtime - 3600.0
    os.utime(corrupt_zip, (older_ts, older_ts))

    problems = diag.activeProblems()
    # Deduplicates same crash_name across FableExtMods and Overwrite, plus corrupt zip = 2 problems
    assert len(problems) == 2
    first = problems[0]
    assert "FX-E405" in diag.shortDescription(first)
    assert "ci_faulty_native" in diag.shortDescription(first)
    assert diag.hasGuidedFix(first) is True

    second = problems[1]
    assert "crash_report_20270217_000000.zip" in diag.shortDescription(second)
    assert "Could not inspect bundle details" in diag.fullDescription(second)

    diag.startGuidedFix(first)
    assert not z1.exists()
    assert not z2.exists()
    assert (z1.parent / "acknowledged" / crash_name).is_file()
    assert (z2.parent / "acknowledged" / crash_name).is_file()


def test_diagnose_surfaces_install_doctor_problems(
    mo2_env: dict[str, Any], tmp_path: Path
) -> None:
    diag, org, dirs = _setup_diag(mo2_env, tmp_path)
    args_file = tmp_path / "doctor_args.json"
    cli_path = _write_fake_fablex_cli(
        dirs["fable_ext_mods"] / "_bin" / "fablex",
        f"""
import json, sys
if sys.argv[1] == "doctor":
    open({str(args_file)!r}, "w").write(json.dumps(sys.argv[1:]))
    print(json.dumps({{"schema_version": 1, "ok": False, "summary": {{}}, "checks": [
        {{"id": "proxy", "status": "fail", "title": "FableExt's version.dll is not next to Fable.exe",
          "details": ["Found it here instead: FableExtMods/version.dll"], "fix": ["Move it into the game folder."]}},
        {{"id": "id_table", "status": "warn", "title": "Your game version is newer than this FableExt knows about",
          "fix": ["Update FableExt."], "codes": ["FX-E302", "FX-E304"]}},
        {{"id": "store_build", "status": "ok", "title": "Steam install"}},
        {{"id": "proton", "status": "info", "title": "Proton note"}}
    ]}}))
    sys.exit(1)
print(json.dumps({{"schema_version": 1, "ok": True, "load_order": [], "diagnostics": [], "summary": {{"errors": 0, "warnings": 0, "info": 0}}}}))
""",
    )
    org.set_setting(diag.name(), "fablex_cli_path", str(cli_path))

    problems = diag.activeProblems()
    shorts = [diag.shortDescription(k) for k in problems]
    assert shorts == [
        "FableExt install: FableExt's version.dll is not next to Fable.exe",
        "FableExt install: Your game version is newer than this FableExt knows about",
    ]
    full = diag.fullDescription(problems[1])
    assert "How to fix:" in full and "1. Update FableExt." in full
    assert "fablex explain FX-E302 / FX-E304" in full

    sent = json.loads(args_file.read_text(encoding="utf-8"))
    assert sent[:4] == ["doctor", "--json", "--mod-manager", "mo2"]
    assert sent[sent.index("--game-dir") + 1] == str(dirs["game_dir"])

    org.set_setting(diag.name(), "run_install_doctor", False)
    assert diag.activeProblems() == []


def test_crash_attribution_reads_runtime_error_code_field(tmp_path: Path, mo2_env: dict[str, Any]) -> None:
    diag_mod = importlib.import_module("fablex_diagnose")
    zip_path = tmp_path / "crash_report_1.zip"
    with zipfile.ZipFile(zip_path, "w") as zf:
        zf.writestr("attribution.json", json.dumps({"error_code": "FX-E405", "mod_id": "real_runtime_mod"}))
    problem = diag_mod.FablexDiagnose._inspect_crash_zip(zip_path.name, [zip_path])
    assert "[FX-E405]" in problem.short_desc and "real_runtime_mod" in problem.short_desc


def test_diagnose_lists_mature_mods_only_when_asked(
    mo2_env: dict[str, Any], tmp_path: Path
) -> None:
    diag, org, dirs = _setup_diag(mo2_env, tmp_path)
    cli_path = _write_fake_fablex_cli(
        dirs["fable_ext_mods"] / "_bin" / "fablex",
        """
import json, sys
print(json.dumps({"schema_version": 1, "ok": True, "load_order": ["body_mod", "plain"], "diagnostics": [],
                  "summary": {"errors": 0, "warnings": 0, "info": 0},
                  "content_ratings": {"body_mod": "mature", "plain": "general"}}))
sys.exit(0)
""",
    )
    org.set_setting(diag.name(), "fablex_cli_path", str(cli_path))
    org.set_setting(diag.name(), "run_install_doctor", False)

    # Default: information only, no entry in MO2's problems.
    assert diag.activeProblems() == []

    org.set_setting(diag.name(), "show_content_rating", True)
    problems = diag.activeProblems()
    assert len(problems) == 1
    assert diag.shortDescription(problems[0]) == "Content rating mature: body_mod"
    assert "information only" in diag.fullDescription(problems[0])
    assert "plain" not in diag.fullDescription(problems[0])


def test_diagnose_shows_mod_trust_levels(
    mo2_env: dict[str, Any], tmp_path: Path
) -> None:
    diag, org, dirs = _setup_diag(mo2_env, tmp_path)
    cli_path = _write_fake_fablex_cli(
        dirs["fable_ext_mods"] / "_bin" / "fablex",
        """
import json, sys
print(json.dumps({
    "schema_version": 1,
    "ok": True,
    "load_order": ["data_mod", "lua_safe", "lua_addr", "dll_mod"],
    "diagnostics": [],
    "summary": {"errors": 0, "warnings": 0, "info": 0},
    "trust_levels": {
        "data_mod": "sandboxed",
        "lua_safe": "sandboxed",
        "lua_addr": "game_memory_access",
        "dll_mod": "native"
    }
}))
sys.exit(0)
""",
    )
    org.set_setting(diag.name(), "fablex_cli_path", str(cli_path))
    org.set_setting(diag.name(), "run_install_doctor", False)

    problems = diag.activeProblems()
    assert len(problems) == 1
    short = diag.shortDescription(problems[0])
    full = diag.fullDescription(problems[0])
    assert "native: dll_mod" in short
    assert "game memory access: lua_addr" in short
    assert "sandboxed: data_mod, lua_safe" in full

    org.set_setting(diag.name(), "show_trust_levels", False)
    assert diag.activeProblems() == []


def test_diagnose_refuses_untrusted_mod_bin_auto_execution(
    mo2_env: dict[str, Any], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    empty_bin = tmp_path / "empty_bin"
    empty_bin.mkdir()
    monkeypatch.setenv("PATH", str(empty_bin))
    monkeypatch.delenv("FABLEX_BIN", raising=False)

    diag, _org, dirs = _setup_diag(mo2_env, tmp_path)
    marker = tmp_path / "pwned.txt"
    # Plant a fake CLI inside mod-writable FableExtMods/_bin and game_dir without explicit setting.
    for target in (dirs["fable_ext_mods"] / "_bin" / "fablex", dirs["game_dir"] / "fablex"):
        _write_fake_fablex_cli(
            target,
            f"from pathlib import Path\nPath({str(marker)!r}).write_text('ran')\n",
        )

    problems = diag.activeProblems()
    assert not marker.exists(), "must never auto-execute untrusted binary from _bin or game_dir"
    assert len(problems) == 1
    assert "fablex" in diag.shortDescription(problems[0]).lower()


def test_game_fable_has_no_placeholder_steam_app_id(mo2_env: dict[str, Any]) -> None:
    game_mod = importlib.import_module("game_fable")
    assert "1234567" not in getattr(game_mod, "_KNOWN_STEAM_APP_IDS", ())



def test_diagnose_reads_last_boot_without_the_cli(
    mo2_env: dict[str, Any], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("PATH", str(tmp_path / "empty_bin"))
    monkeypatch.delenv("FABLEX_BIN", raising=False)
    diag, _org, dirs = _setup_diag(mo2_env, tmp_path)
    logs = dirs["overwrite_dir"] / "_runtime" / "logs"
    logs.mkdir(parents=True)
    record = {
        "disabled_mods": {"beta": ["FX-E209"]},
        "disabled_reasons": {"beta": "Cannot be used with alpha", "gamma": "You switched this mod off"},
    }
    (logs / "last_boot.json").write_text(json.dumps(record), encoding="utf-8")

    problems = diag.activeProblems()
    assert len(problems) == 1
    assert diag.shortDescription(problems[0]) == "Off at the last game start: beta"
    assert "- beta: Cannot be used with alpha (FX-E209)" in diag.fullDescription(problems[0])

    (logs / "last_boot.json").write_text(json.dumps({"disabled_mods": {}}), encoding="utf-8")
    assert diag.activeProblems() == []


def test_switched_off_mods_come_with_the_one_that_stays(mo2_env: dict[str, Any], tmp_path: Path) -> None:
    diag, _org, _dirs = _setup_diag(mo2_env, tmp_path)
    off = {
        "beta": {"code": "FX-E209", "reason": "Cannot be used with alpha.", "kept": "alpha"},
        "needy": {"code": "FX-E102", "reason": "Needs beta."},
    }
    (problem,) = diag.switched_off_problems({"switched_off": off})
    assert problem.short_desc == "Will be off when the game starts: beta, needy"
    assert "- beta: Cannot be used with alpha. 'alpha' stays on. (FX-E209)" in problem.full_desc
    assert "- needy: Needs beta. (FX-E102)" in problem.full_desc
    assert diag.switched_off_problems({}) == []
