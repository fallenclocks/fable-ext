//! ABI 0.2 host functions for native plugins: interop (`provide_interface`,
//! `query_interface`, `call_interface`, `has_capability`) and per-actor co-saves.
//!
//! Native and Lua providers share the script host's [`InteropRegistry`](fablex_script::InteropRegistry); only JSON crosses
//! between mods. A native provider's `invoke_fn` runs on the calling thread.

#![allow(unsafe_code)]

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::ffi::{c_void, CString};
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;

use fablex_abi::{FablexBytes, FablexInterfaceInvokeFn, FablexStatus, FablexStr};
use fablex_script::{InteropError, InteropInvoker, ProviderKind, SupervisorState};
use fablex_sdk::CoSaveError;
use serde_json::Value as JsonValue;
use tracing::warn;

use crate::native_loader::{
    call_closure_seh_guarded, catch_host_bool, catch_host_ptr, catch_host_status,
    copy_bytes_two_call, NativeHostContext,
};

use crate::timing::{timed_native_call, NativeTimings};

/// First buffer offered to a native provider's `invoke_fn` (64 KiB).
const FIRST_RESULT_BUFFER: usize = 64 * 1024;
/// Largest result a native provider may return (16 MiB).
const MAX_RESULT_BYTES: usize = 16 * 1024 * 1024;
/// Maximum queued `run_on_frame_thread` tasks awaiting the next frame tick.
pub(crate) const MAX_QUEUED_FRAME_TASKS: usize = 4096;

/// One pending callback queued via `FablexHostApi::run_on_frame_thread`.
#[derive(Debug)]
pub(crate) struct QueuedFrameTask {
    pub mod_id: String,
    pub mod_id_c: CString,
    pub callback: unsafe extern "C" fn(*mut c_void),
    pub user_data: usize,
}

/// Tells whether a mod's native code may be called now. The host's callbacks into a plugin keep a
/// copy, because they can run while the plugin is suspended or its mod is off for this save.
#[derive(Debug, Default, Clone)]
pub(crate) struct NativeGate {
    /// Worst supervisor state per mod, see [`crate::NativePluginManager::supervisor_states_handle`].
    states: Arc<Mutex<BTreeMap<String, SupervisorState>>>,
    save_policy: Option<std::sync::Weak<fablex_script::ScriptHost>>,
}

impl NativeGate {
    pub(crate) fn states(&self) -> Arc<Mutex<BTreeMap<String, SupervisorState>>> {
        Arc::clone(&self.states)
    }

    pub(crate) fn save_disabled(&self, mod_id: &str) -> bool {
        self.save_policy.as_ref().is_some_and(|policy| {
            policy
                .upgrade()
                .is_none_or(|host| host.is_save_disabled(mod_id))
        })
    }

    pub(crate) fn may_run(&self, mod_id: &str) -> bool {
        let running = self
            .states
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(mod_id)
            .is_none_or(|state| *state == SupervisorState::Running);
        running && !self.save_disabled(mod_id)
    }
}

/// Per-context interop and thread-affinity state for native plugins.
#[derive(Debug, Default)]
pub struct NativeInteropState {
    gate: NativeGate,
    /// Optional explicit content registry override (tests without a `ScriptHost`).
    content_override: Mutex<Option<Arc<fablex_scene::ContentRegistry>>>,
    /// Active frame/callback thread allowed to invoke non-thread-safe `FablexHostApi` calls.
    pub(crate) owner_thread: Mutex<Option<ThreadId>>,
    /// The mod whose `fablex_plugin_entry` / `on_register` is running (`provide_interface`
    /// is allowed only then).
    pub(crate) loading_mod: Mutex<Option<String>>,
    /// Per caller mod: the last answer that did not fit the caller's buffer, keyed by the whole
    /// call, see [`Self::answer_once`]. Emptied each frame.
    pending: Mutex<BTreeMap<String, (String, Vec<u8>)>>,
    /// Tasks enqueued from any thread via `run_on_frame_thread`, drained on the frame thread.
    frame_tasks: Mutex<VecDeque<QueuedFrameTask>>,
    /// Mods that have been unloaded or quarantined and may no longer enqueue frame tasks.
    blocked_frame_mods: Mutex<HashSet<String>>,
    /// Time spent in each mod's native plugins (`#291`).
    timings: NativeTimings,
}

