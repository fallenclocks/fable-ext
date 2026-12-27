//! Native wrappers for the ABI 0.2 interop functions: publish an interface, call one, read a
//! raw vtable, check capability flags.
//!
//! Interfaces are named `<provider mod_id>/<name>`; only JSON crosses between mods. A Rust
//! provider registers a closure taking `(method, args)` and returning a JSON result.

use core::ffi::c_void;
use std::sync::Mutex;

use fablex_abi::{FablexStatus, FablexStr};
use serde_json::Value as JsonValue;

use crate::error::SdkError;
use crate::ffi::{read_host_bytes, retain_callback, OwnedCallback};
use crate::host::HostApi;
use crate::link::CallbackSite;

/// Rust handler behind a native interface: `(method, args) -> result`.
///
/// Return `Err(FablexStatus::ErrNotFound)` for an unknown method; any other error status is
/// reported to the caller as a failed call.
pub type InterfaceHandler =
    Box<dyn Fn(&str, &JsonValue) -> Result<JsonValue, FablexStatus> + Send + Sync>;

struct InterfaceBox {
    site: CallbackSite,
    handler: InterfaceHandler,
    /// Result kept between the host's first call and its retry with a larger buffer, so the
    /// handler runs once per call.
    pending: Mutex<Option<(String, String, Vec<u8>)>>,
}

#[allow(unsafe_code)]
unsafe extern "C" fn interface_trampoline(
    ctx: *mut c_void,
    method: FablexStr,
    args_json: FablexStr,
    out_buf: *mut u8,
    buf_cap: usize,
    out_len: *mut usize,
) -> FablexStatus {
    if ctx.is_null() {
        return FablexStatus::ErrInvalidArg;
    }
    // SAFETY: `ctx` is the `InterfaceBox` registered with this trampoline, alive until unload.
    let boxed = unsafe { &*ctx.cast::<InterfaceBox>() };
    let answer = || {
        // SAFETY: the host passes valid UTF-8 slices alive for this call.
        let (Ok(method), Ok(args)) = (unsafe { method.as_str() }, unsafe { args_json.as_str() })
        else {
            return FablexStatus::ErrInvalidArg;
        };
        let mut pending = boxed.pending.lock().unwrap_or_else(|e| e.into_inner());
        let bytes = match pending.take() {
            Some((m, a, bytes)) if m == method && a == args => bytes,
            _ => {
                let parsed: JsonValue = if args.is_empty() {
                    JsonValue::Null
                } else {
                    match serde_json::from_str(args) {
                        Ok(v) => v,
                        Err(_) => return FablexStatus::ErrInvalidArg,
                    }
                };
                match (boxed.handler)(method, &parsed) {
                    Ok(v) => v.to_string().into_bytes(),
                    Err(status) => return status,
                }
            }
        };
        if !out_len.is_null() {
            // SAFETY: host-provided out pointer.
            unsafe { *out_len = bytes.len() };
        }
        if out_buf.is_null() || buf_cap < bytes.len() {
            *pending = Some((method.to_owned(), args.to_owned(), bytes));
            return FablexStatus::ErrBufferTooSmall;
        }
        // SAFETY: `out_buf` has room for `bytes.len()` bytes (checked above).
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), out_buf, bytes.len()) };
        FablexStatus::Ok
    };
    boxed.site.run(answer).unwrap_or(FablexStatus::ErrInternal)
}

fn missing(field: &'static str) -> SdkError {
    SdkError::MissingFunctionPointer {
        context: "FablexHostApi (ABI 0.2)",
        field,
    }
}

