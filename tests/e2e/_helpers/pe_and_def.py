"""MSVC ``.def`` export table parser and pure-Python PE64 Export Address Table reader."""

from __future__ import annotations

import re
import struct
from dataclasses import dataclass
from pathlib import Path

VERSION_DLL_EXPORTS: frozenset[str] = frozenset(
    {
        "GetFileVersionInfoA",
        "GetFileVersionInfoByHandle",
        "GetFileVersionInfoExA",
        "GetFileVersionInfoExW",
        "GetFileVersionInfoSizeA",
        "GetFileVersionInfoSizeExA",
        "GetFileVersionInfoSizeExW",
        "GetFileVersionInfoSizeW",
        "GetFileVersionInfoW",
        "VerFindFileA",
        "VerFindFileW",
        "VerInstallFileA",
        "VerInstallFileW",
        "VerLanguageNameA",
        "VerLanguageNameW",
        "VerQueryValueA",
        "VerQueryValueW",
    }
)

WINHTTP_CORE_EXPORTS: frozenset[str] = frozenset(
    {
        "WinHttpAddRequestHeaders",
        "WinHttpCheckPlatform",
        "WinHttpCloseHandle",
        "WinHttpConnect",
        "WinHttpCrackUrl",
        "WinHttpCreateUrl",
        "WinHttpGetDefaultProxyConfiguration",
        "WinHttpGetIEProxyConfigForCurrentUser",
        "WinHttpGetProxyForUrl",
        "WinHttpOpen",
        "WinHttpOpenRequest",
        "WinHttpQueryDataAvailable",
        "WinHttpQueryHeaders",
        "WinHttpQueryOption",
        "WinHttpReadData",
        "WinHttpReceiveResponse",
        "WinHttpSendRequest",
        "WinHttpSetOption",
        "WinHttpSetStatusCallback",
        "WinHttpSetTimeouts",
        "WinHttpWebSocketCompleteUpgrade",
        "WinHttpWriteData",
    }
)

_DEF_SECTION_HEADERS = frozenset(
    {
        "NAME",
        "LIBRARY",
        "DESCRIPTION",
        "STACKSIZE",
        "HEAPSIZE",
        "SECTIONS",
        "SEGMENTS",
        "VERSION",
        "STUB",
        "IMPORTS",
    }
)


@dataclass(frozen=True)
class DefExports:
    """Parsed export symbols, forwarder targets, and any duplicates from a ``.def`` file."""

    exports: list[str]
    forwarders: list[str]
    duplicates: list[str]


def find_def_files(proxy_crate_dir: Path) -> dict[str, Path]:
    """Dynamically locate ``*version*.def`` and ``*winhttp*.def`` under ``crates/fablex-proxy``."""
    found: dict[str, Path] = {}
    if not proxy_crate_dir.is_dir():
        return found
    for def_path in sorted(proxy_crate_dir.rglob("*.def")):
        stem = def_path.stem.lower()
        if "version" in stem and "version" not in found:
            found["version"] = def_path
        elif "winhttp" in stem and "winhttp" not in found:
            found["winhttp"] = def_path
    return found


def parse_def_exports(path: Path) -> DefExports:
    """Parse an MSVC module-definition ``.def`` file's ``EXPORTS`` section."""
    text = path.read_text(encoding="utf-8")
    return parse_def_exports_text(text)


def parse_def_exports_text(text: str) -> DefExports:
    """Parse MSVC ``.def`` text and return exported names, forwarders, and duplicates."""
    exports: list[str] = []
    forwarders: list[str] = []
    duplicates: list[str] = []
    seen: set[str] = set()
    in_exports = False

    for raw_line in text.splitlines():
        line = raw_line.split(";", 1)[0].strip()
        if not line:
            continue
        upper_head = line.split(None, 1)[0].upper()
        if upper_head == "EXPORTS":
            in_exports = True
            rest = line[len("EXPORTS") :].strip()
            if not rest:
                continue
            line = rest
        elif upper_head in _DEF_SECTION_HEADERS:
            in_exports = False
            continue

        if not in_exports:
            continue

        # Token 0 is either `Symbol` or `ExportName=InternalOrForwardTarget` (allow spaces around `=`)
        normalized = re.sub(r"\s*=\s*", "=", line)
        token = normalized.split()[0]
        if "=" in token:
            export_name, target = token.split("=", 1)
            export_name = export_name.strip()
            target = target.strip()
            if target:
                forwarders.append(target)
        else:
            export_name = token.strip()

        if not export_name or export_name.startswith("@"):
            continue
        if export_name in seen:
            duplicates.append(export_name)
        else:
            seen.add(export_name)
        exports.append(export_name)

    return DefExports(exports=exports, forwarders=forwarders, duplicates=duplicates)


