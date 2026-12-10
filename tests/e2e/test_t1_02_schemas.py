"""Tier 1 — Area 02: Locked JSON Schemas (Draft 2020-12 positive contract tests)."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest

from _helpers import (
    adapt_required_domains,
    assert_valid,
    collect_local_refs,
    make_load_order,
    make_manifest,
    make_patch,
    make_patch_op,
    resolve_pointer,
    resolve_schema_property,
)

ALL_SIX_DOMAINS: tuple[str, ...] = (
    "character",
    "ui",
    "economy",
    "npc_social",
    "combat",
    "world",
)


def _sample_tiers_value(manifest_schema: dict[str, Any]) -> Any:
    prop = resolve_schema_property(manifest_schema, "tiers")
    if isinstance(prop, dict):
        ptype = prop.get("type")
        if ptype == "object" or (isinstance(ptype, list) and "object" in ptype):
            sub_props = prop.get("properties", {})
            if isinstance(sub_props, dict) and sub_props:
                out: dict[str, Any] = {}
                for k, v in sub_props.items():
                    if isinstance(v, dict) and v.get("type") == "boolean":
                        out[k] = True
                if out:
                    return out
            return {"asset": True, "script": True, "native": False}
    return ["asset", "script"]


def _sample_keybinds_value(manifest_schema: dict[str, Any]) -> Any:
    prop = resolve_schema_property(manifest_schema, "keybinds")
    if isinstance(prop, dict):
        ptype = prop.get("type")
        if ptype == "object" or (isinstance(ptype, list) and "object" in ptype):
            return {"toggle_overlay": "F10"}
        items = prop.get("items")
        if isinstance(items, dict) and isinstance(items.get("$ref"), str):
            resolved = resolve_pointer(manifest_schema, items["$ref"])
            if isinstance(resolved, dict):
                items = resolved
        if isinstance(items, dict):
            req = items.get("required", [])
            props = items.get("properties", {})
            entry: dict[str, Any] = {}
            for key in req if isinstance(req, list) else []:
                spec = props.get(key, {}) if isinstance(props, dict) else {}
                if isinstance(spec, dict) and isinstance(spec.get("$ref"), str):
                    resolved_spec = resolve_pointer(manifest_schema, spec["$ref"])
                    if isinstance(resolved_spec, dict):
                        spec = resolved_spec
                stype = spec.get("type") if isinstance(spec, dict) else "string"
                if stype == "boolean":
                    entry[key] = True
                elif stype == "integer":
                    entry[key] = 1
                elif isinstance(spec, dict) and isinstance(spec.get("enum"), list) and spec["enum"]:
                    entry[key] = spec["enum"][0]
                elif "key" in key or "bind" in key:
                    entry[key] = "F10"
                elif key == "id":
                    entry[key] = "toggle_overlay"
                else:
                    entry[key] = "Toggle Overlay"
            if entry:
                return [entry]
    return []


@pytest.mark.tier1
def test_all_three_schemas_exist_and_draft_2020_12(repo_root: Path) -> None:
    schemas_dir = repo_root / "schemas"
    for name in ("manifest.schema.json", "patch.schema.json", "load_order.schema.json"):
        path = schemas_dir / name
        assert path.is_file(), f"Missing schema file: {path}"
        raw = path.read_bytes()
        assert b"\r\n" not in raw, f"{name} must use LF-only line endings"
        doc = json.loads(raw.decode("utf-8"))
        assert isinstance(doc, dict)
        schema_uri = doc.get("$schema", "")
        assert "2020-12" in str(schema_uri), f"{name} must declare Draft 2020-12, got {schema_uri!r}"

        # Every local $ref inside the schema must resolve cleanly (no dangling pointers)
        for ref in collect_local_refs(doc):
            target = resolve_pointer(doc, ref)
            assert isinstance(target, (dict, bool)), f"Dangling or non-schema $ref {ref!r} in {name}"


@pytest.mark.tier1
def test_manifest_schema_accepts_minimal_and_full_payloads(
    manifest_schema: dict[str, Any],
) -> None:
    minimal = make_manifest("minimal_mod", schema=manifest_schema)
    assert_valid(minimal, manifest_schema, "minimal-manifest")

    full = make_manifest(
        "oakvale_overhaul",
        name="Oakvale Complete Overhaul",
        version="1.2.3",
        schema=manifest_schema,
        author="FableAuthor",
        description="Complete Phase 0 test manifest with every optional contract field.",
        license="MIT",
        homepage="https://example.invalid/oakvale_overhaul",
        nexus_mod_id=4242,
        game_build_range=">=1.0.0",
        dependencies={"core_lib": "^1.0.0"},
        optional_dependencies={"hd_ui": "^1.0.0"},
        load_after=["base_fixes"],
        required_domains=adapt_required_domains(["economy", "ui"], manifest_schema),
        exclusive_paths=["Media/Data/Economy.slt"],
        tiers=_sample_tiers_value(manifest_schema),
        lua_limits={"max_memory_bytes": 16_777_216, "max_instructions_per_call": 1_000_000},
        keybinds=_sample_keybinds_value(manifest_schema),
    )
    assert_valid(full, manifest_schema, "full-manifest")


@pytest.mark.tier1
def test_patch_schema_accepts_all_11_operations(patch_schema: dict[str, Any]) -> None:
    operations = [
        make_patch_op(
            "set",
            "Items/Weapon[@id='sword_iron']/@base_damage",
            value=25,
            value_type="i32",
            expect_matches=1,
            allow_multi_match=False,
            on_missing="error",
            comment="Set integer damage",
        ),
        make_patch_op(
            "add",
            "Items/Weapon[@id='sword_iron']/@crit_chance",
            value=0.15,
            value_type="f32",
            on_missing="warn",
        ),
        make_patch_op(
            "multiply",
            "Items/Weapon[@id='sword_iron' and @tier='common']/@base_damage",
            value=1.25,
            value_type="f32",
            on_missing="skip",
        ),
        make_patch_op(
            "clamp",
            "Items/Weapon[@id='sword_iron']/@base_damage",
            include_value=False,
            min=5,
            max=250,
            exclusive=True,
        ),
        make_patch_op(
            "append",
            "Items/Weapons",
            value={"tag": "Weapon", "attrs": {"id": "sword_oakvale", "enabled": True}},
        ),
        make_patch_op(
            "prepend",
            "Items/Weapons",
            value={"tag": "Weapon", "attrs": {"id": "sword_starter"}},
        ),
        make_patch_op(
            "insert_before",
            "Items/Weapon[@id='sword_iron']",
            value={"tag": "Weapon", "attrs": {"id": "sword_copper"}},
        ),
        make_patch_op(
            "insert_after",
            "Items/Weapon[@id='sword_iron']",
            value={"tag": "Weapon", "attrs": {"id": "sword_steel"}},
        ),
        make_patch_op(
            "upsert",
            "Items/Weapon[@id='sword_hero']",
            value={"tag": "Weapon", "attrs": {"id": "sword_hero", "name": "Hero Blade"}},
        ),
        make_patch_op(
            "merge_attrs",
            "Items/Weapon[@id='sword_iron']",
            value={"label": "Reforged Iron", "is_magic": True},
        ),
        make_patch_op("remove", "Items/Weapon[@id='sword_rusty']", include_value=False),
        # Cover remaining value_type variants: bool, vec3, string, hash
        make_patch_op("set", "Items/Weapon[@id='sword_iron']/@tradable", value=True, value_type="bool"),
        make_patch_op("set", "Items/Weapon[@id='sword_iron']/@offset", value=[1.0, 2.0, 3.0], value_type="vec3"),
        make_patch_op("set", "Items/Weapon[@id='sword_iron']/@title", value="Iron", value_type="string"),
        make_patch_op("set", "Items/Weapon[@id='sword_iron']/@asset_hash", value="0x1234abcd", value_type="hash"),
    ]
    doc = make_patch("Media/Data/Items.bxml", operations)
    assert_valid(doc, patch_schema, "all-11-patch-ops")


@pytest.mark.tier1
def test_patch_schema_accepts_when_guards_recursive(patch_schema: dict[str, Any]) -> None:
    ops = [
        make_patch_op(
            "add",
            "Items/Weapon[@id='sword_iron']/@base_damage",
            value=5,
            when={"mod_loaded": "core_lib"},
        ),
        make_patch_op(
            "multiply",
            "Items/Weapon[@id='sword_iron']/@base_damage",
            value=1.1,
            when={"mod_not_loaded": "hardcore_mode"},
        ),
        make_patch_op(
            "set",
            "Items/Weapon[@id='sword_iron']/@tier",
            value="epic",
            when={"build_gte": "1.2.0"},
        ),
        make_patch_op(
            "add",
            "Items/Weapon[@id='sword_iron']/@base_damage",
            value=3,
            when={"attr_equals": {"path": "Items/Weapon[@id='sword_iron']/@tier", "value": "common"}},
        ),
        make_patch_op(
            "multiply",
            "Items/Weapon[@id='sword_iron']/@base_damage",
            value=1.5,
            when={
                "all": [
                    {"mod_loaded": "core_lib"},
                    {
                        "any": [
                            {"build_gte": "1.1.0"},
                            {"not": {"mod_loaded": "legacy_compat"}},
                        ]
                    },
                ]
            },
        ),
    ]
    doc = make_patch("Media/Data/Items.bxml", ops)
    assert_valid(doc, patch_schema, "recursive-when-guards")


@pytest.mark.tier1
def test_load_order_schema_accepts_all_generators(
    load_order_schema: dict[str, Any],
) -> None:
    for idx, generator in enumerate(("mo2", "cli", "standalone")):
        ts = "2026-12-09T20:00:00Z" if idx % 2 == 0 else "2026-12-09T20:00:00+00:00"
        payload = make_load_order(
            [
                {
                    "mod_id": "core_lib",
                    "enabled": True,
                    "priority": 0,
                    "staging_dir": "core_lib",
                    "real_path": "/mo2/mods/CoreLib/core_lib",
                    "source_mod_name": "Core Library",
                },
                {
                    "mod_id": "economy_tweak",
                    "enabled": False,
                    "priority": 1,
                },
            ],
            generated_by=generator,
            generated_at=ts,
            profile="Default",
            game_root="/games/Fable",
        )
        assert_valid(payload, load_order_schema, f"load-order-{generator}")


@pytest.mark.tier1
def test_manifest_schema_all_six_rpg_domains(manifest_schema: dict[str, Any]) -> None:
    manifest = make_manifest(
        "six_domains_mod",
        schema=manifest_schema,
        required_domains=adapt_required_domains(ALL_SIX_DOMAINS, manifest_schema),
    )
    assert_valid(manifest, manifest_schema, "all-six-domains")
