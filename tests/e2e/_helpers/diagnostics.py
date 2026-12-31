"""Locked ``FX-E*`` diagnostic catalog and ``fablex check --json`` envelope assertions."""

from __future__ import annotations

import re
from collections.abc import Mapping, Sequence
from typing import Any

LOCKED_FX_ERROR_CODES: tuple[str, ...] = (
    # FX-E1xx (Manifest, Schema & Load Order)
    "FX-E101",
    "FX-E102",
    "FX-E103",
    "FX-E104",
    "FX-E108",
    "FX-E109",
    "FX-E110",
    "FX-E111",
    "FX-E112",
    "FX-E113",
    "FX-E114",
    "FX-E115",
    "FX-E116",
    "FX-E117",
    # FX-E2xx (VFS & Patch Conflicts)
    "FX-E201",
    "FX-E202",
    "FX-E203",
    "FX-E205",
    "FX-E209",
    "FX-E210",
    "FX-E214",
    "FX-E215",
    "FX-E216",
    "FX-W219",
    # FX-E22x-E23x (mesh lint)
    "FX-E220",
    "FX-E221",
    "FX-E222",
    "FX-E223",
    "FX-E224",
    "FX-E225",
    "FX-E226",
    "FX-E227",
    "FX-E228",
    "FX-E229",
    "FX-E230",
    "FX-E231",
    "FX-E232",
    "FX-E233",
    "FX-E234",
    "FX-E235",
    "FX-E236",
    # FX-?24x (new items and new files)
    "FX-E240",
    "FX-E241",
    "FX-E242",
    "FX-W243",
    "FX-W244",
    # FX-E3xx (Engine Bridge & DX12 Overlay)
    "FX-E302",
    "FX-E303",
    "FX-E304",
    "FX-E305",
    "FX-E310",
    "FX-E312",
    # FX-E4xx (Runtime Sandbox, SEH & Rollback)
    "FX-E401",
    "FX-E402",
    "FX-E404",
    "FX-E405",
    "FX-E406",
    "FX-W406",
    "FX-E407",
    "FX-W415",
    # FX-?6xx (Character Registries; the letter is the default severity)
    "FX-E601",
    "FX-E602",
    "FX-E603",
    "FX-W604",
    "FX-W610",
    "FX-E611",
    "FX-W612",
    "FX-I613",
)

SPEC_LOCKED_CODES: frozenset[str] = frozenset(
    {
        "FX-E104",
        "FX-E108",
        "FX-E112",
        "FX-E209",
        "FX-E210",
        "FX-E214",
        "FX-E215",
        "FX-E216",
        "FX-E302",
        "FX-E310",
        "FX-E401",
        "FX-E402",
        "FX-E405",
    }
)

ALL_CATALOG_CODES: frozenset[str] = frozenset(LOCKED_FX_ERROR_CODES)

MANDATORY_DIAG_FIELDS: tuple[str, ...] = (
    "code",
    "severity",
    "what",
    "mods",
    "why",
    "how_to_fix",
)

VALID_SEVERITIES: frozenset[str] = frozenset({"error", "warning", "info"})

_CODE_RE = re.compile(r"\AFX-(?:[EWI][1-4][0-9]{2}|[EWI]6[0-9]{2})\Z")


def _is_exact_int(value: Any) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def validate_diagnostic(diag: Mapping[str, Any]) -> list[str]:
    """Validate a single diagnostic dict against all 6 mandatory locked fields."""
    errors: list[str] = []
    if not isinstance(diag, Mapping):
        return [f"Diagnostic must be a mapping, got {type(diag).__name__}"]

    for field_name in MANDATORY_DIAG_FIELDS:
        if field_name not in diag:
            errors.append(f"Missing mandatory diagnostic field {field_name!r}")

    code = diag.get("code")
    if not isinstance(code, str) or not _CODE_RE.match(code):
        errors.append(f"Invalid diagnostic code {code!r} (expected ^FX-E[1-4][0-9]{{2}}$ or ^FX-[EWI]6[0-9]{{2}}$)")

    severity = diag.get("severity")
    if not isinstance(severity, str) or severity not in VALID_SEVERITIES:
        errors.append(
            f"Invalid diagnostic severity {severity!r} (expected one of {sorted(VALID_SEVERITIES)})"
        )

    for text_field in ("what", "why", "how_to_fix"):
        val = diag.get(text_field)
        if not isinstance(val, str) or not val.strip():
            errors.append(f"Diagnostic field {text_field!r} must be a non-empty string")

    mods = diag.get("mods")
    if not isinstance(mods, list):
        errors.append(f"Diagnostic field 'mods' must be a list[str], got {type(mods).__name__}")
    else:
        for idx, mod_entry in enumerate(mods):
            if not isinstance(mod_entry, str) or not mod_entry.strip():
                errors.append(
                    f"Diagnostic field 'mods[{idx}]' must be a non-empty string, got {mod_entry!r}"
                )

    if "location" in diag and diag["location"] is not None and not isinstance(diag["location"], str):
        errors.append(
            f"Optional field 'location' must be str or None, got {type(diag['location']).__name__}"
        )

    return errors


