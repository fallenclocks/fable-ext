//! Safe Rust SDK wrappers for phase-ordered value pipelines (`pipeline_register`,
//! `pipeline_remove`, `pipeline_constant`, ABI 0.3).
//!
//! Native plugins and Lua mods share one `PipelineRegistry` in the host, so contributions
//! compose under the same add-before-multiply value law regardless of language or load order.

use std::ffi::c_void;

use fablex_abi::{
    FablexPipelineOutput, FablexStatus, FablexStr, FABLEX_PIPELINE_CLAMP_HAS_MAX,
    FABLEX_PIPELINE_CLAMP_HAS_MIN, FABLEX_PIPELINE_FLAG_WEAK, FABLEX_PIPELINE_PHASE_ADDITIVE,
    FABLEX_PIPELINE_PHASE_BASE_OVERRIDE, FABLEX_PIPELINE_PHASE_CLAMP,
    FABLEX_PIPELINE_PHASE_MULTIPLICATIVE, FABLEX_PIPELINE_PHASE_POST_COMMIT,
    FABLEX_PIPELINE_PHASE_VALIDATE,
};

use crate::error::SdkError;
use crate::ffi::{retain_callback, OwnedCallback};
use crate::host::HostApi;

/// Value pipeline phase (`0..=5`, matching the native ABI).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u32)]
pub enum PipelinePhase {
    /// Phase 0: may veto an action on vetoable seams; cannot change the value.
    Validate = FABLEX_PIPELINE_PHASE_VALIDATE,
    /// Phase 1: replaces the base value. Strong overrides require manifest `pipeline_overrides`.
    BaseOverride = FABLEX_PIPELINE_PHASE_BASE_OVERRIDE,
    /// Phase 2: flat additive delta applied before multiplication.
    Additive = FABLEX_PIPELINE_PHASE_ADDITIVE,
    /// Phase 3: multiplicative factor applied after additive sum.
    Multiplicative = FABLEX_PIPELINE_PHASE_MULTIPLICATIVE,
    /// Phase 4: narrows the allowed range via intersection.
    Clamp = FABLEX_PIPELINE_PHASE_CLAMP,
    /// Phase 5: observes the final committed value; side effects permitted.
    PostCommit = FABLEX_PIPELINE_PHASE_POST_COMMIT,
}

/// Read-only evaluation input delivered to a native pipeline callback.
#[derive(Debug, Clone, Copy)]
pub struct PipelineEval<'a> {
    /// Seam identifier (e.g. `"economy.price"`).
    pub seam: &'a str,
    /// Base value before mod contributions.
    pub base_value: f64,
    /// Committed value for [`PipelinePhase::PostCommit`]; equals `base_value` on earlier phases.
    pub final_value: f64,
    /// Read-only UTF-8 JSON object serialized from `HookContext::data`.
    pub context_json: &'a str,
}

/// Decision returned by a native pipeline callback.
#[derive(Debug, Clone, PartialEq)]
pub enum PipelineDecision {
    /// Contribute nothing for this evaluation.
    None,
    /// Contribute a numeric value (`BaseOverride`, `Additive`, or `Multiplicative`).
    Value(f64),
    /// Contribute a clamp range (`Clamp`).
    Clamp {
        /// Optional lower bound.
        min: Option<f64>,
        /// Optional upper bound.
        max: Option<f64>,
    },
    /// Veto the action on a vetoable seam (`Validate`).
    Veto(String),
}

/// Opaque handle returned when a native plugin registers a pipeline handler or constant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NativePipelineHandle(pub u64);

fn missing(field: &'static str) -> SdkError {
    SdkError::MissingFunctionPointer {
        context: "FablexHostApi (pipelines)",
        field,
    }
}

fn status_err(operation: &'static str, s: FablexStatus) -> SdkError {
    SdkError::HostStatus {
        operation,
        status: s,
        code: s.as_i32(),
    }
}

