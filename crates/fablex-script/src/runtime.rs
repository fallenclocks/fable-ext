//! Shared host runtime state, per-mod handle registry, and quarantine teardown.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};

use fablex_bridge_api::{CallbackHandle, DomainId, EngineBridge, OverrideHandle};
use fablex_scene::{CallbackMultiplexer, Diagnostic, ModManifest};
use fablex_sdk::CoSaveStore;
use mlua::{Function, Lua, Result as LuaResult, Table};
use serde_json::{Map as JsonMap, Value as JsonValue};

use crate::events::EventBus;
use crate::sandbox::{classify_lua_error, LuaExecOutcome, QuotaState};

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
    /// VM was quarantined due to `FX-E401` (error) or `FX-E402` (quota/OOM).
    Quarantined,
}

/// Domain-tagged callback handle tracked for atomic detach on quarantine,
/// `reload_mod`, or `TransactionLog` rollback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DomainCallbackHandle {
    Multiplexer(CallbackHandle),
    EventSub(u64),
    UiMenu(CallbackHandle),
    Economy(CallbackHandle),
    NpcSocial(CallbackHandle),
    Combat(CallbackHandle),
    World(CallbackHandle),
    WorldAudio(OverrideHandle),
}

/// Per-mod inventory of registered external hooks and event subscriptions.
#[derive(Debug, Default)]
pub(crate) struct ModOwnedHandles {
    pub items: Vec<DomainCallbackHandle>,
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
    pub config: RwLock<JsonMap<String, JsonValue>>,
}

impl ModVmHandle {
    pub fn record_handle(&self, handle: DomainCallbackHandle) {
        self.handles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .items
            .push(handle);
    }

    pub fn remove_event_handle(&self, sub_id: u64) {
        let mut g = self.handles.lock().unwrap_or_else(|e| e.into_inner());
        g.items
            .retain(|h| !matches!(h, DomainCallbackHandle::EventSub(id) if *id == sub_id));
    }

    pub fn remove_multiplexer_handle(&self, handle: CallbackHandle) {
        let mut g = self.handles.lock().unwrap_or_else(|e| e.into_inner());
        g.items.retain(
            |h| !matches!(h, DomainCallbackHandle::Multiplexer(existing) if *existing == handle),
        );
    }

    pub fn register_lua_callback(&self, func: Function) -> LuaResult<u64> {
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
        table.raw_set(token, func)?;
        Ok(token)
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
    pub cosave: Arc<Mutex<CoSaveStore>>,
    pub config_override_dir: Option<PathBuf>,
    pub active_load_order: RwLock<Vec<String>>,
    pub quarantined: RwLock<BTreeSet<String>>,
    pub diagnostics: Mutex<Vec<Diagnostic>>,
    /// Number of diagnostics removed by `take_diagnostics`. Only changed while the
    /// `diagnostics` lock is held, so `drained + len` is a monotonic sequence number.
    pub diagnostics_drained: std::sync::atomic::AtomicU64,
    pub logs: Mutex<Vec<ScriptLogEntry>>,
    pub addressing: RwLock<Option<Arc<dyn fablex_addrlib::Addressing>>>,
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
        Self {
            engine_bridge,
            multiplexer,
            event_bus,
            cosave,
            config_override_dir,
            active_load_order: RwLock::new(Vec::new()),
            quarantined: RwLock::new(BTreeSet::new()),
            diagnostics: Mutex::new(Vec::new()),
            diagnostics_drained: std::sync::atomic::AtomicU64::new(0),
            logs: Mutex::new(Vec::new()),
            addressing: RwLock::new(None),
        }
    }

    pub fn push_diagnostic(&self, diag: Diagnostic) {
        self.diagnostics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(diag);
    }

