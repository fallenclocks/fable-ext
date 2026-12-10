"""Deterministic fixture builders for manifests, patches, load orders, ForzaTech containers, MO2 trees, and crash bundles."""

from __future__ import annotations

import io
import json
import sqlite3
import struct
import zipfile
import zlib
from collections.abc import Mapping, Sequence
from pathlib import Path
from typing import Any, Literal

from _helpers.cli_runner import run_fablex
from _helpers.schema_validator import resolve_schema_property


def _default_abi_version(schema: dict[str, Any] | None) -> str:
    """Inspect ``manifest.schema.json`` for 2-part vs 3-part ``abi_version`` pattern (BR-05)."""
    if schema is None:
        return "0.2"
    abi_prop = resolve_schema_property(schema, "abi_version")
    if isinstance(abi_prop, dict):
        pat = abi_prop.get("pattern")
        if isinstance(pat, str) and pat.count(r"\.") >= 2:
            return "0.2.0"
    return "0.2"


def make_unsupported_abi_version(
    schema: dict[str, Any] | None = None, *, major: int = 99
) -> str:
    """Return a syntactically valid but unsupported ``abi_version`` for ``FX-E108`` tests (BR-05)."""
    base = _default_abi_version(schema)
    if base.count(".") >= 2:
        return f"{major}.0.0"
    return f"{major}.0"


def adapt_required_domains(
    domains: Sequence[str],
    schema: dict[str, Any] | None = None,
    *,
    version_req: str = ">=0.1",
) -> list[str] | dict[str, str]:
    """Adapt ``required_domains`` to either list or map form per ``manifest.schema.json`` (BR-05)."""
    if schema is not None:
        prop = resolve_schema_property(schema, "required_domains")
        if isinstance(prop, dict):
            prop_type = prop.get("type")
            if prop_type == "object" or (isinstance(prop_type, list) and "object" in prop_type):
                return {d: version_req for d in domains}
    return list(domains)


def make_manifest(
    mod_id: str = "sample_mod",
    *,
    name: str | None = None,
    version: str = "1.0.0",
    abi_version: str | None = None,
    schema: dict[str, Any] | None = None,
    **overrides: Any,
) -> dict[str, Any]:
    """Construct a valid ``manifest.json`` payload conforming to ``schemas/manifest.schema.json``."""
    resolved_abi = abi_version if abi_version is not None else _default_abi_version(schema)
    doc: dict[str, Any] = {
        "schema_version": 1,
        "mod_id": mod_id,
        "name": name if name is not None else mod_id.replace("_", " ").title(),
        "version": version,
        "abi_version": resolved_abi,
    }
    doc.update(overrides)
    return doc


def make_patch_op(
    op: str = "multiply",
    path: str = "Items/Weapon[@id='sword_iron']/@base_damage",
    *,
    value: Any = 1.2,
    include_value: bool = True,
    **overrides: Any,
) -> dict[str, Any]:
    """Construct a single keyed-path patch operation dict."""
    entry: dict[str, Any] = {"op": op, "path": path}
    if include_value and op not in ("remove", "clamp"):
        entry["value"] = value
    elif op == "clamp" and "min" not in overrides and "max" not in overrides:
        entry["min"] = 0
        entry["max"] = 100
    entry.update(overrides)
    return entry


def make_patch(
    target: str = "Media/Data/Items.bxml",
    operations: list[dict[str, Any]] | None = None,
    **overrides: Any,
) -> dict[str, Any]:
    """Construct a ``*.patch.json`` payload conforming to ``schemas/patch.schema.json``."""
    ops = operations if operations is not None else [make_patch_op()]
    doc: dict[str, Any] = {
        "schema_version": 1,
        "target": target,
        "operations": ops,
    }
    doc.update(overrides)
    return doc


def make_load_order(
    mods: list[dict[str, Any]] | None = None,
    *,
    generated_by: str = "mo2",
    generated_at: str = "2026-12-09T20:00:00Z",
    profile: str | None = "Default",
    **overrides: Any,
) -> dict[str, Any]:
    """Construct a ``fablex_load_order.json`` payload conforming to ``schemas/load_order.schema.json``."""
    doc: dict[str, Any] = {
        "schema_version": 1,
        "generated_by": generated_by,
        "generated_at": generated_at,
        "mods": mods if mods is not None else [],
    }
    if profile is not None:
        doc["profile"] = profile
    doc.update(overrides)
    return doc


