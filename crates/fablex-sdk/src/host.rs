//! Safe Rust wrapper around [`FablexHostApi`] and host-backed co-save access.

use core::ffi::c_void;
use std::fmt;
use std::path::PathBuf;
use std::sync::Mutex;

use fablex_abi::{
    is_abi_compatible, FablexBytes, FablexCallbackHandle, FablexEventCallbackFn, FablexHostApi,
    FablexLogLevel, FablexStatus, FablexStr, FABLEX_ABI_MAJOR, FABLEX_ABI_MINOR,
};
#[cfg(feature = "experimental-domains")]
use fablex_abi::{
    FABLEX_DOMAIN_CHARACTER, FABLEX_DOMAIN_COMBAT, FABLEX_DOMAIN_ECONOMY, FABLEX_DOMAIN_NPC_SOCIAL,
    FABLEX_DOMAIN_UI, FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1, FABLEX_DOMAIN_WORLD,
};
use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::config::{validate_mod_id, ConfigError};
use crate::cosave::{validate_cosave_slug, CoSaveError, MAX_COSAVE_VALUE_BYTES};
#[cfg(feature = "experimental-domains")]
use crate::domains::{
    CharacterDomainClient, CombatDomainClient, DomainQueries, EconomyDomainClient,
    NpcSocialDomainClient, UiDomainClient, WorldDomainClient,
};
use crate::error::SdkError;
#[cfg(feature = "experimental-domains")]
use crate::ffi::validate_v0_min_version;
use crate::ffi::{
    catch_void_ffi_panic, check_host_status, read_host_bytes, retain_callback,
    validate_prefix_vtable_copy, OwnedCallback,
};

type EventHandlerFn = Box<dyn Fn(&str, &str) + Send + Sync>;

struct EventCallbackBox {
    handler: EventHandlerFn,
}

struct FrameTaskBox {
    task: Box<dyn FnOnce() + Send>,
}

#[allow(unsafe_code)]
unsafe extern "C" fn frame_task_trampoline(user_data: *mut c_void) {
    if user_data.is_null() {
        return;
    }
    if !(user_data as usize).is_multiple_of(core::mem::align_of::<FrameTaskBox>()) {
        return;
    }
    catch_void_ffi_panic(|| {
        // SAFETY: `user_data` was created by `Box::into_raw(Box::new(FrameTaskBox { .. }))` in
        // `HostApi::run_on_frame_thread` and is invoked at most once by the host on the frame thread.
        let boxed = unsafe { Box::from_raw(user_data.cast::<FrameTaskBox>()) };
        (boxed.task)();
    });
}

#[allow(unsafe_code)]
unsafe extern "C" fn event_trampoline(
    user_data: *mut c_void,
    topic: FablexStr,
    json_payload: FablexStr,
) {
    if user_data.is_null() {
        return;
    }
    if !(user_data as usize).is_multiple_of(core::mem::align_of::<EventCallbackBox>()) {
        return;
    }
    catch_void_ffi_panic(|| {
        // SAFETY: `user_data` was boxed from `EventCallbackBox` and remains alive while subscribed.
        let cb = unsafe { &*user_data.cast::<EventCallbackBox>() };
        // SAFETY: Host guarantees `topic` and `json_payload` point to valid readable bytes for this call.
        let (Ok(topic_str), Ok(payload_str)) =
            (unsafe { topic.as_str() }, unsafe { json_payload.as_str() })
        else {
            return;
        };
        (cb.handler)(topic_str, payload_str);
    });
}

/// RAII handle for an event bus subscription created via [`HostApi::subscribe_event_scoped`].
///
/// Dropping this guard calls `FablexHostApi::unsubscribe_event` so the callback stops receiving
/// events before the plugin unloads.
pub struct EventSubscriptionGuard {
    host_ctx: *mut c_void,
    unsubscribe:
        Option<unsafe extern "C" fn(*mut c_void, FablexStr, FablexCallbackHandle) -> FablexStatus>,
    mod_id: std::sync::Arc<str>,
    handle: FablexCallbackHandle,
    armed: bool,
}

// SAFETY: Host context and function pointer remain valid until `on_unload`; `Drop` should run on
// the frame thread (off-thread `unsubscribe_event` fails safely with `ErrConflict`).
#[allow(unsafe_code)]
unsafe impl Send for EventSubscriptionGuard {}

impl fmt::Debug for EventSubscriptionGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventSubscriptionGuard")
            .field("mod_id", &self.mod_id)
            .field("handle", &self.handle)
            .field("armed", &self.armed)
            .finish()
    }
}

impl EventSubscriptionGuard {
    /// Returns the underlying subscription handle.
    #[must_use]
    pub const fn handle(&self) -> FablexCallbackHandle {
        self.handle
    }

    /// Consumes the guard without unsubscribing, returning the raw handle.
    #[must_use]
    pub fn disarm(mut self) -> FablexCallbackHandle {
        self.armed = false;
        self.handle
    }
}

impl Drop for EventSubscriptionGuard {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Some(f) = self.unsubscribe {
            // SAFETY: Validated host pointer and function pointer from `HostApi::subscribe_event_scoped`.
            let _ = unsafe {
                f(
                    self.host_ctx,
                    FablexStr::from_str(&self.mod_id),
                    self.handle,
                )
            };
        }
    }
}

/// Minimum base prefix size of [`FablexHostApi`] through `query_domain`.
pub const MIN_BASE_HOST_API_SIZE: usize = core::mem::offset_of!(FablexHostApi, query_domain)
    + core::mem::size_of::<Option<unsafe extern "C" fn(*mut c_void, u32, u32) -> *const c_void>>();

const REQUIRED_HOST_API_SIZE: usize = if FABLEX_ABI_MAJOR == 0 {
    core::mem::size_of::<FablexHostApi>()
} else {
    MIN_BASE_HOST_API_SIZE
};

/// A host handle a plugin may keep for as long as it is loaded (see [`HostApi::keep`]).
///
/// # Threading contract
///
/// `KeptHost` is `Send + Sync` so plugins may store it in global/plugin state across callbacks.
/// However, only [`KeptHost::log`], [`KeptHost::run_on_frame_thread`], and read-only queries
/// (`resolve_id`, `resolve_field`, `build_info_json`, `config_toml`, `has_capability`,
/// `query_interface`, `content_get_json`, `content_list_ids`, `contract_list_json`) may be called
/// from arbitrary worker or detour threads. Frame-thread-only operations (`emit_event`,
/// `subscribe_event`, `unsubscribe_event`, co-saves, hooks, leases, morphs, pipelines,
/// `contract_ask_json`, `actuate`) return `FablexStatus::ErrConflict` if invoked off the active
/// frame/callback thread.
pub struct KeptHost {
    raw: *const FablexHostApi,
    min_required_size: usize,
    mod_id: std::sync::Arc<str>,
}

