//! ABI 0.2 host functions for native plugins: interop (`provide_interface`,
//! `query_interface`, `call_interface`, `has_capability`) and per-actor co-saves.
//!
//! Native and Lua providers share the script host's [`InteropRegistry`](fablex_script::InteropRegistry); only JSON crosses
//! between mods. A native provider's `invoke_fn` runs on the calling thread.

#![allow(unsafe_code)]

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;

use fablex_abi::{FablexBytes, FablexInterfaceInvokeFn, FablexStatus, FablexStr};
use fablex_script::{InteropError, InteropInvoker, ProviderKind};
use fablex_sdk::CoSaveError;
use serde_json::Value as JsonValue;
use tracing::warn;

use crate::native_loader::{
    catch_host_bool, catch_host_ptr, catch_host_status, copy_bytes_two_call, NativeHostContext,
};
use crate::native_runtime::{guard_and_time_native_call, sanitize_cstr, NativePerfTracker};

/// First buffer offered to a native provider's `invoke_fn` (64 KiB).
const FIRST_RESULT_BUFFER: usize = 64 * 1024;
/// Largest result a native provider may return (16 MiB).
const MAX_RESULT_BYTES: usize = 16 * 1024 * 1024;

/// Per-context interop and thread-affinity state for native plugins.
#[derive(Debug, Default)]
pub struct NativeInteropState {
    /// Active frame/callback thread allowed to invoke non-thread-safe `FablexHostApi` calls.
    pub(crate) owner_thread: Mutex<Option<ThreadId>>,
    /// The mod whose `fablex_plugin_entry` / `on_register` is running (`provide_interface`
    /// is allowed only then).
    pub(crate) loading_mod: Mutex<Option<String>>,
    /// Per caller mod: the last `call_interface` result that did not fit the caller's buffer,
    /// keyed by `(name, req, method, args)`, so the retry returns it without running the
    /// provider again.
    pending: Mutex<BTreeMap<String, (String, Vec<u8>)>>,
}

impl NativeInteropState {
    /// Records the current OS thread as the active frame/callback owner.
    pub(crate) fn bind_current_thread(&self) {
        *self.owner_thread.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(std::thread::current().id());
    }

    /// Returns `Err(FablexStatus::ErrConflict)` when called off the bound frame/callback thread.
    pub(crate) fn check_frame_thread(&self) -> Result<(), FablexStatus> {
        let bound = *self.owner_thread.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(owner) = bound {
            if owner != std::thread::current().id() {
                return Err(FablexStatus::ErrConflict);
            }
        }
        Ok(())
    }
}

unsafe fn ctx_ref<'a>(raw: *mut c_void) -> Option<&'a NativeHostContext> {
    if raw.is_null() {
        return None;
    }
    // SAFETY: `host_ctx` points to the boxed `NativeHostContext` owned by the plugin manager.
    Some(unsafe { &*raw.cast::<NativeHostContext>() })
}

fn status_for(err: &InteropError) -> FablexStatus {
    match err {
        InteropError::Invalid(_) => FablexStatus::ErrInvalidArg,
        InteropError::ProviderUnavailable(_) | InteropError::NoSuchMethod { .. } => {
            FablexStatus::ErrNotFound
        }
        InteropError::VersionMismatch { .. } => FablexStatus::ErrAbiMismatch,
        InteropError::Reentry { .. } | InteropError::TooDeep(_) => FablexStatus::ErrConflict,
        InteropError::AlreadyProvided(_) => FablexStatus::ErrConflict,
        InteropError::NotLoading => FablexStatus::ErrPermissionDenied,
        InteropError::Handler { .. } => FablexStatus::ErrInternal,
    }
}