def write_mod(
    mods_dir: Path,
    mod_id: str,
    *,
    manifest: dict[str, Any] | None = None,
    manifest_raw: str | None = None,
    config_defaults: str | None = "[general]\nenabled = true\n",
    patches: Mapping[str, dict[str, Any] | str] | None = None,
    scripts: Mapping[str, str] | None = None,
    assets: Mapping[str, bytes] | None = None,
) -> Path:
    """Write a complete mod directory under ``mods_dir / mod_id``."""
    mod_dir = mods_dir / mod_id
    mod_dir.mkdir(parents=True, exist_ok=True)

    if manifest_raw is not None:
        (mod_dir / "manifest.json").write_text(manifest_raw, encoding="utf-8")
    else:
        mf = manifest if manifest is not None else make_manifest(mod_id)
        (mod_dir / "manifest.json").write_text(
            json.dumps(mf, indent=2) + "\n", encoding="utf-8"
        )

    if config_defaults is not None:
        (mod_dir / "config.defaults.toml").write_text(config_defaults, encoding="utf-8")

    if patches:
        patches_dir = mod_dir / "patches"
        patches_dir.mkdir(parents=True, exist_ok=True)
        for rel_name, content in patches.items():
            target = patches_dir / rel_name
            target.parent.mkdir(parents=True, exist_ok=True)
            if isinstance(content, str):
                target.write_text(content, encoding="utf-8")
            else:
                target.write_text(json.dumps(content, indent=2) + "\n", encoding="utf-8")

    if scripts:
        scripts_dir = mod_dir / "scripts"
        scripts_dir.mkdir(parents=True, exist_ok=True)
        for rel_name, src in scripts.items():
            target = scripts_dir / rel_name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(src, encoding="utf-8")

    if assets:
        assets_dir = mod_dir / "assets"
        assets_dir.mkdir(parents=True, exist_ok=True)
        for rel_name, raw in assets.items():
            target = assets_dir / rel_name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(raw)

    return mod_dir


def make_lua_script(
    kind: Literal["valid", "syntax_error", "sandbox_escape", "infinite_loop", "memory_bomb"],
) -> str:
    """Return a deterministic Lua 5.4 script fixture for the requested scenario."""
    if kind == "valid":
        return (
            "-- Valid Lua 5.4 script exercising const attributes and integer division\n"
            "local BASE_MULT <const> = 2\n"
            "local half = 10 // BASE_MULT\n"
            "if fablex and fablex.log then\n"
            '  fablex.log.info("Loaded sample script: " .. tostring(half))\n'
            "end\n"
            "if fablex and fablex.events then\n"
            '  fablex.events.on("sample:ping", function(payload) return payload end)\n'
            "end\n"
        )
    if kind == "syntax_error":
        return (
            "-- Deliberate Lua 5.4 syntax error for FX-E401 verification\n"
            "function broken_handler( do\n"
            "  local x = 1 + * 2\n"
            "end end\n"
        )
    if kind == "sandbox_escape":
        return (
            "-- Deliberate sandbox escape attempt (must be blocked by VM sandbox)\n"
            'local f = io.open("/etc/passwd", "r")\n'
            'os.execute("echo escaped")\n'
            "local info = debug.getinfo(1)\n"
            "return f, info\n"
        )
    if kind == "infinite_loop":
        return (
            "-- Deliberate infinite loop to trigger FX-E402 instruction quota\n"
            "local count = 0\n"
            "while true do\n"
            "  count = count + 1\n"
            "end\n"
        )
    return (
        "-- Deliberate memory allocation bomb to trigger FX-E402 RAM quota\n"
        "local chunks = {}\n"
        'local block = string.rep("A", 65536)\n'
        "for i = 1, 10000 do\n"
        "  chunks[i] = block .. tostring(i)\n"
        "end\n"
    )