impl NativeInteropState {
    pub(crate) fn with_save_policy(host: &Arc<fablex_script::ScriptHost>) -> Self {
        Self {
            gate: NativeGate {
                save_policy: Some(Arc::downgrade(host)),
                ..NativeGate::default()
            },
            ..Self::default()
        }
    }

    pub(crate) fn gate(&self) -> &NativeGate {
        &self.gate
    }

    /// Copies the answer of `run` into the caller's buffer. When it does not fit, the same call
    /// (`key`) with a larger buffer gets the answer that is already there. A plugin often asks for
    /// the size first, and that must not give the player an item twice.
    ///
    /// # Safety
    /// `out_buf` and `out_len` are null or valid as in [`copy_bytes_two_call`].
    pub(crate) unsafe fn answer_once(
        &self,
        caller: &str,
        key: String,
        out_buf: *mut u8,
        buf_cap: usize,
        out_len: *mut usize,
        run: impl FnOnce() -> Result<Vec<u8>, FablexStatus>,
    ) -> FablexStatus {
        let kept = self.pending().remove(caller);
        let bytes = match kept {
            // Again too small a buffer is not that second call, but the same request made anew.
            Some((k, bytes)) if k == key && !out_buf.is_null() && buf_cap >= bytes.len() => bytes,
            _ => match run() {
                Ok(bytes) => bytes,
                Err(status) => return status,
            },
        };
        // SAFETY: the caller's promise.
        let status = unsafe { copy_bytes_two_call(&bytes, out_buf, buf_cap, out_len) };
        if status == FablexStatus::ErrBufferTooSmall {
            self.pending().insert(caller.to_owned(), (key, bytes));
        }
        status
    }

    /// Drops answers nobody came back for.
    pub(crate) fn forget_pending(&self) {
        self.pending().clear();
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, (String, Vec<u8>)>> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Sets an explicit content registry when no [`fablex_script::ScriptHost`] is attached.
    #[cfg(test)]
    pub(crate) fn with_content(self, content: Arc<fablex_scene::ContentRegistry>) -> Self {
        *self
            .content_override
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(content);
        self
    }

    /// Shared per-mod native timings (`#291`).
    pub(crate) fn timings(&self) -> NativeTimings {
        Arc::clone(&self.timings)
    }

    pub(crate) fn content(&self) -> Option<Arc<fablex_scene::ContentRegistry>> {
        if let Some(explicit) = self
            .content_override
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return Some(explicit);
        }
        self.gate
            .save_policy
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .and_then(|host| host.content())
    }

    pub(crate) fn enqueue_frame_task(
        &self,
        mod_id: &str,
        callback: unsafe extern "C" fn(*mut c_void),
        user_data: usize,
    ) -> FablexStatus {
        let Ok(mod_id_c) = CString::new(mod_id) else {
            return FablexStatus::ErrInvalidArg;
        };
        if self
            .blocked_frame_mods
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(mod_id)
        {
            return FablexStatus::ErrPermissionDenied;
        }
        let mut q = self.frame_tasks.lock().unwrap_or_else(|e| e.into_inner());
        // Counted per mod, so the tasks kept for a suspended mod do not use up another's room.
        if q.len() >= MAX_QUEUED_FRAME_TASKS
            && q.iter().filter(|task| task.mod_id == mod_id).count() >= MAX_QUEUED_FRAME_TASKS
        {
            return FablexStatus::ErrQuotaExceeded;
        }
        q.push_back(QueuedFrameTask {
            mod_id: mod_id.to_owned(),
            mod_id_c,
            callback,
            user_data,
        });
        FablexStatus::Ok
    }