def assert_diagnostic_shape(diag: Mapping[str, Any]) -> None:
    """Assert a single diagnostic conforms to the locked 6-field contract."""
    errors = validate_diagnostic(diag)
    if errors:
        msg = f"Invalid diagnostic shape: {'; '.join(errors)} | diag={diag!r}"
        raise AssertionError(msg)


def validate_check_envelope(
    payload: Mapping[str, Any], *, strict: bool = False
) -> list[str]:
    """Validate the locked ``fablex check --json`` response envelope."""
    errors: list[str] = []
    if not isinstance(payload, Mapping):
        return [f"Envelope must be a JSON object, got {type(payload).__name__}"]

    sv = payload.get("schema_version")
    if not _is_exact_int(sv) or sv != 1:
        errors.append(f"Envelope schema_version must be integer 1, got {sv!r}")

    ok = payload.get("ok")
    if not isinstance(ok, bool):
        errors.append(f"Envelope 'ok' must be bool, got {ok!r}")

    load_order = payload.get("load_order")
    if not isinstance(load_order, list):
        errors.append(f"Envelope 'load_order' must be list, got {type(load_order).__name__}")

    diags = payload.get("diagnostics")
    if not isinstance(diags, list):
        errors.append(f"Envelope 'diagnostics' must be list, got {type(diags).__name__}")
        diags = []

    counts = {"error": 0, "warning": 0, "info": 0}
    for idx, diag in enumerate(diags):
        if not isinstance(diag, Mapping):
            errors.append(f"diagnostics[{idx}] is not an object")
            continue
        for err in validate_diagnostic(diag):
            errors.append(f"diagnostics[{idx}]: {err}")
        sev = diag.get("severity")
        if sev in counts:
            counts[sev] += 1

    summary = payload.get("summary")
    if not isinstance(summary, Mapping):
        errors.append(f"Envelope 'summary' must be object, got {type(summary).__name__}")
    else:
        for sum_key, sev_key in (("errors", "error"), ("warnings", "warning"), ("info", "info")):
            val = summary.get(sum_key)
            if not _is_exact_int(val):
                errors.append(f"summary.{sum_key} must be int, got {val!r}")
            elif val != counts[sev_key]:
                errors.append(
                    f"summary.{sum_key}={val} disagrees with diagnostics count {counts[sev_key]}"
                )

    if isinstance(ok, bool):
        # Disallow ok=True whenever errors>0, and always require ok=True when errors==0 and warnings==0.
        # In strict mode when errors==0 and warnings>0, CLI may set ok=False or keep ok=True while exiting non-zero.
        if counts["error"] > 0 and ok:
            errors.append(f"Envelope ok=True despite {counts['error']} error-severity diagnostic(s)")
        elif counts["error"] == 0 and counts["warning"] == 0 and not ok:
            errors.append("Envelope ok=False despite 0 errors and 0 warnings")
        elif not strict and counts["error"] == 0 and not ok:
            errors.append(
                f"Envelope ok={ok} disagrees with summary.errors={counts['error']}"
            )

    return errors


def assert_check_envelope(payload: Mapping[str, Any], *, strict: bool = False) -> None:
    """Assert ``fablex check --json`` payload strictly conforms to contract."""
    errors = validate_check_envelope(payload, strict=strict)
    if errors:
        details = "\n  - ".join(errors)
        msg = f"Invalid fablex check --json envelope:\n  - {details}\nPayload: {payload!r}"
        raise AssertionError(msg)