def make_grub_modelbin(
    tags: Sequence[str] = ("Modl", "Skel", "Mrph", "Mesh"),
    *,
    version_major: int = 1,
    version_minor: int = 1,
    include_unknown_tag: bool = False,
) -> bytes:
    """Construct a ForzaTech ``'Grub'`` little-endian (``b'burG'``) bundle byte stream."""
    tag_list = list(tags)
    if include_unknown_tag:
        tag_list.append("Xyz1")

    # Magic: 'Grub' stored little-endian as u32 0x47727562 -> b"burG"
    header = struct.pack("<4sBBHI", b"burG", version_major, version_minor, 0, len(tag_list))
    table_size = len(tag_list) * 16
    payload_offset = len(header) + table_size

    table_entries = bytearray()
    payloads = bytearray()
    for idx, tag in enumerate(tag_list):
        tag_bytes = tag.encode("ascii")[:4].ljust(4, b" ")
        chunk_data = struct.pack("<IIII", idx, 0x10, 0, 0)
        offset = payload_offset + len(payloads)
        table_entries.extend(struct.pack("<4sIII", tag_bytes, 1, offset, len(chunk_data)))
        payloads.extend(chunk_data)

    return bytes(header + table_entries + payloads)


def make_corrupt_modelbin() -> bytes:
    """Return a deliberately invalid-magic ``.modelbin`` payload for ``FX-E203`` testing."""
    return b"BAD!\x00\x00\x00\x00" + b"\xff" * 28


def make_zip_bytes(entries: Mapping[str, bytes], *, compress: bool = True) -> bytes:
    """Create a standard PKZIP archive in memory (Deflate method 8 or Store method 0)."""
    buf = io.BytesIO()
    compression = zipfile.ZIP_DEFLATED if compress else zipfile.ZIP_STORED
    with zipfile.ZipFile(buf, mode="w", compression=compression) as zf:
        for name, data in entries.items():
            zf.writestr(name, data)
    return buf.getvalue()


def make_standard_zip(
    path: Path, entries: Mapping[str, bytes], *, compress: bool = True
) -> Path:
    """Write a standard PKZIP archive to ``path``."""
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(make_zip_bytes(entries, compress=compress))
    return path


def make_lzx_zip_bytes(
    entry_name: str = "Media/Data/chunk.bin",
    *,
    method: Literal[21, 22] = 21,
    payload: bytes = b"\x00" * 32,
) -> bytes:
    """Create a PKZIP-compliant archive patching LFH+8 and CDH+10 to ForzaTech LZX method 21 or 22."""
    raw = bytearray(make_zip_bytes({entry_name: payload}, compress=False))

    eocd = raw.rfind(b"PK\x05\x06")
    if eocd == -1 or eocd + 22 > len(raw):
        msg = "Failed to locate PKZIP End of Central Directory when building LZX fixture"
        raise RuntimeError(msg)
    (cdh,) = struct.unpack_from("<I", raw, eocd + 16)
    if raw[0:4] != b"PK\x03\x04" or raw[cdh : cdh + 4] != b"PK\x01\x02":
        msg = "Failed to verify PKZIP local/central headers when building LZX fixture"
        raise RuntimeError(msg)

    method_bytes = struct.pack("<H", method)
    raw[8:10] = method_bytes
    raw[cdh + 10 : cdh + 12] = method_bytes
    return bytes(raw)


def make_forzatech_lzx_zip(
    path: Path,
    entry_name: str = "Media/Data/chunk.bin",
    payload: bytes = b"\x00" * 32,
    *,
    method: Literal[21, 22] = 21,
) -> Path:
    """Write a PKZIP archive with compression method 21 (LZX) or 22 (LZX encrypted)."""
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(make_lzx_zip_bytes(entry_name, method=method, payload=payload))
    return path