// SAFETY: The `FablexHostApi` table and `host_ctx` remain alive and immutable until `on_unload`
// returns, and the host enforces thread-affinity checks (`ErrConflict`) on non-thread-safe entry
// points so off-thread calls never cause data races or UB.
#[allow(unsafe_code)]
unsafe impl Send for KeptHost {}
// SAFETY: As above; the vtable is immutable and non-thread-safe host operations fail closed.
#[allow(unsafe_code)]
unsafe impl Sync for KeptHost {}

impl fmt::Debug for KeptHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeptHost")
            .field("mod_id", &self.mod_id)
            .finish_non_exhaustive()
    }
}

impl KeptHost {
    /// A [`HostApi`] bound to this plugin's `mod_id`.
    ///
    /// Note: frame-thread-only operations on the returned [`HostApi`] will return
    /// `FablexStatus::ErrConflict` if called off FableExt's frame/callback thread.
    ///
    /// # Errors
    ///
    /// Fails only if the host table no longer validates, which a conforming host never causes.
    pub fn api(&self) -> Result<HostApi<'_>, SdkError> {
        // SAFETY: `raw` was validated when `keep` was called and the host keeps it valid and
        // unchanged until `on_unload` returns; the returned borrow cannot outlive `self`.
        #[allow(unsafe_code)]
        unsafe {
            HostApi::from_raw_with_min_size(self.raw, self.min_required_size)?
                .with_mod_id(&self.mod_id)
        }
    }

    /// Writes a log line attributed to this plugin (safe from any thread). Errors are ignored.
    pub fn log(&self, level: FablexLogLevel, msg: &str) {
        if let Ok(api) = self.api() {
            let _ = api.log(level, msg);
        }
    }

    /// Schedules `task` to execute once on FableExt's active frame thread during the next tick.
    ///
    /// Safe to call from any thread (including native detour and background worker threads).
    pub fn run_on_frame_thread<F>(&self, task: F) -> Result<(), SdkError>
    where
        F: FnOnce() + Send + 'static,
    {
        self.api()?.run_on_frame_thread(task)
    }
}

/// Safe Rust wrapper around a validated [`FablexHostApi`] vtable.
pub struct HostApi<'a> {
    raw_ptr: *const FablexHostApi,
    min_required_size: usize,
    raw: FablexHostApi,
    _lifetime: core::marker::PhantomData<&'a FablexHostApi>,
    mod_id: Option<&'a str>,
    cleanup_sink: Option<&'a Mutex<Vec<OwnedCallback>>>,
}

impl fmt::Debug for HostApi<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostApi")
            .field("struct_size", &self.raw.struct_size)
            .field("abi_major", &self.raw.abi_major)
            .field("abi_minor", &self.raw.abi_minor)
            .field("mod_id", &self.mod_id)
            .finish()
    }
}

impl<'a> HostApi<'a> {
    /// Validates a raw [`FablexHostApi`] pointer and constructs a safe [`HostApi`].
    ///
    /// Checks null, alignment, offset-0 `struct_size` (before forming `&FablexHostApi`),
    /// C ABI compatibility, and presence of all required host function pointers.
    ///
    /// # Safety
    ///
    /// If `raw` is non-null and properly aligned, at least its 4-byte `struct_size` header
    /// must be readable, and if `struct_size >= size_of::<FablexHostApi>()`, the full
    /// `FablexHostApi` and any vtables it returns must remain valid and immutable for `'a`.
    #[allow(unsafe_code)]
    pub unsafe fn from_raw(raw: *const FablexHostApi) -> Result<Self, SdkError> {
        // SAFETY: Caller upholds the `from_raw_with_min_size` preconditions for `'a`.
        unsafe { Self::from_raw_with_min_size(raw, REQUIRED_HOST_API_SIZE) }
    }

