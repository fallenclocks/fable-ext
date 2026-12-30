//! Shared host runtime state, per-mod handle registry, and quarantine teardown.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, Instant};

use fablex_bridge_api::{CallbackHandle, DomainId, EngineBridge, ModSide, OverrideHandle};
use fablex_scene::{
    CallbackMultiplexer, Diagnostic, ErrorCode, ModManifest, PipelineHandle, PipelineRegistry,
    Severity,
};
use fablex_sdk::CoSaveStore;
use mlua::{Function, Lua, Result as LuaResult, Table};
use serde_json::{Map as JsonMap, Value as JsonValue};

use crate::events::{EventBus, MAX_EVENT_DISPATCH_DEPTH};
use crate::frame::{Fault, FrameEvent, FrameState, SupervisorAction, SupervisorState};
use crate::history::{
    clip_diagnostic, clip_string, BoundedHistory, MAX_CONSOLE_LOG_BYTES, MAX_CONSOLE_LOG_LINES,
    MAX_DIAGNOSTIC_BYTES, MAX_LOG_MESSAGE_BYTES, MAX_RETAINED_DIAGNOSTICS,
};
use crate::hook_calls::{in_hook_on_other_thread, HookCallLog, HookDriver};
use crate::interop::{InteropError, InteropRegistry};
use crate::lua_gate::{LuaGate, CALL_WAIT};
use crate::sandbox::{classify_lua_error, in_frame_mode, LuaExecOutcome, QuotaState};
use crate::scheduler::ModScheduler;

/// Events that hooks on other threads can leave for the next frame.
const MAX_DEFERRED_EVENTS: usize = 1024;

/// Worst state of each mod's native plugins, by mod ID.
pub type NativeStates = Arc<Mutex<BTreeMap<String, SupervisorState>>>;

/// Structured log entry emitted from Lua via `fablex.log.*`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptLogEntry {
    /// Source mod identifier.
    pub mod_id: String,
    /// Log level (`"trace"`, `"debug"`, `"info"`, `"warn"`, `"error"`).
    pub level: &'static str,
    /// Logged message text.
    pub message: String,
}

/// Lifecycle/quarantine state of a loaded mod Lua 5.4 VM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModVmStatus {
    /// VM is active and eligible to receive hooks, events, and domain callbacks.
    Active,
    /// VM is temporarily suspended ("hot quarantine") by its [`crate::Supervisor`] after
    /// repeated faults; registrations and state stay intact until the suspension expires.
    Suspended,
    /// VM was quarantined due to `FX-E401` (error), `FX-E402` (quota/OOM), or repeated
    /// suspensions; all callbacks and handles are detached until reload.
    Quarantined,
}

/// Domain-tagged callback handle tracked for atomic detach on quarantine,
/// `reload_mod`, or `TransactionLog` rollback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DomainCallbackHandle {
    Multiplexer(CallbackHandle),
    EventSub(u64),
    Pipeline(PipelineHandle),
    UiMenu(CallbackHandle),
    Economy(CallbackHandle),
    NpcSocial(CallbackHandle),
    Combat(CallbackHandle),
    World(CallbackHandle),
    WorldAudio(OverrideHandle),
}

/// Limit on the hooks, event subscriptions and other callbacks that one mod can have registered
/// at a time. A mod that subscribes again on every event reaches it, and its own error says so,
/// before the lists slow down the game for everyone.
pub const MAX_REGISTRATIONS_PER_MOD: usize = 4_096;

/// Per-mod inventory of registered external hooks and event subscriptions.
#[derive(Debug, Default)]
pub(crate) struct ModOwnedHandles {
    pub items: Vec<DomainCallbackHandle>,
}

/// Owned by a dispatcher snapshot, never by the VM's permanent callback table.
/// Dropping the last handler under a dispatcher lock must not enter Lua.
pub(crate) struct DispatchCallback {
    key: Option<mlua::RegistryKey>,
    pending: Arc<AtomicBool>,
}

impl DispatchCallback {
    pub fn function(&self, lua: &Lua) -> LuaResult<Function> {
        lua.registry_value(self.key.as_ref().expect("live callback owns its key"))
    }
}

impl Drop for DispatchCallback {
    fn drop(&mut self) {
        // mlua queues the unref. Publish only after it has been enqueued.
        drop(self.key.take());
        self.pending.store(true, Ordering::Release);
    }
}

/// Registered `fablex.input.on_keybind` callback owned by a single mod VM.
#[derive(Debug, Clone)]
pub(crate) struct KeybindHandler {
    pub handle: u64,
    pub keybind_id: String,
    pub token: u64,
}

/// Isolated runtime state for a single mod's Lua 5.4 VM.
pub(crate) struct ModVmHandle {
    pub mod_id: String,
    pub mod_dir: Option<PathBuf>,
    pub manifest: ModManifest,
    pub load_order_index: usize,
    pub lua: Lua,
    pub quota: Arc<QuotaState>,
    pub alive: AtomicBool,
    pub next_cb_token: AtomicU64,
    pub handles: Mutex<ModOwnedHandles>,
    pub pending_unref: Arc<AtomicBool>,
    /// Coroutines of hook calls that were given up. Dropping one waits for the VM without a
    /// limit, so it happens in the next callback.
    pub given_up: Mutex<Vec<mlua::Thread>>,
    /// Runs `fablex.addr.hook` callbacks. Set with the bindings.
    pub hook_driver: std::sync::OnceLock<HookDriver>,
    pub config: RwLock<JsonMap<String, JsonValue>>,
    /// Defaults and `config.ui.toml`, refreshed on hot config reload (see `mod_config`).
    pub config_source: RwLock<crate::mod_config::ModConfigSource>,
    /// Timers and tasks (`fablex.after`, `fablex.every`, `fablex.task`).
    pub scheduler: Mutex<ModScheduler>,
    /// `true` while the mod's entry scripts run (`fablex.interop.provide` is allowed).
    pub loading: AtomicBool,
    /// Overlay windows created with `fablex.ui.create_window`.
    pub ui_windows: Mutex<Vec<Arc<crate::lua_windows::LuaWindow>>>,
    /// Registered `fablex.input.on_keybind` handlers.
    pub keybind_handlers: Mutex<Vec<KeybindHandler>>,
    /// Monotonic handle allocator for `fablex.input.on_keybind`.
    pub next_keybind_handle: AtomicU64,
}

