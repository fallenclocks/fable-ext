//! Tier 3 native C ABI plugin loader (`libloading`) wrapped with MSVC C SEH attribution.

#![allow(unsafe_code)]

use std::collections::BTreeMap;
use std::ffi::{c_void, CString};
use std::path::Path;
use std::sync::{Arc, Mutex};

use fablex_abi::{
    is_abi_compatible, FablexBytes, FablexCallbackHandle, FablexDomainId, FablexEventCallbackFn,
    FablexHostApi, FablexLogLevel, FablexPluginVTable, FablexStatus, FablexStr, FABLEX_ABI_MAJOR,
    FABLEX_ABI_MINOR, FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1,
};
use fablex_script::EventBus;
use fablex_sdk::CoSaveStore;
use libloading::Library;
use tracing::{error, info, warn};

#[cfg(windows)]
extern "C" {
    fn fablex_seh_call_ptr1(
        mod_id: *const core::ffi::c_char,
        site: *const core::ffi::c_char,
        fn_ptr: Option<unsafe extern "C" fn(*mut c_void) -> i32>,
        ctx: *mut c_void,
    ) -> i32;

    fn fablex_seh_call_ptr2(
        mod_id: *const core::ffi::c_char,
        site: *const core::ffi::c_char,
        fn_ptr: Option<unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32>,
        arg0: *mut c_void,
        arg1: *mut c_void,
    ) -> i32;

    fn fablex_seh_call_tick(
        mod_id: *const core::ffi::c_char,
        site: *const core::ffi::c_char,
        fn_ptr: Option<unsafe extern "C" fn(*mut c_void, f32) -> i32>,
        ctx: *mut c_void,
        dt_seconds: f32,
    ) -> i32;
}

/// Shared host state exposed through [`FablexHostApi`] to Tier 3 native plugins.
#[derive(Debug)]
pub struct NativeHostContext {
    /// Shared inter-mod event bus.
    pub event_bus: Arc<EventBus>,
    /// Shared isolated co-save store.
    pub cosave: Arc<Mutex<CoSaveStore>>,
    /// Per-mod merged TOML configuration strings keyed by `mod_id`.
    pub merged_configs: Mutex<BTreeMap<String, String>>,
    /// Domain availability flags matching `[Character, Ui, Economy, NpcSocial, Combat, World]`.
    pub domain_available: [bool; 6],
}

/// The config TOML a native plugin reads through `get_config_toml`: the mod's
/// `config.defaults.toml` deep-merged with the player's `<override_dir>/<mod_id>.toml`, the
/// same layering Lua's `fablex.config` uses. `None` when the mod has neither file.
#[must_use]
pub fn merged_config_toml(
    mod_dir: Option<&Path>,
    override_dir: &Path,
    mod_id: &str,
) -> Option<String> {
    let user_raw = std::fs::read_to_string(override_dir.join(format!("{mod_id}.toml"))).ok();
    let has_defaults = mod_dir.is_some_and(|d| d.join("config.defaults.toml").is_file());
    let Some(dir) = mod_dir.filter(|_| has_defaults) else {
        return user_raw;
    };
    match fablex_sdk::load_mod_config::<toml::Value>(dir, override_dir, mod_id)
        .map_err(|e| e.to_string())
        .and_then(|v| toml::to_string(&v).map_err(|e| e.to_string()))
    {
        Ok(merged) => Some(merged),
        Err(err) => {
            warn!(
                mod_id,
                "config for native plugin could not be merged: {err}"
            );
            user_raw
        }
    }
}

/// Single loaded Tier 3 native plugin instance + its C SEH attribution strings.
pub struct LoadedNativePlugin {
    /// Owning mod identifier.
    pub mod_id: String,
    mod_id_c: CString,
    vtable: FablexPluginVTable,
    _library: Library,
}

impl std::fmt::Debug for LoadedNativePlugin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoadedNativePlugin")
            .field("mod_id", &self.mod_id)
            .finish_non_exhaustive()
    }
}

/// Registry managing loaded Tier 3 native plugins and SEH-guarded lifecycle invocations.
#[derive(Debug, Default)]
pub struct NativePluginManager {
    plugins: Vec<LoadedNativePlugin>,
    host_ctx: Option<Box<NativeHostContext>>,
    host_api: Option<Box<FablexHostApi>>,
}

