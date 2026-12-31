//! Tier 3 native C ABI plugin loader (`libloading`) wrapped with MSVC C SEH attribution.

#![allow(unsafe_code)]

use std::collections::BTreeMap;
use std::ffi::{c_void, CString};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use fablex_abi::{
    check_abi_for_host, AbiCompatibility, FablexBytes, FablexCallbackHandle, FablexDomainId,
    FablexEventCallbackFn, FablexFrameTaskFn, FablexHostApi, FablexLogLevel, FablexPluginVTable,
    FablexStatus, FablexStr, FABLEX_ABI_MAJOR, FABLEX_ABI_MINOR, FABLEX_ABI_MIN_MAJOR,
    FABLEX_ABI_MIN_MINOR, FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1,
};
use fablex_bridge_api::ModSide;
use fablex_script::{
    EventBus, Fault, Supervisor, SupervisorAction, SupervisorPolicy, SupervisorState,
};
use fablex_sdk::CoSaveStore;
use libloading::Library;
use tracing::{error, info, warn};

use crate::notices::{NoticeQueue, NoticeSeverity};
use crate::timing::{timed_native_call, NativeTimings};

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
    /// Per-mod merged TOML configuration strings keyed by `mod_id` (shared with the settings menu).
    pub merged_configs: Arc<Mutex<BTreeMap<String, String>>>,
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
    /// Open windows, and the keyboard and mouse input native plugins read and capture.
    pub overlay: Arc<fablex_bridge_api::OverlayUiRegistry>,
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
            warn!(mod_id, "mod configuration could not be merged: {err}");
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
    /// The world became ready while the plugin was suspended, so it gets `on_world_ready` when
    /// it runs again.
    missed_world_ready: AtomicBool,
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

pub use crate::timing::NativeTickStats;

