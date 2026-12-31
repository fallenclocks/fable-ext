//! Integration tests covering safe FFI wrappers (`HostApi`, `DomainQueries`, all 6
//! `0.x-experimental` domains), bounded two-call buffer sizing, `FablexPlugin` lifecycle,
//! double-unload/UAF immunity, and panic barriers across every `extern "C"` boundary.

#![allow(unsafe_code)]

use core::ffi::c_void;
use std::collections::BTreeMap;
use std::mem::{size_of, MaybeUninit};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Barrier, Mutex};
use std::thread;
use std::time::Duration;

use fablex_abi::{
    pack_domain_version, FablexBytes, FablexCallbackHandle, FablexCharacterSlot, FablexCharacterV0,
    FablexCombatV0, FablexDamageEvent, FablexDamageKind, FablexDemonDoorEvent, FablexEconomyV0,
    FablexEncounterSpawnEvent, FablexEntityHandle, FablexEventCallbackFn, FablexFinisherEvent,
    FablexHostApi, FablexJobRewardEvent, FablexLogLevel, FablexMenuEvent, FablexMenuEventKind,
    FablexNpcRelationshipEvent, FablexNpcRoutineEvent, FablexNpcSocialV0, FablexPluginVTable,
    FablexPriceCalcEvent, FablexPropertyRentEvent, FablexQuestStageEvent, FablexRegionStreamEvent,
    FablexShopPopulateEvent, FablexSpellUpgradeEvent, FablexStatus, FablexStr, FablexUiDrawContext,
    FablexUiPanelHandle, FablexUiV0, FablexVec3, FablexWorldV0, FABLEX_ABI_MAJOR, FABLEX_ABI_MINOR,
    FABLEX_DOMAIN_CHARACTER, FABLEX_DOMAIN_COMBAT, FABLEX_DOMAIN_ECONOMY, FABLEX_DOMAIN_NPC_SOCIAL,
    FABLEX_DOMAIN_UI, FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1, FABLEX_DOMAIN_WORLD,
};
use fablex_sdk::{ConfigError, FablexPlugin, HostApi, SdkError, MAX_HOST_BUFFER_BYTES};
use serde::Serialize;

// ============================================================================
// Fake C Host Harness
// ============================================================================

#[derive(Default)]
struct FakeHostState {
    logs: Vec<(String, FablexLogLevel, String)>,
    emitted_events: Vec<(String, String, String)>,
    event_subs: Vec<(String, FablexEventCallbackFn, usize)>,
    fail_subscribe: bool,
    cosave: BTreeMap<String, Vec<u8>>,
    config_toml: Vec<u8>,
    config_mode: ConfigBugMode,
    config_calls: usize,
    next_handle: u64,
    query_domain_calls: usize,
    // Domain tracking
    domains_enabled: [bool; 6],
    slot_override: Option<(u32, String)>,
    morph_weight: f32,
    wardrobe_count: usize,
    overlay_enabled: bool,
    ui_capture: (bool, bool, bool),
    panel_count: usize,
    memory_flag: i64,
    settlement_rep: f32,
    weapon_stat: f32,
    quest_stage: i32,
    time_of_day: f32,
    weather: String,
    audio_override: Option<(String, String)>,
    // Registered domain callbacks for invocation checks
    price_cb: Option<(fablex_abi::FablexPriceCalcCallbackFn, usize)>,
    damage_cb: Option<(fablex_abi::FablexDamageCallbackFn, usize)>,
    quest_cb: Option<(fablex_abi::FablexQuestStageCallbackFn, usize)>,
    demon_door_cb: Option<(fablex_abi::FablexDemonDoorCallbackFn, usize)>,
    ui_draw_cb: Option<(fablex_abi::FablexUiDrawCallbackFn, usize)>,
    menu_cb: Option<(fablex_abi::FablexMenuEventCallbackFn, usize)>,
    routine_cb: Option<(fablex_abi::FablexNpcRoutineCallbackFn, usize)>,
    // Boxed, because the SDK borrows them while a fake host function holds `&mut` to the state.
    char_vtable: Box<FablexCharacterV0>,
    ui_vtable: Box<FablexUiV0>,
    econ_vtable: Box<FablexEconomyV0>,
    npc_vtable: Box<FablexNpcSocialV0>,
    combat_vtable: Box<FablexCombatV0>,
    world_vtable: Box<FablexWorldV0>,
    // ABI 0.2 interop: name -> (invoke fn, ctx, raw vtable)
    interfaces: BTreeMap<String, (fablex_abi::FablexInterfaceInvokeFn, usize, usize)>,
    invoke_calls: usize,
    actor_cosave: BTreeMap<(u64, String), Vec<u8>>,
}

#[derive(Default, Clone, Copy)]
enum ConfigBugMode {
    #[default]
    Normal,
    GrowOnce,
    OversizedRequest,
    NonIncreasingRequiredLen,
    OverflowWrittenLen,
    InfiniteGrowth,
}

/// Owns the state through the pointer that the host functions get as `host_ctx`. With a `Box` or a
/// local instead, each use by the test would invalidate that pointer.
struct FakeHost(*mut FakeHostState);

impl FakeHost {
    fn new(state: FakeHostState) -> Self {
        Self(Box::into_raw(Box::new(state)))
    }
}

impl std::ops::Deref for FakeHost {
    type Target = FakeHostState;

    fn deref(&self) -> &FakeHostState {
        unsafe { &*self.0 }
    }
}

impl std::ops::DerefMut for FakeHost {
    fn deref_mut(&mut self) -> &mut FakeHostState {
        unsafe { &mut *self.0 }
    }
}

impl Drop for FakeHost {
    fn drop(&mut self) {
        drop(unsafe { Box::from_raw(self.0) });
    }
}

impl FakeHost {
    fn new_all_domains() -> Self {
        let mut state = Self::new(FakeHostState {
            domains_enabled: [true; 6],
            overlay_enabled: true,
            config_toml: b"enabled = true\nspeed = 1.25\n".to_vec(),
            next_handle: 1,
            ..FakeHostState::default()
        });
        let ctx_ptr = state.0.cast::<c_void>();

        *state.char_vtable = FablexCharacterV0 {
            domain_ctx: ctx_ptr,
            set_slot_mesh_override: Some(fake_set_slot_mesh_override),
            get_morph_weight: Some(fake_get_morph_weight),
            set_morph_weight: Some(fake_set_morph_weight),
            register_wardrobe_item: Some(fake_register_wardrobe_item),
            ..FablexCharacterV0::empty()
        };
        *state.ui_vtable = FablexUiV0 {
            domain_ctx: ctx_ptr,
            is_overlay_enabled: Some(fake_is_overlay_enabled),
            register_panel: Some(fake_register_panel),
            unregister_panel: Some(fake_unregister_panel),
            set_input_capture: Some(fake_set_input_capture),
            subscribe_menu_event: Some(fake_subscribe_menu_event),
            ..FablexUiV0::empty()
        };
        *state.econ_vtable = FablexEconomyV0 {
            domain_ctx: ctx_ptr,
            register_shop_populate_hook: Some(fake_reg_shop),
            register_price_calc_hook: Some(fake_reg_price),
            register_property_rent_hook: Some(fake_reg_rent),
            register_job_reward_hook: Some(fake_reg_job),
            ..FablexEconomyV0::empty()
        };
        *state.npc_vtable = FablexNpcSocialV0 {
            domain_ctx: ctx_ptr,
            get_memory_flag: Some(fake_get_mem_flag),
            set_memory_flag: Some(fake_set_mem_flag),
            get_settlement_reputation: Some(fake_get_rep),
            set_settlement_reputation: Some(fake_set_rep),
            register_routine_hook: Some(fake_reg_routine),
            register_relationship_hook: Some(fake_reg_relationship),
            ..FablexNpcSocialV0::empty()
        };
        *state.combat_vtable = FablexCombatV0 {
            domain_ctx: ctx_ptr,
            register_damage_hook: Some(fake_reg_damage),
            register_spell_upgrade_hook: Some(fake_reg_spell),
            register_finisher_hook: Some(fake_reg_finisher),
            override_weapon_stat: Some(fake_override_weapon_stat),
            register_encounter_spawn_hook: Some(fake_reg_encounter),
            ..FablexCombatV0::empty()
        };
        *state.world_vtable = FablexWorldV0 {
            domain_ctx: ctx_ptr,
            get_quest_stage: Some(fake_get_quest),
            set_quest_stage: Some(fake_set_quest),
            register_quest_stage_hook: Some(fake_reg_quest),
            register_demon_door_hook: Some(fake_reg_demon_door),
            set_time_of_day: Some(fake_set_time),
            set_weather_override: Some(fake_set_weather),
            register_region_stream_hook: Some(fake_reg_region),
            mount_audio_override: Some(fake_mount_audio),
            ..FablexWorldV0::empty()
        };

        state
    }

    fn host_api(&self) -> FablexHostApi {
        FablexHostApi {
            struct_size: size_of::<FablexHostApi>() as u32,
            abi_major: FABLEX_ABI_MAJOR,
            abi_minor: FABLEX_ABI_MINOR,
            host_ctx: self.0.cast::<c_void>(),
            log: Some(fake_log),
            emit_event: Some(fake_emit_event),
            subscribe_event: Some(fake_subscribe_event),
            cosave_get: Some(fake_cosave_get),
            cosave_set: Some(fake_cosave_set),
            cosave_delete: Some(fake_cosave_delete),
            get_config_toml: Some(fake_get_config_toml),
            query_domain: Some(fake_query_domain),
            resolve_id: Some(fake_resolve_id),
            get_build_info: None,
            hook_install: None,
            hook_remove: None,
            provide_interface: Some(fake_provide_interface),
            query_interface: Some(fake_query_interface),
            call_interface: Some(fake_call_interface),
            has_capability: Some(fake_has_capability),
            cosave_actor_get: Some(fake_cosave_actor_get),
            cosave_actor_set: Some(fake_cosave_actor_set),
            cosave_actor_delete: None,
            resolve_field: Some(fake_resolve_field),
            lease_acquire: None,
            lease_release: None,
            lease_check: None,
            morph_set: None,
            morph_get: None,
            morph_value: None,
            morph_clear: None,
            pipeline_register: None,
            pipeline_remove: None,
            pipeline_constant: None,
            actuate: None,
            run_on_frame_thread: None,
            unsubscribe_event: None,
            content_get: None,
            content_list: None,
            contract_ask: None,
            contract_list: None,
            input_state: None,
            input_events: None,
            input_capture: None,
        }
    }
}