struct CallbackBox {
    func: Box<dyn Fn(PipelineEval<'_>) -> PipelineDecision + Send + Sync>,
}

#[allow(unsafe_code)]
unsafe extern "C" fn trampoline(
    user_data: *mut c_void,
    seam: FablexStr,
    base_value: f64,
    final_value: f64,
    context_json: FablexStr,
    out: *mut FablexPipelineOutput,
) {
    if user_data.is_null() || out.is_null() {
        return;
    }
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: `user_data` was allocated via `Box::into_raw` by `pipeline_register`.
        let cb = unsafe { &*user_data.cast::<CallbackBox>() };
        let seam_s = unsafe { seam.as_str() }.unwrap_or("");
        let ctx_s = unsafe { context_json.as_str() }.unwrap_or("{}");
        let decision = (cb.func)(PipelineEval {
            seam: seam_s,
            base_value,
            final_value,
            context_json: ctx_s,
        });
        let mut wire = FablexPipelineOutput::empty();
        // Keep owned veto text alive until the host finishes copying it? Wait: `out` is read
        // by the host immediately after this trampoline returns, so a stack-allocated String
        // would dangle! Use a thread-local buffer for veto_reason so the FablexStr stays
        // valid until the next callback on this thread.
        thread_local! {
            static LAST_VETO: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
        }
        match decision {
            PipelineDecision::None => {}
            PipelineDecision::Value(v) => {
                wire.contributed = true;
                wire.value = v;
            }
            PipelineDecision::Clamp { min, max } => {
                wire.contributed = true;
                if let Some(lo) = min {
                    wire.clamp_mask |= FABLEX_PIPELINE_CLAMP_HAS_MIN;
                    wire.clamp_min = lo;
                }
                if let Some(hi) = max {
                    wire.clamp_mask |= FABLEX_PIPELINE_CLAMP_HAS_MAX;
                    wire.clamp_max = hi;
                }
            }
            PipelineDecision::Veto(reason) => {
                wire.contributed = true;
                wire.veto = true;
                let (ptr, len) = LAST_VETO.with(|cell| {
                    let mut buf = cell.borrow_mut();
                    *buf = reason;
                    (buf.as_ptr(), buf.len())
                });
                wire.veto_reason = FablexStr { ptr, len };
            }
        }
        // SAFETY: `out` was checked non-null and points to caller-owned storage.
        unsafe { *out = wire };
    }));
    if res.is_err() {
        // SAFETY: panic caught; return empty output so no UB crosses FFI.
        unsafe { *out = FablexPipelineOutput::empty() };
    }
}

