//! Stable host API and Tier 3 plugin lifecycle vtables (`#[repr(C)]`).

use core::ffi::c_void;

use crate::constants::{FABLEX_ABI_MAJOR, FABLEX_ABI_MINOR};
use crate::types::{
    FablexBytes, FablexCallbackHandle, FablexLogLevel, FablexStatus, FablexStr,
};

/// Callback signature invoked when an inter-mod event is delivered to a subscriber.
///
/// Wrapped in `Option` so C callers may pass `NULL` without triggering Rust UB.
pub type FablexEventCallbackFn = Option<
    unsafe extern "C" fn(user_data: *mut c_void, topic: FablexStr, json_payload: FablexStr),
>;

/// Stable `1.0` host API vtable supplied by `fablex-stage` to Tier 3 native plugins.
///
/// Consumers MUST validate `struct_size >= sizeof(FablexHostApi)` at offset 0 and
/// check ABI compatibility (`abi_major` / `abi_minor`) before dereferencing fields.
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct FablexHostApi {
    /// Size of this struct in bytes for forward-compatible ABI validation.
    pub struct_size: u32,
    /// Host C ABI major version (`FABLEX_ABI_MAJOR`).
    pub abi_major: u32,
    /// Host C ABI minor version (`FABLEX_ABI_MINOR`).
    pub abi_minor: u32,
    /// Opaque host context pointer passed as the first argument to every host method.
    pub host_ctx: *mut c_void,
    /// Emits a structured log line attributed to `mod_id`.
    pub log: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            level: FablexLogLevel,
            msg: FablexStr,
        ) -> FablexStatus,
    >,
    /// Publishes a JSON-serialized event onto the inter-mod event bus.
    pub emit_event: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            topic: FablexStr,
            json_payload: FablexStr,
        ) -> FablexStatus,
    >,
    /// Subscribes a native callback to an inter-mod event bus topic.
    pub subscribe_event: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            topic: FablexStr,
            cb: FablexEventCallbackFn,
            user_data: *mut c_void,
            out_handle: *mut FablexCallbackHandle,
        ) -> FablexStatus,
    >,
    /// Reads a mod-namespaced value from the active `<save_slot>.fablex` co-save.
    ///
    /// Uses two-call buffer sizing: if `buf_cap` is insufficient, writes the required
    /// byte length to `*out_len` and returns `FablexStatus::ErrBufferTooSmall`.
    pub cosave_get: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            key: FablexStr,
            out_buf: *mut u8,
            buf_cap: usize,
            out_len: *mut usize,
        ) -> FablexStatus,
    >,
    /// Writes a mod-namespaced value into the active `<save_slot>.fablex` co-save.
    pub cosave_set: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            key: FablexStr,
            value: FablexBytes,
        ) -> FablexStatus,
    >,
    /// Deletes a mod-namespaced key from the active `<save_slot>.fablex` co-save.
    pub cosave_delete: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            key: FablexStr,
        ) -> FablexStatus,
    >,
    /// Reads the merged effective TOML configuration for `mod_id` into `out_buf`.
    ///
    /// Uses two-call buffer sizing with `FablexStatus::ErrBufferTooSmall` and `*out_len`.
    pub get_config_toml: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            out_buf: *mut u8,
            buf_cap: usize,
            out_len: *mut usize,
        ) -> FablexStatus,
    >,
    /// COM-style query for an optional `0.x-experimental` RPG domain vtable.
    ///
    /// Returns `NULL` if `domain_id` is unavailable, degraded, or does not satisfy
    /// `min_version`.
    pub query_domain: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            domain_id: u32,
            min_version: u32,
        ) -> *const c_void,
    >,
}

impl FablexHostApi {
    /// Creates an empty `FablexHostApi` with `struct_size` and ABI versions populated
    /// and all pointers/callbacks initialized to `NULL`/`None`.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            struct_size: core::mem::size_of::<Self>() as u32,
            abi_major: FABLEX_ABI_MAJOR,
            abi_minor: FABLEX_ABI_MINOR,
            host_ctx: core::ptr::null_mut(),
            log: None,
            emit_event: None,
            subscribe_event: None,
            cosave_get: None,
            cosave_set: None,
            cosave_delete: None,
            get_config_toml: None,
            query_domain: None,
        }
    }
}

impl Default for FablexHostApi {
    fn default() -> Self {
        Self::empty()
    }
}

/// Lifecycle callback table populated by a Tier 3 native plugin during
/// `fablex_plugin_entry`.
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct FablexPluginVTable {
    /// Size of this struct in bytes for forward-compatible ABI validation.
    pub struct_size: u32,
    /// Plugin target C ABI major version (`FABLEX_ABI_MAJOR`).
    pub abi_major: u32,
    /// Plugin target C ABI minor version (`FABLEX_ABI_MINOR`).
    pub abi_minor: u32,
    /// Opaque plugin context passed back to every lifecycle callback.
    pub plugin_ctx: *mut c_void,
    /// Non-owning UTF-8 `mod_id` identifying the plugin.
    ///
    /// Borrows plugin-owned storage valid until `on_unload` completes; hosts MUST
    /// copy `mod_id` before unloading and MUST NOT dereference it post-unload.
    pub mod_id: FablexStr,
    /// Invoked after entry registration so the plugin may query domains and bind hooks.
    pub on_register: Option<
        unsafe extern "C" fn(plugin_ctx: *mut c_void, host: *const FablexHostApi) -> FablexStatus,
    >,
    /// Invoked before world initialization completes.
    pub on_world_pre_init: Option<unsafe extern "C" fn(plugin_ctx: *mut c_void) -> FablexStatus>,
    /// Invoked once the game world is active and ready.
    pub on_world_ready: Option<unsafe extern "C" fn(plugin_ctx: *mut c_void) -> FablexStatus>,
    /// Invoked once per frame tick with elapsed delta time in seconds.
    pub on_tick:
        Option<unsafe extern "C" fn(plugin_ctx: *mut c_void, dt_seconds: f32) -> FablexStatus>,
    /// Invoked during shutdown or rollback to release plugin state cleanly.
    pub on_unload: Option<unsafe extern "C" fn(plugin_ctx: *mut c_void) -> FablexStatus>,
}

impl FablexPluginVTable {
    /// Creates an empty `FablexPluginVTable` with `struct_size` and ABI versions
    /// populated and all pointers/callbacks initialized to `NULL`/`None`.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            struct_size: core::mem::size_of::<Self>() as u32,
            abi_major: FABLEX_ABI_MAJOR,
            abi_minor: FABLEX_ABI_MINOR,
            plugin_ctx: core::ptr::null_mut(),
            mod_id: FablexStr::empty(),
            on_register: None,
            on_world_pre_init: None,
            on_world_ready: None,
            on_tick: None,
            on_unload: None,
        }
    }
}

impl Default for FablexPluginVTable {
    fn default() -> Self {
        Self::empty()
    }
}

/// Function pointer signature for the required `fablex_plugin_entry` DLL export.
pub type FablexPluginEntryFn = unsafe extern "C" fn(
    host: *const FablexHostApi,
    out_vtable: *mut FablexPluginVTable,
) -> FablexStatus;