impl FakeHostState {
    fn next_cb_handle(&mut self) -> FablexCallbackHandle {
        let h = self.next_handle;
        self.next_handle += 1;
        FablexCallbackHandle(h)
    }
}

unsafe extern "C" fn fake_provide_interface(
    ctx: *mut c_void,
    mod_id: FablexStr,
    name: FablexStr,
    _version: FablexStr,
    invoke_fn: fablex_abi::FablexInterfaceInvokeFn,
    invoke_ctx: *mut c_void,
    raw_vtable: *const c_void,
) -> FablexStatus {
    let s = unsafe { state_mut(ctx) };
    let full = format!(
        "{}/{}",
        unsafe { mod_id.as_str() }.unwrap(),
        unsafe { name.as_str() }.unwrap()
    );
    if s.interfaces.contains_key(&full) {
        return FablexStatus::ErrConflict;
    }
    s.interfaces
        .insert(full, (invoke_fn, invoke_ctx as usize, raw_vtable as usize));
    FablexStatus::Ok
}

unsafe extern "C" fn fake_query_interface(
    ctx: *mut c_void,
    name: FablexStr,
    _req: FablexStr,
) -> *const c_void {
    let s = unsafe { state_mut(ctx) };
    let key = unsafe { name.as_str() }.unwrap();
    s.interfaces
        .get(key)
        .map_or(core::ptr::null(), |(_, _, vt)| *vt as *const c_void)
}

#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn fake_call_interface(
    ctx: *mut c_void,
    _mod_id: FablexStr,
    name: FablexStr,
    _req: FablexStr,
    method: FablexStr,
    args: FablexStr,
    out_buf: *mut u8,
    cap: usize,
    out_len: *mut usize,
) -> FablexStatus {
    let s = unsafe { state_mut(ctx) };
    let key = unsafe { name.as_str() }.unwrap();
    let Some(&(f, ictx, _)) = s.interfaces.get(key) else {
        return FablexStatus::ErrNotFound;
    };
    s.invoke_calls += 1;
    // Pass-through: the provider sees the caller's buffer, so its result cache is exercised.
    unsafe { f.unwrap()(ictx as *mut c_void, method, args, out_buf, cap, out_len) }
}

unsafe extern "C" fn fake_has_capability(_ctx: *mut c_void, name: FablexStr) -> bool {
    (unsafe { name.as_str() }) == Ok("core.interop")
}

unsafe extern "C" fn fake_cosave_actor_get(
    ctx: *mut c_void,
    _mod_id: FablexStr,
    actor: u64,
    key: FablexStr,
    out_buf: *mut u8,
    cap: usize,
    out_len: *mut usize,
) -> FablexStatus {
    let s = unsafe { state_mut(ctx) };
    let k = (actor, unsafe { key.as_str() }.unwrap().to_owned());
    let Some(v) = s.actor_cosave.get(&k) else {
        return FablexStatus::ErrNotFound;
    };
    unsafe { *out_len = v.len() };
    if out_buf.is_null() || cap < v.len() {
        return FablexStatus::ErrBufferTooSmall;
    }
    unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), out_buf, v.len()) };
    FablexStatus::Ok
}

unsafe extern "C" fn fake_cosave_actor_set(
    ctx: *mut c_void,
    _mod_id: FablexStr,
    actor: u64,
    key: FablexStr,
    value: FablexBytes,
) -> FablexStatus {
    let s = unsafe { state_mut(ctx) };
    let k = (actor, unsafe { key.as_str() }.unwrap().to_owned());
    s.actor_cosave
        .insert(k, unsafe { value.as_slice() }.unwrap().to_vec());
    FablexStatus::Ok
}

unsafe extern "C" fn fake_resolve_field(
    _ctx: *mut c_void,
    _mod_id: FablexStr,
    id: FablexStr,
    out_offset: *mut u32,
    out_type: *mut u32,
) -> FablexStatus {
    match unsafe { id.as_str() } {
        Ok("character.health") => {
            unsafe {
                *out_offset = 0x130;
                if !out_type.is_null() {
                    *out_type = fablex_abi::FABLEX_VALUE_F32;
                }
            }
            FablexStatus::Ok
        }
        _ => FablexStatus::ErrNotFound,
    }
}

unsafe extern "C" fn fake_resolve_id(
    _ctx: *mut c_void,
    _mod_id: FablexStr,
    id: FablexStr,
    out: *mut u64,
) -> FablexStatus {
    match unsafe { id.as_str() } {
        Ok("player.apply_damage") => {
            unsafe { *out = 0x1_4000_1234 };
            FablexStatus::Ok
        }
        _ => FablexStatus::ErrNotFound,
    }
}

unsafe fn state_mut<'a>(ctx: *mut c_void) -> &'a mut FakeHostState {
    unsafe { &mut *ctx.cast::<FakeHostState>() }
}

unsafe extern "C" fn fake_log(
    ctx: *mut c_void,
    mod_id: FablexStr,
    level: FablexLogLevel,
    msg: FablexStr,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    let Ok(m) = (unsafe { mod_id.as_str() }) else {
        return FablexStatus::ErrInvalidArg;
    };
    let Ok(text) = (unsafe { msg.as_str() }) else {
        return FablexStatus::ErrInvalidArg;
    };
    st.logs.push((m.to_owned(), level, text.to_owned()));
    FablexStatus::Ok
}

unsafe extern "C" fn fake_emit_event(
    ctx: *mut c_void,
    mod_id: FablexStr,
    topic: FablexStr,
    json_payload: FablexStr,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    let (Ok(m), Ok(t), Ok(p)) = (
        unsafe { mod_id.as_str() },
        unsafe { topic.as_str() },
        unsafe { json_payload.as_str() },
    ) else {
        return FablexStatus::ErrInvalidArg;
    };
    st.emitted_events
        .push((m.to_owned(), t.to_owned(), p.to_owned()));
    FablexStatus::Ok
}

unsafe extern "C" fn fake_subscribe_event(
    ctx: *mut c_void,
    _mod_id: FablexStr,
    topic: FablexStr,
    cb: FablexEventCallbackFn,
    user_data: *mut c_void,
    out_handle: *mut FablexCallbackHandle,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    if st.fail_subscribe {
        return FablexStatus::ErrQuotaExceeded;
    }
    let Ok(t) = (unsafe { topic.as_str() }) else {
        return FablexStatus::ErrInvalidArg;
    };
    st.event_subs.push((t.to_owned(), cb, user_data as usize));
    unsafe { *out_handle = st.next_cb_handle() };
    FablexStatus::Ok
}

unsafe extern "C" fn fake_cosave_get(
    ctx: *mut c_void,
    mod_id: FablexStr,
    key: FablexStr,
    out_buf: *mut u8,
    buf_cap: usize,
    out_len: *mut usize,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    let (Ok(m), Ok(k)) = (unsafe { mod_id.as_str() }, unsafe { key.as_str() }) else {
        return FablexStatus::ErrInvalidArg;
    };
    let full = format!("{m}:{k}");
    let Some(val) = st.cosave.get(&full) else {
        return FablexStatus::ErrNotFound;
    };
    unsafe { *out_len = val.len() };
    if buf_cap < val.len() {
        return FablexStatus::ErrBufferTooSmall;
    }
    if !val.is_empty() {
        unsafe { core::ptr::copy_nonoverlapping(val.as_ptr(), out_buf, val.len()) };
    }
    FablexStatus::Ok
}

unsafe extern "C" fn fake_cosave_set(
    ctx: *mut c_void,
    mod_id: FablexStr,
    key: FablexStr,
    value: FablexBytes,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    let (Ok(m), Ok(k), Ok(v)) = (
        unsafe { mod_id.as_str() },
        unsafe { key.as_str() },
        unsafe { value.as_slice() },
    ) else {
        return FablexStatus::ErrInvalidArg;
    };
    st.cosave.insert(format!("{m}:{k}"), v.to_vec());
    FablexStatus::Ok
}

unsafe extern "C" fn fake_cosave_delete(
    ctx: *mut c_void,
    mod_id: FablexStr,
    key: FablexStr,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    let (Ok(m), Ok(k)) = (unsafe { mod_id.as_str() }, unsafe { key.as_str() }) else {
        return FablexStatus::ErrInvalidArg;
    };
    if st.cosave.remove(&format!("{m}:{k}")).is_some() {
        FablexStatus::Ok
    } else {
        FablexStatus::ErrNotFound
    }
}

unsafe extern "C" fn fake_get_config_toml(
    ctx: *mut c_void,
    _mod_id: FablexStr,
    out_buf: *mut u8,
    buf_cap: usize,
    out_len: *mut usize,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    st.config_calls += 1;
    match st.config_mode {
        ConfigBugMode::Normal => {
            unsafe { *out_len = st.config_toml.len() };
            if buf_cap < st.config_toml.len() {
                return FablexStatus::ErrBufferTooSmall;
            }
            if !st.config_toml.is_empty() {
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        st.config_toml.as_ptr(),
                        out_buf,
                        st.config_toml.len(),
                    )
                };
            }
            FablexStatus::Ok
        }
        ConfigBugMode::GrowOnce => {
            if st.config_calls == 1 {
                unsafe { *out_len = 4 };
                return FablexStatus::ErrBufferTooSmall;
            }
            unsafe { *out_len = st.config_toml.len() };
            if buf_cap < st.config_toml.len() {
                return FablexStatus::ErrBufferTooSmall;
            }
            unsafe {
                core::ptr::copy_nonoverlapping(
                    st.config_toml.as_ptr(),
                    out_buf,
                    st.config_toml.len(),
                )
            };
            FablexStatus::Ok
        }
        ConfigBugMode::OversizedRequest => {
            unsafe { *out_len = MAX_HOST_BUFFER_BYTES + 1 };
            FablexStatus::ErrBufferTooSmall
        }
        ConfigBugMode::NonIncreasingRequiredLen => {
            unsafe { *out_len = buf_cap };
            FablexStatus::ErrBufferTooSmall
        }
        ConfigBugMode::OverflowWrittenLen => {
            unsafe { *out_len = buf_cap + 10 };
            FablexStatus::Ok
        }
        ConfigBugMode::InfiniteGrowth => {
            unsafe { *out_len = buf_cap + 16 };
            FablexStatus::ErrBufferTooSmall
        }
    }
}

