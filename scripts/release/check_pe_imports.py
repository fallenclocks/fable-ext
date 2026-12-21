#!/usr/bin/env python3
"""Inspect Windows x64 PE binaries for forbidden dynamic VC++ runtime imports (#275)
and verify PE CodeView (RSDS) signatures against matching PDB 7.00 files (#278).

Zero external dependencies; parses PE32+ and MSF 7.00 headers directly.
"""

from __future__ import annotations

import argparse
import math
import re
import struct
import sys
from dataclasses import dataclass
from pathlib import Path

FORBIDDEN_VC_DLL_RE = re.compile(r"^(?:vcruntime140|msvcp140).+\.dll$|^vcruntime140\.dll$|^msvcp140\.dll$", re.I)
IMAGE_DEBUG_TYPE_CODEVIEW = 2
MSF7_MAGIC = b"Microsoft C/C++ MSF 7.00\r\n\x1aDS\x00\x00\x00"


@dataclass(frozen=True)
class PdbSignature:
    """RSDS / MSF 7.00 PDB identity."""

    guid: bytes  # 16 raw bytes
    age: int
    pdb_name: str = ""

    @property
    def guid_hex(self) -> str:
        return self.guid.hex()


def _parse_pe64_layout(data: bytes) -> tuple[int, int, list[tuple[int, int, int, int]]] | None:
    """Return ``(opt_off, num_rva, sections)`` for a PE32+ image, or ``None``."""
    if len(data) < 0x40 or data[:2] != b"MZ":
        return None
    (pe_off,) = struct.unpack_from("<I", data, 0x3C)
    if pe_off + 24 > len(data) or data[pe_off : pe_off + 4] != b"PE\x00\x00":
        return None
    num_sections = struct.unpack_from("<H", data, pe_off + 6)[0]
    opt_size = struct.unpack_from("<H", data, pe_off + 20)[0]
    opt_off = pe_off + 24
    if opt_off + 112 > len(data) or opt_size < 112:
        return None
    magic = struct.unpack_from("<H", data, opt_off)[0]
    if magic != 0x20B:  # PE32+ (x64)
        return None
    num_rva = struct.unpack_from("<I", data, opt_off + 108)[0]
    sec_off = opt_off + opt_size
    sections: list[tuple[int, int, int, int]] = []
    for i in range(num_sections):
        off = sec_off + i * 40
        if off + 40 > len(data):
            break
        vsize, vaddr, raw_size, raw_ptr = struct.unpack_from("<IIII", data, off + 8)
        sections.append((vaddr, vsize, raw_ptr, raw_size))
    return opt_off, num_rva, sections


def _rva_to_offset(rva: int, sections: list[tuple[int, int, int, int]]) -> int | None:
    for vaddr, vsize, raw_ptr, raw_size in sections:
        span = max(vsize, raw_size)
        if vaddr <= rva < vaddr + span:
            delta = rva - vaddr
            if delta < raw_size:
                return raw_ptr + delta
            return None
    return None


def _read_cstr(data: bytes, offset: int) -> str | None:
    if offset < 0 or offset >= len(data):
        return None
    end = data.find(b"\x00", offset)
    if end == -1:
        return None
    return data[offset:end].decode("ascii", errors="replace")


def pe64_imports(data: bytes) -> list[str]:
    """Return the list of imported DLL names from a PE32+ binary (empty for non-PE32+/no imports)."""
    layout = _parse_pe64_layout(data)
    if layout is None:
        return []
    opt_off, num_rva, sections = layout
    if num_rva <= 1:
        return []
    dd_off = opt_off + 112 + 8  # DataDirectory[1] = Import Table
    if dd_off + 8 > len(data):
        return []
    imp_rva, imp_size = struct.unpack_from("<II", data, dd_off)
    if imp_rva == 0 or imp_size == 0:
        return []
    imp_off = _rva_to_offset(imp_rva, sections)
    if imp_off is None:
        return []
    out: list[str] = []
    pos = imp_off
    while pos + 20 <= len(data):
        orig_first, ts, fwd, name_rva, first_thunk = struct.unpack_from("<IIIII", data, pos)
        if orig_first == 0 and ts == 0 and fwd == 0 and name_rva == 0 and first_thunk == 0:
            break
        name_off = _rva_to_offset(name_rva, sections)
        if name_off is not None:
            dll = _read_cstr(data, name_off)
            if dll:
                out.append(dll)
        pos += 20
    return out