def find_diagnostics(
    payload: Mapping[str, Any],
    code: str,
    *,
    severity: str | None = None,
) -> list[dict[str, Any]]:
    """Return all diagnostics in ``payload`` matching ``code`` (and optional ``severity``)."""
    diags = payload.get("diagnostics", [])
    if not isinstance(diags, list):
        return []
    matches: list[dict[str, Any]] = []
    for diag in diags:
        if not isinstance(diag, dict):
            continue
        if diag.get("code") != code:
            continue
        if severity is not None and diag.get("severity") != severity:
            continue
        matches.append(diag)
    return matches


def assert_has_diagnostic(
    payload: Mapping[str, Any],
    code: str,
    *,
    severity: str | None = None,
    mods_include: Sequence[str] = (),
    mod_id: str | None = None,
) -> dict[str, Any]:
    """Assert at least one diagnostic with ``code`` (and optional severity/mods) exists."""
    required_mods = list(mods_include)
    if mod_id is not None and mod_id not in required_mods:
        required_mods.append(mod_id)

    matches = find_diagnostics(payload, code, severity=severity)
    if not matches:
        all_codes = [
            (d.get("code"), d.get("severity"), d.get("mods"))
            for d in payload.get("diagnostics", [])
            if isinstance(d, Mapping)
        ]
        msg = (
            f"Expected diagnostic code={code!r} severity={severity!r} not found. "
            f"Present diagnostics: {all_codes!r}"
        )
        raise AssertionError(msg)

    for match in matches:
        assert_diagnostic_shape(match)
        mods = set(match.get("mods", []))
        if all(req in mods for req in required_mods):
            return match

    # Also allow required mods to be distributed across multiple diagnostics with the same code
    combined_mods: set[str] = set()
    for match in matches:
        assert_diagnostic_shape(match)
        combined_mods.update(match.get("mods", []))
    if all(req in combined_mods for req in required_mods):
        return matches[0]

    msg = (
        f"Diagnostic {code!r} found ({len(matches)} match(es)), but required mods "
        f"{required_mods!r} not covered by {sorted(combined_mods)!r}. Matches: {matches!r}"
    )
    raise AssertionError(msg)


def assert_no_errors(payload: Mapping[str, Any]) -> None:
    """Assert ``fablex check --json`` payload is valid and has zero error diagnostics."""
    assert_check_envelope(payload)
    if not payload.get("ok") or payload["summary"]["errors"] != 0:
        msg = f"Expected zero errors in check report, got: {payload!r}"
        raise AssertionError(msg)


def extract_load_order_ids(payload: Mapping[str, Any]) -> list[str]:
    """Extract ordered ``mod_id`` strings from ``load_order`` (supports str or dict entries)."""
    raw_order = payload.get("load_order", [])
    assert isinstance(raw_order, list), f"Expected list for 'load_order', got {type(raw_order).__name__}"
    ids: list[str] = []
    for entry in raw_order:
        if isinstance(entry, str):
            ids.append(entry)
        elif isinstance(entry, Mapping) and isinstance(entry.get("mod_id"), str):
            ids.append(entry["mod_id"])
        else:
            raise TypeError(f"Unsupported load_order entry format: {entry!r}")
    return ids


def assert_no_rust_panic(result_or_stderr: Any, stdout: str = "") -> None:
    """Assert no Rust panic trace appears in stderr/stdout (accepts CmdResult or str)."""
    if hasattr(result_or_stderr, "stderr") and hasattr(result_or_stderr, "stdout"):
        stderr_text = str(result_or_stderr.stderr)
        stdout_text = str(result_or_stderr.stdout)
    else:
        stderr_text = str(result_or_stderr)
        stdout_text = stdout

    combined = f"{stderr_text}\n{stdout_text}"
    for needle in ("panicked at", "thread 'main' panicked", "RUST_BACKTRACE=1"):
        if needle in combined:
            msg = f"Unexpected Rust panic detected ({needle!r}) in output:\n{combined[:1500]}"
            raise AssertionError(msg)