unsafe extern "C" fn fake_query_domain(
    ctx: *mut c_void,
    domain_id: u32,
    _min_version: u32,
) -> *const c_void {
    let st = unsafe { state_mut(ctx) };
    st.query_domain_calls += 1;
    match domain_id {
        FABLEX_DOMAIN_CHARACTER if st.domains_enabled[0] => {
            (&*st.char_vtable as *const FablexCharacterV0).cast()
        }
        FABLEX_DOMAIN_UI if st.domains_enabled[1] => (&*st.ui_vtable as *const FablexUiV0).cast(),
        FABLEX_DOMAIN_ECONOMY if st.domains_enabled[2] => {
            (&*st.econ_vtable as *const FablexEconomyV0).cast()
        }
        FABLEX_DOMAIN_NPC_SOCIAL if st.domains_enabled[3] => {
            (&*st.npc_vtable as *const FablexNpcSocialV0).cast()
        }
        FABLEX_DOMAIN_COMBAT if st.domains_enabled[4] => {
            (&*st.combat_vtable as *const FablexCombatV0).cast()
        }
        FABLEX_DOMAIN_WORLD if st.domains_enabled[5] => {
            (&*st.world_vtable as *const FablexWorldV0).cast()
        }
        _ => core::ptr::null(),
    }
}

// Domain fake methods
unsafe extern "C" fn fake_set_slot_mesh_override(
    ctx: *mut c_void,
    slot: u32,
    vpath: FablexStr,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    let Ok(vp) = (unsafe { vpath.as_str() }) else {
        return FablexStatus::ErrInvalidArg;
    };
    st.slot_override = Some((slot, vp.to_owned()));
    FablexStatus::Ok
}

unsafe extern "C" fn fake_get_morph_weight(
    ctx: *mut c_void,
    _entity: FablexEntityHandle,
    _morph_id: FablexStr,
    out_weight: *mut f32,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    unsafe { *out_weight = st.morph_weight };
    FablexStatus::Ok
}

unsafe extern "C" fn fake_set_morph_weight(
    ctx: *mut c_void,
    _entity: FablexEntityHandle,
    _morph_id: FablexStr,
    weight: f32,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    st.morph_weight = weight;
    FablexStatus::Ok
}

unsafe extern "C" fn fake_register_wardrobe_item(
    ctx: *mut c_void,
    _id: FablexStr,
    _model: FablexStr,
    _mat: FablexStr,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    st.wardrobe_count += 1;
    FablexStatus::Ok
}

unsafe extern "C" fn fake_is_overlay_enabled(ctx: *mut c_void) -> bool {
    unsafe { state_mut(ctx) }.overlay_enabled
}

unsafe extern "C" fn fake_register_panel(
    ctx: *mut c_void,
    _mod_id: FablexStr,
    _title: FablexStr,
    cb: fablex_abi::FablexUiDrawCallbackFn,
    user_data: *mut c_void,
    out_handle: *mut FablexUiPanelHandle,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    st.panel_count += 1;
    st.ui_draw_cb = Some((cb, user_data as usize));
    unsafe { *out_handle = FablexUiPanelHandle(st.panel_count as u64) };
    FablexStatus::Ok
}

unsafe extern "C" fn fake_unregister_panel(
    ctx: *mut c_void,
    _handle: FablexUiPanelHandle,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    st.panel_count = st.panel_count.saturating_sub(1);
    FablexStatus::Ok
}

unsafe extern "C" fn fake_set_input_capture(
    ctx: *mut c_void,
    kb: bool,
    mouse: bool,
    pad: bool,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    st.ui_capture = (kb, mouse, pad);
    FablexStatus::Ok
}

unsafe extern "C" fn fake_subscribe_menu_event(
    ctx: *mut c_void,
    cb: fablex_abi::FablexMenuEventCallbackFn,
    user_data: *mut c_void,
    out_handle: *mut FablexCallbackHandle,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    st.menu_cb = Some((cb, user_data as usize));
    unsafe { *out_handle = st.next_cb_handle() };
    FablexStatus::Ok
}

unsafe extern "C" fn fake_reg_shop(
    ctx: *mut c_void,
    _prio: i32,
    _cb: fablex_abi::FablexShopPopulateCallbackFn,
    _ud: *mut c_void,
    out_handle: *mut FablexCallbackHandle,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    unsafe { *out_handle = st.next_cb_handle() };
    FablexStatus::Ok
}

unsafe extern "C" fn fake_reg_price(
    ctx: *mut c_void,
    _prio: i32,
    cb: fablex_abi::FablexPriceCalcCallbackFn,
    ud: *mut c_void,
    out_handle: *mut FablexCallbackHandle,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    st.price_cb = Some((cb, ud as usize));
    unsafe { *out_handle = st.next_cb_handle() };
    FablexStatus::Ok
}

unsafe extern "C" fn fake_reg_rent(
    ctx: *mut c_void,
    _prio: i32,
    _cb: fablex_abi::FablexPropertyRentCallbackFn,
    _ud: *mut c_void,
    out_handle: *mut FablexCallbackHandle,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    unsafe { *out_handle = st.next_cb_handle() };
    FablexStatus::Ok
}

unsafe extern "C" fn fake_reg_job(
    ctx: *mut c_void,
    _prio: i32,
    _cb: fablex_abi::FablexJobRewardCallbackFn,
    _ud: *mut c_void,
    out_handle: *mut FablexCallbackHandle,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    unsafe { *out_handle = st.next_cb_handle() };
    FablexStatus::Ok
}

unsafe extern "C" fn fake_get_mem_flag(
    ctx: *mut c_void,
    _npc: FablexStr,
    _flag: FablexStr,
    out_val: *mut i64,
) -> FablexStatus {
    unsafe { *out_val = state_mut(ctx).memory_flag };
    FablexStatus::Ok
}

unsafe extern "C" fn fake_set_mem_flag(
    ctx: *mut c_void,
    _npc: FablexStr,
    _flag: FablexStr,
    val: i64,
) -> FablexStatus {
    unsafe { state_mut(ctx) }.memory_flag = val;
    FablexStatus::Ok
}

unsafe extern "C" fn fake_get_rep(
    ctx: *mut c_void,
    _settlement: FablexStr,
    out_rep: *mut f32,
) -> FablexStatus {
    unsafe { *out_rep = state_mut(ctx).settlement_rep };
    FablexStatus::Ok
}

unsafe extern "C" fn fake_set_rep(
    ctx: *mut c_void,
    _settlement: FablexStr,
    rep: f32,
) -> FablexStatus {
    unsafe { state_mut(ctx) }.settlement_rep = rep;
    FablexStatus::Ok
}

unsafe extern "C" fn fake_reg_routine(
    ctx: *mut c_void,
    _prio: i32,
    cb: fablex_abi::FablexNpcRoutineCallbackFn,
    ud: *mut c_void,
    out_handle: *mut FablexCallbackHandle,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    st.routine_cb = Some((cb, ud as usize));
    unsafe { *out_handle = st.next_cb_handle() };
    FablexStatus::Ok
}

unsafe extern "C" fn fake_reg_relationship(
    ctx: *mut c_void,
    _prio: i32,
    _cb: fablex_abi::FablexNpcRelationshipCallbackFn,
    _ud: *mut c_void,
    out_handle: *mut FablexCallbackHandle,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    unsafe { *out_handle = st.next_cb_handle() };
    FablexStatus::Ok
}

unsafe extern "C" fn fake_reg_damage(
    ctx: *mut c_void,
    _prio: i32,
    cb: fablex_abi::FablexDamageCallbackFn,
    ud: *mut c_void,
    out_handle: *mut FablexCallbackHandle,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    st.damage_cb = Some((cb, ud as usize));
    unsafe { *out_handle = st.next_cb_handle() };
    FablexStatus::Ok
}

unsafe extern "C" fn fake_reg_spell(
    ctx: *mut c_void,
    _prio: i32,
    _cb: fablex_abi::FablexSpellUpgradeCallbackFn,
    _ud: *mut c_void,
    out_handle: *mut FablexCallbackHandle,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    unsafe { *out_handle = st.next_cb_handle() };
    FablexStatus::Ok
}

unsafe extern "C" fn fake_reg_finisher(
    ctx: *mut c_void,
    _prio: i32,
    _cb: fablex_abi::FablexFinisherCallbackFn,
    _ud: *mut c_void,
    out_handle: *mut FablexCallbackHandle,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    unsafe { *out_handle = st.next_cb_handle() };
    FablexStatus::Ok
}

unsafe extern "C" fn fake_override_weapon_stat(
    ctx: *mut c_void,
    _weapon: FablexStr,
    _stat: FablexStr,
    val: f32,
) -> FablexStatus {
    unsafe { state_mut(ctx) }.weapon_stat = val;
    FablexStatus::Ok
}

unsafe extern "C" fn fake_reg_encounter(
    ctx: *mut c_void,
    _prio: i32,
    _cb: fablex_abi::FablexEncounterSpawnCallbackFn,
    _ud: *mut c_void,
    out_handle: *mut FablexCallbackHandle,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    unsafe { *out_handle = st.next_cb_handle() };
    FablexStatus::Ok
}

unsafe extern "C" fn fake_get_quest(
    ctx: *mut c_void,
    _quest: FablexStr,
    out_stage: *mut i32,
) -> FablexStatus {
    unsafe { *out_stage = state_mut(ctx).quest_stage };
    FablexStatus::Ok
}

unsafe extern "C" fn fake_set_quest(
    ctx: *mut c_void,
    _quest: FablexStr,
    stage: i32,
) -> FablexStatus {
    unsafe { state_mut(ctx) }.quest_stage = stage;
    FablexStatus::Ok
}

unsafe extern "C" fn fake_reg_quest(
    ctx: *mut c_void,
    _prio: i32,
    cb: fablex_abi::FablexQuestStageCallbackFn,
    ud: *mut c_void,
    out_handle: *mut FablexCallbackHandle,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    st.quest_cb = Some((cb, ud as usize));
    unsafe { *out_handle = st.next_cb_handle() };
    FablexStatus::Ok
}

