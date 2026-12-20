//! Tier 3 native C ABI plugin loader (`libloading`) wrapped with MSVC C SEH attribution.

#![allow(unsafe_code)]

use std::collections::BTreeMap;
use std::ffi::{c_void, CString};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use fablex_abi::{
    check_abi_for_host, AbiCompatibility, FablexBytes, FablexCallbackHandle, FablexDomainId,
    FablexEventCallbackFn, FablexHostApi, FablexLogLevel, FablexPluginVTable, FablexStatus,
    FablexStr, FABLEX_ABI_MAJOR, FABLEX_ABI_MINOR, FABLEX_ABI_MIN_MAJOR, FABLEX_ABI_MIN_MINOR,
    FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1,
};
use fablex_script::{
    EventBus, Fault, Supervisor, SupervisorAction, SupervisorPolicy, SupervisorState,
};
use fablex_sdk::CoSaveStore;
use libloading::Library;
use tracing::{error, info, warn};

use crate::notices::{NoticeQueue, NoticeSeverity};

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

/// Callback invoked by `FablexHostApi::actuate` (`F-75`).
pub type NativeActuatorFn =
    Arc<dyn Fn(&str, &str, &serde_json::Value) -> fablex_bridge_api::ActuatorOutcome + Send + Sync>;

/// Shared host state exposed through [`FablexHostApi`] to Tier 3 native plugins.
pub struct NativeHostContext {
    /// Shared inter-mod event bus.
    pub event_bus: Arc<EventBus>,
    /// Shared isolated co-save store.
    pub cosave: Arc<Mutex<CoSaveStore>>,
    /// Per-mod merged TOML configuration strings keyed by `mod_id`.
    pub merged_configs: Mutex<BTreeMap<String, String>>,
    /// Domain availability flags matching `[Character, Ui, Economy, NpcSocial, Combat, World]`.
    pub domain_available: [bool; 6],
    /// Interop registry and capability flags shared with the Lua script host.
    pub interop: Arc<fablex_script::InteropRegistry>,
    /// Actor control leases shared with the Lua script host (ABI 0.3).
    pub leases: Arc<fablex_bridge_api::LeaseService>,
    /// Morph channels shared with the Lua script host.
    pub morphs: Arc<fablex_script::MorphHost>,
    /// Phase-ordered value pipelines shared with the Lua script host (ABI 0.3).
    pub pipelines: Arc<fablex_scene::PipelineRegistry>,
    /// Native interop bookkeeping (which plugin is loading, pending call results).
    pub interop_state: crate::native_interop::NativeInteropState,
    /// Native pipeline handle ownership bookkeeping (`handle -> mod_id`).
    pub pipeline_state: crate::native_pipelines::NativePipelineState,
    /// Single actuator door shared with Lua's `fablex.act.*` (`F-75`).
    pub actuator: Option<NativeActuatorFn>,
}

impl std::fmt::Debug for NativeHostContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeHostContext")
            .field("domain_available", &self.domain_available)
            .field("has_actuator", &self.actuator.is_some())
            .finish_non_exhaustive()
    }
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

/// Single loaded Tier 3 native plugin instance + its C SEH attribution strings and supervisor.
pub struct LoadedNativePlugin {
    /// Owning mod identifier.
    pub mod_id: String,
    mod_id_c: CString,
    /// Load-order index for lock-free breadcrumb attribution (`F-51`).
    mod_ix: u16,
    /// Pre-interned breadcrumb site ID for `on_tick`.
    site_on_tick: u32,
    vtable: FablexPluginVTable,
    supervisor: Mutex<Supervisor>,
    /// Loaded DLL handle. Kept mapped if the plugin is quarantined (Rule 5: never `FreeLibrary`
    /// code another thread could still be executing inside).
    library: Option<Library>,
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
    supervisor_policy: Mutex<SupervisorPolicy>,
    frame_counter: AtomicU64,
    notices: Option<Arc<NoticeQueue>>,
}

// SAFETY: `NativePluginManager` owns its boxed FFI state and is synchronized via `RUNTIME_CELL`.
unsafe impl Send for NativePluginManager {}
// SAFETY: `NativePluginManager` is accessed under synchronization.
unsafe impl Sync for NativePluginManager {}

