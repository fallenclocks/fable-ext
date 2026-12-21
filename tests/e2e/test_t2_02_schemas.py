"""Tier 2 — Area 02: Boundary Value Analysis & Negative Payloads for Locked JSON Schemas."""

from __future__ import annotations

from typing import Any

import pytest

from _helpers import (
    adapt_required_domains,
    assert_invalid,
    assert_valid,
    make_load_order,
    make_manifest,
    make_patch,
    make_patch_op,
)


@pytest.mark.tier2
def test_manifest_mod_id_boundaries_and_traversal_rejected(
    manifest_schema: dict[str, Any],
) -> None:
    # Valid BVA min (2 chars) and max (64 chars)
    assert_valid(make_manifest("ab", schema=manifest_schema), manifest_schema, "mod_id-min-2")
    assert_valid(
        make_manifest("a" + ("b" * 63), schema=manifest_schema), manifest_schema, "mod_id-max-64"
    )

    invalid_ids = [
        "",
        "a",
        "a" * 65,
        "MyMod",
        "my mod",
        "-leading_hyphen",
        "_leading_underscore",
        "../escape",
        "a/b",
        "a\\b",
    ]
    for bad_id in invalid_ids:
        assert_invalid(
            make_manifest(bad_id, schema=manifest_schema),
            manifest_schema,
            f"bad-mod_id:{bad_id!r}",
        )


@pytest.mark.tier2
def test_manifest_rejects_additional_properties_and_bad_versions(
    manifest_schema: dict[str, Any],
) -> None:
    base = make_manifest("valid_mod", schema=manifest_schema)

    assert_invalid({**base, "typo_field": True}, manifest_schema, "unknown-root-prop")
    assert_invalid({**base, "schema_version": 2}, manifest_schema, "schema_version-2")
    assert_invalid({**base, "schema_version": True}, manifest_schema, "schema_version-bool")
    assert_invalid({**base, "version": "not-semver"}, manifest_schema, "bad-semver")

    for req_key in ("schema_version", "mod_id", "name", "version"):
        missing = {k: v for k, v in base.items() if k != req_key}
        assert_invalid(missing, manifest_schema, f"missing-{req_key}")

    # #266: abi_version is optional for non-native (Lua / asset / patch) mods.
    assert_valid(
        {k: v for k, v in base.items() if k != "abi_version"},
        manifest_schema,
        "optional-abi_version",
    )
    # #267: optional requires_fablex SemVer requirement.
    assert_valid({**base, "requires_fablex": ">=0.1.0"}, manifest_schema, "valid-requires_fablex")
    assert_invalid({**base, "requires_fablex": ""}, manifest_schema, "empty-requires_fablex")

    bad_domains = adapt_required_domains(["magic_invalid"], manifest_schema)
    assert_invalid(
        {**base, "required_domains": bad_domains}, manifest_schema, "unknown-domain"
    )


@pytest.mark.tier2
def test_patch_rejects_positional_indexing_selectors(patch_schema: dict[str, Any]) -> None:
    forbidden_paths = [
        "Items/Weapon[0]/@damage",
        "Items/Weapon[3]/@damage",
        "Items/Weapon[12]",
        "Items/Weapon[last()]/@damage",
        "",
        "/Items/Weapon[@id='a']/@damage",
    ]
    for bad_path in forbidden_paths:
        patch = make_patch("Media/Data/Items.bxml", [make_patch_op("set", bad_path, value=10)])
        assert_invalid(patch, patch_schema, f"forbidden-selector:{bad_path!r}")