impl ModVmHandle {
    pub fn dispatch_callback(&self, func: Function) -> LuaResult<DispatchCallback> {
        Ok(DispatchCallback {
            key: Some(self.lua.create_registry_value(func)?),
            pending: self.pending_unref.clone(),
        })
    }

    pub fn expire_callbacks(&self) {
        let given_up =
            std::mem::take(&mut *self.given_up.lock().unwrap_or_else(|e| e.into_inner()));
        drop(given_up);
        if self.pending_unref.load(Ordering::Acquire)
            && self.pending_unref.swap(false, Ordering::AcqRel)
        {
            self.lua.expire_registry_values();
        }
    }

    /// Keeps `thread` until the next callback.
    pub fn drop_later(&self, thread: mlua::Thread) {
        self.given_up
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(thread);
    }

    /// An in-flight callback can outlive unload or synchronously replace its own VM.
    /// Serialize publication with the teardown drain. If the drain won, undo only
    /// this registration, never the new VM's registrations under the same mod ID.
    pub fn record_handle(
        &self,
        host: &HostShared,
        handle: DomainCallbackHandle,
        token: Option<u64>,
    ) -> LuaResult<()> {
        let mut refusal = "mod VM unloaded".to_owned();
        {
            let mut handles = self.handles.lock().unwrap_or_else(|e| e.into_inner());
            if self.alive.load(Ordering::Acquire) {
                if handles.items.len() < MAX_REGISTRATIONS_PER_MOD {
                    handles.items.push(handle);
                    return Ok(());
                }
                refusal = format!(
                    "too many registered callbacks ({MAX_REGISTRATIONS_PER_MOD}): register once, or remove the old ones with off()"
                );
            }
        }
        host.detach_recorded_handles(vec![handle]);
        if let Some(token) = token {
            self.release_lua_value(token);
        }
        self.expire_callbacks();
        Err(mlua::Error::RuntimeError(refusal))
    }

    pub fn take_handle(&self, handle: DomainCallbackHandle) -> bool {
        let mut g = self.handles.lock().unwrap_or_else(|e| e.into_inner());
        let Some(index) = g.items.iter().position(|h| *h == handle) else {
            return false;
        };
        g.items.swap_remove(index);
        true
    }

    pub fn remove_pipeline_handle(&self, handle: PipelineHandle) {
        let mut g = self.handles.lock().unwrap_or_else(|e| e.into_inner());
        g.items.retain(
            |h| !matches!(h, DomainCallbackHandle::Pipeline(existing) if *existing == handle),
        );
    }

    pub fn register_lua_callback(&self, func: Function) -> LuaResult<u64> {
        self.register_lua_value(mlua::Value::Function(func))
    }

    /// Stores `value` (a function or coroutine) in this VM's callback registry.
    pub fn register_lua_value(&self, value: mlua::Value) -> LuaResult<u64> {
        let token = self.next_cb_token.fetch_add(1, Ordering::Relaxed);
        let table: Table = self
            .lua
            .named_registry_value("__fablex_callbacks")
            .or_else(|_| {
                let tbl = self.lua.create_table()?;
                self.lua
                    .set_named_registry_value("__fablex_callbacks", tbl.clone())?;
                Ok::<Table, mlua::Error>(tbl)
            })?;
        table.raw_set(token, value)?;
        Ok(token)
    }

    /// Drops a registry entry so the Lua garbage collector can free it.
    pub fn release_lua_value(&self, token: u64) {
        if let Ok(table) = self.lua.named_registry_value::<Table>("__fablex_callbacks") {
            let _ = table.raw_set(token, mlua::Value::Nil);
        }
    }

    /// Looks up a coroutine stored with [`Self::register_lua_value`].
    pub fn lookup_lua_thread(&self, token: u64) -> Option<mlua::Thread> {
        if !self.alive.load(Ordering::Acquire) {
            return None;
        }
        let table: Table = self.lua.named_registry_value("__fablex_callbacks").ok()?;
        match table.raw_get(token).ok()? {
            mlua::Value::Thread(t) => Some(t),
            _ => None,
        }
    }

    pub fn lookup_lua_callback(&self, token: u64) -> Option<Function> {
        if !self.alive.load(Ordering::Acquire) {
            return None;
        }
        let table: Table = self.lua.named_registry_value("__fablex_callbacks").ok()?;
        let val: mlua::Value = table.raw_get(token).ok()?;
        match val {
            mlua::Value::Function(f) => Some(f),
            _ => None,
        }
    }
}

