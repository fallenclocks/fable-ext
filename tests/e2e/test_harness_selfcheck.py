"""Standalone harness self-check tests (20 tests, zero target-repo dependency).

Exercises every module under ``tests/e2e/_helpers/`` and ``run_e2e.py`` directly
so the E2E testing harness is proven sound before target implementation finishes.
"""

from __future__ import annotations

import json
import os
import sqlite3
import struct
import sys
import tempfile
import zipfile
import zlib
from pathlib import Path

import pytest

from _helpers import (
    LOCKED_FX_ERROR_CODES,
    SPEC_LOCKED_CODES,
    VERSION_DLL_EXPORTS,
    WINHTTP_CORE_EXPORTS,
    FakeModInterface,
    FakeOrganizer,
    Mo2ShimEnvironment,
    YamlParseError,
    aggregate_docs_dist_text,
    assert_check_envelope,
    assert_has_diagnostic,
    assert_invalid,
    assert_no_errors,
    assert_valid,
    build_file_tree,
    build_synthetic_pe64_dll,
    compile_c_probe,
    extract_first_numeric_attr_target,
    extract_html_text,
    extract_load_order_ids,
    find_game_feature,
    is_valid_rfc3339,
    is_valid_uri,
    load_toml,
    load_workflow,
    make_corrupt_modelbin,
    make_encrypted_slt_bytes,
    make_fxcs_cosave_bytes,
    make_grub_modelbin,
    make_load_order,
    make_lua_script,
    make_lzx_zip_bytes,
    make_manifest,
    make_mock_crash_report_zip,
    make_mock_mo2_tree,
    make_patch,
    make_patch_op,
    make_sqlite_slt,
    make_zip_bytes,
    mask_rust_string_literals,
    parse_def_exports_text,
    parse_vdf_paths,
    parse_yaml_text,
    read_pe64_exports,
    resolve_schema_property,
    run_cmd,
    strip_c_comments,
    strip_rust_comments,
    validate,
    validate_check_envelope,
    validate_diagnostic,
    write_mod,
)
from _helpers.schema_validator import _is_decimal_multiple

RUN_E2E_PATH = Path(__file__).resolve().parent / "run_e2e.py"


@pytest.mark.selfcheck
def test_schema_validator_types_and_bool_int_separation() -> None:
    schema = {
        "type": "object",
        "required": ["ver", "weight", "flag", "label", "tags", "meta"],
        "properties": {
            "ver": {"type": "integer", "const": 1},
            "weight": {"type": "number"},
            "flag": {"type": "boolean"},
            "label": {"type": ["string", "null"]},
            "tags": {"type": "array", "items": {"type": "string"}},
            "meta": {"type": "object"},
        },
    }
    valid_doc = {
        "ver": 1,
        "weight": 2.5,
        "flag": True,
        "label": None,
        "tags": ["a", "b"],
        "meta": {},
    }
    assert_valid(valid_doc, schema, "valid-types")

    # Python bool is a subclass of int; Draft 2020-12 MUST reject True for integer/const 1
    assert_invalid({**valid_doc, "ver": True}, schema, "bool-as-integer")
    assert_invalid({**valid_doc, "weight": False}, schema, "bool-as-number")
    assert_invalid({"x": True}, {"properties": {"x": {"enum": [1, 0]}}}, "bool-in-int-enum")

    # Huge ints (> IEEE-754 max) must never raise OverflowError in const/enum/bounds/uniqueItems
    huge = 10**400
    assert_valid(huge, {"type": "integer", "const": huge, "minimum": huge, "maximum": huge})
    assert_invalid(huge - 1, {"type": "integer", "minimum": huge})
    assert_valid([huge, huge + 1], {"type": "array", "uniqueItems": True})
    assert_invalid([huge, huge], {"type": "array", "uniqueItems": True})
    assert_valid(1.0, {"const": 1})
    assert_valid(-0.0, {"const": 0})
    assert_invalid([1, 1.0], {"type": "array", "uniqueItems": True})
    assert_valid([1, True], {"type": "array", "uniqueItems": True})

    # Malformed bool values on integer-keyword constraints must be ignored rather than treated as 1/0
    assert_valid("", {"type": "string", "minLength": True})
    assert_valid([], {"type": "array", "minItems": True})
    assert_valid({}, {"type": "object", "minProperties": True})


@pytest.mark.selfcheck
def test_schema_validator_defs_ref_and_json_pointer_escape() -> None:
    schema = {
        "$defs": {
            "a/b~c": {
                "type": "object",
                "required": ["id"],
                "properties": {"id": {"type": "string", "minLength": 2}},
            },
            "recursive_when": {
                "type": "object",
                "properties": {
                    "mod_loaded": {"type": "string"},
                    "all": {
                        "type": "array",
                        "items": {"$ref": "#/$defs/recursive_when"},
                    },
                },
                "additionalProperties": False,
            },
            "cycle_a": {"$ref": "#/$defs/cycle_b"},
            "cycle_b": {"$ref": "#/$defs/cycle_a"},
        },
        "type": "object",
        "properties": {
            "item": {
                "$ref": "#/$defs/a~1b~0c",
                "properties": {"extra": {"type": "integer"}},
            },
            "when": {"$ref": "#/$defs/recursive_when"},
        },
    }
    assert_valid(
        {
            "item": {"id": "ok", "extra": 7},
            "when": {"all": [{"mod_loaded": "core"}, {"all": [{"mod_loaded": "eco"}]}]},
        },
        schema,
    )
    # Sibling keyword next to $ref must also enforce type
    assert_invalid({"item": {"id": "ok", "extra": "not-int"}}, schema, "ref-sibling")
    assert_invalid({"item": {"id": "x"}}, schema, "ref-minLength")

    # Missing ref and cyclic ref must return errors cleanly without RecursionError
    missing_errs = validate({}, {"$ref": "#/$defs/does_not_exist"})
    assert missing_errs
    cycle_errs = validate({}, {**schema, "$ref": "#/$defs/cycle_a"})
    assert any("cycle" in e.message.lower() for e in cycle_errs)

    prop = resolve_schema_property(schema, "item")
    assert prop is not None
    assert "properties" in prop

    # Cyclic allOf + $ref in resolve_schema_property must terminate cleanly without RecursionError
    assert resolve_schema_property({"allOf": [{"$ref": "#"}]}, "x") is None