// SAFETY: `NativePluginManager` owns its boxed FFI state and is synchronized via `RUNTIME_CELL`.
unsafe impl Send for NativePluginManager {}
// SAFETY: `NativePluginManager` is accessed under synchronization.
unsafe impl Sync for NativePluginManager {}

impl NativePluginManager {
    /// Constructs a new [`NativePluginManager`] with a pinned [`FablexHostApi`].
    #[must_use]
    pub fn new(host_ctx: NativeHostContext) -> Self {
        let mut ctx_box = Box::new(host_ctx);
        let ctx_ptr: *mut NativeHostContext = &mut *ctx_box;
        let host_api = Box::new(FablexHostApi {
            struct_size: core::mem::size_of::<FablexHostApi>() as u32,
            abi_major: FABLEX_ABI_MAJOR,
            abi_minor: FABLEX_ABI_MINOR,
            host_ctx: ctx_ptr.cast(),
            log: Some(host_log),
            emit_event: Some(host_emit_event),
            subscribe_event: Some(host_subscribe_event),
            cosave_get: Some(host_cosave_get),
            cosave_set: Some(host_cosave_set),
            cosave_delete: Some(host_cosave_delete),
            get_config_toml: Some(host_get_config_toml),
            query_domain: Some(host_query_domain),
            resolve_id: Some(crate::addressing::ffi::host_resolve_id),
            get_build_info: Some(crate::addressing::ffi::host_get_build_info),
            hook_install: Some(crate::addressing::ffi::host_hook_install),
            hook_remove: Some(crate::addressing::ffi::host_hook_remove),
        });
        Self {
            plugins: Vec::new(),
            host_ctx: Some(ctx_box),
            host_api: Some(host_api),
        }
    }

    /// Loads and initializes a Tier 3 plugin DLL attributed to `mod_id`.
    ///
    /// On failure the DLL is unloaded and any event subscriptions it made during
    /// `fablex_plugin_entry` / `on_register` are removed first, so nothing keeps pointing
    /// into unloaded code. Other loaded plugins are untouched.
    pub fn load_plugin(&mut self, mod_id: &str, dll_path: &Path) -> Result<(), String> {
        // SAFETY: `dll_path` points to a plugin DLL validated in the mod load order.
        let lib = unsafe { Library::new(dll_path) }
            .map_err(|e| format!("failed loading plugin '{}': {e}", dll_path.display()))?;
        match self.init_plugin(mod_id, dll_path, &lib) {
            Ok((mod_id_c, vtable)) => {
                self.plugins.push(LoadedNativePlugin {
                    mod_id: mod_id.to_string(),
                    mod_id_c,
                    vtable,
                    _library: lib,
                });
                Ok(())
            }
            Err(err) => {
                // Detach subscriptions and remove hooks while the DLL is still mapped, so no
                // callback or detour can run into unloaded code; only then free the library.
                self.detach_mod_subscriptions(mod_id);
                crate::addressing::unhook_mod(mod_id);
                drop(lib);
                Err(err)
            }
        }
    }

    fn detach_mod_subscriptions(&self, mod_id: &str) {
        if let Some(ref ctx) = self.host_ctx {
            let _ = ctx.event_bus.detach_mod(mod_id);
        }
    }

