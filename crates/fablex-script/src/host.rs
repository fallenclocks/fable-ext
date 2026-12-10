//! Multi-mod Lua 5.4 script host managing isolated per-mod VMs, single-mod
//! fault quarantine (`FX-E401`/`FX-E402`), atomic `reload_mod`, and lifecycle hooks.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use fablex_abi::{FABLEX_ABI_MAJOR, FABLEX_ABI_MINOR};
use fablex_bridge_api::{EngineBridge, HookContext, HookPoint};
use fablex_scene::{
    CallbackMultiplexer, Diagnostic, ErrorCode, LuaLimits, ModManifest, ResolvedMod, Severity,
    TransactionLog,
};
use fablex_sdk::{validate_mod_id, CoSaveStore};
use mlua::{ChunkMode, Function, Value};
use serde_json::Value as JsonValue;

use crate::bindings::{install_fablex_bindings, load_effective_config_map};
use crate::events::EventBus;
use crate::runtime::{HostShared, ModOwnedHandles, ModVmHandle, ModVmStatus, ScriptLogEntry};
use crate::sandbox::{
    activate_memory_limit, classify_lua_error, create_sandboxed_lua, json_to_lua, lua_to_json,
    LuaExecOutcome, QuotaState,
};

#[derive(Clone)]
struct RegisteredModSpec {
    mod_id: String,
    manifest: ModManifest,
    mod_dir: Option<PathBuf>,
    load_order_index: usize,
    inline_scripts: Vec<(String, String)>,
}

/// Configuration for constructing a [`ScriptHost`].
pub struct ScriptHostOptions {
    /// Engine bridge providing build info and optional `0.x-experimental` RPG domains.
    pub engine_bridge: Arc<dyn EngineBridge>,
    /// Shared lock-free callback multiplexer backing `fablex.hooks`.
    pub multiplexer: Arc<CallbackMultiplexer>,
    /// Co-save store providing isolated `fablex.cosave` storage per `mod_id`.
    pub cosave: Arc<Mutex<CoSaveStore>>,
    /// Optional `_config/` user override directory for layered TOML configuration.
    pub config_override_dir: Option<PathBuf>,
}

impl std::fmt::Debug for ScriptHostOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptHostOptions")
            .field("config_override_dir", &self.config_override_dir)
            .finish_non_exhaustive()
    }
}

/// Test/CLI default backed by a `MockEngineBridge` with every domain enabled (`mock` feature).
#[cfg(feature = "mock")]
impl Default for ScriptHostOptions {
    fn default() -> Self {
        Self {
            engine_bridge: Arc::new(
                fablex_bridge_api::MockEngineBridge::new().with_all_mock_domains(),
            ),
            multiplexer: Arc::new(CallbackMultiplexer::new()),
            cosave: Arc::new(Mutex::new(CoSaveStore::new())),
            config_override_dir: None,
        }
    }
}

/// Host orchestrating isolated per-mod Lua 5.4 VMs, cross-VM `EventBus`,
/// per-mod quarantine, and atomic hot-reload (`reload_mod`).
pub struct ScriptHost {
    shared: Arc<HostShared>,
    vms: RwLock<BTreeMap<String, Arc<ModVmHandle>>>,
    specs: RwLock<BTreeMap<String, RegisteredModSpec>>,
}

impl std::fmt::Debug for ScriptHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let vm_count = self.vms.read().unwrap_or_else(|e| e.into_inner()).len();
        let q_count = self
            .shared
            .quarantined
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .len();
        f.debug_struct("ScriptHost")
            .field("loaded_vms", &vm_count)
            .field("quarantined_mods", &q_count)
            .finish()
    }
}

impl ScriptHost {
    /// Creates a new [`ScriptHost`] with the supplied bridge, multiplexer, and co-save store.
    #[must_use]
    pub fn new(options: ScriptHostOptions) -> Self {
        Self {
            shared: Arc::new(HostShared::new(
                options.engine_bridge,
                options.multiplexer,
                Arc::new(EventBus::new()),
                options.cosave,
                options.config_override_dir,
            )),
            vms: RwLock::new(BTreeMap::new()),
            specs: RwLock::new(BTreeMap::new()),
        }
    }

    /// Convenience constructor backed by a fresh `MockEngineBridge` with all 6 RPG
    /// domains enabled (`mock` feature only).
    #[cfg(feature = "mock")]
    #[must_use]
    pub fn with_mock_bridge() -> Self {
        Self::new(ScriptHostOptions::default())
    }

