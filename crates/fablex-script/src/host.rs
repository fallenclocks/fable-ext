//! Multi-mod Lua 5.4 script host managing isolated per-mod VMs, single-mod
//! fault quarantine (`FX-E401`/`FX-E402`), atomic `reload_mod`, and lifecycle hooks.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use fablex_abi::{FABLEX_ABI_MAJOR, FABLEX_ABI_MINOR};
use fablex_bridge_api::{EngineBridge, HookContext, HookPoint, ModSide};
use fablex_scene::{
    CallbackMultiplexer, Diagnostic, ErrorCode, LuaLimits, ModManifest, ResolvedMod, Severity,
    TransactionLog,
};
use fablex_sdk::{validate_mod_id, CoSaveStore};
use mlua::chunk::ChunkMode;
use mlua::thread::ThreadStatus;
use mlua::{Function, MultiValue, Value};
use serde_json::Value as JsonValue;

use crate::bindings::{install_fablex_bindings, load_effective_config_map};
use crate::crash_locals;
use crate::events::{EventBus, GAME_CLOSING_TOPIC};
use crate::frame::{
    Fault, FrameEvent, FrameReport, FrameSettings, ModFrameStats, SupervisorAction,
    SupervisorPolicy, SupervisorState, BUDGET_REPORT_INTERVAL_FRAMES,
};
use crate::history::HistoryBatch;
use crate::hook_calls::OtherThreadMark;
use crate::interop::InteropRegistry;
use crate::lua_gate::{LuaGateGuard, CALL_WAIT, FRAME_WAIT};
use crate::runtime::{HostShared, ModOwnedHandles, ModVmHandle, ModVmStatus, ScriptLogEntry};
use crate::sandbox::{
    activate_memory_limit, classify_lua_error, create_sandboxed_lua, json_to_lua, lua_to_json,
    readable_error, with_frame_mode, LuaExecOutcome, QuotaState,
};
use crate::scheduler::DueWork;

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
    /// Declared `(target_schema, migrations)` per resolved mod for automatic co-save migration.
    cosave_schemas: RwLock<BTreeMap<String, (u32, Vec<fablex_sdk::CoSaveMigrationStep>)>>,
    // First ready completes boot. After a load it completes that same transition.
    awaiting_ready: AtomicBool,
    /// Game values that no mod could change because Lua was busy.
    skipped_values: AtomicU64,
    /// Boot lifecycle callbacks already dispatched to every mod, in order. A hot-reloaded
    /// mod gets these again, then `on_reload`, so it ends up in the same state as at boot.
    lifecycle_seen: Mutex<Vec<&'static str>>,
}

impl Drop for ScriptHost {
    fn drop(&mut self) {
        self.flush_config_writes();
        // External dispatchers can outlive this host. Invalidate every snapshot
        // first, then detach exact handles without sweeping native registrations
        // that happen to share an owner name.
        let vms = self.vms.get_mut().unwrap_or_else(|e| e.into_inner());
        for vm in vms.values() {
            vm.alive.store(false, Ordering::Release);
        }
        for vm in vms.values() {
            let items =
                std::mem::take(&mut vm.handles.lock().unwrap_or_else(|e| e.into_inner()).items);
            self.shared.detach_recorded_handles(items);
        }
    }
}

/// Boot lifecycle callbacks that a hot reload replays, in dispatch order.
const REPLAYED_LIFECYCLE: [&str; 3] = ["on_init", "on_world_pre_init", "on_world_ready"];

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

