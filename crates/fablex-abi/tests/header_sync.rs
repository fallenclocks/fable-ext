//! Verifies that `sdk-types/fablex_sdk.h` is strictly in sync with `crates/fablex-abi`,
//! compiles cleanly as C11 and C++17 (including double-include realistic plugin consumers),
//! and matches Rust `size_of` / `offset_of!` layout byte-for-byte.

#[cfg(unix)]
use std::collections::BTreeMap;
use std::fs;
#[cfg(unix)]
use std::mem::{offset_of, size_of};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(unix)]
use fablex_abi::*;

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let pid = std::process::id();
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("fablex_abi_{prefix}_{pid}_{seq}"));
        if path.exists() {
            let _ = fs::remove_dir_all(&path);
        }
        fs::create_dir_all(&path).expect("failed to create temporary test directory");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn sdk_header_path() -> PathBuf {
    crate_dir().join("../../sdk-types/fablex_sdk.h")
}

fn generate_header_string() -> String {
    let dir = crate_dir();
    let config = cbindgen::Config::from_file(dir.join("cbindgen.toml"))
        .expect("failed to load crates/fablex-abi/cbindgen.toml");
    let bindings = cbindgen::Builder::new()
        .with_crate(&dir)
        .with_config(config)
        .generate()
        .expect("cbindgen failed to generate C header from crates/fablex-abi");

    let mut raw = Vec::new();
    bindings.write(&mut raw);
    let text = String::from_utf8(raw).expect("generated header must be valid UTF-8");
    text.replace("\r\n", "\n")
}

#[test]
fn sdk_header_is_in_sync_with_rust_abi() {
    let generated = generate_header_string();
    let header_path = sdk_header_path();

    if std::env::var("FABLEX_UPDATE_HEADERS").as_deref() == Ok("1") {
        if let Some(parent) = header_path.parent() {
            fs::create_dir_all(parent).expect("failed to create sdk-types directory");
        }
        fs::write(&header_path, generated.as_bytes())
            .expect("failed to write updated sdk-types/fablex_sdk.h");
    }

    let tracked_bytes = fs::read(&header_path).unwrap_or_else(|e| {
        panic!(
            "failed to read {}: {e}. Run `FABLEX_UPDATE_HEADERS=1 cargo test -p fablex-abi --test header_sync`",
            header_path.display()
        )
    });
    assert!(
        !tracked_bytes.contains(&b'\r'),
        "sdk-types/fablex_sdk.h must use LF line endings only"
    );
    let tracked = String::from_utf8(tracked_bytes).expect("tracked header must be valid UTF-8");
    assert_eq!(
        tracked, generated,
        "sdk-types/fablex_sdk.h is out of sync with crates/fablex-abi! \
         Regenerate with: FABLEX_UPDATE_HEADERS=1 cargo test -p fablex-abi --test header_sync"
    );

    // Must not contain pragma once or internal crate constant
    assert!(
        !generated.contains("#pragma once"),
        "generated header must use include guards instead of #pragma once"
    );
    assert!(
        !generated.contains("CRATE_NAME"),
        "generated header must exclude CRATE_NAME"
    );
    assert!(generated.contains("#ifndef FABLEX_SDK_H"));
    assert!(generated.contains("#define FABLEX_SDK_H"));

    // Verify symbol completeness across constants, enums, handles, core vtables, and 6 domain vtables
    let required_tokens = [
        "#define FABLEX_ABI_MAJOR 0",
        "#define FABLEX_ABI_MINOR 3",
        "#define FABLEX_PIPELINE_PHASE_VALIDATE 0",
        "#define FABLEX_PIPELINE_PHASE_POST_COMMIT 5",
        "#define FABLEX_PIPELINE_FLAG_WEAK 1",
        "#define FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1 1",
        "#define FABLEX_DOMAIN_CHARACTER 1",
        "#define FABLEX_DOMAIN_UI 2",
        "#define FABLEX_DOMAIN_ECONOMY 3",
        "#define FABLEX_DOMAIN_NPC_SOCIAL 4",
        "#define FABLEX_DOMAIN_COMBAT 5",
        "#define FABLEX_DOMAIN_WORLD 6",
        "#define FABLEX_PLUGIN_ENTRY_SYMBOL \"fablex_plugin_entry\"",
        "FablexStatus_Ok = 0",
        "FablexStatus_ErrInternal = -100",
        "FablexLogLevel_Trace = 0",
        "FablexLogLevel_Error = 4",
        "FablexDomainId_Character = 1",
        "FablexDomainId_World = 6",
        "FablexCharacterSlot_Head = 0",
        "FablexMenuEventKind_Opened = 0",
        "FablexDamageKind_Melee = 0",
        "typedef uint64_t FablexModHandle;",
        "#define FablexModHandle_INVALID 0",
        "typedef uint64_t FablexOverrideHandle;",
        "#define FablexOverrideHandle_INVALID 0",
        "typedef uint64_t FablexCallbackHandle;",
        "#define FablexCallbackHandle_INVALID 0",
        "typedef uint64_t FablexEntityHandle;",
        "#define FablexEntityHandle_INVALID 0",
        "typedef uint64_t FablexUiPanelHandle;",
        "#define FablexUiPanelHandle_INVALID 0",
        "FablexStr",
        "FablexBytes",
        "FablexVec3",
        "FablexEventCallbackFn",
        "FablexInterfaceInvokeFn",
        "FablexPipelineOutput",
        "FablexPipelineCallbackFn",
        "FablexPluginEntryFn",
        "FablexHostApi",
        "FablexPluginVTable",
        "FablexCharacterV0",
        "FablexUiV0",
        "FablexEconomyV0",
        "FablexNpcSocialV0",
        "FablexCombatV0",
        "FablexWorldV0",
    ];
    for token in required_tokens {
        assert!(
            generated.contains(token),
            "generated sdk-types/fablex_sdk.h is missing required token: {token}"
        );
    }
}