/// Shared host services accessible from Lua bindings without creating strong VM cycles.
pub(crate) struct HostShared {
    pub engine_bridge: Arc<dyn EngineBridge>,
    pub multiplexer: Arc<CallbackMultiplexer>,
    pub event_bus: Arc<EventBus>,
    pub pipelines: Arc<PipelineRegistry>,
    pub interop: Arc<InteropRegistry>,
    /// Actor control leases, shared with native plugins.
    pub leases: Arc<fablex_bridge_api::LeaseService>,
    pub cosave: Arc<Mutex<CoSaveStore>>,
    /// Certainty of how the loaded co-save was paired with the active save (`PairingState`).
    pub cosave_pairing: AtomicU8,
    pub config_override_dir: Option<PathBuf>,
    pub active_load_order: RwLock<Vec<String>>,
    pub quarantined: RwLock<BTreeSet<String>>,
    /// Mods disabled for the currently loaded save (for example due to `FX-E409` schema
    /// downgrade). Skipped in callbacks, frames, and pipelines until another save loads.
    pub save_disabled: RwLock<BTreeSet<String>>,
    pub diagnostics: Mutex<BoundedHistory<Diagnostic>>,
    pub(crate) logs: Mutex<BoundedHistory<ScriptLogEntry>>,
    pub addressing: RwLock<Option<Arc<dyn fablex_addrlib::Addressing>>>,
    /// Game-time clock for timers and tasks, in microseconds. Advanced by each frame's
    /// `dt`, so it stops while the game is not presenting frames.
    pub clock_us: AtomicU64,
    /// Mods whose per-frame work went over `max_instructions_per_tick` since the frame
    /// runner last looked (soft trips; see `QuotaState::take_soft_trip`).
    pub soft_overruns: Mutex<Vec<String>>,
    /// Lua time spent per mod in the current frame (hooks, events, `on_tick`, timers).
    pub frame_costs: Mutex<HashMap<String, Duration>>,
    /// Per-frame scheduling state and per-mod fault supervisors.
    pub frame: Mutex<FrameState>,
    /// Character data layer (actor events, tags, body packages).
    pub character: crate::character::CharacterRuntime,
    /// Morph channels (`fablex.morphs`), shared with native plugins.
    pub morphs: Arc<crate::morphs::MorphHost>,
    /// `(mod_id, function path)` pairs that already logged `FX-E404` this session, so a
    /// hot reload does not repeat the warning.
    pub deprecation_warned: Mutex<BTreeSet<(String, &'static str)>>,
    /// Overlay window registry behind `fablex.ui` (none until the runtime installs one).
    pub overlay_ui: RwLock<Option<Arc<fablex_bridge_api::OverlayUiRegistry>>>,
    /// Per-mod cheat settings (damage multiplier, god mode) combined before they reach
    /// the gameplay bridge; see [`crate::gameplay::GameplayArbiter`].
    pub gameplay_arbiter: Mutex<crate::gameplay::GameplayArbiter>,
    /// New content records behind `fablex.content` (none until the runtime installs them).
    pub content: RwLock<Option<Arc<fablex_scene::ContentRegistry>>>,
    /// Supervisor lifecycle events (`ModSuspended`) queued outside `run_frame` to be drained
    /// into the next [`crate::FrameReport`] (`F-43`).
    pub pending_frame_events: Mutex<Vec<FrameEvent>>,
    /// Core toast sink backing the `ShowToast` actuator (`F-75`, wired to `NoticeQueue` in runtime).
    pub toast_sink: RwLock<Option<crate::actuators::ToastSink>>,
    /// State of each mod's native plugins, shared with the plugin loader.
    pub native_states: RwLock<Option<NativeStates>>,
    /// Deterministic session PRNG seed used to seed each mod's `math.random` (`F-77`).
    pub session_seed: AtomicU64,
    /// Thread ID of FableExt's active frame thread (`#271`). Recorded on `run_frame`.
    pub frame_thread: RwLock<Option<std::thread::ThreadId>>,
    /// Per-mod `(hook_calls, total_hook_time, off_frame_hook_time)` accumulated since the previous frame (`#270`).
    pub hook_costs: Mutex<HashMap<String, (u64, Duration, Duration)>>,
    /// Which threads called each hooked function.
    pub hook_calls: HookCallLog,
    /// Lets one thread at a time run mod Lua code.
    pub lua_gate: LuaGate,
    /// Events that hooks emitted on other threads, for the next frame.
    pub deferred_events: Mutex<Vec<(String, JsonValue)>>,
    /// `(mod_id, id)` pairs that already logged an overlapping Lua hook warning (`#270`).
    pub overlap_hook_warned: Mutex<BTreeSet<(String, String)>>,
    /// Optional off-frame-thread debounced config override writer (`#290`).
    pub config_writer: RwLock<Option<Arc<crate::mod_config::ConfigWriteCoalescer>>>,
    /// Optional active UI locale (`[ui] locale`, e.g. `"fr"`, `"de"`, `"ja"`) applied when
    /// loading `<mod_dir>/locales/<lang>.toml` overlays (`#285`).
    pub ui_locale: RwLock<Option<String>>,
}

impl HostShared {
    /// Returns the address library / hook provider, if the runtime installed one.
    pub fn addressing(&self) -> Option<Arc<dyn fablex_addrlib::Addressing>> {
        self.addressing
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn new(
        engine_bridge: Arc<dyn EngineBridge>,
        multiplexer: Arc<CallbackMultiplexer>,
        event_bus: Arc<EventBus>,
        cosave: Arc<Mutex<CoSaveStore>>,
        config_override_dir: Option<PathBuf>,
    ) -> Self {
        let interop = Arc::new(InteropRegistry::new());
        interop.set_capabilities(&engine_bridge.capabilities());
        let leases = Arc::new(fablex_bridge_api::LeaseService::new());
        leases.set_capabilities(&engine_bridge.capabilities());
        let morphs = Arc::new(crate::morphs::MorphHost::new(
            Arc::clone(&engine_bridge),
            Arc::clone(&cosave),
        ));
        Self {
            engine_bridge,
            multiplexer,
            event_bus,
            pipelines: Arc::new(PipelineRegistry::new()),
            interop,
            leases,
            cosave,
            cosave_pairing: AtomicU8::new(fablex_sdk::PairingState::Fresh.as_u8()),
            config_override_dir,
            active_load_order: RwLock::new(Vec::new()),
            quarantined: RwLock::new(BTreeSet::new()),
            save_disabled: RwLock::new(BTreeSet::new()),
            diagnostics: Mutex::new(BoundedHistory::new(
                MAX_RETAINED_DIAGNOSTICS,
                MAX_DIAGNOSTIC_BYTES,
            )),
            logs: Mutex::new(BoundedHistory::new(
                MAX_CONSOLE_LOG_LINES,
                MAX_CONSOLE_LOG_BYTES,
            )),
            addressing: RwLock::new(None),
            clock_us: AtomicU64::new(0),
            soft_overruns: Mutex::new(Vec::new()),
            frame_costs: Mutex::new(HashMap::new()),
            frame: Mutex::new(FrameState::default()),
            character: crate::character::CharacterRuntime::new(),
            morphs,
            deprecation_warned: Mutex::new(BTreeSet::new()),
            overlay_ui: RwLock::new(None),
            gameplay_arbiter: Mutex::new(crate::gameplay::GameplayArbiter::default()),
            content: RwLock::new(None),
            pending_frame_events: Mutex::new(Vec::new()),
            toast_sink: RwLock::new(None),
            native_states: RwLock::new(None),
            session_seed: AtomicU64::new(crate::sandbox::DEFAULT_SESSION_SEED),
            frame_thread: RwLock::new(None),
            hook_costs: Mutex::new(HashMap::new()),
            hook_calls: HookCallLog::default(),
            lua_gate: LuaGate::default(),
            deferred_events: Mutex::new(Vec::new()),
            overlap_hook_warned: Mutex::new(BTreeSet::new()),
            config_writer: RwLock::new(None),
            ui_locale: RwLock::new(None),
        }
    }

    /// Records the active frame thread ID (`#271`).
    pub fn set_frame_thread(&self, thread_id: std::thread::ThreadId) {
        let mut guard = self.frame_thread.write().unwrap_or_else(|e| e.into_inner());
        *guard = Some(thread_id);
    }

    /// Returns `true` on the recorded frame thread, or while there is none yet (`#271`).
    pub fn is_on_frame_thread(&self) -> bool {
        let guard = self.frame_thread.read().unwrap_or_else(|e| e.into_inner());
        match *guard {
            Some(ft) => std::thread::current().id() == ft,
            None => true,
        }
    }

    /// Fails inside a hook callback on another thread than the frame thread.
    pub fn ensure_frame_thread(func: &str) -> LuaResult<()> {
        if !in_hook_on_other_thread() {
            return Ok(());
        }
        Err(mlua::Error::RuntimeError(format!(
            "{func} only works on the frame thread, and the game called this hook from another one; use fablex.after(0, fn) to run it in the next frame"
        )))
    }

    /// Runs the handlers of an event now and returns how many ran. In a hook on another thread it
    /// returns 0, and they run at the start of the next frame: handlers, native ones included,
    /// always run on the frame thread.
    pub fn emit_event(&self, topic: &str, payload: JsonValue) -> LuaResult<usize> {
        if !in_hook_on_other_thread() {
            return self.event_bus.emit(topic, &payload).map_err(|e| {
                mlua::Error::RuntimeError(format!(
                    "{e} (MAX_EVENT_DISPATCH_DEPTH={MAX_EVENT_DISPATCH_DEPTH})"
                ))
            });
        }
        let mut queue = self
            .deferred_events
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if queue.len() >= MAX_DEFERRED_EVENTS {
            return Err(mlua::Error::RuntimeError(format!(
                "fablex.events.emit: more than {MAX_DEFERRED_EVENTS} events are waiting for the next frame"
            )));
        }
        queue.push((topic.to_owned(), payload));
        Ok(0)
    }

    /// Sends the events that hooks emitted on other threads since the last frame.
    pub fn deliver_deferred_events(&self) {
        let waiting = std::mem::take(
            &mut *self
                .deferred_events
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );
        for (topic, payload) in waiting {
            if let Err(e) = self.event_bus.emit(&topic, &payload) {
                tracing::warn!(error = %e, %topic, "event from another thread not delivered");
            }
        }
    }

    /// Returns `true` when `mod_id` is disabled for the currently loaded save (e.g. `FX-E409`).
    pub fn is_save_disabled(&self, mod_id: &str) -> bool {
        self.save_disabled
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(mod_id)
    }

    // Top-level Lua can run during a reload even when lifecycle callbacks are suspended.
    pub(crate) fn ensure_save_writable(&self, mod_id: &str) -> mlua::Result<()> {
        if self.is_save_disabled(mod_id) {
            return Err(mlua::Error::RuntimeError(format!(
                "mod '{mod_id}' is disabled for this save"
            )));
        }
        Ok(())
    }

    /// Returns `true` when `mod_id`'s supervisor allows its callbacks to run.
    pub fn is_supervisor_running(&self, mod_id: &str) -> bool {
        self.frame
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .mods
            .get(mod_id)
            .is_none_or(|m| m.supervisor.may_run())
    }

    /// Returns the supervisor state of `mod_id`, defaulting to [`SupervisorState::Running`].
    pub fn supervisor_state(&self, mod_id: &str) -> SupervisorState {
        self.frame
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .mods
            .get(mod_id)
            .map_or(SupervisorState::Running, |m| m.supervisor.state())
    }

    /// What `fablex.mod.plugin_state` returns. `None` when no plugin of the mod is loaded.
    pub fn plugin_state(&self, mod_id: &str) -> Option<&'static str> {
        let states = self
            .native_states
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()?;
        let state = states
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(mod_id)
            .copied()?;
        Some(match state {
            SupervisorState::Quarantined => "quarantined",
            _ if self.is_save_disabled(mod_id) => "disabled",
            SupervisorState::Suspended { .. } => "suspended",
            SupervisorState::Running => "running",
        })
    }

