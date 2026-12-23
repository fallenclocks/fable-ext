"""Mod Organizer 2 diagnostic plugin for FableExt.

Implements ``mobase.IPlugin`` + ``mobase.IPluginDiagnose`` to:
1. Run ``fablex check --json`` and surface conflicts, schema errors, missing
   required domains, and dependency cycles directly in MO2's Problems view.
2. Scan ``FableExtMods/_runtime/crash_reports/crash_report_*.zip`` (and MO2
   ``Overwrite/_runtime/crash_reports/``) for recent native SEH crash bundles
   and surface attributed ``mod_id`` + ``FX-E*`` diagnostics cleanly.
3. Run ``fablex doctor --json --mod-manager mo2`` and surface install problems
   (proxy DLL placement, missing runtime files, game build vs ID table, kill
   switch, last start's log) with plain-language fixes.
"""

from __future__ import annotations

import json
import logging
import os
import shutil
import subprocess
import sys
import zipfile
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import mobase  # type: ignore[import-not-found]

_LOG = logging.getLogger(__name__)


# attribution.json is a few hundred bytes; anything past this is not ours.
_MAX_ATTRIBUTION_BYTES = 1 << 20


@dataclass
class _DiagnoseProblem:
    short_desc: str
    full_desc: str
    crash_paths: list[Path] = field(default_factory=list)

    @property
    def has_guided_fix(self) -> bool:
        return bool(self.crash_paths)