@pytest.mark.selfcheck
def test_schema_validator_const_enum_pattern_additional_and_unevaluated() -> None:
    schema = {
        "type": "object",
        "properties": {
            "schema_version": {"const": 1},
            "mode": {"enum": ["asset", "script", "native"]},
            "mod_id": {"type": "string", "pattern": "^[a-z0-9][a-z0-9_-]{1,63}$"},
        },
        "patternProperties": {
            "^x_": {"type": "string"},
        },
        "additionalProperties": False,
    }
    assert_valid(
        {"schema_version": 1, "mode": "script", "mod_id": "oakvale_eco", "x_note": "ok"},
        schema,
    )
    assert_invalid({"schema_version": 2, "mode": "script", "mod_id": "ok_mod"}, schema)
    assert_invalid({"schema_version": 1, "mode": "bogus", "mod_id": "ok_mod"}, schema)
    assert_invalid({"schema_version": 1, "mode": "asset", "mod_id": "../bad"}, schema)
    assert_invalid(
        {"schema_version": 1, "mode": "asset", "mod_id": "ok_mod", "unknown": 1},
        schema,
    )
    # ECMA-262 `$` must reject trailing newlines in BOTH pattern and patternProperties
    assert_invalid(
        {"schema_version": 1, "mode": "asset", "mod_id": "ok_mod\n"},
        schema,
        "ecma-pattern-trailing-newline",
    )
    pp_nl_schema = {
        "type": "object",
        "patternProperties": {"^x_[a-z]+$": {"type": "string"}},
        "additionalProperties": False,
    }
    assert_valid({"x_ok": "v"}, pp_nl_schema)
    assert_invalid({"x_ok\n": "v"}, pp_nl_schema, "ecma-patternProperties-trailing-newline")

    # Malformed regex in pattern and patternProperties must produce SchemaError, never crash
    assert validate("abc", {"pattern": "[unclosed"})
    assert validate({"k": 1}, {"patternProperties": {"[unclosed": {"type": "integer"}}})

    # unevaluatedProperties across allOf + boolean `true` subschema (Draft 2020-12 produces no annotations)
    uneval_schema = {
        "allOf": [
            {"type": "object", "properties": {"a": {"type": "integer"}}},
            {"type": "object", "properties": {"b": {"type": "string"}}},
        ],
        "unevaluatedProperties": False,
    }
    assert_valid({"a": 1, "b": "hi"}, uneval_schema)
    assert_invalid({"a": 1, "b": "hi", "c": 3}, uneval_schema)
    assert_invalid({"foo": 1}, {"allOf": [True], "unevaluatedProperties": False})
    assert_invalid({"foo": 1}, {"anyOf": [True], "unevaluatedProperties": False})
    assert_invalid(
        {"a": 1, "evil": 2},
        {"if": True, "then": {"properties": {"a": {"type": "integer"}}}, "unevaluatedProperties": False},
    )
    assert_invalid(
        {"x": 1, "evil": 2},
        {"dependentSchemas": {"x": True}, "unevaluatedProperties": False},
    )


@pytest.mark.selfcheck
def test_schema_validator_combinators_oneof_anyof_allof_not_if() -> None:
    one_of_schema = {
        "oneOf": [
            {"type": "integer", "multipleOf": 3},
            {"type": "integer", "multipleOf": 5},
        ]
    }
    assert_valid(9, one_of_schema)
    assert_valid(10, one_of_schema)
    assert_invalid(15, one_of_schema, "oneOf-matches-two")
    assert_invalid(7, one_of_schema, "oneOf-matches-zero")

    cond_schema = {
        "type": "object",
        "if": {"properties": {"op": {"const": "clamp"}}, "required": ["op"]},
        "then": {
            "anyOf": [{"required": ["min"]}, {"required": ["max"]}],
            "not": {"required": ["forbidden"]},
        },
        "else": {"required": ["value"]},
    }
    assert_valid({"op": "clamp", "min": 0}, cond_schema)
    assert_invalid({"op": "clamp"}, cond_schema)
    assert_invalid({"op": "clamp", "min": 0, "forbidden": True}, cond_schema)
    assert_valid({"op": "add", "value": 5}, cond_schema)
    assert_invalid({"op": "add"}, cond_schema)

    # Exact Decimal multipleOf: handles 0.3/0.1, rejects 1e9+0.5/1, never overflows 1e308/1e-308
    assert_valid(0.3, {"multipleOf": 0.1})
    assert_invalid(1_000_000_000.5, {"multipleOf": 1}, "large-float-multipleOf")
    assert_valid(1e308, {"multipleOf": 1e-308})
    # Private helper direct edge guards: non-positive divisor & bool must cleanly return False
    assert _is_decimal_multiple(10, 0) is False
    assert _is_decimal_multiple(10, -2) is False
    assert _is_decimal_multiple(True, 1) is False
    assert _is_decimal_multiple(10, True) is False