impl HostApi<'_> {
    /// Registers a dynamic callback on value pipeline `seam` for `phase`.
    ///
    /// For [`PipelinePhase::BaseOverride`], `priority` breaks ties among same-strength
    /// overrides and `weak` selects `set_if_default` semantics; strong overrides require
    /// declaring `seam` in manifest `pipeline_overrides`.
    ///
    /// Note: the boxed closure stays alive for the plugin's session lifetime (the host
    /// detaches all callbacks before unloading).
    ///
    /// # Errors
    /// Returns [`SdkError`] if the host table predates ABI 0.3, `seam` is invalid, the phase
    /// is not vetoable, or a strong override was not declared in `pipeline_overrides`.
    #[allow(unsafe_code)]
    pub fn pipeline_register<F>(
        &self,
        seam: &str,
        phase: PipelinePhase,
        priority: i32,
        weak: bool,
        callback: F,
    ) -> Result<NativePipelineHandle, SdkError>
    where
        F: Fn(PipelineEval<'_>) -> PipelineDecision + Send + Sync + 'static,
    {
        let f = self
            .raw()
            .pipeline_register
            .ok_or_else(|| missing("pipeline_register"))?;
        let boxed = Box::into_raw(Box::new(CallbackBox {
            func: Box::new(callback),
        }));
        let flags = if weak { FABLEX_PIPELINE_FLAG_WEAK } else { 0 };
        let mut handle = 0u64;
        // SAFETY: validated host table; strings and out pointer live for the call.
        let status = unsafe {
            f(
                self.raw().host_ctx,
                FablexStr::from_str(self.mod_id().unwrap_or("")),
                FablexStr::from_str(seam),
                phase as u32,
                priority,
                flags,
                Some(trampoline),
                boxed.cast(),
                &mut handle,
            )
        };
        if status == FablexStatus::Ok {
            // SAFETY: `boxed` originated from `Box::into_raw` and is freed when the plugin unloads.
            let owned = unsafe { OwnedCallback::from_raw_box(boxed) };
            retain_callback(self.cleanup_sink(), owned);
            Ok(NativePipelineHandle(handle))
        } else {
            // Registration failed: reclaim the boxed closure so it does not leak.
            // SAFETY: host rejected registration and will never invoke `trampoline`.
            unsafe { drop(Box::from_raw(boxed)) };
            Err(status_err("pipeline_register", status))
        }
    }

    /// Registers a standing additive constant (`+delta`) on `seam`.
    pub fn pipeline_constant_add(
        &self,
        seam: &str,
        delta: f64,
    ) -> Result<NativePipelineHandle, SdkError> {
        self.pipeline_constant_raw(seam, PipelinePhase::Additive, 0, 0, delta, 0.0)
    }

    /// Registers a standing multiplicative constant (`*factor`) on `seam`.
    pub fn pipeline_constant_multiply(
        &self,
        seam: &str,
        factor: f64,
    ) -> Result<NativePipelineHandle, SdkError> {
        self.pipeline_constant_raw(seam, PipelinePhase::Multiplicative, 0, 0, factor, 0.0)
    }

    /// Registers a standing base override constant on `seam`.
    pub fn pipeline_constant_override(
        &self,
        seam: &str,
        value: f64,
        priority: i32,
        weak: bool,
    ) -> Result<NativePipelineHandle, SdkError> {
        let flags = if weak { FABLEX_PIPELINE_FLAG_WEAK } else { 0 };
        self.pipeline_constant_raw(
            seam,
            PipelinePhase::BaseOverride,
            priority,
            flags,
            value,
            0.0,
        )
    }

    /// Registers a standing clamp constant on `seam`.
    pub fn pipeline_constant_clamp(
        &self,
        seam: &str,
        min: Option<f64>,
        max: Option<f64>,
    ) -> Result<NativePipelineHandle, SdkError> {
        let mut flags = 0u32;
        if min.is_some() {
            flags |= FABLEX_PIPELINE_CLAMP_HAS_MIN;
        }
        if max.is_some() {
            flags |= FABLEX_PIPELINE_CLAMP_HAS_MAX;
        }
        self.pipeline_constant_raw(
            seam,
            PipelinePhase::Clamp,
            0,
            flags,
            min.unwrap_or(0.0),
            max.unwrap_or(0.0),
        )
    }

    #[allow(unsafe_code)]
    fn pipeline_constant_raw(
        &self,
        seam: &str,
        phase: PipelinePhase,
        priority: i32,
        flags: u32,
        value: f64,
        max_value: f64,
    ) -> Result<NativePipelineHandle, SdkError> {
        let f = self
            .raw()
            .pipeline_constant
            .ok_or_else(|| missing("pipeline_constant"))?;
        let mut handle = 0u64;
        // SAFETY: validated host table; strings and out pointer live for the call.
        let status = unsafe {
            f(
                self.raw().host_ctx,
                FablexStr::from_str(self.mod_id().unwrap_or("")),
                FablexStr::from_str(seam),
                phase as u32,
                priority,
                flags,
                value,
                max_value,
                &mut handle,
            )
        };
        if status == FablexStatus::Ok {
            Ok(NativePipelineHandle(handle))
        } else {
            Err(status_err("pipeline_constant", status))
        }
    }

    /// Removes a pipeline handler or constant previously registered by this plugin.
    #[allow(unsafe_code)]
    pub fn pipeline_remove(&self, handle: NativePipelineHandle) -> Result<(), SdkError> {
        let f = self
            .raw()
            .pipeline_remove
            .ok_or_else(|| missing("pipeline_remove"))?;
        // SAFETY: validated host table; mod_id string lives for the call.
        let status = unsafe {
            f(
                self.raw().host_ctx,
                FablexStr::from_str(self.mod_id().unwrap_or("")),
                handle.0,
            )
        };
        if status == FablexStatus::Ok {
            Ok(())
        } else {
            Err(status_err("pipeline_remove", status))
        }
    }

    fn guard_for(&self, handle: NativePipelineHandle) -> NativePipelineGuard {
        NativePipelineGuard {
            host_ctx: self.raw().host_ctx,
            pipeline_remove: self.raw().pipeline_remove,
            mod_id: std::sync::Arc::from(self.mod_id().unwrap_or("")),
            handle,
            armed: true,
        }
    }

    /// Registers a dynamic pipeline callback and returns an RAII [`NativePipelineGuard`] that
    /// removes it automatically when dropped.
    pub fn pipeline_register_scoped<F>(
        &self,
        seam: &str,
        phase: PipelinePhase,
        priority: i32,
        weak: bool,
        callback: F,
    ) -> Result<NativePipelineGuard, SdkError>
    where
        F: Fn(PipelineEval<'_>) -> PipelineDecision + Send + Sync + 'static,
    {
        let handle = self.pipeline_register(seam, phase, priority, weak, callback)?;
        Ok(self.guard_for(handle))
    }

    /// Registers a standing additive constant (`+delta`) with an RAII [`NativePipelineGuard`].
    pub fn pipeline_constant_add_scoped(
        &self,
        seam: &str,
        delta: f64,
    ) -> Result<NativePipelineGuard, SdkError> {
        let handle = self.pipeline_constant_add(seam, delta)?;
        Ok(self.guard_for(handle))
    }

    /// Registers a standing multiplicative constant (`*factor`) with an RAII [`NativePipelineGuard`].
    pub fn pipeline_constant_multiply_scoped(
        &self,
        seam: &str,
        factor: f64,
    ) -> Result<NativePipelineGuard, SdkError> {
        let handle = self.pipeline_constant_multiply(seam, factor)?;
        Ok(self.guard_for(handle))
    }

    /// Registers a standing base override constant with an RAII [`NativePipelineGuard`].
    pub fn pipeline_constant_override_scoped(
        &self,
        seam: &str,
        value: f64,
        priority: i32,
        weak: bool,
    ) -> Result<NativePipelineGuard, SdkError> {
        let handle = self.pipeline_constant_override(seam, value, priority, weak)?;
        Ok(self.guard_for(handle))
    }

    /// Registers a standing clamp constant with an RAII [`NativePipelineGuard`].
    pub fn pipeline_constant_clamp_scoped(
        &self,
        seam: &str,
        min: Option<f64>,
        max: Option<f64>,
    ) -> Result<NativePipelineGuard, SdkError> {
        let handle = self.pipeline_constant_clamp(seam, min, max)?;
        Ok(self.guard_for(handle))
    }
}

/// RAII handle for a registered pipeline handler or constant.
///
/// Dropping this guard removes the handler/constant from the host via `pipeline_remove`.
pub struct NativePipelineGuard {
    host_ctx: *mut c_void,
    pipeline_remove: Option<unsafe extern "C" fn(*mut c_void, FablexStr, u64) -> FablexStatus>,
    mod_id: std::sync::Arc<str>,
    handle: NativePipelineHandle,
    armed: bool,
}

// SAFETY: Host context and function pointer remain valid until plugin unload; off-thread drop
// fails closed via the host's thread-affinity check without UB.
#[allow(unsafe_code)]
unsafe impl Send for NativePipelineGuard {}

impl std::fmt::Debug for NativePipelineGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativePipelineGuard")
            .field("mod_id", &self.mod_id)
            .field("handle", &self.handle)
            .field("armed", &self.armed)
            .finish()
    }
}