/// Registry managing loaded Tier 3 native plugins and SEH-guarded lifecycle invocations.
#[derive(Debug, Default)]
pub struct NativePluginManager {
    plugins: Vec<LoadedNativePlugin>,
    // Plugins keep pointers to both. They are in an `Arc` because moving a `Box`, as each move of
    // this manager does, invalidates the pointers taken from it before (Rust's aliasing rules).
    host_ctx: Option<Arc<NativeHostContext>>,
    host_api: Option<Arc<FablexHostApi>>,
    supervisor_policy: Mutex<SupervisorPolicy>,
    /// Shared per-mod worst supervisor state snapshot (`Quarantined > Suspended > Running`)
    /// so the F10 Mod Status panel can reflect live native plugin health without locking the runtime.
    shared_states: Arc<Mutex<BTreeMap<String, SupervisorState>>>,
    /// Time spent in each mod's native plugins, for `perf` and the F10 Mod Profiler (`#291`).
    timings: NativeTimings,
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
        let timings = host_ctx.interop_state.timings();
        let shared_states = host_ctx.interop_state.gate().states();
        let host_ctx = Arc::new(host_ctx);
        // The table is never written after this, so plugin threads may read it.
        #[allow(clippy::arc_with_non_send_sync)]
        let host_api = Arc::new(FablexHostApi {
            struct_size: core::mem::size_of::<FablexHostApi>() as u32,
            abi_major: FABLEX_ABI_MAJOR,
            abi_minor: FABLEX_ABI_MINOR,
            // The host functions only read through it: `NativeHostContext` locks what changes.
            host_ctx: Arc::as_ptr(&host_ctx).cast_mut().cast(),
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
            run_on_frame_thread: Some(host_run_on_frame_thread),
            unsubscribe_event: Some(host_unsubscribe_event),
            content_get: Some(host_content_get),
            content_list: Some(host_content_list),
            contract_ask: Some(host_contract_ask),
            contract_list: Some(host_contract_list),
            input_state: Some(crate::native_input::host_input_state),
            input_events: Some(crate::native_input::host_input_events),
            input_capture: Some(crate::native_input::host_input_capture),
        });
        Self {
            plugins: Vec::new(),
            host_ctx: Some(host_ctx),
            host_api: Some(host_api),
            supervisor_policy: Mutex::new(SupervisorPolicy::default()),
            shared_states,
            timings,
            frame_counter: AtomicU64::new(0),
            notices: None,
        }
    }

    /// Returns a shared handle to the live per-mod merged TOML config map exposed to plugins.
    #[must_use]
    pub fn merged_configs_handle(&self) -> Option<Arc<Mutex<BTreeMap<String, String>>>> {
        self.host_ctx
            .as_ref()
            .map(|ctx| Arc::clone(&ctx.merged_configs))
    }

    /// Returns a shared handle to per-mod native plugin supervisor states for the settings menu.
    #[must_use]
    pub fn supervisor_states_handle(&self) -> Arc<Mutex<BTreeMap<String, SupervisorState>>> {
        Arc::clone(&self.shared_states)
    }

    /// Returns a shared handle to the per-mod native timings for Mod Profiler (`#291`).
    #[must_use]
    pub fn timings_handle(&self) -> NativeTimings {
        Arc::clone(&self.timings)
    }

    /// Closes the timing frame. Returns the mods to report as slow (`FX-W413`), with their
    /// average time per frame in milliseconds.
    pub(crate) fn finish_timing_frame(&self, slow_mod: std::time::Duration) -> Vec<(String, f64)> {
        crate::timing::finish_frame(&self.timings, slow_mod)
    }

    fn start_timing(&self, mod_id: &str) {
        self.timings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(mod_id.to_owned())
            .or_default();
    }

    fn sync_mod_state(&self, mod_id: &str) {
        let mut worst: Option<SupervisorState> = None;
        for p in &self.plugins {
            if p.mod_id != mod_id {
                continue;
            }
            let st = p
                .supervisor
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .state();
            worst = Some(match (worst, st) {
                (Some(SupervisorState::Quarantined), _) | (_, SupervisorState::Quarantined) => {
                    SupervisorState::Quarantined
                }
                (
                    Some(SupervisorState::Suspended { until_frame: a }),
                    SupervisorState::Suspended { until_frame: b },
                ) => SupervisorState::Suspended {
                    until_frame: a.max(b),
                },
                (Some(s @ SupervisorState::Suspended { .. }), _)
                | (_, s @ SupervisorState::Suspended { .. }) => s,
                _ => SupervisorState::Running,
            });
        }
        let mut states = self.shared_states.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(st) = worst {
            states.insert(mod_id.to_owned(), st);
        } else {
            states.remove(mod_id);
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
            missed_world_ready: AtomicBool::new(false),
            library: None,
        });
        self.start_timing(mod_id);
        self.sync_mod_state(mod_id);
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
                    missed_world_ready: AtomicBool::new(false),
                    library: Some(lib),
                });
                self.start_timing(mod_id);
                self.sync_mod_state(mod_id);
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
            ctx.interop_state.block_and_drop_frame_tasks(mod_id);
            let _ = ctx.event_bus.detach_side(mod_id, ModSide::Native);
            self.detach_mod_interfaces(mod_id);
        }
    }

    /// Removes the mod's native interfaces, gives back the input it captured and ends its leases
    /// (undoing their effects, without calling it back) so nothing reaches its code any more.
    fn detach_mod_interfaces(&self, mod_id: &str) {
        if let Some(ref ctx) = self.host_ctx {
            let _ = ctx.interop.detach(mod_id, Some(ModSide::Native));
            ctx.leases.release_side(
                mod_id,
                ModSide::Native,
                fablex_bridge_api::LeaseReleaseReason::Unload,
            );
            ctx.overlay.plugin_input().release_mod(mod_id);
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
        let host_ptr: *const FablexHostApi = Arc::as_ptr(host_api);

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
        // SAFETY: the ABI requires `mod_id` to be empty or valid for the plugin's lifetime.
        validate_plugin_mod_id(mod_id, unsafe { vtable.mod_id.as_str() }.ok())?;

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
    /// A suspended plugin gets it when it runs again.
    pub fn fire_world_ready(&self) {
        self.bind_current_thread();
        let frame = self.frame_counter.load(Ordering::Acquire);
        for plugin in &self.plugins {
            let running = self.is_plugin_running(plugin);
            plugin.missed_world_ready.store(!running, Ordering::Release);
            if running {
                self.call_world_ready(plugin, frame);
            }
        }
    }

    /// A save is about to load: a plugin that resumes during the loading screen waits for the
    /// new world.
    pub(crate) fn begin_world_load(&self) {
        for plugin in &self.plugins {
            plugin.missed_world_ready.store(false, Ordering::Release);
        }
    }

    fn call_world_ready(&self, plugin: &LoadedNativePlugin, frame: u64) {
        let Some(cb) = plugin.vtable.on_world_ready else {
            return;
        };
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
            self.handle_native_fault(plugin, "on_world_ready", rc, Fault::NativeStatus, frame);
        }
    }

    /// Invokes `on_tick` on every loaded Tier 3 native plugin under the MSVC C SEH attribution shim,
    /// supervising failure statuses (`F-42`).
    pub fn tick_all(&self, dt_seconds: f32) {
        let frame = self.frame_counter.fetch_add(1, Ordering::AcqRel) + 1;
        self.tick_all_at_frame(frame, dt_seconds);
    }

    /// Drains and runs all callbacks queued via `FablexHostApi::run_on_frame_thread` on the
    /// current (frame) thread. Tasks of a suspended mod wait until it runs again.
    pub fn drain_frame_tasks(&self) {
        let Some(ref ctx) = self.host_ctx else {
            return;
        };
        for task in ctx.interop_state.take_frame_tasks() {
            let cb = task.callback;
            let ud = task.user_data;
            timed_native_call(
                &self.timings,
                &task.mod_id,
                || "frame task".to_owned(),
                || {
                    let _ = call_closure_seh_guarded(&task.mod_id_c, c"frame_task", || {
                        unsafe {
                            cb(ud as *mut c_void);
                        }
                        0
                    });
                },
            );
        }
    }

    /// Invokes `on_tick` on every loaded Tier 3 native plugin at explicit runtime `frame`,
    /// advancing per-plugin supervisors, skipping suspended/quarantined plugins, and detaching
    /// hooks on quarantine without unloading the DLL (`F-42`).
    pub fn tick_all_at_frame(&self, frame: u64, dt_seconds: f32) {
        self.bind_current_thread();
        self.frame_counter.store(frame, Ordering::Release);
        if let Some(ref ctx) = self.host_ctx {
            ctx.interop_state.forget_pending();
        }
        self.drain_frame_tasks();
        for plugin in &self.plugins {
            let resumed = {
                let mut sup = plugin.supervisor.lock().unwrap_or_else(|e| e.into_inner());
                sup.on_frame(frame) == SupervisorAction::Resume
            };
            if resumed {
                self.sync_mod_state(&plugin.mod_id);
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
                    ctx.pipelines
                        .set_side_suspended(&plugin.mod_id, ModSide::Native, false);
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
                // A plugin that is off for this save cannot give the player's keyboard back.
                if let Some(ref ctx) = self.host_ctx {
                    ctx.overlay.plugin_input().release_mod(&plugin.mod_id);
                }
                continue;
            }
            if plugin.missed_world_ready.swap(false, Ordering::AcqRel) {
                self.call_world_ready(plugin, frame);
                if !self.is_plugin_running(plugin) {
                    continue;
                }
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
                let rc = timed_native_call(
                    &self.timings,
                    &plugin.mod_id,
                    || "on_tick".to_owned(),
                    || {
                        call_tick_guarded(
                            &plugin.mod_id_c,
                            c"on_tick",
                            Some(tick_fn),
                            plugin.vtable.plugin_ctx,
                            dt_seconds,
                        )
                    },
                );
                if rc != FablexStatus::Ok.as_i32() {
                    self.handle_native_fault(plugin, "on_tick", rc, Fault::NativeStatus, frame);
                }
            }
        }
    }

    /// Not suspended or quarantined, and its mod is not off for the loaded save.
    fn is_plugin_running(&self, plugin: &LoadedNativePlugin) -> bool {
        let state = plugin
            .supervisor
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .state();
        state == SupervisorState::Running
            && self
                .host_ctx
                .as_ref()
                .is_none_or(|ctx| !ctx.interop_state.save_disabled(&plugin.mod_id))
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
                self.sync_mod_state(&plugin.mod_id);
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
                    ctx.leases.release_side(
                        &plugin.mod_id,
                        ModSide::Native,
                        fablex_bridge_api::LeaseReleaseReason::Quarantine,
                    );
                    ctx.overlay.plugin_input().release_mod(&plugin.mod_id);
                    ctx.pipelines
                        .set_side_suspended(&plugin.mod_id, ModSide::Native, true);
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
                self.sync_mod_state(&plugin.mod_id);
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
            let mod_id = plugin.mod_id.clone();
            self.unload_one(plugin);
            self.sync_mod_state(&mod_id);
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
        self.sync_mod_state(mod_id);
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

/// Status returned across all platforms when a guarded callback pointer is missing (`None`),
/// matching FableExt's Windows C SEH guard (`seh_guard.c`).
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
            None => NULL_CALLBACK_STATUS,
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
            None => NULL_CALLBACK_STATUS,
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
            None => NULL_CALLBACK_STATUS,
        }
    }
}

