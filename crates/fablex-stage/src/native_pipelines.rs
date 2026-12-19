//! Host functions for value pipelines (`pipeline_register`, `pipeline_remove`,
//! `pipeline_constant`, ABI 0.3), appended to [`FablexHostApi`](fablex_abi::FablexHostApi).
//!
//! Native plugins and Lua mods share one [`PipelineRegistry`](fablex_scene::PipelineRegistry)
//! in the host, so contributions compose under the same add-before-multiply value law.

#![allow(unsafe_code)]

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::sync::{Arc, Mutex};

use fablex_abi::{
    FablexPipelineCallbackFn, FablexPipelineOutput, FablexStatus, FablexStr,
    FABLEX_PIPELINE_CLAMP_HAS_MAX, FABLEX_PIPELINE_CLAMP_HAS_MIN, FABLEX_PIPELINE_FLAG_WEAK,
    FABLEX_PIPELINE_PHASE_ADDITIVE, FABLEX_PIPELINE_PHASE_BASE_OVERRIDE,
    FABLEX_PIPELINE_PHASE_CLAMP, FABLEX_PIPELINE_PHASE_MULTIPLICATIVE,
    FABLEX_PIPELINE_PHASE_POST_COMMIT, FABLEX_PIPELINE_PHASE_VALIDATE,
};
use fablex_bridge_api::{HookContext, Op};
use fablex_scene::{PipelineCallback, PipelineError, PipelineHandle, ValidateDecision};

use crate::native_loader::{catch_host_status, NativeHostContext};
use crate::native_runtime::{guard_and_time_native_call, sanitize_cstr, NativePerfTracker};

/// Ownership table for native pipeline handles (`handle -> mod_id`).
#[derive(Debug, Default)]
pub struct NativePipelineState {
    owners: Mutex<BTreeMap<u64, String>>,
}

impl NativePipelineState {
    fn record(&self, handle: u64, mod_id: &str) {
        self.owners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(handle, mod_id.to_owned());
    }

    fn take_if_owner(&self, handle: u64, mod_id: &str) -> Result<(), FablexStatus> {
        let mut owners = self.owners.lock().unwrap_or_else(|e| e.into_inner());
        match owners.get(&handle) {
            Some(owner) if owner == mod_id => {
                owners.remove(&handle);
                Ok(())
            }
            Some(_) => Err(FablexStatus::ErrPermissionDenied),
            None => Err(FablexStatus::ErrNotFound),
        }
    }

    fn remove_mod(&self, mod_id: &str) {
        self.owners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, owner| owner != mod_id);
    }
}

/// Detaches every native pipeline handler and constant owned by `mod_id`.
pub(crate) fn detach_mod(ctx: &NativeHostContext, mod_id: &str) {
    let _ = ctx.pipelines.detach_mod(mod_id);
    ctx.pipeline_state.remove_mod(mod_id);
}

unsafe fn ctx_ref<'a>(raw: *mut c_void) -> Option<&'a NativeHostContext> {
    if raw.is_null() {
        return None;
    }
    // SAFETY: `host_ctx` points to the boxed `NativeHostContext` owned by the plugin manager.
    Some(unsafe { &*raw.cast::<NativeHostContext>() })
}

fn status_for(err: &PipelineError) -> FablexStatus {
    match err {
        PipelineError::InvalidSeam(_) | PipelineError::RejectedOperand(_) => {
            FablexStatus::ErrInvalidArg
        }
        PipelineError::UndeclaredOverride { .. } | PipelineError::NotVetoable { .. } => {
            FablexStatus::ErrPermissionDenied
        }
    }
}