@pytest.mark.selfcheck
def test_schema_validator_arrays_numeric_bounds_and_rfc3339() -> None:
    schema = {
        "type": "object",
        "properties": {
            "vec3": {
                "type": "array",
                "prefixItems": [{"type": "number"}, {"type": "number"}, {"type": "number"}],
                "items": False,
                "minItems": 3,
                "maxItems": 3,
            },
            "tags": {
                "type": "array",
                "items": {"type": "string"},
                "uniqueItems": True,
                "contains": {"const": "core"},
            },
            "score": {"type": "number", "minimum": 0, "exclusiveMaximum": 100},
            "ts": {"type": "string", "format": "date-time"},
            "url": {"type": "string", "format": "uri"},
        },
    }
    assert_valid(
        {
            "vec3": [1.0, 2.0, 3.5],
            "tags": ["core", "eco"],
            "score": 99.5,
            "ts": "2026-12-09T20:00:00+02:00",
            "url": "https://example.invalid/mod",
        },
        schema,
    )
    assert_invalid({"vec3": [1.0, 2.0, 3.0, 4.0]}, schema, "tuple-extra-item")
    assert_invalid({"tags": ["core", "core"]}, schema, "duplicate-uniqueItems")
    assert_invalid({"tags": ["eco"]}, schema, "missing-contains")
    assert_invalid({"score": 100}, schema, "exclusiveMaximum")
    assert_invalid({"ts": "2026-12-09"}, schema, "date-only-not-rfc3339")
    assert_invalid({"ts": "2026-13-99T00:00:00Z"}, schema, "invalid-calendar-date")
    assert_invalid({"url": "not a uri"}, schema, "bad-uri")
    assert_invalid({"url": "https://example.invalid/mod\n"}, schema, "uri-trailing-nl")
    assert is_valid_rfc3339("2026-12-09T20:00:00Z")
    assert is_valid_rfc3339("2026-12-09t20:00:00z")
    assert not is_valid_rfc3339("2026-12-09T20:00:00")
    assert not is_valid_rfc3339("2026-12-09T20:00:00Z\n")
    assert not is_valid_rfc3339("2026-02-29T00:00:00Z")
    assert not is_valid_rfc3339("2026-12-09T20:00:00+25:00")
    assert is_valid_uri("https://example.invalid/mod")
    assert not is_valid_uri("https://example.invalid/mod\n")


@pytest.mark.selfcheck
def test_fixtures_manifest_patch_load_order_and_write_mod(tmp_path: Path) -> None:
    mf = make_manifest("oakvale_eco", version="1.2.3")
    patch = make_patch("Media/Data/Items.bxml", [make_patch_op("add", value=5)])
    lo = make_load_order([{"mod_id": "oakvale_eco", "enabled": True, "priority": 0}])

    mod_dir = write_mod(
        tmp_path,
        "oakvale_eco",
        manifest=mf,
        patches={"items.patch.json": patch},
        scripts={"main.lua": make_lua_script("valid")},
        assets={"Media/Data/empty.bin": b"\x01\x02"},
    )
    assert (mod_dir / "manifest.json").is_file()
    assert (mod_dir / "config.defaults.toml").is_file()
    assert (mod_dir / "patches" / "items.patch.json").is_file()
    assert (mod_dir / "scripts" / "main.lua").is_file()
    assert (mod_dir / "assets" / "Media" / "Data" / "empty.bin").read_bytes() == b"\x01\x02"
    assert json.loads((mod_dir / "manifest.json").read_text(encoding="utf-8"))["mod_id"] == "oakvale_eco"
    assert lo["generated_by"] == "mo2"

    # Serde externally-tagged TypedValue enum JSON unwrapping in extract_first_numeric_attr_target
    serde_bxml = {
        "root": {
            "tag": "Items",
            "children": [
                {
                    "tag": "Weapon",
                    "attrs": {
                        "id": {"String": "iron_blade"},
                        "is_unique": {"Bool": True},
                        "base_damage": {"I32": 25},
                    },
                }
            ],
        }
    }
    assert extract_first_numeric_attr_target(serde_bxml) == (
        "Items/Weapon[@id='iron_blade']/@base_damage",
        "base_damage",
    )
    list_serde_bxml = {
        "tag": "Items",
        "children": [
            {
                "tag": "Weapon",
                "attributes": [
                    {"name": "id", "value": {"String": "oak_bow"}},
                    {"name": "weight", "value": {"F32": 3.5}},
                ],
            }
        ],
    }
    assert extract_first_numeric_attr_target(list_serde_bxml) == (
        "Items/Weapon[@id='oak_bow']/@weight",
        "weight",
    )


@pytest.mark.selfcheck
def test_fixtures_lua_script_variants() -> None:
    valid = make_lua_script("valid")
    syntax_err = make_lua_script("syntax_error")
    escape = make_lua_script("sandbox_escape")
    loop = make_lua_script("infinite_loop")
    mem = make_lua_script("memory_bomb")

    assert len({valid, syntax_err, escape, loop, mem}) == 5
    assert "<const>" in valid and "//" in valid
    assert "function broken_handler(" in syntax_err
    assert "io.open" in escape and "os.execute" in escape and "debug.getinfo" in escape
    assert "while true do" in loop
    assert "string.rep" in mem


@pytest.mark.selfcheck
def test_fixtures_grub_modelbin_and_corrupt_variant() -> None:
    raw = make_grub_modelbin(include_unknown_tag=True)
    magic, major, minor, _flags, count = struct.unpack_from("<4sBBHI", raw, 0)
    assert magic == b"burG"
    assert (major, minor) == (1, 1)
    assert count == 5
    for tag in (b"Modl", b"Skel", b"Mrph", b"Mesh", b"Xyz1"):
        assert tag in raw

    bad = make_corrupt_modelbin()
    assert not bad.startswith(b"burG")