@pytest.mark.tier2
def test_patch_rejects_unsafe_target_vpaths_and_empty_ops(patch_schema: dict[str, Any]) -> None:
    unsafe_targets = [
        "../evil.bxml",
        "/Media/Data/Items.bxml",
        "Media/../../escape.bxml",
        "",
    ]
    for bad_target in unsafe_targets:
        assert_invalid(
            make_patch(bad_target, [make_patch_op()]),
            patch_schema,
            f"unsafe-target:{bad_target!r}",
        )

    assert_invalid(make_patch("Media/Data/Items.bxml", []), patch_schema, "empty-operations")
    assert_invalid(
        make_patch("Media/Data/Items.bxml", [make_patch_op("delete_all", value=1)]),
        patch_schema,
        "unknown-op",
    )
    assert_invalid(
        make_patch("Media/Data/Items.bxml", [make_patch_op("set", value=1, on_missing="ignore")]),
        patch_schema,
        "bad-on_missing",
    )
    assert_invalid(
        make_patch("Media/Data/Items.bxml", [make_patch_op("set", value=1, value_type="f64")]),
        patch_schema,
        "bad-value_type",
    )


@pytest.mark.tier2
def test_patch_rejects_invalid_cardinality_and_clamp_bounds(patch_schema: dict[str, Any]) -> None:
    bad_ops = [
        make_patch_op("set", value=1, expect_matches=-1),
        make_patch_op("set", value=1, expect_matches="1"),
        make_patch_op("set", value=1, allow_multi_match="yes"),
        make_patch_op("clamp", include_value=False, min="low", max=10),
        make_patch_op("clamp", include_value=False, min=0, max="high"),
        make_patch_op("set", value=1, unexpected_extra_op_field=True),
    ]
    for idx, op in enumerate(bad_ops):
        assert_invalid(
            make_patch("Media/Data/Items.bxml", [op]),
            patch_schema,
            f"bad-op-case-{idx}",
        )

    assert_invalid(
        make_patch("Media/Data/Items.bxml", [make_patch_op()], unknown_root_prop=123),
        patch_schema,
        "unknown-patch-root-prop",
    )


@pytest.mark.tier2
def test_load_order_rejects_bad_timestamps_generators_and_priorities(
    load_order_schema: dict[str, Any],
) -> None:
    valid_mod = {"mod_id": "core_lib", "enabled": True, "priority": 0}

    bad_payloads: list[tuple[str, dict[str, Any]]] = [
        ("bad-ts-word", make_load_order([valid_mod], generated_at="not-a-timestamp")),
        ("bad-ts-date-only", make_load_order([valid_mod], generated_at="2026-12-09")),
        ("bad-ts-calendar", make_load_order([valid_mod], generated_at="2026-13-45T99:99:99Z")),
        ("bad-generator", make_load_order([valid_mod], generated_by="unknown-manager")),
        ("negative-priority", make_load_order([{**valid_mod, "priority": -1}])),
        ("string-enabled", make_load_order([{**valid_mod, "enabled": "true"}])),
        ("traversal-mod_id", make_load_order([{**valid_mod, "mod_id": "../bad"}])),
        ("schema-version-0", make_load_order([valid_mod], schema_version=0)),
        ("schema-version-bool", make_load_order([valid_mod], schema_version=True)),
        (
            "missing-mods",
            {"schema_version": 1, "generated_by": "mo2", "generated_at": "2026-12-09T20:00:00Z"},
        ),
    ]
    for label, payload in bad_payloads:
        assert_invalid(payload, load_order_schema, label)


@pytest.mark.tier2
def test_load_order_empty_mods_array_boundary(load_order_schema: dict[str, Any]) -> None:
    empty = make_load_order([], generated_by="standalone")
    assert_valid(empty, load_order_schema, "empty-load-order")
    vortex = make_load_order([], generated_by="vortex")
    assert_valid(vortex, load_order_schema, "vortex-load-order")


@pytest.mark.tier2
def test_manifest_lua_limits_boundaries(manifest_schema: dict[str, Any]) -> None:
    bad_limits: list[dict[str, Any]] = [
        {"max_memory_bytes": -1},
        {"max_instructions_per_call": -10},
        {"max_memory_bytes": "16MB"},
        {"max_memory_bytes": True},
        {"max_instructions_per_call": False},
    ]
    for idx, limits in enumerate(bad_limits):
        mf = make_manifest("lua_lim_mod", schema=manifest_schema, lua_limits=limits)
        assert_invalid(mf, manifest_schema, f"bad-lua-limits-{idx}")