    /// Returns the underlying [`EngineBridge`].
    #[must_use]
    pub fn engine_bridge(&self) -> &Arc<dyn EngineBridge> {
        &self.shared.engine_bridge
    }

    /// Returns the shared [`CallbackMultiplexer`].
    #[must_use]
    pub fn multiplexer(&self) -> &Arc<CallbackMultiplexer> {
        &self.shared.multiplexer
    }

    /// Installs the address library and hook provider behind `fablex.addr`.
    ///
    /// Call before loading mods. Scripts may only resolve or hook IDs listed in their
    /// manifest's `requires_ids`.
    pub fn set_addressing(&self, addressing: Option<Arc<dyn fablex_addrlib::Addressing>>) {
        *self
            .shared
            .addressing
            .write()
            .unwrap_or_else(|e| e.into_inner()) = addressing;
    }

    /// Returns the cross-VM [`EventBus`].
    #[must_use]
    pub fn event_bus(&self) -> &Arc<EventBus> {
        &self.shared.event_bus
    }

    /// Returns the shared [`CoSaveStore`].
    #[must_use]
    pub fn cosave(&self) -> &Arc<Mutex<CoSaveStore>> {
        &self.shared.cosave
    }

    /// Boots isolated Lua 5.4 VMs for every mod in `resolved_mods` that declares or
    /// provides Lua scripts, optionally recording cleanup handles on `tx` for `FX-E407` rollback.
    ///
    /// A syntax, runtime, or quota failure inside one mod quarantines ONLY that mod while
    /// allowing all other healthy mods to finish loading and keep running.
    pub fn load_resolved_mods(
        &self,
        resolved_mods: &[ResolvedMod],
        mut tx: Option<&mut TransactionLog>,
    ) {
        let ids: Vec<String> = resolved_mods.iter().map(|m| m.mod_id.clone()).collect();
        *self
            .shared
            .active_load_order
            .write()
            .unwrap_or_else(|e| e.into_inner()) = ids;

        for (idx, resolved) in resolved_mods.iter().enumerate() {
            let has_scripts = has_any_entry_scripts(resolved);
            if !has_scripts {
                continue;
            }
            let spec = RegisteredModSpec {
                mod_id: resolved.mod_id.clone(),
                manifest: resolved.manifest.clone(),
                mod_dir: resolved.mod_dir.clone(),
                load_order_index: idx,
                inline_scripts: Vec::new(),
            };
            let _ = self.boot_mod_spec(spec);

            if let Some(ref mut log) = tx {
                let shared = Arc::clone(&self.shared);
                let mod_id = resolved.mod_id.clone();
                let target_vm = self
                    .vms
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&mod_id)
                    .cloned();
                log.record_custom(format!("unload lua VM for '{mod_id}'"), move || {
                    if let Some(vm) = target_vm {
                        vm.alive.store(false, Ordering::Release);
                        shared.detach_vm_external_handles(&vm);
                    } else {
                        let _ = shared.multiplexer.detach_mod(&mod_id);
                        let _ = shared.event_bus.detach_mod(&mod_id);
                    }
                    Ok(())
                });
            }
        }
    }

    /// Registers and boots a single in-memory mod VM from inline Lua source code.
    #[allow(clippy::result_large_err)]
    pub fn load_inline_mod(
        &self,
        mod_id: &str,
        chunk_name: &str,
        source: &str,
        limits: Option<LuaLimits>,
        mod_dir: Option<&Path>,
    ) -> Result<(), Diagnostic> {
        if let Err(err) = validate_mod_id(mod_id) {
            let diag = Diagnostic::new(
                ErrorCode::FxE101,
                Severity::Error,
                format!("Invalid mod_id '{mod_id}' passed to ScriptHost"),
                vec![mod_id.to_owned()],
                err.to_string(),
                "Use a valid lowercase identifier matching ^[a-z0-9][a-z0-9_-]{1,63}$.",
            );
            self.shared.push_diagnostic(diag.clone());
            return Err(diag);
        }

        let manifest_val = serde_json::json!({
            "schema_version": 1,
            "mod_id": mod_id,
            "name": mod_id,
            "version": "1.0.0",
            "abi_version": format!("{FABLEX_ABI_MAJOR}.{FABLEX_ABI_MINOR}"),
        });
        let mut manifest = ModManifest::from_json_value(manifest_val, Some(mod_id), None)?;
        manifest.lua_limits = limits;

        let idx = {
            let mut order = self
                .shared
                .active_load_order
                .write()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = order.iter().position(|id| id == mod_id) {
                pos
            } else {
                order.push(mod_id.to_owned());
                order.len() - 1
            }
        };

        let spec = RegisteredModSpec {
            mod_id: mod_id.to_owned(),
            manifest,
            mod_dir: mod_dir.map(Path::to_path_buf),
            load_order_index: idx,
            inline_scripts: vec![(chunk_name.to_owned(), source.to_owned())],
        };
        self.boot_mod_spec(spec)
    }

    #[allow(clippy::result_large_err)]
    fn boot_mod_spec(&self, spec: RegisteredModSpec) -> Result<(), Diagnostic> {
        let mod_id = spec.mod_id.clone();
        self.specs
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(mod_id.clone(), spec.clone());

        // Tear down any previously loaded VM for this mod cleanly first.
        self.teardown_existing_vm(&mod_id);
        self.shared
            .quarantined
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&mod_id);

        let scripts_root = spec.mod_dir.as_ref().map(|d| d.join("scripts"));
        let quota = Arc::new(QuotaState::from_optional(spec.manifest.lua_limits.as_ref()));

        let lua = match create_sandboxed_lua(&mod_id, scripts_root.as_deref(), &quota) {
            Ok(l) => l,
            Err(err) => {
                let diag = Diagnostic::new(
                    ErrorCode::FxE401,
                    Severity::Error,
                    format!("Failed creating sandboxed Lua VM for '{mod_id}'"),
                    vec![mod_id.clone()],
                    err.to_string(),
                    "Verify fablex-script Lua 5.4 runtime configuration.",
                );
                self.shared
                    .quarantined
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(mod_id);
                self.shared.push_diagnostic(diag.clone());
                return Err(diag);
            }
        };

        let config_map = load_effective_config_map(
            spec.mod_dir.as_deref(),
            self.shared.config_override_dir.as_deref(),
            &mod_id,
        )
        .unwrap_or_default();

        let vm = Arc::new(ModVmHandle {
            mod_id: mod_id.clone(),
            mod_dir: spec.mod_dir.clone(),
            manifest: spec.manifest.clone(),
            load_order_index: spec.load_order_index,
            lua,
            quota: Arc::clone(&quota),
            alive: AtomicBool::new(true),
            next_cb_token: AtomicU64::new(1),
            handles: Mutex::new(ModOwnedHandles::default()),
            config: RwLock::new(config_map),
        });

        if let Err(err) = install_fablex_bindings(&vm, &self.shared) {
            let LuaExecOutcome::Quarantine { diagnostic } =
                classify_lua_error(&mod_id, None, &vm.quota, &err);
            self.shared.quarantine_vm(&vm, diagnostic.clone());
            self.vms
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .insert(mod_id, vm);
            return Err(diagnostic);
        }

        if let Err(err) = activate_memory_limit(&vm.lua, &vm.quota) {
            let LuaExecOutcome::Quarantine { diagnostic } =
                classify_lua_error(&mod_id, None, &vm.quota, &err);
            self.shared.quarantine_vm(&vm, diagnostic.clone());
            self.vms
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .insert(mod_id, vm);
            return Err(diagnostic);
        }

        self.vms
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(mod_id.clone(), Arc::clone(&vm));

        // Execute declared or inline scripts cleanly under quota.
        let scripts_to_run = match collect_entry_scripts(&spec) {
            Ok(s) => s,
            Err(diag) => {
                self.shared.quarantine_vm(&vm, diag.clone());
                return Err(diag);
            }
        };
        for (chunk_label, source) in scripts_to_run {
            self.run_chunk_on_vm(&vm, &chunk_label, &source)?;
        }

        Ok(())
    }

    #[allow(clippy::result_large_err)]
    fn run_chunk_on_vm(
        &self,
        vm: &Arc<ModVmHandle>,
        chunk_label: &str,
        source: &str,
    ) -> Result<JsonValue, Diagnostic> {
        if !vm.alive.load(Ordering::Acquire) {
            return Err(Diagnostic::new(
                ErrorCode::FxE401,
                Severity::Error,
                format!("Mod '{}' is quarantined", vm.mod_id),
                vec![vm.mod_id.clone()],
                format!(
                    "Refused to execute '{chunk_label}' in quarantined mod '{}'.",
                    vm.mod_id
                ),
                "Fix the prior script fault and call reload_mod or disable the mod.",
            )
            .with_location(chunk_label));
        }

        let _guard = vm.quota.enter_call();
        let full_chunk = format!("@{chunk_label}");
        let eval_res: mlua::Result<Value> = vm
            .lua
            .load(source)
            .set_name(&full_chunk)
            .set_mode(ChunkMode::Text)
            .eval();

        match eval_res {
            Ok(val) => {
                if vm.quota.is_tripped() {
                    let dummy = mlua::Error::RuntimeError(format!(
                        "resource quota exceeded in '{}'",
                        vm.mod_id
                    ));
                    let LuaExecOutcome::Quarantine { diagnostic } =
                        classify_lua_error(&vm.mod_id, Some(chunk_label), &vm.quota, &dummy);
                    self.shared.quarantine_vm(vm, diagnostic.clone());
                    return Err(diagnostic);
                }
                Ok(lua_to_json(&val).unwrap_or(JsonValue::Null))
            }
            Err(err) => {
                let LuaExecOutcome::Quarantine { diagnostic } =
                    classify_lua_error(&vm.mod_id, Some(chunk_label), &vm.quota, &err);
                self.shared.quarantine_vm(vm, diagnostic.clone());
                Err(diagnostic)
            }
        }
    }

    /// Executes an ad-hoc Lua snippet inside `mod_id`'s isolated VM under its quota.
    ///
    /// On syntax, runtime, or quota failure, quarantines ONLY `mod_id` and returns `FX-E401`/`FX-E402`.
    #[allow(clippy::result_large_err)]
    pub fn exec_in_mod(
        &self,
        mod_id: &str,
        chunk_name: &str,
        source: &str,
    ) -> Result<JsonValue, Diagnostic> {
        let vm = self
            .vms
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(mod_id)
            .cloned()
            .ok_or_else(|| {
                Diagnostic::new(
                    ErrorCode::FxE401,
                    Severity::Error,
                    format!("No loaded Lua VM for mod '{mod_id}'"),
                    vec![mod_id.to_owned()],
                    format!("Mod '{mod_id}' does not have a registered VM in ScriptHost."),
                    "Load the mod before executing scripts against it.",
                )
            })?;
        self.run_chunk_on_vm(&vm, chunk_name, source)
    }

    /// Invokes a global Lua lifecycle callback (e.g., `on_world_pre_init`,
    /// `on_world_post_init`, `on_tick`) across all active, non-quarantined mod VMs
    /// in load order, isolating faults per mod.
    pub fn dispatch_lifecycle_global(&self, func_name: &str, arg: Option<f64>) -> Vec<Diagnostic> {
        let ordered_ids = self
            .shared
            .active_load_order
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let mut emitted = Vec::new();
        for id in ordered_ids {
            let vm_opt = self
                .vms
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .get(&id)
                .cloned();
            let Some(vm) = vm_opt else {
                continue;
            };
            if !vm.alive.load(Ordering::Acquire) {
                continue;
            }
            let diag_before = self
                .shared
                .diagnostics
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .len();
            let weak_vm = Arc::downgrade(&vm);
            self.shared.invoke_mod_callback(&weak_vm, |v| {
                let func_val: Value = v.lua.globals().get(func_name)?;
                if let Value::Function(func) = func_val {
                    match arg {
                        Some(x) => func.call::<()>(x)?,
                        None => func.call::<()>(())?,
                    }
                }
                Ok(())
            });
            let all_diags = self
                .shared
                .diagnostics
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if all_diags.len() > diag_before {
                emitted.extend_from_slice(&all_diags[diag_before..]);
            }
        }
        emitted
    }

    /// Convenience helper dispatching `HookPoint` through [`CallbackMultiplexer`] so
    /// Lua hooks registered via `fablex.hooks.on` run cleanly with fault isolation.
    pub fn dispatch_hook(&self, hook_point: &HookPoint, ctx: &mut HookContext) {
        let _ = self.shared.multiplexer.dispatch(hook_point, ctx);
    }

    /// Evaluates a JSON-serializable expression inside `mod_id` and returns its result.
    #[allow(clippy::result_large_err)]
    pub fn eval_json_in_mod(
        &self,
        mod_id: &str,
        chunk_name: &str,
        expr_lua: &str,
    ) -> Result<JsonValue, Diagnostic> {
        self.exec_in_mod(mod_id, chunk_name, expr_lua)
    }

    /// Calls a named Lua global function with JSON argument inside `mod_id`.
    #[allow(clippy::result_large_err)]
    pub fn call_global_in_mod(
        &self,
        mod_id: &str,
        func_name: &str,
        arg: &JsonValue,
    ) -> Result<JsonValue, Diagnostic> {
        let vm = self
            .vms
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(mod_id)
            .cloned()
            .ok_or_else(|| {
                Diagnostic::new(
                    ErrorCode::FxE401,
                    Severity::Error,
                    format!("No loaded Lua VM for mod '{mod_id}'"),
                    vec![mod_id.to_owned()],
                    format!("Mod '{mod_id}' is not loaded in ScriptHost."),
                    "Load the mod first.",
                )
            })?;
        if !vm.alive.load(Ordering::Acquire) {
            return Err(Diagnostic::new(
                ErrorCode::FxE401,
                Severity::Error,
                format!("Mod '{mod_id}' is quarantined"),
                vec![mod_id.to_owned()],
                format!("Cannot invoke '{func_name}' on quarantined mod '{mod_id}'."),
                "Reload or fix the quarantined mod.",
            ));
        }
        let _guard = vm.quota.enter_call();
        let res = (|| -> mlua::Result<Value> {
            let func: Function = vm.lua.globals().get(func_name)?;
            let lua_arg = json_to_lua(&vm.lua, arg)?;
            func.call::<Value>(lua_arg)
        })();
        match res {
            Ok(v) => {
                if vm.quota.is_tripped() {
                    let dummy = mlua::Error::RuntimeError(format!(
                        "resource quota exceeded calling '{func_name}'"
                    ));
                    let LuaExecOutcome::Quarantine { diagnostic } =
                        classify_lua_error(mod_id, Some(func_name), &vm.quota, &dummy);
                    self.shared.quarantine_vm(&vm, diagnostic.clone());
                    return Err(diagnostic);
                }
                Ok(lua_to_json(&v).unwrap_or(JsonValue::Null))
            }
            Err(err) => {
                let LuaExecOutcome::Quarantine { diagnostic } =
                    classify_lua_error(mod_id, Some(func_name), &vm.quota, &err);
                self.shared.quarantine_vm(&vm, diagnostic.clone());
                Err(diagnostic)
            }
        }
    }

    /// Atomically hot-reloads `mod_id`: drops its old VM, detaches all of its
    /// callbacks/event subscriptions/domain hooks, and boots a completely clean VM
    /// reading fresh scripts from disk (if backed by `mod_dir`) with zero leaked state.
    #[allow(clippy::result_large_err)]
    pub fn reload_mod(&self, mod_id: &str) -> Result<(), Diagnostic> {
        let spec = self
            .specs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(mod_id)
            .cloned()
            .ok_or_else(|| {
                Diagnostic::new(
                    ErrorCode::FxE401,
                    Severity::Error,
                    format!("Cannot hot-reload unknown mod '{mod_id}'"),
                    vec![mod_id.to_owned()],
                    format!("Mod '{mod_id}' is not registered in ScriptHost."),
                    "Load the mod before calling reload_mod.",
                )
            })?;

        self.boot_mod_spec(spec)
    }

    /// Cleanly tears down and unloads `mod_id`'s VM, detaching all callbacks and events.
    pub fn unload_mod(&self, mod_id: &str) {
        self.teardown_existing_vm(mod_id);
        self.specs
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(mod_id);
    }

    fn teardown_existing_vm(&self, mod_id: &str) {
        let old = self
            .vms
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(mod_id);
        if let Some(vm) = old {
            vm.alive.store(false, Ordering::Release);
            let _ = vm.lua.set_memory_limit(0);
            self.shared.detach_vm_external_handles(&vm);
            drop(vm);
        } else {
            let _ = self.shared.multiplexer.detach_mod(mod_id);
            let _ = self.shared.event_bus.detach_mod(mod_id);
        }
    }

    /// Returns the sorted `mod_id`s of all registered VMs (active or quarantined).
    #[must_use]
    pub fn loaded_mod_ids(&self) -> Vec<String> {
        self.vms
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect()
    }

    /// Returns the lifecycle [`ModVmStatus`] for `mod_id`, if registered.
    #[must_use]
    pub fn mod_status(&self, mod_id: &str) -> Option<ModVmStatus> {
        if self.is_quarantined(mod_id) {
            return Some(ModVmStatus::Quarantined);
        }
        let guard = self.vms.read().unwrap_or_else(|e| e.into_inner());
        guard.get(mod_id).map(|vm| {
            if vm.alive.load(Ordering::Acquire) {
                ModVmStatus::Active
            } else {
                ModVmStatus::Quarantined
            }
        })
    }

    /// Returns `true` if `mod_id` is currently quarantined due to `FX-E401` / `FX-E402`.
    #[must_use]
    pub fn is_quarantined(&self, mod_id: &str) -> bool {
        self.shared
            .quarantined
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(mod_id)
    }

    /// Returns the sorted list of currently quarantined `mod_id`s.
    #[must_use]
    pub fn quarantined_mods(&self) -> Vec<String> {
        self.shared
            .quarantined
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    /// Returns all structured diagnostics recorded by this [`ScriptHost`].
    #[must_use]
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        self.shared
            .diagnostics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Drains and returns all structured diagnostics recorded so far.
    pub fn take_diagnostics(&self) -> Vec<Diagnostic> {
        let mut g = self
            .shared
            .diagnostics
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.shared
            .diagnostics_drained
            .fetch_add(g.len() as u64, Ordering::AcqRel);
        std::mem::take(&mut *g)
    }

    /// Returns diagnostics recorded at or after sequence number `seq`, plus the
    /// sequence number to pass next time.
    ///
    /// Sequence numbers count every diagnostic ever recorded and never go backwards,
    /// even when another consumer drains them with [`Self::take_diagnostics`], so a
    /// reader never skips new entries. Entries drained before they were read are gone.
    #[must_use]
    pub fn diagnostics_since(&self, seq: u64) -> (Vec<Diagnostic>, u64) {
        let g = self
            .shared
            .diagnostics
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let drained = self.shared.diagnostics_drained.load(Ordering::Acquire);
        let start = usize::try_from(seq.saturating_sub(drained))
            .unwrap_or(usize::MAX)
            .min(g.len());
        (g[start..].to_vec(), drained + g.len() as u64)
    }

    /// Returns all log lines recorded via `fablex.log.*`.
    #[must_use]
    pub fn logs(&self) -> Vec<ScriptLogEntry> {
        self.shared
            .logs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

fn has_any_entry_scripts(resolved: &ResolvedMod) -> bool {
    if let Some(ref tiers) = resolved.manifest.tiers {
        if !tiers.scripts.is_empty() {
            return true;
        }
    }
    if let Some(ref dir) = resolved.mod_dir {
        if dir.join("scripts/main.lua").is_file() {
            return true;
        }
    }
    false
}

#[allow(clippy::result_large_err)]
fn collect_entry_scripts(spec: &RegisteredModSpec) -> Result<Vec<(String, String)>, Diagnostic> {
    if !spec.inline_scripts.is_empty() {
        return Ok(spec.inline_scripts.clone());
    }
    let Some(ref mod_dir) = spec.mod_dir else {
        return Ok(Vec::new());
    };

    let mut rel_paths: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();

    if let Some(ref tiers) = spec.manifest.tiers {
        for rel_vp in &tiers.scripts {
            let s = rel_vp.as_str().to_owned();
            if seen.insert(s.clone()) {
                rel_paths.push(s);
            }
        }
    }
    if rel_paths.is_empty() && mod_dir.join("scripts/main.lua").is_file() {
        rel_paths.push("scripts/main.lua".to_owned());
    }

    let mut out = Vec::with_capacity(rel_paths.len());
    for rel in rel_paths {
        let abs = mod_dir.join(&rel);
        let src = std::fs::read_to_string(&abs).map_err(|err| {
            Diagnostic::new(
                ErrorCode::FxE401,
                Severity::Error,
                format!("Failed reading script '{rel}' for mod '{}'", spec.mod_id),
                vec![spec.mod_id.clone()],
                format!("I/O error reading '{rel}': {err}"),
                format!(
                    "Verify '{rel}' exists in '{}' and is valid UTF-8.",
                    spec.mod_id
                ),
            )
            .with_location(&rel)
        })?;
        out.push((rel, src));
    }

    Ok(out)
}