    /// Takes the tasks that may run now. Those of a mod that is suspended or off for this save
    /// stay queued until it runs again.
    pub(crate) fn take_frame_tasks(&self) -> Vec<QueuedFrameTask> {
        let mut q = self.frame_tasks.lock().unwrap_or_else(|e| e.into_inner());
        let (ready, waiting): (Vec<_>, Vec<_>) = q
            .drain(..)
            .partition(|task| self.gate.may_run(&task.mod_id));
        q.extend(waiting);
        ready
    }

    pub(crate) fn block_and_drop_frame_tasks(&self, mod_id: &str) {
        self.blocked_frame_mods
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(mod_id.to_owned());
        let mut q = self.frame_tasks.lock().unwrap_or_else(|e| e.into_inner());
        q.retain(|task| task.mod_id != mod_id);
    }

    pub(crate) fn save_disabled(&self, mod_id: &str) -> bool {
        self.gate.save_disabled(mod_id)
    }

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

    /// [`Self::check_frame_thread`] for a call that changes something. A pipeline handler before
    /// `PostCommit` and a contract handler may only work out their answer, as in Lua.
    pub(crate) fn check_may_change(&self) -> Result<(), FablexStatus> {
        self.check_frame_thread()?;
        if fablex_bridge_api::is_in_pure_phase() {
            return Err(FablexStatus::ErrPermissionDenied);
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
        InteropError::Reentry { .. } | InteropError::TooDeep(_) | InteropError::WrongThread(_) => {
            FablexStatus::ErrConflict
        }
        InteropError::AlreadyProvided(_) => FablexStatus::ErrConflict,
        InteropError::NotLoading => FablexStatus::ErrPermissionDenied,
        InteropError::Handler { .. } => FablexStatus::ErrInternal,
    }
}

/// Wraps a native `invoke_fn` as a registry invoker (JSON in, JSON out) under SEH + breadcrumbs.
fn native_invoker(
    owner: String,
    mod_id_c: CString,
    timings: NativeTimings,
    gate: NativeGate,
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
) -> InteropInvoker {
    let failed = {
        let (owner, full) = (owner.clone(), full.clone());
        move |method: &str, message: String| {
            warn!(
                code = "FX-W111",
                mod_id = %owner,
                "interface '{full}' method '{method}' failed for a caller: {message}"
            );
            InteropError::Handler {
                name: full.clone(),
                method: method.to_owned(),
                message,
            }
        }
    };
    Arc::new(move |method: &str, args: &JsonValue| {
        if !gate.may_run(&owner) {
            return Err(InteropError::ProviderUnavailable(full.clone()));
        }
        let args_text = args.to_string();
        let mut cap = FIRST_RESULT_BUFFER;
        for _ in 0..2 {
            let mut buf = vec![0u8; cap];
            let mut out_len = 0usize;
            let buf_ptr = buf.as_mut_ptr();
            let buf_len = buf.len();
            let out_len_ptr: *mut usize = &mut out_len;
            // SAFETY: the provider registered `func`/`ctx` and keeps them valid until its
            // interfaces are detached (before its library unloads).
            let raw_rc = timed_native_call(
                &timings,
                &owner,
                || format!("interface {full}.{method}"),
                || {
                    call_closure_seh_guarded(&mod_id_c, c"interface_invoke", || unsafe {
                        func(
                            ctx as *mut c_void,
                            FablexStr::from_str(method),
                            FablexStr::from_str(&args_text),
                            buf_ptr,
                            buf_len,
                            out_len_ptr,
                        )
                        .as_i32()
                    })
                },
            );
            let status = FablexStatus::from_i32(raw_rc).unwrap_or(FablexStatus::ErrInternal);
            match status {
                FablexStatus::Ok if out_len <= buf.len() => {
                    buf.truncate(out_len);
                    if buf.is_empty() {
                        return Ok(JsonValue::Null);
                    }
                    return serde_json::from_slice(&buf).map_err(|e| {
                        failed(method, format!("provider returned invalid JSON: {e}"))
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
                    return Err(failed(method, format!("native provider returned {other}")));
                }
            }
        }
        Err(failed(
            method,
            "native provider kept asking for a larger buffer".to_owned(),
        ))
    })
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
        let Ok(mod_id_c) = CString::new(mod_str) else {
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
            mod_id_c,
            ctx.interop_state.timings(),
            ctx.interop_state.gate().clone(),
            full,
            func,
            invoke_ctx as usize,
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
        let key = format!("call\u{0}{name_str}\u{0}{req}\u{0}{method_str}\u{0}{args_str}");
        let run = || {
            let args: JsonValue = if args_str.trim().is_empty() {
                JsonValue::Null
            } else {
                serde_json::from_str(args_str).map_err(|_| FablexStatus::ErrInvalidArg)?
            };
            ctx.interop
                .call(
                    caller,
                    ProviderKind::Native,
                    name_str,
                    Some(req),
                    method_str,
                    &args,
                )
                .map(|value| value.to_string().into_bytes())
                .map_err(|e| status_for(&e))
        };
        // SAFETY: the caller's buffers, as the ABI requires.
        unsafe {
            ctx.interop_state
                .answer_once(caller, key, out_buf, buf_cap, out_len, run)
        }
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
        | CoSaveError::ModQuotaExceeded { .. }
        | CoSaveError::EntryLimitExceeded { .. }
        | CoSaveError::ValueTooLarge { .. } => FablexStatus::ErrQuotaExceeded,
        _ => FablexStatus::ErrInvalidArg,
    }
}

// Check the shared single-value cap before allocating a native caller's buffer.
pub(crate) fn cosave_value(bytes: &[u8]) -> Result<Vec<u8>, CoSaveError> {
    if bytes.len() > fablex_sdk::MAX_COSAVE_VALUE_BYTES {
        return Err(CoSaveError::ValueTooLarge {
            actual: bytes.len(),
            max: fablex_sdk::MAX_COSAVE_VALUE_BYTES,
        });
    }
    Ok(bytes.to_vec())
}

pub(crate) fn cosave_write_status(mod_id: &str, result: Result<(), CoSaveError>) -> FablexStatus {
    match result {
        Ok(()) => FablexStatus::Ok,
        Err(e) => {
            if matches!(
                e,
                CoSaveError::ActorQuotaExceeded { .. } | CoSaveError::ModQuotaExceeded { .. }
            ) {
                warn!(mod_id, code = "FX-W420", "{e}");
            }
            cosave_status(&e)
        }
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
        if let Err(st) = ctx.interop_state.check_may_change() {
            return st;
        }
        let (Ok(mod_str), Ok(key_str), Ok(bytes)) = (
            unsafe { mod_id.as_str() },
            unsafe { key.as_str() },
            unsafe { value.as_slice() },
        ) else {
            return FablexStatus::ErrInvalidArg;
        };
        if actor_id == 0 || fablex_sdk::validate_cosave_slug(key_str).is_err() {
            return FablexStatus::ErrInvalidArg;
        }
        if ctx.interop_state.save_disabled(mod_str) {
            return FablexStatus::ErrPermissionDenied;
        }
        let mut store = ctx.cosave.lock().unwrap_or_else(|e| e.into_inner());
        let result = store
            .scoped_mut(mod_str)
            .and_then(|mut s| s.actor(actor_id)?.set(key_str, cosave_value(bytes)?));
        drop(store);
        cosave_write_status(mod_str, result)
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
        if let Err(st) = ctx.interop_state.check_may_change() {
            return st;
        }
        let (Ok(mod_str), Ok(key_str)) = (unsafe { mod_id.as_str() }, unsafe { key.as_str() })
        else {
            return FablexStatus::ErrInvalidArg;
        };
        if actor_id == 0 || fablex_sdk::validate_cosave_slug(key_str).is_err() {
            return FablexStatus::ErrInvalidArg;
        }
        if ctx.interop_state.save_disabled(mod_str) {
            return FablexStatus::ErrPermissionDenied;
        }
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