    /// Validates a raw [`FablexHostApi`] pointer requiring at least `min_required` bytes
    /// (`MIN_BASE_HOST_API_SIZE..=size_of::<FablexHostApi>()`), copying only the initialized
    /// prefix `min(raw.struct_size, size_of::<FablexHostApi>())` and zero-filling any newer
    /// optional fields (`None`) so forward-compatible `1.x` prefix tables never read out of bounds.
    ///
    /// # Safety
    ///
    /// If `raw` is non-null and properly aligned, at least its 4-byte `struct_size` header
    /// must be readable, and if `struct_size >= min_required`, at least
    /// `min(struct_size as usize, size_of::<FablexHostApi>())` bytes at `raw` must remain
    /// valid and initialized for `'a`.
    #[allow(unsafe_code)]
    pub unsafe fn from_raw_with_min_size(
        raw: *const FablexHostApi,
        min_required: usize,
    ) -> Result<Self, SdkError> {
        let clamped_min = min_required.clamp(
            MIN_BASE_HOST_API_SIZE,
            core::mem::size_of::<FablexHostApi>(),
        );
        // SAFETY: Caller upholds `validate_prefix_vtable_copy` preconditions.
        let (copied, _) =
            unsafe { validate_prefix_vtable_copy(raw, clamped_min, "FablexHostApi")? };

        if !is_abi_compatible(
            FABLEX_ABI_MAJOR,
            FABLEX_ABI_MINOR,
            copied.abi_major,
            copied.abi_minor,
        ) {
            return Err(SdkError::AbiMismatch {
                plugin_major: FABLEX_ABI_MAJOR,
                plugin_minor: FABLEX_ABI_MINOR,
                host_major: copied.abi_major,
                host_minor: copied.abi_minor,
            });
        }

        if copied.log.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "log",
            });
        }
        if copied.emit_event.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "emit_event",
            });
        }
        if copied.subscribe_event.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "subscribe_event",
            });
        }
        if copied.cosave_get.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "cosave_get",
            });
        }
        if copied.cosave_set.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "cosave_set",
            });
        }
        if copied.cosave_delete.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "cosave_delete",
            });
        }
        if copied.get_config_toml.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "get_config_toml",
            });
        }
        if copied.query_domain.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "query_domain",
            });
        }

        Ok(Self {
            raw_ptr: raw,
            min_required_size: clamped_min,
            raw: copied,
            _lifetime: core::marker::PhantomData,
            mod_id: None,
            cleanup_sink: None,
        })
    }

    /// Binds a validated `mod_id` to this [`HostApi`] handle for namespaced calls.
    pub fn with_mod_id(mut self, mod_id: &'a str) -> Result<Self, SdkError> {
        validate_mod_id(mod_id)?;
        self.mod_id = Some(mod_id);
        Ok(self)
    }

    /// Validates `raw` and binds `mod_id` in a single step.
    ///
    /// # Safety
    ///
    /// Caller must uphold the exact preconditions of [`Self::from_raw`].
    #[allow(unsafe_code)]
    pub unsafe fn from_raw_for_mod(
        raw: *const FablexHostApi,
        mod_id: &'a str,
    ) -> Result<Self, SdkError> {
        // SAFETY: Caller upholds the preconditions of `Self::from_raw`.
        unsafe { Self::from_raw(raw)? }.with_mod_id(mod_id)
    }

    pub(crate) fn with_cleanup_sink(mut self, sink: &'a Mutex<Vec<OwnedCallback>>) -> Self {
        self.cleanup_sink = Some(sink);
        self
    }

    /// Returns a `'static` handle to this host that a plugin can store and use from
    /// `on_world_ready`, `on_tick` and the other callbacks, which get no `HostApi` argument.
    ///
    /// The host keeps its API table valid until the plugin's `on_unload` returns, so the
    /// handle stays usable for the whole time the plugin is loaded. Event subscriptions are
    /// best made in `on_register`, where they are removed automatically on unload.
    ///
    /// # Errors
    ///
    /// Returns [`SdkError::InvalidArgument`] when this handle has no `mod_id` bound (the one
    /// passed to `on_register` always has).
    pub fn keep(&self) -> Result<KeptHost, SdkError> {
        let mod_id = self.mod_id.ok_or_else(|| SdkError::InvalidArgument {
            context: "HostApi::keep",
            detail: "no mod_id is bound to this host handle".to_owned(),
        })?;
        Ok(KeptHost {
            raw: self.raw_ptr,
            min_required_size: self.min_required_size,
            mod_id: mod_id.into(),
        })
    }

    /// Returns the host's reported `(abi_major, abi_minor)` version pair.
    #[must_use]
    pub fn abi_version(&self) -> (u32, u32) {
        (self.raw.abi_major, self.raw.abi_minor)
    }

    pub(crate) fn raw(&self) -> &FablexHostApi {
        &self.raw
    }

    pub(crate) fn cleanup_sink(&self) -> Option<&'a Mutex<Vec<OwnedCallback>>> {
        self.cleanup_sink
    }

    /// Returns the bound `mod_id`, if any.
    #[must_use]
    pub fn mod_id(&self) -> Option<&'a str> {
        self.mod_id
    }

    /// Emits a structured log line using the bound `mod_id` (or `""` if unbound).
    pub fn log(&self, level: FablexLogLevel, msg: &str) -> Result<(), SdkError> {
        self.log_raw(self.mod_id.unwrap_or(""), level, msg)
    }

    /// Emits a structured log line attributed to an explicit validated `mod_id`.
    pub fn log_for(&self, mod_id: &str, level: FablexLogLevel, msg: &str) -> Result<(), SdkError> {
        validate_mod_id(mod_id)?;
        self.log_raw(mod_id, level, msg)
    }

    #[allow(unsafe_code)]
    fn log_raw(&self, mod_id: &str, level: FablexLogLevel, msg: &str) -> Result<(), SdkError> {
        let Some(f) = self.raw.log else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "log",
            });
        };
        // SAFETY: VTable was validated on construction; borrowed `FablexStr` slices live for this call.
        let status = unsafe {
            f(
                self.raw.host_ctx,
                FablexStr::from_str(mod_id),
                level,
                FablexStr::from_str(msg),
            )
        };
        check_host_status("log", status)
    }

    /// Resolves a stable address-library ID (for example `player.apply_damage`) to an
    /// absolute address in the running game. Uses the bound `mod_id` for attribution.
    ///
    /// Returns [`SdkError::HostStatus`] with `ErrNotFound` when the ID is unknown or did
    /// not resolve on this game build.
    #[allow(unsafe_code)]
    pub fn resolve_id(&self, id: &str) -> Result<u64, SdkError> {
        let Some(f) = self.raw.resolve_id else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "resolve_id",
            });
        };
        let mut address = 0u64;
        // SAFETY: Validated host vtable; borrowed strings and `address` outlive the call.
        let status = unsafe {
            f(
                self.raw.host_ctx,
                FablexStr::from_str(self.mod_id.unwrap_or("")),
                FablexStr::from_str(id),
                &mut address,
            )
        };
        check_host_status("resolve_id", status)?;
        Ok(address)
    }

    /// Resolves a `field_offset` ID (for example `character.health`) to the field's offset
    /// and type on the running build. Declare the ID in `requires_ids` so the mod is
    /// disabled cleanly (`FX-E304`) on a build where it does not resolve.
    ///
    /// Returns [`SdkError::HostStatus`] with `ErrNotFound` when the ID is unknown, is not a
    /// field, or did not resolve on this game build.
    #[allow(unsafe_code)]
    pub fn resolve_field(&self, id: &'static str) -> Result<crate::FieldOffset, SdkError> {
        let Some(f) = self.raw.resolve_field else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "resolve_field",
            });
        };
        let mut offset = 0u32;
        let mut value_type = 0u32;
        // SAFETY: Validated host vtable; borrowed strings and outputs outlive the call.
        let status = unsafe {
            f(
                self.raw.host_ctx,
                FablexStr::from_str(self.mod_id.unwrap_or("")),
                FablexStr::from_str(id),
                &mut offset,
                &mut value_type,
            )
        };
        check_host_status("resolve_field", status)?;
        Ok(crate::FieldOffset {
            id,
            offset,
            value_type,
        })
    }

    /// Returns the running game build as JSON text (`steam_build_id`, `exe_version`,
    /// `exe_sha256`, `table_version`, `known_build`, ...).
    #[allow(unsafe_code)]
    pub fn build_info_json(&self) -> Result<String, SdkError> {
        let Some(f) = self.raw.get_build_info else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "get_build_info",
            });
        };
        let bytes = read_host_bytes("get_build_info", false, |ptr, cap, out_len| {
            // SAFETY: Validated host vtable function pointer; `ptr`/`cap`/`out_len` are valid.
            unsafe { f(self.raw.host_ctx, ptr, cap, out_len) }
        })?
        .unwrap_or_default();
        String::from_utf8(bytes).map_err(|source| SdkError::InvalidUtf8 {
            operation: "get_build_info",
            source,
        })
    }

    /// Installs a host-owned detour on `target`, returning `(original, handle)`.
    ///
    /// Call `original` (cast to the target's exact signature) to run the game's own
    /// code. A target already hooked by another mod returns `ErrConflict`.
    ///
    /// # Safety
    ///
    /// `target` must be the start of a function (from [`Self::resolve_id`]) and
    /// `detour` must be an `extern "C"` function with exactly the same signature and
    /// calling convention, valid until [`Self::hook_remove`] or plugin unload.
    #[allow(unsafe_code)]
    pub unsafe fn hook_install(
        &self,
        target: u64,
        detour: *const core::ffi::c_void,
    ) -> Result<(*const core::ffi::c_void, u64), SdkError> {
        let Some(f) = self.raw.hook_install else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "hook_install",
            });
        };
        let mut original: *const core::ffi::c_void = core::ptr::null();
        let mut handle = 0u64;
        // SAFETY: Caller upholds the detour contract; out-pointers are valid locals.
        let status = unsafe {
            f(
                self.raw.host_ctx,
                FablexStr::from_str(self.mod_id.unwrap_or("")),
                target,
                detour,
                &mut original,
                &mut handle,
            )
        };
        check_host_status("hook_install", status)?;
        Ok((original, handle))
    }

    /// Removes a detour this mod installed with [`Self::hook_install`].
    #[allow(unsafe_code)]
    pub fn hook_remove(&self, handle: u64) -> Result<(), SdkError> {
        let Some(f) = self.raw.hook_remove else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "hook_remove",
            });
        };
        // SAFETY: Validated host vtable; borrowed `mod_id` outlives the call.
        let status = unsafe {
            f(
                self.raw.host_ctx,
                FablexStr::from_str(self.mod_id.unwrap_or("")),
                handle,
            )
        };
        check_host_status("hook_remove", status)
    }

    /// Publishes a JSON-serialized event onto the inter-mod event bus.
    pub fn emit_event<T: Serialize>(&self, topic: &str, payload: &T) -> Result<(), SdkError> {
        self.emit_event_raw(self.mod_id.unwrap_or(""), topic, payload)
    }

    /// Publishes a JSON-serialized event attributed to an explicit validated `mod_id`.
    pub fn emit_event_for<T: Serialize>(
        &self,
        mod_id: &str,
        topic: &str,
        payload: &T,
    ) -> Result<(), SdkError> {
        validate_mod_id(mod_id)?;
        self.emit_event_raw(mod_id, topic, payload)
    }

    #[allow(unsafe_code)]
    fn emit_event_raw<T: Serialize>(
        &self,
        mod_id: &str,
        topic: &str,
        payload: &T,
    ) -> Result<(), SdkError> {
        if topic.is_empty() {
            return Err(SdkError::InvalidArgument {
                context: "HostApi::emit_event",
                detail: "topic must not be empty".to_owned(),
            });
        }
        let json = serde_json::to_string(payload).map_err(|source| SdkError::Json {
            operation: "emit_event",
            source,
        })?;
        let Some(f) = self.raw.emit_event else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "emit_event",
            });
        };
        // SAFETY: VTable was validated; `mod_id`, `topic`, and `json` remain live for this call.
        let status = unsafe {
            f(
                self.raw.host_ctx,
                FablexStr::from_str(mod_id),
                FablexStr::from_str(topic),
                FablexStr::from_str(&json),
            )
        };
        check_host_status("emit_event", status)
    }

    /// Subscribes a Rust closure to an inter-mod event bus topic.
    ///
    /// Panics inside `handler` are caught at the C ABI trampoline boundary. When called
    /// inside a [`crate::FablexPlugin::on_register`] lifecycle hook, closure storage is
    /// reclaimed automatically during `on_unload`.
    pub fn subscribe_event<F>(
        &self,
        topic: &str,
        handler: F,
    ) -> Result<FablexCallbackHandle, SdkError>
    where
        F: Fn(&str, &str) + Send + Sync + 'static,
    {
        self.subscribe_event_raw_box(self.mod_id.unwrap_or(""), topic, Box::new(handler))
    }

    /// Subscribes a Rust closure attributed to an explicit validated `mod_id`.
    pub fn subscribe_event_for<F>(
        &self,
        mod_id: &str,
        topic: &str,
        handler: F,
    ) -> Result<FablexCallbackHandle, SdkError>
    where
        F: Fn(&str, &str) + Send + Sync + 'static,
    {
        validate_mod_id(mod_id)?;
        self.subscribe_event_raw_box(mod_id, topic, Box::new(handler))
    }

    #[allow(unsafe_code)]
    fn subscribe_event_raw_box(
        &self,
        mod_id: &str,
        topic: &str,
        handler: EventHandlerFn,
    ) -> Result<FablexCallbackHandle, SdkError> {
        if topic.is_empty() {
            return Err(SdkError::InvalidArgument {
                context: "HostApi::subscribe_event",
                detail: "topic must not be empty".to_owned(),
            });
        }
        let Some(f) = self.raw.subscribe_event else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "subscribe_event",
            });
        };

        let raw_box = Box::into_raw(Box::new(EventCallbackBox { handler }));
        let mut handle = FablexCallbackHandle::INVALID;
        // SAFETY: VTable was validated; `raw_box` is valid while subscribed and `handle` is stack-allocated.
        let status = unsafe {
            f(
                self.raw.host_ctx,
                FablexStr::from_str(mod_id),
                FablexStr::from_str(topic),
                Some(event_trampoline),
                raw_box.cast::<c_void>(),
                &mut handle,
            )
        };
        if status.is_ok() {
            // SAFETY: `raw_box` originated from `Box::into_raw` and is retained until plugin unload.
            let owned = unsafe { OwnedCallback::from_raw_box(raw_box) };
            retain_callback(self.cleanup_sink, owned);
            Ok(handle)
        } else {
            // SAFETY: Subscription failed; reclaim `raw_box` immediately to avoid leaking.
            let _ = unsafe { Box::from_raw(raw_box) };
            Err(SdkError::HostStatus {
                operation: "subscribe_event",
                status,
                code: status.as_i32(),
            })
        }
    }

    /// Low-level C callback passthrough for `subscribe_event`.
    ///
    /// # Safety
    ///
    /// `callback` and `user_data` must remain valid for as long as the host retains the
    /// subscription.
    #[allow(unsafe_code)]
    pub unsafe fn subscribe_event_raw(
        &self,
        topic: &str,
        callback: FablexEventCallbackFn,
        user_data: *mut c_void,
    ) -> Result<FablexCallbackHandle, SdkError> {
        if topic.is_empty() {
            return Err(SdkError::InvalidArgument {
                context: "HostApi::subscribe_event_raw",
                detail: "topic must not be empty".to_owned(),
            });
        }
        let Some(f) = self.raw.subscribe_event else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "subscribe_event",
            });
        };
        let mut handle = FablexCallbackHandle::INVALID;
        // SAFETY: Caller guarantees `callback`/`user_data` validity; `handle` is stack storage.
        let status = unsafe {
            f(
                self.raw.host_ctx,
                FablexStr::from_str(self.mod_id.unwrap_or("")),
                FablexStr::from_str(topic),
                callback,
                user_data,
                &mut handle,
            )
        };
        check_host_status("subscribe_event", status)?;
        Ok(handle)
    }

    /// Invokes a named actuator (`AdjustGold`, `SpawnItem`, `ModifyStat`, `SetNpcAttitude`,
    /// `ShowToast`, `PlayStockEmote`, `SetWorldFlag`, `RegisterInteractPrompt`) through the
    /// host's single actuator door (`F-75`), returning the UTF-8 JSON `ActuatorOutcome`.
    #[allow(unsafe_code)]
    pub fn actuate(&self, name: &str, args_json: &str) -> Result<String, SdkError> {
        let Some(mod_id) = self.mod_id else {
            return Err(SdkError::InvalidArgument {
                context: "HostApi::actuate",
                detail: "HostApi has no bound mod_id; use with_mod_id()".to_owned(),
            });
        };
        if name.trim().is_empty() {
            return Err(SdkError::InvalidArgument {
                context: "HostApi::actuate",
                detail: "actuator name must not be empty".to_owned(),
            });
        }
        let Some(f) = self.raw.actuate else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "actuate",
            });
        };
        let bytes = read_host_bytes("actuate", false, |buf_ptr, buf_cap, out_len| {
            // SAFETY: Validated host vtable; slices and `out_len` are valid for the call.
            unsafe {
                f(
                    self.raw.host_ctx,
                    FablexStr::from_str(mod_id),
                    FablexStr::from_str(name),
                    FablexStr::from_str(args_json),
                    buf_ptr,
                    buf_cap,
                    out_len,
                )
            }
        })?
        .unwrap_or_default();
        String::from_utf8(bytes).map_err(|source| SdkError::InvalidUtf8 {
            operation: "actuate",
            source,
        })
    }

    /// Cancels an event bus subscription previously registered by this mod.
    ///
    /// Returns `Ok(true)` if removed or `Ok(false)` if no matching subscription was found.
    #[allow(unsafe_code)]
    pub fn unsubscribe_event(&self, handle: FablexCallbackHandle) -> Result<bool, SdkError> {
        let Some(f) = self.raw.unsubscribe_event else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "unsubscribe_event",
            });
        };
        // SAFETY: Validated host vtable; borrowed `mod_id` outlives the call.
        let status = unsafe {
            f(
                self.raw.host_ctx,
                FablexStr::from_str(self.mod_id.unwrap_or("")),
                handle,
            )
        };
        match status {
            FablexStatus::Ok => Ok(true),
            FablexStatus::ErrNotFound => Ok(false),
            other => Err(SdkError::HostStatus {
                operation: "unsubscribe_event",
                status: other,
                code: other.as_i32(),
            }),
        }
    }

    /// Subscribes a Rust closure to `topic` and returns an RAII [`EventSubscriptionGuard`]
    /// that calls `unsubscribe_event` when dropped.
    pub fn subscribe_event_scoped<F>(
        &self,
        topic: &str,
        handler: F,
    ) -> Result<EventSubscriptionGuard, SdkError>
    where
        F: Fn(&str, &str) + Send + Sync + 'static,
    {
        let handle = self.subscribe_event(topic, handler)?;
        Ok(EventSubscriptionGuard {
            host_ctx: self.raw.host_ctx,
            unsubscribe: self.raw.unsubscribe_event,
            mod_id: std::sync::Arc::from(self.mod_id.unwrap_or("")),
            handle,
            armed: true,
        })
    }

    /// Schedules `task` to run once on FableExt's active frame thread on the next tick (`#292`).
    ///
    /// Safe to call from detour or worker threads. Panics inside `task` are caught at the FFI
    /// boundary.
    #[allow(unsafe_code)]
    pub fn run_on_frame_thread<F>(&self, task: F) -> Result<(), SdkError>
    where
        F: FnOnce() + Send + 'static,
    {
        let Some(f) = self.raw.run_on_frame_thread else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "run_on_frame_thread",
            });
        };
        let raw_box = Box::into_raw(Box::new(FrameTaskBox {
            task: Box::new(task),
        }));
        // SAFETY: Validated host vtable; `raw_box` is owned by the host until `frame_task_trampoline`
        // runs (or reclaimed immediately below if queueing fails).
        let status = unsafe {
            f(
                self.raw.host_ctx,
                FablexStr::from_str(self.mod_id.unwrap_or("")),
                Some(frame_task_trampoline),
                raw_box.cast::<c_void>(),
            )
        };
        if status.is_ok() {
            Ok(())
        } else {
            // SAFETY: Queueing failed so the host will never invoke `frame_task_trampoline`.
            let _ = unsafe { Box::from_raw(raw_box) };
            Err(SdkError::HostStatus {
                operation: "run_on_frame_thread",
                status,
                code: status.as_i32(),
            })
        }
    }

    /// Reads one content record declared in `content/*.json` as UTF-8 JSON (`#225`), or
    /// `Ok(None)` if no content record has `id`. Thread-safe read-only query.
    #[allow(unsafe_code)]
    pub fn content_get_json(&self, id: &str) -> Result<Option<String>, SdkError> {
        let Some(f) = self.raw.content_get else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "content_get",
            });
        };
        let bytes = read_host_bytes("content_get", true, |buf_ptr, buf_cap, out_len| {
            // SAFETY: Validated host vtable; slices and `out_len` are valid for the call.
            unsafe {
                f(
                    self.raw.host_ctx,
                    FablexStr::from_str(id),
                    buf_ptr,
                    buf_cap,
                    out_len,
                )
            }
        })?;
        bytes
            .map(|b| {
                String::from_utf8(b).map_err(|source| SdkError::InvalidUtf8 {
                    operation: "content_get",
                    source,
                })
            })
            .transpose()
    }

    /// Lists content record IDs matching optional `kind`, `mod_id`, and `ext` filters (`#225`).
    /// Thread-safe read-only query.
    #[allow(unsafe_code)]
    pub fn content_list_ids(
        &self,
        kind: Option<&str>,
        mod_id: Option<&str>,
        ext: Option<&str>,
    ) -> Result<Vec<String>, SdkError> {
        let Some(f) = self.raw.content_list else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "content_list",
            });
        };
        let mut filter = serde_json::Map::new();
        if let Some(k) = kind {
            filter.insert("kind".to_owned(), serde_json::Value::String(k.to_owned()));
        }
        if let Some(m) = mod_id {
            filter.insert("mod".to_owned(), serde_json::Value::String(m.to_owned()));
        }
        if let Some(e) = ext {
            filter.insert("ext".to_owned(), serde_json::Value::String(e.to_owned()));
        }
        let filter_json = if filter.is_empty() {
            String::new()
        } else {
            serde_json::Value::Object(filter).to_string()
        };
        let bytes = read_host_bytes("content_list", false, |buf_ptr, buf_cap, out_len| {
            // SAFETY: Validated host vtable; slices and `out_len` are valid for the call.
            unsafe {
                f(
                    self.raw.host_ctx,
                    FablexStr::from_str(&filter_json),
                    buf_ptr,
                    buf_cap,
                    out_len,
                )
            }
        })?
        .unwrap_or_default();
        serde_json::from_slice(&bytes).map_err(|source| SdkError::Json {
            operation: "content_list",
            source,
        })
    }

    /// Queries a shared multi-provider contract (`#225`) and returns the gathered UTF-8 JSON
    /// value. Must be called on the active frame thread.
    #[allow(unsafe_code)]
    pub fn contract_ask_json(
        &self,
        name: &str,
        query_json: &str,
        default_gather: Option<&str>,
    ) -> Result<String, SdkError> {
        let Some(f) = self.raw.contract_ask else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "contract_ask",
            });
        };
        let bytes = read_host_bytes("contract_ask", false, |buf_ptr, buf_cap, out_len| {
            // SAFETY: Validated host vtable; slices and `out_len` are valid for the call.
            unsafe {
                f(
                    self.raw.host_ctx,
                    FablexStr::from_str(self.mod_id.unwrap_or("")),
                    FablexStr::from_str(name),
                    FablexStr::from_str(query_json),
                    FablexStr::from_str(default_gather.unwrap_or("")),
                    buf_ptr,
                    buf_cap,
                    out_len,
                )
            }
        })?
        .unwrap_or_default();
        String::from_utf8(bytes).map_err(|source| SdkError::InvalidUtf8 {
            operation: "contract_ask",
            source,
        })
    }

    /// Lists active shared contracts as UTF-8 JSON (`[{"name","gather","providers"}]`) (`#225`).
    /// Thread-safe read-only query.
    #[allow(unsafe_code)]
    pub fn contract_list_json(&self) -> Result<String, SdkError> {
        let Some(f) = self.raw.contract_list else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "contract_list",
            });
        };
        let bytes = read_host_bytes("contract_list", false, |buf_ptr, buf_cap, out_len| {
            // SAFETY: Validated host vtable; `out_len` is valid for the call.
            unsafe { f(self.raw.host_ctx, buf_ptr, buf_cap, out_len) }
        })?
        .unwrap_or_default();
        String::from_utf8(bytes).map_err(|source| SdkError::InvalidUtf8 {
            operation: "contract_list",
            source,
        })
    }

    /// Returns a host-backed co-save handle scoped to the bound `mod_id`.
    ///
    /// Returns [`SdkError::InvalidArgument`] if no `mod_id` is bound to this [`HostApi`].
    pub fn cosave(&self) -> Result<HostCoSave<'a>, SdkError> {
        let Some(mod_id) = self.mod_id else {
            return Err(SdkError::InvalidArgument {
                context: "HostApi::cosave",
                detail: "HostApi has no bound mod_id; use with_mod_id() or cosave_for()".to_owned(),
            });
        };
        Ok(HostCoSave {
            raw: self.raw,
            _lifetime: core::marker::PhantomData,
            mod_id,
        })
    }

    /// Returns a host-backed co-save handle scoped to an explicit validated `mod_id`.
    pub fn cosave_for(&self, mod_id: &'a str) -> Result<HostCoSave<'a>, SdkError> {
        validate_mod_id(mod_id)?;
        Ok(HostCoSave {
            raw: self.raw,
            _lifetime: core::marker::PhantomData,
            mod_id,
        })
    }

    /// Reads the merged effective TOML configuration text for the bound `mod_id`.
    pub fn config_toml(&self) -> Result<String, SdkError> {
        let Some(mod_id) = self.mod_id else {
            return Err(SdkError::InvalidArgument {
                context: "HostApi::config_toml",
                detail: "HostApi has no bound mod_id; use with_mod_id() or config_toml_for()"
                    .to_owned(),
            });
        };
        self.config_toml_for(mod_id)
    }

    /// Reads the merged effective TOML configuration text for an explicit validated `mod_id`.
    #[allow(unsafe_code)]
    pub fn config_toml_for(&self, mod_id: &str) -> Result<String, SdkError> {
        validate_mod_id(mod_id)?;
        let Some(f) = self.raw.get_config_toml else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "get_config_toml",
            });
        };
        let bytes = read_host_bytes("get_config_toml", false, |ptr, cap, out_len| {
            // SAFETY: Validated host vtable function pointer; `ptr`/`cap`/`out_len` are valid.
            unsafe {
                f(
                    self.raw.host_ctx,
                    FablexStr::from_str(mod_id),
                    ptr,
                    cap,
                    out_len,
                )
            }
        })?
        .unwrap_or_default();

        String::from_utf8(bytes).map_err(|source| SdkError::InvalidUtf8 {
            operation: "get_config_toml",
            source,
        })
    }

    /// Reads and deserializes the merged effective TOML configuration for the bound `mod_id`.
    pub fn config<T: DeserializeOwned>(&self) -> Result<T, SdkError> {
        let raw_toml = self.config_toml()?;
        toml::from_str(&raw_toml).map_err(|source| {
            SdkError::Config(ConfigError::Parse {
                path: PathBuf::from("<host_config_toml>"),
                source: Box::new(source),
            })
        })
    }
}