fn encode_context_json(ctx: &HookContext) -> Option<String> {
    if ctx.data.is_empty() {
        None
    } else {
        serde_json::to_string(&ctx.data).ok()
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct SanitizedPipelineOutput {
    contributed: bool,
    veto: bool,
    clamp_mask: u32,
    value: f64,
    clamp_min: f64,
    clamp_max: f64,
    veto_reason: FablexStr,
}

/// Reads a plugin-populated `FablexPipelineOutput` buffer without ever materializing a Rust
/// `bool` over raw C/C++ bytes (`2..=255` would otherwise be immediate UB).
unsafe fn read_sanitized_pipeline_output(
    ptr: *const FablexPipelineOutput,
) -> SanitizedPipelineOutput {
    let base = ptr.cast::<u8>();
    let contributed = unsafe {
        base.add(core::mem::offset_of!(FablexPipelineOutput, contributed))
            .read()
    } != 0;
    let veto = unsafe {
        base.add(core::mem::offset_of!(FablexPipelineOutput, veto))
            .read()
    } != 0;
    let clamp_mask = unsafe { core::ptr::addr_of!((*ptr).clamp_mask).read() };
    let value = unsafe { core::ptr::addr_of!((*ptr).value).read() };
    let clamp_min = unsafe { core::ptr::addr_of!((*ptr).clamp_min).read() };
    let clamp_max = unsafe { core::ptr::addr_of!((*ptr).clamp_max).read() };
    let veto_reason = unsafe { core::ptr::addr_of!((*ptr).veto_reason).read() };
    SanitizedPipelineOutput {
        contributed,
        veto,
        clamp_mask,
        value,
        clamp_min,
        clamp_max,
        veto_reason,
    }
}

#[allow(clippy::too_many_arguments)]
fn call_native(
    mod_id: &str,
    mod_c: &std::ffi::CStr,
    site: &str,
    site_c: &std::ffi::CStr,
    perf: &NativePerfTracker,
    func: unsafe extern "C" fn(
        *mut c_void,
        FablexStr,
        f64,
        f64,
        FablexStr,
        *mut FablexPipelineOutput,
    ),
    ud: usize,
    seam: &str,
    base_value: f64,
    final_value: f64,
    ctx: &HookContext,
) -> (SanitizedPipelineOutput, String) {
    let owned_json = encode_context_json(ctx);
    let json_str = owned_json.as_deref().unwrap_or("{}");
    let mut raw_out = MaybeUninit::<FablexPipelineOutput>::zeroed();
    let out_ptr = raw_out.as_mut_ptr();
    let rc =
        guard_and_time_native_call(mod_id, Some(mod_c), site, Some(site_c), Some(perf), || {
            // SAFETY: plugin registered `func`/`user_data` and stays loaded until `detach_mod` runs
            // prior to `on_unload`. `raw_out` is stack-owned, zero-initialized, and read via raw bytes.
            unsafe {
                func(
                    ud as *mut c_void,
                    FablexStr::from_str(seam),
                    base_value,
                    final_value,
                    FablexStr::from_str(json_str),
                    out_ptr,
                );
            }
            FablexStatus::Ok.as_i32()
        });
    if rc != FablexStatus::Ok.as_i32() {
        return (SanitizedPipelineOutput::default(), String::new());
    }
    let out = unsafe { read_sanitized_pipeline_output(raw_out.as_ptr()) };
    let veto_reason = if out.veto && !out.veto_reason.ptr.is_null() && out.veto_reason.len > 0 {
        // SAFETY: plugin documented `veto_reason` valid through return of callback.
        unsafe { out.veto_reason.as_str() }
            .unwrap_or("vetoed by native plugin")
            .to_owned()
    } else {
        String::new()
    };
    (out, veto_reason)
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe extern "C" fn host_pipeline_register(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    seam: FablexStr,
    phase: u32,
    priority: i32,
    flags: u32,
    cb: FablexPipelineCallbackFn,
    user_data: *mut c_void,
    out_handle: *mut u64,
) -> FablexStatus {
    catch_host_status(|| {
        let Some(ctx) = (unsafe { ctx_ref(host_ctx) }) else {
            return FablexStatus::ErrInvalidArg;
        };
        if let Err(st) = ctx.interop_state.check_frame_thread() {
            return st;
        }
        let (Ok(mod_str), Ok(seam_str)) = (unsafe { mod_id.as_str() }, unsafe { seam.as_str() })
        else {
            return FablexStatus::ErrInvalidArg;
        };
        let Some(func) = cb else {
            return FablexStatus::ErrInvalidArg;
        };
        if mod_str.is_empty() || seam_str.is_empty() || out_handle.is_null() {
            return FablexStatus::ErrInvalidArg;
        }
        if flags & !FABLEX_PIPELINE_FLAG_WEAK != 0 {
            return FablexStatus::ErrInvalidArg;
        }
        let weak = flags & FABLEX_PIPELINE_FLAG_WEAK != 0;
        let ud = user_data as usize;
        let seam_owned: Arc<str> = Arc::from(seam_str);
        let mod_owned: Arc<str> = Arc::from(mod_str);
        let mod_c = Arc::new(sanitize_cstr(mod_str));
        let site_owned: Arc<str> = Arc::from(format!("pipeline:{seam_str}"));
        let site_c = Arc::new(sanitize_cstr(&site_owned));
        let perf = Arc::clone(&ctx.runtime_state.perf);

        let callback = match phase {
            FABLEX_PIPELINE_PHASE_VALIDATE => {
                let seam_c = Arc::clone(&seam_owned);
                PipelineCallback::Validate(Arc::new(move |hook_ctx| {
                    let (out, reason) = call_native(
                        &mod_owned,
                        mod_c.as_c_str(),
                        &site_owned,
                        site_c.as_c_str(),
                        perf.as_ref(),
                        func,
                        ud,
                        &seam_c,
                        0.0,
                        0.0,
                        hook_ctx,
                    );
                    if out.veto {
                        ValidateDecision::Veto(if reason.is_empty() {
                            "vetoed by native plugin".to_owned()
                        } else {
                            reason
                        })
                    } else {
                        ValidateDecision::Allow
                    }
                }))
            }
            FABLEX_PIPELINE_PHASE_BASE_OVERRIDE => {
                let seam_c = Arc::clone(&seam_owned);
                PipelineCallback::Override {
                    priority,
                    weak,
                    cb: Arc::new(move |hook_ctx| {
                        let (out, _) = call_native(
                            &mod_owned,
                            mod_c.as_c_str(),
                            &site_owned,
                            site_c.as_c_str(),
                            perf.as_ref(),
                            func,
                            ud,
                            &seam_c,
                            0.0,
                            0.0,
                            hook_ctx,
                        );
                        out.contributed.then_some(out.value)
                    }),
                }
            }
            FABLEX_PIPELINE_PHASE_ADDITIVE => {
                let seam_c = Arc::clone(&seam_owned);
                PipelineCallback::Add(Arc::new(move |hook_ctx| {
                    let (out, _) = call_native(
                        &mod_owned,
                        mod_c.as_c_str(),
                        &site_owned,
                        site_c.as_c_str(),
                        perf.as_ref(),
                        func,
                        ud,
                        &seam_c,
                        0.0,
                        0.0,
                        hook_ctx,
                    );
                    out.contributed.then_some(out.value)
                }))
            }
            FABLEX_PIPELINE_PHASE_MULTIPLICATIVE => {
                let seam_c = Arc::clone(&seam_owned);
                PipelineCallback::Multiply(Arc::new(move |hook_ctx| {
                    let (out, _) = call_native(
                        &mod_owned,
                        mod_c.as_c_str(),
                        &site_owned,
                        site_c.as_c_str(),
                        perf.as_ref(),
                        func,
                        ud,
                        &seam_c,
                        0.0,
                        0.0,
                        hook_ctx,
                    );
                    out.contributed.then_some(out.value)
                }))
            }
            FABLEX_PIPELINE_PHASE_CLAMP => {
                let seam_c = Arc::clone(&seam_owned);
                PipelineCallback::Clamp(Arc::new(move |hook_ctx| {
                    let (out, _) = call_native(
                        &mod_owned,
                        mod_c.as_c_str(),
                        &site_owned,
                        site_c.as_c_str(),
                        perf.as_ref(),
                        func,
                        ud,
                        &seam_c,
                        0.0,
                        0.0,
                        hook_ctx,
                    );
                    if !out.contributed {
                        return None;
                    }
                    let min = (out.clamp_mask & FABLEX_PIPELINE_CLAMP_HAS_MIN != 0)
                        .then_some(out.clamp_min);
                    let max = (out.clamp_mask & FABLEX_PIPELINE_CLAMP_HAS_MAX != 0)
                        .then_some(out.clamp_max);
                    Some((min, max))
                }))
            }
            FABLEX_PIPELINE_PHASE_POST_COMMIT => {
                let seam_c = Arc::clone(&seam_owned);
                PipelineCallback::PostCommit(Arc::new(move |hook_ctx, outcome| {
                    let _ = call_native(
                        &mod_owned,
                        mod_c.as_c_str(),
                        &site_owned,
                        site_c.as_c_str(),
                        perf.as_ref(),
                        func,
                        ud,
                        &seam_c,
                        outcome.base,
                        outcome.value,
                        hook_ctx,
                    );
                }))
            }
            _ => return FablexStatus::ErrInvalidArg,
        };

        match ctx.pipelines.register(mod_str, seam_str, callback) {
            Ok(handle) => {
                ctx.pipeline_state.record(handle.raw(), mod_str);
                // SAFETY: checked non-null above; caller owns output slot.
                unsafe { *out_handle = handle.raw() };
                FablexStatus::Ok
            }
            Err(e) => status_for(&e),
        }
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe extern "C" fn host_pipeline_constant(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    seam: FablexStr,
    phase: u32,
    priority: i32,
    flags: u32,
    value: f64,
    max_value: f64,
    out_handle: *mut u64,
) -> FablexStatus {
    catch_host_status(|| {
        let Some(ctx) = (unsafe { ctx_ref(host_ctx) }) else {
            return FablexStatus::ErrInvalidArg;
        };
        if let Err(st) = ctx.interop_state.check_frame_thread() {
            return st;
        }
        let (Ok(mod_str), Ok(seam_str)) = (unsafe { mod_id.as_str() }, unsafe { seam.as_str() })
        else {
            return FablexStatus::ErrInvalidArg;
        };
        if mod_str.is_empty() || seam_str.is_empty() || out_handle.is_null() {
            return FablexStatus::ErrInvalidArg;
        }

        let op = match phase {
            FABLEX_PIPELINE_PHASE_BASE_OVERRIDE => {
                if flags & !FABLEX_PIPELINE_FLAG_WEAK != 0 {
                    return FablexStatus::ErrInvalidArg;
                }
                Op::Override {
                    value,
                    priority,
                    weak: flags & FABLEX_PIPELINE_FLAG_WEAK != 0,
                }
            }
            FABLEX_PIPELINE_PHASE_ADDITIVE => {
                if flags != 0 {
                    return FablexStatus::ErrInvalidArg;
                }
                Op::Add(value)
            }
            FABLEX_PIPELINE_PHASE_MULTIPLICATIVE => {
                if flags != 0 {
                    return FablexStatus::ErrInvalidArg;
                }
                Op::Multiply(value)
            }
            FABLEX_PIPELINE_PHASE_CLAMP => {
                if flags & !(FABLEX_PIPELINE_CLAMP_HAS_MIN | FABLEX_PIPELINE_CLAMP_HAS_MAX) != 0 {
                    return FablexStatus::ErrInvalidArg;
                }
                let min = (flags & FABLEX_PIPELINE_CLAMP_HAS_MIN != 0).then_some(value);
                let max = (flags & FABLEX_PIPELINE_CLAMP_HAS_MAX != 0).then_some(max_value);
                Op::Clamp { min, max }
            }
            _ => return FablexStatus::ErrInvalidArg,
        };

        match ctx.pipelines.register_constant(mod_str, seam_str, op) {
            Ok(handle) => {
                ctx.pipeline_state.record(handle.raw(), mod_str);
                // SAFETY: checked non-null above; caller owns output slot.
                unsafe { *out_handle = handle.raw() };
                FablexStatus::Ok
            }
            Err(e) => status_for(&e),
        }
    })
}

pub(crate) unsafe extern "C" fn host_pipeline_remove(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    handle: u64,
) -> FablexStatus {
    catch_host_status(|| {
        let Some(ctx) = (unsafe { ctx_ref(host_ctx) }) else {
            return FablexStatus::ErrInvalidArg;
        };
        if let Err(st) = ctx.interop_state.check_frame_thread() {
            return st;
        }
        let Ok(mod_str) = (unsafe { mod_id.as_str() }) else {
            return FablexStatus::ErrInvalidArg;
        };
        if mod_str.is_empty() || handle == 0 {
            return FablexStatus::ErrInvalidArg;
        }
        if let Err(st) = ctx.pipeline_state.take_if_owner(handle, mod_str) {
            return st;
        }
        if ctx.pipelines.detach_handle(PipelineHandle(handle)) {
            FablexStatus::Ok
        } else {
            FablexStatus::ErrNotFound
        }
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    use fablex_bridge_api::{HookContext, SeamSpec, SeamStability, ValueDomain};
    use fablex_scene::PipelineRegistry;
    use fablex_script::{EventBus, InteropRegistry};
    use fablex_sdk::{CoSaveStore, HostApi, PipelineDecision, PipelinePhase};

    use super::*;
    use crate::native_loader::NativePluginManager;

    fn test_mgr() -> (NativePluginManager, Arc<PipelineRegistry>) {
        let pipelines = Arc::new(PipelineRegistry::new());
        pipelines.set_seam_traced("economy.price", true);
        pipelines.set_declared_overrides("native_all_phases", ["economy.price".to_owned()]);
        pipelines.set_load_order(&["native_all_phases".to_owned(), "other_mod".to_owned()]);
        let mgr = NativePluginManager::new(NativeHostContext {
            event_bus: Arc::new(EventBus::new()),
            cosave: Arc::new(Mutex::new(CoSaveStore::new())),
            merged_configs: Mutex::new(Default::default()),
            domain_available: [false; 6],
            interop: Arc::new(InteropRegistry::new()),
            leases: Arc::new(fablex_bridge_api::LeaseService::new()),
            morphs: crate::native_morphs::test_morph_host(),
            pipelines: Arc::clone(&pipelines),
            interop_state: crate::native_interop::NativeInteropState::default(),
            pipeline_state: NativePipelineState::default(),
            runtime_state: crate::native_runtime::NativeRuntimeSupport::default(),
            actuator: None,
        });
        (mgr, pipelines)
    }

    #[test]
    fn native_plugin_registers_every_phase_and_appears_in_trace() {
        let (mgr, pipelines) = test_mgr();
        // Register a vetoable test seam alongside built-in `economy.price`.
        pipelines.register_seam(SeamSpec {
            id: "test.veto_seam",
            domain: ValueDomain::FLOAT,
            vetoable: true,
            stability: SeamStability::Experimental,
            context: &["block"],
        });

        let api = mgr.host_api_for_tests();
        let host = unsafe { HostApi::from_raw_for_mod(api, "native_all_phases") }
            .expect("ABI 0.3 host validates");
        let other = unsafe { HostApi::from_raw_for_mod(api, "other_mod") }
            .expect("other_mod host validates");

        // Undeclared strong override from `other_mod` is refused with ErrPermissionDenied.
        let denied = other.pipeline_constant_override("economy.price", 99.0, 5, false);
        assert!(denied.is_err(), "undeclared strong override must fail");

        // 1. Validate phase on vetoable seam.
        let veto_flag = Arc::new(AtomicBool::new(false));
        let veto_flag_cb = Arc::clone(&veto_flag);
        let h_val = host
            .pipeline_register(
                "test.veto_seam",
                PipelinePhase::Validate,
                0,
                false,
                move |_| {
                    if veto_flag_cb.load(Ordering::Acquire) {
                        PipelineDecision::Veto("shop closed natively".to_owned())
                    } else {
                        PipelineDecision::None
                    }
                },
            )
            .expect("validate register");

        // 2. BaseOverride (strong, declared).
        let h_ov = host
            .pipeline_register(
                "economy.price",
                PipelinePhase::BaseOverride,
                10,
                false,
                |_| PipelineDecision::Value(40.0),
            )
            .expect("override register");

        // 3. Additive (callback +10) and standing constant (+5).
        let h_add = host
            .pipeline_register("economy.price", PipelinePhase::Additive, 0, false, |_| {
                PipelineDecision::Value(10.0)
            })
            .expect("add register");
        let h_add_const = host
            .pipeline_constant_add("economy.price", 5.0)
            .expect("add constant");

        // 4. Multiplicative (*1.5) and standing constant (*2.0).
        let h_mul = host
            .pipeline_register(
                "economy.price",
                PipelinePhase::Multiplicative,
                0,
                false,
                |_| PipelineDecision::Value(1.5),
            )
            .expect("multiply register");
        let h_mul_const = host
            .pipeline_constant_multiply("economy.price", 2.0)
            .expect("multiply constant");

        // 5. Clamp [10, 120].
        let h_clamp = host
            .pipeline_register("economy.price", PipelinePhase::Clamp, 0, false, |_| {
                PipelineDecision::Clamp {
                    min: Some(10.0),
                    max: Some(120.0),
                }
            })
            .expect("clamp register");

        // 6. PostCommit observer captures final value.
        let observed_bits = Arc::new(AtomicU64::new(0));
        let obs_cb = Arc::clone(&observed_bits);
        let h_post = host
            .pipeline_register(
                "economy.price",
                PipelinePhase::PostCommit,
                0,
                false,
                move |eval| {
                    obs_cb.store(eval.final_value.to_bits(), Ordering::Release);
                    PipelineDecision::None
                },
            )
            .expect("post_commit register");

        // Evaluate economy.price: override(40) + 10 + 5 = 55; * 1.5 * 2.0 = 165; clamp <= 120 => 120.
        let outcome = pipelines.evaluate("economy.price", 25.0, &HookContext::tick(0.016));
        assert!(
            (outcome.value - 120.0).abs() < 1e-9,
            "got {}",
            outcome.value
        );
        assert!(
            (f64::from_bits(observed_bits.load(Ordering::Acquire)) - 120.0).abs() < 1e-9,
            "PostCommit did not observe final committed value"
        );
        let trace = outcome.trace.expect("tracing is enabled");
        assert!(
            trace.contains("native_all_phases"),
            "trace must name native plugin: {trace}"
        );
        assert!(
            trace.contains("= 120"),
            "trace must show final value: {trace}"
        );

        // Validate veto works when toggled on.
        assert!(pipelines
            .evaluate("test.veto_seam", 10.0, &HookContext::tick(0.016))
            .vetoed
            .is_none());
        veto_flag.store(true, Ordering::Release);
        let vetoed = pipelines.evaluate("test.veto_seam", 10.0, &HookContext::tick(0.016));
        assert_eq!(
            vetoed.vetoed,
            Some((
                "native_all_phases".to_owned(),
                "shop closed natively".to_owned()
            ))
        );

        // Another mod cannot remove native_all_phases's handle.
        assert!(other.pipeline_remove(h_add_const).is_err());

        // Removing the clamp lets the value rise to 165.
        host.pipeline_remove(h_clamp).expect("remove clamp");
        let after_remove = pipelines.evaluate("economy.price", 25.0, &HookContext::tick(0.016));
        assert!((after_remove.value - 165.0).abs() < 1e-9);

        // Removing individual handles and detaching on unload leaves zero entries.
        host.pipeline_remove(h_val).unwrap();
        host.pipeline_remove(h_ov).unwrap();
        host.pipeline_remove(h_add).unwrap();
        host.pipeline_remove(h_add_const).unwrap();
        host.pipeline_remove(h_mul).unwrap();
        host.pipeline_remove(h_mul_const).unwrap();
        host.pipeline_remove(h_post).unwrap();
        assert_eq!(pipelines.count_for_mod("native_all_phases"), 0);

        // Unload detach cleans up remaining standing constants too.
        let _ = host.pipeline_constant_add("economy.price", 7.0).unwrap();
        assert_eq!(pipelines.count_for_mod("native_all_phases"), 1);
        mgr.release_leases_for_tests("native_all_phases");
        assert_eq!(pipelines.count_for_mod("native_all_phases"), 0);
    }

    #[test]
    fn non_canonical_c_bool_bytes_in_pipeline_output_are_sanitized_without_ub() {
        unsafe extern "C" fn dirty_bool_cb(
            _ud: *mut c_void,
            _seam: FablexStr,
            _base: f64,
            _final_val: f64,
            _ctx: FablexStr,
            out: *mut FablexPipelineOutput,
        ) {
            let raw = out.cast::<u8>();
            unsafe {
                raw.add(core::mem::offset_of!(FablexPipelineOutput, contributed))
                    .write(0x02);
                raw.add(core::mem::offset_of!(FablexPipelineOutput, veto))
                    .write(0xFF);
                core::ptr::addr_of_mut!((*out).value).write(15.0);
            }
        }

        let (mgr, pipelines) = test_mgr();
        let api = mgr.host_api_for_tests();
        let reg = api.pipeline_register.expect("pipeline_register");
        let mut handle = 0u64;
        let st = unsafe {
            reg(
                api.host_ctx,
                FablexStr::from_str("native_all_phases"),
                FablexStr::from_str("economy.price"),
                FABLEX_PIPELINE_PHASE_ADDITIVE,
                0,
                0,
                Some(dirty_bool_cb),
                core::ptr::null_mut(),
                &mut handle,
            )
        };
        assert_eq!(st, FablexStatus::Ok);
        let outcome = pipelines.evaluate("economy.price", 25.0, &HookContext::tick(0.016));
        assert!((outcome.value - 40.0).abs() < 1e-9);
    }
}