    pub fn record_log(&self, mod_id: &str, level: &'static str, message: String) {
        match level {
            "trace" => tracing::trace!(mod_id, %message, "fablex.log"),
            "debug" => tracing::debug!(mod_id, %message, "fablex.log"),
            "info" => tracing::info!(mod_id, %message, "fablex.log"),
            "warn" => tracing::warn!(mod_id, %message, "fablex.log"),
            _ => tracing::error!(mod_id, %message, "fablex.log"),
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

    /// Detaches all multiplexer, event-bus, and RPG domain callbacks belonging to `vm`.
    pub fn detach_vm_external_handles(&self, vm: &ModVmHandle) {
        let items = {
            let mut guard = vm.handles.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut guard.items)
        };
        let _ = self.multiplexer.detach_mod(&vm.mod_id);
        let _ = self.event_bus.detach_mod(&vm.mod_id);
        if let Some(addressing) = self.addressing() {
            addressing.unhook_all(&vm.mod_id);
        }

        if let Some(rpg) = self.engine_bridge.query_rpg_domain() {
            for item in items {
                match item {
                    DomainCallbackHandle::Multiplexer(h) => {
                        let _ = self.multiplexer.detach_handle(h);
                    }
                    DomainCallbackHandle::EventSub(id) => {
                        let _ = self.event_bus.unsubscribe(id);
                    }
                    DomainCallbackHandle::UiMenu(h) => {
                        if let Some(ui) = rpg.ui() {
                            let _ = ui.unsubscribe_menu_event(h);
                        }
                    }
                    DomainCallbackHandle::Economy(h) => {
                        if let Some(econ) = rpg.economy() {
                            let _ = econ.unregister_hook(h);
                        }
                    }
                    DomainCallbackHandle::NpcSocial(h) => {
                        if let Some(npc) = rpg.npc_social() {
                            let _ = npc.unregister_hook(h);
                        }
                    }
                    DomainCallbackHandle::Combat(h) => {
                        if let Some(combat) = rpg.combat() {
                            let _ = combat.unregister_hook(h);
                        }
                    }
                    DomainCallbackHandle::World(h) => {
                        if let Some(world) = rpg.world() {
                            let _ = world.unregister_hook(h);
                        }
                    }
                    DomainCallbackHandle::WorldAudio(h) => {
                        if let Some(world) = rpg.world() {
                            let _ = world.unmount_audio_override(h);
                        }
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
        let _ = vm.lua.set_memory_limit(0);
        self.detach_vm_external_handles(vm);

        if was_alive || first_quarantine {
            tracing::error!(
                mod_id = %vm.mod_id,
                code = %diag.code,
                what = %diag.what,
                "Quarantined Lua mod"
            );
            self.push_diagnostic(diag);
        }
    }

    /// Invokes a tracked callback inside `vm` under its instruction/memory quota,
    /// isolating any `FX-E401`/`FX-E402` fault to ONLY `vm.mod_id`.
    pub fn invoke_mod_callback<R, F>(&self, weak_vm: &Weak<ModVmHandle>, call: F) -> Option<R>
    where
        F: FnOnce(&ModVmHandle) -> LuaResult<R>,
    {
        let vm = weak_vm.upgrade()?;
        if !vm.alive.load(Ordering::Acquire) {
            return None;
        }
        let _guard = vm.quota.enter_call();
        match call(&vm) {
            Ok(val) => {
                if vm.quota.is_tripped() {
                    let dummy = mlua::Error::RuntimeError(format!(
                        "resource quota tripped for '{}'",
                        vm.mod_id
                    ));
                    let LuaExecOutcome::Quarantine { diagnostic } =
                        classify_lua_error(&vm.mod_id, None, &vm.quota, &dummy);
                    self.quarantine_vm(&vm, diagnostic);
                    return None;
                }
                Some(val)
            }
            Err(err) => {
                let LuaExecOutcome::Quarantine { diagnostic } =
                    classify_lua_error(&vm.mod_id, None, &vm.quota, &err);
                self.quarantine_vm(&vm, diagnostic);
                None
            }
        }
    }
}