    /// Returns `(active_strikes, suspensions)` from `mod_id`'s [`Supervisor`].
    #[must_use]
    pub fn supervisor_counts(&self, mod_id: &str) -> (u32, u32) {
        self.frame
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .mods
            .get(mod_id)
            .map_or((0, 0), |m| {
                (m.supervisor.active_strikes(), m.supervisor.suspensions())
            })
    }

    /// Suspends `mod_id` ("hot quarantine"): releases leases and suspends pipeline handlers
    /// while leaving registrations and VM state intact.
    pub fn suspend_mod_runtime(&self, mod_id: &str, until_frame: u64, cause: Fault) {
        fablex_bridge_api::breadcrumbs::record_point(
            fablex_bridge_api::breadcrumbs::Boundary::Supervisor,
            fablex_bridge_api::breadcrumbs::Mark {
                mod_ix: fablex_bridge_api::breadcrumbs::mod_index(mod_id),
                site: fablex_bridge_api::breadcrumbs::intern_site("supervisor.suspend"),
                frame: fablex_bridge_api::breadcrumbs::current_frame(),
                t_us: fablex_bridge_api::breadcrumbs::now_us(),
                arg: until_frame,
            },
        );
        self.leases.release_side(
            mod_id,
            ModSide::Lua,
            fablex_bridge_api::LeaseReleaseReason::Quarantine,
        );
        self.pipelines
            .set_side_suspended(mod_id, ModSide::Lua, true);
        self.record_log(
            mod_id,
            "warn",
            format!(
                "Mod '{mod_id}' suspended until frame {until_frame} after repeated {} faults",
                cause.as_str()
            ),
        );
    }