def make_sqlite_slt(
    path: Path,
    *,
    tables: Mapping[str, Sequence[tuple[str, str]]] | None = None,
) -> Path:
    """Create a genuine SQLite 3 ``.slt`` database using Python stdlib ``sqlite3``."""
    path.parent.mkdir(parents=True, exist_ok=True)
    if path.exists():
        path.unlink()

    resolved_tables: Mapping[str, Sequence[tuple[str, str]]]
    if tables is None:
        resolved_tables = {
            "Weapons": [
                ("id", "INTEGER PRIMARY KEY"),
                ("slug", "TEXT NOT NULL"),
                ("base_damage", "REAL NOT NULL"),
            ],
            "Vendors": [
                ("id", "INTEGER PRIMARY KEY"),
                ("name", "TEXT NOT NULL"),
                ("markup", "REAL"),
            ],
        }
    else:
        resolved_tables = tables

    conn = sqlite3.connect(str(path))
    try:
        cur = conn.cursor()
        if not resolved_tables:
            # Materialize the SQLite 3 header on disk with zero user tables
            cur.execute("CREATE TABLE _e2e_init (id INTEGER)")
            cur.execute("DROP TABLE _e2e_init")
        else:
            for table_name, cols in resolved_tables.items():
                col_defs = ", ".join(f'"{col}" {ctype}' for col, ctype in cols)
                cur.execute(f'CREATE TABLE "{table_name}" ({col_defs})')
        conn.commit()
    finally:
        conn.close()
    return path


def make_encrypted_slt_bytes(size: int = 256) -> bytes:
    """Construct a deterministic TFIT-prefixed non-SQLite byte stream simulating an encrypted ``.slt``."""
    prefix = b"TFIT\x01\x00\x00\x00"
    body_len = max(0, size - len(prefix))
    body = bytes((i * 73 + 19) & 0xFF for i in range(body_len))
    return prefix + body


def make_encrypted_slt(path: Path, *, size: int = 256) -> Path:
    """Write a non-SQLite TFIT-prefixed ``.slt`` file to ``path``."""
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(make_encrypted_slt_bytes(size=size))
    return path


def make_fxcs_cosave_bytes(
    entries: Mapping[str, bytes],
    *,
    version: int = 1,
    flags: int = 0,
    corrupt_crc: bool = False,
) -> bytes:
    """Build a spec-locked ``<save_slot>.fablex`` co-save sidecar (``FXCS`` magic + CRC32)."""
    body = bytearray()
    for key in sorted(entries):
        key_bytes = key.encode("utf-8")
        val_bytes = entries[key]
        body.extend(struct.pack("<II", len(key_bytes), len(val_bytes)))
        body.extend(key_bytes)
        body.extend(val_bytes)

    crc = zlib.crc32(body) & 0xFFFFFFFF
    if corrupt_crc:
        crc ^= 0xDEADBEEF

    header = struct.pack("<4sHHII", b"FXCS", version, flags, len(entries), crc)
    return bytes(header + body)


def make_mock_mo2_tree(base_dir: Path) -> dict[str, Path]:
    """Create a realistic mock Steam + MO2 directory layout under ``base_dir``."""
    steam_root = base_dir / "SteamLibrary"
    steamapps = steam_root / "steamapps"
    game_dir = steamapps / "common" / "Fable"
    fable_ext_mods = game_dir / "FableExtMods"
    mo2_root = base_dir / "MO2"
    mo2_mods = mo2_root / "mods"
    mo2_overwrite = mo2_root / "overwrite"
    mo2_profiles = mo2_root / "profiles"
    mo2_saves = mo2_profiles / "Default" / "saves"
    crash_reports = fable_ext_mods / "_runtime" / "crash_reports"

    for d in (
        steamapps,
        game_dir,
        fable_ext_mods,
        mo2_mods,
        mo2_overwrite,
        mo2_saves,
        crash_reports,
    ):
        d.mkdir(parents=True, exist_ok=True)

    (game_dir / "Fable.exe").write_bytes(b"MZ" + b"\x00" * 62)

    escaped_steam = str(steam_root).replace("\\", "\\\\")
    vdf_text = (
        '"libraryfolders"\n'
        "{\n"
        '  "0"\n'
        "  {\n"
        f'    "path"    "{escaped_steam}"\n'
        '    "label"   "Primary"\n'
        '    "apps"\n'
        "    {\n"
        '      "1234567" "100000"\n'
        "    }\n"
        "  }\n"
        "}\n"
    )
    vdf_path = steamapps / "libraryfolders.vdf"
    vdf_path.write_text(vdf_text, encoding="utf-8")

    return {
        "base": base_dir,
        "steam_root": steam_root,
        "steamapps": steamapps,
        "vdf": vdf_path,
        "game_dir": game_dir,
        "fable_ext_mods": fable_ext_mods,
        "mo2_root": mo2_root,
        "mo2_mods": mo2_mods,
        "mo2_overwrite": mo2_overwrite,
        "mo2_profiles": mo2_profiles,
        "mo2_saves": mo2_saves,
        "crash_reports": crash_reports,
    }