/// Compiles a line of Lua, as an expression first, so `1 + 1` has a value.
fn compile_snippet(
    lua: &mlua::Lua,
    chunk_name: &str,
    source: &str,
) -> mlua::Result<mlua::Function> {
    let compile = |text: String| {
        lua.load(text)
            .set_name(format!("@{chunk_name}"))
            .set_mode(ChunkMode::Text)
            .into_function()
    };
    compile(format!("return {source}")).or_else(|_| compile(source.to_owned()))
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
            cosave_schemas: RwLock::new(BTreeMap::new()),
            awaiting_ready: AtomicBool::new(true),
            skipped_values: AtomicU64::new(0),
            lifecycle_seen: Mutex::new(Vec::new()),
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

    /// Returns the shared value [`PipelineRegistry`](fablex_scene::PipelineRegistry).
    #[must_use]
    pub fn pipelines(&self) -> &Arc<fablex_scene::PipelineRegistry> {
        &self.shared.pipelines
    }

    /// Evaluates a named value pipeline seam through [`Self::pipelines`].
    #[must_use]
    pub fn evaluate_pipeline(
        &self,
        seam: &str,
        base: f64,
        ctx: &HookContext,
    ) -> fablex_scene::PipelineOutcome {
        self.shared.pipelines.evaluate(seam, base, ctx)
    }

    /// Evaluates `seam` for a value that the game is working out right now, on whichever
    /// thread the game does it.
    ///
    /// The game waits for the result. So when other Lua code keeps running for too long, this
    /// returns `None` and the game goes on with its own value, as with a `fablex.addr` hook.
    #[must_use]
    pub fn evaluate_game_value(
        &self,
        seam: &str,
        base: f64,
        ctx: &HookContext,
    ) -> Option<fablex_scene::PipelineOutcome> {
        let Some(_gate) = self.shared.lua_gate.enter_for_hook() else {
            self.report_skipped_value(seam);
            return None;
        };
        let _mark = OtherThreadMark::set(!self.shared.is_on_frame_thread());
        Some(self.shared.pipelines.evaluate(seam, base, ctx))
    }

    fn report_skipped_value(&self, seam: &str) {
        let skipped = self.skipped_values.fetch_add(1, Ordering::Relaxed) + 1;
        // The first one, then every tenfold, so a busy fight cannot flood the log.
        if skipped == 10u64.pow(skipped.ilog10()) {
            self.shared.record_log(
                "fablex-pipelines",
                "warn",
                format!(
                    "FX-W414: {skipped} game value(s), this time {seam}, stayed as the game made them, because other Lua code was running"
                ),
            );
        }
    }

    /// Sets the deterministic session PRNG seed used to derive each mod VM's `math.random`
    /// stream (`F-77`). Call before loading mods so every mod starts from the recorded seed.
    pub fn set_session_seed(&self, seed: u64) {
        self.shared.session_seed.store(seed, Ordering::Release);
    }

    /// Returns the active session PRNG seed (`F-77`).
    #[must_use]
    pub fn session_seed(&self) -> u64 {
        self.shared.session_seed.load(Ordering::Acquire)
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

    /// Installs the content records behind `fablex.content` (new items from `content/*.json`).
    ///
    /// Call before loading mods. Without them, `fablex.content.list()` is empty.
    pub fn set_content(&self, registry: Option<Arc<fablex_scene::ContentRegistry>>) {
        *self
            .shared
            .content
            .write()
            .unwrap_or_else(|e| e.into_inner()) = registry;
    }

    /// Returns the currently installed content registry, if any.
    #[must_use]
    pub fn content(&self) -> Option<Arc<fablex_scene::ContentRegistry>> {
        self.shared
            .content
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Installs the overlay window registry behind `fablex.ui` (Lua mod windows).
    ///
    /// Call before loading mods. Without one, `fablex.ui.is_available()` is `false` and
    /// windows are kept as objects but never drawn.
    pub fn set_overlay_ui(&self, registry: Option<Arc<fablex_bridge_api::OverlayUiRegistry>>) {
        *self
            .shared
            .overlay_ui
            .write()
            .unwrap_or_else(|e| e.into_inner()) = registry;
    }

    /// Returns the cross-VM [`EventBus`].
    #[must_use]
    pub fn event_bus(&self) -> &Arc<EventBus> {
        &self.shared.event_bus
    }

    /// Actor control leases (`fablex.leases`), shared with native plugins. The runtime calls
    /// [`LeaseService::release_all`](fablex_bridge_api::LeaseService::release_all) when a save
    /// loads and `preempt_all` when the game takes over.
    #[must_use]
    pub fn leases(&self) -> &Arc<fablex_bridge_api::LeaseService> {
        &self.shared.leases
    }

    /// Returns the morph channel runtime (`fablex.morphs`). Native plugins write through the
    /// same one, so their values compose with Lua mods'.
    #[must_use]
    pub fn morphs(&self) -> &Arc<crate::morphs::MorphHost> {
        &self.shared.morphs
    }

    /// Returns the interop registry (`fablex.interop`, capability flags). Native plugins
    /// register and call interfaces through the same registry.
    #[must_use]
    pub fn interop(&self) -> &Arc<InteropRegistry> {
        &self.shared.interop
    }

    /// Records every mod's declared `provides`, so an undeclared runtime `provide` gets an
    /// `FX-W110` warning. [`Self::load_resolved_mods`] does this too; call it first when native
    /// plugins load before Lua.
    pub fn declare_interfaces(&self, resolved_mods: &[ResolvedMod]) {
        for m in resolved_mods {
            self.shared.interop.declare(&m.mod_id, &m.manifest.provides);
        }
    }

    /// Returns the shared [`CoSaveStore`].
    #[must_use]
    pub fn cosave(&self) -> &Arc<Mutex<CoSaveStore>> {
        &self.shared.cosave
    }

    /// Returns the pairing state reported by `fablex.cosave.pairing()`.
    #[must_use]
    pub fn cosave_pairing(&self) -> fablex_sdk::PairingState {
        fablex_sdk::PairingState::from_u8(
            self.shared
                .cosave_pairing
                .load(std::sync::atomic::Ordering::Acquire),
        )
    }

    /// Sets the pairing state reported by `fablex.cosave.pairing()`.
    pub fn set_cosave_pairing(&self, state: fablex_sdk::PairingState) {
        self.shared
            .cosave_pairing
            .store(state.as_u8(), std::sync::atomic::Ordering::Release);
    }

    /// Installs the core toast sink invoked by the `ShowToast` actuator (`F-75`).
    pub fn set_toast_sink(&self, sink: Option<crate::actuators::ToastSink>) {
        *self
            .shared
            .toast_sink
            .write()
            .unwrap_or_else(|e| e.into_inner()) = sink;
    }

    /// Gives scripts the state of each mod's native plugins (`fablex.mod.plugin_state`).
    pub fn set_native_states(&self, states: crate::runtime::NativeStates) {
        *self
            .shared
            .native_states
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(states);
    }

    /// Executes an actuator request on behalf of `mod_id` through the single actuator door
    /// (shared by Lua `fablex.act.*` and native C ABI `FablexHostApi::actuate`; `F-75`).
    #[must_use]
    pub fn actuate(
        &self,
        mod_id: &str,
        name: &str,
        args: &JsonValue,
    ) -> fablex_bridge_api::ActuatorOutcome {
        let mod_ix = fablex_bridge_api::breadcrumbs::mod_index(mod_id);
        crate::actuators::execute_actuator(&self.shared, mod_id, mod_ix, name, args)
    }

    /// Disables the given mods for the active save (e.g. `FX-E409` co-save schema downgrade),
    /// suspending their pipeline handlers and releasing their leases while keeping their state
    /// and parked co-save data intact. Calling again on another save load re-enables mods that
    /// are no longer in `mods`.
    pub fn set_save_disabled_mods(&self, mods: BTreeSet<String>) {
        let prev = {
            let mut guard = self
                .shared
                .save_disabled
                .write()
                .unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut *guard, mods.clone())
        };
        for mod_id in prev.difference(&mods) {
            self.shared.pipelines.set_mod_suspended(mod_id, false);
        }
        for mod_id in mods.difference(&prev) {
            self.shared.pipelines.set_mod_suspended(mod_id, true);
            self.shared
                .leases
                .release_mod(mod_id, fablex_bridge_api::LeaseReleaseReason::SaveLoad);
        }
        // Run declarative forward co-save migrations for all non-disabled loaded mods right
        // after a save is loaded and before `SaveLoad` / `on_load` callbacks execute.
        let _ = self.migrate_loaded_cosave();
    }

    /// Records each mod's declared `cosave.schema` with its data, as a save in the game does.
    pub(crate) fn stamp_cosave_schemas(&self) {
        let disabled = self.save_disabled_mods();
        let specs = self.specs.read().unwrap_or_else(|e| e.into_inner());
        let mut store = self.shared.cosave.lock().unwrap_or_else(|e| e.into_inner());
        for mod_id in store.mods_with_data() {
            if let Some(spec) = specs.get(&mod_id).filter(|_| !disabled.contains(&mod_id)) {
                let schema = spec.manifest.cosave.map_or(1, |c| c.schema.max(1));
                let _ = store.set_mod_schema_version(&mod_id, schema);
            }
        }
    }

    /// Executes declarative `cosave.migrations` step chains declared by resolved manifests
    /// against the active [`CoSaveStore`] for all mods not disabled for the current save.
    pub fn migrate_loaded_cosave(&self) -> Vec<fablex_sdk::ModMigrationReport> {
        let schemas = self
            .cosave_schemas
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if schemas.is_empty() {
            return Vec::new();
        }
        let disabled = self.save_disabled_mods();
        let mut reports = Vec::new();
        let mut pending_logs: Vec<(String, &'static str, String)> = Vec::new();
        let mut pending_diags: Vec<Diagnostic> = Vec::new();
        let mut failed: BTreeSet<String> = BTreeSet::new();
        {
            let mut store = self.shared.cosave.lock().unwrap_or_else(|e| e.into_inner());
            for (mod_id, (target_schema, steps)) in &schemas {
                if disabled.contains(mod_id) || steps.is_empty() || *target_schema <= 1 {
                    continue;
                }
                match store.migrate_mod_schema(mod_id, *target_schema, steps) {
                    Ok(rep) => {
                        if rep.status == fablex_sdk::ModMigrationStatus::Migrated {
                            pending_logs.push((
                                mod_id.clone(),
                                "info",
                                format!(
                                    "Migrated co-save schema v{} -> v{} ({} steps, {} entries changed)",
                                    rep.from_schema,
                                    rep.to_schema,
                                    rep.steps_applied,
                                    rep.entries_changed
                                ),
                            ));
                        }
                        reports.push(rep);
                    }
                    Err(err) => {
                        failed.insert(mod_id.clone());
                        pending_logs.push((
                            mod_id.clone(),
                            "error",
                            format!(
                                "Co-save schema migration failed (rolled back cleanly); mod disabled for this save and its data kept parked: {err}"
                            ),
                        ));
                        pending_diags.push(Diagnostic::new(
                            ErrorCode::FxE401,
                            Severity::Error,
                            format!("Co-save migration failed for mod '{mod_id}'"),
                            vec![mod_id.clone()],
                            err.to_string(),
                            "The mod is disabled for this save and its data is kept parked. Verify `cosave.migrations` in manifest.json matches the stored JSON value shapes for each key, then load the save again.",
                        ));
                    }
                }
            }
        }
        // A mod whose stored data could not be migrated must not run its new code against the
        // old data shape, and the save path must not stamp the new schema over unmigrated data.
        // Disable it for this save (like `FX-E409`): its data stays parked and the migration is
        // retried on the next load.
        if !failed.is_empty() {
            {
                let mut guard = self
                    .shared
                    .save_disabled
                    .write()
                    .unwrap_or_else(|e| e.into_inner());
                guard.extend(failed.iter().cloned());
            }
            for mod_id in &failed {
                self.shared.pipelines.set_mod_suspended(mod_id, true);
                self.shared
                    .leases
                    .release_mod(mod_id, fablex_bridge_api::LeaseReleaseReason::SaveLoad);
            }
        }
        for (mod_id, level, msg) in pending_logs {
            self.shared.record_log(&mod_id, level, msg);
        }
        for diag in pending_diags {
            self.shared.push_diagnostic(diag);
        }
        reports
    }

    /// Whether this mod is disabled for the currently loaded save.
    #[must_use]
    pub fn is_save_disabled(&self, mod_id: &str) -> bool {
        self.shared.is_save_disabled(mod_id)
    }

    /// Returns the set of mods currently disabled for the active save (e.g. `FX-E409`).
    #[must_use]
    pub fn save_disabled_mods(&self) -> BTreeSet<String> {
        self.shared
            .save_disabled
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Boots isolated Lua 5.4 VMs for every mod in `resolved_mods` that declares or
    /// provides Lua scripts, optionally recording cleanup handles on `tx` for `FX-E407` rollback.
    ///
    /// A syntax, runtime, or quota failure inside one mod quarantines ONLY that mod while
    /// allowing all other healthy mods to finish loading and keep running.
    pub fn load_resolved_mods(
        &self,
        resolved_mods: &[ResolvedMod],
        tx: Option<&mut TransactionLog>,
    ) {
        self.load_resolved_mods_timed(resolved_mods, tx, &mut |_, _| {});
    }

    /// [`Self::load_resolved_mods`], reporting how long each mod with scripts took to load.
    pub fn load_resolved_mods_timed(
        &self,
        resolved_mods: &[ResolvedMod],
        mut tx: Option<&mut TransactionLog>,
        on_loaded: &mut dyn FnMut(&str, Duration),
    ) {
        let ids: Vec<String> = resolved_mods.iter().map(|m| m.mod_id.clone()).collect();
        self.shared.pipelines.set_load_order(&ids);
        fablex_bridge_api::breadcrumbs::set_load_order(&ids);
        {
            let mut schemas = self
                .cosave_schemas
                .write()
                .unwrap_or_else(|e| e.into_inner());
            schemas.clear();
            for m in resolved_mods {
                let target_schema = m.manifest.cosave.map_or(1, |c| c.schema.max(1));
                if !m.manifest.cosave_migrations.is_empty() {
                    schemas.insert(
                        m.mod_id.clone(),
                        (target_schema, m.manifest.cosave_migrations.clone()),
                    );
                }
            }
        }
        for m in resolved_mods {
            self.shared
                .pipelines
                .set_declared_overrides(&m.mod_id, m.manifest.pipeline_overrides.iter().cloned());
        }
        *self
            .shared
            .active_load_order
            .write()
            .unwrap_or_else(|e| e.into_inner()) = ids;
        self.declare_interfaces(resolved_mods);
        let _ = self.migrate_loaded_cosave();
        self.load_character_data(resolved_mods, tx.as_deref_mut());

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
            let started = Instant::now();
            let _ = self.boot_mod_spec(spec);
            on_loaded(&resolved.mod_id, started.elapsed());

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
                        let _ = shared.event_bus.detach_side(&mod_id, ModSide::Lua);
                        let _ = shared.pipelines.detach_side(&mod_id, ModSide::Lua);
                    }
                    Ok(())
                });
            }
        }
    }

    /// Loads every mod's `character/*.json` (tags, body packages, rules) and the user's
    /// exclusion list (`<mods dir>/_user/character_exclusions.json`), and serves body package
    /// files under their synthetic virtual paths in one mount batch. Problems become
    /// diagnostics; nothing here stops a mod from loading.
    ///
    /// Called by [`Self::load_resolved_mods`]; call it directly to load character data alone.
    pub fn load_character_data(
        &self,
        resolved_mods: &[ResolvedMod],
        tx: Option<&mut TransactionLog>,
    ) {
        let inputs = crate::character::mod_inputs(resolved_mods);
        let mods_dir = inputs
            .first()
            .and_then(|m| m.mod_dir.parent().map(Path::to_path_buf));
        let (exclusions, mut diags) = match &mods_dir {
            Some(dir) => fablex_character::CharacterData::load_exclusions(dir),
            None => (fablex_character::ExclusionList::default(), Vec::new()),
        };
        diags.extend(self.shared.character.load(&inputs, exclusions));
        let data = self.shared.character.data();
        self.shared.morphs.load(
            data.morphs().clone(),
            inputs.iter().map(|m| m.mod_id.clone()).collect(),
        );
        let mounts: Vec<(fablex_bridge_api::VPath, fablex_bridge_api::OverrideSource)> = data
            .bodies()
            .vfs_mounts()
            .into_iter()
            .map(|(vp, path)| (vp, fablex_bridge_api::OverrideSource::file_path(path)))
            .collect();
        if !mounts.is_empty() {
            match self.shared.engine_bridge.mount_virtual_overrides(mounts) {
                Ok(handles) => {
                    if let Some(log) = tx {
                        let bridge = Arc::clone(&self.shared.engine_bridge);
                        log.record_custom(
                            format!("unmount {} body package file(s)", handles.len()),
                            move || {
                                bridge
                                    .unmount_virtual_overrides(&handles)
                                    .map_err(|e| e.to_string())
                            },
                        );
                    }
                }
                Err(e) => self.shared.record_log(
                    "fablex-character",
                    "error",
                    format!("could not serve body package files: {e}"),
                ),
            }
        }
        for d in diags {
            self.shared.push_diagnostic(d);
        }
    }

    /// Registers a native condition type (`<mod_id>:<name>`) for character rules. Must be
    /// called before mods load; the function must be pure and fast. Returns `false` if the name
    /// is invalid or taken.
    pub fn register_condition(&self, ty: &str, f: fablex_character::CustomConditionFn) -> bool {
        self.shared.character.register_condition(ty, f)
    }

    /// Caps the number of distinct body packages per area (`0`: no cap).
    pub fn set_body_variant_cap(&self, cap: usize) {
        self.shared.character.set_variant_cap(cap);
    }

    /// The loaded character data (tags, rules, body packages).
    #[must_use]
    pub fn character_data(&self) -> Arc<fablex_character::CharacterData> {
        self.shared.character.data()
    }

    /// Counters of the character layer.
    #[must_use]
    pub fn character_stats(&self) -> crate::character::CharacterStats {
        self.shared.character.stats()
    }

    /// Drains actor events from the engine bridge and does the core work for them (body
    /// resolution at `actor.model_ready`). [`Self::run_frame`] calls this; tests may call it
    /// directly. Lua delivery happens in [`Self::run_frame`].
    pub fn pump_actor_events(&self) {
        let mut unloaded = Vec::new();
        let mut model_ready = Vec::new();
        for (m, level, msg) in self.shared.character.pump(
            self.shared.engine_bridge.as_ref(),
            &self.shared.cosave,
            &mut unloaded,
            &mut model_ready,
        ) {
            self.shared.record_log(&m, level, msg);
        }
        // A rebuilt model starts from the engine's defaults: send its morphs again, on top of
        // its (possibly new) body package's shape defaults.
        for id in model_ready {
            self.shared.sync_morph_base(id);
            self.shared.morphs.on_model_ready(id);
        }
        for id in &unloaded {
            self.shared.morphs.on_unloaded(*id);
        }
        // An actor that left the world takes its leases with it (holders are told: despawn).
        for id in unloaded {
            self.shared.leases.release_actor(id);
        }
    }

    /// `actor explain` for a loaded actor: facts, tags, equipment, and each registry's
    /// decision with its mod, rule, reason and losers. `None` when the handle is stale or the
    /// bridge has no actor world.
    #[must_use]
    pub fn actor_explain(&self, handle: fablex_bridge_api::ActorHandle) -> Option<JsonValue> {
        let world = self.shared.engine_bridge.actor_world()?;
        let mut out = self.shared.character.explain(world, handle)?;
        // Who holds a lease on the actor: holder, kind, key and tag.
        if let (Some(facts), JsonValue::Object(m)) = (world.facts(handle), &mut out) {
            let leases = self.shared.leases.for_actor(facts.id);
            m.insert(
                "leases".to_owned(),
                serde_json::to_value(leases).unwrap_or(JsonValue::Null),
            );
            m.insert("morphs".to_owned(), self.shared.morphs.explain(facts.id));
        }
        Some(out)
    }

    /// Decisions for up to `limit` loaded actors, player first, for crash bundles.
    #[must_use]
    pub fn character_decisions_json(&self, limit: usize) -> JsonValue {
        let mut out = match self.shared.engine_bridge.actor_world() {
            Some(world) => self.shared.character.decisions_json(world, limit),
            None => JsonValue::Array(Vec::new()),
        };
        // Each listed actor's leases, so a bundle shows who was driving it.
        if let JsonValue::Array(items) = &mut out {
            for item in items {
                let id = item
                    .get("id")
                    .and_then(|v| match v {
                        JsonValue::String(s) => s.parse::<u64>().ok(),
                        JsonValue::Number(n) => n.as_u64(),
                        _ => None,
                    })
                    .map(fablex_bridge_api::PersistentActorId);
                if let (Some(id), JsonValue::Object(m)) = (id, item) {
                    let leases = self.shared.leases.for_actor(id);
                    if !leases.is_empty() {
                        m.insert(
                            "leases".to_owned(),
                            serde_json::to_value(leases).unwrap_or(JsonValue::Null),
                        );
                    }
                    let morphs = self.shared.morphs.explain(id);
                    if morphs.as_object().is_some_and(|o| !o.is_empty()) {
                        m.insert("morphs".to_owned(), morphs);
                    }
                }
            }
        }
        out
    }

    /// A save is about to load: end every lease (holders are told: `save_load`) and forget
    /// per-actor decisions and pending writes. Every actor reloads after this and is resolved
    /// again from the new co-save.
    pub fn reset_actor_state(&self) {
        self.shared
            .leases
            .release_all(fablex_bridge_api::LeaseReleaseReason::SaveLoad);
        self.shared.character.reset_actors();
        self.shared.morphs.reset();
    }

    /// Start a load after old-world cleanup and before new callbacks, even for a pathless
    /// load or the same slot. The next ready notification belongs to this world.
    pub fn begin_world_load(&self) {
        self.awaiting_ready.store(true, Ordering::Release);
        self.forget_time_skips();
        // A reload between load and ready must not replay the previous world's ready.
        self.lifecycle_seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|name| *name != "on_world_ready");
        self.retire_world_work();
        // A mod that resumes during the loading screen waits for the new world.
        for state in self
            .shared
            .frame
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .mods
            .values_mut()
        {
            state.missed_world_ready = false;
        }
    }

    /// Call before the WorldReady hook for each accepted world-ready transition.
    /// Boot and load callbacks can already have scheduled work for this world.
    /// Replaying a callback for a replacement VM is not a world transition.
    pub fn begin_world_ready(&self) {
        self.forget_time_skips();
        if !self.awaiting_ready.swap(false, Ordering::AcqRel) {
            self.retire_world_work();
        }
    }

    /// The clock of another world is no skip.
    fn forget_time_skips(&self) {
        if let Some(g) = self.shared.engine_bridge.query_gameplay() {
            g.forget_time_skips();
        }
    }

    fn retire_world_work(&self) {
        {
            let mut frame = self.shared.frame.lock().unwrap_or_else(|e| e.into_inner());
            for state in frame.mods.values_mut() {
                state.reset_pending();
            }
        }
        let vms: Vec<_> = self
            .vms
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        for vm in vms {
            let tokens = vm
                .scheduler
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retire_world();
            for token in tokens {
                vm.release_lua_value(token);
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
        self.shared
            .pipelines
            .set_declared_overrides(&mod_id, spec.manifest.pipeline_overrides.iter().cloned());
        {
            let order = self
                .shared
                .active_load_order
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            self.shared.pipelines.set_load_order(&order);
            fablex_bridge_api::breadcrumbs::set_load_order(&order);
        }

        let scripts_root = spec.mod_dir.as_ref().map(|d| d.join("scripts"));
        let quota = Arc::new(QuotaState::from_optional(spec.manifest.lua_limits.as_ref()));

        let session_seed = self.shared.session_seed.load(Ordering::Acquire);
        let lua = match create_sandboxed_lua(&mod_id, scripts_root.as_deref(), &quota, session_seed)
        {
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

        let ui_locale = self
            .shared
            .ui_locale
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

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
            pending_unref: Arc::new(AtomicBool::new(false)),
            given_up: Mutex::new(Vec::new()),
            hook_driver: std::sync::OnceLock::new(),
            config: RwLock::new(config_map),
            config_source: RwLock::new(crate::mod_config::ModConfigSource::load_with_locale(
                spec.mod_dir.as_deref(),
                ui_locale.as_deref(),
            )),
            scheduler: Mutex::new(crate::scheduler::ModScheduler::default()),
            loading: AtomicBool::new(true),
            ui_windows: Mutex::new(Vec::new()),
            keybind_handlers: Mutex::new(Vec::new()),
            next_keybind_handle: AtomicU64::new(1),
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
        let mut outcome = Ok(());
        for (chunk_label, source) in scripts_to_run {
            if let Err(diag) = self.run_chunk_on_vm(&vm, &chunk_label, &source) {
                outcome = Err(diag);
                break;
            }
        }
        vm.loading.store(false, Ordering::Release);
        outcome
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

        let _gate = self.enter_lua(&vm.mod_id)?;
        vm.expire_callbacks();
        let _guard = vm.quota.enter_call();
        let eval_res: mlua::Result<Value> = compile_snippet(&vm.lua, chunk_label, source)
            .and_then(|script| crash_locals::call(&vm.lua, &script, ()));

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

    /// Waits for Lua code of a hook on another thread to finish.
    #[allow(clippy::result_large_err)]
    fn enter_lua(&self, mod_id: &str) -> Result<LuaGateGuard<'_>, Diagnostic> {
        self.shared.lua_gate.enter(CALL_WAIT).ok_or_else(|| {
            Diagnostic::new(
                ErrorCode::FxE401,
                Severity::Error,
                format!("Lua is busy, so nothing ran in mod '{mod_id}'"),
                vec![mod_id.to_owned()],
                "A hook on another game thread kept Lua busy for too long.",
                "Try again. If it keeps happening, look at the console's `hooks` command.",
            )
        })
    }

    /// Which threads called each function that a Lua mod hooked, and how many calls ran
    /// without the mod's change.
    #[must_use]
    pub fn hook_call_stats(&self) -> Vec<crate::HookCallStats> {
        self.shared.hook_calls.all()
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

    /// Runs `source` in `mod_id`'s VM for a tool outside the game and returns its value.
    ///
    /// Unlike [`Self::exec_in_mod`], a mistake in `source` never switches the mod off: a typo in
    /// a debugging command says nothing about the mod. The VM's limits still stop the code.
    pub fn try_in_mod(
        &self,
        mod_id: &str,
        chunk_name: &str,
        source: &str,
    ) -> Result<JsonValue, String> {
        let vm = self
            .vms
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(mod_id)
            .cloned()
            .ok_or_else(|| format!("no loaded mod '{mod_id}' with Lua scripts"))?;
        if !vm.alive.load(Ordering::Acquire) {
            return Err(format!(
                "mod '{mod_id}' was switched off after an error; reload it first"
            ));
        }
        let _gate = self.enter_lua(mod_id).map_err(|d| d.what)?;
        vm.expire_callbacks();
        let result = {
            let _guard = vm.quota.enter_call();
            compile_snippet(&vm.lua, chunk_name, source)
                .and_then(|script| crash_locals::call::<Value>(&vm.lua, &script, ()))
                .and_then(|value| lua_to_json(&value))
        };
        vm.quota.note_out_of_memory(&result);
        let stopped = vm.quota.forgive_trips();
        match result {
            Ok(value) if !stopped => Ok(value),
            Ok(_) => Err("stopped at one of the mod's Lua limits".to_owned()),
            Err(err) => Err(readable_error(&vm.quota, &err.to_string())),
        }
    }

    /// Invokes a global Lua lifecycle callback (e.g., `on_world_pre_init`,
    /// `on_world_post_init`, `on_tick`) across all active, non-quarantined mod VMs
    /// in load order, isolating faults per mod.
    pub fn dispatch_lifecycle_global(&self, func_name: &str, arg: Option<f64>) -> Vec<Diagnostic> {
        if let Some(name) = REPLAYED_LIFECYCLE.iter().find(|n| **n == func_name) {
            let mut seen = self
                .lifecycle_seen
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !seen.contains(name) {
                seen.push(name);
            }
        }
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
            let may_run = self.shared.is_supervisor_running(&vm.mod_id);
            if func_name == "on_world_ready" {
                self.set_missed_world_ready(&vm.mod_id, !may_run);
            }
            if !vm.alive.load(Ordering::Acquire)
                || self.shared.is_save_disabled(&vm.mod_id)
                || !may_run
            {
                continue;
            }
            let diag_before = self
                .shared
                .diagnostics
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .next_seq();
            let weak_vm = Arc::downgrade(&vm);
            self.shared.invoke_mod_callback(&weak_vm, |v| {
                let func_val: Value = v.lua.globals().get(func_name)?;
                if let Value::Function(func) = func_val {
                    match arg {
                        Some(x) => crash_locals::call::<()>(&v.lua, &func, x)?,
                        None => crash_locals::call::<()>(&v.lua, &func, ())?,
                    }
                }
                Ok(())
            });
            let all_diags = self
                .shared
                .diagnostics
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            emitted.extend(all_diags.since(diag_before).entries);
        }
        emitted
    }

    /// Records whether `mod_id` still has to hear that the world is ready.
    fn set_missed_world_ready(&self, mod_id: &str, missed: bool) {
        let mut fs = self.shared.frame.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(m) = fs.mods.get_mut(mod_id) {
            m.missed_world_ready = missed;
        }
    }

    /// Tells every mod that the game is about to close: [`GAME_CLOSING_TOPIC`] for scripts and
    /// native plugins, then each script's `on_shutdown`.
    pub fn game_closing(&self) {
        if let Err(e) = self
            .event_bus()
            .emit(GAME_CLOSING_TOPIC, &serde_json::json!({}))
        {
            tracing::warn!(error = %e, "{GAME_CLOSING_TOPIC} not sent");
        }
        let _ = self.dispatch_lifecycle_global("on_shutdown", None);
    }

    /// Sets the shared frame budget and slow-mod rules (`[lua]` in `fablex.toml`).
    pub fn set_frame_settings(&self, settings: FrameSettings) {
        self.shared
            .frame
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .settings = settings;
    }

    /// Current frame budget and slow-mod rules.
    #[must_use]
    pub fn frame_settings(&self) -> FrameSettings {
        self.shared
            .frame
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .settings
    }

    /// Sets the per-mod fault supervisor policy (`[supervisor]` in `fablex.toml`).
    pub fn set_supervisor_policy(&self, policy: SupervisorPolicy) {
        self.shared
            .frame
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_supervisor_policy(policy);
    }

    /// Returns the active [`SupervisorPolicy`].
    #[must_use]
    pub fn supervisor_policy(&self) -> SupervisorPolicy {
        self.shared
            .frame
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .supervisor_policy
    }

    /// Returns the current supervisor state of `mod_id`.
    #[must_use]
    pub fn supervisor_state(&self, mod_id: &str) -> SupervisorState {
        self.shared.supervisor_state(mod_id)
    }

    /// Returns `(active_strikes, suspensions)` recorded by `mod_id`'s supervisor.
    #[must_use]
    pub fn supervisor_counts(&self, mod_id: &str) -> (u32, u32) {
        self.shared.supervisor_counts(mod_id)
    }

    /// Per-mod frame timing, slowest average first (the console's `perf` command).
    #[must_use]
    pub fn frame_stats(&self) -> Vec<ModFrameStats> {
        let mut out: Vec<ModFrameStats> = {
            let frame = self.shared.frame.lock().unwrap_or_else(|e| e.into_inner());
            frame.mods.values().map(|m| m.stats.clone()).collect()
        };
        let vms = self.vms.read().unwrap_or_else(|e| e.into_inner());
        for st in &mut out {
            if let Some(vm) = vms.get(&st.mod_id) {
                let sched = vm.scheduler.lock().unwrap_or_else(|e| e.into_inner());
                st.timers = sched.timer_count();
                st.tasks = sched.task_count();
            }
        }
        out.sort_by(|a, b| {
            b.avg_ms
                .partial_cmp(&a.avg_ms)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.mod_id.cmp(&b.mod_id))
        });
        out
    }

    /// Runs one frame of Lua work: `tick` hooks, then each mod's `on_tick`, due timers and
    /// due tasks, inside the shared frame budget (see [`crate::frame`]).
    ///
    /// Call once per presented frame with the real frame time in seconds.
    pub fn run_frame(&self, dt_seconds: f32) -> FrameReport {
        self.shared.set_frame_thread(std::thread::current().id());
        self.shared.lua_gate.start_frame();
        let start = Instant::now();
        // Reject invalid frame deltas and gaps beyond the longest supported Lua delay.
        // Reserve the last timestamp so callbacks can always schedule beyond this frame.
        let dt_seconds = if (0.0..=31_536_000.0).contains(&dt_seconds) {
            dt_seconds
        } else {
            0.0
        };
        let dt = f64::from(dt_seconds);
        let elapsed = (dt * 1_000_000.0).round() as u64;
        let (now, settings, frame_no, cursor, resumed_mods, missed_world) = {
            let mut fs = self.shared.frame.lock().unwrap_or_else(|e| e.into_inner());
            let now = self
                .shared
                .clock_us
                .load(Ordering::Acquire)
                .saturating_add(elapsed)
                .min(u64::MAX - 1);
            self.shared.clock_us.store(now, Ordering::Release);
            fs.frame += 1;
            let frame_no = fs.frame;
            let mut resumed = Vec::new();
            let mut missed_world = Vec::new();
            for (id, m) in &mut fs.mods {
                if m.supervisor.on_frame(frame_no) == SupervisorAction::Resume {
                    resumed.push(id.clone());
                }
                if m.missed_world_ready && m.supervisor.may_run() {
                    missed_world.push(id.clone());
                }
            }
            (now, fs.settings, frame_no, fs.cursor, resumed, missed_world)
        };
        fablex_bridge_api::breadcrumbs::set_current_frame(frame_no as u32);
        self.shared
            .frame_costs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();

        let mut report = FrameReport::default();
        report
            .events
            .extend(self.shared.take_pending_frame_events());
        for mod_id in resumed_mods {
            fablex_bridge_api::breadcrumbs::record_point(
                fablex_bridge_api::breadcrumbs::Boundary::Supervisor,
                fablex_bridge_api::breadcrumbs::Mark {
                    mod_ix: fablex_bridge_api::breadcrumbs::mod_index(&mod_id),
                    site: fablex_bridge_api::breadcrumbs::intern_site("supervisor.resume"),
                    frame: frame_no as u32,
                    t_us: fablex_bridge_api::breadcrumbs::now_us(),
                    arg: frame_no,
                },
            );
            self.shared
                .pipelines
                .set_side_suspended(&mod_id, ModSide::Lua, false);
            report.events.push(FrameEvent::ModResumed { mod_id });
        }
        for mod_id in missed_world {
            // When Lua is busy, the mod hears of the world on a later frame.
            let Some(_gate) = self.shared.lua_gate.enter(FRAME_WAIT) else {
                break;
            };
            self.set_missed_world_ready(&mod_id, false);
            let _ = self.call_optional_global_in_mod(&mod_id, "on_world_ready");
        }
        let order = self
            .shared
            .active_load_order
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        with_frame_mode(|| {
            // Actor events: core work now, Lua delivery within the frame budget.
            self.pump_actor_events();
            // Morph transitions advance on frame time; changed actors go to the engine.
            for msg in self.shared.morphs.tick(dt_seconds) {
                self.shared.record_log("fablex-morphs", "warn", msg);
            }
            self.announce_time_skips();
            self.shared.deliver_deferred_events();
            report.actor_events_delivered = self.shared.character.deliver(
                &self.shared.event_bus,
                start,
                settings.budget,
                |owner| {
                    crate::sandbox::frame_has_overrun()
                        && self
                            .vms
                            .read()
                            .unwrap_or_else(|e| e.into_inner())
                            .get(owner)
                            .is_some_and(|vm| vm.quota.frame_blocked())
                },
            );
            let mut ctx = HookContext::tick(dt_seconds);
            self.dispatch_hook(&HookPoint::Tick, &mut ctx);

            let n = order.len();
            let mut first_deferred: Option<usize> = None;
            let mut ran_any = false;
            let mut wait = FRAME_WAIT;
            for k in 0..n {
                let idx = (cursor + k) % n;
                let mod_id = &order[idx];
                let Some(vm) = self
                    .vms
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(mod_id)
                    .cloned()
                else {
                    continue;
                };
                if !vm.alive.load(Ordering::Acquire)
                    || self.shared.is_save_disabled(&vm.mod_id)
                    || !self.shared.is_supervisor_running(&vm.mod_id)
                {
                    continue;
                }
                // Open between two mods, so that hooks on other threads get their turn.
                let gate = self.shared.lua_gate.enter(wait);
                if gate.is_none() {
                    // Wait once per frame, not once per mod. The mods get this time next frame.
                    wait = Duration::ZERO;
                    let mut fs = self.shared.frame.lock().unwrap_or_else(|e| e.into_inner());
                    let m = fs.mod_state(mod_id);
                    m.pending_dt += dt;
                    m.stats.deferred += 1;
                    first_deferred.get_or_insert(idx);
                    continue;
                }
                let has_tick = matches!(
                    vm.lua.globals().raw_get::<Value>("on_tick"),
                    Ok(Value::Function(_))
                );
                if !has_tick && !Self::has_other_frame_work(&vm, now) {
                    continue;
                }
                let pending_dt = {
                    let mut fs = self.shared.frame.lock().unwrap_or_else(|e| e.into_inner());
                    let m = fs.mod_state(mod_id);
                    m.pending_dt += dt;
                    if vm.quota.frame_blocked() {
                        if has_tick {
                            m.miss_tick(frame_no, dt, false);
                        }
                        m.stats.deferred += 1;
                        continue;
                    }
                    if !m.throttle_allows_run() {
                        if has_tick {
                            m.miss_tick(frame_no, dt, true);
                        }
                        report.mods_throttled += 1;
                        continue;
                    }
                    let over = !settings.budget.is_zero() && start.elapsed() >= settings.budget;
                    if ran_any && over {
                        if has_tick {
                            m.miss_tick(frame_no, dt, false);
                        }
                        m.stats.deferred += 1;
                        report.mods_deferred += 1;
                        first_deferred.get_or_insert(idx);
                        continue;
                    }
                    std::mem::take(&mut m.pending_dt)
                };
                ran_any = true;
                report.mods_run += 1;
                let weak = Arc::downgrade(&vm);
                let mut tick_attempted = false;
                self.shared.invoke_mod_callback(&weak, |v| {
                    run_mod_frame(&self.shared, v, pending_dt, now, &mut tick_attempted)
                });
                if !vm.alive.load(Ordering::Acquire) {
                    continue;
                }
                if has_tick && !tick_attempted && vm.quota.frame_blocked() {
                    let mut fs = self.shared.frame.lock().unwrap_or_else(|e| e.into_inner());
                    let m = fs.mod_state(mod_id);
                    m.pending_dt += pending_dt;
                    m.miss_tick(frame_no, dt, false);
                    m.stats.deferred += 1;
                }
            }
            let mut fs = self.shared.frame.lock().unwrap_or_else(|e| e.into_inner());
            fs.cursor = first_deferred.unwrap_or(0);
        });

        // Charge each mod for everything it ran this frame (hooks and events included).
        let mut costs: std::collections::HashMap<String, Duration> = self
            .shared
            .frame_costs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .collect();
        let hook_costs: Vec<(String, (u64, Duration, Duration))> = self
            .shared
            .hook_costs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .collect();
        let overruns: Vec<String> = std::mem::take(
            &mut *self
                .shared
                .soft_overruns
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );

        let mut to_suspend: Vec<(String, u64)> = Vec::new();
        let mut to_quarantine: Vec<String> = Vec::new();
        {
            let mut fs = self.shared.frame.lock().unwrap_or_else(|e| e.into_inner());
            for (mod_id, (calls, total_hook_time, off_frame_hook_time)) in hook_costs {
                let st = &mut fs.mod_state(&mod_id).stats;
                st.hook_calls += calls;
                st.hook_time += total_hook_time;
                if !off_frame_hook_time.is_zero() {
                    *costs.entry(mod_id).or_default() += off_frame_hook_time;
                }
            }
            for (mod_id, took) in costs {
                if let Some(ev) = fs.mod_state(&mod_id).record_run(took, &settings) {
                    report.events.push(ev);
                }
            }
            // Nested delivery may report the same trip at several boundaries.
            let mut charged = std::collections::BTreeSet::new();
            for mod_id in overruns {
                if !charged.insert(mod_id.clone()) {
                    continue;
                }
                let (action, strikes) = fs.mod_state(&mod_id).record_overrun(frame_no);
                let quarantined = matches!(action, SupervisorAction::Quarantine { .. });
                match action {
                    SupervisorAction::Suspend { until_frame } => {
                        to_suspend.push((mod_id.clone(), until_frame));
                        report.events.push(FrameEvent::ModSuspended {
                            mod_id: mod_id.clone(),
                            until_frame,
                            cause: Fault::TickOverrun,
                        });
                    }
                    SupervisorAction::Quarantine { .. } => {
                        to_quarantine.push(mod_id.clone());
                    }
                    SupervisorAction::Continue | SupervisorAction::Resume => {}
                }
                let limit = self
                    .vms
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&mod_id)
                    .map_or(0, |vm| vm.quota.max_instructions_per_tick);
                report.events.push(FrameEvent::TickOverBudget {
                    mod_id,
                    limit,
                    strikes,
                    quarantined,
                });
            }

            if report.mods_deferred > 0 {
                fs.frames_over_since_report += 1;
                fs.deferred_since_report += report.mods_deferred as u64;
            }
            let current_max_wait = fs
                .mods
                .values()
                .map(crate::frame::ModFrameState::current_tick_wait_frames)
                .max()
                .unwrap_or(0);
            fs.max_wait_since_report = fs.max_wait_since_report.max(current_max_wait);
            let max_wait_frames = fs.max_wait_since_report;
            let starved = max_wait_frames >= crate::frame::STARVATION_WAIT_FRAMES_THRESHOLD;
            let frames_since = frame_no.saturating_sub(fs.last_budget_report);
            let should_report = fs.frames_over_since_report > 0
                && (frames_since >= BUDGET_REPORT_INTERVAL_FRAMES
                    || (starved && frames_since >= 60));
            if should_report {
                let mut contributors: Vec<(String, f64)> = fs
                    .mods
                    .values()
                    .filter(|m| m.stats.avg_ms > 0.0)
                    .map(|m| (m.stats.mod_id.clone(), m.stats.avg_ms))
                    .collect();
                contributors.sort_by(|a, b| {
                    b.1.partial_cmp(&a.1)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| a.0.cmp(&b.0))
                });
                contributors.truncate(3);
                report.events.push(FrameEvent::BudgetExceeded {
                    frames_over: fs.frames_over_since_report,
                    deferred_runs: fs.deferred_since_report,
                    budget_ms: settings.budget.as_secs_f64() * 1000.0,
                    max_wait_frames,
                    starved,
                    top_contributors: contributors,
                });
                fs.frames_over_since_report = 0;
                fs.deferred_since_report = 0;
                fs.max_wait_since_report = 0;
                fs.last_budget_report = frame_no;
            }
            // Forget mods that are no longer loaded so stats do not pile up across reloads.
            if frame_no % BUDGET_REPORT_INTERVAL_FRAMES == 0 {
                let vms = self.vms.read().unwrap_or_else(|e| e.into_inner());
                fs.mods.retain(|id, _| vms.contains_key(id));
            }
        }

        for (mod_id, until_frame) in to_suspend {
            self.shared
                .suspend_mod_runtime(&mod_id, until_frame, Fault::TickOverrun);
        }
        for mod_id in to_quarantine {
            self.quarantine_for_overruns(&mod_id);
        }
        for ev in &report.events {
            self.log_frame_event(ev);
        }
        report.lua_time = start.elapsed();
        report
    }

    /// Announces clock jumps the gameplay bridge saw since the last frame on
    /// `world.time_skipped`.
    fn announce_time_skips(&self) {
        let Some(g) = self.shared.engine_bridge.query_gameplay() else {
            return;
        };
        let topic = crate::gameplay::TIME_SKIPPED_TOPIC;
        if self.shared.event_bus.subscriber_count(topic) == 0 {
            g.forget_time_skips();
            return;
        }
        for skip in g.take_time_skips() {
            let payload = serde_json::json!({
                "hours": skip.hours(),
                "from_hours": skip.from_hours,
                "to_hours": skip.to_hours,
                "reason": skip.reason.as_str(),
            });
            if let Err(e) = self.shared.event_bus.emit(topic, &payload) {
                tracing::warn!(error = %e, "world.time_skipped listeners not run");
            }
        }
    }

    fn has_other_frame_work(vm: &ModVmHandle, now: u64) -> bool {
        vm.scheduler
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .has_due(now)
            || crate::lua_windows::has_pending_window_events(vm)
    }

    fn quarantine_for_overruns(&self, mod_id: &str) {
        let Some(vm) = self
            .vms
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(mod_id)
            .cloned()
        else {
            return;
        };
        let policy = self.supervisor_policy();
        let diag = Diagnostic::new(
            ErrorCode::FxE402,
            Severity::Error,
            format!("Lua mod '{mod_id}' kept going over its per-frame instruction budget and was quarantined"),
            vec![mod_id.to_owned()],
            format!(
                "Mod '{mod_id}' repeatedly exceeded `lua_limits.max_instructions_per_tick` ({}) ({} strikes per window, {} suspensions).",
                vm.quota.max_instructions_per_tick,
                policy.strikes_to_suspend,
                policy.max_suspensions,
            ),
            format!(
                "Spread heavy work across frames with fablex.task and fablex.yield, or raise `lua_limits.max_instructions_per_tick` in '{mod_id}/manifest.json'."
            ),
        );
        self.shared.quarantine_vm(&vm, diag);
    }

    fn log_frame_event(&self, ev: &FrameEvent) {
        match ev {
            FrameEvent::TickOverBudget {
                mod_id,
                limit,
                strikes,
                quarantined,
            } => {
                if !quarantined {
                    let threshold = self.supervisor_policy().strikes_to_suspend;
                    self.shared.record_log(
                        mod_id,
                        "warn",
                        format!(
                            "FX-W410: this frame's Lua work went over max_instructions_per_tick ({limit}) and was stopped ({strikes} of {threshold} before suspension). Spread the work with fablex.task."
                        ),
                    );
                }
            }
            FrameEvent::SlowMod {
                mod_id,
                avg_ms,
                interval,
            } => {
                let what = if *interval > 1 {
                    format!("it now runs every {interval} frames")
                } else {
                    "throttling is off, so it still runs every frame".to_owned()
                };
                self.shared.record_log(
                    mod_id,
                    "warn",
                    format!(
                        "FX-W411: Lua work averages {avg_ms:.2} ms per frame; {what}. Spread the work with fablex.task or fablex.every."
                    ),
                );
            }
            FrameEvent::Recovered { mod_id, interval } => {
                self.shared.record_log(
                    mod_id,
                    "info",
                    format!(
                        "FX-I411: Lua work is fast again; it now runs every {interval} frame(s)."
                    ),
                );
            }
            FrameEvent::ModResumed { mod_id } => {
                self.shared.record_log(
                    mod_id,
                    "info",
                    format!("Mod '{mod_id}' resumed after temporary fault suspension."),
                );
            }
            FrameEvent::BudgetExceeded { .. } | FrameEvent::ModSuspended { .. } => {}
        }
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
        let _gate = self.enter_lua(mod_id)?;
        vm.expire_callbacks();
        let _guard = vm.quota.enter_call();
        let res = (|| -> mlua::Result<Value> {
            let func: Function = vm.lua.globals().get(func_name)?;
            let lua_arg = json_to_lua(&vm.lua, arg)?;
            crash_locals::call::<Value>(&vm.lua, &func, lua_arg)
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
    ///
    /// Before anything is torn down, every entry script is read and syntax-checked. If one
    /// fails, the old VM keeps running untouched and the returned `FX-E401` names the file
    /// and line, so a typo saved mid-edit never takes a working mod down.
    ///
    /// After a successful reload the new VM receives the boot lifecycle callbacks the host
    /// has already dispatched (`on_init`, `on_world_pre_init`, `on_world_ready`, in that
    /// order and only those already fired), then `on_reload()` if the mod defines it.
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

        // A replacement VM could run top-level writes against protected data.
        if self.is_save_disabled(mod_id) {
            return Err(Diagnostic::new(
                ErrorCode::FxE401,
                Severity::Error,
                format!("Skipped reload of '{mod_id}' because it is disabled for this save"),
                vec![mod_id.to_owned()],
                "The current save protects this mod's co-save data. Its Lua VM was left untouched.",
                "Load a compatible save and retry the reload.",
            ));
        }

        let old_alive = self
            .vms
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(mod_id)
            .is_some_and(|vm| vm.alive.load(Ordering::Acquire));
        if old_alive {
            if let Err(mut diag) = preflight_entry_scripts(&spec) {
                diag.why = format!(
                    "{} The previous version of '{mod_id}' is still running.",
                    diag.why
                );
                self.shared.push_diagnostic(diag.clone());
                return Err(diag);
            }
        }

        self.flush_config_writes();
        self.boot_mod_spec(spec)?;
        self.replay_lifecycle(mod_id)
    }

    /// Calls the already-dispatched boot lifecycle globals, then `on_reload`, in one mod.
    #[allow(clippy::result_large_err)]
    fn replay_lifecycle(&self, mod_id: &str) -> Result<(), Diagnostic> {
        let seen: Vec<&'static str> = self
            .lifecycle_seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        for name in seen.into_iter().chain(std::iter::once("on_reload")) {
            self.call_optional_global_in_mod(mod_id, name)?;
        }
        Ok(())
    }

    /// Calls global `func_name()` in `mod_id` if it is a function; a missing global is fine.
    #[allow(clippy::result_large_err)]
    fn call_optional_global_in_mod(&self, mod_id: &str, func_name: &str) -> Result<(), Diagnostic> {
        let Some(vm) = self
            .vms
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(mod_id)
            .cloned()
        else {
            return Ok(());
        };
        if !vm.alive.load(Ordering::Acquire) {
            return Ok(());
        }
        let _gate = self.enter_lua(mod_id)?;
        if !matches!(
            vm.lua.globals().get::<Value>(func_name),
            Ok(Value::Function(_))
        ) {
            return Ok(());
        }
        let diag_before = self
            .shared
            .diagnostics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .next_seq();
        let weak_vm = Arc::downgrade(&vm);
        self.shared.invoke_mod_callback(&weak_vm, |v| {
            if let Value::Function(func) = v.lua.globals().get::<Value>(func_name)? {
                crash_locals::call::<()>(&v.lua, &func, ())?;
            }
            Ok(())
        });
        let diags = self
            .shared
            .diagnostics
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match diags.since(diag_before).entries.into_iter().next() {
            Some(d) if !vm.alive.load(Ordering::Acquire) => Err(d),
            _ => Ok(()),
        }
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
        // Reload can occur between callbacks in one frame. Pending costs and
        // strikes belong to the outgoing VM even when the mod ID is reused.
        self.shared
            .frame_costs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(mod_id);
        self.shared
            .soft_overruns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|owner| owner != mod_id);
        self.shared
            .hook_costs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(mod_id);
        self.shared.hook_calls.forget(mod_id);
        // Reset frame counters and supervisor state on reload/unload (rule 7).
        self.shared
            .frame
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .mods
            .remove(mod_id);
        self.shared
            .pipelines
            .set_side_suspended(mod_id, ModSide::Lua, false);
        let old = self
            .vms
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(mod_id);
        if let Some(vm) = old {
            vm.alive.store(false, Ordering::Release);
            if let Some(_gate) = self.shared.lua_gate.enter(CALL_WAIT) {
                let _ = vm.lua.set_memory_limit(0);
            }
            self.shared.detach_vm_external_handles(&vm);
            drop(vm);
        } else {
            let _ = self.shared.multiplexer.detach_mod(mod_id);
            let _ = self.shared.event_bus.detach_side(mod_id, ModSide::Lua);
            let _ = self.shared.pipelines.detach_side(mod_id, ModSide::Lua);
            let _ = self.shared.interop.detach(mod_id, Some(ModSide::Lua));
            self.shared.leases.release_side(
                mod_id,
                ModSide::Lua,
                fablex_bridge_api::LeaseReleaseReason::Unload,
            );
        }
    }

    /// Returns every live mod that ships a valid `config.ui.toml`, in load order, with its
    /// defaults and current values. This is what the optional settings menu lists.
    #[must_use]
    pub fn mods_with_settings(&self) -> Vec<crate::mod_config::ModSettings> {
        let vms = self.vms.read().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<(usize, crate::mod_config::ModSettings)> = vms
            .values()
            .filter(|vm| vm.alive.load(Ordering::Acquire))
            .filter_map(|vm| {
                let src = vm.config_source.read().unwrap_or_else(|e| e.into_inner());
                let ui = src.ui.clone()?;
                let defaults = src.defaults.clone();
                drop(src);
                Some((
                    vm.load_order_index,
                    crate::mod_config::ModSettings {
                        mod_id: vm.mod_id.clone(),
                        name: vm.manifest.name.clone(),
                        ui,
                        defaults,
                        values: vm.config.read().unwrap_or_else(|e| e.into_inner()).clone(),
                    },
                ))
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.mod_id.cmp(&b.1.mod_id)));
        out.into_iter().map(|(_, m)| m).collect()
    }

    /// Re-reads `config.defaults.toml`, `config.ui.toml`, and `_config/<mod_id>.toml` for a
    /// live mod in place without tearing down its Lua VM, firing `fablex.config.on_change` for
    /// every key that changed. Returns the number of changed leaf keys.
    #[allow(clippy::result_large_err)]
    pub fn reload_mod_config(&self, mod_id: &str) -> Result<usize, Diagnostic> {
        let vm = self
            .vms
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(mod_id)
            .filter(|vm| vm.alive.load(Ordering::Acquire))
            .cloned()
            .ok_or_else(|| {
                Diagnostic::new(
                    ErrorCode::FxE401,
                    Severity::Error,
                    format!("Cannot reload config for unknown or inactive mod '{mod_id}'"),
                    vec![mod_id.to_owned()],
                    format!("Mod '{mod_id}' is not active in ScriptHost."),
                    "Load the mod before reloading its configuration.",
                )
            })?;
        // A change that is not on disk yet would be undone by the reload.
        crate::mod_config::flush_pending_writes(&self.shared);
        let loaded = load_effective_config_map(
            vm.mod_dir.as_deref(),
            self.shared.config_override_dir.as_deref(),
            &vm.mod_id,
        )
        .map_err(|err| {
            Diagnostic::new(
                ErrorCode::FxE401,
                Severity::Error,
                format!("Failed to reload config for '{mod_id}'"),
                vec![mod_id.to_owned()],
                format!("Could not parse config TOML: {err}"),
                "Fix the syntax error in config.defaults.toml or _config/<mod_id>.toml.",
            )
        })?;
        let locale = self
            .shared
            .ui_locale
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let fresh_source = crate::mod_config::ModConfigSource::load_with_locale(
            vm.mod_dir.as_deref(),
            locale.as_deref(),
        );
        *vm.config_source.write().unwrap_or_else(|e| e.into_inner()) = fresh_source;
        let changed = crate::mod_config::replace_config(
            &self.shared,
            &vm,
            loaded,
            crate::mod_config::ConfigChangeSource::Reload,
        );
        Ok(changed)
    }

    /// Re-reads `config.ui.toml` (plus its active locale overlay) for a live mod without
    /// touching its Lua VM state. Returns `true` when the mod is active and refreshed.
    pub fn reload_mod_config_ui(&self, mod_id: &str) -> bool {
        let Some(vm) = self
            .vms
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(mod_id)
            .filter(|vm| vm.alive.load(Ordering::Acquire))
            .cloned()
        else {
            return false;
        };
        let locale = self
            .shared
            .ui_locale
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let fresh_source = crate::mod_config::ModConfigSource::load_with_locale(
            vm.mod_dir.as_deref(),
            locale.as_deref(),
        );
        *vm.config_source.write().unwrap_or_else(|e| e.into_inner()) = fresh_source;
        true
    }

    /// Dispatches a non-captured key press to any active mod whose declared `manifest.keybinds`
    /// entry (honoring user config overrides) matches `(vk_code, scan, mods)` and has
    /// registered `fablex.input.on_keybind` handlers. Returns the number of handlers invoked.
    pub fn dispatch_key_press(
        &self,
        vk_code: u16,
        scan: u16,
        mods: fablex_sdk::Modifiers,
    ) -> usize {
        let mut active_vms: Vec<Arc<ModVmHandle>> = self
            .vms
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|vm| vm.alive.load(Ordering::Acquire))
            .cloned()
            .collect();
        active_vms.sort_by(|a, b| {
            a.load_order_index
                .cmp(&b.load_order_index)
                .then_with(|| a.mod_id.cmp(&b.mod_id))
        });

        let mut invoked = 0usize;
        for vm in active_vms {
            if self.mod_status(&vm.mod_id) != Some(ModVmStatus::Active) {
                continue;
            }
            let handlers = vm
                .keybind_handlers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if handlers.is_empty() {
                continue;
            }
            let weak_vm = Arc::downgrade(&vm);
            for handler in handlers {
                let Some(chord) =
                    crate::bindings::resolve_mod_keybind_chord(&vm, &handler.keybind_id)
                else {
                    continue;
                };
                if !chord.matches(vk_code, scan, mods) {
                    continue;
                }
                let kb_id = handler.keybind_id.clone();
                let tok = handler.token;
                let ran = self.shared.invoke_mod_callback(&weak_vm, |v| {
                    if let Some(f) = v.lookup_lua_callback(tok) {
                        crash_locals::call::<()>(&v.lua, &f, kb_id)?;
                        Ok(true)
                    } else {
                        Ok(false)
                    }
                });
                if ran == Some(true) {
                    invoked += 1;
                }
            }
        }
        invoked
    }

    /// Triggers all `fablex.input.on_keybind(keybind_id, fn)` handlers registered by `mod_id`
    /// directly by keybind ID (for offline tests, console tools, and automation).
    pub fn trigger_keybind(&self, mod_id: &str, keybind_id: &str) -> usize {
        let Some(vm) = self
            .vms
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(mod_id)
            .filter(|vm| vm.alive.load(Ordering::Acquire))
            .cloned()
        else {
            return 0;
        };
        if self.mod_status(&vm.mod_id) != Some(ModVmStatus::Active) {
            return 0;
        }
        let handlers: Vec<_> = vm
            .keybind_handlers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|h| h.keybind_id == keybind_id)
            .cloned()
            .collect();
        let weak_vm = Arc::downgrade(&vm);
        let mut invoked = 0usize;
        for handler in handlers {
            let kb_id = handler.keybind_id.clone();
            let tok = handler.token;
            let ran = self.shared.invoke_mod_callback(&weak_vm, |v| {
                if let Some(f) = v.lookup_lua_callback(tok) {
                    crash_locals::call::<()>(&v.lua, &f, kb_id)?;
                    Ok(true)
                } else {
                    Ok(false)
                }
            });
            if ran == Some(true) {
                invoked += 1;
            }
        }
        invoked
    }

    /// Current effective config of `mod_id` (defaults merged with the user override).
    #[must_use]
    pub fn mod_config(&self, mod_id: &str) -> Option<serde_json::Map<String, serde_json::Value>> {
        let vms = self.vms.read().unwrap_or_else(|e| e.into_inner());
        let vm = vms.get(mod_id)?;
        let cfg = vm.config.read().unwrap_or_else(|e| e.into_inner()).clone();
        Some(cfg)
    }

    pub(crate) fn vm_handle(&self, mod_id: &str) -> Option<Arc<ModVmHandle>> {
        self.vms
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(mod_id)
            .filter(|vm| vm.alive.load(Ordering::Acquire))
            .cloned()
    }

    /// Sets the active `[ui] locale` (e.g. `"fr"`, `"de"`, `"ja"`) overlaid onto each mod's
    /// `config.ui.toml` from `<mod_dir>/locales/<lang>.toml` (`#285`).
    pub fn set_ui_locale(&self, locale: Option<String>) {
        *self
            .shared
            .ui_locale
            .write()
            .unwrap_or_else(|e| e.into_inner()) = locale.filter(|s| !s.trim().is_empty());
    }

    /// Enables off-frame-thread debounced config override persistence (`#290`) when
    /// `config_override_dir` is configured. Rapid edits coalesce into one atomic write per mod.
    pub fn enable_debounced_config_writes(&self, debounce: Duration) {
        let Some(ref dir) = self.shared.config_override_dir else {
            return;
        };
        let mut slot = self
            .shared
            .config_writer
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(Arc::new(crate::mod_config::ConfigWriteCoalescer::spawn(
                dir.clone(),
                debounce,
            )));
        }
    }

    /// Flushes any queued debounced `_config/<mod_id>.toml` writes to disk synchronously.
    pub fn flush_config_writes(&self) {
        crate::mod_config::flush_pending_writes(&self.shared);
    }

    /// Sets one config value of `mod_id` the way `fablex.config.set` does: validated and
    /// clamped against `config.ui.toml`, saved to the user override, and announced on
    /// [`CONFIG_CHANGED_TOPIC`](crate::mod_config::CONFIG_CHANGED_TOPIC). `null` resets the
    /// key to its default. Returns the stored value.
    pub fn set_mod_config_value(
        &self,
        mod_id: &str,
        key: &str,
        value: serde_json::Value,
        source: crate::mod_config::ConfigChangeSource,
    ) -> Result<serde_json::Value, crate::mod_config::ConfigSetError> {
        let vm = self
            .vms
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(mod_id)
            .filter(|vm| vm.alive.load(Ordering::Acquire))
            .cloned()
            .ok_or_else(|| crate::mod_config::ConfigSetError::UnknownMod(mod_id.to_owned()))?;
        crate::mod_config::apply_config_change(&self.shared, &vm, key, value, source)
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

    /// Bytes each mod's Lua VM uses right now, by `mod_id` (active and quarantined VMs).
    #[must_use]
    pub fn lua_memory_bytes(&self) -> BTreeMap<String, usize> {
        let Some(_gate) = self.shared.lua_gate.enter(CALL_WAIT) else {
            return BTreeMap::new();
        };
        self.vms
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(id, vm)| (id.clone(), vm.lua.used_memory()))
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
            if !vm.alive.load(Ordering::Acquire) {
                ModVmStatus::Quarantined
            } else {
                match self.shared.supervisor_state(mod_id) {
                    SupervisorState::Running => ModVmStatus::Active,
                    SupervisorState::Suspended { .. } => ModVmStatus::Suspended,
                    SupervisorState::Quarantined => ModVmStatus::Quarantined,
                }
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

    /// Returns the diagnostics this [`ScriptHost`] still holds, oldest first (at most
    /// [`crate::MAX_RETAINED_DIAGNOSTICS`] and [`crate::MAX_DIAGNOSTIC_BYTES`]).
    #[must_use]
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        self.shared
            .diagnostics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .all()
    }

    /// Drains and returns the diagnostics still held.
    pub fn take_diagnostics(&self) -> Vec<Diagnostic> {
        self.shared
            .diagnostics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    /// Returns diagnostics recorded at or after sequence number `seq`, plus the
    /// sequence number to pass next time.
    ///
    /// Sequence numbers count every diagnostic ever recorded and never go backwards,
    /// even when another consumer drains them with [`Self::take_diagnostics`], so a
    /// reader never skips new entries. [`Self::diagnostics_batch`] also counts entries that
    /// were gone before they were read.
    #[must_use]
    pub fn diagnostics_since(&self, seq: u64) -> (Vec<Diagnostic>, u64) {
        let batch = self.diagnostics_batch(seq);
        (batch.entries, batch.next)
    }

    /// [`Self::diagnostics_since`], with the number of diagnostics the reader missed.
    #[must_use]
    pub fn diagnostics_batch(&self, seq: u64) -> HistoryBatch<Diagnostic> {
        self.shared
            .diagnostics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .since(seq)
    }

    /// `fablex.log.*` entries from sequence number `seq` on, and the number for the next call.
    /// Oldest entries roll off once [`crate::MAX_CONSOLE_LOG_LINES`] or
    /// [`crate::MAX_CONSOLE_LOG_BYTES`] is reached; [`Self::logs_batch`] counts them.
    #[must_use]
    pub fn logs_since(&self, seq: u64) -> (Vec<ScriptLogEntry>, u64) {
        let batch = self.logs_batch(seq);
        (batch.entries, batch.next)
    }

    /// [`Self::logs_since`], with the number of lines the reader missed.
    #[must_use]
    pub fn logs_batch(&self, seq: u64) -> HistoryBatch<ScriptLogEntry> {
        self.shared
            .logs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .since(seq)
    }

    /// Retained `fablex.log.*` entries, oldest first.
    #[must_use]
    pub fn logs(&self) -> Vec<ScriptLogEntry> {
        self.shared
            .logs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .all()
    }
}

/// Conventional entry-script paths probed when `manifest.json` omits `tiers.scripts`.
pub const DEFAULT_ENTRY_SCRIPTS: &[&str] = &["scripts/main.lua", "scripts/init.lua"];

/// Returns the first conventional entry script (`scripts/main.lua` or `scripts/init.lua`)
/// found inside `mod_dir`, if any.
#[must_use]
pub fn default_entry_script(mod_dir: &Path) -> Option<&'static str> {
    DEFAULT_ENTRY_SCRIPTS
        .iter()
        .copied()
        .find(|rel| mod_dir.join(rel).is_file())
}