    /// Runs `fablex_plugin_entry` and `on_register`; the caller owns `lib` for the whole call.
    fn init_plugin(
        &self,
        mod_id: &str,
        dll_path: &Path,
        lib: &Library,
    ) -> Result<(CString, FablexPluginVTable), String> {
        let Some(ref host_api) = self.host_api else {
            return Err("native host API uninitialized".to_string());
        };
        let host_ptr: *const FablexHostApi = &**host_api;

        type EntryFn =
            unsafe extern "C" fn(*const FablexHostApi, *mut FablexPluginVTable) -> FablexStatus;

        // SAFETY: Querying standard C ABI symbol `fablex_plugin_entry`.
        let entry_fn: EntryFn = unsafe {
            let sym = lib.get::<EntryFn>(b"fablex_plugin_entry").map_err(|e| {
                format!(
                    "missing fablex_plugin_entry in '{}': {e}",
                    dll_path.display()
                )
            })?;
            *sym
        };

        let mod_id_c =
            CString::new(mod_id).map_err(|e| format!("invalid mod_id '{mod_id}': {e}"))?;
        let mut vtable = FablexPluginVTable::empty();

        let status_code = call_ptr2_guarded(
            &mod_id_c,
            c"fablex_plugin_entry",
            Some(unsafe {
                core::mem::transmute::<EntryFn, unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32>(
                    entry_fn,
                )
            }),
            host_ptr as *mut c_void,
            (&mut vtable as *mut FablexPluginVTable).cast(),
        );

        if status_code != FablexStatus::Ok.as_i32() {
            return Err(format!(
                "fablex_plugin_entry returned status {status_code} for '{mod_id}'"
            ));
        }

        if (vtable.struct_size as usize) < core::mem::size_of::<FablexPluginVTable>()
            || !is_abi_compatible(
                vtable.abi_major,
                vtable.abi_minor,
                FABLEX_ABI_MAJOR,
                FABLEX_ABI_MINOR,
            )
        {
            return Err(format!(
                "incompatible plugin ABI {}.{} for '{mod_id}'",
                vtable.abi_major, vtable.abi_minor
            ));
        }

        if let Some(on_reg) = vtable.on_register {
            let reg_fn = unsafe {
                core::mem::transmute::<
                    unsafe extern "C" fn(*mut c_void, *const FablexHostApi) -> FablexStatus,
                    unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32,
                >(on_reg)
            };
            let rc = call_ptr2_guarded(
                &mod_id_c,
                c"on_register",
                Some(reg_fn),
                vtable.plugin_ctx,
                host_ptr as *mut c_void,
            );
            if rc != FablexStatus::Ok.as_i32() {
                return Err(format!("on_register returned status {rc} for '{mod_id}'"));
            }
        }

        // World lifecycle callbacks are not fired here: the runtime fires them at real game
        // points (see `fire_world_pre_init` / `fire_world_ready`).

        Ok((mod_id_c, vtable))
    }

    /// Fires `on_world_pre_init` on every loaded plugin (Stage 1, after all plugins load).
    pub fn fire_world_pre_init(&self) {
        for plugin in &self.plugins {
            if let Some(cb) = plugin.vtable.on_world_pre_init {
                let f = unsafe {
                    core::mem::transmute::<
                        unsafe extern "C" fn(*mut c_void) -> FablexStatus,
                        unsafe extern "C" fn(*mut c_void) -> i32,
                    >(cb)
                };
                let _ = call_ptr1_guarded(
                    &plugin.mod_id_c,
                    c"on_world_pre_init",
                    Some(f),
                    plugin.vtable.plugin_ctx,
                );
            }
        }
    }

    /// Fires `on_world_ready` on every loaded plugin (when the game reports a loaded world).
    pub fn fire_world_ready(&self) {
        for plugin in &self.plugins {
            if let Some(cb) = plugin.vtable.on_world_ready {
                let f = unsafe {
                    core::mem::transmute::<
                        unsafe extern "C" fn(*mut c_void) -> FablexStatus,
                        unsafe extern "C" fn(*mut c_void) -> i32,
                    >(cb)
                };
                let _ = call_ptr1_guarded(
                    &plugin.mod_id_c,
                    c"on_world_ready",
                    Some(f),
                    plugin.vtable.plugin_ctx,
                );
            }
        }
    }

    /// Invokes `on_tick` on every loaded Tier 3 native plugin under the MSVC C SEH attribution shim.
    pub fn tick_all(&self, dt_seconds: f32) {
        for plugin in &self.plugins {
            if let Some(on_tick) = plugin.vtable.on_tick {
                let tick_fn = unsafe {
                    core::mem::transmute::<
                        unsafe extern "C" fn(*mut c_void, f32) -> FablexStatus,
                        unsafe extern "C" fn(*mut c_void, f32) -> i32,
                    >(on_tick)
                };
                let _ = call_tick_guarded(
                    &plugin.mod_id_c,
                    c"on_tick",
                    Some(tick_fn),
                    plugin.vtable.plugin_ctx,
                    dt_seconds,
                );
            }
        }
    }

    /// Unloads all Tier 3 native plugins in reverse load order (`on_unload` -> library unload).
    pub fn unload_all(&mut self) {
        while let Some(plugin) = self.plugins.pop() {
            self.unload_one(plugin);
        }
    }

    /// Unloads every plugin belonging to `mod_id` (reverse load order), leaving the others.
    pub fn unload_mod(&mut self, mod_id: &str) {
        let mut idx = self.plugins.len();
        while idx > 0 {
            idx -= 1;
            if self.plugins[idx].mod_id == mod_id {
                let plugin = self.plugins.remove(idx);
                self.unload_one(plugin);
            }
        }
    }