unsafe extern "C" fn fake_reg_demon_door(
    ctx: *mut c_void,
    _prio: i32,
    cb: fablex_abi::FablexDemonDoorCallbackFn,
    ud: *mut c_void,
    out_handle: *mut FablexCallbackHandle,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    st.demon_door_cb = Some((cb, ud as usize));
    unsafe { *out_handle = st.next_cb_handle() };
    FablexStatus::Ok
}

unsafe extern "C" fn fake_set_time(ctx: *mut c_void, hours: f32) -> FablexStatus {
    unsafe { state_mut(ctx) }.time_of_day = hours;
    FablexStatus::Ok
}

unsafe extern "C" fn fake_set_weather(ctx: *mut c_void, weather: FablexStr) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    let Ok(w) = (unsafe { weather.as_str() }) else {
        return FablexStatus::ErrInvalidArg;
    };
    st.weather = w.to_owned();
    FablexStatus::Ok
}

unsafe extern "C" fn fake_reg_region(
    ctx: *mut c_void,
    _prio: i32,
    _cb: fablex_abi::FablexRegionStreamCallbackFn,
    _ud: *mut c_void,
    out_handle: *mut FablexCallbackHandle,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    unsafe { *out_handle = st.next_cb_handle() };
    FablexStatus::Ok
}

unsafe extern "C" fn fake_mount_audio(
    ctx: *mut c_void,
    cue: FablexStr,
    ovr: FablexStr,
) -> FablexStatus {
    let st = unsafe { state_mut(ctx) };
    let (Ok(c), Ok(o)) = (unsafe { cue.as_str() }, unsafe { ovr.as_str() }) else {
        return FablexStatus::ErrInvalidArg;
    };
    st.audio_override = Some((c.to_owned(), o.to_owned()));
    FablexStatus::Ok
}

// ============================================================================
// Tests: HostApi Validation, Buffer Sizing, Events, CoSave, Domains
// ============================================================================

#[test]
fn host_api_from_raw_rejects_invalid_vtable_and_negotiates_abi() {
    // Null pointer
    assert!(matches!(
        unsafe { HostApi::from_raw(core::ptr::null()) },
        Err(SdkError::NullPointer { .. })
    ));

    // Misaligned pointer (start from an 8-byte aligned base so +1 is guaranteed unaligned)
    #[repr(align(8))]
    struct AlignedBuf([u8; size_of::<FablexHostApi>() + 16]);
    let buf = AlignedBuf([0u8; size_of::<FablexHostApi>() + 16]);
    let misaligned_ptr = unsafe { buf.0.as_ptr().add(1) }.cast::<FablexHostApi>();
    assert!(matches!(
        unsafe { HostApi::from_raw(misaligned_ptr) },
        Err(SdkError::MisalignedPointer { .. })
    ));

    // Undersized struct_size (only 4-byte field proves we NEVER read past offset 0!)
    #[repr(C, align(8))]
    struct TinyHeader {
        struct_size: u32,
    }
    let tiny = TinyHeader {
        struct_size: (size_of::<FablexHostApi>() - 8) as u32,
    };
    assert_eq!(tiny.struct_size, (size_of::<FablexHostApi>() - 8) as u32);
    assert!(matches!(
        unsafe { HostApi::from_raw((&tiny as *const TinyHeader).cast::<FablexHostApi>()) },
        Err(SdkError::InvalidStructSize { .. })
    ));

    let state = FakeHost::new_all_domains();
    let mut api = state.host_api();

    // Major mismatch (host 1.x on a 0.x plugin)
    api.abi_major = 1;
    assert!(matches!(
        unsafe { HostApi::from_raw(&api) },
        Err(SdkError::AbiMismatch { .. })
    ));

    // While the ABI is 0.x every minor bump is breaking: host 0.(n+1) rejects a 0.n plugin.
    api.abi_major = 0;
    api.abi_minor = fablex_abi::FABLEX_ABI_MINOR + 1;
    assert!(matches!(
        unsafe { HostApi::from_raw(&api) },
        Err(SdkError::AbiMismatch { .. })
    ));

    // Exact match is accepted.
    api.abi_minor = fablex_abi::FABLEX_ABI_MINOR;
    let exact = unsafe { HostApi::from_raw(&api) }.expect("exact 0.x match must be compatible");
    assert_eq!(exact.abi_version(), (0, fablex_abi::FABLEX_ABI_MINOR));

    // Missing required fn pointer
    api.query_domain = None;
    assert!(matches!(
        unsafe { HostApi::from_raw(&api) },
        Err(SdkError::MissingFunctionPointer {
            field: "query_domain",
            ..
        })
    ));
}

#[test]
fn host_api_log_events_cosave_and_bounded_config_buffer_sizing() {
    let mut state = FakeHost::new_all_domains();
    let api = state.host_api();
    let host = unsafe { HostApi::from_raw_for_mod(&api, "albion_test") }.expect("host");

    // Log
    host.log(FablexLogLevel::Info, "hello albion").expect("log");
    assert_eq!(state.logs.len(), 1);
    assert_eq!(state.logs[0].0, "albion_test");
    assert_eq!(state.logs[0].2, "hello albion");

    // Emit JSON event
    #[derive(Serialize)]
    struct Ping {
        seq: u32,
    }
    host.emit_event("albion:ping", &Ping { seq: 7 })
        .expect("emit_event");
    assert_eq!(state.emitted_events[0].1, "albion:ping");
    assert_eq!(state.emitted_events[0].2, "{\"seq\":7}");

    // Subscribe event + invoke callback + panic inside callback caught cleanly
    let received = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let recv_clone = Arc::clone(&received);
    let handle = host
        .subscribe_event("albion:ping", move |topic, payload| {
            recv_clone
                .lock()
                .expect("lock")
                .push((topic.to_owned(), payload.to_owned()));
        })
        .expect("subscribe");
    assert!(handle.is_valid());

    // Invoke stored C trampoline
    let (ref _topic, cb, ud) = state.event_subs[0];
    unsafe {
        cb.expect("cb")(
            ud as *mut c_void,
            FablexStr::from_str("albion:ping"),
            FablexStr::from_str("{\"ok\":true}"),
        );
    }
    assert_eq!(
        *received.lock().expect("lock"),
        vec![("albion:ping".to_owned(), "{\"ok\":true}".to_owned())]
    );

    // Subscribe panicking callback and prove trampoline traps panic without aborting
    host.subscribe_event("albion:boom", |_t, _p| {
        panic!("simulated callback panic");
    })
    .expect("subscribe panic");
    let (_, panic_cb, panic_ud) = state.event_subs[1];
    unsafe {
        panic_cb.expect("cb")(
            panic_ud as *mut c_void,
            FablexStr::from_str("albion:boom"),
            FablexStr::from_str("{}"),
        );
    }

    // Failed subscription reclaims closure cleanly (verified via Drop counter)
    let dropped_on_fail = Arc::new(AtomicBool::new(false));
    struct DropFlag(Arc<AtomicBool>);
    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let guard = DropFlag(Arc::clone(&dropped_on_fail));
    state.fail_subscribe = true;
    let sub_err = host.subscribe_event("albion:fail", move |_t, _p| {
        let _ = &guard;
    });
    assert!(matches!(
        sub_err,
        Err(SdkError::HostStatus {
            status: FablexStatus::ErrQuotaExceeded,
            ..
        })
    ));
    assert!(
        dropped_on_fail.load(Ordering::SeqCst),
        "failed subscribe_event must reclaim boxed closure without leaking"
    );
    state.fail_subscribe = false;

    // HostCoSave CRUD + namespace slug protection
    let cosave = host.cosave().expect("cosave");
    assert_eq!(cosave.get("missing").expect("get missing"), None);
    cosave.set("hero_gold", b"12345").expect("set");
    assert_eq!(
        cosave.get("hero_gold").expect("get"),
        Some(b"12345".to_vec())
    );
    assert!(cosave.delete("hero_gold").expect("delete true"));
    assert!(!cosave.delete("hero_gold").expect("delete false"));
    assert!(cosave.get("other_mod:secret").is_err());

    // Config two-call buffer sizing: Normal
    let toml_text = host.config_toml().expect("normal config_toml");
    assert!(toml_text.contains("speed = 1.25"));

    // Concurrent growth retry (GrowOnce)
    state.config_calls = 0;
    state.config_mode = ConfigBugMode::GrowOnce;
    assert_eq!(
        host.config_toml().expect("grow once retry"),
        "enabled = true\nspeed = 1.25\n"
    );

    // Empty 0-byte config
    state.config_mode = ConfigBugMode::Normal;
    state.config_toml.clear();
    assert_eq!(host.config_toml().expect("empty config"), "");

    // Oversized host request (> 16 MiB) rejected BEFORE allocating
    state.config_mode = ConfigBugMode::OversizedRequest;
    assert!(matches!(
        host.config_toml(),
        Err(SdkError::BufferSizing { .. })
    ));

    // Non-increasing required length rejected (no infinite loop)
    state.config_mode = ConfigBugMode::NonIncreasingRequiredLen;
    assert!(matches!(
        host.config_toml(),
        Err(SdkError::BufferSizing { .. })
    ));

    // out_len > buf_cap rejected safely
    state.config_mode = ConfigBugMode::OverflowWrittenLen;
    assert!(matches!(
        host.config_toml(),
        Err(SdkError::BufferSizing { .. })
    ));

    // Unbounded resize loop hits MAX_BUFFER_RESIZE_ATTEMPTS cap
    state.config_mode = ConfigBugMode::InfiniteGrowth;
    assert!(matches!(
        host.config_toml(),
        Err(SdkError::BufferSizing { .. })
    ));
}