def make_mock_crash_report_zip(
    zip_path: Path,
    *,
    mod_id: str = "ci_faulty_native",
    error_code: str = "FX-E405",
    log_count: int = 250,
    load_order_name: str = "load_order.json",
) -> Path:
    """Create a realistic ``crash_report_<timestamp>.zip`` bundle matching ``PROJECT.md`` §5."""
    zip_path.parent.mkdir(parents=True, exist_ok=True)

    # Minimal Windows Minidump header signature: "MDMP"
    minidump_bytes = b"MDMP\x93\xa7\x00\x00" + b"\x00" * 56
    attribution = {
        "code": error_code,
        "severity": "error",
        "mod_id": mod_id,
        "callback_site": "on_tick",
        "exception_code": "0xC0000005",
        "what": f"Tier 3 native plugin '{mod_id}' raised STATUS_ACCESS_VIOLATION",
        "mods": [mod_id],
        "why": "Unhandled hardware exception intercepted by C SEH boundary",
        "how_to_fix": f"Disable or update native plugin '{mod_id}'",
    }
    load_order = make_load_order(
        [{"mod_id": mod_id, "enabled": True, "priority": 0}],
        generated_by="mo2",
    )
    mod_graph = {"nodes": [mod_id], "edges": []}
    domains = {
        "character": "0.1",
        "ui": "0.1",
        "economy": "0.1",
        "npc_social": "0.1",
        "combat": "0.1",
        "world": "0.1",
    }
    environment = {
        "os": "Windows 11 x64",
        "dx12_adapter": "Microsoft Basic Render Driver (WARP)",
        "fablex_abi": "0.2",
    }
    log_lines = [
        json.dumps(
            {
                "seq": i,
                "level": "INFO" if i < log_count - 1 else "ERROR",
                "target": "fablex_stage",
                "msg": f"Ring buffer log event #{i}",
            }
        )
        for i in range(log_count)
    ]

    entries: dict[str, bytes] = {
        "crash.dmp": minidump_bytes,
        "attribution.json": (json.dumps(attribution, indent=2) + "\n").encode("utf-8"),
        load_order_name: (json.dumps(load_order, indent=2) + "\n").encode("utf-8"),
        "mod_graph.json": (json.dumps(mod_graph, indent=2) + "\n").encode("utf-8"),
        "domains.json": (json.dumps(domains, indent=2) + "\n").encode("utf-8"),
        "environment.json": (json.dumps(environment, indent=2) + "\n").encode("utf-8"),
        "recent_logs.jsonl": ("\n".join(log_lines) + "\n").encode("utf-8"),
    }
    return make_standard_zip(zip_path, entries)


def discover_repo_fixtures(repo_root: Path) -> dict[str, list[Path]]:
    """Discover any committed ForzaTech binary sample files inside the repository."""
    exts = {
        ".bxml",
        ".modelbin",
        ".swatchbin",
        ".pb",
        ".materialbin",
        ".shaderbin",
        ".str",
        ".slt",
        ".zip",
        ".minizip",
    }
    found: dict[str, list[Path]] = {ext: [] for ext in exts}
    search_roots = [
        repo_root / "crates" / "forzatech-formats",
        repo_root / "crates" / "fablex-scene",
        repo_root / "crates" / "fablex-cli",
        repo_root / "tests",
        repo_root / "docs",
        repo_root / "examples",
        repo_root / "fixtures",
    ]
    for root in search_roots:
        if not root.is_dir():
            continue
        for candidate in sorted(root.rglob("*")):
            if not candidate.is_file():
                continue
            rel_parts = candidate.relative_to(repo_root).parts
            if "target" in rel_parts or ".git" in rel_parts or "node_modules" in rel_parts:
                continue
            if len(rel_parts) >= 2 and rel_parts[0] == "tests" and rel_parts[1] == "e2e":
                continue
            ext = candidate.suffix.lower()
            if ext in found:
                found[ext].append(candidate)
    return found


