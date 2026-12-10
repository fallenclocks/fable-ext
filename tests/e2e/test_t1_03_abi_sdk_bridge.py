"""Tier 1 — Area 03: Stable C ABI, C11/C++17 Header, Safe Rust SDK & Engine Bridge API."""

from __future__ import annotations

from pathlib import Path

import pytest

from _helpers import compile_c_probe, run_cargo_test_crate, run_fablex

C11_ABI_PROBE = r"""
#include "fablex_sdk.h"
#include "fablex_sdk.h"
#include <stddef.h>
#include <stdint.h>

_Static_assert(FABLEX_ABI_MAJOR == 0, "FABLEX_ABI_MAJOR must be 0");
_Static_assert(FABLEX_ABI_MINOR == 2, "FABLEX_ABI_MINOR must be 2");
_Static_assert(sizeof(FablexStr) == 2 * sizeof(void *), "FablexStr layout");
_Static_assert(sizeof(FablexBytes) > 0, "FablexBytes defined");
_Static_assert(sizeof(FablexVec3) == 3 * sizeof(float), "FablexVec3 layout");
_Static_assert(sizeof(FablexStatus) == 4, "FablexStatus repr(i32)");
_Static_assert(sizeof(FablexPluginVTable) > 0, "FablexPluginVTable defined");
_Static_assert(sizeof(FablexHostApi) > 0, "FablexHostApi defined");
_Static_assert(sizeof(FablexCharacterV0) > 0, "FablexCharacterV0 defined");
_Static_assert(sizeof(FablexUiV0) > 0, "FablexUiV0 defined");
_Static_assert(sizeof(FablexEconomyV0) > 0, "FablexEconomyV0 defined");
_Static_assert(sizeof(FablexNpcSocialV0) > 0, "FablexNpcSocialV0 defined");
_Static_assert(sizeof(FablexCombatV0) > 0, "FablexCombatV0 defined");
_Static_assert(sizeof(FablexWorldV0) > 0, "FablexWorldV0 defined");

void probe_locked_abi_fields(
    const FablexStr *s,
    const FablexPluginVTable *vt,
    const FablexHostApi *host,
    const FablexCharacterV0 *d_char,
    const FablexUiV0 *d_ui,
    const FablexEconomyV0 *d_eco,
    const FablexNpcSocialV0 *d_npc,
    const FablexCombatV0 *d_cbt,
    const FablexWorldV0 *d_wld
) {
    (void)s->ptr;
    (void)s->len;
    _Static_assert(sizeof(vt->struct_size) == sizeof(uint32_t), "vtable struct_size");
    (void)vt->on_register;
    (void)vt->on_world_pre_init;
    (void)vt->on_world_ready;
    (void)vt->on_tick;
    (void)vt->on_unload;
    _Static_assert(sizeof(host->struct_size) == sizeof(uint32_t), "host struct_size");
    _Static_assert(sizeof(host->query_domain) == sizeof(void *), "query_domain fn ptr");
    (void)host->query_domain;
    _Static_assert(sizeof(d_char->struct_size) == sizeof(uint32_t), "char struct_size");
    _Static_assert(sizeof(d_ui->struct_size) == sizeof(uint32_t), "ui struct_size");
    _Static_assert(sizeof(d_eco->struct_size) == sizeof(uint32_t), "eco struct_size");
    _Static_assert(sizeof(d_npc->struct_size) == sizeof(uint32_t), "npc struct_size");
    _Static_assert(sizeof(d_cbt->struct_size) == sizeof(uint32_t), "combat struct_size");
    _Static_assert(sizeof(d_wld->struct_size) == sizeof(uint32_t), "world struct_size");
}
"""