/// Wraps a native `invoke_fn` as a registry invoker (JSON in, JSON out), routed through
/// the unified SEH guard and timing helper (`#291`).
fn native_invoker(
    owner_mod: String,
    full: String,
    func: unsafe extern "C" fn(
        *mut c_void,
        FablexStr,
        FablexStr,
        *mut u8,
        usize,
        *mut usize,
    ) -> FablexStatus,
    ctx: usize,
    perf: Arc<NativePerfTracker>,
) -> InteropInvoker {
    let mod_c = sanitize_cstr(&owner_mod);
    Arc::new(move |method: &str, args: &JsonValue| {
        let args_text = args.to_string();
        let site = format!("interface:{full}.{method}");
        let site_c = sanitize_cstr(&site);
        let mut cap = FIRST_RESULT_BUFFER;
        for _ in 0..2 {
            let mut buf = vec![0u8; cap];
            let mut out_len = 0usize;
            let raw_status = guard_and_time_native_call(
                &owner_mod,
                Some(mod_c.as_c_str()),
                &site,
                Some(site_c.as_c_str()),
                Some(perf.as_ref()),
                || {
                    // SAFETY: the provider registered `func`/`ctx` and keeps them valid until its
                    // interfaces are detached (before its library unloads).
                    unsafe {
                        func(
                            ctx as *mut c_void,
                            FablexStr::from_str(method),
                            FablexStr::from_str(&args_text),
                            buf.as_mut_ptr(),
                            buf.len(),
                            &mut out_len,
                        )
                    }
                    .as_i32()
                },
            );
            let status = status_from_i32(raw_status);
            match status {
                FablexStatus::Ok if out_len <= buf.len() => {
                    buf.truncate(out_len);
                    if buf.is_empty() {
                        return Ok(JsonValue::Null);
                    }
                    return serde_json::from_slice(&buf).map_err(|e| InteropError::Handler {
                        name: full.clone(),
                        method: method.to_owned(),
                        message: format!("provider returned invalid JSON: {e}"),
                    });
                }
                FablexStatus::ErrBufferTooSmall if out_len > cap && out_len <= MAX_RESULT_BYTES => {
                    cap = out_len;
                }
                FablexStatus::ErrNotFound => {
                    return Err(InteropError::NoSuchMethod {
                        name: full.clone(),
                        method: method.to_owned(),
                    })
                }
                other => {
                    return Err(InteropError::Handler {
                        name: full.clone(),
                        method: method.to_owned(),
                        message: format!("native provider returned {other}"),
                    })
                }
            }
        }
        Err(InteropError::Handler {
            name: full.clone(),
            method: method.to_owned(),
            message: "native provider kept asking for a larger buffer".to_owned(),
        })
    })
}

fn status_from_i32(raw: i32) -> FablexStatus {
    match raw {
        0 => FablexStatus::Ok,
        -1 => FablexStatus::ErrInvalidArg,
        -2 => FablexStatus::ErrNotFound,
        -3 => FablexStatus::ErrBufferTooSmall,
        -4 => FablexStatus::ErrConflict,
        -5 => FablexStatus::ErrAbiMismatch,
        -6 => FablexStatus::ErrDomainUnavailable,
        -7 => FablexStatus::ErrPermissionDenied,
        -8 => FablexStatus::ErrQuotaExceeded,
        _ => FablexStatus::ErrInternal,
    }
}