    /// Drains supervisor events recorded since the last `run_frame`.
    pub fn take_pending_frame_events(&self) -> Vec<FrameEvent> {
        std::mem::take(
            &mut *self
                .pending_frame_events
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        )
    }

    /// Reports a refused host call (actuator inside pure pipeline phase, undeclared strong
    /// override, or invalid pipeline operand) as `Fault::InvalidCall` (`F-44`).
    pub fn report_invalid_call(
        &self,
        vm: &ModVmHandle,
        func: &str,
        reason: &str,
    ) -> SupervisorAction {
        vm.quota.mark_invalid_call_reported();
        let diag = Diagnostic::new(
            ErrorCode::FxE401,
            Severity::Error,
            format!("Refused host call '{func}' from mod '{}'", vm.mod_id),
            vec![vm.mod_id.clone()],
            reason.to_owned(),
            "Fix the invalid call or manifest declaration in the mod script.",
        );
        self.report_mod_fault(vm, Fault::InvalidCall, diag)
    }

    /// Reports a fault on `vm` to its per-mod supervisor and executes the returned action.
    pub fn report_mod_fault(
        &self,
        vm: &ModVmHandle,
        fault: Fault,
        diag: Diagnostic,
    ) -> SupervisorAction {
        let action = {
            let mut fs = self.frame.lock().unwrap_or_else(|e| e.into_inner());
            // A nested reload can leave the old Lua caller running under a reused mod ID.
            if !vm.alive.load(Ordering::Acquire) {
                return SupervisorAction::Continue;
            }
            let frame_no = fs.frame;
            fs.mod_state(&vm.mod_id)
                .supervisor
                .on_fault(fault, frame_no)
        };
        match action {
            SupervisorAction::Continue => {
                self.record_log(
                    &vm.mod_id,
                    "error",
                    format!("{}: {} ({})", diag.code, diag.what, diag.why),
                );
            }
            SupervisorAction::Suspend { until_frame } => {
                self.record_log(
                    &vm.mod_id,
                    "error",
                    format!("{}: {} ({})", diag.code, diag.what, diag.why),
                );
                self.suspend_mod_runtime(&vm.mod_id, until_frame, fault);
                self.pending_frame_events
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(FrameEvent::ModSuspended {
                        mod_id: vm.mod_id.clone(),
                        until_frame,
                        cause: fault,
                    });
            }
            SupervisorAction::Quarantine { .. } => {
                self.quarantine_vm(vm, diag);
            }
            SupervisorAction::Resume => {}
        }
        action
    }

    /// Points the actor's morph base at its body package's `shape_defaults`.
    pub fn sync_morph_base(&self, id: fablex_bridge_api::PersistentActorId) {
        let state = self.character.actor_state(id);
        self.morphs
            .set_excluded(id, state.as_ref().and_then(|s| s.ctx.excluded_by.clone()));
        let package = state.and_then(|s| s.body.value.clone());
        let base = package
            .as_deref()
            .map(|p| self.character.data().package_morph_defaults(p))
            .unwrap_or_default();
        self.morphs.set_base(id, package, base);
    }

    /// The overlay window registry, if the runtime installed one.
    pub fn overlay_ui(&self) -> Option<Arc<fablex_bridge_api::OverlayUiRegistry>> {
        self.overlay_ui
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn push_diagnostic(&self, diag: Diagnostic) {
        self.diagnostics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(clip_diagnostic(diag));
    }

    pub fn record_log(&self, mod_id: &str, level: &'static str, message: String) {
        let message = clip_string(message, MAX_LOG_MESSAGE_BYTES);
        match level {
            "trace" => {
                tracing::trace!(target: "fablex_lua_mod_log", mod_id, %message, "fablex.log")
            }
            "debug" => {
                tracing::debug!(target: "fablex_lua_mod_log", mod_id, %message, "fablex.log")
            }
            "info" => tracing::info!(target: "fablex_lua_mod_log", mod_id, %message, "fablex.log"),
            "warn" => tracing::warn!(target: "fablex_lua_mod_log", mod_id, %message, "fablex.log"),
            _ => tracing::error!(target: "fablex_lua_mod_log", mod_id, %message, "fablex.log"),
        }
        self.logs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(ScriptLogEntry {
                mod_id: mod_id.to_owned(),
                level,
                message,
            });
    }

    pub fn is_domain_usable(&self, domain: DomainId) -> bool {
        let Some(rpg) = self.engine_bridge.query_rpg_domain() else {
            return false;
        };
        match domain {
            DomainId::Character => rpg.character().is_some(),
            DomainId::Ui => rpg.ui().is_some(),
            DomainId::Economy => rpg.economy().is_some(),
            DomainId::NpcSocial => rpg.npc_social().is_some(),
            DomainId::Combat => rpg.combat().is_some(),
            DomainId::World => rpg.world().is_some(),
        }
    }

    /// Detaches all multiplexer, event-bus, and RPG domain callbacks belonging to `vm`. What the
    /// same mod's native plugin registered stays: it loads before the scripts and outlives them.
    pub fn detach_vm_external_handles(&self, vm: &ModVmHandle) {
        let items = {
            let mut guard = vm.handles.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut guard.items)
        };
        // Clear pending timers and tasks immediately so quarantined/unloaded mods leave zero
        // scheduler residue (F-41).
        let scheduler =
            std::mem::take(&mut *vm.scheduler.lock().unwrap_or_else(|e| e.into_inner()));
        for token in scheduler.into_tokens() {
            vm.release_lua_value(token);
        }
        let keybind_handlers = std::mem::take(
            &mut *vm
                .keybind_handlers
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );
        for handler in keybind_handlers {
            vm.release_lua_value(handler.token);
        }
        let _ = self.multiplexer.detach_mod(&vm.mod_id);
        let _ = self.event_bus.detach_side(&vm.mod_id, ModSide::Lua);
        let _ = self.pipelines.detach_side(&vm.mod_id, ModSide::Lua);
        let _ = self.interop.detach(&vm.mod_id, Some(ModSide::Lua));
        self.leases.release_side(
            &vm.mod_id,
            ModSide::Lua,
            fablex_bridge_api::LeaseReleaseReason::Unload,
        );
        crate::lua_windows::detach_windows(vm);
        crate::gameplay::release_mod(self, &vm.mod_id);
        if let Some(addressing) = self.addressing() {
            addressing.unhook_all(&vm.mod_id, ModSide::Lua);
        }

        self.detach_recorded_handles(items);
        vm.expire_callbacks();
    }