@pytest.mark.selfcheck
def test_fixtures_zip_store_deflate_and_lzx_21_22(tmp_path: Path) -> None:
    for compress in (False, True):
        data = make_zip_bytes({"Media/a.txt": b"hello", "Media/b.txt": b"world"}, compress=compress)
        zpath = tmp_path / f"std_{compress}.zip"
        zpath.write_bytes(data)
        with zipfile.ZipFile(zpath, "r") as zf:
            assert zf.testzip() is None
            assert set(zf.namelist()) == {"Media/a.txt", "Media/b.txt"}
            assert zf.read("Media/a.txt") == b"hello"

    for method in (21, 22):
        tricky_payload = b"HEAD" + b"PK\x01\x02" + b"\x99" * 24
        lzx_bytes = make_lzx_zip_bytes("Media/Data/mesh.bin", method=method, payload=tricky_payload)
        eocd = lzx_bytes.rfind(b"PK\x05\x06")
        assert eocd != -1
        cdh = struct.unpack_from("<I", lzx_bytes, eocd + 16)[0]
        assert lzx_bytes[0:4] == b"PK\x03\x04"
        assert lzx_bytes[cdh : cdh + 4] == b"PK\x01\x02"
        assert struct.unpack_from("<H", lzx_bytes, 8)[0] == method
        assert struct.unpack_from("<H", lzx_bytes, cdh + 10)[0] == method
        assert tricky_payload in lzx_bytes


@pytest.mark.selfcheck
def test_fixtures_sqlite_slt_and_encrypted_slt(tmp_path: Path) -> None:
    slt_path = make_sqlite_slt(tmp_path / "game.slt")
    assert slt_path.read_bytes().startswith(b"SQLite format 3\x00")
    conn = sqlite3.connect(str(slt_path))
    try:
        tables = {
            row[0]
            for row in conn.execute("SELECT name FROM sqlite_master WHERE type='table'")
        }
    finally:
        conn.close()
    assert {"Weapons", "Vendors"}.issubset(tables)

    empty_slt = make_sqlite_slt(tmp_path / "empty.slt", tables={})
    assert empty_slt.read_bytes().startswith(b"SQLite format 3\x00")

    enc = make_encrypted_slt_bytes(128)
    assert len(enc) == 128
    assert enc.startswith(b"TFIT")
    assert not enc.startswith(b"SQLite format 3\x00")


@pytest.mark.selfcheck
def test_fixtures_fxcs_cosave_header_and_crc() -> None:
    good = make_fxcs_cosave_bytes({"mod_b:k": b"22", "mod_a:k": b"1"})
    magic, version, _flags, count, crc = struct.unpack_from("<4sHHII", good, 0)
    assert magic == b"FXCS"
    assert version == 1
    assert count == 2
    assert crc == (zlib.crc32(good[16:]) & 0xFFFFFFFF)
    # Deterministic sorted key ordering: mod_a:k precedes mod_b:k
    assert good.find(b"mod_a:k") < good.find(b"mod_b:k")

    bad = make_fxcs_cosave_bytes({"mod_a:k": b"1"}, corrupt_crc=True)
    bad_crc = struct.unpack_from("<I", bad, 12)[0]
    assert bad_crc != (zlib.crc32(bad[16:]) & 0xFFFFFFFF)