CPP17_ABI_PROBE = r"""
#include "fablex_sdk.h"
#include "fablex_sdk.h"
#include <cstddef>
#include <cstdint>

static_assert(FABLEX_ABI_MAJOR == 0, "FABLEX_ABI_MAJOR must be 0");
static_assert(FABLEX_ABI_MINOR == 2, "FABLEX_ABI_MINOR must be 2");
static_assert(sizeof(FablexStr) == 2 * sizeof(void *), "FablexStr layout");
static_assert(sizeof(FablexBytes) > 0, "FablexBytes defined");
static_assert(sizeof(FablexVec3) == 3 * sizeof(float), "FablexVec3 layout");
static_assert(sizeof(FablexStatus) == 4, "FablexStatus repr(i32)");
static_assert(sizeof(FablexCharacterV0) > 0, "FablexCharacterV0");
static_assert(sizeof(FablexUiV0) > 0, "FablexUiV0");
static_assert(sizeof(FablexEconomyV0) > 0, "FablexEconomyV0");
static_assert(sizeof(FablexNpcSocialV0) > 0, "FablexNpcSocialV0");
static_assert(sizeof(FablexCombatV0) > 0, "FablexCombatV0");
static_assert(sizeof(FablexWorldV0) > 0, "FablexWorldV0");

extern "C" void probe_cpp_abi(const FablexHostApi *host, const FablexPluginVTable *vt) {
    static_assert(sizeof(host->struct_size) == sizeof(std::uint32_t));
    static_assert(sizeof(vt->struct_size) == sizeof(std::uint32_t));
    static_assert(sizeof(host->query_domain) == sizeof(void *));
    (void)host->query_domain;
    (void)vt->on_register;
    (void)vt->on_tick;
    (void)vt->on_unload;
}
"""


@pytest.mark.tier1
def test_fablex_sdk_h_c11_strict_compile_and_locked_symbols(
    repo_root: Path, tmp_path: Path
) -> None:
    sdk_dir = repo_root / "sdk-types"
    header = sdk_dir / "fablex_sdk.h"
    assert header.is_file(), f"Missing generated C header: {header}"

    res = compile_c_probe(C11_ABI_PROBE, include_dirs=[sdk_dir], tmp_path=tmp_path, cpp=False)
    assert res.returncode == 0, f"C11 strict compile failed:\n{res.stderr}\n{res.stdout}"
    obj_files = list(tmp_path.glob("*.o")) + list(tmp_path.glob("*.obj"))
    assert obj_files, "Expected compiled object file from C11 probe"


@pytest.mark.tier1
def test_fablex_sdk_h_cpp17_strict_compile_and_extern_c(
    repo_root: Path, tmp_path: Path
) -> None:
    sdk_dir = repo_root / "sdk-types"
    header = sdk_dir / "fablex_sdk.h"
    assert header.is_file(), f"Missing generated C header: {header}"
    header_text = header.read_text(encoding="utf-8")
    assert 'extern "C"' in header_text, "fablex_sdk.h must include extern \"C\" guards for C++17"

    res = compile_c_probe(CPP17_ABI_PROBE, include_dirs=[sdk_dir], tmp_path=tmp_path, cpp=True)
    assert res.returncode == 0, f"C++17 strict compile failed:\n{res.stderr}\n{res.stdout}"


@pytest.mark.tier1
def test_fablex_sdk_h_codegen_zero_drift(repo_root: Path, fablex_bin: Path) -> None:
    header = repo_root / "sdk-types" / "fablex_sdk.h"
    assert header.is_file(), f"Missing {header}"
    assert b"\r\n" not in header.read_bytes(), "sdk-types/fablex_sdk.h must use LF line endings"

    res = run_fablex(fablex_bin, ["codegen", "--check"], cwd=repo_root)
    assert res.returncode == 0, (
        f"fablex codegen --check detected drift:\nstdout:\n{res.stdout}\nstderr:\n{res.stderr}"
    )


@pytest.mark.tier1
def test_fablex_abi_crate_tests_pass(repo_root: Path) -> None:
    _res, passed = run_cargo_test_crate(repo_root, "fablex-abi")
    assert passed >= 1, f"Expected >= 1 passing tests in fablex-abi, got {passed}"


@pytest.mark.tier1
def test_fablex_sdk_crate_tests_pass(repo_root: Path) -> None:
    _res, passed = run_cargo_test_crate(repo_root, "fablex-sdk")
    assert passed >= 3, (
        f"Expected >= 3 passing tests in fablex-sdk (wrappers, config/keybinds, FXCS co-save), got {passed}"
    )


@pytest.mark.tier1
def test_fablex_bridge_api_and_mock_bridge_tests_pass(repo_root: Path) -> None:
    _res, passed = run_cargo_test_crate(repo_root, "fablex-bridge-api")
    assert passed >= 2, (
        f"Expected >= 2 passing tests in fablex-bridge-api (traits + MockEngineBridge), got {passed}"
    )