impl NativePipelineGuard {
    /// Returns the underlying pipeline handle.
    #[must_use]
    pub const fn handle(&self) -> NativePipelineHandle {
        self.handle
    }

    /// Consumes the guard without calling `pipeline_remove`, returning the raw handle.
    #[must_use]
    pub fn disarm(mut self) -> NativePipelineHandle {
        self.armed = false;
        self.handle
    }
}

impl Drop for NativePipelineGuard {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Some(f) = self.pipeline_remove {
            // SAFETY: Validated host pointer and function pointer retained until plugin unload.
            let _ = unsafe {
                f(
                    self.host_ctx,
                    FablexStr::from_str(&self.mod_id),
                    self.handle.0,
                )
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use fablex_abi::{FablexHostApi, FablexPipelineCallbackFn, FablexStatus, FablexStr};

    use super::*;

    struct DropCounter(Arc<AtomicUsize>);
    impl Drop for DropCounter {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::AcqRel);
        }
    }

    #[allow(unsafe_code)]
    unsafe extern "C" fn ok_register(
        _ctx: *mut c_void,
        _mod_id: FablexStr,
        _seam: FablexStr,
        _phase: u32,
        _priority: i32,
        _flags: u32,
        _cb: FablexPipelineCallbackFn,
        _ud: *mut c_void,
        out_handle: *mut u64,
    ) -> FablexStatus {
        if !out_handle.is_null() {
            unsafe { *out_handle = 7 };
        }
        FablexStatus::Ok
    }