/// Refuses a plugin that names itself after another mod: it would log, read settings and write
/// save data under that name. A plugin that leaves the ID empty is accepted.
pub(crate) fn validate_plugin_mod_id(mod_id: &str, plugin_id: Option<&str>) -> Result<(), String> {
    match plugin_id {
        Some(id) if !id.is_empty() && id != mod_id => Err(format!(
            "the plugin calls itself '{id}', but its manifest.json says '{mod_id}'. The ID in \
             FABLEX_PLUGIN (C++) or mod_id() (Rust) must be the mod_id in manifest.json"
        )),
        _ => Ok(()),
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
    // SAFETY: `host_ctx` points to the `NativeHostContext` that stays alive for `NativePluginManager`.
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
        if let Err(st) = ctx.interop_state.check_may_change() {
            return st;
        }
        let Ok(topic_str) = (unsafe { topic.as_str() }) else {
            return FablexStatus::ErrInvalidArg;
        };
        let Ok(payload_str) = (unsafe { json_payload.as_str() }) else {
            return FablexStatus::ErrInvalidArg;
        };
        if fablex_script::is_reserved_topic(topic_str) {
            // Only the game and FableExt send these, as for `fablex.events.emit`.
            return FablexStatus::ErrPermissionDenied;
        }
        let payload = if payload_str.trim().is_empty() {
            serde_json::Value::Null
        } else {
            let Ok(parsed) = serde_json::from_str(payload_str) else {
                return FablexStatus::ErrInvalidArg;
            };
            parsed
        };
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
        let ud = user_data as usize;
        let timings = ctx.interop_state.timings();
        let gate = ctx.interop_state.gate().clone();
        let owner = mod_str.to_owned();
        let Ok(sub_id) = ctx.event_bus.subscribe_from(
            ModSide::Native,
            mod_str,
            topic_str,
            Arc::new(move |delivered_topic, payload| {
                if !gate.may_run(&owner) {
                    return;
                }
                let json = payload.to_string();
                timed_native_call(
                    &timings,
                    &owner,
                    || format!("event {delivered_topic}"),
                    || {
                        let _ = call_closure_seh_guarded(&mod_id_c, c"event_callback", || {
                            unsafe {
                                func(
                                    ud as *mut c_void,
                                    FablexStr::from_str(delivered_topic),
                                    FablexStr::from_str(&json),
                                );
                            }
                            0
                        });
                    },
                );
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
        if let Err(st) = ctx.interop_state.check_may_change() {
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
        let run = || {
            let args: serde_json::Value = if args_str.trim().is_empty() {
                serde_json::json!({})
            } else {
                serde_json::from_str(args_str).map_err(|_| FablexStatus::ErrInvalidArg)?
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
            serde_json::to_vec(&outcome).map_err(|_| FablexStatus::ErrInternal)
        };
        let key = format!("actuate\u{0}{name_str}\u{0}{args_str}");
        // SAFETY: the caller's buffers, as the ABI requires.
        unsafe {
            ctx.interop_state
                .answer_once(mod_str, key, out_buf, buf_cap, out_len, run)
        }
    })
}

unsafe extern "C" fn host_run_on_frame_thread(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    callback: FablexFrameTaskFn,
    user_data: *mut c_void,
) -> FablexStatus {
    catch_host_status(|| {
        let Some(ctx) = (unsafe { host_ctx_ref(host_ctx) }) else {
            return FablexStatus::ErrInvalidArg;
        };
        let Ok(mod_str) = (unsafe { mod_id.as_str() }) else {
            return FablexStatus::ErrInvalidArg;
        };
        if mod_str.is_empty() {
            return FablexStatus::ErrInvalidArg;
        }
        let Some(func) = callback else {
            return FablexStatus::ErrInvalidArg;
        };
        ctx.interop_state
            .enqueue_frame_task(mod_str, func, user_data as usize)
    })
}

unsafe extern "C" fn host_unsubscribe_event(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    handle: FablexCallbackHandle,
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
        if !handle.is_valid() {
            return FablexStatus::ErrInvalidArg;
        }
        if ctx.event_bus.unsubscribe_for_mod(mod_str, handle.0) {
            FablexStatus::Ok
        } else {
            FablexStatus::ErrNotFound
        }
    })
}

unsafe extern "C" fn host_content_get(
    host_ctx: *mut c_void,
    id: FablexStr,
    out_buf: *mut u8,
    buf_cap: usize,
    out_len: *mut usize,
) -> FablexStatus {
    catch_host_status(|| {
        let Some(ctx) = (unsafe { host_ctx_ref(host_ctx) }) else {
            return FablexStatus::ErrInvalidArg;
        };
        let Ok(id_str) = (unsafe { id.as_str() }) else {
            return FablexStatus::ErrInvalidArg;
        };
        let Some(reg) = ctx.interop_state.content() else {
            return FablexStatus::ErrNotFound;
        };
        let Some(rec) = reg.get(id_str) else {
            return FablexStatus::ErrNotFound;
        };
        let payload = serde_json::json!({
            "id": rec.id,
            "kind": rec.kind.as_str(),
            "mod": rec.mod_id,
            "template": rec.template,
            "name": rec.name,
            "created": reg.is_created(&rec.id),
            "assets": rec.assets,
            "ext": rec.ext,
        });
        let Ok(bytes) = serde_json::to_vec(&payload) else {
            return FablexStatus::ErrInternal;
        };
        unsafe { copy_bytes_two_call(&bytes, out_buf, buf_cap, out_len) }
    })
}

unsafe extern "C" fn host_content_list(
    host_ctx: *mut c_void,
    filter_json: FablexStr,
    out_buf: *mut u8,
    buf_cap: usize,
    out_len: *mut usize,
) -> FablexStatus {
    catch_host_status(|| {
        let Some(ctx) = (unsafe { host_ctx_ref(host_ctx) }) else {
            return FablexStatus::ErrInvalidArg;
        };
        let Ok(filter_str) = (unsafe { filter_json.as_str() }) else {
            return FablexStatus::ErrInvalidArg;
        };
        let (mut kind, mut mod_id, mut ext_key) = (None::<String>, None::<String>, None::<String>);
        if !filter_str.trim().is_empty() {
            let Ok(val) = serde_json::from_str::<serde_json::Value>(filter_str) else {
                return FablexStatus::ErrInvalidArg;
            };
            if !val.is_null() {
                let Some(obj) = val.as_object() else {
                    return FablexStatus::ErrInvalidArg;
                };
                for (k, v) in obj {
                    let Some(s) = v.as_str() else {
                        return FablexStatus::ErrInvalidArg;
                    };
                    match k.as_str() {
                        "kind" => kind = Some(s.to_owned()),
                        "mod" => mod_id = Some(s.to_owned()),
                        "ext" => ext_key = Some(s.to_owned()),
                        _ => return FablexStatus::ErrInvalidArg,
                    }
                }
            }
        }
        let reg = ctx.interop_state.content();
        let mut ids = Vec::new();
        if let Some(ref reg) = reg {
            for rec in reg.iter() {
                if kind.as_deref().is_some_and(|k| k != rec.kind.as_str())
                    || mod_id.as_deref().is_some_and(|m| m != rec.mod_id)
                    || ext_key.as_deref().is_some_and(|k| !rec.ext.contains_key(k))
                {
                    continue;
                }
                ids.push(rec.id.as_str());
            }
        }
        let Ok(bytes) = serde_json::to_vec(&ids) else {
            return FablexStatus::ErrInternal;
        };
        unsafe { copy_bytes_two_call(&bytes, out_buf, buf_cap, out_len) }
    })
}

unsafe extern "C" fn host_contract_ask(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    name: FablexStr,
    query_json: FablexStr,
    default_gather: FablexStr,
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
        let (Ok(mod_str), Ok(name_str), Ok(query_str), Ok(rule_str)) = (
            unsafe { mod_id.as_str() },
            unsafe { name.as_str() },
            unsafe { query_json.as_str() },
            unsafe { default_gather.as_str() },
        ) else {
            return FablexStatus::ErrInvalidArg;
        };
        let run = || {
            let query: serde_json::Value = if query_str.trim().is_empty() {
                serde_json::Value::Null
            } else {
                serde_json::from_str(query_str).map_err(|_| FablexStatus::ErrInvalidArg)?
            };
            let default_rule = if rule_str.trim().is_empty() {
                None
            } else {
                Some(
                    fablex_script::interop::GatherRule::parse(rule_str)
                        .ok_or(FablexStatus::ErrInvalidArg)?,
                )
            };
            let answer = ctx
                .interop
                .ask_contract(
                    mod_str,
                    ModSide::Native,
                    name_str,
                    &query,
                    default_rule,
                    |provider, err| {
                        warn!(
                            contract = name_str,
                            provider, "Native contract_ask skipped faulting provider: {err}"
                        );
                    },
                )
                .map_err(|e| match e {
                    fablex_script::InteropError::Invalid(_) => FablexStatus::ErrInvalidArg,
                    fablex_script::InteropError::TooDeep(_)
                    | fablex_script::InteropError::Reentry { .. } => FablexStatus::ErrConflict,
                    _ => FablexStatus::ErrInternal,
                })?;
            serde_json::to_vec(&answer).map_err(|_| FablexStatus::ErrInternal)
        };
        let key = format!("ask\u{0}{name_str}\u{0}{rule_str}\u{0}{query_str}");
        // SAFETY: the caller's buffers, as the ABI requires.
        unsafe {
            ctx.interop_state
                .answer_once(mod_str, key, out_buf, buf_cap, out_len, run)
        }
    })
}

unsafe extern "C" fn host_contract_list(
    host_ctx: *mut c_void,
    out_buf: *mut u8,
    buf_cap: usize,
    out_len: *mut usize,
) -> FablexStatus {
    catch_host_status(|| {
        let Some(ctx) = (unsafe { host_ctx_ref(host_ctx) }) else {
            return FablexStatus::ErrInvalidArg;
        };
        let items: Vec<serde_json::Value> = ctx
            .interop
            .list_contracts()
            .into_iter()
            .map(|info| {
                serde_json::json!({
                    "name": info.name,
                    "gather": info.gather.as_str(),
                    "providers": info.providers,
                })
            })
            .collect();
        let Ok(bytes) = serde_json::to_vec(&items) else {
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
    if bytes.is_empty() {
        // Nothing to copy, so any buffer is large enough, even none.
        return FablexStatus::Ok;
    }
    if out_buf.is_null() || buf_cap < bytes.len() {
        return FablexStatus::ErrBufferTooSmall;
    }
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), out_buf, bytes.len()) };
    FablexStatus::Ok
}

#[cfg(test)]
mod tests;