fn has_any_entry_scripts(resolved: &ResolvedMod) -> bool {
    if let Some(ref tiers) = resolved.manifest.tiers {
        if !tiers.scripts.is_empty() {
            return true;
        }
    }
    if let Some(ref dir) = resolved.mod_dir {
        if default_entry_script(dir).is_some() {
            return true;
        }
    }
    false
}

/// Reads and syntax-checks every entry script of `spec` without running anything.
#[allow(clippy::result_large_err)]
fn preflight_entry_scripts(spec: &RegisteredModSpec) -> Result<(), Diagnostic> {
    for (chunk_label, source) in collect_entry_scripts(spec)? {
        crate::syntax::check_lua_syntax(&source, &chunk_label, &spec.mod_id)?;
    }
    Ok(())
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
    if rel_paths.is_empty() {
        if let Some(entry) = default_entry_script(mod_dir) {
            rel_paths.push(entry.to_owned());
        }
    }

    let mut out = Vec::with_capacity(rel_paths.len());
    let canon_mod_dir = std::fs::canonicalize(mod_dir).ok();
    for rel in rel_paths {
        let abs = mod_dir.join(&rel);
        // A link or junction must not lead a script path out of the mod's folder.
        if let (Some(root), Ok(target)) = (&canon_mod_dir, std::fs::canonicalize(&abs)) {
            if !target.starts_with(root) {
                return Err(Diagnostic::new(
                    ErrorCode::FxE401,
                    Severity::Error,
                    format!(
                        "Script '{rel}' of mod '{}' is outside the mod's folder",
                        spec.mod_id
                    ),
                    vec![spec.mod_id.clone()],
                    format!("'{rel}' is a link or junction that points outside the mod's folder."),
                    format!("Replace '{rel}' in '{}' with the real file.", spec.mod_id),
                )
                .with_location(&rel));
            }
        }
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

/// One mod's per-frame work: `on_tick(dt)`, then due timers, then due tasks.
///
/// Runs inside one quota call, so all of it shares the mod's per-tick instruction limit.
/// Timers are taken one at a time, so if the limit stops the frame early the rest stay
/// scheduled for the next frame.
fn run_mod_frame(
    shared: &HostShared,
    v: &ModVmHandle,
    dt: f64,
    now: u64,
    tick_attempted: &mut bool,
) -> mlua::Result<()> {
    crate::lua_windows::deliver_window_events(v)?;
    if !v.alive.load(Ordering::Acquire) {
        return Ok(());
    }
    if let Value::Function(on_tick) = v.lua.globals().raw_get::<Value>("on_tick")? {
        v.quota.begin_scheduled_call()?;
        *tick_attempted = true;
        let result = crash_locals::call::<()>(&v.lua, &on_tick, dt);
        if !v.alive.load(Ordering::Acquire) {
            return Ok(());
        }
        {
            let mut frame = shared.frame.lock().unwrap_or_else(|e| e.into_inner());
            let stats = &mut frame.mod_state(&v.mod_id).stats;
            stats.tick_calls += 1;
            stats.tick_errors += u64::from(result.is_err());
            stats.tick_seconds += dt;
        }
        result?;
    }

    loop {
        v.quota.begin_scheduled_call()?;
        let next = v
            .scheduler
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop_due_timer(now);
        let Some(DueWork::Timer { id, token }) = next else {
            break;
        };
        let Some(func) = v.lookup_lua_callback(token) else {
            continue;
        };
        let repeating = v
            .scheduler
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .timer_pending(id);
        if !repeating {
            v.release_lua_value(token);
        }
        crash_locals::call::<()>(&v.lua, &func, ())?;
        if !v.alive.load(Ordering::Acquire) {
            return Ok(());
        }
    }

    let tasks = v
        .scheduler
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .due_tasks(now);
    v.quota.begin_scheduled_call()?;
    let spent_before_tasks = v.quota.frame_spent();
    // Where the next frame starts when this one runs out of instructions.
    let mut next_first = None;
    let mut reached_limit = false;
    for work in tasks {
        v.quota.begin_scheduled_call()?;
        let DueWork::Task { id, token } = work else {
            continue;
        };
        if !v.quota.has_room_for_task() {
            reached_limit = true;
            next_first = Some(id);
            break;
        }
        let finish = |v: &ModVmHandle| {
            let token = v
                .scheduler
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .finish_task(id);
            if let Some(token) = token {
                v.release_lua_value(token);
            }
        };
        let Some(thread) = v.lookup_lua_thread(token) else {
            // Cancelled while an earlier entry ran.
            continue;
        };
        if thread.status() != ThreadStatus::Resumable {
            finish(v);
            continue;
        }
        v.quota.before_resume()?;
        let resumed = {
            let _task = v.quota.enter_task(&thread);
            thread.resume::<MultiValue>(())
        };
        reached_limit |= v.quota.task_reached_limit();
        let yielded = match resumed {
            Ok(values) => values,
            Err(err) => {
                finish(v);
                return Err(crash_locals::coroutine_error(&v.lua, err));
            }
        };
        if !v.alive.load(Ordering::Acquire) {
            return Ok(());
        }
        if thread.status() == ThreadStatus::Resumable {
            let wait_us = match yielded.into_iter().next() {
                Some(Value::Number(secs)) if secs.is_finite() && secs > 0.0 => {
                    (secs * 1_000_000.0).round() as u64
                }
                Some(Value::Integer(secs)) if secs > 0 => (secs as u64).saturating_mul(1_000_000),
                _ => 0,
            };
            v.scheduler
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_task_wake(id, now.saturating_add(wait_us.max(1)));
        } else {
            finish(v);
        }
        if reached_limit {
            next_first = Some(id + 1);
            break;
        }
    }
    v.scheduler
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .start_tasks_at(next_first.unwrap_or(0));
    if reached_limit {
        // The mod's event handlers may still run this frame. A paused task must not leave
        // them without instructions, which would count as an overrun.
        v.quota.rewind_frame_spent(spent_before_tasks);
        let mut frame = shared.frame.lock().unwrap_or_else(|e| e.into_inner());
        frame.mod_state(&v.mod_id).stats.task_pauses += 1;
    }
    Ok(())
}

#[cfg(test)]
mod scheduler_tests {
    use super::*;

    #[test]
    fn transition_releases_registry_tokens_including_a_sleeping_thread() {
        let host = ScriptHost::with_mock_bridge();
        host.load_inline_mod(
            "timed",
            "test",
            r#"
            fablex.task(function() fablex.wait(45) end, "world")
            fablex.every(60, function() end, "world")
            fablex.after(60, function() end, "session")
        "#,
            None,
            None,
        )
        .unwrap();
        host.run_frame(0.25);
        let vm = host.vms.read().unwrap()["timed"].clone();
        let registry = vm
            .lua
            .named_registry_value::<mlua::Table>("__fablex_callbacks")
            .unwrap();
        let count = || registry.pairs::<u64, Value>().count();
        let before = count();
        assert!(before >= 3);
        host.begin_world_load();
        assert_eq!(count(), before - 2);
        host.run_frame(60.0);
        assert_eq!(count(), before - 3);
        host.exec_in_mod(
            "timed",
            "queue",
            "fablex.task(function() end); fablex.after(0, function() end, 'world')",
        )
        .unwrap();
        assert_eq!(count(), before - 1);
        host.unload_mod("timed");
        assert_eq!(count(), before - 3);
    }
}