pub(crate) unsafe extern "C" fn host_provide_interface(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    name: FablexStr,
    version: FablexStr,
    invoke_fn: FablexInterfaceInvokeFn,
    invoke_ctx: *mut c_void,
    raw_vtable: *const c_void,
) -> FablexStatus {
    catch_host_status(|| {
        let Some(ctx) = (unsafe { ctx_ref(host_ctx) }) else {
            return FablexStatus::ErrInvalidArg;
        };
        if let Err(st) = ctx.interop_state.check_frame_thread() {
            return st;
        }
        let (Ok(mod_str), Ok(name_str), Ok(ver_str)) = (
            unsafe { mod_id.as_str() },
            unsafe { name.as_str() },
            unsafe { version.as_str() },
        ) else {
            return FablexStatus::ErrInvalidArg;
        };
        let Some(func) = invoke_fn else {
            return FablexStatus::ErrInvalidArg;
        };
        let loading = ctx
            .interop_state
            .loading_mod
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if loading.as_deref() != Some(mod_str) {
            warn!(
                mod_id = mod_str,
                "provide_interface refused: {}",
                InteropError::NotLoading
            );
            return FablexStatus::ErrPermissionDenied;
        }
        let full = format!("{mod_str}/{name_str}");
        let invoker = native_invoker(
            mod_str.to_owned(),
            full,
            func,
            invoke_ctx as usize,
            Arc::clone(&ctx.runtime_state.perf),
        );
        match ctx.interop.provide(
            mod_str,
            name_str,
            ver_str,
            ProviderKind::Native,
            Vec::new(),
            invoker,
            raw_vtable as usize,
        ) {
            Ok(warning) => {
                if let Some(w) = warning {
                    warn!(mod_id = mod_str, "{w}");
                }
                FablexStatus::Ok
            }
            Err(e) => {
                warn!(mod_id = mod_str, "provide_interface failed: {e}");
                status_for(&e)
            }
        }
    })
}