#[test]
fn all_six_domains_happy_path_degradation_and_strict_validation() {
    let mut state = FakeHost::new_all_domains();
    let api = state.host_api();
    let host = unsafe { HostApi::from_raw_for_mod(&api, "albion_domains") }.expect("host");

    let domains = host.domains();

    // 1. Character
    let ch = domains.character().expect("character domain");
    assert_eq!(ch.version(), FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1);
    ch.set_slot_mesh_override(FablexCharacterSlot::Head, "Media/Hero/Crown.modelbin")
        .expect("slot override");
    ch.set_morph_weight(FablexEntityHandle(1), "muscular", 0.75)
        .expect("set morph");
    assert_eq!(
        ch.get_morph_weight(FablexEntityHandle(1), "muscular")
            .expect("get morph"),
        0.75
    );
    ch.register_wardrobe_item(
        "albion_domains:royal_coat",
        "Media/Coat.modelbin",
        "Media/Coat.materialbin",
    )
    .expect("wardrobe");

    // 2. UI
    let ui = domains.ui().expect("ui domain");
    assert!(ui.is_overlay_enabled());
    let draw_hits = Arc::new(AtomicUsize::new(0));
    let draw_hits_c = Arc::clone(&draw_hits);
    let panel = ui
        .register_panel(
            "albion_domains",
            "Debug Panel",
            Box::new(move |ctx| {
                assert_eq!(ctx.viewport_width, 1920);
                draw_hits_c.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .expect("register_panel");
    ui.set_input_capture(true, true, false).expect("capture");
    let menu_hits = Arc::new(AtomicUsize::new(0));
    let menu_hits_c = Arc::clone(&menu_hits);
    let _menu_h = ui
        .subscribe_menu_event(Box::new(move |ev| {
            assert_eq!(ev.kind, FablexMenuEventKind::Opened);
            menu_hits_c.fetch_add(1, Ordering::SeqCst);
        }))
        .expect("subscribe_menu_event");
    let (ui_cb, ui_ud) = state.ui_draw_cb.expect("ui draw cb");
    let draw_ctx = FablexUiDrawContext {
        panel,
        viewport_width: 1920,
        viewport_height: 1080,
        dt_seconds: 0.016,
        is_hdr: true,
    };
    unsafe { ui_cb.expect("cb")(ui_ud as *mut c_void, &draw_ctx) };
    assert_eq!(draw_hits.load(Ordering::SeqCst), 1);

    let (m_cb, m_ud) = state.menu_cb.expect("menu cb");
    let menu_ev = FablexMenuEvent {
        kind: FablexMenuEventKind::Opened,
        menu_id: FablexStr::from_str("inventory"),
    };
    unsafe { m_cb.expect("cb")(m_ud as *mut c_void, &menu_ev) };
    assert_eq!(menu_hits.load(Ordering::SeqCst), 1);
    ui.unregister_panel(panel).expect("unregister_panel");

    // 3. Economy
    let econ = domains.economy().expect("economy domain");
    econ.register_shop_populate_hook(0, Box::new(|_ev: &mut FablexShopPopulateEvent| {}))
        .expect("shop");
    econ.register_price_calc_hook(
        10,
        Box::new(|ev: &mut FablexPriceCalcEvent| {
            ev.final_price = ev.base_price * 2;
        }),
    )
    .expect("price");
    econ.register_property_rent_hook(0, Box::new(|_ev: &mut FablexPropertyRentEvent| {}))
        .expect("rent");
    econ.register_job_reward_hook(0, Box::new(|_ev: &mut FablexJobRewardEvent| {}))
        .expect("job");
    let (p_cb, p_ud) = state.price_cb.expect("price cb");
    let mut price_ev = FablexPriceCalcEvent {
        shop_id: FablexStr::from_str("bowerstone"),
        item_id: FablexStr::from_str("potion"),
        base_price: 50,
        final_price: 50,
        reputation_factor: 1.0,
    };
    unsafe { p_cb.expect("cb")(p_ud as *mut c_void, &mut price_ev) };
    assert_eq!(price_ev.final_price, 100);

    // 4. NPC Social
    let npc = domains.npc_social().expect("npc_social domain");
    npc.set_memory_flag("villager_01", "met_hero", 42)
        .expect("set flag");
    assert_eq!(
        npc.get_memory_flag("villager_01", "met_hero").expect("get"),
        42
    );
    npc.set_settlement_reputation("bowerstone", 0.9)
        .expect("set rep");
    assert_eq!(
        npc.get_settlement_reputation("bowerstone").expect("get"),
        0.9
    );
    npc.register_routine_hook(
        0,
        Box::new(|ev: &mut FablexNpcRoutineEvent| {
            ev.override_blocked = true;
        }),
    )
    .expect("routine");
    npc.register_relationship_hook(0, Box::new(|_ev: &mut FablexNpcRelationshipEvent| {}))
        .expect("rel");
    let (r_cb, r_ud) = state.routine_cb.expect("routine cb");
    let mut routine_ev = FablexNpcRoutineEvent {
        npc_id: FablexStr::from_str("villager_01"),
        routine_id: FablexStr::from_str("sleep"),
        hour_of_day: 22.0,
        override_blocked: false,
    };
    unsafe { r_cb.expect("cb")(r_ud as *mut c_void, &mut routine_ev) };
    assert!(routine_ev.override_blocked);

    // 5. Combat
    let combat = domains.combat().expect("combat domain");
    combat
        .register_damage_hook(
            0,
            Box::new(|ev: &mut FablexDamageEvent| {
                ev.final_damage *= 1.5;
            }),
        )
        .expect("dmg");
    combat
        .register_spell_upgrade_hook(0, Box::new(|_ev: &mut FablexSpellUpgradeEvent| {}))
        .expect("spell");
    combat
        .register_finisher_hook(0, Box::new(|_ev: &mut FablexFinisherEvent| {}))
        .expect("finisher");
    combat
        .override_weapon_stat("iron_sword", "damage", 95.0)
        .expect("weapon stat");
    combat
        .register_encounter_spawn_hook(0, Box::new(|_ev: &mut FablexEncounterSpawnEvent| {}))
        .expect("encounter");
    let (d_cb, d_ud) = state.damage_cb.expect("damage cb");
    let mut dmg_ev = FablexDamageEvent {
        attacker: FablexEntityHandle(1),
        target: FablexEntityHandle(2),
        kind: FablexDamageKind::Melee,
        base_damage: 20.0,
        final_damage: 20.0,
        cancelled: false,
    };
    unsafe { d_cb.expect("cb")(d_ud as *mut c_void, &mut dmg_ev) };
    assert_eq!(dmg_ev.final_damage, 30.0);

    // 6. World
    let world = domains.world().expect("world domain");
    world.set_quest_stage("main_01", 5).expect("set quest");
    assert_eq!(world.get_quest_stage("main_01").expect("get quest"), 5);
    let quest_seen = Arc::new(AtomicUsize::new(0));
    let quest_seen_c = Arc::clone(&quest_seen);
    world
        .register_quest_stage_hook(
            0,
            Box::new(move |ev: &FablexQuestStageEvent| {
                assert_eq!(ev.new_stage, 6);
                quest_seen_c.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .expect("quest hook");
    world
        .register_demon_door_hook(
            0,
            Box::new(|ev: &mut FablexDemonDoorEvent| {
                ev.allow_unlock = false;
            }),
        )
        .expect("door hook");
    world.set_time_of_day(14.5).expect("time");
    assert!(world.set_time_of_day(25.0).is_err());
    assert!(world.set_time_of_day(f32::NAN).is_err());
    world.set_weather_override("stormy").expect("weather");
    world
        .register_region_stream_hook(0, Box::new(|_ev: &FablexRegionStreamEvent| {}))
        .expect("region hook");
    world
        .mount_audio_override("Audio/Bowerstone.bnk", "Audio/Custom.bnk")
        .expect("audio");
    let (q_cb, q_ud) = state.quest_cb.expect("quest cb");
    let q_ev = FablexQuestStageEvent {
        quest_id: FablexStr::from_str("main_01"),
        previous_stage: 5,
        new_stage: 6,
    };
    unsafe { q_cb.expect("cb")(q_ud as *mut c_void, &q_ev) };
    assert_eq!(quest_seen.load(Ordering::SeqCst), 1);

    let (dd_cb, dd_ud) = state.demon_door_cb.expect("dd cb");
    let mut dd_ev = FablexDemonDoorEvent {
        door_id: FablexStr::from_str("oakvale_door"),
        unlocked: false,
        allow_unlock: true,
    };
    unsafe { dd_cb.expect("cb")(dd_ud as *mut c_void, &mut dd_ev) };
    assert!(!dd_ev.allow_unlock);

    // Verify Vec3 import used cleanly
    let _pos = FablexVec3::new(1.0, 2.0, 3.0);

    // Degradation: disable Economy and World -> None
    state.domains_enabled[2] = false;
    state.domains_enabled[5] = false;
    let host2 = unsafe { HostApi::from_raw_for_mod(&api, "albion_domains") }.expect("host2");
    let degraded = host2.domains();
    assert!(degraded.character().is_some());
    assert!(degraded.ui().is_some());
    assert!(degraded.economy().is_none());
    assert!(degraded.npc_social().is_some());
    assert!(degraded.combat().is_some());
    assert!(degraded.world().is_none());

    // Strict try_query_* validation checks:
    // (a) undersized struct_size
    state.char_vtable.struct_size = 8;
    assert!(matches!(
        host2.try_query_character(FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1),
        Err(SdkError::InvalidStructSize { .. })
    ));
    state.char_vtable.struct_size = size_of::<FablexCharacterV0>() as u32;

    // (b) version < min_version
    assert!(matches!(
        host2.try_query_character(pack_domain_version(0, 2)),
        Err(SdkError::DomainVersionMismatch { .. })
    ));

    // (c) breaking major version bump (1.0) rejected for V0 consumer requesting 0.1!
    state.char_vtable.version = pack_domain_version(1, 0);
    assert!(matches!(
        host2.try_query_character(FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1),
        Err(SdkError::DomainVersionMismatch { .. })
    ));
    state.char_vtable.version = FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1;

    // (d) missing required domain fn pointer
    state.char_vtable.get_morph_weight = None;
    assert!(matches!(
        host2.try_query_character(FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1),
        Err(SdkError::MissingFunctionPointer {
            field: "get_morph_weight",
            ..
        })
    ));
    state.char_vtable.get_morph_weight = Some(fake_get_morph_weight);

    // (e) misaligned domain vtable pointer returned by host
    unsafe extern "C" fn misaligned_query_domain(
        _ctx: *mut c_void,
        _domain_id: u32,
        _min_version: u32,
    ) -> *const c_void {
        core::ptr::without_provenance::<c_void>(1)
    }
    let mut bad_dom_api = api;
    bad_dom_api.query_domain = Some(misaligned_query_domain);
    let bad_dom_host =
        unsafe { HostApi::from_raw_for_mod(&bad_dom_api, "albion_domains") }.expect("host");
    assert!(matches!(
        bad_dom_host.try_query_character(FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1),
        Err(SdkError::MisalignedPointer { .. })
    ));
}

#[derive(Debug)]
struct CustomCtorPlugin {
    tag: &'static str,
}

impl CustomCtorPlugin {
    fn create() -> Self {
        Self { tag: "custom_mod" }
    }
}

impl FablexPlugin for CustomCtorPlugin {
    fn mod_id(&self) -> &str {
        self.tag
    }
}

mod custom_ctor_export {
    use super::CustomCtorPlugin;
    fablex_sdk::export_fablex_plugin!(CustomCtorPlugin, CustomCtorPlugin::create,);
}

#[test]
fn export_fablex_plugin_two_arg_custom_constructor_works() {
    let state = FakeHost::new_all_domains();
    let api = state.host_api();
    let mut vtable = FablexPluginVTable::empty();
    let status = unsafe { custom_ctor_export::fablex_plugin_entry(&api, &mut vtable) };
    assert_eq!(status, FablexStatus::Ok);
    assert_eq!(unsafe { vtable.mod_id.as_str() }, Ok("custom_mod"));
    assert_eq!(
        unsafe { vtable.on_unload.expect("unload")(vtable.plugin_ctx) },
        FablexStatus::Ok
    );
}

// ============================================================================
// Tests: FablexPlugin Lifecycle, Double-Unload Immunity, and Panic Barriers
// ============================================================================

struct LifecyclePlugin {
    events: Arc<Mutex<Vec<&'static str>>>,
    drops: Arc<AtomicUsize>,
    panic_on: Option<&'static str>,
}

impl Drop for LifecyclePlugin {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
        if self.panic_on == Some("drop") {
            panic!("simulated panic in Drop");
        }
    }
}

impl FablexPlugin for LifecyclePlugin {
    fn mod_id(&self) -> &str {
        "lifecycle_test"
    }

    fn on_register(&mut self, host: &HostApi<'_>) -> Result<(), SdkError> {
        if self.panic_on == Some("on_register") {
            panic!("simulated panic in on_register");
        }
        self.events.lock().expect("lock").push("on_register");
        host.log(FablexLogLevel::Info, "registered")?;
        host.subscribe_event("world:ping", |_t, _p| {})?;
        Ok(())
    }

    fn on_world_pre_init(&mut self) -> Result<(), SdkError> {
        self.events.lock().expect("lock").push("on_world_pre_init");
        Ok(())
    }

    fn on_world_ready(&mut self) -> Result<(), SdkError> {
        self.events.lock().expect("lock").push("on_world_ready");
        Ok(())
    }

    fn on_tick(&mut self, _dt_seconds: f32) -> Result<(), SdkError> {
        if self.panic_on == Some("on_tick") {
            panic!("simulated panic in on_tick");
        }
        self.events.lock().expect("lock").push("on_tick");
        Ok(())
    }

    fn on_unload(&mut self) -> Result<(), SdkError> {
        if self.panic_on == Some("on_unload") {
            panic!("simulated panic in on_unload");
        }
        self.events.lock().expect("lock").push("on_unload");
        Ok(())
    }
}

#[test]
fn plugin_full_lifecycle_double_unload_and_post_unload_safety() {
    let state = FakeHost::new_all_domains();
    let api = state.host_api();

    let events = Arc::new(Mutex::new(Vec::new()));
    let drops = Arc::new(AtomicUsize::new(0));
    let events_c = Arc::clone(&events);
    let drops_c = Arc::clone(&drops);

    let mut vtable_uninit = MaybeUninit::<FablexPluginVTable>::uninit();
    let status = unsafe {
        fablex_sdk::__private::plugin_entry_impl(&api, vtable_uninit.as_mut_ptr(), move || {
            LifecyclePlugin {
                events: events_c,
                drops: drops_c,
                panic_on: None,
            }
        })
    };
    assert_eq!(status, FablexStatus::Ok);
    let vtable = unsafe { vtable_uninit.assume_init() };
    assert_eq!(vtable.struct_size, size_of::<FablexPluginVTable>() as u32);
    assert_eq!(unsafe { vtable.mod_id.as_str() }, Ok("lifecycle_test"));

    let ctx = vtable.plugin_ctx;
    assert_eq!(
        unsafe { vtable.on_register.expect("on_register")(ctx, &api) },
        FablexStatus::Ok
    );
    assert_eq!(
        unsafe { vtable.on_world_pre_init.expect("pre")(ctx) },
        FablexStatus::Ok
    );
    assert_eq!(
        unsafe { vtable.on_world_ready.expect("ready")(ctx) },
        FablexStatus::Ok
    );
    assert_eq!(
        unsafe { vtable.on_tick.expect("tick")(ctx, 0.016) },
        FablexStatus::Ok
    );
    assert_eq!(drops.load(Ordering::SeqCst), 0);

    // First unload drops plugin exactly once
    assert_eq!(
        unsafe { vtable.on_unload.expect("unload")(ctx) },
        FablexStatus::Ok
    );
    assert_eq!(drops.load(Ordering::SeqCst), 1);
    assert_eq!(
        *events.lock().expect("lock"),
        vec![
            "on_register",
            "on_world_pre_init",
            "on_world_ready",
            "on_tick",
            "on_unload"
        ]
    );

    // Second unload returns ErrNotFound (ZERO double-free!)
    assert_eq!(
        unsafe { vtable.on_unload.expect("unload")(ctx) },
        FablexStatus::ErrNotFound
    );
    assert_eq!(drops.load(Ordering::SeqCst), 1);

    // Post-unload tick returns ErrNotFound (ZERO use-after-free!)
    assert_eq!(
        unsafe { vtable.on_tick.expect("tick")(ctx, 0.016) },
        FablexStatus::ErrNotFound
    );
}

#[test]
fn plugin_panic_barriers_across_every_boundary() {
    let state = FakeHost::new_all_domains();
    let api = state.host_api();

    // 1. Panic in constructor
    let mut vt = FablexPluginVTable::empty();
    let ctor_status = unsafe {
        fablex_sdk::__private::plugin_entry_impl::<LifecyclePlugin, _>(&api, &mut vt, || {
            panic!("ctor exploded");
        })
    };
    assert_eq!(ctor_status, FablexStatus::ErrInternal);

    // 2. Panic in on_register, on_tick, on_unload, and Drop
    for phase in ["on_register", "on_tick", "on_unload", "drop"] {
        let drops = Arc::new(AtomicUsize::new(0));
        let drops_c = Arc::clone(&drops);
        let mut vtable = FablexPluginVTable::empty();
        let st = unsafe {
            fablex_sdk::__private::plugin_entry_impl(&api, &mut vtable, move || LifecyclePlugin {
                events: Arc::new(Mutex::new(Vec::new())),
                drops: drops_c,
                panic_on: Some(phase),
            })
        };
        assert_eq!(st, FablexStatus::Ok);
        let ctx = vtable.plugin_ctx;

        match phase {
            "on_register" => {
                assert_eq!(
                    unsafe { vtable.on_register.expect("reg")(ctx, &api) },
                    FablexStatus::ErrInternal
                );
                // Even after poisoned mutex from panic, on_unload cleans up and drops once!
                assert_eq!(
                    unsafe { vtable.on_unload.expect("unload")(ctx) },
                    FablexStatus::Ok
                );
                assert_eq!(drops.load(Ordering::SeqCst), 1);
            }
            "on_tick" => {
                assert_eq!(
                    unsafe { vtable.on_tick.expect("tick")(ctx, 0.016) },
                    FablexStatus::ErrInternal
                );
                assert_eq!(
                    unsafe { vtable.on_unload.expect("unload")(ctx) },
                    FablexStatus::Ok
                );
                assert_eq!(drops.load(Ordering::SeqCst), 1);
            }
            "on_unload" => {
                assert_eq!(
                    unsafe { vtable.on_unload.expect("unload")(ctx) },
                    FablexStatus::ErrInternal
                );
                assert_eq!(drops.load(Ordering::SeqCst), 1);
            }
            "drop" => {
                assert_eq!(
                    unsafe { vtable.on_unload.expect("unload")(ctx) },
                    FablexStatus::ErrInternal
                );
                assert_eq!(drops.load(Ordering::SeqCst), 1);
            }
            _ => unreachable!(),
        }
    }
}

#[test]
fn all_six_try_query_domains_reject_v1_and_v0_0_vtables() {
    let mut state = FakeHost::new_all_domains();
    // Simulate a future host serving V1.1 vtables for all 6 domains.
    let v1_1 = pack_domain_version(1, 1);
    let v1_0 = pack_domain_version(1, 0);
    state.char_vtable.version = v1_1;
    state.ui_vtable.version = v1_1;
    state.econ_vtable.version = v1_1;
    state.npc_vtable.version = v1_1;
    state.combat_vtable.version = v1_1;
    state.world_vtable.version = v1_1;

    let api = state.host_api();
    let host = unsafe { HostApi::from_raw_for_mod(&api, "v0_safety") }.expect("host");

    // 1. Safe caller passing major >= 1 (1.0 or 1.1) MUST fail closed BEFORE calling query_domain!
    for bad_min in [v1_0, v1_1] {
        state.query_domain_calls = 0;
        assert!(matches!(
            host.try_query_character(bad_min),
            Err(SdkError::DomainVersionMismatch {
                domain: "character",
                ..
            })
        ));
        assert!(matches!(
            host.try_query_ui(bad_min),
            Err(SdkError::DomainVersionMismatch { domain: "ui", .. })
        ));
        assert!(matches!(
            host.try_query_economy(bad_min),
            Err(SdkError::DomainVersionMismatch {
                domain: "economy",
                ..
            })
        ));
        assert!(matches!(
            host.try_query_npc_social(bad_min),
            Err(SdkError::DomainVersionMismatch {
                domain: "npc_social",
                ..
            })
        ));
        assert!(matches!(
            host.try_query_combat(bad_min),
            Err(SdkError::DomainVersionMismatch {
                domain: "combat",
                ..
            })
        ));
        assert!(matches!(
            host.try_query_world(bad_min),
            Err(SdkError::DomainVersionMismatch {
                domain: "world",
                ..
            })
        ));
        assert_eq!(
            state.query_domain_calls, 0,
            "try_query_* must reject major != 0 before calling raw query_domain"
        );
    }

    // 2. Even when requesting 0.1, a host returning a 1.1 vtable MUST be rejected for all 6 domains.
    assert!(matches!(
        host.try_query_character(FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1),
        Err(SdkError::DomainVersionMismatch { .. })
    ));
    assert!(matches!(
        host.try_query_ui(FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1),
        Err(SdkError::DomainVersionMismatch { .. })
    ));
    assert!(matches!(
        host.try_query_economy(FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1),
        Err(SdkError::DomainVersionMismatch { .. })
    ));
    assert!(matches!(
        host.try_query_npc_social(FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1),
        Err(SdkError::DomainVersionMismatch { .. })
    ));
    assert!(matches!(
        host.try_query_combat(FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1),
        Err(SdkError::DomainVersionMismatch { .. })
    ));
    assert!(matches!(
        host.try_query_world(FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1),
        Err(SdkError::DomainVersionMismatch { .. })
    ));

    // 3. Passing min_version = 0 against a 0.0 vtable MUST be rejected for all 6 domains
    //    because 0 is clamped up to 0.1 (FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1).
    state.char_vtable.version = 0;
    state.ui_vtable.version = 0;
    state.econ_vtable.version = 0;
    state.npc_vtable.version = 0;
    state.combat_vtable.version = 0;
    state.world_vtable.version = 0;
    assert!(matches!(
        host.try_query_character(0),
        Err(SdkError::DomainVersionMismatch { .. })
    ));
    assert!(matches!(
        host.try_query_ui(0),
        Err(SdkError::DomainVersionMismatch { .. })
    ));
    assert!(matches!(
        host.try_query_economy(0),
        Err(SdkError::DomainVersionMismatch { .. })
    ));
    assert!(matches!(
        host.try_query_npc_social(0),
        Err(SdkError::DomainVersionMismatch { .. })
    ));
    assert!(matches!(
        host.try_query_combat(0),
        Err(SdkError::DomainVersionMismatch { .. })
    ));
    assert!(matches!(
        host.try_query_world(0),
        Err(SdkError::DomainVersionMismatch { .. })
    ));

    // 4. Restoring 0.1 vtables succeeds cleanly (both with explicit 0.1 and clamped 0).
    let v0_1 = FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1;
    state.char_vtable.version = v0_1;
    state.ui_vtable.version = v0_1;
    state.econ_vtable.version = v0_1;
    state.npc_vtable.version = v0_1;
    state.combat_vtable.version = v0_1;
    state.world_vtable.version = v0_1;
    assert!(host.try_query_character(0).expect("char 0->0.1").is_some());
    assert!(host.try_query_ui(0).expect("ui 0->0.1").is_some());
    assert!(host.try_query_economy(0).expect("econ 0->0.1").is_some());
    assert!(host.try_query_npc_social(0).expect("npc 0->0.1").is_some());
    assert!(host.try_query_combat(0).expect("combat 0->0.1").is_some());
    assert!(host.try_query_world(0).expect("world 0->0.1").is_some());
}

#[test]
fn reentrant_on_unload_returns_err_conflict_without_deadlock() {
    #[derive(Clone, Copy)]
    struct RawUnloadTarget {
        ctx: usize,
        on_unload: unsafe extern "C" fn(*mut c_void) -> FablexStatus,
    }

    struct ReentrantPlugin {
        trigger_phase: &'static str,
        target: Arc<Mutex<Option<RawUnloadTarget>>>,
        observed_status: Arc<Mutex<Option<FablexStatus>>>,
        drops: Arc<AtomicUsize>,
    }

    impl ReentrantPlugin {
        fn try_reentrant_unload(&self, phase: &'static str) {
            if self.trigger_phase == phase {
                let target = self
                    .target
                    .lock()
                    .expect("lock")
                    .expect("target initialized");
                let status = unsafe { (target.on_unload)(target.ctx as *mut c_void) };
                *self.observed_status.lock().expect("lock") = Some(status);
            }
        }
    }

    impl Drop for ReentrantPlugin {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl FablexPlugin for ReentrantPlugin {
        fn mod_id(&self) -> &str {
            "reentrant_mod"
        }

        fn on_register(&mut self, _host: &HostApi<'_>) -> Result<(), SdkError> {
            self.try_reentrant_unload("on_register");
            Ok(())
        }

        fn on_world_pre_init(&mut self) -> Result<(), SdkError> {
            self.try_reentrant_unload("on_world_pre_init");
            Ok(())
        }

        fn on_world_ready(&mut self) -> Result<(), SdkError> {
            self.try_reentrant_unload("on_world_ready");
            Ok(())
        }

        fn on_tick(&mut self, _dt_seconds: f32) -> Result<(), SdkError> {
            self.try_reentrant_unload("on_tick");
            Ok(())
        }

        fn on_unload(&mut self) -> Result<(), SdkError> {
            self.try_reentrant_unload("on_unload");
            Ok(())
        }
    }

    for phase in [
        "on_register",
        "on_world_pre_init",
        "on_world_ready",
        "on_tick",
        "on_unload",
    ] {
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let worker = thread::spawn(move || {
            let state = FakeHost::new_all_domains();
            let api = state.host_api();
            let target = Arc::new(Mutex::new(None));
            let observed_status = Arc::new(Mutex::new(None));
            let drops = Arc::new(AtomicUsize::new(0));

            let target_c = Arc::clone(&target);
            let observed_c = Arc::clone(&observed_status);
            let drops_c = Arc::clone(&drops);
            let mut vtable = FablexPluginVTable::empty();
            let st = unsafe {
                fablex_sdk::__private::plugin_entry_impl(&api, &mut vtable, move || {
                    ReentrantPlugin {
                        trigger_phase: phase,
                        target: target_c,
                        observed_status: observed_c,
                        drops: drops_c,
                    }
                })
            };
            assert_eq!(st, FablexStatus::Ok);
            *target.lock().expect("lock") = Some(RawUnloadTarget {
                ctx: vtable.plugin_ctx as usize,
                on_unload: vtable.on_unload.expect("on_unload"),
            });

            let ctx = vtable.plugin_ctx;
            match phase {
                "on_register" => {
                    assert_eq!(
                        unsafe { vtable.on_register.expect("on_register")(ctx, &api) },
                        FablexStatus::Ok
                    );
                }
                "on_world_pre_init" => {
                    assert_eq!(
                        unsafe { vtable.on_world_pre_init.expect("pre")(ctx) },
                        FablexStatus::Ok
                    );
                }
                "on_world_ready" => {
                    assert_eq!(
                        unsafe { vtable.on_world_ready.expect("ready")(ctx) },
                        FablexStatus::Ok
                    );
                }
                "on_tick" => {
                    assert_eq!(
                        unsafe { vtable.on_tick.expect("tick")(ctx, 0.016) },
                        FablexStatus::Ok
                    );
                }
                "on_unload" => {}
                _ => unreachable!(),
            }

            if phase != "on_unload" {
                assert_eq!(
                    *observed_status.lock().expect("lock"),
                    Some(FablexStatus::ErrConflict),
                    "re-entrant on_unload inside {phase} must immediately return ErrConflict"
                );
                assert_eq!(
                    drops.load(Ordering::SeqCst),
                    0,
                    "re-entrant ErrConflict must not drop or evict the plugin"
                );
            }

            // Outer unload MUST succeed cleanly and drop the plugin exactly once!
            assert_eq!(
                unsafe { vtable.on_unload.expect("unload")(ctx) },
                FablexStatus::Ok
            );
            assert_eq!(
                *observed_status.lock().expect("lock"),
                Some(FablexStatus::ErrConflict),
                "re-entrant on_unload inside {phase} must return ErrConflict"
            );
            assert_eq!(drops.load(Ordering::SeqCst), 1);

            // Second outer unload returns ErrNotFound (zero double-free)
            assert_eq!(
                unsafe { vtable.on_unload.expect("unload")(ctx) },
                FablexStatus::ErrNotFound
            );
            assert_eq!(drops.load(Ordering::SeqCst), 1);

            let _ = done_tx.send(());
        });

        assert!(
            done_rx.recv_timeout(Duration::from_secs(2)).is_ok(),
            "DEADLOCK DETECTED during re-entrant on_unload from inside {phase}"
        );
        worker.join().expect("worker panicked");
    }

    // Cross-thread on_unload while on_tick is running on another thread MUST wait cleanly
    // for on_tick to finish and drop the plugin exactly once.
    struct BlockingTickPlugin {
        entered: Arc<Barrier>,
        release: Arc<Mutex<Option<mpsc::Receiver<()>>>>,
        drops: Arc<AtomicUsize>,
    }
    impl Drop for BlockingTickPlugin {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::SeqCst);
        }
    }
    impl FablexPlugin for BlockingTickPlugin {
        fn mod_id(&self) -> &str {
            "cross_thread_mod"
        }
        fn on_tick(&mut self, _dt_seconds: f32) -> Result<(), SdkError> {
            self.entered.wait();
            if let Some(rx) = self.release.lock().expect("lock").take() {
                let _ = rx.recv_timeout(Duration::from_secs(2));
            }
            Ok(())
        }
    }

    let state = FakeHost::new_all_domains();
    let api = state.host_api();
    let entered = Arc::new(Barrier::new(2));
    let (rel_tx, rel_rx) = mpsc::channel::<()>();
    let drops = Arc::new(AtomicUsize::new(0));
    let mut vtable = FablexPluginVTable::empty();
    let st = unsafe {
        fablex_sdk::__private::plugin_entry_impl(&api, &mut vtable, {
            let entered = Arc::clone(&entered);
            let drops = Arc::clone(&drops);
            move || BlockingTickPlugin {
                entered,
                release: Arc::new(Mutex::new(Some(rel_rx))),
                drops,
            }
        })
    };
    assert_eq!(st, FablexStatus::Ok);
    let ctx_addr = vtable.plugin_ctx as usize;
    let on_tick = vtable.on_tick.expect("on_tick");
    let on_unload = vtable.on_unload.expect("on_unload");

    let tick_thread = thread::spawn(move || unsafe { on_tick(ctx_addr as *mut c_void, 0.016) });
    entered.wait();

    let (unload_tx, unload_rx) = mpsc::channel();
    let unload_thread = thread::spawn(move || {
        let res = unsafe { on_unload(ctx_addr as *mut c_void) };
        let _ = unload_tx.send(res);
    });
    // Give unload_thread a brief moment to remove from registry and wait on slot.plugin.lock()
    thread::sleep(Duration::from_millis(20));
    assert_eq!(drops.load(Ordering::SeqCst), 0);
    let _ = rel_tx.send(());

    assert_eq!(tick_thread.join().expect("tick join"), FablexStatus::Ok);
    assert_eq!(
        unload_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("unload completed"),
        FablexStatus::Ok
    );
    unload_thread.join().expect("unload join");
    assert_eq!(drops.load(Ordering::SeqCst), 1);
}

#[test]
fn domain_callback_trampolines_trap_panics_and_config_file_too_large_status() {
    let state = FakeHost::new_all_domains();
    let api = state.host_api();
    let host = unsafe { HostApi::from_raw_for_mod(&api, "panic_domain") }.expect("host");
    let domains = host.domains();

    // 1. const_event_trampoline panic traps (UI draw, UI menu, World quest stage)
    let ui = domains.ui().expect("ui");
    let panel = ui
        .register_panel(
            "panic_domain",
            "Boom Panel",
            Box::new(|_ctx| panic!("simulated panic in const_event_trampoline (ui draw)")),
        )
        .expect("register_panel");
    ui.subscribe_menu_event(Box::new(|_ev| {
        panic!("simulated panic in const_event_trampoline (menu)")
    }))
    .expect("subscribe_menu_event");

    let (ui_cb, ui_ud) = state.ui_draw_cb.expect("ui draw cb");
    let draw_ctx = FablexUiDrawContext {
        panel,
        viewport_width: 1280,
        viewport_height: 720,
        dt_seconds: 0.016,
        is_hdr: false,
    };
    unsafe { ui_cb.expect("cb")(ui_ud as *mut c_void, &draw_ctx) };

    let (menu_cb, menu_ud) = state.menu_cb.expect("menu cb");
    let menu_ev = FablexMenuEvent {
        kind: FablexMenuEventKind::Opened,
        menu_id: FablexStr::from_str("pause"),
    };
    unsafe { menu_cb.expect("cb")(menu_ud as *mut c_void, &menu_ev) };

    let world = domains.world().expect("world");
    world
        .register_quest_stage_hook(
            0,
            Box::new(|_ev| panic!("simulated panic in const_event_trampoline (quest)")),
        )
        .expect("quest hook");
    let (q_cb, q_ud) = state.quest_cb.expect("quest cb");
    let q_ev = FablexQuestStageEvent {
        quest_id: FablexStr::from_str("q_boom"),
        previous_stage: 0,
        new_stage: 1,
    };
    unsafe { q_cb.expect("cb")(q_ud as *mut c_void, &q_ev) };

    // 2. mut_event_trampoline panic traps (Economy price, Combat damage, World demon door)
    let econ = domains.economy().expect("economy");
    econ.register_price_calc_hook(
        0,
        Box::new(|_ev| panic!("simulated panic in mut_event_trampoline (price)")),
    )
    .expect("price hook");
    let (p_cb, p_ud) = state.price_cb.expect("price cb");
    let mut price_ev = FablexPriceCalcEvent {
        shop_id: FablexStr::from_str("shop"),
        item_id: FablexStr::from_str("item"),
        base_price: 10,
        final_price: 10,
        reputation_factor: 1.0,
    };
    unsafe { p_cb.expect("cb")(p_ud as *mut c_void, &mut price_ev) };

    let combat = domains.combat().expect("combat");
    combat
        .register_damage_hook(
            0,
            Box::new(|_ev| panic!("simulated panic in mut_event_trampoline (damage)")),
        )
        .expect("damage hook");
    let (d_cb, d_ud) = state.damage_cb.expect("damage cb");
    let mut dmg_ev = FablexDamageEvent {
        attacker: FablexEntityHandle(1),
        target: FablexEntityHandle(2),
        kind: FablexDamageKind::Melee,
        base_damage: 10.0,
        final_damage: 10.0,
        cancelled: false,
    };
    unsafe { d_cb.expect("cb")(d_ud as *mut c_void, &mut dmg_ev) };

    world
        .register_demon_door_hook(
            0,
            Box::new(|_ev| panic!("simulated panic in mut_event_trampoline (demon_door)")),
        )
        .expect("demon door hook");
    let (dd_cb, dd_ud) = state.demon_door_cb.expect("dd cb");
    let mut dd_ev = FablexDemonDoorEvent {
        door_id: FablexStr::from_str("door"),
        unlocked: false,
        allow_unlock: true,
    };
    unsafe { dd_cb.expect("cb")(dd_ud as *mut c_void, &mut dd_ev) };

    // 3. ConfigError::FileTooLarge maps to FablexStatus::ErrQuotaExceeded
    let cfg_err = SdkError::from(ConfigError::FileTooLarge {
        path: PathBuf::from("oversized.toml"),
        actual: 5_000_000,
        max: 4_194_304,
    });
    assert_eq!(cfg_err.to_status(), FablexStatus::ErrQuotaExceeded);
}

#[test]
fn host_api_resolve_id_and_missing_optional_pointers() {
    let state = FakeHost::new(FakeHostState::default());
    let raw = state.host_api();
    // SAFETY: `raw` is a fully populated host table that outlives `api`.
    let api = unsafe { HostApi::from_raw_for_mod(&raw, "addr_test") }.expect("host api");
    assert_eq!(
        api.resolve_id("player.apply_damage").unwrap(),
        0x1_4000_1234
    );
    assert!(api.resolve_id("nope.missing").is_err());
    let health = api.resolve_field("character.health").unwrap();
    assert_eq!(health.offset, 0x130);
    assert_eq!(health.value_type, fablex_abi::FABLEX_VALUE_F32);
    assert!(api.resolve_field("player.apply_damage").is_err());
    assert!(matches!(
        api.build_info_json(),
        Err(fablex_sdk::SdkError::MissingFunctionPointer {
            field: "get_build_info",
            ..
        })
    ));
    assert!(api.hook_remove(1).is_err());
}

#[test]
fn interop_provide_call_and_actor_cosave_through_the_sdk() {
    let state = FakeHost::new_all_domains();
    let api = state.host_api();
    let host = unsafe { HostApi::from_raw_for_mod(&api, "native_fw") }.expect("host");

    let runs = Arc::new(AtomicUsize::new(0));
    let runs_in = Arc::clone(&runs);
    host.provide_interface("math", "1.0.0", move |method, args| {
        runs_in.fetch_add(1, Ordering::SeqCst);
        match method {
            "double" => Ok(serde_json::json!(args.as_i64().unwrap_or(0) * 2)),
            "big" => Ok(serde_json::json!("x".repeat(5000))),
            "boom" => panic!("handler panic"),
            _ => Err(FablexStatus::ErrNotFound),
        }
    })
    .expect("provide");
    assert!(matches!(
        host.provide_interface("math", "1.0.0", |_, _| Ok(serde_json::Value::Null)),
        Err(SdkError::HostStatus {
            status: FablexStatus::ErrConflict,
            ..
        })
    ));

    // The SDK's two-call reader first passes no buffer; the provider must still run once.
    let out = host
        .call_interface("native_fw/math", "", "double", &serde_json::json!(21))
        .expect("call");
    assert_eq!(out, serde_json::json!(42));
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    assert_eq!(state.invoke_calls, 2);
    let big = host
        .call_interface("native_fw/math", "", "big", &serde_json::Value::Null)
        .expect("big");
    assert_eq!(big.as_str().map(str::len), Some(5000));
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    assert!(matches!(
        host.call_interface("native_fw/math", "", "nope", &serde_json::Value::Null),
        Err(SdkError::HostStatus {
            status: FablexStatus::ErrNotFound,
            ..
        })
    ));
    // A panic in the handler is caught at the trampoline.
    assert!(matches!(
        host.call_interface("native_fw/math", "", "boom", &serde_json::Value::Null),
        Err(SdkError::HostStatus {
            status: FablexStatus::ErrInternal,
            ..
        })
    ));
    assert!(host
        .query_interface("native_fw/math", "")
        .expect("query")
        .is_null());
    assert!(host.has_capability("core.interop"));
    assert!(!host.has_capability("bodies.assign"));

    let cosave = host.cosave().expect("cosave");
    assert!(cosave.actor(0).is_err());
    let actor = cosave.actor(77).expect("actor");
    actor.set("body", b"athletic").expect("set");
    assert_eq!(actor.get("body").expect("get"), Some(b"athletic".to_vec()));
    assert_eq!(actor.get("none").expect("get"), None);
    assert!(matches!(
        actor.delete("body"),
        Err(SdkError::MissingFunctionPointer {
            field: "cosave_actor_delete",
            ..
        })
    ));
}

#[test]
fn prefix_vtable_copy_zero_fills_trailing_fields_without_reading_past_prefix() {
    #[repr(C, align(8))]
    struct PrefixOnlyBuf([u8; fablex_sdk::MIN_BASE_HOST_API_SIZE]);

    let state = FakeHost::new_all_domains();
    let mut full = state.host_api();
    full.struct_size = fablex_sdk::MIN_BASE_HOST_API_SIZE as u32;

    let mut prefix = PrefixOnlyBuf([0xFFu8; fablex_sdk::MIN_BASE_HOST_API_SIZE]);
    unsafe {
        core::ptr::copy_nonoverlapping(
            (&full as *const FablexHostApi).cast::<u8>(),
            prefix.0.as_mut_ptr(),
            fablex_sdk::MIN_BASE_HOST_API_SIZE,
        );
    }
    let ptr = prefix.0.as_ptr().cast::<FablexHostApi>();
    let host = unsafe { HostApi::from_raw_with_min_size(ptr, fablex_sdk::MIN_BASE_HOST_API_SIZE) }
        .expect("prefix table validates")
        .with_mod_id("prefix_mod")
        .expect("mod_id");

    // Base fields inside prefix work normally.
    host.log(FablexLogLevel::Info, "hello from prefix")
        .expect("log");
    // Trailing fields outside the prefix were zero-filled to None instead of reading out-of-bounds.
    assert!(matches!(
        host.actuate("AdjustGold", "{}"),
        Err(SdkError::MissingFunctionPointer {
            field: "actuate",
            ..
        })
    ));
    let kept = host.keep().expect("keep");
    kept.log(FablexLogLevel::Debug, "kept prefix");
    assert_eq!(state.logs.len(), 2);
}