@pytest.mark.selfcheck
def test_fixtures_mock_mo2_tree_and_vdf_and_shim(tmp_path: Path) -> None:
    tree = make_mock_mo2_tree(tmp_path)
    assert tree["fable_ext_mods"].is_dir()
    assert (tree["game_dir"] / "Fable.exe").is_file()
    vdf_paths = parse_vdf_paths(tree["vdf"].read_text(encoding="utf-8"))
    assert len(vdf_paths) == 1
    assert Path(vdf_paths[0]) == tree["steam_root"]

    with Mo2ShimEnvironment(tmp_path / "_qt") as env:
        mobase = env.mobase
        # Verify IPluginDiagnose does NOT inherit IPlugin (MO2 C++ contract)
        assert not issubclass(mobase.IPluginDiagnose, mobase.IPlugin)
        assert mobase.ModDataChecker.VALID != mobase.ModDataChecker.FIXABLE
        assert mobase.ModDataChecker.FIXABLE != mobase.ModDataChecker.INVALID

        ft = build_file_tree(["FableExtMods/mod_a/manifest.json", "FableExtMods/mod_a/scripts/a.lua"])
        assert ft.exists("fableextmods/MOD_A/manifest.json")
        sub = ft.find("FableExtMods")
        assert sub is not None and sub.isDir()

        org = FakeOrganizer(
            game_dir=tree["game_dir"],
            mods_path=tree["mo2_mods"],
            overwrite_path=tree["mo2_overwrite"],
            mods=[FakeModInterface("mod_a", tree["mo2_mods"] / "mod_a", priority=0)],
        )
        # MO2 v2.5 2-arg registerFeature(feature, priority) AND 3-arg registerFeature(game, feature, priority)
        checker_v25 = mobase.ModDataChecker()
        org.gameFeatures().registerFeature(checker_v25, 0)
        assert find_game_feature(object(), org, mobase.ModDataChecker) is checker_v25

        checker_3arg = mobase.ModDataChecker()
        org.gameFeatures().registerFeature(None, checker_3arg)
        assert find_game_feature(object(), org, mobase.ModDataChecker) is checker_3arg

        # IFileTree.move FAIL_IF_EXISTS must leave entry untouched in original parent
        ft_fail = build_file_tree(["dir1/a.txt", "dir2/a.txt"])
        src_entry = ft_fail.find("dir1/a.txt")
        assert src_entry is not None
        assert ft_fail.move(src_entry, "dir2/a.txt", mobase.IFileTree.InsertPolicy.FAIL_IF_EXISTS) is False
        assert ft_fail.exists("dir1/a.txt") and src_entry.parent() is ft_fail.find("dir1")

        # IFileTree.move(entry, "mod_a", MERGE) merges directly into root mod_a (not mod_a/mod_a)
        ft_merge = build_file_tree(["mod_a/old.txt", "FableExtMods/mod_a/new.txt"])
        nested_mod = ft_merge.find("FableExtMods/mod_a")
        assert nested_mod is not None
        assert ft_merge.move(nested_mod, "mod_a", mobase.IFileTree.InsertPolicy.MERGE) is True
        assert ft_merge.exists("mod_a/old.txt") and ft_merge.exists("mod_a/new.txt")
        assert not ft_merge.exists("mod_a/mod_a")
        assert "mod_a/new.txt" in ft_merge
        assert ft_merge["mod_a/new.txt"].name() == "new.txt"

        # IFileTree.insert and FileTreeEntry.pathFrom(unrelated_root) == ""
        orphan = ft_merge.createOrphanTree("extra_dir")
        orphan.addFile("x.bin")
        assert ft_merge.insert(orphan) is True
        assert ft_merge.exists("extra_dir/x.bin")
        unrelated = build_file_tree(["other/z.txt"])
        entry_x = ft_merge.find("extra_dir/x.bin")
        assert entry_x is not None and entry_x.pathFrom(unrelated) == ""

        # IFileTree.move into non-existent subdir under itself must return False without creating cycle
        ft_cyc = build_file_tree(["dir_a/file.txt"])
        dir_a = ft_cyc.find("dir_a")
        assert dir_a is not None
        assert ft_cyc.move(dir_a, "dir_a/new_sub/moved") is False
        assert dir_a.parent() is ft_cyc
        assert not ft_cyc.exists("dir_a/new_sub")
        assert dir_a.path() == "dir_a"

        # IFileTree.move descending through an existing file must return False (no ValueError, source intact)
        ft_fanc = build_file_tree(["a.txt", "b.txt"])
        b_ent = ft_fanc.find("b.txt")
        assert b_ent is not None
        assert ft_fanc.move(b_ent, "a.txt/sub/c.txt") is False
        assert ft_fanc.exists("b.txt") and b_ent.parent() is ft_fanc

        # QDir SortFlag.Time newest-first, Reversed oldest-first, Unsorted (0x03) raw order, case-insensitive glob
        qdir_cls = env.modules["PyQt6.QtCore"].QDir
        sort_dir = tmp_path / "qdir_sort"
        sort_dir.mkdir()
        f_old = sort_dir / "OLDER.ZIP"
        f_new = sort_dir / "newer.zip"
        f_old.write_bytes(b"old")
        f_new.write_bytes(b"new")
        os.utime(f_old, (1_700_000_000, 1_700_000_000))
        os.utime(f_new, (1_700_001_000, 1_700_001_000))
        q_entries = qdir_cls(sort_dir).entryList(["*.zip"], qdir_cls.Filter.Files, qdir_cls.SortFlag.Time)
        assert q_entries == ["newer.zip", "OLDER.ZIP"]
        q_rev = qdir_cls(sort_dir).entryList(
            ["*.zip"], qdir_cls.Filter.Files, qdir_cls.SortFlag.Time | qdir_cls.SortFlag.Reversed
        )
        assert q_rev == ["OLDER.ZIP", "newer.zip"]

        unsort_dir = tmp_path / "qdir_unsorted"
        unsort_dir.mkdir()
        for nm in ("alpha.zip", "beta.zip", "gamma.zip"):
            (unsort_dir / nm).write_bytes(nm.encode("ascii"))
        raw_order = [p.name for p in unsort_dir.iterdir() if p.is_file()]
        for idx, nm in enumerate(raw_order):
            ts = 1_700_000_000 + (idx * 1000)
            os.utime(unsort_dir / nm, (ts, ts))
        # mtime descending is reversed(raw_order), whereas SortFlag.Unsorted (0x03) preserves raw_order
        assert qdir_cls(unsort_dir).entryList(
            ["*.zip"], qdir_cls.Filter.Files, qdir_cls.SortFlag.Time
        ) == list(reversed(raw_order))
        assert (
            qdir_cls(unsort_dir).entryList(
                ["*.zip"], qdir_cls.Filter.Files, qdir_cls.SortFlag.Unsorted
            )
            == raw_order
        )

    # Sibling module imported from plugin directory is cleaned up from sys.modules on __exit__
    plug_dir = tmp_path / "synth_mo2_plug"
    plug_dir.mkdir()
    (plug_dir / "_synth_sibling_helper_e2e.py").write_text("VALUE = 42\n", encoding="utf-8")
    (plug_dir / "plug_with_helper.py").write_text(
        "import mobase\n"
        "import _synth_sibling_helper_e2e\n"
        "class P(mobase.IPlugin):\n"
        "    def name(self): return str(_synth_sibling_helper_e2e.VALUE)\n"
        "def createPlugin(): return P()\n",
        encoding="utf-8",
    )
    with Mo2ShimEnvironment(tmp_path / "_qt2") as env2:
        loaded = env2.load_plugins(plug_dir / "plug_with_helper.py")
        assert loaded and loaded[0].name() == "42"
        assert "_synth_sibling_helper_e2e" in sys.modules
    assert "_synth_sibling_helper_e2e" not in sys.modules


@pytest.mark.selfcheck
def test_fixtures_mock_crash_report_zip(tmp_path: Path) -> None:
    zip_path = make_mock_crash_report_zip(tmp_path / "crash_report_20261209_120000.zip")
    with zipfile.ZipFile(zip_path, "r") as zf:
        assert zf.testzip() is None
        names = set(zf.namelist())
        assert {
            "crash.dmp",
            "attribution.json",
            "load_order.json",
            "mod_graph.json",
            "domains.json",
            "environment.json",
            "recent_logs.jsonl",
        }.issubset(names)
        assert zf.read("crash.dmp").startswith(b"MDMP")
        attr = json.loads(zf.read("attribution.json").decode("utf-8"))
        assert attr["mod_id"] == "ci_faulty_native"
        assert attr["code"] == "FX-E405"
        log_lines = [
            line for line in zf.read("recent_logs.jsonl").decode("utf-8").splitlines() if line.strip()
        ]
        assert len(log_lines) == 250
        assert json.loads(log_lines[-1])["level"] == "ERROR"