/// Parked RPG domain queries (`experimental-domains` feature).
///
/// The six game-side domains (character, ui, economy, npc_social, combat, world) are not part
/// of the launch surface: the in-game host answers every query with `NULL` until a domain is
/// implemented and verified against the real game. The shapes are kept so the work can resume
/// after launch.
#[cfg(feature = "experimental-domains")]
impl<'a> HostApi<'a> {
    #[allow(unsafe_code)]
    fn raw_query_domain(
        &self,
        domain_id: u32,
        min_version: u32,
    ) -> Result<*const c_void, SdkError> {
        let Some(f) = self.raw.query_domain else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "query_domain",
            });
        };
        // SAFETY: Validated host vtable function pointer and opaque context.
        Ok(unsafe { f(self.raw.host_ctx, domain_id, min_version) })
    }

    /// Queries and validates all six `0.x-experimental` RPG domains (`version 0.1`),
    /// failing closed to `None` when a domain is unavailable or returns an invalid vtable.
    #[must_use]
    pub fn domains(&self) -> DomainQueries<'a> {
        let v0 = FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1;
        DomainQueries {
            character: self.try_query_character(v0).ok().flatten(),
            ui: self.try_query_ui(v0).ok().flatten(),
            economy: self.try_query_economy(v0).ok().flatten(),
            npc_social: self.try_query_npc_social(v0).ok().flatten(),
            combat: self.try_query_combat(v0).ok().flatten(),
            world: self.try_query_world(v0).ok().flatten(),
        }
    }

    /// Fallibly queries and strictly validates the `0.x-experimental` Character domain.
    ///
    /// Rejects `min_version` with major `!= 0` before querying the host and clamps `0.0` to `0.1`.
    #[allow(unsafe_code)]
    pub fn try_query_character(
        &self,
        min_version: u32,
    ) -> Result<Option<CharacterDomainClient<'a>>, SdkError> {
        let effective_min = validate_v0_min_version("character", min_version)?;
        let ptr = self.raw_query_domain(FABLEX_DOMAIN_CHARACTER, effective_min)?;
        // SAFETY: Host guarantees returned non-null vtables remain valid for `'a`.
        unsafe { CharacterDomainClient::from_raw(ptr, effective_min) }
    }

    /// Fallibly queries and strictly validates the `0.x-experimental` UI domain.
    ///
    /// Rejects `min_version` with major `!= 0` before querying the host and clamps `0.0` to `0.1`.
    #[allow(unsafe_code)]
    pub fn try_query_ui(&self, min_version: u32) -> Result<Option<UiDomainClient<'a>>, SdkError> {
        let effective_min = validate_v0_min_version("ui", min_version)?;
        let ptr = self.raw_query_domain(FABLEX_DOMAIN_UI, effective_min)?;
        // SAFETY: Host guarantees returned non-null vtables remain valid for `'a`.
        unsafe { UiDomainClient::from_raw(ptr, effective_min, self.cleanup_sink) }
    }

    /// Fallibly queries and strictly validates the `0.x-experimental` Economy domain.
    ///
    /// Rejects `min_version` with major `!= 0` before querying the host and clamps `0.0` to `0.1`.
    #[allow(unsafe_code)]
    pub fn try_query_economy(
        &self,
        min_version: u32,
    ) -> Result<Option<EconomyDomainClient<'a>>, SdkError> {
        let effective_min = validate_v0_min_version("economy", min_version)?;
        let ptr = self.raw_query_domain(FABLEX_DOMAIN_ECONOMY, effective_min)?;
        // SAFETY: Host guarantees returned non-null vtables remain valid for `'a`.
        unsafe { EconomyDomainClient::from_raw(ptr, effective_min, self.cleanup_sink) }
    }

    /// Fallibly queries and strictly validates the `0.x-experimental` NPC Social domain.
    ///
    /// Rejects `min_version` with major `!= 0` before querying the host and clamps `0.0` to `0.1`.
    #[allow(unsafe_code)]
    pub fn try_query_npc_social(
        &self,
        min_version: u32,
    ) -> Result<Option<NpcSocialDomainClient<'a>>, SdkError> {
        let effective_min = validate_v0_min_version("npc_social", min_version)?;
        let ptr = self.raw_query_domain(FABLEX_DOMAIN_NPC_SOCIAL, effective_min)?;
        // SAFETY: Host guarantees returned non-null vtables remain valid for `'a`.
        unsafe { NpcSocialDomainClient::from_raw(ptr, effective_min, self.cleanup_sink) }
    }

    /// Fallibly queries and strictly validates the `0.x-experimental` Combat domain.
    ///
    /// Rejects `min_version` with major `!= 0` before querying the host and clamps `0.0` to `0.1`.
    #[allow(unsafe_code)]
    pub fn try_query_combat(
        &self,
        min_version: u32,
    ) -> Result<Option<CombatDomainClient<'a>>, SdkError> {
        let effective_min = validate_v0_min_version("combat", min_version)?;
        let ptr = self.raw_query_domain(FABLEX_DOMAIN_COMBAT, effective_min)?;
        // SAFETY: Host guarantees returned non-null vtables remain valid for `'a`.
        unsafe { CombatDomainClient::from_raw(ptr, effective_min, self.cleanup_sink) }
    }

    /// Fallibly queries and strictly validates the `0.x-experimental` World domain.
    ///
    /// Rejects `min_version` with major `!= 0` before querying the host and clamps `0.0` to `0.1`.
    #[allow(unsafe_code)]
    pub fn try_query_world(
        &self,
        min_version: u32,
    ) -> Result<Option<WorldDomainClient<'a>>, SdkError> {
        let effective_min = validate_v0_min_version("world", min_version)?;
        let ptr = self.raw_query_domain(FABLEX_DOMAIN_WORLD, effective_min)?;
        // SAFETY: Host guarantees returned non-null vtables remain valid for `'a`.
        unsafe { WorldDomainClient::from_raw(ptr, effective_min, self.cleanup_sink) }
    }
}