def forbidden_vc_imports(data: bytes) -> list[str]:
    """Return any dynamic Visual C++ runtime DLL imports (VCRUNTIME140*, MSVCP140*) in a PE64."""
    return [dll for dll in pe64_imports(data) if FORBIDDEN_VC_DLL_RE.match(dll)]


def pe64_pdb_signature(data: bytes) -> PdbSignature | None:
    """Extract the RSDS CodeView PDB signature ``(guid, age, pdb_name)`` from a PE32+ image."""
    layout = _parse_pe64_layout(data)
    if layout is None:
        return None
    opt_off, num_rva, sections = layout
    if num_rva <= 6:
        return None
    dd_off = opt_off + 112 + 6 * 8  # DataDirectory[6] = Debug Directory
    if dd_off + 8 > len(data):
        return None
    dbg_rva, dbg_size = struct.unpack_from("<II", data, dd_off)
    if dbg_rva == 0 or dbg_size < 28:
        return None
    dbg_off = _rva_to_offset(dbg_rva, sections)
    if dbg_off is None:
        return None
    count = dbg_size // 28
    for i in range(count):
        off = dbg_off + i * 28
        if off + 28 > len(data):
            break
        _chars, _ts, _maj, _min, dbg_type, size_of_data, _addr_raw, ptr_raw = struct.unpack_from(
            "<IIHHIIII", data, off
        )
        if dbg_type != IMAGE_DEBUG_TYPE_CODEVIEW:
            continue
        if ptr_raw == 0 or size_of_data < 25 or ptr_raw + size_of_data > len(data):
            continue
        cv = data[ptr_raw : ptr_raw + size_of_data]
        if cv[:4] != b"RSDS":
            continue
        guid = cv[4:20]
        (age,) = struct.unpack_from("<I", cv, 20)
        end = cv.find(b"\x00", 24)
        raw_name = cv[24 : end if end != -1 else len(cv)].decode("utf-8", errors="replace")
        pdb_name = raw_name.replace("\\", "/").rsplit("/", 1)[-1]
        return PdbSignature(guid=guid, age=age, pdb_name=pdb_name)
    return None


def pdb_file_signature(data: bytes) -> PdbSignature | None:
    """Read the PDB Info Stream (MSF 7.00 stream 1) GUID and age from a ``.pdb`` file."""
    if len(data) < 56 or not data.startswith(MSF7_MAGIC):
        return None
    block_size, _free_map, num_blocks, num_dir_bytes, _unk, block_map_addr = struct.unpack_from(
        "<IIIIII", data, 32
    )
    if block_size == 0 or block_size > 65536 or num_dir_bytes == 0:
        return None
    dir_block_count = math.ceil(num_dir_bytes / block_size)
    map_off = block_map_addr * block_size
    if map_off + dir_block_count * 4 > len(data):
        return None
    dir_blocks = struct.unpack_from(f"<{dir_block_count}I", data, map_off)
    dir_bytes = bytearray()
    for blk in dir_blocks:
        if blk >= num_blocks:
            return None
        start = blk * block_size
        dir_bytes.extend(data[start : start + block_size])
    dir_bytes = dir_bytes[:num_dir_bytes]
    if len(dir_bytes) < 4:
        return None
    (num_streams,) = struct.unpack_from("<I", dir_bytes, 0)
    if num_streams < 2 or 4 + num_streams * 4 > len(dir_bytes):
        return None
    sizes = struct.unpack_from(f"<{num_streams}I", dir_bytes, 4)
    cursor = 4 + num_streams * 4
    # Skip stream 0 blocks, read stream 1 blocks.
    s0_blocks = 0 if sizes[0] == 0xFFFFFFFF else math.ceil(sizes[0] / block_size)
    cursor += s0_blocks * 4
    s1_size = sizes[1]
    if s1_size == 0xFFFFFFFF or s1_size < 28:
        return None
    s1_block_count = math.ceil(s1_size / block_size)
    if cursor + s1_block_count * 4 > len(dir_bytes):
        return None
    s1_blocks = struct.unpack_from(f"<{s1_block_count}I", dir_bytes, cursor)
    s1_bytes = bytearray()
    for blk in s1_blocks:
        if blk >= num_blocks:
            return None
        start = blk * block_size
        s1_bytes.extend(data[start : start + block_size])
    if len(s1_bytes) < 28:
        return None
    _version, _sig, age = struct.unpack_from("<III", s1_bytes, 0)
    guid = bytes(s1_bytes[12:28])
    return PdbSignature(guid=guid, age=age)