    fn unload_one(&self, plugin: LoadedNativePlugin) {
        if let Some(on_unload) = plugin.vtable.on_unload {
            let unload_fn = unsafe {
                core::mem::transmute::<
                    unsafe extern "C" fn(*mut c_void) -> FablexStatus,
                    unsafe extern "C" fn(*mut c_void) -> i32,
                >(on_unload)
            };
            let _ = call_ptr1_guarded(
                &plugin.mod_id_c,
                c"on_unload",
                Some(unload_fn),
                plugin.vtable.plugin_ctx,
            );
        }
        // Drop subscriptions before the library goes away so nothing calls into unloaded code.
        self.detach_mod_subscriptions(&plugin.mod_id);
        crate::addressing::unhook_mod(&plugin.mod_id);
        drop(plugin);
    }

    /// Returns the `mod_id`s of loaded plugins, in load order.
    #[must_use]
    pub fn loaded_mod_ids(&self) -> Vec<String> {
        self.plugins.iter().map(|p| p.mod_id.clone()).collect()
    }

    /// Returns the count of active loaded native Tier 3 plugins.
    #[must_use]
    pub fn loaded_count(&self) -> usize {
        self.plugins.len()
    }
}

impl Drop for NativePluginManager {
    fn drop(&mut self) {
        self.unload_all();
    }
}

fn call_ptr1_guarded(
    mod_id_c: &CString,
    site_c: &std::ffi::CStr,
    func: Option<unsafe extern "C" fn(*mut c_void) -> i32>,
    ctx: *mut c_void,
) -> i32 {
    #[cfg(windows)]
    {
        unsafe { fablex_seh_call_ptr1(mod_id_c.as_ptr(), site_c.as_ptr(), func, ctx) }
    }
    #[cfg(not(windows))]
    {
        let _ = (mod_id_c, site_c);
        match func {
            Some(f) => std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe { f(ctx) }))
                .unwrap_or(FablexStatus::ErrInternal.as_i32()),
            None => FablexStatus::Ok.as_i32(),
        }
    }
}

fn call_ptr2_guarded(
    mod_id_c: &CString,
    site_c: &std::ffi::CStr,
    func: Option<unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32>,
    arg0: *mut c_void,
    arg1: *mut c_void,
) -> i32 {
    #[cfg(windows)]
    {
        unsafe { fablex_seh_call_ptr2(mod_id_c.as_ptr(), site_c.as_ptr(), func, arg0, arg1) }
    }
    #[cfg(not(windows))]
    {
        let _ = (mod_id_c, site_c);
        match func {
            Some(f) => {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe { f(arg0, arg1) }))
                    .unwrap_or(FablexStatus::ErrInternal.as_i32())
            }
            None => FablexStatus::Ok.as_i32(),
        }
    }
}

fn call_tick_guarded(
    mod_id_c: &CString,
    site_c: &std::ffi::CStr,
    func: Option<unsafe extern "C" fn(*mut c_void, f32) -> i32>,
    ctx: *mut c_void,
    dt_seconds: f32,
) -> i32 {
    #[cfg(windows)]
    {
        unsafe { fablex_seh_call_tick(mod_id_c.as_ptr(), site_c.as_ptr(), func, ctx, dt_seconds) }
    }
    #[cfg(not(windows))]
    {
        let _ = (mod_id_c, site_c);
        match func {
            Some(f) => std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
                f(ctx, dt_seconds)
            }))
            .unwrap_or(FablexStatus::ErrInternal.as_i32()),
            None => FablexStatus::Ok.as_i32(),
        }
    }
}

unsafe fn host_ctx_ref<'a>(raw: *mut c_void) -> Option<&'a NativeHostContext> {
    if raw.is_null() {
        return None;
    }
    // SAFETY: `host_ctx` points to a boxed `NativeHostContext` alive for `NativePluginManager`.
    Some(unsafe { &*raw.cast::<NativeHostContext>() })
}

unsafe extern "C" fn host_log(
    _host_ctx: *mut c_void,
    mod_id: FablexStr,
    level: FablexLogLevel,
    msg: FablexStr,
) -> FablexStatus {
    let Ok(m) = (unsafe { mod_id.as_str() }) else {
        return FablexStatus::ErrInvalidArg;
    };
    let Ok(text) = (unsafe { msg.as_str() }) else {
        return FablexStatus::ErrInvalidArg;
    };
    match level {
        FablexLogLevel::Trace | FablexLogLevel::Debug => info!(mod_id = m, "{text}"),
        FablexLogLevel::Info => info!(mod_id = m, "{text}"),
        FablexLogLevel::Warn => warn!(mod_id = m, "{text}"),
        FablexLogLevel::Error => error!(mod_id = m, "{text}"),
    }
    FablexStatus::Ok
}