class FablexDiagnose(mobase.IPlugin, mobase.IPluginDiagnose):  # type: ignore[misc]
    """MO2 ``IPluginDiagnose`` surfacing ``fablex check`` issues and crash bundles."""

    def __init__(self) -> None:
        mobase.IPlugin.__init__(self)
        mobase.IPluginDiagnose.__init__(self)
        self._organizer: Any = None
        self._problems: dict[int, _DiagnoseProblem] = {}

    def init(self, organizer: Any) -> bool:
        """Bind MO2 organizer for diagnostic inspection."""
        self._organizer = organizer
        return True

    def name(self) -> str:
        return "FableExt Diagnostics"

    def author(self) -> str:
        return "FableExt Contributors"

    def description(self) -> str:
        return (
            "Runs fablex check --json and inspects FableExt crash reports to "
            "surface conflicts, missing domains, cycles, and SEH crashes in MO2."
        )

    def version(self) -> Any:
        return mobase.VersionInfo(0, 1, 0)

    def isActive(self) -> bool:
        if self._organizer is None:
            return False
        managed = self._organizer.managedGame() if hasattr(self._organizer, "managedGame") else None
        if managed is None:
            return True
        short_name = str(managed.gameShortName()).lower() if hasattr(managed, "gameShortName") else ""
        game_name = str(managed.gameName()).lower() if hasattr(managed, "gameName") else ""
        return "fable" in short_name or "fable" in game_name

    def settings(self) -> list[Any]:
        return [
            mobase.PluginSetting(
                "fablex_cli_path",
                "Optional explicit path to the fablex CLI binary",
                "",
            ),
            mobase.PluginSetting(
                "cli_timeout_seconds",
                "Timeout in seconds when running fablex check --json",
                15,
            ),
            mobase.PluginSetting(
                "include_warnings",
                "Surface warning-severity diagnostics in MO2 Problems",
                True,
            ),
            mobase.PluginSetting(
                "include_info",
                "Surface info-severity diagnostics (such as LWW FX-E205) in MO2 Problems",
                False,
            ),
            mobase.PluginSetting(
                "show_content_rating",
                "List mods whose manifest declares content_rating 'mature' as an info entry "
                "(information only; nothing is filtered)",
                False,
            ),
            mobase.PluginSetting(
                "show_trust_levels",
                "List mods that run native DLLs or Lua with game memory access (requires_ids)",
                True,
            ),
            mobase.PluginSetting(
                "run_install_doctor",
                "Run 'fablex doctor' to check the FableExt install itself (proxy DLL, runtime files, game version)",
                True,
            ),
            mobase.PluginSetting(
                "max_crash_reports",
                "Maximum number of recent crash_report_*.zip bundles to surface",
                5,
            ),
        ]

    def _get_setting(self, key: str, default: Any) -> Any:
        if self._organizer is None or not hasattr(self._organizer, "pluginSetting"):
            return default
        val = self._organizer.pluginSetting(self.name(), key)
        return default if val is None else val

    def _get_bool_setting(self, key: str, default: bool) -> bool:
        val = self._get_setting(key, default)
        return val if isinstance(val, bool) else default

    def _get_int_setting(self, key: str, default: int, *, minimum: int = 1) -> int:
        val = self._get_setting(key, default)
        if isinstance(val, int) and not isinstance(val, bool) and val >= minimum:
            return val
        return default

    def _resolve_paths(self) -> tuple[Path | None, Path | None, Path | None]:
        """Return ``(game_dir, mods_dir, overwrite_dir)`` from the MO2 organizer."""
        if self._organizer is None:
            return (None, None, None)

        overwrite_dir: Path | None = None
        if hasattr(self._organizer, "overwritePath"):
            raw_ow = str(self._organizer.overwritePath()).strip()
            if raw_ow:
                overwrite_dir = Path(raw_ow)

        game_dir: Path | None = None
        mods_dir: Path | None = None
        managed = self._organizer.managedGame() if hasattr(self._organizer, "managedGame") else None
        if managed is not None:
            if hasattr(managed, "gameDirectory"):
                gd = managed.gameDirectory()
                if gd is not None:
                    raw_gd = str(gd.absolutePath()).strip()
                    if raw_gd and raw_gd != ".":
                        game_dir = Path(raw_gd)
            if hasattr(managed, "dataDirectory"):
                dd = managed.dataDirectory()
                if dd is not None:
                    raw_dd = str(dd.absolutePath()).strip()
                    if raw_dd:
                        mods_dir = Path(raw_dd)

        if mods_dir is None and game_dir is not None:
            mods_dir = game_dir / "FableExtMods"

        return (game_dir, mods_dir, overwrite_dir)

    def _find_fablex_binary(self, game_dir: Path | None, mods_dir: Path | None) -> Path | None:
        # Security boundary: never auto-execute binaries from mod-writable folders
        # (`FableExtMods/_bin` or `<game_dir>`) because a downloaded mod could drop
        # a spoofed `fablex.exe` there. Match `vortex-extension/lib/check.js`: resolve
        # only the explicit plugin setting, `FABLEX_BIN`, or `PATH`.
        _ = (game_dir, mods_dir)
        explicit = str(self._get_setting("fablex_cli_path", "")).strip()
        if explicit:
            candidate = Path(explicit)
            if candidate.is_file():
                return candidate

        env_bin = os.environ.get("FABLEX_BIN", "").strip()
        if env_bin:
            candidate = Path(env_bin)
            if candidate.is_file():
                return candidate

        exe_names = ("fablex.exe", "fablex") if sys.platform == "win32" else ("fablex", "fablex.exe")
        for exe_name in exe_names:
            found = shutil.which(exe_name)
            if found:
                return Path(found)

        return None

    def _collect_crash_report_problems(
        self,
        mods_dir: Path | None,
        overwrite_dir: Path | None,
    ) -> list[_DiagnoseProblem]:
        max_reports = self._get_int_setting("max_crash_reports", 5, minimum=1)
        crash_dirs: list[Path] = []
        if overwrite_dir is not None:
            crash_dirs.append(overwrite_dir / "_runtime" / "crash_reports")
        if mods_dir is not None:
            crash_dirs.append(mods_dir / "_runtime" / "crash_reports")

        grouped_by_name: dict[str, list[Path]] = {}
        for cdir in crash_dirs:
            if not cdir.is_dir():
                continue
            try:
                candidates = list(cdir.glob("crash_report_*.zip"))
            except OSError:
                continue
            for zip_path in candidates:
                if zip_path.is_file():
                    grouped_by_name.setdefault(zip_path.name, []).append(zip_path)

        if not grouped_by_name:
            return []

        def _sort_key(item: tuple[str, list[Path]]) -> tuple[float, str]:
            name, paths = item
            mtime = 0.0
            for p in paths:
                try:
                    mtime = max(mtime, p.stat().st_mtime)
                except OSError:
                    continue
            return (mtime, name)

        ordered = sorted(grouped_by_name.items(), key=_sort_key, reverse=True)[:max_reports]
        problems: list[_DiagnoseProblem] = []
        for zip_name, paths in ordered:
            problems.append(self._inspect_crash_zip(zip_name, paths))
        return problems

    @staticmethod
    def _inspect_crash_zip(zip_name: str, paths: list[Path]) -> _DiagnoseProblem:
        primary = paths[0]
        attribution: dict[str, Any] = {}
        causal: dict[str, Any] | None = None
        parse_note = ""

        try:
            with zipfile.ZipFile(primary, "r") as zf:
                names = zf.namelist()
                attr_entry = next(
                    (
                        n
                        for n in names
                        if Path(n.replace("\\", "/")).name.lower() == "attribution.json"
                    ),
                    None,
                )
                if attr_entry is not None:
                    # A hostile or corrupt zip could claim a huge entry: read at most 1 MiB.
                    with zf.open(attr_entry) as fh:
                        raw = fh.read(_MAX_ATTRIBUTION_BYTES).decode("utf-8", errors="replace")
                    parsed = json.loads(raw)
                    if isinstance(parsed, dict):
                        attribution = parsed

                causal_entry = next(
                    (
                        n
                        for n in names
                        if Path(n.replace("\\", "/")).name.lower() == "causal.json"
                    ),
                    None,
                )
                if causal_entry is not None:
                    with zf.open(causal_entry) as fh:
                        raw_causal = fh.read(_MAX_ATTRIBUTION_BYTES).decode("utf-8", errors="replace")
                    parsed_causal = json.loads(raw_causal)
                    if isinstance(parsed_causal, dict):
                        causal = parsed_causal
        except (OSError, zipfile.BadZipFile, json.JSONDecodeError) as exc:
            parse_note = f"Could not inspect bundle details: {exc}"

        # The runtime writes ``error_code``; older bundles and tests use ``code``.
        code = str(attribution.get("error_code") or attribution.get("code") or "FX-E405")
        # FableExt writes ``mod_id``; Sledgehammer's crashwatch writes ``owner`` (F-53).
        mod_id = str(attribution.get("mod_id") or attribution.get("owner") or "").strip()
        if mod_id.lower() == "unknown":
            mod_id = ""
        mods = attribution.get("mods")
        mods_list = [str(m) for m in mods] if isinstance(mods, list) else ([mod_id] if mod_id else [])
        callback_site = str(
            attribution.get("callback_site") or attribution.get("site") or ""
        ).strip()
        exc_code = str(attribution.get("exception_code") or "").strip()
        what = str(attribution.get("what") or "").strip()
        why = str(attribution.get("why") or "").strip()
        how_to_fix = str(attribution.get("how_to_fix") or "").strip()

        causal_suspects: list[dict[str, Any]] = []
        causal_note = ""
        if isinstance(causal, dict):
            raw_suspects = causal.get("suspects")
            if isinstance(raw_suspects, list):
                causal_suspects = [s for s in raw_suspects if isinstance(s, dict)]
            raw_note = causal.get("note")
            if isinstance(raw_note, str) and raw_note.strip():
                causal_note = raw_note.strip()

        top_suspect = str(causal_suspects[0].get("mod_id") or "").strip() if causal_suspects else ""
        target_label = (
            mod_id
            or (", ".join(mods_list) if mods_list else "")
            or top_suspect
            or "unknown mod"
        )
        short_desc = f"[{code}] Recent FableExt crash report ({target_label}): {zip_name}"

        details: list[str] = [
            f"Crash bundle: {zip_name}",
            f"Location(s): {', '.join(str(p) for p in paths)}",
            f"Diagnostic code: {code}",
        ]
        if mods_list:
            details.append(f"Attributed mod(s): {', '.join(mods_list)}")
        if callback_site:
            details.append(f"Callback site: {callback_site}")
        if exc_code:
            details.append(f"Exception code: {exc_code}")
        if causal is not None:
            if causal_suspects:
                details.append("Causal suspects:")
                for idx, suspect in enumerate(causal_suspects, start=1):
                    s_mod = str(suspect.get("mod_id") or "unknown").strip()
                    s_link = str(suspect.get("link") or "unknown").strip()
                    s_boundary = str(suspect.get("boundary") or "").strip()
                    s_site = str(suspect.get("site") or "").strip()
                    s_age_us = suspect.get("age_us")
                    reason_parts: list[str] = []
                    if s_boundary and s_site:
                        reason_parts.append(f"{s_boundary} at {s_site}")
                    elif s_boundary:
                        reason_parts.append(s_boundary)
                    elif s_site:
                        reason_parts.append(s_site)
                    if isinstance(s_age_us, (int, float)) and s_age_us > 0:
                        reason_parts.append(f"{s_age_us / 1000.0:.1f} ms before crash")
                    reason = f" ({', '.join(reason_parts)})" if reason_parts else ""
                    details.append(f"  {idx}. {s_mod} — {s_link}{reason}")
            else:
                details.append(
                    f"Causal summary: {causal_note or 'No mod was active near this crash.'}"
                )
        if what:
            details.append(f"What happened: {what}")
        if why:
            details.append(f"Why: {why}")
        if how_to_fix:
            details.append(f"How to fix: {how_to_fix}")
        else:
            details.append(
                f"How to fix: Inspect or share {zip_name}, and disable/update '{target_label}'."
            )
        if parse_note:
            details.append(parse_note)

        return _DiagnoseProblem(
            short_desc=short_desc,
            full_desc="\n".join(details),
            crash_paths=paths,
        )

    def _collect_cli_problems(
        self,
        game_dir: Path | None,
        mods_dir: Path | None,
        overwrite_dir: Path | None,
    ) -> list[_DiagnoseProblem]:
        cli_bin = self._find_fablex_binary(game_dir, mods_dir)
        if cli_bin is None:
            last_boot = self._read_last_boot(mods_dir, overwrite_dir)
            if last_boot is not None:
                return self.last_boot_problems(last_boot)
            return [
                _DiagnoseProblem(
                    short_desc="FableExt CLI ('fablex') not found — preflight checks disabled",
                    full_desc=(
                        "What failed: Could not locate the 'fablex' CLI executable.\n"
                        "Searched: the 'fablex_cli_path' setting, FABLEX_BIN and PATH\n"
                        "Why: MO2 uses 'fablex check --json' to detect .bxml patch conflicts, "
                        "manifest errors, missing RPG domains, and dependency cycles before launch.\n"
                        "How to fix: Start the game once, and this list shows what FableExt "
                        "reported. To check before a start, set 'fablex_cli_path' in the FableExt "
                        "Diagnostics settings, or add fablex to PATH."
                    ),
                )
            ]

        if mods_dir is None or not mods_dir.is_dir():
            return []

        cmd: list[str] = [str(cli_bin), "check", str(mods_dir), "--json"]
        load_order_candidates = []
        if overwrite_dir is not None:
            load_order_candidates.append(overwrite_dir / "fablex_load_order.json")
        load_order_candidates.append(mods_dir / "fablex_load_order.json")
        for lo_path in load_order_candidates:
            if lo_path.is_file():
                cmd.extend(["--load-order", str(lo_path)])
                break

        timeout_s = float(self._get_int_setting("cli_timeout_seconds", 15, minimum=1))
        try:
            proc = subprocess.run(
                cmd,
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                timeout=timeout_s,
                check=False,
            )
        except subprocess.TimeoutExpired:
            return [
                _DiagnoseProblem(
                    short_desc=f"fablex check --json timed out after {int(timeout_s)}s",
                    full_desc=(
                        f"Command timed out: {' '.join(cmd)}\n"
                        "Increase 'cli_timeout_seconds' in FableExt Diagnostics settings "
                        "or run 'fablex check' manually to inspect the hang."
                    ),
                )
            ]
        except OSError as exc:
            return [
                _DiagnoseProblem(
                    short_desc=f"Failed to execute fablex CLI: {exc}",
                    full_desc=(
                        f"Command: {' '.join(cmd)}\n"
                        f"OS error: {exc}\n"
                        "Verify that the fablex binary is executable and matches your OS."
                    ),
                )
            ]

        stdout_text = (proc.stdout or "").strip()
        stderr_text = (proc.stderr or "").strip()
        try:
            payload = json.loads(stdout_text)
        except json.JSONDecodeError as exc:
            snippet = stdout_text[:400] if stdout_text else stderr_text[:400]
            return [
                _DiagnoseProblem(
                    short_desc=f"fablex check returned malformed JSON (exit {proc.returncode})",
                    full_desc=(
                        f"Command: {' '.join(cmd)}\n"
                        f"Exit code: {proc.returncode}\n"
                        f"JSON parse error: {exc}\n"
                        f"Output snippet: {snippet or '<empty>'}"
                    ),
                )
            ]

        if not isinstance(payload, dict):
            return [
                _DiagnoseProblem(
                    short_desc="fablex check returned non-object JSON payload",
                    full_desc=f"Expected a JSON object from {' '.join(cmd)}, got {type(payload).__name__}.",
                )
            ]

        include_warnings = self._get_bool_setting("include_warnings", True)
        include_info = self._get_bool_setting("include_info", False)
        allowed_severities = {"error"}
        if include_warnings:
            allowed_severities.add("warning")
        if include_info:
            allowed_severities.add("info")

        problems: list[_DiagnoseProblem] = self.switched_off_problems(payload)
        raw_diags = payload.get("diagnostics", [])
        if isinstance(raw_diags, list):
            for diag in raw_diags:
                if not isinstance(diag, dict):
                    continue
                severity = str(diag.get("severity") or "error").lower()
                if severity not in allowed_severities:
                    continue
                problems.append(self._format_cli_diagnostic(diag))

        mature = self.mature_mods(payload)
        if mature and self._get_bool_setting("show_content_rating", False):
            problems.append(
                _DiagnoseProblem(
                    short_desc=f"Content rating mature: {', '.join(mature)}",
                    full_desc=(
                        "These mods declare content_rating 'mature' in manifest.json.\n"
                        f"Mods: {', '.join(mature)}\n"
                        "This is information only. FableExt does not block, hide or reorder them. "
                        "Turn off 'show_content_rating' in the FableExt Diagnostics settings "
                        "to hide this entry."
                    ),
                )
            )

        if self._get_bool_setting("show_trust_levels", True):
            grouped = self.trust_levels(payload)
            native_mods = grouped["native"]
            mem_mods = grouped["game_memory_access"]
            if native_mods or mem_mods:
                summary_parts: list[str] = []
                detail_lines = [
                    "FableExt mod trust levels (information only):",
                ]
                if native_mods:
                    summary_parts.append(f"native: {', '.join(native_mods)}")
                    detail_lines.append(
                        f"- native (same access as the game): {', '.join(native_mods)}"
                    )
                if mem_mods:
                    summary_parts.append(f"game memory access: {', '.join(mem_mods)}")
                    detail_lines.append(
                        f"- game memory access (Lua with requires_ids): {', '.join(mem_mods)}"
                    )
                if grouped["sandboxed"]:
                    detail_lines.append(
                        f"- sandboxed: {', '.join(grouped['sandboxed'])}"
                    )
                detail_lines.append(
                    "Turn off 'show_trust_levels' in the FableExt Diagnostics settings to hide this entry."
                )
                problems.append(
                    _DiagnoseProblem(
                        short_desc=f"Mod trust levels ({'; '.join(summary_parts)})",
                        full_desc="\n".join(detail_lines),
                    )
                )

        if proc.returncode != 0 and not problems:
            problems.append(
                _DiagnoseProblem(
                    short_desc=f"fablex check failed with exit code {proc.returncode}",
                    full_desc=(
                        f"Command: {' '.join(cmd)}\n"
                        f"Exit code: {proc.returncode}\n"
                        f"Stderr: {stderr_text[:600] or '<empty>'}"
                    ),
                )
            )

        return problems

    def _collect_doctor_problems(self, game_dir: Path | None, mods_dir: Path | None) -> list[_DiagnoseProblem]:
        """Run ``fablex doctor --json`` for the install itself (never the mods: MO2 checks those).

        Stays silent when the CLI is missing, too old to have ``doctor``, or fails: the
        ``fablex check`` problems already report a broken CLI.
        """
        if game_dir is None or not self._get_bool_setting("run_install_doctor", True):
            return []
        cli_bin = self._find_fablex_binary(game_dir, mods_dir)
        if cli_bin is None:
            return []
        cmd: list[str] = [str(cli_bin), "doctor", "--json", "--mod-manager", "mo2", "--game-dir", str(game_dir)]
        timeout_s = float(self._get_int_setting("cli_timeout_seconds", 15, minimum=1))
        try:
            proc = subprocess.run(
                cmd,
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                timeout=timeout_s,
                check=False,
            )
            payload = json.loads((proc.stdout or "").strip())
        except (subprocess.TimeoutExpired, OSError, json.JSONDecodeError) as exc:
            _LOG.info("fablex doctor unavailable: %s", exc)
            return []
        return self.doctor_problems_from_report(payload)

    @staticmethod
    def doctor_problems_from_report(payload: Any) -> list[_DiagnoseProblem]:
        """Turn a ``fablex doctor --json`` report into MO2 problems (fail and warn only)."""
        if not isinstance(payload, dict) or not isinstance(payload.get("checks"), list):
            return []
        problems: list[_DiagnoseProblem] = []
        for check in payload["checks"]:
            if not isinstance(check, dict) or check.get("status") not in ("fail", "warn"):
                continue
            title = str(check.get("title") or "FableExt install problem")
            status = "Problem" if check.get("status") == "fail" else "Warning"
            details = [str(d) for d in check.get("details") or []]
            fixes = [str(f) for f in check.get("fix") or []]
            codes = [str(c) for c in check.get("codes") or []]
            lines = [f"{status}: {title}"]
            lines.extend(details)
            if fixes:
                lines.append("How to fix:")
                lines.extend(f"  {i}. {f}" for i, f in enumerate(fixes, 1))
            if codes:
                lines.append(f"More: fablex explain {' / '.join(codes)}")
            problems.append(
                _DiagnoseProblem(short_desc=f"FableExt install: {title}", full_desc="\n".join(lines))
            )
        return problems

    @staticmethod
    def _read_last_boot(mods_dir: Path | None, overwrite_dir: Path | None) -> dict[str, Any] | None:
        """The newest ``_runtime/logs/last_boot.json``: MO2 puts it in Overwrite."""
        newest: tuple[float, dict[str, Any]] | None = None
        for root in (overwrite_dir, mods_dir):
            if root is None:
                continue
            path = root / "_runtime" / "logs" / "last_boot.json"
            try:
                written = path.stat().st_mtime
                record = json.loads(path.read_text(encoding="utf-8", errors="replace"))
            except (OSError, ValueError):
                continue
            if isinstance(record, dict) and (newest is None or written > newest[0]):
                newest = (written, record)
        return newest[1] if newest else None

    @staticmethod
    def last_boot_problems(record: dict[str, Any]) -> list[_DiagnoseProblem]:
        """The mods that an error kept off at the last game start, from ``last_boot.json``."""
        disabled = record.get("disabled_mods")
        if not isinstance(disabled, dict) or not disabled:
            return []
        reasons = record.get("disabled_reasons")
        if not isinstance(reasons, dict):
            reasons = {}
        lines = ["FableExt kept these mods off at the last game start:"]
        for mod_id, codes in sorted(disabled.items()):
            code = ", ".join(str(c) for c in codes) if isinstance(codes, list) else ""
            reason = str(reasons.get(mod_id) or "see the FableExt log")
            lines.append(f"- {mod_id}: {reason}" + (f" ({code})" if code else ""))
        return [
            _DiagnoseProblem(
                short_desc=f"Off at the last game start: {', '.join(sorted(disabled))}",
                full_desc="\n".join(lines),
            )
        ]

    @staticmethod
    def switched_off_problems(payload: dict[str, Any]) -> list[_DiagnoseProblem]:
        """The mods that will not load, from ``switched_off`` in ``fablex check --json``."""
        raw = payload.get("switched_off")
        if not isinstance(raw, dict) or not raw:
            return []
        lines = ["These mods will be off when the game starts:"]
        for mod_id, off in sorted(raw.items()):
            if not isinstance(off, dict):
                continue
            kept = f" '{off['kept']}' stays on." if off.get("kept") else ""
            code = f" ({off['code']})" if off.get("code") else ""
            lines.append(f"- {mod_id}: {off.get('reason') or ''}{kept}{code}")
        return [
            _DiagnoseProblem(
                short_desc=f"Will be off when the game starts: {', '.join(sorted(raw))}",
                full_desc="\n".join(lines),
            )
        ]

    @staticmethod
    def mature_mods(payload: dict[str, Any]) -> list[str]:
        """Mods rated ``mature`` in a ``fablex check --json`` report, sorted."""
        raw = payload.get("content_ratings")
        if not isinstance(raw, dict):
            return []
        return sorted(str(mod) for mod, rating in raw.items() if rating == "mature")

    @staticmethod
    def trust_levels(payload: dict[str, Any]) -> dict[str, list[str]]:
        """Group mods by trust level from ``fablex check --json`` (``native``, ``game_memory_access``, ``sandboxed``)."""
        grouped: dict[str, list[str]] = {
            "native": [],
            "game_memory_access": [],
            "sandboxed": [],
        }
        raw = payload.get("trust_levels")
        if not isinstance(raw, dict):
            return grouped
        for mod, level in sorted(raw.items()):
            lvl = str(level)
            if lvl in grouped:
                grouped[lvl].append(str(mod))
        return grouped

    @staticmethod
    def _format_cli_diagnostic(diag: dict[str, Any]) -> _DiagnoseProblem:
        code = str(diag.get("code") or "FX-E000")
        severity = str(diag.get("severity") or "error")
        what = str(diag.get("what") or "Unspecified diagnostic")
        why = str(diag.get("why") or "")
        how_to_fix = str(diag.get("how_to_fix") or "")
        location = diag.get("location")
        raw_mods = diag.get("mods")
        mods_list = [str(m) for m in raw_mods] if isinstance(raw_mods, list) else []
        mods_str = ", ".join(mods_list) if mods_list else "none"

        short_desc = f"[{code}] {what}"
        if mods_list:
            short_desc = f"[{code}] ({mods_str}) {what}"

        lines = [
            f"Code: {code} ({severity})",
            f"What failed: {what}",
            f"Mod(s) involved: {mods_str}",
        ]
        if why:
            lines.append(f"Why: {why}")
        if how_to_fix:
            lines.append(f"How to fix: {how_to_fix}")
        if isinstance(location, str) and location.strip():
            lines.append(f"Location: {location.strip()}")

        return _DiagnoseProblem(short_desc=short_desc, full_desc="\n".join(lines))

    def activeProblems(self) -> list[int]:
        """Scan crash reports and invoke ``fablex check --json``, returning active keys."""
        game_dir, mods_dir, overwrite_dir = self._resolve_paths()
        collected: list[_DiagnoseProblem] = []
        collected.extend(self._collect_doctor_problems(game_dir, mods_dir))
        collected.extend(self._collect_cli_problems(game_dir, mods_dir, overwrite_dir))
        collected.extend(self._collect_crash_report_problems(mods_dir, overwrite_dir))

        self._problems = {idx + 1: problem for idx, problem in enumerate(collected)}
        return list(self._problems.keys())

    def shortDescription(self, key: int) -> str:
        problem = self._problems.get(key)
        return problem.short_desc if problem is not None else ""

    def fullDescription(self, key: int) -> str:
        problem = self._problems.get(key)
        return problem.full_desc if problem is not None else ""

    def hasGuidedFix(self, key: int) -> bool:
        problem = self._problems.get(key)
        return problem.has_guided_fix if problem is not None else False

    def startGuidedFix(self, key: int) -> None:
        """Archive acknowledged crash report bundles so they no longer trigger warnings."""
        problem = self._problems.get(key)
        if problem is None or not problem.has_guided_fix:
            return

        for crash_zip in problem.crash_paths:
            if not crash_zip.is_file():
                continue
            ack_dir = crash_zip.parent / "acknowledged"
            try:
                ack_dir.mkdir(parents=True, exist_ok=True)
                shutil.move(str(crash_zip), str(ack_dir / crash_zip.name))
            except OSError as exc:
                _LOG.warning("Failed to archive crash report %s: %s", crash_zip, exc)

        self._invalidate()
        self.invalidate()


def createPlugin() -> mobase.IPlugin:
    """MO2 plugin entrypoint returning the FableExt diagnostic plugin."""
    return FablexDiagnose()