@pytest.mark.selfcheck
def test_diagnostics_valid_six_fields_and_check_envelope() -> None:
    assert len(LOCKED_FX_ERROR_CODES) == 58
    assert SPEC_LOCKED_CODES.issubset(set(LOCKED_FX_ERROR_CODES))

    clean_report = {
        "schema_version": 1,
        "ok": True,
        "load_order": ["mod_a", {"mod_id": "mod_b", "priority": 1}],
        "diagnostics": [
            {
                "code": "FX-E205",
                "severity": "info",
                "what": "LWW scalar set override",
                "mods": ["mod_a", "mod_b"],
                "why": "Both mods used set on same attribute",
                "how_to_fix": "Use multiply/add for composable merging",
            }
        ],
        "summary": {"errors": 0, "warnings": 0, "info": 1},
    }
    assert_no_errors(clean_report)
    assert extract_load_order_ids(clean_report) == ["mod_a", "mod_b"]
    found = assert_has_diagnostic(clean_report, "FX-E205", severity="info", mods_include=["mod_a", "mod_b"])
    assert found["code"] == "FX-E205"


@pytest.mark.selfcheck
def test_diagnostics_catches_missing_fields_bad_code_and_summary_drift() -> None:
    bad_diag = {
        "code": "ERR-1",
        "severity": "fatal",
        "what": "",
        "mods": ["valid_mod", ""],
        "why": "reason",
        # missing how_to_fix
    }
    diag_errs = validate_diagnostic(bad_diag)
    assert len(diag_errs) >= 4

    drifted_envelope = {
        "schema_version": True,
        "ok": True,
        "load_order": [],
        "diagnostics": [
            {
                "code": "FX-E104",
                "severity": "error",
                "what": "Dependency cycle",
                "mods": ["a", "b"],
                "why": "a depends on b and b depends on a",
                "how_to_fix": "Break the cycle",
            }
        ],
        "summary": {"errors": 0, "warnings": 0, "info": 0},
    }
    env_errs = validate_check_envelope(drifted_envelope)
    assert any("schema_version" in e for e in env_errs)
    assert any("summary.errors" in e for e in env_errs)
    assert any("ok=True" in e for e in env_errs)
    with pytest.raises(AssertionError):
        assert_check_envelope(drifted_envelope)

    # Trailing newline in diagnostic code must be rejected
    nl_diag = {
        "code": "FX-E101\n",
        "severity": "error",
        "what": "Bad manifest",
        "mods": ["a"],
        "why": "Newline in code",
        "how_to_fix": "Fix code",
    }
    assert validate_diagnostic(nl_diag), "Diagnostic code with trailing newline must be rejected"

    # strict=True must still reject ok=False when errors==0 and warnings==0
    bad_strict_zero = {
        "schema_version": 1,
        "ok": False,
        "load_order": [],
        "diagnostics": [],
        "summary": {"errors": 0, "warnings": 0, "info": 0},
    }
    assert validate_check_envelope(bad_strict_zero, strict=True)
    # strict=True allows ok=False when errors==0 and warnings>0
    ok_strict_warn = {
        "schema_version": 1,
        "ok": False,
        "load_order": [],
        "diagnostics": [
            {
                "code": "FX-E210",
                "severity": "warning",
                "what": "Override warning",
                "mods": ["a", "b"],
                "why": "Whole-file after patch",
                "how_to_fix": "Reorder",
            }
        ],
        "summary": {"errors": 0, "warnings": 1, "info": 0},
    }
    assert validate_check_envelope(ok_strict_warn, strict=True) == []


