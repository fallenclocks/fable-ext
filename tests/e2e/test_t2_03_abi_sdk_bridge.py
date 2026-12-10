"""Tier 2 — Area 03: C11/C++17 Header Self-Containment, Drift Detection, Clang Parity & ABI Hygiene."""

from __future__ import annotations

import re
import shutil
from pathlib import Path

import pytest

from _helpers import compile_c_probe, find_tool, run_fablex

CLANG_C11_PROBE = r"""
#include "fablex_sdk.h"
#include <stdint.h>
_Static_assert(FABLEX_ABI_MAJOR == 0 && FABLEX_ABI_MINOR == 1, "ABI version");
_Static_assert(sizeof(FablexStatus) == 4, "status size");
int clang_c11_check(const FablexHostApi *h) { return h != 0 ? (int)h->struct_size : 0; }
"""

CLANG_CPP17_PROBE = r"""
#include "fablex_sdk.h"
#include <cstdint>
static_assert(FABLEX_ABI_MAJOR == 0 && FABLEX_ABI_MINOR == 1, "ABI version");
static_assert(sizeof(FablexStatus) == 4, "status size");
int clang_cpp17_check(const FablexHostApi *h) { return h != nullptr ? static_cast<int>(h->struct_size) : 0; }
"""


QUERY_DOMAIN_CPP17_PROBE = r"""
#include "fablex_sdk.h"
#include <type_traits>

template <typename T>
struct FablexFnReturn;

template <typename R, typename... Args>
struct FablexFnReturn<R (*)(Args...)> {
    using type = R;
};

using QueryDomainField = decltype(static_cast<const FablexHostApi *>(nullptr)->query_domain);
static_assert(
    std::is_same_v<typename FablexFnReturn<QueryDomainField>::type, const void *>,
    "FablexHostApi::query_domain must be a function pointer returning const void *"
);
"""


@pytest.mark.tier2
def test_fablex_sdk_h_header_standalone_syntax_c11_and_cpp17(
    repo_root: Path, tmp_path: Path
) -> None:
    header = repo_root / "sdk-types" / "fablex_sdk.h"
    assert header.is_file(), f"Missing {header}"

    res_c = compile_c_probe(
        '#include "fablex_sdk.h"\n',
        include_dirs=[header.parent],
        tmp_path=tmp_path,
        cpp=False,
        extra_flags=("-Wpedantic",),
        syntax_only=True,
    )
    assert res_c.returncode == 0, f"Standalone C11 -Wpedantic syntax check failed:\n{res_c.stderr}"

    res_cpp = compile_c_probe(
        '#include "fablex_sdk.h"\n',
        include_dirs=[header.parent],
        tmp_path=tmp_path,
        cpp=True,
        syntax_only=True,
    )
    assert res_cpp.returncode == 0, f"Standalone C++17 syntax check failed:\n{res_cpp.stderr}"


@pytest.mark.tier2
def test_codegen_check_detects_header_drift_in_tmp_copy(
    repo_root: Path, fablex_bin: Path, tmp_path: Path
) -> None:
    src_sdk = repo_root / "sdk-types"
    tmp_sdk = tmp_path / "sdk_copy"
    shutil.copytree(src_sdk, tmp_sdk)

    drifted = tmp_sdk / "fablex_sdk.h"
    drifted.write_text(drifted.read_text(encoding="utf-8") + "\n/* deliberate drift */\n", encoding="utf-8")

    res = run_fablex(fablex_bin, ["codegen", "--out-dir", tmp_sdk, "--check"], cwd=repo_root)
    assert res.returncode != 0, (
        "Expected `fablex codegen --out-dir <tmp> --check` to exit non-zero on drifted header"
    )


@pytest.mark.tier2
def test_fablex_sdk_h_clang_compile_parity(repo_root: Path, tmp_path: Path) -> None:
    sdk_dir = repo_root / "sdk-types"
    assert (sdk_dir / "fablex_sdk.h").is_file()

    clang = find_tool("clang")
    clangxx = find_tool("clang++")
    if clang and clangxx:
        res_c = compile_c_probe(
            CLANG_C11_PROBE, include_dirs=[sdk_dir], tmp_path=tmp_path, cpp=False, compiler=clang
        )
        assert res_c.returncode == 0, f"clang C11 probe failed:\n{res_c.stderr}"

        res_cpp = compile_c_probe(
            CLANG_CPP17_PROBE, include_dirs=[sdk_dir], tmp_path=tmp_path, cpp=True, compiler=clangxx
        )
        assert res_cpp.returncode == 0, f"clang++ C++17 probe failed:\n{res_cpp.stderr}"
    else:
        # Fallback to available C11/C++17 toolchain on environments without clang
        res_c = compile_c_probe(CLANG_C11_PROBE, include_dirs=[sdk_dir], tmp_path=tmp_path, cpp=False)
        assert res_c.returncode == 0, res_c.stderr
        res_cpp = compile_c_probe(CLANG_CPP17_PROBE, include_dirs=[sdk_dir], tmp_path=tmp_path, cpp=True)
        assert res_cpp.returncode == 0, res_cpp.stderr


@pytest.mark.tier2
def test_fablex_sdk_h_contract_symbols_and_plugin_entry_check(
    repo_root: Path, tmp_path: Path
) -> None:
    header = repo_root / "sdk-types" / "fablex_sdk.h"
    text = header.read_text(encoding="utf-8")

    # Semantically verify query_domain returns `const void *` regardless of inline fn ptr vs typedef
    qd_res = compile_c_probe(
        QUERY_DOMAIN_CPP17_PROBE,
        include_dirs=[header.parent],
        tmp_path=tmp_path,
        cpp=True,
        syntax_only=True,
    )
    assert qd_res.returncode == 0, (
        f"Expected FablexHostApi::query_domain function pointer returning const void *:\n{qd_res.stderr}"
    )

    for domain_struct in (
        "FablexCharacterV0",
        "FablexUiV0",
        "FablexEconomyV0",
        "FablexNpcSocialV0",
        "FablexCombatV0",
        "FablexWorldV0",
    ):
        assert domain_struct in text, f"Missing {domain_struct} in fablex_sdk.h"

    assert (
        "FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1" in text
        or re.search(r"0x0*1\b", text)
    ), "Expected experimental domain version constant in fablex_sdk.h"
    assert any(
        sym in text for sym in ("fablex_plugin_entry", "FablexPluginEntry", "PluginEntry")
    ), "Expected plugin entry symbol/typedef in fablex_sdk.h"

    # Zero leaked Rust generic types
    for rust_leak in ("Option<", "Result<", "Vec<", "String<"):
        assert rust_leak not in text, f"Leaked Rust generic type {rust_leak!r} in fablex_sdk.h"


@pytest.mark.tier2
def test_fablex_sdk_h_regeneration_idempotent_lf(
    repo_root: Path, fablex_bin: Path, tmp_path: Path
) -> None:
    gen1 = tmp_path / "gen1"
    gen2 = tmp_path / "gen2"
    r1 = run_fablex(fablex_bin, ["codegen", "--out-dir", gen1], cwd=repo_root)
    r2 = run_fablex(fablex_bin, ["codegen", "--out-dir", gen2], cwd=repo_root)
    assert r1.returncode == 0 and r2.returncode == 0

    b1 = (gen1 / "fablex_sdk.h").read_bytes()
    b2 = (gen2 / "fablex_sdk.h").read_bytes()
    committed = (repo_root / "sdk-types" / "fablex_sdk.h").read_bytes()

    assert b"\r\n" not in b1
    assert b1 == b2 == committed