unsafe extern "C" fn host_emit_event(
    host_ctx: *mut c_void,
    _mod_id: FablexStr,
    topic: FablexStr,
    json_payload: FablexStr,
) -> FablexStatus {
    let Some(ctx) = (unsafe { host_ctx_ref(host_ctx) }) else {
        return FablexStatus::ErrInvalidArg;
    };
    let Ok(topic_str) = (unsafe { topic.as_str() }) else {
        return FablexStatus::ErrInvalidArg;
    };
    let Ok(payload_str) = (unsafe { json_payload.as_str() }) else {
        return FablexStatus::ErrInvalidArg;
    };
    let payload: serde_json::Value = serde_json::from_str(payload_str)
        .unwrap_or_else(|_| serde_json::Value::String(payload_str.to_string()));
    match ctx.event_bus.emit(topic_str, &payload) {
        Ok(_) => FablexStatus::Ok,
        Err(_) => FablexStatus::ErrInvalidArg,
    }
}

unsafe extern "C" fn host_subscribe_event(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    topic: FablexStr,
    cb: FablexEventCallbackFn,
    user_data: *mut c_void,
    out_handle: *mut FablexCallbackHandle,
) -> FablexStatus {
    let Some(ctx) = (unsafe { host_ctx_ref(host_ctx) }) else {
        return FablexStatus::ErrInvalidArg;
    };
    let Ok(mod_str) = (unsafe { mod_id.as_str() }) else {
        return FablexStatus::ErrInvalidArg;
    };
    let Ok(topic_str) = (unsafe { topic.as_str() }) else {
        return FablexStatus::ErrInvalidArg;
    };
    let Some(func) = cb else {
        return FablexStatus::ErrInvalidArg;
    };
    let topic_owned = topic_str.to_string();
    let ud = user_data as usize;
    let Ok(sub_id) = ctx.event_bus.subscribe(
        mod_str,
        topic_str,
        Arc::new(move |_topic, payload| {
            let json = payload.to_string();
            unsafe {
                func(
                    ud as *mut c_void,
                    FablexStr::from_str(&topic_owned),
                    FablexStr::from_str(&json),
                );
            }
        }),
    ) else {
        return FablexStatus::ErrInvalidArg;
    };
    if !out_handle.is_null() {
        unsafe { *out_handle = FablexCallbackHandle(sub_id) };
    }
    FablexStatus::Ok
}

unsafe extern "C" fn host_cosave_get(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    key: FablexStr,
    out_buf: *mut u8,
    buf_cap: usize,
    out_len: *mut usize,
) -> FablexStatus {
    let Some(ctx) = (unsafe { host_ctx_ref(host_ctx) }) else {
        return FablexStatus::ErrInvalidArg;
    };
    let (Ok(mod_str), Ok(key_str)) = (unsafe { mod_id.as_str() }, unsafe { key.as_str() }) else {
        return FablexStatus::ErrInvalidArg;
    };
    let store = ctx.cosave.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(scoped) = store.scoped(mod_str) else {
        return FablexStatus::ErrInvalidArg;
    };
    match scoped.get(key_str) {
        Ok(Some(bytes)) => copy_bytes_two_call(bytes, out_buf, buf_cap, out_len),
        Ok(None) => FablexStatus::ErrNotFound,
        Err(_) => FablexStatus::ErrInvalidArg,
    }
}

unsafe extern "C" fn host_cosave_set(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    key: FablexStr,
    value: FablexBytes,
) -> FablexStatus {
    let Some(ctx) = (unsafe { host_ctx_ref(host_ctx) }) else {
        return FablexStatus::ErrInvalidArg;
    };
    let (Ok(mod_str), Ok(key_str), Ok(bytes)) = (
        unsafe { mod_id.as_str() },
        unsafe { key.as_str() },
        unsafe { value.as_slice() },
    ) else {
        return FablexStatus::ErrInvalidArg;
    };
    let mut store = ctx.cosave.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(mut scoped) = store.scoped_mut(mod_str) else {
        return FablexStatus::ErrInvalidArg;
    };
    match scoped.set(key_str, bytes.to_vec()) {
        Ok(()) => FablexStatus::Ok,
        Err(_) => FablexStatus::ErrInvalidArg,
    }
}