    pub(crate) fn detach_recorded_handles(&self, items: Vec<DomainCallbackHandle>) {
        if items.is_empty() {
            return;
        }
        let rpg = self.engine_bridge.query_rpg_domain();
        for item in items {
            match item {
                DomainCallbackHandle::Multiplexer(h) => {
                    let _ = self.multiplexer.detach_handle(h);
                }
                DomainCallbackHandle::EventSub(id) => {
                    let _ = self.event_bus.unsubscribe(id);
                }
                DomainCallbackHandle::Pipeline(h) => {
                    let _ = self.pipelines.detach_handle(h);
                }
                DomainCallbackHandle::UiMenu(h) => {
                    if let Some(ui) = rpg.as_ref().and_then(|r| r.ui()) {
                        let _ = ui.unsubscribe_menu_event(h);
                    }
                }
                DomainCallbackHandle::Economy(h) => {
                    if let Some(econ) = rpg.as_ref().and_then(|r| r.economy()) {
                        let _ = econ.unregister_hook(h);
                    }
                }
                DomainCallbackHandle::NpcSocial(h) => {
                    if let Some(npc) = rpg.as_ref().and_then(|r| r.npc_social()) {
                        let _ = npc.unregister_hook(h);
                    }
                }
                DomainCallbackHandle::Combat(h) => {
                    if let Some(combat) = rpg.as_ref().and_then(|r| r.combat()) {
                        let _ = combat.unregister_hook(h);
                    }
                }
                DomainCallbackHandle::World(h) => {
                    if let Some(world) = rpg.as_ref().and_then(|r| r.world()) {
                        let _ = world.unregister_hook(h);
                    }
                }
                DomainCallbackHandle::WorldAudio(h) => {
                    if let Some(world) = rpg.as_ref().and_then(|r| r.world()) {
                        let _ = world.unmount_audio_override(h);
                    }
                }
            }
        }
    }

    /// Quarantines `vm` cleanly, emits a single structured diagnostic, and detaches all hooks.
    pub fn quarantine_vm(&self, vm: &ModVmHandle, diag: Diagnostic) {
        let was_alive = vm.alive.swap(false, Ordering::AcqRel);
        let first_quarantine = {
            let mut q = self.quarantined.write().unwrap_or_else(|e| e.into_inner());
            q.insert(vm.mod_id.clone())
        };

        // Temporarily lift memory cap during teardown so Lua registry cleanup cannot fail.
        if let Some(_gate) = self.lua_gate.enter(CALL_WAIT) {
            let _ = vm.lua.set_memory_limit(0);
        }
        // Leases first, so their effects (paused AI, hidden equipment) are undone and other
        // mods can take them; the quarantined mod is not called back.
        self.leases.release_side(
            &vm.mod_id,
            ModSide::Lua,
            fablex_bridge_api::LeaseReleaseReason::Quarantine,
        );
        self.detach_vm_external_handles(vm);

        if was_alive || first_quarantine {
            fablex_bridge_api::breadcrumbs::record_point(
                fablex_bridge_api::breadcrumbs::Boundary::Supervisor,
                fablex_bridge_api::breadcrumbs::Mark {
                    mod_ix: u16::try_from(vm.load_order_index)
                        .unwrap_or(fablex_bridge_api::breadcrumbs::MOD_CORE),
                    site: fablex_bridge_api::breadcrumbs::intern_site("supervisor.quarantine"),
                    frame: fablex_bridge_api::breadcrumbs::current_frame(),
                    t_us: fablex_bridge_api::breadcrumbs::now_us(),
                    arg: 0,
                },
            );
            tracing::error!(
                mod_id = %vm.mod_id,
                code = %diag.code,
                what = %diag.what,
                "Quarantined Lua mod"
            );
            self.push_diagnostic(diag);
        }
    }

    fn record_soft_overrun(&self, vm: &ModVmHandle) {
        // Nested handlers propagate the trip. Only the outer boundary decides
        // whether to report it or a simultaneous wall-clock fault.
        if vm.quota.active_calls.load(Ordering::Acquire) == 0 {
            self.soft_overruns
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(vm.mod_id.clone());
        }
    }