def pe64_has_version_info(data: bytes) -> bool:
    """Return ``True`` when the PE32+ image embeds an ``RT_VERSION`` (type 16) resource."""
    layout = _parse_pe64_layout(data)
    if layout is None:
        return False
    opt_off, num_rva, sections = layout
    if num_rva <= 2:
        return False
    dd_off = opt_off + 112 + 2 * 8  # DataDirectory[2] = Resource Table
    if dd_off + 8 > len(data):
        return False
    rsrc_rva, rsrc_size = struct.unpack_from("<II", data, dd_off)
    if rsrc_rva == 0 or rsrc_size < 16:
        return False
    rsrc_off = _rva_to_offset(rsrc_rva, sections)
    if rsrc_off is None or rsrc_off + 16 > len(data):
        return False
    num_named, num_id = struct.unpack_from("<HH", data, rsrc_off + 12)
    # ID entries immediately follow named entries in IMAGE_RESOURCE_DIRECTORY.
    entry_start = rsrc_off + 16 + num_named * 8
    for i in range(num_id):
        off = entry_start + i * 8
        if off + 8 > len(data):
            break
        res_id, _data_off = struct.unpack_from("<II", data, off)
        if res_id == 16:  # RT_VERSION
            return True
    return False


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("paths", nargs="+", type=Path, help="PE64 binaries (.dll/.exe) to inspect")
    ap.add_argument("--require-pdb", action="store_true", help="Also require a matching adjacent or --pdb-dir .pdb")
    ap.add_argument("--pdb-dir", type=Path, help="Directory to search for matching .pdb files")
    ap.add_argument(
        "--require-versioninfo",
        action="store_true",
        help="Require an embedded Win32 RT_VERSION (VERSIONINFO) resource in each PE64 binary",
    )
    args = ap.parse_args(argv)

    pdb_index: dict[bytes, tuple[Path, PdbSignature]] = {}
    if args.require_pdb:
        search_dirs = [args.pdb_dir] if args.pdb_dir else []
        for p in args.paths:
            if p.parent not in search_dirs:
                search_dirs.append(p.parent)
        for d in search_dirs:
            if d and d.is_dir():
                for pdb_path in d.rglob("*.pdb"):
                    sig = pdb_file_signature(pdb_path.read_bytes())
                    if sig is not None:
                        pdb_index[sig.guid] = (pdb_path, sig)

    failures = 0
    for path in args.paths:
        if not path.is_file():
            print(f"FAIL  {path}: file does not exist", file=sys.stderr)
            failures += 1
            continue
        data = path.read_bytes()
        bad = forbidden_vc_imports(data)
        if bad:
            print(
                f"FAIL  {path}: imports dynamic Visual C++ runtime DLL(s): {', '.join(bad)} "
                "(check .cargo/config.toml and RUSTFLAGS for +crt-static)",
                file=sys.stderr,
            )
            failures += 1
        else:
            imports = pe64_imports(data)
            print(f"ok    {path.name}: {len(imports)} DLL import(s), no dynamic VC++ runtime")
        if args.require_versioninfo:
            if pe64_has_version_info(data):
                print(f"ok    {path.name}: embedded PE RT_VERSION metadata present")
            else:
                print(f"FAIL  {path}: missing embedded Win32 VERSIONINFO resource (RT_VERSION)", file=sys.stderr)
                failures += 1
        if args.require_pdb:
            pe_sig = pe64_pdb_signature(data)
            if pe_sig is None:
                print(f"FAIL  {path}: missing RSDS CodeView debug record", file=sys.stderr)
                failures += 1
            else:
                match = pdb_index.get(pe_sig.guid)
                if match is None:
                    print(
                        f"FAIL  {path}: no matching .pdb found for GUID {pe_sig.guid_hex} ({pe_sig.pdb_name})",
                        file=sys.stderr,
                    )
                    failures += 1
                else:
                    pdb_path, pdb_sig = match
                    if pdb_sig.age < pe_sig.age:
                        print(
                            f"FAIL  {path}: PDB {pdb_path.name} age {pdb_sig.age} < binary age {pe_sig.age}",
                            file=sys.stderr,
                        )
                        failures += 1
                    else:
                        print(f"ok    {path.name}: matched PDB {pdb_path.name} (guid={pe_sig.guid_hex[:12]}... age={pe_sig.age})")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