@pytest.mark.selfcheck
def test_yaml_lite_toml_workflow_matrix_tabs_and_secrets(tmp_path: Path) -> None:
    toml_file = tmp_path / "sample.toml"
    toml_file.write_text('[workspace]\nresolver = "2"\n', encoding="utf-8")
    assert load_toml(toml_file)["workspace"]["resolver"] == "2"

    wf_file = tmp_path / "ci.yml"
    wf_file.write_text(
        "name: Sample CI\n"
        "on:\n"
        "  push:\n"
        "    branches: [main]\n"
        "  pull_request:\n"
        "jobs:\n"
        "  build:\n"
        "    strategy:\n"
        "      matrix:\n"
        "        os: [ubuntu-latest, windows-latest]\n"
        "    runs-on: ${{ matrix.os }}\n"
        "    steps:\n"
        "      - name: Checkout\n"
        "        uses: actions/checkout@v4\n"
        "      - name: Windows dumpbin # comment with : colon\n"
        "        if: runner.os == 'Windows' && github.event_name != 'pull_request'\n"
        "        run: |\n"
        "          dumpbin /exports version.dll\n"
        "          echo 'done: #not-a-comment'\n"
        "      - name: Linux check\n"
        "        if: runner.os == 'Linux' && github.event_name != 'pull_request'\n"
        "        run: echo linux-only\n"
        "      - name: Bad secret in if\n"
        "        if: secrets.CLOUDFLARE_API_TOKEN != ''\n"
        "        continue-on-error: true\n"
        "        run: echo nope\n"
        "      - name: Bad bracket secret in if\n"
        "        if: ${{ secrets['CLOUDFLARE_API_TOKEN'] != '' }}\n"
        "        run: echo bracket-nope\n"
        "      - name: Leaky OS disjunction\n"
        "        if: runner.os == 'Windows' || github.event_name == 'workflow_dispatch'\n"
        "        run: echo leaky-or\n"
        "      - name: Parenthesized non-OS disjunction under Windows AND\n"
        "        if: runner.os == 'Windows' && (github.event_name == 'push' || github.event_name == 'workflow_dispatch')\n"
        "        run: echo safe-win-and\n",
        encoding="utf-8",
    )
    wf = load_workflow(wf_file)
    assert wf.name == "Sample CI"
    assert wf.triggers() == {"push", "pull_request"}
    jobs = wf.jobs()
    assert set(jobs["build"].resolved_runners) == {"ubuntu-latest", "windows-latest"}
    win_steps = wf.find_steps(lambda _j, s: bool(s.run and "dumpbin" in s.run))
    assert len(win_steps) == 1
    assert win_steps[0][1].effective_os_scope(win_steps[0][0]) == "windows"
    assert "echo 'done: #not-a-comment'" in (win_steps[0][1].run or "")
    lin_steps = wf.find_steps(lambda _j, s: bool(s.run and "linux-only" in s.run))
    assert len(lin_steps) == 1
    assert lin_steps[0][1].effective_os_scope(lin_steps[0][0]) == "linux"
    leaky_steps = wf.find_steps(lambda _j, s: bool(s.run and "leaky-or" in s.run))
    assert len(leaky_steps) == 1
    assert leaky_steps[0][1].effective_os_scope(leaky_steps[0][0]) == "both"
    safe_and_steps = wf.find_steps(lambda _j, s: bool(s.run and "safe-win-and" in s.run))
    assert len(safe_and_steps) == 1
    assert safe_and_steps[0][1].effective_os_scope(safe_and_steps[0][0]) == "windows"
    assert len(wf.secrets_in_if_expressions()) == 2
    assert jobs["build"].steps[3].continue_on_error is True

    # YAML 1.2 document-end marker `...` (plain & with inline/trailing comments), while rejecting post-`...` garbage
    doc_end_plain = parse_yaml_text(
        "---\n"
        "name: Docs\n"
        "on: [push]\n"
        "jobs:\n"
        "  b:\n"
        "    runs-on: ubuntu-latest\n"
        "    steps:\n"
        "      - run: echo ok\n"
        "...\n"
    )
    assert doc_end_plain["name"] == "Docs"
    doc_end_comment = parse_yaml_text(
        "name: Docs\n"
        "on: [push]\n"
        "... # end of document\n"
        "# trailing comment\n"
    )
    assert doc_end_comment["name"] == "Docs"
    with pytest.raises(YamlParseError):
        parse_yaml_text("name: Docs\n...\nextra: garbage\n")
    with pytest.raises(YamlParseError):
        parse_yaml_text("name: Docs\n  ...\n")

    # Double-quoted YAML backslash escapes (Windows paths & trailing escaped backslash before comment)
    escaped = parse_yaml_text(
        'win_dir: "C:\\\\Windows\\\\" # trailing comment\n'
        'win_path: "C:\\\\new\\\\test"\n'
        'lit_nl: "a\\\\nb"\n'
    )
    assert escaped["win_dir"] == "C:\\Windows\\"
    assert escaped["win_path"] == "C:\\new\\test"
    assert escaped["lit_nl"] == "a\\nb"

    # Tab indentation and misaligned sibling indentation MUST raise YamlParseError (never silently truncate)
    with pytest.raises(YamlParseError):
        parse_yaml_text("name: bad\njobs:\n\tbuild:\n\t\truns-on: ubuntu-latest\n")
    with pytest.raises(YamlParseError):
        parse_yaml_text(
            "name: TruncTest\n"
            "on: [push]\n"
            "jobs:\n"
            "  ok_job:\n"
            "    runs-on: ubuntu-latest\n"
            " misaligned_job:\n"
            "   runs-on: windows-latest\n"
        )


@pytest.mark.selfcheck
def test_pe_and_def_source_scan_and_docs_html_helpers(tmp_path: Path) -> None:
    # .def parser (including spaced forwarders around `=`)
    def_text = (
        "LIBRARY version\n"
        "EXPORTS\n"
        "  ; comment line\n"
        "  GetFileVersionInfoW @1\n"
        "  VerQueryValueW=proxy_VerQueryValueW @2\n"
        "  SpacedFwd = C:\\Windows\\System32\\version.VerFindFileA @7\n"
        "  GetFileVersionInfoW @3 ; duplicate\n"
    )
    parsed = parse_def_exports_text(def_text)
    assert "GetFileVersionInfoW" in parsed.exports
    assert "SpacedFwd" in parsed.exports
    assert "proxy_VerQueryValueW" in parsed.forwarders
    assert "C:\\Windows\\System32\\version.VerFindFileA" in parsed.forwarders
    assert parsed.duplicates == ["GetFileVersionInfoW"]
    assert len(VERSION_DLL_EXPORTS) == 17
    assert len(WINHTTP_CORE_EXPORTS) >= 20

    # Pure-Python PE64 Export Address Table reader
    dll_path = tmp_path / "synthetic.dll"
    dll_path.write_bytes(build_synthetic_pe64_dll(["fablex_bootstrap", "fablex_tick"]))
    assert read_pe64_exports(dll_path) == ["fablex_bootstrap", "fablex_tick"]

    # Comment-stripping source scanners preserve strings while removing comments (including CRLF `\` continuations)
    rust_src = (
        "// Never hook NtCreateFile directly!\n"
        "/* outer /* nested NtCreateFile */ end */\n"
        'let sym = "XInputGetState";\n'
        'let raw = r#"/* not a comment */"#;\n'
    )
    stripped_rs = strip_rust_comments(rust_src)
    assert "NtCreateFile" not in stripped_rs
    assert '"XInputGetState"' in stripped_rs
    assert "/* not a comment */" in stripped_rs

    # Raw-string-aware mask_rust_string_literals masks string contents while preserving real code
    raw_call_rs = (
        'let _msg = r#"Dynamically resolving "XInputGetState(0)" via GetProcAddress"#;\n'
        "let _quote_char = '\"';\n"
        "real_code_call(1);\n"
    )
    masked_rs = mask_rust_string_literals(raw_call_rs)
    assert "XInputGetState" not in masked_rs
    assert "real_code_call(1);" in masked_rs
    assert "XInputGetState(0)" in mask_rust_string_literals(
        'let _s = r#"safe"#; XInputGetState(0);'
    )

    c_src = (
        "// Never return EXCEPTION_EXECUTE_HANDLER\n"
        "// CRLF continuation \\\r\nSTILL_COMMENT_TOKEN\r\n"
        "/* block EXCEPTION_EXECUTE_HANDLER */\n"
        "return EXCEPTION_CONTINUE_SEARCH;\n"
    )
    stripped_c = strip_c_comments(c_src)
    assert "EXCEPTION_EXECUTE_HANDLER" not in stripped_c
    assert "STILL_COMMENT_TOKEN" not in stripped_c
    assert "EXCEPTION_CONTINUE_SEARCH" in stripped_c

    # HTML text extraction ignores <script> & <style>
    html = (
        "<html><head><title>FableExt Docs</title>"
        "<style>.x { content: 'HIDDEN_STYLE'; }</style></head>"
        "<body><h1>FX-E104</h1><script>var s = 'HIDDEN_SCRIPT';</script><p>Cycle</p></body></html>"
    )
    title, visible = extract_html_text(html)
    assert title == "FableExt Docs"
    assert "FX-E104" in visible and "Cycle" in visible
    assert "HIDDEN_SCRIPT" not in visible and "HIDDEN_STYLE" not in visible

    (tmp_path / "dist").mkdir()
    (tmp_path / "dist" / "index.html").write_text(html, encoding="utf-8")
    agg = aggregate_docs_dist_text(tmp_path / "dist")
    assert Path("index.html") in agg