unsafe extern "C" fn host_cosave_delete(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    key: FablexStr,
) -> FablexStatus {
    let Some(ctx) = (unsafe { host_ctx_ref(host_ctx) }) else {
        return FablexStatus::ErrInvalidArg;
    };
    let (Ok(mod_str), Ok(key_str)) = (unsafe { mod_id.as_str() }, unsafe { key.as_str() }) else {
        return FablexStatus::ErrInvalidArg;
    };
    let mut store = ctx.cosave.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(mut scoped) = store.scoped_mut(mod_str) else {
        return FablexStatus::ErrInvalidArg;
    };
    match scoped.delete(key_str) {
        Ok(true) => FablexStatus::Ok,
        Ok(false) => FablexStatus::ErrNotFound,
        Err(_) => FablexStatus::ErrInvalidArg,
    }
}

unsafe extern "C" fn host_get_config_toml(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    out_buf: *mut u8,
    buf_cap: usize,
    out_len: *mut usize,
) -> FablexStatus {
    let Some(ctx) = (unsafe { host_ctx_ref(host_ctx) }) else {
        return FablexStatus::ErrInvalidArg;
    };
    let Ok(mod_str) = (unsafe { mod_id.as_str() }) else {
        return FablexStatus::ErrInvalidArg;
    };
    let guard = ctx.merged_configs.lock().unwrap_or_else(|e| e.into_inner());
    let Some(toml_str) = guard.get(mod_str) else {
        return FablexStatus::ErrNotFound;
    };
    copy_bytes_two_call(toml_str.as_bytes(), out_buf, buf_cap, out_len)
}

unsafe extern "C" fn host_query_domain(
    host_ctx: *mut c_void,
    domain_id: u32,
    min_version: u32,
) -> *const c_void {
    let Some(ctx) = (unsafe { host_ctx_ref(host_ctx) }) else {
        return core::ptr::null();
    };
    if min_version > FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1 {
        return core::ptr::null();
    }
    let Some(dom) = FablexDomainId::from_u32(domain_id) else {
        return core::ptr::null();
    };
    let idx = match dom {
        FablexDomainId::Character => 0,
        FablexDomainId::Ui => 1,
        FablexDomainId::Economy => 2,
        FablexDomainId::NpcSocial => 3,
        FablexDomainId::Combat => 4,
        FablexDomainId::World => 5,
    };
    let _ = ctx.domain_available[idx];
    core::ptr::null()
}

pub(crate) unsafe fn copy_bytes_two_call(
    bytes: &[u8],
    out_buf: *mut u8,
    buf_cap: usize,
    out_len: *mut usize,
) -> FablexStatus {
    if !out_len.is_null() {
        unsafe { *out_len = bytes.len() };
    }
    if out_buf.is_null() || buf_cap < bytes.len() {
        return FablexStatus::ErrBufferTooSmall;
    }
    if !bytes.is_empty() {
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), out_buf, bytes.len()) };
    }
    FablexStatus::Ok
}

#[cfg(test)]
mod config_merge_tests {
    use super::merged_config_toml;

    #[test]
    fn defaults_and_player_overrides_merge_for_native_plugins() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_dir = tmp.path().join("m");
        let cfg = tmp.path().join("_config");
        std::fs::create_dir_all(&mod_dir).unwrap();
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(
            mod_dir.join("config.defaults.toml"),
            "a = 1\n[s]\nb = 2\nc = 3\n",
        )
        .unwrap();

        let only_defaults = merged_config_toml(Some(&mod_dir), &cfg, "my_mod").unwrap();
        let v: toml::Value = toml::from_str(&only_defaults).unwrap();
        assert_eq!(v["a"].as_integer(), Some(1));

        std::fs::write(cfg.join("my_mod.toml"), "[s]\nc = 30\n").unwrap();
        let merged: toml::Value =
            toml::from_str(&merged_config_toml(Some(&mod_dir), &cfg, "my_mod").unwrap()).unwrap();
        assert_eq!(merged["s"]["b"].as_integer(), Some(2));
        assert_eq!(merged["s"]["c"].as_integer(), Some(30));

        assert_eq!(merged_config_toml(None, &cfg, "nothing"), None);
        assert_eq!(
            merged_config_toml(None, &cfg, "my_mod").as_deref(),
            Some("[s]\nc = 30\n"),
            "without a defaults file the override is passed through unchanged"
        );
    }
}