    /// Runs an interop handler inside the provider `vm` under the provider's quota.
    ///
    /// Unlike [`Self::invoke_mod_callback`], a Lua error raised by the handler does not
    /// quarantine the provider: it is returned to the caller as [`InteropError::Handler`] and
    /// logged against the provider. Going over the provider's quota quarantines the provider
    /// (`FX-E402`), never the caller.
    pub fn invoke_interop<F>(
        &self,
        weak_vm: &Weak<ModVmHandle>,
        full: &str,
        method: &str,
        call: F,
    ) -> Result<JsonValue, InteropError>
    where
        F: FnOnce(&ModVmHandle) -> LuaResult<Option<JsonValue>>,
    {
        let unavailable = || InteropError::ProviderUnavailable(full.to_owned());
        let vm = weak_vm.upgrade().ok_or_else(unavailable)?;
        if !vm.alive.load(Ordering::Acquire)
            || vm.quota.frame_blocked()
            || self.is_save_disabled(&vm.mod_id)
            || !self.is_supervisor_running(&vm.mod_id)
        {
            return Err(unavailable());
        }
        let _gate = self.lua_gate.enter(CALL_WAIT).ok_or_else(unavailable)?;
        let timed = in_frame_mode().then(Instant::now);
        let result = {
            let _crumb = fablex_bridge_api::breadcrumbs::CrumbGuard::enter_global(
                fablex_bridge_api::breadcrumbs::Boundary::Interop,
                fablex_bridge_api::breadcrumbs::Mark {
                    mod_ix: u16::try_from(vm.load_order_index)
                        .unwrap_or(fablex_bridge_api::breadcrumbs::MOD_CORE),
                    site: fablex_bridge_api::breadcrumbs::intern_site(full),
                    frame: fablex_bridge_api::breadcrumbs::current_frame(),
                    t_us: fablex_bridge_api::breadcrumbs::now_us(),
                    arg: 0,
                },
            );
            vm.expire_callbacks();
            let _guard = vm.quota.enter_call();
            call(&vm)
        };
        vm.quota.note_out_of_memory(&result);
        // A reentrant reload invalidates this result and its accounting.
        if !vm.alive.load(Ordering::Acquire) {
            return Err(unavailable());
        }
        if let Some(start) = timed {
            let took = start.elapsed();
            let mut costs = self.frame_costs.lock().unwrap_or_else(|e| e.into_inner());
            *costs.entry(vm.mod_id.clone()).or_default() += took;
        }
        if vm.quota.take_soft_trip() {
            self.record_soft_overrun(&vm);
            return Err(InteropError::Handler {
                name: full.to_owned(),
                method: method.to_owned(),
                message: format!(
                    "provider '{}' went over its per-frame Lua budget; try again next frame",
                    vm.mod_id
                ),
            });
        }
        if vm.quota.is_tripped() {
            let err = match &result {
                Err(e) => e.clone(),
                Ok(_) => {
                    mlua::Error::RuntimeError(format!("resource quota tripped for '{}'", vm.mod_id))
                }
            };
            let LuaExecOutcome::Quarantine { diagnostic } =
                classify_lua_error(&vm.mod_id, None, &vm.quota, &err);
            self.quarantine_vm(&vm, diagnostic);
            return Err(unavailable());
        }
        match result {
            Ok(Some(val)) => Ok(val),
            Ok(None) => Err(InteropError::NoSuchMethod {
                name: full.to_owned(),
                method: method.to_owned(),
            }),
            Err(err) => {
                let message = match &err {
                    mlua::Error::CallbackError { cause, .. } => cause.to_string(),
                    other => other.to_string(),
                };
                let message = message.lines().next().unwrap_or_default().to_owned();
                self.record_log(
                    &vm.mod_id,
                    "warn",
                    format!(
                        "FX-W111: interface '{full}' method '{method}' raised an error for a caller: {message}"
                    ),
                );
                Err(InteropError::Handler {
                    name: full.to_owned(),
                    method: method.to_owned(),
                    message,
                })
            }
        }
    }

    /// Invokes a tracked callback inside `vm` under its instruction/memory quota,
    /// isolating any `FX-E401`/`FX-E402` fault to ONLY `vm.mod_id`.
    pub fn invoke_mod_callback<R, F>(&self, weak_vm: &Weak<ModVmHandle>, call: F) -> Option<R>
    where
        F: FnOnce(&ModVmHandle) -> LuaResult<R>,
    {
        self.invoke_mod_callback_inner(weak_vm, true, call)
    }