/// Safe host-backed co-save handle scoped strictly to a single validated `mod_id`.
pub struct HostCoSave<'a> {
    raw: FablexHostApi,
    _lifetime: core::marker::PhantomData<&'a FablexHostApi>,
    mod_id: &'a str,
}

impl fmt::Debug for HostCoSave<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostCoSave")
            .field("mod_id", &self.mod_id)
            .finish()
    }
}

impl<'a> HostCoSave<'a> {
    /// Returns the `mod_id` namespace bound to this co-save handle.
    #[must_use]
    pub fn mod_id(&self) -> &'a str {
        self.mod_id
    }

    /// Per-actor data for `actor_id` (a persistent actor ID, never `0`) (ABI 0.2).
    pub fn actor(&self, actor_id: u64) -> Result<HostActorCoSave<'a>, SdkError> {
        if actor_id == 0 {
            return Err(SdkError::CoSave(CoSaveError::InvalidActor));
        }
        Ok(HostActorCoSave {
            raw: self.raw,
            _lifetime: core::marker::PhantomData,
            mod_id: self.mod_id,
            actor_id,
        })
    }

    /// Reads a mod-local co-save entry (`slug` must not contain `:` or invalid chars).
    #[allow(unsafe_code)]
    pub fn get(&self, slug: &str) -> Result<Option<Vec<u8>>, SdkError> {
        validate_cosave_slug(slug)?;
        let Some(f) = self.raw.cosave_get else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "cosave_get",
            });
        };
        read_host_bytes("cosave_get", true, |ptr, cap, out_len| {
            // SAFETY: Validated host vtable function pointer; slices and out pointer are valid.
            unsafe {
                f(
                    self.raw.host_ctx,
                    FablexStr::from_str(self.mod_id),
                    FablexStr::from_str(slug),
                    ptr,
                    cap,
                    out_len,
                )
            }
        })
    }

    /// Writes a mod-local co-save entry, validating slug syntax and value size caps.
    #[allow(unsafe_code)]
    pub fn set(&self, slug: &str, value: &[u8]) -> Result<(), SdkError> {
        validate_cosave_slug(slug)?;
        if value.len() > MAX_COSAVE_VALUE_BYTES {
            return Err(SdkError::CoSave(CoSaveError::ValueTooLarge {
                actual: value.len(),
                max: MAX_COSAVE_VALUE_BYTES,
            }));
        }
        let Some(f) = self.raw.cosave_set else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "cosave_set",
            });
        };
        // SAFETY: Validated host vtable function pointer; slices live for this call.
        let status = unsafe {
            f(
                self.raw.host_ctx,
                FablexStr::from_str(self.mod_id),
                FablexStr::from_str(slug),
                FablexBytes::from_slice(value),
            )
        };
        check_host_status("cosave_set", status)
    }

    /// Deletes a mod-local co-save entry, returning `Ok(true)` if removed and `Ok(false)`
    /// if the host reported [`FablexStatus::ErrNotFound`].
    #[allow(unsafe_code)]
    pub fn delete(&self, slug: &str) -> Result<bool, SdkError> {
        validate_cosave_slug(slug)?;
        let Some(f) = self.raw.cosave_delete else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi",
                field: "cosave_delete",
            });
        };
        // SAFETY: Validated host vtable function pointer; slices live for this call.
        let status = unsafe {
            f(
                self.raw.host_ctx,
                FablexStr::from_str(self.mod_id),
                FablexStr::from_str(slug),
            )
        };
        match status {
            FablexStatus::Ok => Ok(true),
            FablexStatus::ErrNotFound => Ok(false),
            other => Err(SdkError::HostStatus {
                operation: "cosave_delete",
                status: other,
                code: other.as_i32(),
            }),
        }
    }
}