pub(crate) unsafe extern "C" fn host_query_interface(
    host_ctx: *mut c_void,
    name: FablexStr,
    version_req: FablexStr,
) -> *const c_void {
    catch_host_ptr(|| {
        let Some(ctx) = (unsafe { ctx_ref(host_ctx) }) else {
            return core::ptr::null();
        };
        let (Ok(name_str), Ok(req)) = (unsafe { name.as_str() }, unsafe { version_req.as_str() })
        else {
            return core::ptr::null();
        };
        ctx.interop
            .raw_vtable(name_str, Some(req))
            .map_or(core::ptr::null(), |addr| addr as *const c_void)
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe extern "C" fn host_call_interface(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    name: FablexStr,
    version_req: FablexStr,
    method: FablexStr,
    args_json: FablexStr,
    out_buf: *mut u8,
    buf_cap: usize,
    out_len: *mut usize,
) -> FablexStatus {
    catch_host_status(|| {
        let Some(ctx) = (unsafe { ctx_ref(host_ctx) }) else {
            return FablexStatus::ErrInvalidArg;
        };
        if let Err(st) = ctx.interop_state.check_frame_thread() {
            return st;
        }
        let (Ok(caller), Ok(name_str), Ok(req), Ok(method_str), Ok(args_str)) = (
            unsafe { mod_id.as_str() },
            unsafe { name.as_str() },
            unsafe { version_req.as_str() },
            unsafe { method.as_str() },
            unsafe { args_json.as_str() },
        ) else {
            return FablexStatus::ErrInvalidArg;
        };
        let key = format!("{name_str}\u{0}{req}\u{0}{method_str}\u{0}{args_str}");
        let cached = {
            let mut pending = ctx
                .interop_state
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match pending.remove(caller) {
                Some((k, bytes)) if k == key => Some(bytes),
                _ => None,
            }
        };
        let bytes = match cached {
            Some(b) => b,
            None => {
                let args: JsonValue = if args_str.trim().is_empty() {
                    JsonValue::Null
                } else {
                    match serde_json::from_str(args_str) {
                        Ok(v) => v,
                        Err(_) => return FablexStatus::ErrInvalidArg,
                    }
                };
                match ctx
                    .interop
                    .call(caller, name_str, Some(req), method_str, &args)
                {
                    Ok(v) => v.to_string().into_bytes(),
                    Err(e) => return status_for(&e),
                }
            }
        };
        let status = unsafe { copy_bytes_two_call(&bytes, out_buf, buf_cap, out_len) };
        if status == FablexStatus::ErrBufferTooSmall {
            ctx.interop_state
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(caller.to_owned(), (key, bytes));
        }
        status
    })
}

pub(crate) unsafe extern "C" fn host_has_capability(
    host_ctx: *mut c_void,
    name: FablexStr,
) -> bool {
    catch_host_bool(|| {
        let Some(ctx) = (unsafe { ctx_ref(host_ctx) }) else {
            return false;
        };
        unsafe { name.as_str() }.is_ok_and(|n| ctx.interop.has_capability(n))
    })
}

fn cosave_status(err: &CoSaveError) -> FablexStatus {
    match err {
        CoSaveError::ActorQuotaExceeded { .. }
        | CoSaveError::EntryLimitExceeded { .. }
        | CoSaveError::ValueTooLarge { .. } => FablexStatus::ErrQuotaExceeded,
        _ => FablexStatus::ErrInvalidArg,
    }
}

pub(crate) unsafe extern "C" fn host_cosave_actor_get(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    actor_id: u64,
    key: FablexStr,
    out_buf: *mut u8,
    buf_cap: usize,
    out_len: *mut usize,
) -> FablexStatus {
    catch_host_status(|| {
        let Some(ctx) = (unsafe { ctx_ref(host_ctx) }) else {
            return FablexStatus::ErrInvalidArg;
        };
        if let Err(st) = ctx.interop_state.check_frame_thread() {
            return st;
        }
        let (Ok(mod_str), Ok(key_str)) = (unsafe { mod_id.as_str() }, unsafe { key.as_str() })
        else {
            return FablexStatus::ErrInvalidArg;
        };
        let store = ctx.cosave.lock().unwrap_or_else(|e| e.into_inner());
        let view = match store.scoped(mod_str).and_then(|s| s.actor(actor_id)) {
            Ok(v) => v,
            Err(e) => return cosave_status(&e),
        };
        match view.get(key_str) {
            Ok(Some(bytes)) => unsafe { copy_bytes_two_call(bytes, out_buf, buf_cap, out_len) },
            Ok(None) => FablexStatus::ErrNotFound,
            Err(e) => cosave_status(&e),
        }
    })
}

pub(crate) unsafe extern "C" fn host_cosave_actor_set(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    actor_id: u64,
    key: FablexStr,
    value: FablexBytes,
) -> FablexStatus {
    catch_host_status(|| {
        let Some(ctx) = (unsafe { ctx_ref(host_ctx) }) else {
            return FablexStatus::ErrInvalidArg;
        };
        if let Err(st) = ctx.interop_state.check_frame_thread() {
            return st;
        }
        let (Ok(mod_str), Ok(key_str), Ok(bytes)) = (
            unsafe { mod_id.as_str() },
            unsafe { key.as_str() },
            unsafe { value.as_slice() },
        ) else {
            return FablexStatus::ErrInvalidArg;
        };
        let mut store = ctx.cosave.lock().unwrap_or_else(|e| e.into_inner());
        let result = store
            .scoped_mut(mod_str)
            .and_then(|mut s| s.actor(actor_id)?.set(key_str, bytes.to_vec()));
        match result {
            Ok(()) => FablexStatus::Ok,
            Err(e) => {
                if matches!(e, CoSaveError::ActorQuotaExceeded { .. }) {
                    warn!(mod_id = mod_str, code = "FX-W420", "{e}");
                }
                cosave_status(&e)
            }
        }
    })
}

pub(crate) unsafe extern "C" fn host_cosave_actor_delete(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    actor_id: u64,
    key: FablexStr,
) -> FablexStatus {
    catch_host_status(|| {
        let Some(ctx) = (unsafe { ctx_ref(host_ctx) }) else {
            return FablexStatus::ErrInvalidArg;
        };
        if let Err(st) = ctx.interop_state.check_frame_thread() {
            return st;
        }
        let (Ok(mod_str), Ok(key_str)) = (unsafe { mod_id.as_str() }, unsafe { key.as_str() })
        else {
            return FablexStatus::ErrInvalidArg;
        };
        let mut store = ctx.cosave.lock().unwrap_or_else(|e| e.into_inner());
        match store
            .scoped_mut(mod_str)
            .and_then(|mut s| s.actor(actor_id)?.delete(key_str))
        {
            Ok(true) => FablexStatus::Ok,
            Ok(false) => FablexStatus::ErrNotFound,
            Err(e) => cosave_status(&e),
        }
    })
}