    pub(crate) fn invoke_mod_callback_inner<R, F>(
        &self,
        weak_vm: &Weak<ModVmHandle>,
        record_non_frame: bool,
        call: F,
    ) -> Option<R>
    where
        F: FnOnce(&ModVmHandle) -> LuaResult<R>,
    {
        let vm = weak_vm.upgrade()?;
        let Some(_gate) = self.lua_gate.enter(CALL_WAIT) else {
            self.record_log(
                &vm.mod_id,
                "warn",
                format!(
                    "FX-W414: a callback of this mod was skipped, because a hook on another thread kept Lua busy for {} ms",
                    CALL_WAIT.as_millis()
                ),
            );
            return None;
        };
        if !vm.alive.load(Ordering::Acquire)
            || vm.quota.frame_blocked()
            || self.is_save_disabled(&vm.mod_id)
            || !self.is_supervisor_running(&vm.mod_id)
        {
            return None;
        }
        let start = Instant::now();
        let in_frame = in_frame_mode();
        let result = {
            let _crumb = fablex_bridge_api::breadcrumbs::CrumbGuard::enter_global(
                fablex_bridge_api::breadcrumbs::Boundary::LuaCallback,
                fablex_bridge_api::breadcrumbs::Mark {
                    mod_ix: u16::try_from(vm.load_order_index)
                        .unwrap_or(fablex_bridge_api::breadcrumbs::MOD_CORE),
                    site: fablex_bridge_api::breadcrumbs::intern_site("lua_callback"),
                    frame: fablex_bridge_api::breadcrumbs::current_frame(),
                    t_us: fablex_bridge_api::breadcrumbs::now_us(),
                    arg: 0,
                },
            );
            vm.expire_callbacks();
            let _guard = vm.quota.enter_call();
            call(&vm)
        };
        vm.quota.note_out_of_memory(&result);
        // A reentrant reload invalidates this result and its accounting.
        if !vm.alive.load(Ordering::Acquire) {
            return None;
        }
        let took = start.elapsed();
        if in_frame {
            let mut costs = self.frame_costs.lock().unwrap_or_else(|e| e.into_inner());
            match costs.get_mut(&vm.mod_id) {
                Some(total) => *total += took,
                None => {
                    costs.insert(vm.mod_id.clone(), took);
                }
            }
        } else if record_non_frame {
            let mut fs = self.frame.lock().unwrap_or_else(|e| e.into_inner());
            fs.mod_state(&vm.mod_id).record_non_frame_call(took);
        }
        let soft_trip = vm.quota.take_soft_trip();
        if soft_trip && vm.quota.active_calls.load(Ordering::Acquire) > 0 {
            // The outer owner guard includes this nested duration. Leave both
            // sticky bits for that guard to classify as a single fault.
            return None;
        }
        // Lua collects garbage over and over close to the memory limit, so a call that runs out
        // of memory can be slow too. Out of memory is the worse of the two.
        let slow_run = (vm.quota.take_slow_run_trip()
            || (vm.quota.max_run_ms > 0
                && took >= std::time::Duration::from_millis(vm.quota.max_run_ms)))
            && !vm.quota.tripped_memory.load(Ordering::Acquire);
        if slow_run {
            let diag = Diagnostic::new(
                ErrorCode::FxE402,
                Severity::Error,
                format!(
                    "Lua mod '{}' exceeded lua_limits.max_run_ms ({} ms; took {:.1} ms)",
                    vm.mod_id,
                    vm.quota.max_run_ms,
                    took.as_secs_f64() * 1000.0
                ),
                vec![vm.mod_id.clone()],
                format!(
                    "Callback ran for {:.1} ms, exceeding hard per-run limit {} ms.",
                    took.as_secs_f64() * 1000.0,
                    vm.quota.max_run_ms
                ),
                "Avoid blocking host calls and long loops in callbacks, or set a higher lua_limits.max_run_ms in manifest.json.",
            );
            self.report_mod_fault(&vm, Fault::SlowRun, diag);
            return None;
        }
        if soft_trip {
            // Per-frame work went over `max_instructions_per_tick`: this call is stopped,
            // the mod keeps running, and the frame runner counts the overrun.
            self.record_soft_overrun(&vm);
            return None;
        }
        let invalid_call = vm.quota.take_invalid_call_reported();
        match result {
            Ok(val) => {
                if vm.quota.is_tripped() {
                    let dummy = mlua::Error::RuntimeError(format!(
                        "resource quota tripped for '{}'",
                        vm.mod_id
                    ));
                    let LuaExecOutcome::Quarantine { diagnostic } =
                        classify_lua_error(&vm.mod_id, None, &vm.quota, &dummy);
                    self.report_mod_fault(&vm, Fault::HardLimit, diagnostic);
                    return None;
                }
                Some(val)
            }
            Err(err) => {
                if invalid_call && !vm.quota.is_tripped() {
                    // Already counted once as `Fault::InvalidCall` at the refused host call.
                    return None;
                }
                let fault = if vm.quota.is_tripped() {
                    Fault::HardLimit
                } else {
                    Fault::ScriptError
                };
                let LuaExecOutcome::Quarantine { diagnostic } =
                    classify_lua_error(&vm.mod_id, None, &vm.quota, &err);
                self.report_mod_fault(&vm, fault, diagnostic);
                None
            }
        }
    }
}

#[cfg(test)]
mod quarantine_exhaustiveness_tests {
    use super::*;

    /// Compile-time exhaustiveness guard (`F-41`): every `DomainCallbackHandle` variant must
    /// be listed explicitly without a wildcard arm. Adding a new handle kind fails compilation
    /// here until `HostShared::detach_vm_external_handles` and `tests/quarantine_residue.rs`
    /// both handle and verify it.
    #[test]
    fn domain_callback_handle_variants_are_exhaustively_tracked() {
        let variants = [
            DomainCallbackHandle::Multiplexer(CallbackHandle(1)),
            DomainCallbackHandle::EventSub(1),
            DomainCallbackHandle::Pipeline(PipelineHandle(1)),
            DomainCallbackHandle::UiMenu(CallbackHandle(1)),
            DomainCallbackHandle::Economy(CallbackHandle(1)),
            DomainCallbackHandle::NpcSocial(CallbackHandle(1)),
            DomainCallbackHandle::Combat(CallbackHandle(1)),
            DomainCallbackHandle::World(CallbackHandle(1)),
            DomainCallbackHandle::WorldAudio(OverrideHandle(1)),
        ];
        let mut tags = Vec::with_capacity(variants.len());
        for handle in variants {
            let tag = match handle {
                DomainCallbackHandle::Multiplexer(_) => "multiplexer",
                DomainCallbackHandle::EventSub(_) => "event_sub",
                DomainCallbackHandle::Pipeline(_) => "pipeline",
                DomainCallbackHandle::UiMenu(_) => "ui_menu",
                DomainCallbackHandle::Economy(_) => "economy",
                DomainCallbackHandle::NpcSocial(_) => "npc_social",
                DomainCallbackHandle::Combat(_) => "combat",
                DomainCallbackHandle::World(_) => "world",
                DomainCallbackHandle::WorldAudio(_) => "world_audio",
            };
            tags.push(tag);
        }
        assert_eq!(tags.len(), 9);
    }

    /// Compile-time guard on `ModVmHandle` fields: adding a new per-VM state or handle field
    /// forces an explicit review of `HostShared::detach_vm_external_handles` and quarantine
    /// residue coverage in `tests/quarantine_residue.rs`.
    #[allow(dead_code)]
    fn assert_mod_vm_handle_fields_reviewed(vm: &ModVmHandle) {
        let ModVmHandle {
            mod_id: _,
            mod_dir: _,
            manifest: _,
            load_order_index: _,
            lua: _,
            quota: _,
            alive: _,
            next_cb_token: _,
            handles: _,
            pending_unref: _,
            given_up: _,
            hook_driver: _,
            config: _,
            config_source: _,
            scheduler: _,
            loading: _,
            ui_windows: _,
            keybind_handlers: _,
            next_keybind_handle: _,
        } = vm;
    }
}