/// Host-backed per-actor co-save handle for one mod and one actor (ABI 0.2).
#[derive(Debug)]
pub struct HostActorCoSave<'a> {
    raw: FablexHostApi,
    _lifetime: core::marker::PhantomData<&'a FablexHostApi>,
    mod_id: &'a str,
    actor_id: u64,
}

impl HostActorCoSave<'_> {
    /// The actor this handle is for.
    #[must_use]
    pub fn actor_id(&self) -> u64 {
        self.actor_id
    }

    /// Reads `slug` for this actor.
    #[allow(unsafe_code)]
    pub fn get(&self, slug: &str) -> Result<Option<Vec<u8>>, SdkError> {
        validate_cosave_slug(slug)?;
        let Some(f) = self.raw.cosave_actor_get else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi (ABI 0.2)",
                field: "cosave_actor_get",
            });
        };
        read_host_bytes("cosave_actor_get", true, |ptr, cap, out_len| {
            // SAFETY: validated host vtable; slices and out pointer are valid for the call.
            unsafe {
                f(
                    self.raw.host_ctx,
                    FablexStr::from_str(self.mod_id),
                    self.actor_id,
                    FablexStr::from_str(slug),
                    ptr,
                    cap,
                    out_len,
                )
            }
        })
    }

    /// Writes `slug` for this actor. `ErrQuotaExceeded` when over the per-actor or per-mod limit.
    #[allow(unsafe_code)]
    pub fn set(&self, slug: &str, value: &[u8]) -> Result<(), SdkError> {
        validate_cosave_slug(slug)?;
        let Some(f) = self.raw.cosave_actor_set else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi (ABI 0.2)",
                field: "cosave_actor_set",
            });
        };
        // SAFETY: validated host vtable; slices live for the call.
        let status = unsafe {
            f(
                self.raw.host_ctx,
                FablexStr::from_str(self.mod_id),
                self.actor_id,
                FablexStr::from_str(slug),
                FablexBytes::from_slice(value),
            )
        };
        check_host_status("cosave_actor_set", status)
    }

    /// Deletes `slug` for this actor; `Ok(false)` if it was absent.
    #[allow(unsafe_code)]
    pub fn delete(&self, slug: &str) -> Result<bool, SdkError> {
        validate_cosave_slug(slug)?;
        let Some(f) = self.raw.cosave_actor_delete else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexHostApi (ABI 0.2)",
                field: "cosave_actor_delete",
            });
        };
        // SAFETY: validated host vtable; slices live for the call.
        let status = unsafe {
            f(
                self.raw.host_ctx,
                FablexStr::from_str(self.mod_id),
                self.actor_id,
                FablexStr::from_str(slug),
            )
        };
        match status {
            FablexStatus::Ok => Ok(true),
            FablexStatus::ErrNotFound => Ok(false),
            other => Err(SdkError::HostStatus {
                operation: "cosave_actor_delete",
                status: other,
                code: other.as_i32(),
            }),
        }
    }
}