impl NativePluginManager {
    /// Constructs a new [`NativePluginManager`] with a pinned [`FablexHostApi`].
    #[must_use]
    pub fn new(host_ctx: NativeHostContext) -> Self {
        host_ctx.interop_state.bind_current_thread();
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
            provide_interface: Some(crate::native_interop::host_provide_interface),
            query_interface: Some(crate::native_interop::host_query_interface),
            call_interface: Some(crate::native_interop::host_call_interface),
            has_capability: Some(crate::native_interop::host_has_capability),
            cosave_actor_get: Some(crate::native_interop::host_cosave_actor_get),
            cosave_actor_set: Some(crate::native_interop::host_cosave_actor_set),
            cosave_actor_delete: Some(crate::native_interop::host_cosave_actor_delete),
            resolve_field: Some(crate::addressing::ffi::host_resolve_field),
            lease_acquire: Some(crate::native_leases::host_lease_acquire),
            lease_release: Some(crate::native_leases::host_lease_release),
            lease_check: Some(crate::native_leases::host_lease_check),
            morph_set: Some(crate::native_morphs::host_morph_set),
            morph_get: Some(crate::native_morphs::host_morph_get),
            morph_value: Some(crate::native_morphs::host_morph_value),
            morph_clear: Some(crate::native_morphs::host_morph_clear),
            pipeline_register: Some(crate::native_pipelines::host_pipeline_register),
            pipeline_remove: Some(crate::native_pipelines::host_pipeline_remove),
            pipeline_constant: Some(crate::native_pipelines::host_pipeline_constant),
            actuate: Some(host_actuate),
        });
        Self {
            plugins: Vec::new(),
            host_ctx: Some(ctx_box),
            host_api: Some(host_api),
            supervisor_policy: Mutex::new(SupervisorPolicy::default()),
            frame_counter: AtomicU64::new(0),
            notices: None,
        }
    }

    /// Binds the current OS thread as the active frame/callback thread for `FablexHostApi`.
    pub(crate) fn bind_current_thread(&self) {
        if let Some(ref ctx) = self.host_ctx {
            ctx.interop_state.bind_current_thread();
        }
    }

    /// Configures the [`SupervisorPolicy`] applied to all native plugins (`F-42`).
    pub fn set_supervisor_policy(&self, policy: SupervisorPolicy) {
        *self
            .supervisor_policy
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = policy;
        for plugin in &self.plugins {
            plugin
                .supervisor
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_policy(policy);
        }
    }

    /// Attaches the core [`NoticeQueue`] so native plugin suspensions, resumes, and quarantines
    /// emit user-visible notices (`F-42`, `F-43`).
    pub fn set_notices(&mut self, notices: Arc<NoticeQueue>) {
        self.notices = Some(notices);
    }

    /// Returns the supervisor state of the first loaded native plugin belonging to `mod_id`.
    #[must_use]
    pub fn plugin_supervisor_state(&self, mod_id: &str) -> Option<SupervisorState> {
        self.plugins.iter().find(|p| p.mod_id == mod_id).map(|p| {
            p.supervisor
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .state()
        })
    }

    /// Registers an in-memory plugin vtable without loading a DLL (for supervision tests).
    #[cfg(test)]
    pub(crate) fn register_in_memory_plugin_for_tests(
        &mut self,
        mod_id: &str,
        vtable: FablexPluginVTable,
    ) {
        let policy = *self
            .supervisor_policy
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.plugins.push(LoadedNativePlugin {
            mod_id: mod_id.to_owned(),
            mod_id_c: CString::new(mod_id).expect("valid mod_id"),
            mod_ix: fablex_bridge_api::breadcrumbs::mod_index(mod_id),
            site_on_tick: fablex_bridge_api::breadcrumbs::intern_site("on_tick"),
            vtable,
            supervisor: Mutex::new(Supervisor::new(policy)),
            library: None,
        });
    }

    /// Loads and initializes a Tier 3 plugin DLL attributed to `mod_id`.
    ///
    /// On Windows, loads via `LoadLibraryExW` with
    /// `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS` (`#279`) so
    /// helper DLLs placed beside the plugin resolve regardless of the process working
    /// directory. On load failure (such as Win32 error 126), inspects the plugin's PE64
    /// import table (`#280`) so the error and log name any missing DLL dependency.
    ///
    /// On failure the DLL is unloaded and any event subscriptions it made during
    /// `fablex_plugin_entry` / `on_register` are removed first, so nothing keeps pointing
    /// into unloaded code. Other loaded plugins are untouched.
    pub fn load_plugin(&mut self, mod_id: &str, dll_path: &Path) -> Result<(), String> {
        self.bind_current_thread();
        let lib = load_plugin_library(dll_path)?;
        self.set_loading(Some(mod_id));
        let init = self.init_plugin(mod_id, dll_path, &lib);
        self.set_loading(None);
        match init {
            Ok((mod_id_c, vtable)) => {
                let policy = *self
                    .supervisor_policy
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                self.plugins.push(LoadedNativePlugin {
                    mod_id: mod_id.to_string(),
                    mod_id_c,
                    mod_ix: fablex_bridge_api::breadcrumbs::mod_index(mod_id),
                    site_on_tick: fablex_bridge_api::breadcrumbs::intern_site("on_tick"),
                    vtable,
                    supervisor: Mutex::new(Supervisor::new(policy)),
                    library: Some(lib),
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
            self.detach_mod_interfaces(mod_id);
        }
    }

    /// Removes the mod's native interfaces and ends its leases (undoing their effects, without
    /// calling it back) so nothing reaches its code any more.
    fn detach_mod_interfaces(&self, mod_id: &str) {
        if let Some(ref ctx) = self.host_ctx {
            let _ = ctx
                .interop
                .detach(mod_id, Some(fablex_script::ProviderKind::Native));
            ctx.leases
                .release_mod(mod_id, fablex_bridge_api::LeaseReleaseReason::Unload);
            crate::native_pipelines::detach_mod(ctx, mod_id);
        }
    }

    fn set_loading(&self, mod_id: Option<&str>) {
        if let Some(ref ctx) = self.host_ctx {
            *ctx.interop_state
                .loading_mod
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = mod_id.map(str::to_owned);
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
        let mut vtable = FablexPluginVTable::uninitialized_header();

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

        validate_plugin_vtable_header(mod_id, &vtable)?;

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

    /// Fires `on_world_pre_init` on every running loaded plugin (Stage 1, after all plugins load).
    pub fn fire_world_pre_init(&self) {
        self.bind_current_thread();
        let frame = self.frame_counter.load(Ordering::Acquire);
        for plugin in &self.plugins {
            if !self.is_plugin_running(plugin) {
                continue;
            }
            if let Some(cb) = plugin.vtable.on_world_pre_init {
                let f = unsafe {
                    core::mem::transmute::<
                        unsafe extern "C" fn(*mut c_void) -> FablexStatus,
                        unsafe extern "C" fn(*mut c_void) -> i32,
                    >(cb)
                };
                let rc = call_ptr1_guarded(
                    &plugin.mod_id_c,
                    c"on_world_pre_init",
                    Some(f),
                    plugin.vtable.plugin_ctx,
                );
                if rc != FablexStatus::Ok.as_i32() {
                    self.handle_native_fault(
                        plugin,
                        "on_world_pre_init",
                        rc,
                        Fault::NativeStatus,
                        frame,
                    );
                }
            }
        }
    }

    /// Fires `on_world_ready` on every running loaded plugin (when the game reports a loaded world).
    pub fn fire_world_ready(&self) {
        self.bind_current_thread();
        let frame = self.frame_counter.load(Ordering::Acquire);
        for plugin in &self.plugins {
            if !self.is_plugin_running(plugin) {
                continue;
            }
            if let Some(cb) = plugin.vtable.on_world_ready {
                let f = unsafe {
                    core::mem::transmute::<
                        unsafe extern "C" fn(*mut c_void) -> FablexStatus,
                        unsafe extern "C" fn(*mut c_void) -> i32,
                    >(cb)
                };
                let rc = call_ptr1_guarded(
                    &plugin.mod_id_c,
                    c"on_world_ready",
                    Some(f),
                    plugin.vtable.plugin_ctx,
                );
                if rc != FablexStatus::Ok.as_i32() {
                    self.handle_native_fault(
                        plugin,
                        "on_world_ready",
                        rc,
                        Fault::NativeStatus,
                        frame,
                    );
                }
            }
        }
    }

    /// Invokes `on_tick` on every loaded Tier 3 native plugin under the MSVC C SEH attribution shim,
    /// supervising failure statuses (`F-42`).
    pub fn tick_all(&self, dt_seconds: f32) {
        let frame = self.frame_counter.fetch_add(1, Ordering::AcqRel) + 1;
        self.tick_all_at_frame(frame, dt_seconds);
    }

    /// Invokes `on_tick` on every loaded Tier 3 native plugin at explicit runtime `frame`,
    /// advancing per-plugin supervisors, skipping suspended/quarantined plugins, and detaching
    /// hooks on quarantine without unloading the DLL (`F-42`).
    pub fn tick_all_at_frame(&self, frame: u64, dt_seconds: f32) {
        self.bind_current_thread();
        self.frame_counter.store(frame, Ordering::Release);
        for plugin in &self.plugins {
            let resumed = {
                let mut sup = plugin.supervisor.lock().unwrap_or_else(|e| e.into_inner());
                sup.on_frame(frame) == SupervisorAction::Resume
            };
            if resumed {
                fablex_bridge_api::breadcrumbs::record_point(
                    fablex_bridge_api::breadcrumbs::Boundary::Supervisor,
                    fablex_bridge_api::breadcrumbs::Mark {
                        mod_ix: plugin.mod_ix,
                        site: fablex_bridge_api::breadcrumbs::intern_site("supervisor.resume"),
                        frame: frame as u32,
                        t_us: fablex_bridge_api::breadcrumbs::now_us(),
                        arg: frame,
                    },
                );
                if let Some(ref ctx) = self.host_ctx {
                    ctx.pipelines.set_mod_suspended(&plugin.mod_id, false);
                }
                let msg = format!(
                    "Native plugin '{}' resumed after temporary fault suspension",
                    plugin.mod_id
                );
                if let Some(ref notices) = self.notices {
                    notices.push(
                        "FX-I430",
                        Some(plugin.mod_id.clone()),
                        NoticeSeverity::Info,
                        msg,
                        frame,
                    );
                } else {
                    info!(code = "FX-I430", mod_id = %plugin.mod_id, "{msg}");
                }
            }
            if !self.is_plugin_running(plugin) {
                continue;
            }
            if let Some(on_tick) = plugin.vtable.on_tick {
                let tick_fn = unsafe {
                    core::mem::transmute::<
                        unsafe extern "C" fn(*mut c_void, f32) -> FablexStatus,
                        unsafe extern "C" fn(*mut c_void, f32) -> i32,
                    >(on_tick)
                };
                let _crumb = fablex_bridge_api::breadcrumbs::CrumbGuard::enter_global(
                    fablex_bridge_api::breadcrumbs::Boundary::NativeCallback,
                    fablex_bridge_api::breadcrumbs::Mark {
                        mod_ix: plugin.mod_ix,
                        site: plugin.site_on_tick,
                        frame: frame as u32,
                        t_us: fablex_bridge_api::breadcrumbs::now_us(),
                        arg: 0,
                    },
                );
                let rc = call_tick_guarded(
                    &plugin.mod_id_c,
                    c"on_tick",
                    Some(tick_fn),
                    plugin.vtable.plugin_ctx,
                    dt_seconds,
                );
                if rc != FablexStatus::Ok.as_i32() {
                    self.handle_native_fault(plugin, "on_tick", rc, Fault::NativeStatus, frame);
                }
            }
        }
    }

    fn is_plugin_running(&self, plugin: &LoadedNativePlugin) -> bool {
        plugin
            .supervisor
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .state()
            == SupervisorState::Running
    }

    fn handle_native_fault(
        &self,
        plugin: &LoadedNativePlugin,
        site: &str,
        status: i32,
        fault: Fault,
        frame: u64,
    ) {
        let action = {
            let mut sup = plugin.supervisor.lock().unwrap_or_else(|e| e.into_inner());
            sup.on_fault(fault, frame)
        };
        match action {
            SupervisorAction::Continue => {
                warn!(
                    mod_id = %plugin.mod_id,
                    site,
                    status,
                    "Native plugin callback returned failure status"
                );
            }
            SupervisorAction::Suspend { until_frame } => {
                fablex_bridge_api::breadcrumbs::record_point(
                    fablex_bridge_api::breadcrumbs::Boundary::Supervisor,
                    fablex_bridge_api::breadcrumbs::Mark {
                        mod_ix: plugin.mod_ix,
                        site: fablex_bridge_api::breadcrumbs::intern_site("supervisor.suspend"),
                        frame: frame as u32,
                        t_us: fablex_bridge_api::breadcrumbs::now_us(),
                        arg: until_frame,
                    },
                );
                if let Some(ref ctx) = self.host_ctx {
                    ctx.leases.release_mod(
                        &plugin.mod_id,
                        fablex_bridge_api::LeaseReleaseReason::Quarantine,
                    );
                    ctx.pipelines.set_mod_suspended(&plugin.mod_id, true);
                }
                let msg = format!(
                    "Native plugin '{}' suspended until frame {until_frame} after repeated {} faults (last: {site} status {status})",
                    plugin.mod_id,
                    fault.as_str()
                );
                if let Some(ref notices) = self.notices {
                    notices.push(
                        "FX-W430",
                        Some(plugin.mod_id.clone()),
                        NoticeSeverity::Warn,
                        msg,
                        frame,
                    );
                } else {
                    warn!(code = "FX-W430", mod_id = %plugin.mod_id, "{msg}");
                }
            }
            SupervisorAction::Quarantine { cause } => {
                fablex_bridge_api::breadcrumbs::record_point(
                    fablex_bridge_api::breadcrumbs::Boundary::Supervisor,
                    fablex_bridge_api::breadcrumbs::Mark {
                        mod_ix: plugin.mod_ix,
                        site: fablex_bridge_api::breadcrumbs::intern_site("supervisor.quarantine"),
                        frame: frame as u32,
                        t_us: fablex_bridge_api::breadcrumbs::now_us(),
                        arg: status as u64,
                    },
                );
                // Rule 5: stop calling and detach every registration + detour, keeping the DLL
                // mapped in memory (`plugin.library` is NOT dropped).
                self.detach_mod_subscriptions(&plugin.mod_id);
                crate::addressing::unhook_mod(&plugin.mod_id);
                let msg = format!(
                    "Native plugin '{}' quarantined after {} faults (last: {site} status {status}); hooks detached and DLL kept mapped",
                    plugin.mod_id,
                    cause.as_str()
                );
                if let Some(ref notices) = self.notices {
                    notices.push(
                        "FX-E401",
                        Some(plugin.mod_id.clone()),
                        NoticeSeverity::Error,
                        msg,
                        frame,
                    );
                } else {
                    error!(code = "FX-E401", mod_id = %plugin.mod_id, "{msg}");
                }
            }
            SupervisorAction::Resume => {}
        }
    }

    /// Unloads all Tier 3 native plugins in reverse load order (`on_unload` -> library unload).
    pub fn unload_all(&mut self) {
        self.bind_current_thread();
        while let Some(plugin) = self.plugins.pop() {
            self.unload_one(plugin);
        }
    }

    /// Unloads every plugin belonging to `mod_id` (reverse load order), leaving the others.
    pub fn unload_mod(&mut self, mod_id: &str) {
        self.bind_current_thread();
        let mut idx = self.plugins.len();
        while idx > 0 {
            idx -= 1;
            if self.plugins[idx].mod_id == mod_id {
                let plugin = self.plugins.remove(idx);
                self.unload_one(plugin);
            }
        }
    }

    fn unload_one(&self, mut plugin: LoadedNativePlugin) {
        let quarantined = plugin
            .supervisor
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .state()
            == SupervisorState::Quarantined;
        // Interfaces and leases go first: `on_unload` may free the handler state they point to,
        // and lease callbacks must never run after it.
        self.detach_mod_interfaces(&plugin.mod_id);
        if !quarantined {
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
        }
        // Drop subscriptions before the library goes away so nothing calls into unloaded code.
        self.detach_mod_subscriptions(&plugin.mod_id);
        crate::addressing::unhook_mod(&plugin.mod_id);
        if quarantined {
            // Rule 5: never call `FreeLibrary` on a quarantined plugin DLL.
            if let Some(lib) = plugin.library.take() {
                core::mem::forget(lib);
            }
        }
        drop(plugin);
    }

    #[cfg(test)]
    pub(crate) fn host_api_for_tests(&self) -> &FablexHostApi {
        self.host_api.as_deref().expect("host api")
    }

    /// The unload path's first step (interfaces and leases), for tests without a DLL.
    #[cfg(test)]
    pub(crate) fn release_leases_for_tests(&self, mod_id: &str) {
        self.detach_mod_interfaces(mod_id);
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

/// Win32 `LoadLibraryExW` flags placing the plugin's own directory first on the dependency
/// search path (`#279`) without relying on the process's current working directory.
#[cfg(windows)]
const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR: u32 = 0x0000_0100;
#[cfg(windows)]
const LOAD_LIBRARY_SEARCH_DEFAULT_DIRS: u32 = 0x0000_1000;
#[cfg(windows)]
const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x0000_0008;

/// Returns an absolute path suitable for Win32 `LoadLibraryExW` (stripping the `\\?\`
/// verbatim prefix that `fs::canonicalize` adds on Windows, because `LoadLibraryExW` with
/// `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR` expects a normal Win32 path).
fn absolute_plugin_path(dll_path: &Path) -> std::path::PathBuf {
    let abs = std::fs::canonicalize(dll_path).unwrap_or_else(|_| {
        if dll_path.is_absolute() {
            dll_path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(dll_path))
                .unwrap_or_else(|_| dll_path.to_path_buf())
        }
    });
    #[cfg(windows)]
    {
        if let Some(s) = abs.to_str() {
            if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
                return std::path::PathBuf::from(format!(r"\\{rest}"));
            }
            if let Some(rest) = s.strip_prefix(r"\\?\") {
                return std::path::PathBuf::from(rest);
            }
        }
    }
    abs
}

/// Loads a Tier 3 native plugin DLL with its own directory on the dependency search path
/// (`#279`) and attaches PE64 missing-DLL diagnostics on load failure (`#280`).
fn load_plugin_library(dll_path: &Path) -> Result<Library, String> {
    let abs_path = absolute_plugin_path(dll_path);

    #[cfg(windows)]
    let loaded: Result<Library, libloading::Error> = {
        let primary_flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS;
        // SAFETY: `abs_path` points to a validated mod plugin DLL path; `LoadLibraryExW`
        // searches the plugin's own folder before default system/application directories.
        match unsafe { libloading::os::windows::Library::load_with_flags(&abs_path, primary_flags) }
        {
            Ok(win_lib) => Ok(Library::from(win_lib)),
            Err(first_err) => {
                // Fallback for environments that reject the modern search flags (ERROR_INVALID_PARAMETER = 87).
                let is_invalid_param = std::io::Error::last_os_error().raw_os_error() == Some(87);
                if is_invalid_param {
                    // SAFETY: Fallback search flag with absolute plugin path.
                    unsafe {
                        libloading::os::windows::Library::load_with_flags(
                            &abs_path,
                            LOAD_WITH_ALTERED_SEARCH_PATH,
                        )
                    }
                    .map(Library::from)
                } else {
                    Err(first_err)
                }
            }
        }
    };

    #[cfg(not(windows))]
    let loaded: Result<Library, libloading::Error> = {
        // SAFETY: `abs_path` points to a validated mod plugin library path.
        unsafe { Library::new(&abs_path) }
    };

    loaded.map_err(|e| format_plugin_load_error(dll_path, &abs_path, &e))
}

/// Formats a plugin load failure, inspecting PE64 imports (`#280`) so Win32 error 126
/// ("The specified module could not be found") names the missing DLL(s) and hints.
fn format_plugin_load_error(
    original_path: &Path,
    abs_path: &Path,
    err: &libloading::Error,
) -> String {
    let mut msg = format!("failed loading plugin '{}': {err}", original_path.display());
    if abs_path.is_file() {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        let extra: Vec<&Path> = exe_dir.as_deref().into_iter().collect();
        let dep_report = fablex_scene::dll_deps::check_plugin_dependencies(abs_path, &extra);
        if let Some(missing) = dep_report.format_missing_summary() {
            msg.push_str(&format!(" — missing DLL dependency: {missing}"));
        }
    }
    msg
}

/// What FableExt's C guard returns for a missing callback; Sledgehammer's guards take a
/// function, so the loader returns the same value itself.
#[cfg(windows)]
const NULL_CALLBACK_STATUS: i32 = -1;

/// Native plugin calls go through Sledgehammer's SEH guard (`sh_seh_*`) on
/// `[core] runtime = "sledgehammer"`, so faults reach Sledgehammer's crashwatch, and
/// through FableExt's own (`fablex_seh_*`) otherwise.
#[cfg(windows)]
fn sledgehammer_guards() -> bool {
    crate::core_runtime::active_runs_on_sledgehammer(crate::SledgehammerPart::Seh)
}

fn call_ptr1_guarded(
    mod_id_c: &CString,
    site_c: &std::ffi::CStr,
    func: Option<unsafe extern "C" fn(*mut c_void) -> i32>,
    ctx: *mut c_void,
) -> i32 {
    let mod_ix = fablex_bridge_api::breadcrumbs::mod_index(mod_id_c.to_str().unwrap_or(""));
    let site = fablex_bridge_api::breadcrumbs::intern_site(site_c.to_str().unwrap_or("native"));
    let _crumb = fablex_bridge_api::breadcrumbs::CrumbGuard::enter_global(
        fablex_bridge_api::breadcrumbs::Boundary::NativeCallback,
        fablex_bridge_api::breadcrumbs::Mark {
            mod_ix,
            site,
            frame: fablex_bridge_api::breadcrumbs::current_frame(),
            t_us: fablex_bridge_api::breadcrumbs::now_us(),
            arg: 0,
        },
    );
    #[cfg(windows)]
    {
        if sledgehammer_guards() {
            let Some(f) = func else {
                return NULL_CALLBACK_STATUS;
            };
            // SAFETY: `f` is the plugin's own callback for `ctx`, as on the fablex path.
            return unsafe { sledgehammer_seh::call_ptr1(mod_id_c, site_c, f, ctx) };
        }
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
    let mod_ix = fablex_bridge_api::breadcrumbs::mod_index(mod_id_c.to_str().unwrap_or(""));
    let site = fablex_bridge_api::breadcrumbs::intern_site(site_c.to_str().unwrap_or("native"));
    let _crumb = fablex_bridge_api::breadcrumbs::CrumbGuard::enter_global(
        fablex_bridge_api::breadcrumbs::Boundary::NativeCallback,
        fablex_bridge_api::breadcrumbs::Mark {
            mod_ix,
            site,
            frame: fablex_bridge_api::breadcrumbs::current_frame(),
            t_us: fablex_bridge_api::breadcrumbs::now_us(),
            arg: 0,
        },
    );
    #[cfg(windows)]
    {
        if sledgehammer_guards() {
            let Some(f) = func else {
                return NULL_CALLBACK_STATUS;
            };
            // SAFETY: `f` is the plugin's own callback for these arguments.
            return unsafe { sledgehammer_seh::call_ptr2(mod_id_c, site_c, f, arg0, arg1) };
        }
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
        if sledgehammer_guards() {
            let Some(f) = func else {
                return NULL_CALLBACK_STATUS;
            };
            // SAFETY: `f` is the plugin's own tick callback for `ctx`.
            return unsafe { sledgehammer_seh::call_tick(mod_id_c, site_c, f, ctx, dt_seconds) };
        }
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

/// Validates a plugin-populated `FablexPluginVTable` header (`struct_size` >= `MIN_REQUIRED_SIZE`
/// and `abi_major` / `abi_minor` compatibility).
pub(crate) fn validate_plugin_vtable_header(
    mod_id: &str,
    vtable: &FablexPluginVTable,
) -> Result<(), String> {
    if (vtable.struct_size as usize) < FablexPluginVTable::MIN_REQUIRED_SIZE {
        return Err(format!(
            "plugin vtable struct_size {} is too small for '{mod_id}' (expected >= {})",
            vtable.struct_size,
            FablexPluginVTable::MIN_REQUIRED_SIZE
        ));
    }
    match check_abi_for_host(vtable.abi_major, vtable.abi_minor) {
        AbiCompatibility::Compatible => Ok(()),
        AbiCompatibility::PluginTooOld => Err(format!(
            "incompatible plugin ABI {}.{} for '{mod_id}' (host supports {}.{}..={}.{}): update the mod",
            vtable.abi_major,
            vtable.abi_minor,
            FABLEX_ABI_MIN_MAJOR,
            FABLEX_ABI_MIN_MINOR,
            FABLEX_ABI_MAJOR,
            FABLEX_ABI_MINOR
        )),
        AbiCompatibility::HostTooOld => Err(format!(
            "incompatible plugin ABI {}.{} for '{mod_id}' (host supports {}.{}..={}.{}): update FableExt",
            vtable.abi_major,
            vtable.abi_minor,
            FABLEX_ABI_MIN_MAJOR,
            FABLEX_ABI_MIN_MINOR,
            FABLEX_ABI_MAJOR,
            FABLEX_ABI_MINOR
        )),
    }
}

/// Invokes an arbitrary host -> native plugin callback closure under `CrumbGuard` + C SEH
/// attribution (`fablex_seh_call_ptr1` or `sledgehammer_seh::call_ptr1` on Windows).
pub(crate) fn call_closure_seh_guarded<F: FnOnce() -> i32>(
    mod_id_c: &CString,
    site_c: &std::ffi::CStr,
    f: F,
) -> i32 {
    unsafe extern "C" fn trampoline<F: FnOnce() -> i32>(raw: *mut c_void) -> i32 {
        if raw.is_null() {
            return FablexStatus::ErrInternal.as_i32();
        }
        // SAFETY: `raw` points to stack-owned `Option<F>` valid for this single synchronous call.
        let slot = unsafe { &mut *raw.cast::<Option<F>>() };
        let Some(cb) = slot.take() else {
            return FablexStatus::ErrInternal.as_i32();
        };
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(cb))
            .unwrap_or(FablexStatus::ErrInternal.as_i32())
    }
    let mut slot: Option<F> = Some(f);
    let slot_ptr: *mut Option<F> = &mut slot;
    call_ptr1_guarded(mod_id_c, site_c, Some(trampoline::<F>), slot_ptr.cast())
}

pub(crate) fn catch_host_status<F: FnOnce() -> FablexStatus>(f: F) -> FablexStatus {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(FablexStatus::ErrInternal)
}

pub(crate) fn catch_host_ptr<F: FnOnce() -> *const c_void>(f: F) -> *const c_void {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(core::ptr::null())
}

pub(crate) fn catch_host_bool<F: FnOnce() -> bool>(f: F) -> bool {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(false)
}

/// Checks frame-thread affinity when `host_ctx` is non-null.
pub(crate) unsafe fn check_frame_thread_if_ctx(host_ctx: *mut c_void) -> Result<(), FablexStatus> {
    if let Some(ctx) = unsafe { host_ctx_ref(host_ctx) } {
        ctx.interop_state.check_frame_thread()?;
    }
    Ok(())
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
    catch_host_status(|| {
        let Ok(m) = (unsafe { mod_id.as_str() }) else {
            return FablexStatus::ErrInvalidArg;
        };
        let Ok(text) = (unsafe { msg.as_str() }) else {
            return FablexStatus::ErrInvalidArg;
        };
        let level_str = match level {
            FablexLogLevel::Trace => {
                info!(target: "fablex_native_mod_log", mod_id = m, "{text}");
                "trace"
            }
            FablexLogLevel::Debug => {
                info!(target: "fablex_native_mod_log", mod_id = m, "{text}");
                "debug"
            }
            FablexLogLevel::Info => {
                info!(target: "fablex_native_mod_log", mod_id = m, "{text}");
                "info"
            }
            FablexLogLevel::Warn => {
                warn!(target: "fablex_native_mod_log", mod_id = m, "{text}");
                "warn"
            }
            FablexLogLevel::Error => {
                error!(target: "fablex_native_mod_log", mod_id = m, "{text}");
                "error"
            }
        };
        crate::runtime_log::enqueue_mod_log("native", m, level_str, text);
        FablexStatus::Ok
    })
}

unsafe extern "C" fn host_emit_event(
    host_ctx: *mut c_void,
    _mod_id: FablexStr,
    topic: FablexStr,
    json_payload: FablexStr,
) -> FablexStatus {
    catch_host_status(|| {
        let Some(ctx) = (unsafe { host_ctx_ref(host_ctx) }) else {
            return FablexStatus::ErrInvalidArg;
        };
        if let Err(st) = ctx.interop_state.check_frame_thread() {
            return st;
        }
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
    })
}

unsafe extern "C" fn host_subscribe_event(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    topic: FablexStr,
    cb: FablexEventCallbackFn,
    user_data: *mut c_void,
    out_handle: *mut FablexCallbackHandle,
) -> FablexStatus {
    catch_host_status(|| {
        let Some(ctx) = (unsafe { host_ctx_ref(host_ctx) }) else {
            return FablexStatus::ErrInvalidArg;
        };
        if let Err(st) = ctx.interop_state.check_frame_thread() {
            return st;
        }
        let Ok(mod_str) = (unsafe { mod_id.as_str() }) else {
            return FablexStatus::ErrInvalidArg;
        };
        let Ok(mod_id_c) = CString::new(mod_str) else {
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
                let _ = call_closure_seh_guarded(&mod_id_c, c"event_callback", || {
                    unsafe {
                        func(
                            ud as *mut c_void,
                            FablexStr::from_str(&topic_owned),
                            FablexStr::from_str(&json),
                        );
                    }
                    0
                });
            }),
        ) else {
            return FablexStatus::ErrInvalidArg;
        };
        if !out_handle.is_null() {
            unsafe { *out_handle = FablexCallbackHandle(sub_id) };
        }
        FablexStatus::Ok
    })
}

unsafe extern "C" fn host_cosave_get(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    key: FablexStr,
    out_buf: *mut u8,
    buf_cap: usize,
    out_len: *mut usize,
) -> FablexStatus {
    catch_host_status(|| {
        let Some(ctx) = (unsafe { host_ctx_ref(host_ctx) }) else {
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
        let Ok(scoped) = store.scoped(mod_str) else {
            return FablexStatus::ErrInvalidArg;
        };
        match scoped.get(key_str) {
            Ok(Some(bytes)) => unsafe { copy_bytes_two_call(bytes, out_buf, buf_cap, out_len) },
            Ok(None) => FablexStatus::ErrNotFound,
            Err(_) => FablexStatus::ErrInvalidArg,
        }
    })
}

unsafe extern "C" fn host_cosave_set(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    key: FablexStr,
    value: FablexBytes,
) -> FablexStatus {
    catch_host_status(|| {
        let Some(ctx) = (unsafe { host_ctx_ref(host_ctx) }) else {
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
        if fablex_sdk::validate_cosave_slug(key_str).is_err() {
            return FablexStatus::ErrInvalidArg;
        }
        if ctx.interop_state.save_disabled(mod_str) {
            return FablexStatus::ErrPermissionDenied;
        }
        let mut store = ctx.cosave.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(mut scoped) = store.scoped_mut(mod_str) else {
            return FablexStatus::ErrInvalidArg;
        };
        let result =
            crate::native_interop::cosave_value(bytes).and_then(|value| scoped.set(key_str, value));
        drop(store);
        crate::native_interop::cosave_write_status(mod_str, result)
    })
}

unsafe extern "C" fn host_cosave_delete(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    key: FablexStr,
) -> FablexStatus {
    catch_host_status(|| {
        let Some(ctx) = (unsafe { host_ctx_ref(host_ctx) }) else {
            return FablexStatus::ErrInvalidArg;
        };
        if let Err(st) = ctx.interop_state.check_frame_thread() {
            return st;
        }
        let (Ok(mod_str), Ok(key_str)) = (unsafe { mod_id.as_str() }, unsafe { key.as_str() })
        else {
            return FablexStatus::ErrInvalidArg;
        };
        if fablex_sdk::validate_cosave_slug(key_str).is_err() {
            return FablexStatus::ErrInvalidArg;
        }
        if ctx.interop_state.save_disabled(mod_str) {
            return FablexStatus::ErrPermissionDenied;
        }
        let mut store = ctx.cosave.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(mut scoped) = store.scoped_mut(mod_str) else {
            return FablexStatus::ErrInvalidArg;
        };
        match scoped.delete(key_str) {
            Ok(true) => FablexStatus::Ok,
            Ok(false) => FablexStatus::ErrNotFound,
            Err(_) => FablexStatus::ErrInvalidArg,
        }
    })
}

unsafe extern "C" fn host_get_config_toml(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    out_buf: *mut u8,
    buf_cap: usize,
    out_len: *mut usize,
) -> FablexStatus {
    catch_host_status(|| {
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
        unsafe { copy_bytes_two_call(toml_str.as_bytes(), out_buf, buf_cap, out_len) }
    })
}

unsafe extern "C" fn host_query_domain(
    host_ctx: *mut c_void,
    domain_id: u32,
    min_version: u32,
) -> *const c_void {
    catch_host_ptr(|| {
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
    })
}

unsafe extern "C" fn host_actuate(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    name: FablexStr,
    args_json: FablexStr,
    out_buf: *mut u8,
    buf_cap: usize,
    out_len: *mut usize,
) -> FablexStatus {
    catch_host_status(|| {
        let Some(ctx) = (unsafe { host_ctx_ref(host_ctx) }) else {
            return FablexStatus::ErrInvalidArg;
        };
        if let Err(st) = ctx.interop_state.check_frame_thread() {
            return st;
        }
        let (Ok(mod_str), Ok(name_str), Ok(args_str)) = (
            unsafe { mod_id.as_str() },
            unsafe { name.as_str() },
            unsafe { args_json.as_str() },
        ) else {
            return FablexStatus::ErrInvalidArg;
        };
        let args: serde_json::Value = if args_str.trim().is_empty() {
            serde_json::json!({})
        } else {
            let Ok(parsed) = serde_json::from_str(args_str) else {
                return FablexStatus::ErrInvalidArg;
            };
            parsed
        };
        let outcome = match &ctx.actuator {
            Some(f) => f(mod_str, name_str, &args),
            None => {
                let persistence = fablex_bridge_api::ActuatorKind::parse(name_str)
                    .map_or(fablex_bridge_api::PersistenceClass::Ephemeral, |k| {
                        k.default_persistence()
                    });
                fablex_bridge_api::ActuatorOutcome::unavailable(
                    persistence,
                    format!("actuator '{name_str}' is unavailable in this host context"),
                )
            }
        };
        let Ok(bytes) = serde_json::to_vec(&outcome) else {
            return FablexStatus::ErrInternal;
        };
        unsafe { copy_bytes_two_call(&bytes, out_buf, buf_cap, out_len) }
    })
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
mod interop_tests {
    //! Native ↔ Lua-side interop through the real host API table (ABI 0.2 fields).

    use std::ffi::c_void;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use fablex_abi::{FablexBytes, FablexStatus, FablexStr};
    use fablex_bridge_api::CapabilitySet;
    use fablex_script::{EventBus, InteropRegistry, ProviderKind};
    use fablex_sdk::CoSaveStore;
    use serde_json::json;

    use super::{NativeHostContext, NativePluginManager};

    static NATIVE_CALLS: AtomicUsize = AtomicUsize::new(0);

    /// Native provider: echoes `{"method": m, "args": args}`.
    unsafe extern "C" fn echo_invoke(
        _ctx: *mut c_void,
        method: FablexStr,
        args_json: FablexStr,
        out_buf: *mut u8,
        buf_cap: usize,
        out_len: *mut usize,
    ) -> FablexStatus {
        NATIVE_CALLS.fetch_add(1, Ordering::SeqCst);
        let method = unsafe { method.as_str() }.unwrap_or("");
        let args: serde_json::Value =
            serde_json::from_str(unsafe { args_json.as_str() }.unwrap_or("null"))
                .unwrap_or_default();
        let out = json!({ "method": method, "args": args }).to_string();
        unsafe { super::copy_bytes_two_call(out.as_bytes(), out_buf, buf_cap, out_len) }
    }

    fn manager() -> (NativePluginManager, Arc<InteropRegistry>) {
        let interop = Arc::new(InteropRegistry::new());
        interop.set_capabilities(&CapabilitySet::new());
        let mgr = NativePluginManager::new(NativeHostContext {
            event_bus: Arc::new(EventBus::new()),
            cosave: Arc::new(Mutex::new(CoSaveStore::new())),
            merged_configs: Mutex::new(Default::default()),
            domain_available: [false; 6],
            interop: Arc::clone(&interop),
            leases: Arc::new(fablex_bridge_api::LeaseService::new()),
            morphs: crate::native_morphs::test_morph_host(),
            pipelines: Arc::new(fablex_scene::PipelineRegistry::new()),
            interop_state: crate::native_interop::NativeInteropState::default(),
            pipeline_state: crate::native_pipelines::NativePipelineState::default(),
            actuator: None,
        });
        (mgr, interop)
    }

    #[test]
    #[allow(unsafe_code)]
    fn native_and_lua_side_providers_call_each_other_through_the_host_table() {
        let (mgr, interop) = manager();
        let api = mgr.host_api.as_deref().expect("host api");
        let provide = api.provide_interface.expect("provide_interface");
        let call = api.call_interface.expect("call_interface");
        let s = FablexStr::from_str;

        // Outside on_register, provide is refused.
        let st = unsafe {
            provide(
                api.host_ctx,
                s("nat_mod"),
                s("bodies"),
                s("1.2.0"),
                Some(echo_invoke),
                core::ptr::null_mut(),
                core::ptr::null(),
            )
        };
        assert_eq!(st, FablexStatus::ErrPermissionDenied);

        mgr.set_loading(Some("nat_mod"));
        let st = unsafe {
            provide(
                api.host_ctx,
                s("nat_mod"),
                s("bodies"),
                s("1.2.0"),
                Some(echo_invoke),
                core::ptr::null_mut(),
                core::ptr::null(),
            )
        };
        mgr.set_loading(None);
        assert_eq!(st, FablexStatus::Ok);

        // A Lua mod calls the native provider (the path fablex.interop.call takes).
        let got = interop
            .call(
                "lua_mod",
                "nat_mod/bodies",
                Some("^1.1"),
                "list",
                &json!({ "n": 1 }),
            )
            .expect("lua -> native call");
        assert_eq!(got, json!({ "method": "list", "args": { "n": 1 } }));
        assert!(interop
            .call(
                "lua_mod",
                "nat_mod/bodies",
                Some("^2"),
                "list",
                &json!(null)
            )
            .is_err());

        // A Lua-side provider, called from native with a too-small first buffer.
        let lua_calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&lua_calls);
        interop
            .provide(
                "lua_mod",
                "stats",
                "1.0.0",
                ProviderKind::Lua,
                vec!["get".to_owned()],
                Arc::new(move |_m: &str, args: &serde_json::Value| {
                    counter.fetch_add(1, Ordering::SeqCst);
                    Ok(json!({ "echo": args, "pad": "x".repeat(64) }))
                }),
                0,
            )
            .expect("lua provide");
        let mut small = [0u8; 8];
        let mut len = 0usize;
        let st = unsafe {
            call(
                api.host_ctx,
                s("nat_mod"),
                s("lua_mod/stats"),
                s("^1"),
                s("get"),
                s("{\"k\":2}"),
                small.as_mut_ptr(),
                small.len(),
                &mut len,
            )
        };
        assert_eq!(st, FablexStatus::ErrBufferTooSmall);
        let mut buf = vec![0u8; len];
        let st = unsafe {
            call(
                api.host_ctx,
                s("nat_mod"),
                s("lua_mod/stats"),
                s("^1"),
                s("get"),
                s("{\"k\":2}"),
                buf.as_mut_ptr(),
                buf.len(),
                &mut len,
            )
        };
        assert_eq!(st, FablexStatus::Ok);
        let v: serde_json::Value = serde_json::from_slice(&buf[..len]).expect("json");
        assert_eq!(v["echo"], json!({ "k": 2 }));
        assert_eq!(
            lua_calls.load(Ordering::SeqCst),
            1,
            "provider runs once per two-call"
        );

        // Unknown method on a declared method list.
        let st = unsafe {
            call(
                api.host_ctx,
                s("nat_mod"),
                s("lua_mod/stats"),
                s("^1"),
                s("nope"),
                s("null"),
                buf.as_mut_ptr(),
                buf.len(),
                &mut len,
            )
        };
        assert_eq!(st, FablexStatus::ErrNotFound);

        // Capabilities.
        let has = api.has_capability.expect("has_capability");
        assert!(unsafe { has(api.host_ctx, s("core.interop")) });
        assert!(!unsafe { has(api.host_ctx, s("bodies.assign")) });

        // Unload removes the native interface.
        mgr.detach_mod_interfaces("nat_mod");
        assert!(interop
            .call("lua_mod", "nat_mod/bodies", None, "list", &json!(null))
            .is_err());
    }

    #[test]
    #[allow(unsafe_code)]
    fn native_combined_budget_refuses_global_and_actor_growth() {
        let (mgr, _) = manager();
        let store = &mgr.host_ctx.as_ref().unwrap().cosave;
        store.lock().unwrap().set_mod_total_limit(13);
        store.lock().unwrap().set_journal_enabled(true);
        // SAFETY: the manager owns the host table and remains alive through these calls.
        let api = unsafe { fablex_sdk::HostApi::from_raw(mgr.host_api_for_tests()) }.unwrap();
        let scoped = api.cosave_for("nat_mod").unwrap();
        scoped.set("x", b"a").unwrap(); // 10 bytes with namespace
        let actor = scoped.actor(77).unwrap();
        actor.set("y", b"ab").unwrap();
        let before = store.lock().unwrap().clone();
        assert_eq!(before.journal().len(), 2);
        for e in [
            scoped.set("x", b"ab").unwrap_err(),
            actor.set("y", b"abc").unwrap_err(),
        ] {
            assert_eq!(e.to_status(), FablexStatus::ErrQuotaExceeded);
        }
        // The SDK checks large global writes locally. Call both ABI slots directly
        // to verify the host status when the value and combined limits overlap.
        let raw = mgr.host_api_for_tests();
        let large = vec![0; fablex_sdk::MAX_COSAVE_VALUE_BYTES + 1];
        let bytes = FablexBytes::from_slice(&large);
        let id = FablexStr::from_str("nat_mod");
        // SAFETY: the manager and byte slice outlive both synchronous host calls.
        let statuses = unsafe {
            [
                raw.cosave_set.unwrap()(raw.host_ctx, id, FablexStr::from_str("x"), bytes),
                raw.cosave_actor_set.unwrap()(
                    raw.host_ctx,
                    id,
                    77,
                    FablexStr::from_str("y"),
                    bytes,
                ),
            ]
        };
        assert_eq!(statuses, [FablexStatus::ErrQuotaExceeded; 2]);
        assert_eq!(scoped.get("x").unwrap().as_deref(), Some(b"a".as_slice()));
        assert_eq!(actor.get("y").unwrap().as_deref(), Some(b"ab".as_slice()));
        let store = store.lock().unwrap();
        assert_eq!(store.mod_total_bytes("nat_mod"), 13);
        assert_eq!(
            *store, before,
            "a refused write changed data, usage or journal"
        );
    }

    #[test]
    #[allow(unsafe_code)]
    fn native_per_actor_cosave_round_trip() {
        let (mgr, _interop) = manager();
        let api = mgr.host_api.as_deref().expect("host api");
        let s = FablexStr::from_str;
        let set = api.cosave_actor_set.expect("set");
        let get = api.cosave_actor_get.expect("get");
        let del = api.cosave_actor_delete.expect("delete");
        let value = b"calm";
        let st = unsafe {
            set(
                api.host_ctx,
                s("nat_mod"),
                77,
                s("mood"),
                FablexBytes {
                    ptr: value.as_ptr(),
                    len: value.len(),
                },
            )
        };
        assert_eq!(st, FablexStatus::Ok);
        let mut buf = [0u8; 16];
        let mut len = 0usize;
        assert_eq!(
            unsafe {
                get(
                    api.host_ctx,
                    s("nat_mod"),
                    77,
                    s("mood"),
                    buf.as_mut_ptr(),
                    buf.len(),
                    &mut len,
                )
            },
            FablexStatus::Ok
        );
        assert_eq!(&buf[..len], value);
        // Other mods and other actors see nothing.
        assert_eq!(
            unsafe {
                get(
                    api.host_ctx,
                    s("other_mod"),
                    77,
                    s("mood"),
                    buf.as_mut_ptr(),
                    buf.len(),
                    &mut len,
                )
            },
            FablexStatus::ErrNotFound
        );
        assert_eq!(
            unsafe {
                get(
                    api.host_ctx,
                    s("nat_mod"),
                    78,
                    s("mood"),
                    buf.as_mut_ptr(),
                    buf.len(),
                    &mut len,
                )
            },
            FablexStatus::ErrNotFound
        );
        // Actor 0 is invalid.
        assert_ne!(
            unsafe {
                set(
                    api.host_ctx,
                    s("nat_mod"),
                    0,
                    s("mood"),
                    FablexBytes {
                        ptr: value.as_ptr(),
                        len: value.len(),
                    },
                )
            },
            FablexStatus::Ok
        );
        assert_eq!(
            unsafe { del(api.host_ctx, s("nat_mod"), 77, s("mood")) },
            FablexStatus::Ok
        );
        assert_eq!(
            unsafe {
                get(
                    api.host_ctx,
                    s("nat_mod"),
                    77,
                    s("mood"),
                    buf.as_mut_ptr(),
                    buf.len(),
                    &mut len,
                )
            },
            FablexStatus::ErrNotFound
        );
    }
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

    #[test]
    #[allow(unsafe_code)]
    fn failing_native_plugin_is_suspended_then_quarantined_and_its_detour_is_removed() {
        let _runtime_guard = crate::RUNTIME_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        use std::collections::BTreeMap;
        use std::ffi::c_void;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};

        use fablex_abi::{FablexPluginVTable, FablexStatus};
        use fablex_addrlib::Addressing as _;
        use fablex_bridge_api::{GameBuildInfo, LeaseService};
        use fablex_scene::PipelineRegistry;
        use fablex_script::{EventBus, InteropRegistry, SupervisorPolicy, SupervisorState};
        use fablex_sdk::CoSaveStore;

        use crate::addressing::{set_active, AddressingHost, HookBackend};
        use crate::native_loader::{NativeHostContext, NativePluginManager};
        use crate::notices::NoticeQueue;

        struct TestHookBackend;
        impl HookBackend for TestHookBackend {
            fn create(&self, target: usize, _detour: usize) -> Result<usize, String> {
                Ok(target)
            }
            fn enable(&self, _target: usize) -> Result<(), String> {
                Ok(())
            }
            fn disable(&self, _target: usize) -> Result<(), String> {
                Ok(())
            }
        }

        static TICK_CALLS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "C" fn failing_tick(_ctx: *mut c_void, _dt: f32) -> FablexStatus {
            TICK_CALLS.fetch_add(1, Ordering::AcqRel);
            FablexStatus::ErrInternal
        }

        // Install a mock addressing host and a native hook owned by `bad_native`.
        let addr_host = Arc::new(AddressingHost::from_parts(
            None,
            0x1_4000_0000,
            GameBuildInfo::default(),
            Box::new(TestHookBackend),
        ));
        let target_addr: u64 = 0x1_4000_1234;
        addr_host
            .hook_native("bad_native", target_addr, 0xDEAD_BEEF)
            .expect("install native detour");
        assert_eq!(addr_host.active_hooks().len(), 1);
        set_active(Some(Arc::clone(&addr_host)));

        let notices = Arc::new(NoticeQueue::new());
        let mut mgr = NativePluginManager::new(NativeHostContext {
            event_bus: Arc::new(EventBus::new()),
            cosave: Arc::new(Mutex::new(CoSaveStore::new())),
            merged_configs: Mutex::new(BTreeMap::new()),
            domain_available: [false; 6],
            interop: Arc::new(InteropRegistry::new()),
            leases: Arc::new(LeaseService::new()),
            morphs: crate::native_morphs::test_morph_host(),
            pipelines: Arc::new(PipelineRegistry::new()),
            interop_state: crate::native_interop::NativeInteropState::default(),
            pipeline_state: crate::native_pipelines::NativePipelineState::default(),
            actuator: None,
        });
        mgr.set_notices(Arc::clone(&notices));
        mgr.set_supervisor_policy(SupervisorPolicy {
            window_frames: 600,
            strikes_to_suspend: 3,
            suspend_frames: 2,
            max_suspensions: 1,
            forgive_frames: 36_000,
        });

        let mut vtable = FablexPluginVTable::empty();
        vtable.on_tick = Some(failing_tick);
        TICK_CALLS.store(0, Ordering::Release);
        mgr.register_in_memory_plugin_for_tests("bad_native", vtable);

        // Frames 1..=3: 3 strikes -> Suspended until frame 5.
        for f in 1..=3 {
            mgr.tick_all_at_frame(f, 1.0 / 60.0);
        }
        assert_eq!(TICK_CALLS.load(Ordering::Acquire), 3);
        assert_eq!(
            mgr.plugin_supervisor_state("bad_native"),
            Some(SupervisorState::Suspended { until_frame: 5 })
        );

        // Frame 4: skipped while suspended.
        mgr.tick_all_at_frame(4, 1.0 / 60.0);
        assert_eq!(TICK_CALLS.load(Ordering::Acquire), 3);

        // Frames 5..=7: resumes on frame 5, fails 3 more times -> Quarantined on frame 7.
        for f in 5..=7 {
            mgr.tick_all_at_frame(f, 1.0 / 60.0);
        }
        assert_eq!(TICK_CALLS.load(Ordering::Acquire), 6);
        assert_eq!(
            mgr.plugin_supervisor_state("bad_native"),
            Some(SupervisorState::Quarantined)
        );
        // Detour must be gone from AddressingHost and subsequent ticks must never call it again.
        assert!(
            addr_host.active_hooks().is_empty(),
            "quarantined native plugin detour must be removed"
        );
        mgr.tick_all_at_frame(8, 1.0 / 60.0);
        assert_eq!(TICK_CALLS.load(Ordering::Acquire), 6);
        assert!(
            notices
                .history()
                .iter()
                .any(|n| n.code == "FX-W430" && n.mod_id.as_deref() == Some("bad_native")),
            "expected FX-W430 suspension notice: {:?}",
            notices.history()
        );
        assert!(
            notices
                .history()
                .iter()
                .any(|n| n.code == "FX-I430" && n.mod_id.as_deref() == Some("bad_native")),
            "expected FX-I430 resume notice: {:?}",
            notices.history()
        );
        set_active(None);
    }

    #[test]
    #[allow(unsafe_code)]
    fn host_actuate_round_trips_through_sdk_host_api() {
        use std::collections::BTreeMap;
        use std::sync::{Arc, Mutex};

        use fablex_bridge_api::{EngineBridge, LeaseService, MockEngineBridge};
        use fablex_scene::PipelineRegistry;
        use fablex_script::{ScriptHost, ScriptHostOptions};
        use fablex_sdk::{CoSaveStore, HostApi};

        use super::{NativeHostContext, NativePluginManager};

        let bridge = Arc::new(MockEngineBridge::new().with_mock_actuators());
        let cosave = Arc::new(Mutex::new(CoSaveStore::new()));
        let script_host = Arc::new(ScriptHost::new(ScriptHostOptions {
            engine_bridge: Arc::clone(&bridge) as Arc<dyn EngineBridge>,
            multiplexer: Arc::new(fablex_scene::CallbackMultiplexer::new()),
            cosave: Arc::clone(&cosave),
            config_override_dir: None,
        }));
        let sh = Arc::clone(&script_host);
        let mgr = NativePluginManager::new(NativeHostContext {
            event_bus: Arc::clone(script_host.event_bus()),
            cosave: Arc::clone(&cosave),
            merged_configs: Mutex::new(BTreeMap::new()),
            domain_available: [false; 6],
            interop: Arc::clone(script_host.interop()),
            leases: Arc::new(LeaseService::new()),
            morphs: crate::native_morphs::test_morph_host(),
            pipelines: Arc::new(PipelineRegistry::new()),
            interop_state: crate::native_interop::NativeInteropState::default(),
            pipeline_state: crate::native_pipelines::NativePipelineState::default(),
            actuator: Some(Arc::new(move |m, n, a| sh.actuate(m, n, a))),
        });

        let api_ptr: *const fablex_abi::FablexHostApi = mgr.host_api_for_tests();
        let sdk = unsafe { HostApi::from_raw(api_ptr) }
            .expect("valid host api")
            .with_mod_id("native_hero")
            .expect("valid mod id");
        let raw_json = sdk
            .actuate(
                "AdjustGold",
                r#"{"amount": 100, "reason": "native_hero:loot"}"#,
            )
            .expect("actuate AdjustGold");
        let parsed: serde_json::Value = serde_json::from_str(&raw_json).expect("outcome JSON");
        assert_eq!(parsed["status"], "accepted");
        assert_eq!(parsed["persistence"], "vanilla_state");
        assert_eq!(parsed["result"]["applied"], 100);
    }

    #[test]
    fn load_plugin_library_error_names_missing_pe64_dependency() {
        let tmp = tempfile::tempdir().unwrap();
        let dll = tmp.path().join("broken_280.dll");
        std::fs::write(
            &dll,
            fablex_scene::dll_deps::build_synthetic_pe64_with_imports(&[
                "KERNEL32.dll",
                "missing_runtime_dep_280.dll",
            ]),
        )
        .unwrap();
        let err = super::load_plugin_library(&dll).unwrap_err();
        assert!(
            err.contains("missing_runtime_dep_280.dll"),
            "runtime load error should name missing DLL: {err}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_plugin_loads_helper_dll_from_own_folder_regardless_of_cwd() {
        let tmp = tempfile::tempdir().unwrap();
        let plugin_dir = tmp.path().join("mod_with_helper").join("plugins");
        let other_cwd = tmp.path().join("unrelated_cwd");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::create_dir_all(&other_cwd).unwrap();

        let helper_rs = tmp.path().join("fablex_test_helper_279.rs");
        let plugin_rs = tmp.path().join("fablex_test_plugin_279.rs");
        std::fs::write(
            &helper_rs,
            "#[no_mangle]\npub extern \"C\" fn helper_add_279(a: i32, b: i32) -> i32 { a + b }\n",
        )
        .unwrap();
        std::fs::write(
            &plugin_rs,
            "#[link(name = \"fablex_test_helper_279.dll\")]\n\
             extern \"C\" { fn helper_add_279(a: i32, b: i32) -> i32; }\n\
             #[no_mangle]\n\
             pub extern \"C\" fn call_helper_279() -> i32 { unsafe { helper_add_279(19, 23) } }\n",
        )
        .unwrap();

        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let helper_dll = plugin_dir.join("fablex_test_helper_279.dll");
        let plugin_dll = plugin_dir.join("fablex_test_plugin_279.dll");

        let out_helper = std::process::Command::new(&rustc)
            .args(["--crate-type=cdylib", "-o"])
            .arg(&helper_dll)
            .arg(&helper_rs)
            .output()
            .expect("invoke rustc for helper DLL");
        assert!(
            out_helper.status.success(),
            "rustc helper failed: {}",
            String::from_utf8_lossy(&out_helper.stderr)
        );

        let out_plugin = std::process::Command::new(&rustc)
            .args(["--crate-type=cdylib", "-L"])
            .arg(&plugin_dir)
            .arg("-o")
            .arg(&plugin_dll)
            .arg(&plugin_rs)
            .output()
            .expect("invoke rustc for plugin DLL");
        assert!(
            out_plugin.status.success(),
            "rustc plugin failed: {}",
            String::from_utf8_lossy(&out_plugin.stderr)
        );

        // Even with CWD elsewhere (never the plugin folder), `load_plugin_library` must find
        // `fablex_test_helper_279.dll` via `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR`.
        let prev_cwd = std::env::current_dir().unwrap();
        std::env::set_current_dir(&other_cwd).unwrap();
        let load_res = super::load_plugin_library(&plugin_dll);
        let _ = std::env::set_current_dir(&prev_cwd);

        let lib = load_res.expect("plugin with sibling helper DLL must load from plugin folder");
        unsafe {
            let sym: libloading::Symbol<'_, unsafe extern "C" fn() -> i32> = lib
                .get(b"call_helper_279\0")
                .expect("export call_helper_279");
            assert_eq!(sym(), 42);
        }
        drop(lib);

        // Copy the plugin into a separate folder WITHOUT the helper DLL: loading must fail
        // with Win32 error 126 and name `fablex_test_helper_279.dll` (`#280`).
        let isolated_dir = tmp.path().join("mod_missing_helper").join("plugins");
        std::fs::create_dir_all(&isolated_dir).unwrap();
        let isolated_plugin = isolated_dir.join("fablex_test_plugin_279.dll");
        std::fs::copy(&plugin_dll, &isolated_plugin).unwrap();
        let missing_err = super::load_plugin_library(&isolated_plugin).unwrap_err();
        assert!(
            missing_err.contains("fablex_test_helper_279.dll"),
            "missing helper error must name the helper DLL: {missing_err}"
        );
    }

    #[test]
    fn uninitialized_plugin_vtable_header_is_rejected() {
        use fablex_abi::FablexPluginVTable;
        let uninit = FablexPluginVTable::uninitialized_header();
        let err = super::validate_plugin_vtable_header("forgot_out_vtable", &uninit).unwrap_err();
        assert!(err.contains("struct_size 0 is too small"), "{err}");

        let valid = FablexPluginVTable::empty();
        assert!(super::validate_plugin_vtable_header("ok_plugin", &valid).is_ok());
    }

    #[test]
    #[allow(unsafe_code)]
    fn host_api_catches_panics_and_enforces_frame_thread_affinity() {
        use fablex_abi::{FablexHostApi, FablexLogLevel, FablexStatus, FablexStr};
        use fablex_bridge_api::LeaseService;
        use fablex_scene::PipelineRegistry;
        use fablex_script::{EventBus, InteropRegistry};
        use fablex_sdk::CoSaveStore;
        use std::collections::BTreeMap;
        use std::sync::{Arc, Mutex};

        use super::{NativeHostContext, NativePluginManager};

        let mut configs = BTreeMap::new();
        configs.insert("worker_mod".to_owned(), "rate = 5\n".to_owned());
        let mgr = NativePluginManager::new(NativeHostContext {
            event_bus: Arc::new(EventBus::new()),
            cosave: Arc::new(Mutex::new(CoSaveStore::new())),
            merged_configs: Mutex::new(configs),
            domain_available: [false; 6],
            interop: Arc::new(InteropRegistry::new()),
            leases: Arc::new(LeaseService::new()),
            morphs: crate::native_morphs::test_morph_host(),
            pipelines: Arc::new(PipelineRegistry::new()),
            interop_state: crate::native_interop::NativeInteropState::default(),
            pipeline_state: crate::native_pipelines::NativePipelineState::default(),
            actuator: Some(Arc::new(|_, _, _| panic!("simulated actuator panic"))),
        });
        let api: FablexHostApi = *mgr.host_api_for_tests();
        let s = FablexStr::from_str;

        // 1. Panicking actuator on the frame thread is caught and converted to ErrInternal.
        let mut len = 0usize;
        let panic_st = unsafe {
            (api.actuate.unwrap())(
                api.host_ctx,
                s("worker_mod"),
                s("AdjustGold"),
                s("{}"),
                core::ptr::null_mut(),
                0,
                &mut len,
            )
        };
        assert_eq!(panic_st, FablexStatus::ErrInternal);

        // 2. Off-thread calls: thread-safe functions succeed, frame-thread-only functions return ErrConflict.
        let api_copy = api;
        let raw_ctx = api_copy.host_ctx as usize;
        std::thread::spawn(move || {
            let ctx = raw_ctx as *mut core::ffi::c_void;
            // Thread-safe: log, get_config_toml, query_domain, has_capability, query_interface, get_build_info.
            assert_eq!(
                unsafe {
                    (api_copy.log.unwrap())(ctx, s("worker_mod"), FablexLogLevel::Info, s("hi"))
                },
                FablexStatus::Ok
            );
            let mut cfg_len = 0usize;
            assert_eq!(
                unsafe {
                    (api_copy.get_config_toml.unwrap())(
                        ctx,
                        s("worker_mod"),
                        core::ptr::null_mut(),
                        0,
                        &mut cfg_len,
                    )
                },
                FablexStatus::ErrBufferTooSmall
            );
            assert!(cfg_len > 0);
            assert!(unsafe { (api_copy.query_domain.unwrap())(ctx, 1, 1) }.is_null());
            let _ = unsafe { (api_copy.has_capability.unwrap())(ctx, s("core.interop")) };
            assert!(unsafe { (api_copy.query_interface.unwrap())(ctx, s("a/b"), s("")) }.is_null());
            let mut bi_len = 0usize;
            assert_eq!(
                unsafe {
                    (api_copy.get_build_info.unwrap())(ctx, core::ptr::null_mut(), 0, &mut bi_len)
                },
                FablexStatus::ErrBufferTooSmall
            );

            // Frame-thread-only calls must fail closed with ErrConflict off-thread.
            assert_eq!(
                unsafe { (api_copy.emit_event.unwrap())(ctx, s("worker_mod"), s("t"), s("{}")) },
                FablexStatus::ErrConflict
            );
            assert_eq!(
                unsafe {
                    (api_copy.cosave_get.unwrap())(
                        ctx,
                        s("worker_mod"),
                        s("k"),
                        core::ptr::null_mut(),
                        0,
                        &mut cfg_len,
                    )
                },
                FablexStatus::ErrConflict
            );
            assert_eq!(
                unsafe { (api_copy.lease_release.unwrap())(ctx, s("worker_mod"), 1) },
                FablexStatus::ErrConflict
            );
            assert_eq!(
                unsafe { (api_copy.morph_clear.unwrap())(ctx, s("worker_mod"), 1, s("")) },
                FablexStatus::ErrConflict
            );
            assert_eq!(
                unsafe { (api_copy.pipeline_remove.unwrap())(ctx, s("worker_mod"), 1) },
                FablexStatus::ErrConflict
            );
        })
        .join()
        .expect("worker thread must not panic");
    }
}