impl HostApi<'_> {
    /// Publishes interface `<bound mod_id>/<name>` at SemVer `version`, served by `handler`.
    ///
    /// Call from `on_register` (or `fablex_plugin_entry`): the host refuses it later. Lua and
    /// native mods then reach it with `fablex.interop.get("<mod_id>/<name>")` or
    /// [`Self::call_interface`]. List it in `manifest.json` `provides` so other mods can
    /// declare it in `requires_interfaces`.
    #[allow(unsafe_code)]
    pub fn provide_interface<F>(
        &self,
        name: &str,
        version: &str,
        handler: F,
    ) -> Result<(), SdkError>
    where
        F: Fn(&str, &JsonValue) -> Result<JsonValue, FablexStatus> + Send + Sync + 'static,
    {
        // SAFETY: a null raw vtable is always valid.
        unsafe { self.provide_interface_with_vtable(name, version, handler, core::ptr::null()) }
    }

    /// Like [`Self::provide_interface`], also publishing `raw_vtable` for native callers of
    /// [`Self::query_interface`].
    ///
    /// # Safety
    ///
    /// `raw_vtable` must stay valid until the plugin unloads, and its layout is a contract
    /// between you and your native callers.
    #[allow(unsafe_code)]
    pub unsafe fn provide_interface_with_vtable<F>(
        &self,
        name: &str,
        version: &str,
        handler: F,
        raw_vtable: *const c_void,
    ) -> Result<(), SdkError>
    where
        F: Fn(&str, &JsonValue) -> Result<JsonValue, FablexStatus> + Send + Sync + 'static,
    {
        let f = self
            .raw()
            .provide_interface
            .ok_or_else(|| missing("provide_interface"))?;
        let raw_box = Box::into_raw(Box::new(InterfaceBox {
            site: CallbackSite::new(self.link(), format!("the handler for interface '{name}'")),
            handler: Box::new(handler),
            pending: Mutex::new(None),
        }));
        // SAFETY: validated host vtable; strings live for the call; `raw_box` stays alive
        // until plugin unload (retained below).
        let status = unsafe {
            f(
                self.raw().host_ctx,
                FablexStr::from_str(self.mod_id().unwrap_or("")),
                FablexStr::from_str(name),
                FablexStr::from_str(version),
                Some(interface_trampoline),
                raw_box.cast::<c_void>(),
                raw_vtable,
            )
        };
        if status.is_ok() {
            // SAFETY: `raw_box` came from `Box::into_raw` and is dropped once, on unload.
            let owned = unsafe { OwnedCallback::from_raw_box(raw_box) };
            retain_callback(self.cleanup_sink(), owned);
            Ok(())
        } else {
            // SAFETY: the host did not keep `raw_box`.
            let _ = unsafe { Box::from_raw(raw_box) };
            Err(SdkError::HostStatus {
                operation: "provide_interface",
                status,
                code: status.as_i32(),
            })
        }
    }

    /// Calls `method` on interface `name` (`<mod_id>/<name>`) with JSON `args`.
    ///
    /// `version_req` is a SemVer requirement such as `">=1.2"` (`""` for any). Errors carry
    /// the host status: `ErrNotFound` (interface, method or provider gone), `ErrAbiMismatch`
    /// (version), `ErrConflict` (would re-enter a mod already handling a call; a plugin may call
    /// its own mod's scripts, but not while they are handling a call),
    /// `ErrInternal` (the provider failed).
    #[allow(unsafe_code)]
    pub fn call_interface(
        &self,
        name: &str,
        version_req: &str,
        method: &str,
        args: &JsonValue,
    ) -> Result<JsonValue, SdkError> {
        let f = self
            .raw()
            .call_interface
            .ok_or_else(|| missing("call_interface"))?;
        let args_text = args.to_string();
        let bytes = read_host_bytes("call_interface", false, |ptr, cap, out_len| {
            // SAFETY: validated host vtable; buffers and strings are valid for the call.
            unsafe {
                f(
                    self.raw().host_ctx,
                    FablexStr::from_str(self.mod_id().unwrap_or("")),
                    FablexStr::from_str(name),
                    FablexStr::from_str(version_req),
                    FablexStr::from_str(method),
                    FablexStr::from_str(&args_text),
                    ptr,
                    cap,
                    out_len,
                )
            }
        })?
        .unwrap_or_default();
        if bytes.is_empty() {
            return Ok(JsonValue::Null);
        }
        serde_json::from_slice(&bytes).map_err(|e| SdkError::InvalidArgument {
            context: "HostApi::call_interface",
            detail: format!("provider returned invalid JSON: {e}"),
        })
    }

    /// Returns the raw vtable a native provider published for `name`, or null when the
    /// interface is missing, does not satisfy `version_req`, or has none.
    #[allow(unsafe_code)]
    pub fn query_interface(
        &self,
        name: &str,
        version_req: &str,
    ) -> Result<*const c_void, SdkError> {
        let f = self
            .raw()
            .query_interface
            .ok_or_else(|| missing("query_interface"))?;
        // SAFETY: validated host vtable; strings live for the call.
        Ok(unsafe {
            f(
                self.raw().host_ctx,
                FablexStr::from_str(name),
                FablexStr::from_str(version_req),
            )
        })
    }

    /// Returns `true` when capability flag `name` (for example `bodies.assign`) is live.
    /// Returns `false` on a host without the function.
    #[allow(unsafe_code)]
    #[must_use]
    pub fn has_capability(&self, name: &str) -> bool {
        let Some(f) = self.raw().has_capability else {
            return false;
        };
        // SAFETY: validated host vtable; `name` lives for the call.
        unsafe { f(self.raw().host_ctx, FablexStr::from_str(name)) }
    }
}