fn run_checked(cmd: &mut Command, label: &str) {
    let output = cmd
        .output()
        .unwrap_or_else(|e| panic!("failed to spawn {label}: {e}"));
    assert!(
        output.status.success(),
        "{label} failed (status {:?})\nstdout:\n{}\nstderr:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn sdk_header_compiles_cleanly_in_c11_and_cpp17() {
    let header = sdk_header_path();
    assert!(
        header.exists(),
        "sdk-types/fablex_sdk.h missing; run with FABLEX_UPDATE_HEADERS=1 first"
    );
    let include_dir = header.parent().expect("header parent dir");
    let tmp = TempDirGuard::new("compile");

    let c_consumer = tmp.path().join("plugin_consumer.c");
    fs::write(
        &c_consumer,
        r#"
#include "fablex_sdk.h"
#include "fablex_sdk.h"

_Static_assert(sizeof(FablexStatus) == 4, "FablexStatus must be 4 bytes");
_Static_assert(sizeof(FablexLogLevel) == 4, "FablexLogLevel must be 4 bytes");
_Static_assert(sizeof(FablexDomainId) == 4, "FablexDomainId must be 4 bytes");
_Static_assert(sizeof(FablexModHandle) == 8, "FablexModHandle must be 8 bytes");
_Static_assert(FablexStatus_ErrInternal == -100, "ErrInternal discriminant mismatch");

static FablexStatus sample_on_tick(void *ctx, float dt_seconds) {
    (void)ctx;
    (void)dt_seconds;
    return FablexStatus_Ok;
}

static FablexStatus sample_entry(const FablexHostApi *host, FablexPluginVTable *out_vtable) {
    if (!host || !out_vtable) {
        return FablexStatus_ErrInvalidArg;
    }
    out_vtable->struct_size = (uint32_t)sizeof(FablexPluginVTable);
    out_vtable->abi_major = FABLEX_ABI_MAJOR;
    out_vtable->abi_minor = FABLEX_ABI_MINOR;
    out_vtable->plugin_ctx = NULL;
    out_vtable->on_tick = sample_on_tick;
    return FablexStatus_Ok;
}

FablexPluginEntryFn fablex_test_get_entry(void) {
    return sample_entry;
}
"#,
    )
    .expect("write C consumer");

    let cpp_consumer = tmp.path().join("plugin_consumer.cpp");
    fs::write(
        &cpp_consumer,
        r#"
#include "fablex_sdk.h"
#include "fablex_sdk.h"

static_assert(sizeof(FablexStatus) == 4, "FablexStatus must be 4 bytes");
static_assert(sizeof(FablexLogLevel) == 4, "FablexLogLevel must be 4 bytes");
static_assert(sizeof(FablexDomainId) == 4, "FablexDomainId must be 4 bytes");
static_assert(sizeof(FablexModHandle) == 8, "FablexModHandle must be 8 bytes");
static_assert(static_cast<int32_t>(FablexStatus_ErrInternal) == -100, "ErrInternal mismatch");

extern "C" {
static FablexStatus sample_on_tick(void *ctx, float dt_seconds) {
    (void)ctx;
    (void)dt_seconds;
    return FablexStatus_Ok;
}

static FablexStatus sample_entry(const FablexHostApi *host, FablexPluginVTable *out_vtable) {
    if (!host || !out_vtable) {
        return FablexStatus_ErrInvalidArg;
    }
    out_vtable->struct_size = static_cast<uint32_t>(sizeof(FablexPluginVTable));
    out_vtable->abi_major = FABLEX_ABI_MAJOR;
    out_vtable->abi_minor = FABLEX_ABI_MINOR;
    out_vtable->plugin_ctx = nullptr;
    out_vtable->on_tick = sample_on_tick;
    return FablexStatus_Ok;
}
}

FablexPluginEntryFn fablex_test_get_entry_cpp() {
    return sample_entry;
}
"#,
    )
    .expect("write C++ consumer");

    #[cfg(unix)]
    {
        // Direct header syntax checks
        run_checked(
            Command::new("cc").args([
                "-std=c11",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-Wpedantic",
                "-fsyntax-only",
                "-x",
                "c",
                header.to_str().expect("header path utf-8"),
            ]),
            "cc C11 direct syntax check",
        );
        run_checked(
            Command::new("c++").args([
                "-std=c++17",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-Wpedantic",
                "-fsyntax-only",
                "-x",
                "c++",
                header.to_str().expect("header path utf-8"),
            ]),
            "c++ C++17 direct syntax check",
        );

        // Realistic double-include plugin consumers
        let c_obj = tmp.path().join("plugin_consumer.o");
        run_checked(
            Command::new("cc").args([
                "-std=c11",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-Wpedantic",
                "-I",
                include_dir.to_str().expect("include dir utf-8"),
                "-c",
                c_consumer.to_str().expect("c consumer utf-8"),
                "-o",
                c_obj.to_str().expect("c obj utf-8"),
            ]),
            "cc C11 double-include plugin consumer",
        );

        let cpp_obj = tmp.path().join("plugin_consumer_cpp.o");
        run_checked(
            Command::new("c++").args([
                "-std=c++17",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-Wpedantic",
                "-I",
                include_dir.to_str().expect("include dir utf-8"),
                "-c",
                cpp_consumer.to_str().expect("cpp consumer utf-8"),
                "-o",
                cpp_obj.to_str().expect("cpp obj utf-8"),
            ]),
            "c++ C++17 double-include plugin consumer",
        );
    }

    #[cfg(windows)]
    {
        if Command::new("cl").arg("/?").output().is_ok() {
            run_checked(
                Command::new("cl").args([
                    "/nologo",
                    "/std:c11",
                    "/W4",
                    "/WX",
                    "/Zs",
                    &format!("/I{}", include_dir.display()),
                    c_consumer.to_str().expect("c consumer utf-8"),
                ]),
                "cl C11 consumer check",
            );
            run_checked(
                Command::new("cl").args([
                    "/nologo",
                    "/std:c++17",
                    "/W4",
                    "/WX",
                    "/Zs",
                    &format!("/I{}", include_dir.display()),
                    cpp_consumer.to_str().expect("cpp consumer utf-8"),
                ]),
                "cl C++17 consumer check",
            );
        } else if Command::new("clang").arg("--version").output().is_ok() {
            run_checked(
                Command::new("clang").args([
                    "-std=c11",
                    "-Wall",
                    "-Wextra",
                    "-Werror",
                    "-Wpedantic",
                    "-fsyntax-only",
                    "-I",
                    include_dir.to_str().expect("include dir utf-8"),
                    c_consumer.to_str().expect("c consumer utf-8"),
                ]),
                "clang C11 consumer check",
            );
        }
    }
}

#[test]
fn c11_abi_layout_matches_rust_sizeof_and_offsetof() {
    #[cfg(unix)]
    {
        let header = sdk_header_path();
        let include_dir = header.parent().expect("header parent dir");
        let tmp = TempDirGuard::new("layout");
        let probe_c = tmp.path().join("layout_probe.c");
        let probe_bin = tmp.path().join("layout_probe");

        let c_source = r#"
#include <stdio.h>
#include <stddef.h>
#include "fablex_sdk.h"

#define SIZE(T) printf("size:" #T "=%zu\n", sizeof(T))
#define OFF(T, F) printf("off:" #T "." #F "=%zu\n", offsetof(T, F))

int main(void) {
    /* Core primitives */
    SIZE(FablexStr);
    OFF(FablexStr, ptr);
    OFF(FablexStr, len);

    SIZE(FablexBytes);
    OFF(FablexBytes, ptr);
    OFF(FablexBytes, len);

    SIZE(FablexVec3);
    OFF(FablexVec3, x);
    OFF(FablexVec3, y);
    OFF(FablexVec3, z);

    /* Enums & Handles */
    SIZE(FablexStatus);
    SIZE(FablexLogLevel);
    SIZE(FablexDomainId);
    SIZE(FablexCharacterSlot);
    SIZE(FablexMenuEventKind);
    SIZE(FablexDamageKind);

    SIZE(FablexModHandle);
    SIZE(FablexOverrideHandle);
    SIZE(FablexCallbackHandle);
    SIZE(FablexEntityHandle);
    SIZE(FablexUiPanelHandle);

    printf("const:ErrInternal=%d\n", (int)FablexStatus_ErrInternal);
    printf("const:ModInvalid=%llu\n", (unsigned long long)FablexModHandle_INVALID);

    /* FablexHostApi */
    SIZE(FablexHostApi);
    OFF(FablexHostApi, struct_size);
    OFF(FablexHostApi, abi_major);
    OFF(FablexHostApi, abi_minor);
    OFF(FablexHostApi, host_ctx);
    OFF(FablexHostApi, log);
    OFF(FablexHostApi, emit_event);
    OFF(FablexHostApi, subscribe_event);
    OFF(FablexHostApi, cosave_get);
    OFF(FablexHostApi, cosave_set);
    OFF(FablexHostApi, cosave_delete);
    OFF(FablexHostApi, get_config_toml);
    OFF(FablexHostApi, query_domain);
    OFF(FablexHostApi, resolve_id);
    OFF(FablexHostApi, get_build_info);
    OFF(FablexHostApi, hook_install);
    OFF(FablexHostApi, hook_remove);
    OFF(FablexHostApi, provide_interface);
    OFF(FablexHostApi, query_interface);
    OFF(FablexHostApi, call_interface);
    OFF(FablexHostApi, has_capability);
    OFF(FablexHostApi, cosave_actor_get);
    OFF(FablexHostApi, cosave_actor_set);
    OFF(FablexHostApi, cosave_actor_delete);
    OFF(FablexHostApi, resolve_field);
    OFF(FablexHostApi, lease_acquire);
    OFF(FablexHostApi, lease_release);
    OFF(FablexHostApi, lease_check);
    OFF(FablexHostApi, morph_set);
    OFF(FablexHostApi, morph_get);
    OFF(FablexHostApi, morph_value);
    OFF(FablexHostApi, morph_clear);
    OFF(FablexHostApi, pipeline_register);
    OFF(FablexHostApi, pipeline_remove);
    OFF(FablexHostApi, pipeline_constant);

    /* FablexPipelineOutput */
    SIZE(FablexPipelineOutput);
    OFF(FablexPipelineOutput, contributed);
    OFF(FablexPipelineOutput, veto);
    OFF(FablexPipelineOutput, clamp_mask);
    OFF(FablexPipelineOutput, value);
    OFF(FablexPipelineOutput, clamp_min);
    OFF(FablexPipelineOutput, clamp_max);
    OFF(FablexPipelineOutput, veto_reason);

    /* FablexPluginVTable */
    SIZE(FablexPluginVTable);
    OFF(FablexPluginVTable, struct_size);
    OFF(FablexPluginVTable, abi_major);
    OFF(FablexPluginVTable, abi_minor);
    OFF(FablexPluginVTable, plugin_ctx);
    OFF(FablexPluginVTable, mod_id);
    OFF(FablexPluginVTable, on_register);
    OFF(FablexPluginVTable, on_world_pre_init);
    OFF(FablexPluginVTable, on_world_ready);
    OFF(FablexPluginVTable, on_tick);
    OFF(FablexPluginVTable, on_unload);

    /* 6 Domain VTables */
    SIZE(FablexCharacterV0);
    OFF(FablexCharacterV0, struct_size);
    OFF(FablexCharacterV0, version);
    OFF(FablexCharacterV0, domain_ctx);
    OFF(FablexCharacterV0, set_slot_mesh_override);
    OFF(FablexCharacterV0, register_wardrobe_item);

    SIZE(FablexUiV0);
    OFF(FablexUiV0, struct_size);
    OFF(FablexUiV0, version);
    OFF(FablexUiV0, domain_ctx);
    OFF(FablexUiV0, is_overlay_enabled);
    OFF(FablexUiV0, subscribe_menu_event);

    SIZE(FablexEconomyV0);
    OFF(FablexEconomyV0, struct_size);
    OFF(FablexEconomyV0, version);
    OFF(FablexEconomyV0, domain_ctx);
    OFF(FablexEconomyV0, register_shop_populate_hook);
    OFF(FablexEconomyV0, register_job_reward_hook);

    SIZE(FablexNpcSocialV0);
    OFF(FablexNpcSocialV0, struct_size);
    OFF(FablexNpcSocialV0, version);
    OFF(FablexNpcSocialV0, domain_ctx);
    OFF(FablexNpcSocialV0, get_memory_flag);
    OFF(FablexNpcSocialV0, register_relationship_hook);

    SIZE(FablexCombatV0);
    OFF(FablexCombatV0, struct_size);
    OFF(FablexCombatV0, version);
    OFF(FablexCombatV0, domain_ctx);
    OFF(FablexCombatV0, register_damage_hook);
    OFF(FablexCombatV0, register_encounter_spawn_hook);

    SIZE(FablexWorldV0);
    OFF(FablexWorldV0, struct_size);
    OFF(FablexWorldV0, version);
    OFF(FablexWorldV0, domain_ctx);
    OFF(FablexWorldV0, get_quest_stage);
    OFF(FablexWorldV0, mount_audio_override);

    /* All 15 Domain Payload Structs */
    SIZE(FablexUiDrawContext);
    OFF(FablexUiDrawContext, panel);
    OFF(FablexUiDrawContext, is_hdr);

    SIZE(FablexMenuEvent);
    OFF(FablexMenuEvent, kind);
    OFF(FablexMenuEvent, menu_id);

    SIZE(FablexShopPopulateEvent);
    OFF(FablexShopPopulateEvent, shop_id);
    OFF(FablexShopPopulateEvent, vendor);
    OFF(FablexShopPopulateEvent, stock_count);

    SIZE(FablexPriceCalcEvent);
    OFF(FablexPriceCalcEvent, shop_id);
    OFF(FablexPriceCalcEvent, final_price);
    OFF(FablexPriceCalcEvent, reputation_factor);

    SIZE(FablexPropertyRentEvent);
    OFF(FablexPropertyRentEvent, property_id);
    OFF(FablexPropertyRentEvent, final_rent);
    OFF(FablexPropertyRentEvent, tax_rate);

    SIZE(FablexJobRewardEvent);
    OFF(FablexJobRewardEvent, job_id);
    OFF(FablexJobRewardEvent, tier);
    OFF(FablexJobRewardEvent, final_reward);

    SIZE(FablexNpcRoutineEvent);
    OFF(FablexNpcRoutineEvent, npc_id);
    OFF(FablexNpcRoutineEvent, hour_of_day);
    OFF(FablexNpcRoutineEvent, override_blocked);

    SIZE(FablexNpcRelationshipEvent);
    OFF(FablexNpcRelationshipEvent, npc_id);
    OFF(FablexNpcRelationshipEvent, affinity_after);
    OFF(FablexNpcRelationshipEvent, relationship_tier);

    SIZE(FablexDamageEvent);
    OFF(FablexDamageEvent, attacker);
    OFF(FablexDamageEvent, kind);
    OFF(FablexDamageEvent, final_damage);
    OFF(FablexDamageEvent, cancelled);

    SIZE(FablexSpellUpgradeEvent);
    OFF(FablexSpellUpgradeEvent, caster);
    OFF(FablexSpellUpgradeEvent, level);
    OFF(FablexSpellUpgradeEvent, power_scale);

    SIZE(FablexFinisherEvent);
    OFF(FablexFinisherEvent, attacker);
    OFF(FablexFinisherEvent, finisher_id);
    OFF(FablexFinisherEvent, allow_trigger);

    SIZE(FablexEncounterSpawnEvent);
    OFF(FablexEncounterSpawnEvent, encounter_id);
    OFF(FablexEncounterSpawnEvent, spawn_pos);
    OFF(FablexEncounterSpawnEvent, difficulty_scale);

    SIZE(FablexQuestStageEvent);
    OFF(FablexQuestStageEvent, quest_id);
    OFF(FablexQuestStageEvent, previous_stage);
    OFF(FablexQuestStageEvent, new_stage);

    SIZE(FablexDemonDoorEvent);
    OFF(FablexDemonDoorEvent, door_id);
    OFF(FablexDemonDoorEvent, unlocked);
    OFF(FablexDemonDoorEvent, allow_unlock);

    SIZE(FablexRegionStreamEvent);
    OFF(FablexRegionStreamEvent, region_id);
    OFF(FablexRegionStreamEvent, loading);
    OFF(FablexRegionStreamEvent, player_pos);

    return 0;
}
"#;
        fs::write(&probe_c, c_source).expect("write layout probe C source");

        run_checked(
            Command::new("cc").args([
                "-std=c11",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-Wpedantic",
                "-I",
                include_dir.to_str().expect("include dir utf-8"),
                probe_c.to_str().expect("probe_c utf-8"),
                "-o",
                probe_bin.to_str().expect("probe_bin utf-8"),
            ]),
            "compile C11 ABI layout probe",
        );

        let output = Command::new(&probe_bin)
            .output()
            .expect("failed to execute C11 ABI layout probe");
        assert!(output.status.success(), "C11 ABI layout probe failed");
        let stdout = String::from_utf8(output.stdout).expect("probe stdout utf-8");

        let mut c_values: BTreeMap<String, i64> = BTreeMap::new();
        for line in stdout.lines() {
            if let Some((k, v)) = line.split_once('=') {
                let parsed: i64 = v
                    .parse()
                    .unwrap_or_else(|e| panic!("failed to parse {line}: {e}"));
                c_values.insert(k.to_owned(), parsed);
            }
        }

        let expected: Vec<(&str, i64)> = vec![
            // Core primitives
            ("size:FablexStr", size_of::<FablexStr>() as i64),
            ("off:FablexStr.ptr", offset_of!(FablexStr, ptr) as i64),
            ("off:FablexStr.len", offset_of!(FablexStr, len) as i64),
            ("size:FablexBytes", size_of::<FablexBytes>() as i64),
            ("off:FablexBytes.ptr", offset_of!(FablexBytes, ptr) as i64),
            ("off:FablexBytes.len", offset_of!(FablexBytes, len) as i64),
            ("size:FablexVec3", size_of::<FablexVec3>() as i64),
            ("off:FablexVec3.x", offset_of!(FablexVec3, x) as i64),
            ("off:FablexVec3.y", offset_of!(FablexVec3, y) as i64),
            ("off:FablexVec3.z", offset_of!(FablexVec3, z) as i64),
            // Enums & Handles
            ("size:FablexStatus", size_of::<FablexStatus>() as i64),
            ("size:FablexLogLevel", size_of::<FablexLogLevel>() as i64),
            ("size:FablexDomainId", size_of::<FablexDomainId>() as i64),
            (
                "size:FablexCharacterSlot",
                size_of::<FablexCharacterSlot>() as i64,
            ),
            (
                "size:FablexMenuEventKind",
                size_of::<FablexMenuEventKind>() as i64,
            ),
            (
                "size:FablexDamageKind",
                size_of::<FablexDamageKind>() as i64,
            ),
            ("size:FablexModHandle", size_of::<FablexModHandle>() as i64),
            (
                "size:FablexOverrideHandle",
                size_of::<FablexOverrideHandle>() as i64,
            ),
            (
                "size:FablexCallbackHandle",
                size_of::<FablexCallbackHandle>() as i64,
            ),
            (
                "size:FablexEntityHandle",
                size_of::<FablexEntityHandle>() as i64,
            ),
            (
                "size:FablexUiPanelHandle",
                size_of::<FablexUiPanelHandle>() as i64,
            ),
            ("const:ErrInternal", FablexStatus::ErrInternal as i64),
            ("const:ModInvalid", FablexModHandle::INVALID.raw() as i64),
            // FablexHostApi
            ("size:FablexHostApi", size_of::<FablexHostApi>() as i64),
            (
                "off:FablexHostApi.struct_size",
                offset_of!(FablexHostApi, struct_size) as i64,
            ),
            (
                "off:FablexHostApi.abi_major",
                offset_of!(FablexHostApi, abi_major) as i64,
            ),
            (
                "off:FablexHostApi.abi_minor",
                offset_of!(FablexHostApi, abi_minor) as i64,
            ),
            (
                "off:FablexHostApi.host_ctx",
                offset_of!(FablexHostApi, host_ctx) as i64,
            ),
            (
                "off:FablexHostApi.log",
                offset_of!(FablexHostApi, log) as i64,
            ),
            (
                "off:FablexHostApi.emit_event",
                offset_of!(FablexHostApi, emit_event) as i64,
            ),
            (
                "off:FablexHostApi.subscribe_event",
                offset_of!(FablexHostApi, subscribe_event) as i64,
            ),
            (
                "off:FablexHostApi.cosave_get",
                offset_of!(FablexHostApi, cosave_get) as i64,
            ),
            (
                "off:FablexHostApi.cosave_set",
                offset_of!(FablexHostApi, cosave_set) as i64,
            ),
            (
                "off:FablexHostApi.cosave_delete",
                offset_of!(FablexHostApi, cosave_delete) as i64,
            ),
            (
                "off:FablexHostApi.get_config_toml",
                offset_of!(FablexHostApi, get_config_toml) as i64,
            ),
            (
                "off:FablexHostApi.query_domain",
                offset_of!(FablexHostApi, query_domain) as i64,
            ),
            (
                "off:FablexHostApi.resolve_id",
                offset_of!(FablexHostApi, resolve_id) as i64,
            ),
            (
                "off:FablexHostApi.get_build_info",
                offset_of!(FablexHostApi, get_build_info) as i64,
            ),
            (
                "off:FablexHostApi.hook_install",
                offset_of!(FablexHostApi, hook_install) as i64,
            ),
            (
                "off:FablexHostApi.hook_remove",
                offset_of!(FablexHostApi, hook_remove) as i64,
            ),
            (
                "off:FablexHostApi.provide_interface",
                offset_of!(FablexHostApi, provide_interface) as i64,
            ),
            (
                "off:FablexHostApi.query_interface",
                offset_of!(FablexHostApi, query_interface) as i64,
            ),
            (
                "off:FablexHostApi.call_interface",
                offset_of!(FablexHostApi, call_interface) as i64,
            ),
            (
                "off:FablexHostApi.has_capability",
                offset_of!(FablexHostApi, has_capability) as i64,
            ),
            (
                "off:FablexHostApi.cosave_actor_get",
                offset_of!(FablexHostApi, cosave_actor_get) as i64,
            ),
            (
                "off:FablexHostApi.cosave_actor_set",
                offset_of!(FablexHostApi, cosave_actor_set) as i64,
            ),
            (
                "off:FablexHostApi.cosave_actor_delete",
                offset_of!(FablexHostApi, cosave_actor_delete) as i64,
            ),
            (
                "off:FablexHostApi.resolve_field",
                offset_of!(FablexHostApi, resolve_field) as i64,
            ),
            (
                "off:FablexHostApi.lease_acquire",
                offset_of!(FablexHostApi, lease_acquire) as i64,
            ),
            (
                "off:FablexHostApi.lease_release",
                offset_of!(FablexHostApi, lease_release) as i64,
            ),
            (
                "off:FablexHostApi.lease_check",
                offset_of!(FablexHostApi, lease_check) as i64,
            ),
            (
                "off:FablexHostApi.morph_set",
                offset_of!(FablexHostApi, morph_set) as i64,
            ),
            (
                "off:FablexHostApi.morph_get",
                offset_of!(FablexHostApi, morph_get) as i64,
            ),
            (
                "off:FablexHostApi.morph_value",
                offset_of!(FablexHostApi, morph_value) as i64,
            ),
            (
                "off:FablexHostApi.morph_clear",
                offset_of!(FablexHostApi, morph_clear) as i64,
            ),
            (
                "off:FablexHostApi.pipeline_register",
                offset_of!(FablexHostApi, pipeline_register) as i64,
            ),
            (
                "off:FablexHostApi.pipeline_remove",
                offset_of!(FablexHostApi, pipeline_remove) as i64,
            ),
            (
                "off:FablexHostApi.pipeline_constant",
                offset_of!(FablexHostApi, pipeline_constant) as i64,
            ),
            (
                "size:FablexPipelineOutput",
                size_of::<FablexPipelineOutput>() as i64,
            ),
            (
                "off:FablexPipelineOutput.contributed",
                offset_of!(FablexPipelineOutput, contributed) as i64,
            ),
            (
                "off:FablexPipelineOutput.veto",
                offset_of!(FablexPipelineOutput, veto) as i64,
            ),
            (
                "off:FablexPipelineOutput.clamp_mask",
                offset_of!(FablexPipelineOutput, clamp_mask) as i64,
            ),
            (
                "off:FablexPipelineOutput.value",
                offset_of!(FablexPipelineOutput, value) as i64,
            ),
            (
                "off:FablexPipelineOutput.clamp_min",
                offset_of!(FablexPipelineOutput, clamp_min) as i64,
            ),
            (
                "off:FablexPipelineOutput.clamp_max",
                offset_of!(FablexPipelineOutput, clamp_max) as i64,
            ),
            (
                "off:FablexPipelineOutput.veto_reason",
                offset_of!(FablexPipelineOutput, veto_reason) as i64,
            ),
            // FablexPluginVTable
            (
                "size:FablexPluginVTable",
                size_of::<FablexPluginVTable>() as i64,
            ),
            (
                "off:FablexPluginVTable.struct_size",
                offset_of!(FablexPluginVTable, struct_size) as i64,
            ),
            (
                "off:FablexPluginVTable.abi_major",
                offset_of!(FablexPluginVTable, abi_major) as i64,
            ),
            (
                "off:FablexPluginVTable.abi_minor",
                offset_of!(FablexPluginVTable, abi_minor) as i64,
            ),
            (
                "off:FablexPluginVTable.plugin_ctx",
                offset_of!(FablexPluginVTable, plugin_ctx) as i64,
            ),
            (
                "off:FablexPluginVTable.mod_id",
                offset_of!(FablexPluginVTable, mod_id) as i64,
            ),
            (
                "off:FablexPluginVTable.on_register",
                offset_of!(FablexPluginVTable, on_register) as i64,
            ),
            (
                "off:FablexPluginVTable.on_world_pre_init",
                offset_of!(FablexPluginVTable, on_world_pre_init) as i64,
            ),
            (
                "off:FablexPluginVTable.on_world_ready",
                offset_of!(FablexPluginVTable, on_world_ready) as i64,
            ),
            (
                "off:FablexPluginVTable.on_tick",
                offset_of!(FablexPluginVTable, on_tick) as i64,
            ),
            (
                "off:FablexPluginVTable.on_unload",
                offset_of!(FablexPluginVTable, on_unload) as i64,
            ),
            // 6 Domain VTables
            (
                "size:FablexCharacterV0",
                size_of::<FablexCharacterV0>() as i64,
            ),
            (
                "off:FablexCharacterV0.struct_size",
                offset_of!(FablexCharacterV0, struct_size) as i64,
            ),
            (
                "off:FablexCharacterV0.version",
                offset_of!(FablexCharacterV0, version) as i64,
            ),
            (
                "off:FablexCharacterV0.domain_ctx",
                offset_of!(FablexCharacterV0, domain_ctx) as i64,
            ),
            (
                "off:FablexCharacterV0.set_slot_mesh_override",
                offset_of!(FablexCharacterV0, set_slot_mesh_override) as i64,
            ),
            (
                "off:FablexCharacterV0.register_wardrobe_item",
                offset_of!(FablexCharacterV0, register_wardrobe_item) as i64,
            ),
            ("size:FablexUiV0", size_of::<FablexUiV0>() as i64),
            (
                "off:FablexUiV0.struct_size",
                offset_of!(FablexUiV0, struct_size) as i64,
            ),
            (
                "off:FablexUiV0.version",
                offset_of!(FablexUiV0, version) as i64,
            ),
            (
                "off:FablexUiV0.domain_ctx",
                offset_of!(FablexUiV0, domain_ctx) as i64,
            ),
            (
                "off:FablexUiV0.is_overlay_enabled",
                offset_of!(FablexUiV0, is_overlay_enabled) as i64,
            ),
            (
                "off:FablexUiV0.subscribe_menu_event",
                offset_of!(FablexUiV0, subscribe_menu_event) as i64,
            ),
            ("size:FablexEconomyV0", size_of::<FablexEconomyV0>() as i64),
            (
                "off:FablexEconomyV0.struct_size",
                offset_of!(FablexEconomyV0, struct_size) as i64,
            ),
            (
                "off:FablexEconomyV0.version",
                offset_of!(FablexEconomyV0, version) as i64,
            ),
            (
                "off:FablexEconomyV0.domain_ctx",
                offset_of!(FablexEconomyV0, domain_ctx) as i64,
            ),
            (
                "off:FablexEconomyV0.register_shop_populate_hook",
                offset_of!(FablexEconomyV0, register_shop_populate_hook) as i64,
            ),
            (
                "off:FablexEconomyV0.register_job_reward_hook",
                offset_of!(FablexEconomyV0, register_job_reward_hook) as i64,
            ),
            (
                "size:FablexNpcSocialV0",
                size_of::<FablexNpcSocialV0>() as i64,
            ),
            (
                "off:FablexNpcSocialV0.struct_size",
                offset_of!(FablexNpcSocialV0, struct_size) as i64,
            ),
            (
                "off:FablexNpcSocialV0.version",
                offset_of!(FablexNpcSocialV0, version) as i64,
            ),
            (
                "off:FablexNpcSocialV0.domain_ctx",
                offset_of!(FablexNpcSocialV0, domain_ctx) as i64,
            ),
            (
                "off:FablexNpcSocialV0.get_memory_flag",
                offset_of!(FablexNpcSocialV0, get_memory_flag) as i64,
            ),
            (
                "off:FablexNpcSocialV0.register_relationship_hook",
                offset_of!(FablexNpcSocialV0, register_relationship_hook) as i64,
            ),
            ("size:FablexCombatV0", size_of::<FablexCombatV0>() as i64),
            (
                "off:FablexCombatV0.struct_size",
                offset_of!(FablexCombatV0, struct_size) as i64,
            ),
            (
                "off:FablexCombatV0.version",
                offset_of!(FablexCombatV0, version) as i64,
            ),
            (
                "off:FablexCombatV0.domain_ctx",
                offset_of!(FablexCombatV0, domain_ctx) as i64,
            ),
            (
                "off:FablexCombatV0.register_damage_hook",
                offset_of!(FablexCombatV0, register_damage_hook) as i64,
            ),
            (
                "off:FablexCombatV0.register_encounter_spawn_hook",
                offset_of!(FablexCombatV0, register_encounter_spawn_hook) as i64,
            ),
            ("size:FablexWorldV0", size_of::<FablexWorldV0>() as i64),
            (
                "off:FablexWorldV0.struct_size",
                offset_of!(FablexWorldV0, struct_size) as i64,
            ),
            (
                "off:FablexWorldV0.version",
                offset_of!(FablexWorldV0, version) as i64,
            ),
            (
                "off:FablexWorldV0.domain_ctx",
                offset_of!(FablexWorldV0, domain_ctx) as i64,
            ),
            (
                "off:FablexWorldV0.get_quest_stage",
                offset_of!(FablexWorldV0, get_quest_stage) as i64,
            ),
            (
                "off:FablexWorldV0.mount_audio_override",
                offset_of!(FablexWorldV0, mount_audio_override) as i64,
            ),
            // All 15 Domain Payload Structs
            (
                "size:FablexUiDrawContext",
                size_of::<FablexUiDrawContext>() as i64,
            ),
            (
                "off:FablexUiDrawContext.panel",
                offset_of!(FablexUiDrawContext, panel) as i64,
            ),
            (
                "off:FablexUiDrawContext.is_hdr",
                offset_of!(FablexUiDrawContext, is_hdr) as i64,
            ),
            ("size:FablexMenuEvent", size_of::<FablexMenuEvent>() as i64),
            (
                "off:FablexMenuEvent.kind",
                offset_of!(FablexMenuEvent, kind) as i64,
            ),
            (
                "off:FablexMenuEvent.menu_id",
                offset_of!(FablexMenuEvent, menu_id) as i64,
            ),
            (
                "size:FablexShopPopulateEvent",
                size_of::<FablexShopPopulateEvent>() as i64,
            ),
            (
                "off:FablexShopPopulateEvent.shop_id",
                offset_of!(FablexShopPopulateEvent, shop_id) as i64,
            ),
            (
                "off:FablexShopPopulateEvent.vendor",
                offset_of!(FablexShopPopulateEvent, vendor) as i64,
            ),
            (
                "off:FablexShopPopulateEvent.stock_count",
                offset_of!(FablexShopPopulateEvent, stock_count) as i64,
            ),
            (
                "size:FablexPriceCalcEvent",
                size_of::<FablexPriceCalcEvent>() as i64,
            ),
            (
                "off:FablexPriceCalcEvent.shop_id",
                offset_of!(FablexPriceCalcEvent, shop_id) as i64,
            ),
            (
                "off:FablexPriceCalcEvent.final_price",
                offset_of!(FablexPriceCalcEvent, final_price) as i64,
            ),
            (
                "off:FablexPriceCalcEvent.reputation_factor",
                offset_of!(FablexPriceCalcEvent, reputation_factor) as i64,
            ),
            (
                "size:FablexPropertyRentEvent",
                size_of::<FablexPropertyRentEvent>() as i64,
            ),
            (
                "off:FablexPropertyRentEvent.property_id",
                offset_of!(FablexPropertyRentEvent, property_id) as i64,
            ),
            (
                "off:FablexPropertyRentEvent.final_rent",
                offset_of!(FablexPropertyRentEvent, final_rent) as i64,
            ),
            (
                "off:FablexPropertyRentEvent.tax_rate",
                offset_of!(FablexPropertyRentEvent, tax_rate) as i64,
            ),
            (
                "size:FablexJobRewardEvent",
                size_of::<FablexJobRewardEvent>() as i64,
            ),
            (
                "off:FablexJobRewardEvent.job_id",
                offset_of!(FablexJobRewardEvent, job_id) as i64,
            ),
            (
                "off:FablexJobRewardEvent.tier",
                offset_of!(FablexJobRewardEvent, tier) as i64,
            ),
            (
                "off:FablexJobRewardEvent.final_reward",
                offset_of!(FablexJobRewardEvent, final_reward) as i64,
            ),
            (
                "size:FablexNpcRoutineEvent",
                size_of::<FablexNpcRoutineEvent>() as i64,
            ),
            (
                "off:FablexNpcRoutineEvent.npc_id",
                offset_of!(FablexNpcRoutineEvent, npc_id) as i64,
            ),
            (
                "off:FablexNpcRoutineEvent.hour_of_day",
                offset_of!(FablexNpcRoutineEvent, hour_of_day) as i64,
            ),
            (
                "off:FablexNpcRoutineEvent.override_blocked",
                offset_of!(FablexNpcRoutineEvent, override_blocked) as i64,
            ),
            (
                "size:FablexNpcRelationshipEvent",
                size_of::<FablexNpcRelationshipEvent>() as i64,
            ),
            (
                "off:FablexNpcRelationshipEvent.npc_id",
                offset_of!(FablexNpcRelationshipEvent, npc_id) as i64,
            ),
            (
                "off:FablexNpcRelationshipEvent.affinity_after",
                offset_of!(FablexNpcRelationshipEvent, affinity_after) as i64,
            ),
            (
                "off:FablexNpcRelationshipEvent.relationship_tier",
                offset_of!(FablexNpcRelationshipEvent, relationship_tier) as i64,
            ),
            (
                "size:FablexDamageEvent",
                size_of::<FablexDamageEvent>() as i64,
            ),
            (
                "off:FablexDamageEvent.attacker",
                offset_of!(FablexDamageEvent, attacker) as i64,
            ),
            (
                "off:FablexDamageEvent.kind",
                offset_of!(FablexDamageEvent, kind) as i64,
            ),
            (
                "off:FablexDamageEvent.final_damage",
                offset_of!(FablexDamageEvent, final_damage) as i64,
            ),
            (
                "off:FablexDamageEvent.cancelled",
                offset_of!(FablexDamageEvent, cancelled) as i64,
            ),
            (
                "size:FablexSpellUpgradeEvent",
                size_of::<FablexSpellUpgradeEvent>() as i64,
            ),
            (
                "off:FablexSpellUpgradeEvent.caster",
                offset_of!(FablexSpellUpgradeEvent, caster) as i64,
            ),
            (
                "off:FablexSpellUpgradeEvent.level",
                offset_of!(FablexSpellUpgradeEvent, level) as i64,
            ),
            (
                "off:FablexSpellUpgradeEvent.power_scale",
                offset_of!(FablexSpellUpgradeEvent, power_scale) as i64,
            ),
            (
                "size:FablexFinisherEvent",
                size_of::<FablexFinisherEvent>() as i64,
            ),
            (
                "off:FablexFinisherEvent.attacker",
                offset_of!(FablexFinisherEvent, attacker) as i64,
            ),
            (
                "off:FablexFinisherEvent.finisher_id",
                offset_of!(FablexFinisherEvent, finisher_id) as i64,
            ),
            (
                "off:FablexFinisherEvent.allow_trigger",
                offset_of!(FablexFinisherEvent, allow_trigger) as i64,
            ),
            (
                "size:FablexEncounterSpawnEvent",
                size_of::<FablexEncounterSpawnEvent>() as i64,
            ),
            (
                "off:FablexEncounterSpawnEvent.encounter_id",
                offset_of!(FablexEncounterSpawnEvent, encounter_id) as i64,
            ),
            (
                "off:FablexEncounterSpawnEvent.spawn_pos",
                offset_of!(FablexEncounterSpawnEvent, spawn_pos) as i64,
            ),
            (
                "off:FablexEncounterSpawnEvent.difficulty_scale",
                offset_of!(FablexEncounterSpawnEvent, difficulty_scale) as i64,
            ),
            (
                "size:FablexQuestStageEvent",
                size_of::<FablexQuestStageEvent>() as i64,
            ),
            (
                "off:FablexQuestStageEvent.quest_id",
                offset_of!(FablexQuestStageEvent, quest_id) as i64,
            ),
            (
                "off:FablexQuestStageEvent.previous_stage",
                offset_of!(FablexQuestStageEvent, previous_stage) as i64,
            ),
            (
                "off:FablexQuestStageEvent.new_stage",
                offset_of!(FablexQuestStageEvent, new_stage) as i64,
            ),
            (
                "size:FablexDemonDoorEvent",
                size_of::<FablexDemonDoorEvent>() as i64,
            ),
            (
                "off:FablexDemonDoorEvent.door_id",
                offset_of!(FablexDemonDoorEvent, door_id) as i64,
            ),
            (
                "off:FablexDemonDoorEvent.unlocked",
                offset_of!(FablexDemonDoorEvent, unlocked) as i64,
            ),
            (
                "off:FablexDemonDoorEvent.allow_unlock",
                offset_of!(FablexDemonDoorEvent, allow_unlock) as i64,
            ),
            (
                "size:FablexRegionStreamEvent",
                size_of::<FablexRegionStreamEvent>() as i64,
            ),
            (
                "off:FablexRegionStreamEvent.region_id",
                offset_of!(FablexRegionStreamEvent, region_id) as i64,
            ),
            (
                "off:FablexRegionStreamEvent.loading",
                offset_of!(FablexRegionStreamEvent, loading) as i64,
            ),
            (
                "off:FablexRegionStreamEvent.player_pos",
                offset_of!(FablexRegionStreamEvent, player_pos) as i64,
            ),
        ];

        assert_eq!(
            c_values.len(),
            expected.len(),
            "probe output count must match expected check count"
        );
        for (key, rust_val) in expected {
            let c_val = c_values
                .get(key)
                .copied()
                .unwrap_or_else(|| panic!("missing C11 probe value for {key}"));
            assert_eq!(
                c_val, rust_val,
                "C11/Rust ABI layout mismatch for {key}: C={c_val}, Rust={rust_val}"
            );
        }
    }
}