def read_pe64_exports(pe_path: Path) -> list[str]:
    """Read exported function names from a PE32+ (x64) DLL/EXE binary using pure stdlib."""
    data = pe_path.read_bytes()
    return read_pe64_exports_bytes(data)


def read_pe64_exports_bytes(data: bytes) -> list[str]:
    """Read exported function names from PE32+ (x64) bytes."""
    if len(data) < 0x40 or data[:2] != b"MZ":
        msg = "Not a valid DOS/PE image (missing MZ header)"
        raise ValueError(msg)

    (e_lfanew,) = struct.unpack_from("<I", data, 0x3C)
    if e_lfanew + 24 > len(data) or data[e_lfanew : e_lfanew + 4] != b"PE\x00\x00":
        msg = "Not a valid PE image (missing PE\\0\\0 signature)"
        raise ValueError(msg)

    coff_off = e_lfanew + 4
    _machine, num_sections, _ts, _sym_ptr, _num_syms, opt_size, _chars = struct.unpack_from(
        "<HHIIIHH", data, coff_off
    )
    opt_off = coff_off + 20
    if opt_off + opt_size > len(data) or opt_size < 120:
        msg = "Truncated PE optional header"
        raise ValueError(msg)

    (magic,) = struct.unpack_from("<H", data, opt_off)
    if magic != 0x20B:
        msg = f"Expected PE32+ (0x20B) optional header magic, got 0x{magic:x}"
        raise ValueError(msg)

    # PE32+ DataDirectory starts at opt_off + 112; entry 0 is Export Directory
    export_rva, export_size = struct.unpack_from("<II", data, opt_off + 112)
    if export_rva == 0 or export_size == 0:
        return []

    sec_table_off = opt_off + opt_size
    sections: list[tuple[int, int, int, int]] = []
    for idx in range(num_sections):
        entry_off = sec_table_off + idx * 40
        if entry_off + 40 > len(data):
            msg = "Truncated PE section table"
            raise ValueError(msg)
        virt_size, virt_addr, raw_size, raw_ptr = struct.unpack_from("<IIII", data, entry_off + 8)
        sections.append((virt_addr, max(virt_size, raw_size), raw_ptr, raw_size))

    def rva_to_offset(rva: int) -> int:
        for vaddr, vsize, rptr, rsize in sections:
            if vaddr <= rva < vaddr + vsize:
                delta = rva - vaddr
                if delta >= rsize:
                    break
                return rptr + delta
        msg = f"RVA 0x{rva:x} does not map into any PE section"
        raise ValueError(msg)

    exp_off = rva_to_offset(export_rva)
    if exp_off + 40 > len(data):
        msg = "Truncated PE Export Directory"
        raise ValueError(msg)

    num_names, _addr_funcs_rva, addr_names_rva = struct.unpack_from("<III", data, exp_off + 24)
    if num_names == 0:
        return []

    names_table_off = rva_to_offset(addr_names_rva)
    if names_table_off + num_names * 4 > len(data):
        msg = "Truncated PE AddressOfNames table"
        raise ValueError(msg)

    names: list[str] = []
    for idx in range(num_names):
        (name_rva,) = struct.unpack_from("<I", data, names_table_off + idx * 4)
        name_off = rva_to_offset(name_rva)
        nul = data.find(b"\x00", name_off)
        if nul == -1:
            msg = f"Unterminated export name at file offset 0x{name_off:x}"
            raise ValueError(msg)
        names.append(data[name_off:nul].decode("ascii", errors="replace"))

    return names