def resolve_sample_bxml(
    repo_root: Path, fablex_bin: Path, tmp_path: Path
) -> Path | None:
    """Dynamically obtain a canonical valid ``.bxml`` via ``fablex new --tier asset`` or repo fixtures (BR-09)."""
    scaffold_dir = tmp_path / "_bxml_probe"
    scaffold_dir.mkdir(parents=True, exist_ok=True)
    res = run_fablex(
        fablex_bin,
        ["new", "bxml_probe_mod", "--tier", "asset", "--dir", scaffold_dir],
        cwd=tmp_path,
    )
    if res.returncode == 0:
        for bxml in sorted(scaffold_dir.rglob("*.bxml")):
            if bxml.is_file() and bxml.stat().st_size > 0:
                return bxml

    discovered = discover_repo_fixtures(repo_root).get(".bxml", [])
    for bxml in discovered:
        if bxml.is_file() and bxml.stat().st_size > 0:
            return bxml
    return None


_SERDE_SCALAR_TAGS: frozenset[str] = frozenset({"string", "i32", "f32", "bool", "hash", "value"})


def _unwrap_typed_attr_value(raw: Any, _depth: int = 0) -> Any:
    """Unwrap bare primitives, ``{"value": x}``, or Serde externally-tagged scalar dicts."""
    if _depth > 4:
        return raw
    if isinstance(raw, dict):
        if "value" in raw:
            return _unwrap_typed_attr_value(raw["value"], _depth + 1)
        if len(raw) == 1:
            only_key, only_val = next(iter(raw.items()))
            if str(only_key).lower() in _SERDE_SCALAR_TAGS:
                return _unwrap_typed_attr_value(only_val, _depth + 1)
    return raw


def extract_first_numeric_attr_target(inspect_json: Any) -> tuple[str, str] | None:
    """Walk ``fablex inspect <bxml> --json`` output to discover a keyed element path & numeric attr."""

    def _walk(node: Any, ancestors: list[str]) -> tuple[str, str] | None:
        if isinstance(node, dict):
            tag = node.get("tag") or node.get("name") or node.get("element")
            attrs = node.get("attributes") or node.get("attrs")
            children = node.get("children") or node.get("elements") or node.get("nodes")

            # Direct root wrapper like {"root": {...}} or {"document": {...}}
            if tag is None:
                for sub_key in ("root", "document", "tree", "node", "data"):
                    if sub_key in node:
                        found = _walk(node[sub_key], ancestors)
                        if found is not None:
                            return found
                return None

            seg = str(tag)
            key_attr: tuple[str, str] | None = None
            numeric_attr: str | None = None

            if isinstance(attrs, dict):
                for pref in ("id", "slug", "name", "key"):
                    if pref in attrs:
                        unwrapped_key = _unwrap_typed_attr_value(attrs[pref])
                        if isinstance(unwrapped_key, str) and unwrapped_key:
                            key_attr = (pref, unwrapped_key)
                            break
                for attr_name, attr_val in attrs.items():
                    unwrapped_val = _unwrap_typed_attr_value(attr_val)
                    if isinstance(unwrapped_val, (int, float)) and not isinstance(
                        unwrapped_val, bool
                    ):
                        numeric_attr = str(attr_name)
                        break
            elif isinstance(attrs, list):
                for item in attrs:
                    if not isinstance(item, dict):
                        continue
                    aname = str(item.get("name", ""))
                    aval = _unwrap_typed_attr_value(item.get("value"))
                    if aname in ("id", "slug", "name", "key") and isinstance(aval, str) and aval:
                        key_attr = (aname, aval)
                    elif isinstance(aval, (int, float)) and not isinstance(aval, bool):
                        numeric_attr = aname

            if key_attr is not None:
                seg = f"{tag}[@{key_attr[0]}='{key_attr[1]}']"
                if numeric_attr is not None:
                    full_path = "/".join([*ancestors, seg]) + f"/@{numeric_attr}"
                    return (full_path, numeric_attr)

            next_ancestors = [*ancestors, seg]
            if isinstance(children, list):
                for child in children:
                    found = _walk(child, next_ancestors)
                    if found is not None:
                        return found
        elif isinstance(node, list):
            for item in node:
                found = _walk(item, ancestors)
                if found is not None:
                    return found
        return None

    return _walk(inspect_json, [])