    #[allow(unsafe_code)]
    unsafe extern "C" fn noop_log(
        _: *mut c_void,
        _: FablexStr,
        _: fablex_abi::FablexLogLevel,
        _: FablexStr,
    ) -> FablexStatus {
        FablexStatus::Ok
    }
    #[allow(unsafe_code)]
    unsafe extern "C" fn noop_emit(
        _: *mut c_void,
        _: FablexStr,
        _: FablexStr,
        _: FablexStr,
    ) -> FablexStatus {
        FablexStatus::Ok
    }
    #[allow(unsafe_code)]
    unsafe extern "C" fn noop_sub(
        _: *mut c_void,
        _: FablexStr,
        _: FablexStr,
        _: fablex_abi::FablexEventCallbackFn,
        _: *mut c_void,
        _: *mut fablex_abi::FablexCallbackHandle,
    ) -> FablexStatus {
        FablexStatus::Ok
    }
    #[allow(unsafe_code)]
    unsafe extern "C" fn noop_cosave_get(
        _: *mut c_void,
        _: FablexStr,
        _: FablexStr,
        _: *mut u8,
        _: usize,
        _: *mut usize,
    ) -> FablexStatus {
        FablexStatus::ErrNotFound
    }
    #[allow(unsafe_code)]
    unsafe extern "C" fn noop_cosave_set(
        _: *mut c_void,
        _: FablexStr,
        _: FablexStr,
        _: fablex_abi::FablexBytes,
    ) -> FablexStatus {
        FablexStatus::Ok
    }
    #[allow(unsafe_code)]
    unsafe extern "C" fn noop_cosave_del(
        _: *mut c_void,
        _: FablexStr,
        _: FablexStr,
    ) -> FablexStatus {
        FablexStatus::Ok
    }
    #[allow(unsafe_code)]
    unsafe extern "C" fn noop_cfg(
        _: *mut c_void,
        _: FablexStr,
        _: *mut u8,
        _: usize,
        _: *mut usize,
    ) -> FablexStatus {
        FablexStatus::ErrNotFound
    }
    #[allow(unsafe_code)]
    unsafe extern "C" fn noop_domain(_: *mut c_void, _: u32, _: u32) -> *const c_void {
        core::ptr::null()
    }

    #[test]
    #[allow(unsafe_code)]
    fn pipeline_register_retains_and_drops_closure_via_cleanup_sink() {
        let mut raw = FablexHostApi::empty();
        raw.log = Some(noop_log);
        raw.emit_event = Some(noop_emit);
        raw.subscribe_event = Some(noop_sub);
        raw.cosave_get = Some(noop_cosave_get);
        raw.cosave_set = Some(noop_cosave_set);
        raw.cosave_delete = Some(noop_cosave_del);
        raw.get_config_toml = Some(noop_cfg);
        raw.query_domain = Some(noop_domain);
        raw.pipeline_register = Some(ok_register);
        let drops = Arc::new(AtomicUsize::new(0));
        let cleanup: Mutex<Vec<OwnedCallback>> = Mutex::new(Vec::new());

        {
            let api = unsafe { HostApi::from_raw(&raw) }
                .expect("valid host")
                .with_mod_id("test_mod")
                .expect("valid mod_id")
                .with_cleanup_sink(&cleanup);
            let tracker = DropCounter(Arc::clone(&drops));
            let handle = api
                .pipeline_register(
                    "economy.price",
                    PipelinePhase::Additive,
                    0,
                    false,
                    move |_eval| {
                        let _keep = &tracker;
                        PipelineDecision::Value(1.0)
                    },
                )
                .expect("register succeeds");
            assert_eq!(handle, NativePipelineHandle(7));
            assert_eq!(drops.load(Ordering::Acquire), 0);
        }

        // Still alive until cleanup drains (simulating plugin unload).
        assert_eq!(drops.load(Ordering::Acquire), 0);
        drop(cleanup);
        assert_eq!(drops.load(Ordering::Acquire), 1);
    }
}