@pytest.mark.selfcheck
def test_cli_runner_c11_and_cpp17_probes(tmp_path: Path) -> None:
    hdr = tmp_path / "mini_abi.h"
    hdr.write_text(
        "#pragma once\n"
        "#include <stdint.h>\n"
        "#ifdef __cplusplus\n"
        'extern "C" {\n'
        "#endif\n"
        "typedef const void *(*MiniQueryFn)(void *ctx, uint32_t domain_id, uint32_t min_ver);\n"
        "typedef struct { uint32_t struct_size; MiniQueryFn query_domain; } MiniHeader;\n"
        "#ifdef __cplusplus\n"
        "}\n"
        "#endif\n",
        encoding="utf-8",
    )
    c_ok = compile_c_probe(
        '#include "mini_abi.h"\n_Static_assert(sizeof(MiniHeader) >= 8, "size");\n',
        include_dirs=[tmp_path],
        tmp_path=tmp_path,
        extra_flags=("-Wpedantic",),
        cpp=False,
    )
    assert c_ok.returncode == 0, c_ok.stderr

    cpp_ok = compile_c_probe(
        '#include "mini_abi.h"\n'
        "#include <type_traits>\n"
        "template <typename T> struct FnRet;\n"
        "template <typename R, typename... A> struct FnRet<R (*)(A...)> { using type = R; };\n"
        "using QD = decltype(static_cast<const MiniHeader *>(nullptr)->query_domain);\n"
        'static_assert(std::is_same_v<typename FnRet<QD>::type, const void *>, "ret");\n',
        include_dirs=[tmp_path],
        tmp_path=tmp_path,
        cpp=True,
        syntax_only=True,
    )
    assert cpp_ok.returncode == 0, cpp_ok.stderr

    c_bad = compile_c_probe(
        '#include "mini_abi.h"\n_Static_assert(sizeof(MiniHeader) == 99, "fail");\n',
        include_dirs=[tmp_path],
        tmp_path=tmp_path,
        syntax_only=True,
        cpp=False,
    )
    assert c_bad.returncode != 0


@pytest.mark.selfcheck
def test_run_e2e_help_and_list_from_tmp_cwd() -> None:
    tmp_cwd = Path(tempfile.gettempdir())
    help_res = run_cmd([sys.executable, RUN_E2E_PATH, "--help"], cwd=tmp_cwd, timeout=30.0)
    assert help_res.returncode == 0, help_res.stderr
    assert "--tier" in help_res.stdout
    assert "--selfcheck" in help_res.stdout

    list_res = run_cmd(
        [sys.executable, RUN_E2E_PATH, "--list", "--selfcheck"], cwd=tmp_cwd, timeout=30.0
    )
    assert list_res.returncode == 0, list_res.stderr
    assert "test_run_e2e_help_and_list_from_tmp_cwd" in list_res.stdout


@pytest.mark.selfcheck
def test_run_e2e_invalid_tier_and_zero_collected_exit_nonzero() -> None:
    tmp_cwd = Path(tempfile.gettempdir())
    bad_tier = run_cmd([sys.executable, RUN_E2E_PATH, "--tier", "9"], cwd=tmp_cwd, timeout=30.0)
    assert bad_tier.returncode == 2

    dup_tier = run_cmd(
        [sys.executable, RUN_E2E_PATH, "--list", "--tier", "1", "--tier", "2"],
        cwd=tmp_cwd,
        timeout=30.0,
    )
    assert dup_tier.returncode == 2
    assert "once" in dup_tier.stderr.lower()

    bad_pytest = run_cmd(
        [sys.executable, RUN_E2E_PATH, "--selfcheck"],
        cwd=tmp_cwd,
        env_extra={"FABLEX_PYTEST": "/nonexistent/definitely_missing_pytest"},
        timeout=30.0,
    )
    assert bad_pytest.returncode == 2
    assert "Traceback" not in bad_pytest.stderr

    zero_match = run_cmd(
        [sys.executable, RUN_E2E_PATH, "--selfcheck", "-k", "__guaranteed_zero_match_e2e__"],
        cwd=tmp_cwd,
        timeout=30.0,
    )
    assert zero_match.returncode == 5