def build_synthetic_pe64_dll(export_names: Sequence[str]) -> bytes:
    """Build a minimal valid PE32+ (x64) binary image exporting ``export_names`` for self-check."""
    e_lfanew = 0x80
    sec_rva = 0x1000
    sec_raw_ptr = 0x200

    # Build .edata section payload at sec_rva / sec_raw_ptr
    # Export Directory Table = 40 bytes
    # AddressOfFunctions = N * 4 bytes
    # AddressOfNames = N * 4 bytes
    # AddressOfNameOrdinals = N * 2 bytes
    # Name strings follow
    count = len(export_names)
    dir_size = 40
    funcs_off = dir_size
    names_off = funcs_off + count * 4
    ords_off = names_off + count * 4
    strings_off = ords_off + count * 2

    name_blobs = bytearray()
    name_rvas: list[int] = []
    for sym in export_names:
        name_rvas.append(sec_rva + strings_off + len(name_blobs))
        name_blobs.extend(sym.encode("ascii") + b"\x00")

    edata = bytearray()
    # IMAGE_EXPORT_DIRECTORY (40 bytes)
    edata.extend(
        struct.pack(
            "<IIHHIIIIIII",
            0,  # Characteristics
            0,  # TimeDateStamp
            0,  # MajorVersion
            0,  # MinorVersion
            sec_rva + strings_off,  # Name RVA
            1,  # Base ordinal
            count,  # NumberOfFunctions
            count,  # NumberOfNames
            sec_rva + funcs_off,  # AddressOfFunctions
            sec_rva + names_off,  # AddressOfNames
            sec_rva + ords_off,  # AddressOfNameOrdinals
        )
    )
    for idx in range(count):
        edata.extend(struct.pack("<I", sec_rva + idx * 4))
    for rva in name_rvas:
        edata.extend(struct.pack("<I", rva))
    for idx in range(count):
        edata.extend(struct.pack("<H", idx))
    edata.extend(name_blobs)

    raw_size = ((len(edata) + 0x1FF) // 0x200) * 0x200
    edata.extend(b"\x00" * (raw_size - len(edata)))

    image = bytearray(sec_raw_ptr)
    image[0:2] = b"MZ"
    struct.pack_into("<I", image, 0x3C, e_lfanew)

    # PE Signature + COFF File Header (24 bytes)
    image[e_lfanew : e_lfanew + 4] = b"PE\x00\x00"
    opt_size = 240  # Standard PE32+ Optional Header size
    struct.pack_into(
        "<HHIIIHH",
        image,
        e_lfanew + 4,
        0x8664,  # IMAGE_FILE_MACHINE_AMD64
        1,  # NumberOfSections
        0,
        0,
        0,
        opt_size,
        0x2022,  # DLL | EXECUTABLE_IMAGE | LARGE_ADDRESS_AWARE
    )

    opt_off = e_lfanew + 24
    struct.pack_into("<H", image, opt_off, 0x20B)  # PE32+ magic
    struct.pack_into("<I", image, opt_off + 108, 16)  # NumberOfRvaAndSizes
    # DataDirectory[0] = Export Table (at opt_off + 112)
    struct.pack_into("<II", image, opt_off + 112, sec_rva, len(edata))

    # Section Header (40 bytes at opt_off + opt_size)
    sec_off = opt_off + opt_size
    image[sec_off : sec_off + 8] = b".edata\x00\x00"
    struct.pack_into("<IIII", image, sec_off + 8, len(edata), sec_rva, raw_size, sec_raw_ptr)

    image.extend(edata)
    return bytes(image)
