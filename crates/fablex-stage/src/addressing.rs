//! Host-side address library and hook registry.
//!
//! Loads the ID table (the newer of `FableExtMods/_bin/fablex-ids.json` and the
//! bundled `fablex-ids.bundled.json`, see [`fablex_addrlib::installed`]), resolves every ID for
//! the running build, and owns every hook mods install, so plugins never ship their
//! own scanner or hook library. One mod may own a given target at a time; a second
//! request is refused with a conflict that names the owner.
//!
//! Script (Lua) hooks go through a fixed pool of `extern "C"` thunks with four
//! integer/pointer arguments and an integer return, the x64 calling convention's
//! register arguments. Floating-point arguments and stack arguments are not
//! preserved for script hooks; native plugins hook with their own exact signature.

use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use fablex_addrlib::{
    resolve_with_policy, select_installed_table, Addressing, FieldRef, FieldSpec, HookError,
    IdKind, IdTable, PathArg, PeImage, Resolution, ResolveOptions, ResolvePolicy, ScriptedHookFn,
    BUNDLED_ID_TABLE_FILE, ID_TABLE_FILE,
};

/// Maximum scoped worker threads used by startup signature scans inside the game's first
/// call (`#289` / `sledgehammer#140`). Kept low so game initialization is not starved.
pub const DEFAULT_RESOLVE_MAX_THREADS: usize = 4;
use fablex_bridge_api::{GameBuildInfo, MemoryAccess};
use fablex_scene::required_ids::{apply_required_ids, RequiredIdsOutcome};
use fablex_scene::ResolvedMod;

/// Path of the standalone ID table relative to `FableExtMods/`.
pub const ID_TABLE_RELATIVE_PATH: &str = "_bin/fablex-ids.json";

/// Number of script hook thunks (concurrent Lua hooks per process).
pub const SCRIPT_HOOK_SLOTS: usize = 32;

/// Platform hook engine.
///
/// Detours are never freed while the game runs: removing a hook only disables it,
/// so a game thread that is still inside a hook (or its trampoline) when a mod is
/// unloaded keeps running valid code. Re-hooking the same target re-enables the
/// existing detour.
pub trait HookBackend: Send + Sync {
    /// Creates a (disabled) detour from `target` to `detour`; returns the
    /// trampoline that runs the original code.
    fn create(&self, target: usize, detour: usize) -> Result<usize, String>;
    /// Enables a detour created with [`Self::create`].
    fn enable(&self, target: usize) -> Result<(), String>;
    /// Disables the detour on `target`, restoring the original bytes.
    fn disable(&self, target: usize) -> Result<(), String>;
}

/// Backend for platforms without a hook engine: every install is refused.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnsupportedBackend;

impl HookBackend for UnsupportedBackend {
    fn create(&self, _target: usize, _detour: usize) -> Result<usize, String> {
        Err("function hooks are only available on Windows x64".to_owned())
    }
    fn enable(&self, _target: usize) -> Result<(), String> {
        Err("function hooks are only available on Windows x64".to_owned())
    }
    fn disable(&self, _target: usize) -> Result<(), String> {
        Ok(())
    }
}

/// MinHook-based backend used in the game process.
#[cfg(windows)]
#[derive(Debug, Default, Clone, Copy)]
pub struct MinHookBackend;

#[cfg(windows)]
impl HookBackend for MinHookBackend {
    #[allow(unsafe_code)]
    fn create(&self, target: usize, detour: usize) -> Result<usize, String> {
        use minhook::MinHook;
        // SAFETY: `target` is an executable address validated by the registry and
        // `detour` an `extern "C"` function supplied by the host or a plugin.
        let trampoline = unsafe {
            MinHook::create_hook(
                target as *mut core::ffi::c_void,
                detour as *mut core::ffi::c_void,
            )
        }
        .map_err(|e| format!("MH_CreateHook failed: {e:?}"))?;
        Ok(trampoline as usize)
    }

    #[allow(unsafe_code)]
    fn enable(&self, target: usize) -> Result<(), String> {
        use minhook::MinHook;
        // SAFETY: Enabling a hook created by `create`; MinHook suspends other threads
        // while patching.
        unsafe { MinHook::enable_hook(target as *mut core::ffi::c_void) }
            .map_err(|e| format!("MH_EnableHook failed: {e:?}"))
    }

    #[allow(unsafe_code)]
    fn disable(&self, target: usize) -> Result<(), String> {
        use minhook::MinHook;
        // SAFETY: Disabling a hook this backend created; the trampoline stays allocated.
        unsafe { MinHook::disable_hook(target as *mut core::ffi::c_void) }
            .map_err(|e| format!("MH_DisableHook failed: {e:?}"))
    }
}

/// Returns the hook backend for this platform.
#[must_use]
pub fn platform_backend() -> Box<dyn HookBackend> {
    #[cfg(windows)]
    {
        Box::new(MinHookBackend)
    }
    #[cfg(not(windows))]
    {
        Box::new(UnsupportedBackend)
    }
}

/// [`HookBackend`] on Sledgehammer's hook engine (`sledgehammer-hook`), used when
/// `[core] runtime = "sledgehammer"`.
///
/// On Windows x64 that engine is MinHook too, sharing its process-wide state with
/// `MinHookBackend`, and it also logs when a target already starts with another
/// tool's jump. Its errors become the same strings the registry logs today.
pub struct SledgehammerHooks(Box<dyn sledgehammer_hook::HookBackend>);

impl SledgehammerHooks {
    /// Sledgehammer's hook engine for this platform.
    #[must_use]
    pub fn platform() -> Self {
        Self(sledgehammer_hook::platform_backend())
    }

    /// Wraps a given Sledgehammer backend (tests use a recording one).
    #[must_use]
    pub fn new(backend: Box<dyn sledgehammer_hook::HookBackend>) -> Self {
        Self(backend)
    }
}

impl std::fmt::Debug for SledgehammerHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SledgehammerHooks")
    }
}

impl HookBackend for SledgehammerHooks {
    fn create(&self, target: usize, detour: usize) -> Result<usize, String> {
        self.0
            .create(target, detour)
            .map_err(|e| e.message().to_owned())
    }
    fn enable(&self, target: usize) -> Result<(), String> {
        self.0.enable(target).map_err(|e| e.message().to_owned())
    }
    fn disable(&self, target: usize) -> Result<(), String> {
        self.0.disable(target).map_err(|e| e.message().to_owned())
    }
}

/// Returns the hook backend for `runtime`: Sledgehammer's ([`SledgehammerHooks`]) when
/// `runtime` runs the hooks part on Sledgehammer, otherwise FableExt's own
/// ([`platform_backend`]).
#[must_use]
pub fn platform_backend_for(runtime: crate::CoreRuntime) -> Box<dyn HookBackend> {
    if runtime.runs_on_sledgehammer(crate::SledgehammerPart::Hooks) {
        Box::new(SledgehammerHooks::platform())
    } else {
        platform_backend()
    }
}

/// One script hook thunk bound to one target for the rest of the process.
struct SlotState {
    target: u64,
    original: usize,
    callback: RwLock<Option<ScriptedHookFn>>,
}

type ThunkFn = extern "C" fn(u64, u64, u64, u64) -> u64;

static SLOTS: [OnceLock<SlotState>; SCRIPT_HOOK_SLOTS] =
    [const { OnceLock::new() }; SCRIPT_HOOK_SLOTS];

/// Serializes slot allocation.
static SLOT_ALLOC: Mutex<()> = Mutex::new(());

extern "C" fn thunk<const N: usize>(a: u64, b: u64, c: u64, d: u64) -> u64 {
    dispatch(N, [a, b, c, d])
}

const THUNKS: [ThunkFn; SCRIPT_HOOK_SLOTS] = [
    thunk::<0>,
    thunk::<1>,
    thunk::<2>,
    thunk::<3>,
    thunk::<4>,
    thunk::<5>,
    thunk::<6>,
    thunk::<7>,
    thunk::<8>,
    thunk::<9>,
    thunk::<10>,
    thunk::<11>,
    thunk::<12>,
    thunk::<13>,
    thunk::<14>,
    thunk::<15>,
    thunk::<16>,
    thunk::<17>,
    thunk::<18>,
    thunk::<19>,
    thunk::<20>,
    thunk::<21>,
    thunk::<22>,
    thunk::<23>,
    thunk::<24>,
    thunk::<25>,
    thunk::<26>,
    thunk::<27>,
    thunk::<28>,
    thunk::<29>,
    thunk::<30>,
    thunk::<31>,
];

#[allow(unsafe_code)]
fn dispatch(slot: usize, args: [u64; 4]) -> u64 {
    let Some(state) = SLOTS[slot].get() else {
        return 0;
    };
    // SAFETY: `original` is the trampoline returned by the backend for a target whose
    // script hook is declared as four integer arguments and an integer return.
    let original: ThunkFn = unsafe { core::mem::transmute::<usize, ThunkFn>(state.original) };
    // Remember the original's result so a callback that panics after calling it does
    // not run the original (and its side effects) a second time.
    let last = std::cell::Cell::new(None::<u64>);
    let call_original = |a: [u64; 4]| {
        let value = original(a[0], a[1], a[2], a[3]);
        last.set(Some(value));
        value
    };
    let callback = state
        .callback
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let Some(callback) = callback else {
        return call_original(args);
    };
    match catch_unwind(AssertUnwindSafe(|| callback(args, &call_original))) {
        Ok(value) => value,
        Err(_) => last.get().unwrap_or_else(|| call_original(args)),
    }
}

/// Finds the slot already bound to `target`, or binds a free one.
fn bind_slot(
    target: u64,
    backend: &dyn HookBackend,
) -> Result<(usize, &'static SlotState), HookError> {
    let _guard = SLOT_ALLOC.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((idx, state)) = SLOTS
        .iter()
        .enumerate()
        .find_map(|(i, s)| s.get().filter(|st| st.target == target).map(|st| (i, st)))
    {
        return Ok((idx, state));
    }
    let idx = SLOTS
        .iter()
        .position(|s| s.get().is_none())
        .ok_or(HookError::NoCapacity(SCRIPT_HOOK_SLOTS))?;
    let original = backend
        .create(target as usize, THUNKS[idx] as usize)
        .map_err(HookError::Backend)?;
    let state = SLOTS[idx].get_or_init(|| SlotState {
        target,
        original,
        callback: RwLock::new(None),
    });
    Ok((idx, state))
}

#[derive(Debug, Clone)]
struct HookRecord {
    mod_id: String,
    target: u64,
    slot: Option<usize>,
}

#[derive(Debug, Default)]
struct HookState {
    next_handle: u64,
    by_handle: BTreeMap<u64, HookRecord>,
    by_target: BTreeMap<u64, u64>,
    /// Targets reserved by core for value pipeline seams (`target -> seam_id`).
    reserved_seams: BTreeMap<u64, String>,
}

/// Native detours ever created in this process: target -> (detour, trampoline).
/// Process-wide because the hook engine's state outlives a runtime reboot.
static NATIVE_CREATED: Mutex<BTreeMap<u64, (usize, usize)>> = Mutex::new(BTreeMap::new());

/// Resolved address library plus hook registry for the running game.
pub struct AddressingHost {
    resolution: Option<Resolution>,
    load_base: u64,
    code_ranges: Vec<(u64, u64)>,
    build: GameBuildInfo,
    table_path: PathBuf,
    backend: Box<dyn HookBackend>,
    hooks: Mutex<HookState>,
    /// IDs the table defines, with their `path_arg`.
    id_meta: BTreeMap<String, Option<PathArg>>,
    /// `field_offset` IDs the table defines.
    field_meta: BTreeMap<String, FieldSpec>,
    /// The loaded ID table (for the explorer).
    table: Option<Arc<IdTable>>,
    /// Checked game memory for field accessors.
    memory: Option<Arc<dyn MemoryAccess>>,
}

impl std::fmt::Debug for AddressingHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AddressingHost")
            .field("load_base", &format_args!("{:#X}", self.load_base))
            .field("table_path", &self.table_path)
            .field(
                "resolved",
                &self.resolution.as_ref().map_or(0, |r| r.resolved.len()),
            )
            .finish_non_exhaustive()
    }
}

/// Inputs for [`AddressingHost::boot`].
#[derive(Debug)]
pub struct AddressingBoot<'a> {
    /// `FableExtMods/` directory.
    pub mods_dir: &'a Path,
    /// Running build identity (from the engine bridge).
    pub build: GameBuildInfo,
    /// Loader-mapped copy of the game image and its load base, when available.
    pub image: Option<(&'a [u8], u64)>,
}

impl AddressingHost {
    /// Loads the ID table and resolves every ID. Never fails: problems are returned
    /// as log messages and leave IDs unresolved, so mods fail narrowly (`FX-E304`).
    #[must_use]
    pub fn boot(input: AddressingBoot<'_>, backend: Box<dyn HookBackend>) -> (Self, Vec<String>) {
        let mut log = Vec::new();
        let selection = select_installed_table(&input.mods_dir.join("_bin"));
        log.extend(selection.log_lines());
        let (table, table_path) = match selection.table() {
            Some((t, _, path)) => (Some(t.clone()), path.to_path_buf()),
            None => {
                let path = input.mods_dir.join(ID_TABLE_RELATIVE_PATH);
                if selection.candidates.is_empty() {
                    log.push(format!(
                        "no address library table in {} ({} or {}); all IDs unresolved",
                        input.mods_dir.join("_bin").display(),
                        ID_TABLE_FILE,
                        BUNDLED_ID_TABLE_FILE
                    ));
                }
                (None, path)
            }
        };

        let mut code_ranges = Vec::new();
        let mut load_base = 0;
        let mut resolution = None;
        match input.image {
            Some((bytes, base)) => match PeImage::from_mapped(bytes, base) {
                Ok(image) => {
                    load_base = base;
                    code_ranges = image
                        .sections()
                        .iter()
                        .filter(|s| s.is_executable())
                        .map(|s| {
                            let start = base + u64::from(s.virtual_address);
                            (start, start + u64::from(s.virtual_size.max(s.raw_size)))
                        })
                        .collect();
                    if let Some(table) = &table {
                        let sha = input.build.exe_sha256.clone().unwrap_or_default();
                        let opts = ResolveOptions {
                            runtime_dir: Some(input.mods_dir.join("_runtime")),
                            ignore_cache: false,
                        };
                        let started = std::time::Instant::now();
                        let (res, stats) = resolve_with_policy(
                            table,
                            &sha,
                            &image,
                            &opts,
                            ResolvePolicy::VerifiedOnce,
                            DEFAULT_RESOLVE_MAX_THREADS,
                        );
                        let elapsed_ms = started.elapsed().as_millis();
                        log.push(format!(
                            "address library: {}: {} resolved, {} failed in {} ms (full_passes={}, table={}, cache={}, scanned={})",
                            res.build_label(),
                            res.resolved.len(),
                            res.failed.len(),
                            elapsed_ms,
                            stats.total_full_passes(),
                            stats.table_hits,
                            stats.cache_hits,
                            stats.scanned,
                        ));
                        for (id, failure) in &res.failed {
                            log.push(format!(
                                "FX-E302: ID '{id}' unresolved: {}",
                                failure.summary()
                            ));
                        }
                        resolution = Some(res);
                    }
                }
                Err(e) => log.push(format!("game image unreadable: {e}")),
            },
            None => {
                log.push("game image unavailable on this platform; all IDs unresolved".to_owned())
            }
        }

        let id_meta = table
            .as_ref()
            .map(|t| t.ids.iter().map(|(k, v)| (k.clone(), v.path_arg)).collect())
            .unwrap_or_default();
        let field_meta = table.as_ref().map(field_meta_of).unwrap_or_default();
        (
            Self {
                resolution,
                load_base,
                code_ranges,
                build: input.build,
                table_path,
                backend,
                hooks: Mutex::new(HookState {
                    next_handle: 1,
                    ..HookState::default()
                }),
                id_meta,
                field_meta,
                table: table.map(Arc::new),
                memory: None,
            },
            log,
        )
    }

    /// Creates a host from an already computed resolution (tests and tools).
    #[must_use]
    pub fn from_parts(
        resolution: Option<Resolution>,
        load_base: u64,
        build: GameBuildInfo,
        backend: Box<dyn HookBackend>,
    ) -> Self {
        Self {
            resolution,
            load_base,
            code_ranges: Vec::new(),
            build,
            table_path: PathBuf::new(),
            backend,
            hooks: Mutex::new(HookState {
                next_handle: 1,
                ..HookState::default()
            }),
            id_meta: BTreeMap::new(),
            field_meta: BTreeMap::new(),
            table: None,
            memory: None,
        }
    }

    /// Records the ID table for hosts built with [`Self::from_parts`] (tests, the mock).
    #[must_use]
    pub fn with_table(mut self, table: IdTable) -> Self {
        self.id_meta = table
            .ids
            .iter()
            .map(|(k, v)| (k.clone(), v.path_arg))
            .collect();
        self.field_meta = field_meta_of(&table);
        self.table = Some(Arc::new(table));
        self
    }

    /// Gives field accessors checked access to game memory.
    #[must_use]
    pub fn with_memory(mut self, memory: Arc<dyn MemoryAccess>) -> Self {
        self.memory = Some(memory);
        self
    }

    /// The loaded ID table, if any.
    #[must_use]
    pub fn table(&self) -> Option<Arc<IdTable>> {
        self.table.clone()
    }

    /// Load base of the game image.
    #[must_use]
    pub const fn load_base(&self) -> u64 {
        self.load_base
    }

    /// Records ID definitions for hosts built with [`Self::from_parts`] (tests).
    #[must_use]
    pub fn with_id_meta(mut self, meta: BTreeMap<String, Option<PathArg>>) -> Self {
        self.id_meta = meta;
        self
    }

    /// `true` when the ID table defines `id` (resolved or not).
    #[must_use]
    pub fn id_defined(&self, id: &str) -> bool {
        self.id_meta.contains_key(id)
    }

    /// The `path_arg` of `id`, if the table gives one.
    #[must_use]
    pub fn path_arg(&self, id: &str) -> Option<PathArg> {
        self.id_meta.get(id).copied().flatten()
    }

    /// The resolution, if a table and image were available.
    #[must_use]
    pub fn resolution(&self) -> Option<&Resolution> {
        self.resolution.as_ref()
    }

    /// Applies `requires_ids` narrow failure to `mods` (see `FX-E304`).
    #[must_use]
    pub fn filter_required_ids(&self, mods: Vec<ResolvedMod>) -> RequiredIdsOutcome {
        let label = self.resolution.as_ref().map_or_else(
            || "no address library loaded".to_owned(),
            Resolution::build_label,
        );
        apply_required_ids(mods, |id| self.is_resolved(id), &label)
    }

    /// How `id` resolved on this build: `table`, `cache` or `scan`, or why it failed.
    /// Used by the in-game self-test.
    pub fn resolved_source(&self, id: &str) -> Result<String, String> {
        let Some(res) = &self.resolution else {
            return Err("address library not loaded".to_owned());
        };
        if let Some(r) = res.resolved.get(id) {
            return Ok(match r.source {
                fablex_addrlib::ResolvedSource::Table => "table".to_owned(),
                fablex_addrlib::ResolvedSource::Cache => "cache".to_owned(),
                fablex_addrlib::ResolvedSource::Scan { .. } => "scan".to_owned(),
            });
        }
        Err(res.failed.get(id).map_or_else(
            || format!("ID '{id}' is not defined in the ID table"),
            fablex_addrlib::ResolveFailure::summary,
        ))
    }

    /// `true` when an ID table loaded (whether or not it knows this build).
    #[must_use]
    pub fn table_loaded(&self) -> bool {
        self.resolution.is_some()
    }

    fn validate_target(&self, target: u64) -> Result<(), HookError> {
        if target == 0 {
            return Err(HookError::InvalidTarget("null target".to_owned()));
        }
        if !self.code_ranges.is_empty()
            && !self
                .code_ranges
                .iter()
                .any(|(s, e)| target >= *s && target < *e)
        {
            return Err(HookError::InvalidTarget(format!(
                "{target:#X} is not inside the game executable's code"
            )));
        }
        Ok(())
    }

    fn register(
        &self,
        mod_id: &str,
        target: u64,
        install: impl FnOnce(&mut HookState) -> Result<Option<usize>, HookError>,
    ) -> Result<u64, HookError> {
        self.validate_target(target)?;
        let mut state = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(seam) = state.reserved_seams.get(&target) {
            return Err(HookError::Conflict {
                target,
                owner: format!(
                    "fablex core (pipeline seam '{seam}'; use fablex.pipeline(\"{seam}\"))"
                ),
            });
        }
        if let Some(handle) = state.by_target.get(&target) {
            let owner = state.by_handle[handle].mod_id.clone();
            return Err(HookError::Conflict { target, owner });
        }
        let slot = install(&mut state)?;
        let handle = state.next_handle;
        state.next_handle += 1;
        state.by_handle.insert(
            handle,
            HookRecord {
                mod_id: mod_id.to_owned(),
                target,
                slot,
            },
        );
        state.by_target.insert(target, handle);
        Ok(handle)
    }

    fn remove_locked(&self, state: &mut HookState, handle: u64) -> Result<(), HookError> {
        let Some(record) = state.by_handle.get(&handle).cloned() else {
            return Err(HookError::UnknownHandle(handle));
        };
        self.backend
            .disable(record.target as usize)
            .map_err(HookError::Backend)?;
        if let Some(slot) = record.slot {
            if let Some(st) = SLOTS[slot].get() {
                *st.callback.write().unwrap_or_else(|e| e.into_inner()) = None;
            }
        }
        state.by_handle.remove(&handle);
        state.by_target.remove(&record.target);
        Ok(())
    }

    /// Lists `(mod_id, target)` for every active hook.
    #[must_use]
    pub fn active_hooks(&self) -> Vec<(String, u64)> {
        let state = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
        state
            .by_handle
            .values()
            .map(|r| (r.mod_id.clone(), r.target))
            .collect()
    }

    /// Reserves the resolved address of `id` for a core-managed value pipeline `seam`
    /// (`F-06`), refusing mod hooks on that target with [`HookError::Conflict`].
    pub fn reserve_seam_id(&self, id: &str, seam: &str) -> Result<u64, String> {
        let target = self.resolve_id(id)?;
        self.reserve_seam_target(target, seam);
        Ok(target)
    }
}

fn field_meta_of(table: &IdTable) -> BTreeMap<String, FieldSpec> {
    table
        .ids
        .iter()
        .filter(|(_, e)| e.kind == IdKind::FieldOffset)
        .filter_map(|(k, e)| Some((k.clone(), e.field.clone()?)))
        .collect()
}

impl Addressing for AddressingHost {
    fn resolve_id(&self, id: &str) -> Result<u64, String> {
        let Some(res) = &self.resolution else {
            return Err("address library not loaded".to_owned());
        };
        if self.field_meta.contains_key(id) {
            return Err(format!(
                "'{id}' is a field offset, not an address: read it with read_field/write_field"
            ));
        }
        if let Some(addr) = res.address(id, self.load_base) {
            return Ok(addr);
        }
        Err(res.failed.get(id).map_or_else(
            || format!("ID '{id}' is not defined in the ID table"),
            |f| f.summary(),
        ))
    }

    fn field(&self, id: &str) -> Result<FieldRef, String> {
        let Some(spec) = self.field_meta.get(id) else {
            return Err(if self.id_meta.contains_key(id) {
                format!("'{id}' is not a field_offset ID")
            } else {
                format!("ID '{id}' is not defined in the ID table")
            });
        };
        let Some(res) = &self.resolution else {
            return Err("address library not loaded".to_owned());
        };
        match res.rva(id) {
            Some(offset) => Ok(FieldRef {
                offset: offset.0,
                value_type: spec.value_type,
            }),
            None => Err(res.failed.get(id).map_or_else(
                || format!("field ID '{id}' did not resolve"),
                fablex_addrlib::ResolveFailure::summary,
            )),
        }
    }

    fn memory(&self) -> Option<Arc<dyn MemoryAccess>> {
        self.memory.clone()
    }

    fn build_info(&self) -> serde_json::Value {
        let mut info = serde_json::to_value(&self.build).unwrap_or_default();
        if let Some(obj) = info.as_object_mut() {
            if let Some(res) = &self.resolution {
                obj.insert("table_version".into(), res.table_version.into());
                obj.insert("known_build".into(), res.known_build.into());
                obj.insert("ids_resolved".into(), res.resolved.len().into());
                obj.insert("ids_failed".into(), res.failed.len().into());
            } else {
                obj.insert("table_version".into(), serde_json::Value::Null);
            }
        }
        info
    }

    fn hook_native(
        &self,
        mod_id: &str,
        target: u64,
        detour: usize,
    ) -> Result<(u64, usize), HookError> {
        if detour == 0 {
            return Err(HookError::InvalidTarget("null detour".to_owned()));
        }
        if SLOTS
            .iter()
            .any(|s| s.get().is_some_and(|st| st.target == target))
        {
            return Err(HookError::Backend(format!(
                "{target:#X} was hooked by a script earlier in this session; restart the game to hook it natively"
            )));
        }
        let mut original = 0usize;
        let handle = self.register(mod_id, target, |_| {
            let mut created = NATIVE_CREATED.lock().unwrap_or_else(|e| e.into_inner());
            original = match created.get(&target) {
                Some(&(prev_detour, trampoline)) if prev_detour == detour => trampoline,
                Some(_) => {
                    return Err(HookError::Backend(format!(
                        "{target:#X} was hooked with a different detour earlier in this session; restart the game to change it"
                    )))
                }
                None => {
                    let trampoline = self
                        .backend
                        .create(target as usize, detour)
                        .map_err(HookError::Backend)?;
                    created.insert(target, (detour, trampoline));
                    trampoline
                }
            };
            self.backend
                .enable(target as usize)
                .map_err(HookError::Backend)?;
            Ok(None)
        })?;
        Ok((handle, original))
    }

    fn hook_scripted(
        &self,
        mod_id: &str,
        target: u64,
        callback: ScriptedHookFn,
    ) -> Result<u64, HookError> {
        self.register(mod_id, target, |_| {
            if NATIVE_CREATED
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&target)
            {
                return Err(HookError::Backend(format!(
                    "{target:#X} was hooked natively earlier in this session; restart the game to hook it from a script"
                )));
            }
            let (slot, st) = bind_slot(target, self.backend.as_ref())?;
            // Publish the callback before enabling, so the first redirected call finds it.
            *st.callback.write().unwrap_or_else(|e| e.into_inner()) = Some(callback);
            if let Err(e) = self.backend.enable(target as usize) {
                *st.callback.write().unwrap_or_else(|e| e.into_inner()) = None;
                return Err(HookError::Backend(e));
            }
            Ok(Some(slot))
        })
    }

    fn unhook(&self, mod_id: &str, handle: u64) -> Result<(), HookError> {
        let mut state = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
        match state.by_handle.get(&handle) {
            Some(r) if r.mod_id == mod_id => self.remove_locked(&mut state, handle),
            _ => Err(HookError::UnknownHandle(handle)),
        }
    }

    fn unhook_all(&self, mod_id: &str) {
        let mut state = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
        let handles: Vec<u64> = state
            .by_handle
            .iter()
            .filter(|(_, r)| r.mod_id == mod_id)
            .map(|(h, _)| *h)
            .collect();
        for h in handles {
            let _ = self.remove_locked(&mut state, h);
        }
    }

    fn reserve_seam_target(&self, target: u64, seam: &str) {
        let mut state = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
        state.reserved_seams.insert(target, seam.to_owned());
    }

    fn unreserve_seam_target(&self, target: u64) {
        let mut state = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
        state.reserved_seams.remove(&target);
    }

    fn reserved_seam(&self, target: u64) -> Option<String> {
        let state = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
        state.reserved_seams.get(&target).cloned()
    }
}

impl AddressingHost {
    /// Removes every hook of every mod (shutdown, failed bootstrap).
    pub fn remove_all_hooks(&self) {
        let mut state = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
        let handles: Vec<u64> = state.by_handle.keys().copied().collect();
        for h in handles {
            let _ = self.remove_locked(&mut state, h);
        }
    }
}

impl Drop for AddressingHost {
    fn drop(&mut self) {
        self.remove_all_hooks();
    }
}

/// Docs page players are sent to after a game update.
pub const GAME_UPDATES_URL: &str = "https://fablex.dev/getting-started/game-updates/";

/// The one plain `FX-W070` message for a game build the ID table does not list, or `None`
/// on a known build. `disabled_mods` is how many mods were switched off for missing IDs.
#[must_use]
pub fn game_update_notice(
    res: &Resolution,
    steam_build_id: Option<u64>,
    disabled_mods: usize,
) -> Option<String> {
    if res.known_build {
        return None;
    }
    let build = steam_build_id.map_or_else(
        || {
            let short = res.exe_sha256.get(..12).unwrap_or(&res.exe_sha256);
            format!("game build {short}")
        },
        |id| format!("Steam build {id}"),
    );
    let total = res.resolved.len() + res.failed.len();
    let mods = match disabled_mods {
        0 => "No mods had to be switched off.".to_owned(),
        1 => "1 mod that needs the rest is switched off until then.".to_owned(),
        n => format!("{n} mods that need the rest are switched off until then."),
    };
    Some(format!(
        "The game was updated to {build}, which this FableExt ID table does not list yet. \
         FableExt found {} of {total} game functions by searching for them. {mods} \
         Other mods keep working. Get the new ID table when it is out: {GAME_UPDATES_URL}",
        res.resolved.len()
    ))
}

/// Boots the address library for the running game: build identity from the engine
/// bridge, image from the live process (Windows), and the hook backend of the active
/// runtime ([`crate::core_runtime::active`]).
#[must_use]
pub fn boot_for_runtime(
    mods_dir: &Path,
    bridge: &dyn fablex_bridge_api::EngineBridge,
) -> (Arc<AddressingHost>, Vec<String>) {
    let image = forzatech_bridge::copy_main_module_image();
    let mut build = bridge.build_info();
    let mut hash_log = None;
    // The EXE hash selects stored offsets and the scan cache. Fill it in here when
    // the bridge does not report one, so neither is skipped in the real game.
    if image.is_some() && build.exe_sha256.is_none() {
        match std::env::current_exe().and_then(|exe| file_sha256(&exe)) {
            Ok(sha) => build.exe_sha256 = Some(sha),
            Err(e) => hash_log = Some(format!("could not hash the game EXE: {e}")),
        }
    }
    let (host, mut log) = AddressingHost::boot(
        AddressingBoot {
            mods_dir,
            build,
            image: image
                .as_ref()
                .map(|(bytes, base)| (bytes.as_slice(), *base)),
        },
        platform_backend_for(crate::core_runtime::active()),
    );
    log.extend(hash_log);
    let host = host.with_memory(Arc::new(crate::memory::ProcessMemory));
    (Arc::new(host), log)
}

/// Lower-case hex SHA-256 of a file, read in chunks.
pub fn file_sha256(path: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

static ACTIVE: OnceLock<RwLock<Option<Arc<AddressingHost>>>> = OnceLock::new();

fn active_cell() -> &'static RwLock<Option<Arc<AddressingHost>>> {
    ACTIVE.get_or_init(|| RwLock::new(None))
}

/// Publishes the process-wide addressing host used by the native host API.
pub fn set_active(host: Option<Arc<AddressingHost>>) {
    *active_cell().write().unwrap_or_else(|e| e.into_inner()) = host;
}

/// Removes every hook on the active host, then clears it. Called on shutdown and when
/// bootstrap fails after the host was published, so no target stays patched for the
/// next boot in the same process (its signature would no longer match).
pub fn deactivate() {
    let host = active_cell()
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(host) = host {
        host.remove_all_hooks();
    }
}

/// Removes every hook owned by `mod_id` on the active host (before its DLL unloads).
pub fn unhook_mod(mod_id: &str) {
    if let Some(host) = active() {
        host.unhook_all(mod_id);
    }
}

/// Returns the process-wide addressing host, if booted.
#[must_use]
pub fn active() -> Option<Arc<AddressingHost>> {
    active_cell()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// C ABI entry points wired into `FablexHostApi`.
#[allow(unsafe_code)]
pub(crate) mod ffi {
    use core::ffi::c_void;

    use fablex_abi::{FablexStatus, FablexStr};
    use fablex_addrlib::{Addressing, HookError};
    use tracing::{info, warn};

    use super::active;

    fn status_for(err: &HookError) -> FablexStatus {
        match err {
            HookError::Conflict { .. } => FablexStatus::ErrConflict,
            HookError::UnknownHandle(_) | HookError::Unresolved(_) => FablexStatus::ErrNotFound,
            HookError::InvalidTarget(_) => FablexStatus::ErrInvalidArg,
            HookError::NoCapacity(_) => FablexStatus::ErrQuotaExceeded,
            HookError::Backend(_) => FablexStatus::ErrInternal,
        }
    }

    pub(crate) unsafe extern "C" fn host_resolve_id(
        _host_ctx: *mut c_void,
        mod_id: FablexStr,
        id: FablexStr,
        out_address: *mut u64,
    ) -> FablexStatus {
        let (Ok(mod_str), Ok(id_str)) = (unsafe { mod_id.as_str() }, unsafe { id.as_str() }) else {
            return FablexStatus::ErrInvalidArg;
        };
        if out_address.is_null() {
            return FablexStatus::ErrInvalidArg;
        }
        let Some(host) = active() else {
            return FablexStatus::ErrNotFound;
        };
        match host.resolve_id(id_str) {
            Ok(addr) => {
                // SAFETY: Checked non-null above; caller provides a writable u64.
                unsafe { *out_address = addr };
                FablexStatus::Ok
            }
            Err(why) => {
                warn!(
                    mod_id = mod_str,
                    id = id_str,
                    "FX-E302: resolve_id failed: {why}"
                );
                FablexStatus::ErrNotFound
            }
        }
    }

    /// `FABLEX_VALUE_*` code of a value type.
    pub(crate) const fn value_type_code(t: fablex_bridge_api::ValueType) -> u32 {
        use fablex_bridge_api::ValueType as V;
        match t {
            V::I8 => fablex_abi::FABLEX_VALUE_I8,
            V::U8 => fablex_abi::FABLEX_VALUE_U8,
            V::I16 => fablex_abi::FABLEX_VALUE_I16,
            V::U16 => fablex_abi::FABLEX_VALUE_U16,
            V::I32 => fablex_abi::FABLEX_VALUE_I32,
            V::U32 => fablex_abi::FABLEX_VALUE_U32,
            V::I64 => fablex_abi::FABLEX_VALUE_I64,
            V::U64 => fablex_abi::FABLEX_VALUE_U64,
            V::F32 => fablex_abi::FABLEX_VALUE_F32,
            V::F64 => fablex_abi::FABLEX_VALUE_F64,
            V::Bool => fablex_abi::FABLEX_VALUE_BOOL,
            V::Ptr => fablex_abi::FABLEX_VALUE_PTR,
        }
    }

    pub(crate) unsafe extern "C" fn host_resolve_field(
        _host_ctx: *mut c_void,
        mod_id: FablexStr,
        id: FablexStr,
        out_offset: *mut u32,
        out_value_type: *mut u32,
    ) -> FablexStatus {
        let (Ok(mod_str), Ok(id_str)) = (unsafe { mod_id.as_str() }, unsafe { id.as_str() }) else {
            return FablexStatus::ErrInvalidArg;
        };
        if out_offset.is_null() {
            return FablexStatus::ErrInvalidArg;
        }
        let Some(host) = active() else {
            return FablexStatus::ErrNotFound;
        };
        match host.field(id_str) {
            Ok(field) => {
                // SAFETY: Checked non-null above; `out_value_type` may be NULL.
                unsafe {
                    *out_offset = field.offset;
                    if !out_value_type.is_null() {
                        *out_value_type = value_type_code(field.value_type);
                    }
                }
                FablexStatus::Ok
            }
            Err(why) => {
                warn!(
                    mod_id = mod_str,
                    id = id_str,
                    "FX-E302: resolve_field failed: {why}"
                );
                FablexStatus::ErrNotFound
            }
        }
    }

    pub(crate) unsafe extern "C" fn host_get_build_info(
        _host_ctx: *mut c_void,
        out_buf: *mut u8,
        buf_cap: usize,
        out_len: *mut usize,
    ) -> FablexStatus {
        let json = active().map_or_else(
            || serde_json::json!({ "table_version": null }).to_string(),
            |h| h.build_info().to_string(),
        );
        // SAFETY: Two-call sizing contract documented on `FablexHostApi::get_build_info`.
        unsafe {
            crate::native_loader::copy_bytes_two_call(json.as_bytes(), out_buf, buf_cap, out_len)
        }
    }

    pub(crate) unsafe extern "C" fn host_hook_install(
        _host_ctx: *mut c_void,
        mod_id: FablexStr,
        target: u64,
        detour: *const c_void,
        out_original: *mut *const c_void,
        out_handle: *mut u64,
    ) -> FablexStatus {
        let Ok(mod_str) = (unsafe { mod_id.as_str() }) else {
            return FablexStatus::ErrInvalidArg;
        };
        if detour.is_null() || out_original.is_null() || out_handle.is_null() {
            return FablexStatus::ErrInvalidArg;
        }
        let Some(host) = active() else {
            return FablexStatus::ErrDomainUnavailable;
        };
        match host.hook_native(mod_str, target, detour as usize) {
            Ok((handle, original)) => {
                // SAFETY: Out-pointers checked non-null above.
                unsafe {
                    *out_original = original as *const c_void;
                    *out_handle = handle;
                }
                info!(
                    mod_id = mod_str,
                    "hook installed on {target:#X} (handle {handle})"
                );
                FablexStatus::Ok
            }
            Err(err) => {
                warn!(
                    mod_id = mod_str,
                    "hook_install on {target:#X} refused: {err}"
                );
                status_for(&err)
            }
        }
    }

    pub(crate) unsafe extern "C" fn host_hook_remove(
        _host_ctx: *mut c_void,
        mod_id: FablexStr,
        handle: u64,
    ) -> FablexStatus {
        let Ok(mod_str) = (unsafe { mod_id.as_str() }) else {
            return FablexStatus::ErrInvalidArg;
        };
        let Some(host) = active() else {
            return FablexStatus::ErrNotFound;
        };
        match host.unhook(mod_str, handle) {
            Ok(()) => FablexStatus::Ok,
            Err(err) => status_for(&err),
        }
    }
}

#[cfg(test)]
#[allow(unsafe_code)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use fablex_addrlib::testing::{sample_game, sample_table_json, DEFAULT_IMAGE_BASE};

    use super::*;

    fn resolution(known: bool, failed: &[&str]) -> Resolution {
        Resolution {
            exe_sha256: "0123456789abcdef".into(),
            known_build: known,
            table_version: 3,
            resolved: BTreeMap::new(),
            failed: failed
                .iter()
                .map(|id| {
                    (
                        (*id).to_owned(),
                        fablex_addrlib::resolver::ResolveFailure {
                            attempts: vec!["no match".into()],
                        },
                    )
                })
                .collect(),
        }
    }

    #[test]
    fn game_update_notice_only_on_unknown_builds() {
        assert_eq!(game_update_notice(&resolution(true, &[]), Some(1), 0), None);
        let msg = game_update_notice(&resolution(false, &["a", "b"]), Some(987), 2).unwrap();
        assert!(msg.contains("Steam build 987"), "{msg}");
        assert!(msg.contains("found 0 of 2"), "{msg}");
        assert!(msg.contains("2 mods that need the rest"), "{msg}");
        assert!(msg.contains(GAME_UPDATES_URL), "{msg}");
        let msg = game_update_notice(&resolution(false, &[]), None, 0).unwrap();
        assert!(msg.contains("game build 0123456789ab"), "{msg}");
        assert!(msg.contains("No mods had to be switched off"), "{msg}");
    }

    /// Records detours instead of patching code; the "trampoline" is the target
    /// itself, so calling a recorded detour exercises the full dispatch path.
    #[derive(Default)]
    struct RecordingBackend {
        detours: Mutex<BTreeMap<usize, (usize, bool)>>,
    }

    impl HookBackend for Arc<RecordingBackend> {
        fn create(&self, target: usize, detour: usize) -> Result<usize, String> {
            self.detours.lock().unwrap().insert(target, (detour, false));
            Ok(target)
        }
        fn enable(&self, target: usize) -> Result<(), String> {
            self.detours.lock().unwrap().get_mut(&target).unwrap().1 = true;
            Ok(())
        }
        fn disable(&self, target: usize) -> Result<(), String> {
            self.detours.lock().unwrap().get_mut(&target).unwrap().1 = false;
            Ok(())
        }
    }

    impl RecordingBackend {
        fn enabled(&self, target: usize) -> bool {
            self.detours
                .lock()
                .unwrap()
                .get(&target)
                .is_some_and(|d| d.1)
        }

        fn detour_for(&self, target: usize) -> Option<ThunkFn> {
            let (detour, _) = *self.detours.lock().unwrap().get(&target)?;
            // SAFETY: Recorded detours are script thunks with the `ThunkFn` signature.
            Some(unsafe { core::mem::transmute::<usize, ThunkFn>(detour) })
        }
    }

    extern "C" fn game_add(a: u64, b: u64, _c: u64, _d: u64) -> u64 {
        a + b
    }

    extern "C" fn game_mul(a: u64, b: u64, _c: u64, _d: u64) -> u64 {
        a * b
    }

    fn host_with(backend: Arc<RecordingBackend>) -> AddressingHost {
        AddressingHost::from_parts(None, 0, GameBuildInfo::default(), Box::new(backend))
    }

    static GAME_CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    extern "C" fn game_counted(a: u64, _b: u64, _c: u64, _d: u64) -> u64 {
        GAME_CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        a + 1
    }

    extern "C" fn game_sub(a: u64, b: u64, _c: u64, _d: u64) -> u64 {
        a - b
    }

    #[test]
    fn panicking_callback_after_original_does_not_rerun_it() {
        let backend = Arc::new(RecordingBackend::default());
        let host = host_with(Arc::clone(&backend));
        let target = game_counted as *const () as usize as u64;
        host.hook_scripted(
            "panicky",
            target,
            Arc::new(|args, original| {
                let _ = original(args);
                panic!("callback fault after the original ran");
            }),
        )
        .unwrap();
        let before = GAME_CALLS.load(std::sync::atomic::Ordering::SeqCst);
        let detour = backend.detour_for(target as usize).unwrap();
        assert_eq!(detour(41, 0, 0, 0), 42);
        assert_eq!(
            GAME_CALLS.load(std::sync::atomic::Ordering::SeqCst) - before,
            1,
            "the original must run exactly once"
        );
        host.unhook_all("panicky");
    }

    #[test]
    fn remove_all_hooks_unpatches_while_host_is_still_referenced() {
        let backend = Arc::new(RecordingBackend::default());
        let host = Arc::new(host_with(Arc::clone(&backend)));
        let target = game_sub as *const () as usize as u64;
        host.hook_scripted("lua_mod", target, Arc::new(|a, o| o(a) + 5))
            .unwrap();
        // Something else (a script host, a stray callback) still holds the host, so
        // Drop would not run: shutdown must unpatch explicitly.
        let _still_held = Arc::clone(&host);
        assert!(backend.enabled(target as usize));
        host.remove_all_hooks();
        assert!(!backend.enabled(target as usize));
        assert!(host.active_hooks().is_empty());
    }

    /// Sledgehammer's side of [`RecordingBackend`]: the same recording, behind
    /// `sledgehammer_hook::HookBackend`.
    struct ShRecording(Arc<RecordingBackend>);

    impl sledgehammer_hook::HookBackend for ShRecording {
        fn create(
            &self,
            target: usize,
            detour: usize,
        ) -> Result<usize, sledgehammer_hook::HookError> {
            HookBackend::create(&self.0, target, detour).map_err(|m| {
                sledgehammer_hook::HookError::new(sledgehammer_hook::HookErrorKind::Other, m)
            })
        }
        fn enable(&self, target: usize) -> Result<(), sledgehammer_hook::HookError> {
            HookBackend::enable(&self.0, target).map_err(|m| {
                sledgehammer_hook::HookError::new(sledgehammer_hook::HookErrorKind::Other, m)
            })
        }
        fn disable(&self, target: usize) -> Result<(), sledgehammer_hook::HookError> {
            HookBackend::disable(&self.0, target).map_err(|m| {
                sledgehammer_hook::HookError::new(sledgehammer_hook::HookErrorKind::Other, m)
            })
        }
    }

    extern "C" fn game_xor(a: u64, b: u64, _c: u64, _d: u64) -> u64 {
        a ^ b
    }

    #[test]
    fn scripted_hook_runs_on_sledgehammer_backend() {
        let recording = Arc::new(RecordingBackend::default());
        let backend = SledgehammerHooks::new(Box::new(ShRecording(Arc::clone(&recording))));
        let host = AddressingHost::from_parts(None, 0, GameBuildInfo::default(), Box::new(backend));
        let target = game_xor as *const () as usize as u64;
        host.hook_scripted("sh_mod", target, Arc::new(|a, o| o(a) + 1))
            .unwrap();
        assert!(recording.enabled(target as usize));
        let detour = recording.detour_for(target as usize).unwrap();
        assert_eq!(detour(0b1100, 0b1010, 0, 0), 0b0110 + 1);
        host.unhook_all("sh_mod");
        assert!(!recording.enabled(target as usize));
    }

    #[test]
    fn sledgehammer_errors_keep_their_message() {
        let backend = SledgehammerHooks::new(Box::new(sledgehammer_hook::UnsupportedBackend));
        let err = HookBackend::create(&backend, 0x1000, 0x2000).unwrap_err();
        assert_eq!(err, "function hooks are only available on Windows x64");
        assert!(HookBackend::disable(&backend, 0x1000).is_ok());
    }

    #[cfg(not(windows))]
    #[test]
    fn both_runtimes_refuse_hooks_off_windows() {
        for runtime in [crate::CoreRuntime::Fablex, crate::CoreRuntime::Sledgehammer] {
            assert!(platform_backend_for(runtime).create(1, 2).is_err());
        }
    }

    #[test]
    fn file_sha256_matches_known_digest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("game.exe");
        std::fs::write(&path, b"abc").unwrap();
        assert_eq!(
            file_sha256(&path).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn scripted_hook_runs_callback_and_original() {
        let backend = Arc::new(RecordingBackend::default());
        let host = host_with(Arc::clone(&backend));
        let target = game_add as *const () as usize as u64;
        let handle = host
            .hook_scripted(
                "cheat_menu",
                target,
                Arc::new(|args, original| {
                    // Double the first argument, then add 1000 to the result.
                    original([args[0] * 2, args[1], args[2], args[3]]) + 1000
                }),
            )
            .unwrap();
        let detour = backend.detour_for(target as usize).unwrap();
        assert_eq!(detour(3, 4, 0, 0), 3 * 2 + 4 + 1000);

        // Conflicts name the owner and leave the first hook in place.
        let err = host
            .hook_scripted("other_mod", target, Arc::new(|a, o| o(a)))
            .unwrap_err();
        assert_eq!(
            err,
            HookError::Conflict {
                target,
                owner: "cheat_menu".into()
            }
        );
        assert_eq!(
            host.unhook("other_mod", handle),
            Err(HookError::UnknownHandle(handle))
        );

        host.unhook("cheat_menu", handle).unwrap();
        assert!(!backend.enabled(target as usize));
        assert!(host.active_hooks().is_empty());
        // A thread still holding the detour runs the original unchanged.
        assert_eq!(detour(3, 4, 0, 0), 7);

        // Re-hooking (e.g. after hot reload) reuses the same thunk and detour.
        host.hook_scripted("other_mod", target, Arc::new(|a, o| o(a) + 1))
            .unwrap();
        assert!(backend.enabled(target as usize));
        assert_eq!(backend.detour_for(target as usize).unwrap()(3, 4, 0, 0), 8);
        // Natively hooking a target that a script used is refused.
        assert!(matches!(
            host.hook_native("plugin", target, 0x1234),
            Err(HookError::Backend(_))
        ));
        host.unhook_all("other_mod");
    }

    #[test]
    fn panicking_callback_falls_back_to_original() {
        let backend = Arc::new(RecordingBackend::default());
        let host = host_with(Arc::clone(&backend));
        let target = game_mul as *const () as usize as u64;
        host.hook_scripted("buggy", target, Arc::new(|_, _| panic!("script bug")))
            .unwrap();
        let detour = backend.detour_for(target as usize).unwrap();
        assert_eq!(detour(6, 7, 0, 0), 42);
        host.unhook_all("buggy");
        assert!(host.active_hooks().is_empty());
    }

    #[test]
    fn native_hook_returns_trampoline_and_validates_input() {
        let backend = Arc::new(RecordingBackend::default());
        let host = host_with(Arc::clone(&backend));
        let target = 0x1_4000_1000u64;
        let (handle, original) = host.hook_native("plugin", target, 0xDEAD).unwrap();
        assert_eq!(original, target as usize);
        assert!(matches!(
            host.hook_native("plugin2", target, 0xBEEF),
            Err(HookError::Conflict { .. })
        ));
        assert!(matches!(
            host.hook_native("plugin", 0, 0xBEEF),
            Err(HookError::InvalidTarget(_))
        ));
        assert!(matches!(
            host.hook_native("plugin", 0x1_4000_2000, 0),
            Err(HookError::InvalidTarget(_))
        ));
        host.unhook("plugin", handle).unwrap();
        // Same detour may be re-installed; a different one needs a restart.
        let (_, again) = host.hook_native("plugin", target, 0xDEAD).unwrap();
        assert_eq!(again, target as usize);
        host.unhook_all("plugin");
        assert!(matches!(
            host.hook_native("plugin", target, 0xBEEF),
            Err(HookError::Backend(_))
        ));
    }

    #[test]
    fn unsupported_backend_refuses_cleanly() {
        let host = AddressingHost::from_parts(
            None,
            0,
            GameBuildInfo::default(),
            Box::new(UnsupportedBackend),
        );
        assert!(matches!(
            host.hook_native("m", 0x1000, 0x2000),
            Err(HookError::Backend(_))
        ));
        assert!(host.resolve_id("player.apply_damage").is_err());
        assert_eq!(host.build_info()["table_version"], serde_json::Value::Null);
    }

    #[test]
    fn boot_resolves_from_table_and_filters_required_ids() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("_bin")).unwrap();
        std::fs::write(dir.path().join(ID_TABLE_RELATIVE_PATH), sample_table_json()).unwrap();
        let game = sample_game(0, false, true); // world.spawn_item ambiguous
        let mapped = game.builder.build_mapped();
        let build = GameBuildInfo {
            exe_sha256: Some("ab".repeat(32)),
            ..GameBuildInfo::default()
        };
        let (host, log) = AddressingHost::boot(
            AddressingBoot {
                mods_dir: dir.path(),
                build,
                image: Some((&mapped, DEFAULT_IMAGE_BASE)),
            },
            Box::new(UnsupportedBackend),
        );
        assert!(
            log.iter().any(|l| l.contains("4 resolved, 1 failed")),
            "{log:?}"
        );
        assert_eq!(
            host.resolve_id("player.apply_damage").unwrap(),
            DEFAULT_IMAGE_BASE + u64::from(game.expected[0].1)
        );
        assert!(host
            .resolve_id("world.spawn_item")
            .unwrap_err()
            .contains("FX-E303"));
        assert!(dir
            .path()
            .join("_runtime/addrlib")
            .join(format!("{}.json", "ab".repeat(32)))
            .exists());

        let info = host.build_info();
        assert_eq!(info["ids_resolved"], 4);
        assert_eq!(info["known_build"], false);

        // Hooks outside the image's code are refused.
        assert!(matches!(
            host.hook_native("m", 0x10, 0x20),
            Err(HookError::InvalidTarget(_))
        ));
    }

    #[test]
    fn boot_uses_bundled_table_and_a_newer_standalone_overrides_it() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("_bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join(BUNDLED_ID_TABLE_FILE), sample_table_json()).unwrap();
        let game = sample_game(0, false, true);
        let mapped = game.builder.build_mapped();
        let boot = |dir: &Path| {
            AddressingHost::boot(
                AddressingBoot {
                    mods_dir: dir,
                    build: GameBuildInfo::default(),
                    image: Some((&mapped, DEFAULT_IMAGE_BASE)),
                },
                Box::new(UnsupportedBackend),
            )
        };

        // Fresh install: only the table from the runtime zip.
        let (host, log) = boot(dir.path());
        assert!(
            log.iter().any(|l| l.contains("bundled with FableExt")),
            "{log:?}"
        );
        assert!(host.resolve_id("player.apply_damage").is_ok());
        let bundled_version = host.build_info()["table_version"].as_u64().unwrap();

        // A separately downloaded, newer table wins.
        let mut newer = IdTable::from_json(sample_table_json()).unwrap();
        newer.table_version = u32::try_from(bundled_version).unwrap() + 1;
        std::fs::write(bin.join(ID_TABLE_FILE), newer.to_json().unwrap()).unwrap();
        let (host, log) = boot(dir.path());
        assert!(
            log.iter().any(|l| l.contains("separately installed")),
            "{log:?}"
        );
        assert_eq!(
            host.build_info()["table_version"].as_u64(),
            Some(bundled_version + 1)
        );
    }

    fn field_mod(id: &str, requires: &[&str]) -> ResolvedMod {
        let manifest = serde_json::json!({
            "schema_version": 1,
            "mod_id": id,
            "name": id,
            "version": "1.0.0",
            "abi_version": format!("{}.{}", fablex_abi::FABLEX_ABI_MAJOR, fablex_abi::FABLEX_ABI_MINOR),
            "requires_ids": requires,
        });
        ResolvedMod {
            mod_id: id.to_owned(),
            priority: 0,
            manifest: fablex_scene::ModManifest::from_json_value(manifest, Some(id), None).unwrap(),
            mod_dir: None,
            real_path: None,
            source_mod_name: None,
        }
    }

    fn boot_mock(world: &fablex_addrlib::MockWorld, table: &IdTable) -> AddressingHost {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("_bin")).unwrap();
        std::fs::write(
            dir.path().join(ID_TABLE_RELATIVE_PATH),
            table.to_json().unwrap(),
        )
        .unwrap();
        let mapped = world.image_mapped();
        AddressingHost::boot(
            AddressingBoot {
                mods_dir: dir.path(),
                build: GameBuildInfo::default(),
                image: Some((&mapped, world.load_base())),
            },
            Box::new(UnsupportedBackend),
        )
        .0
    }

    #[test]
    fn field_ids_follow_the_build_and_gate_required_ids() {
        use fablex_addrlib::MockWorld;
        for shift in [0, 0x30] {
            let world = MockWorld::new(0, shift);
            let host = boot_mock(&world, &MockWorld::table());
            let f = host.field("character.health").unwrap();
            assert_eq!(f.offset, 0x130 + shift);
            assert_eq!(f.value_type, fablex_bridge_api::ValueType::F32);
            assert!(host
                .resolve_id("character.health")
                .unwrap_err()
                .contains("field offset"));
            assert!(host
                .field("character.apply_damage")
                .unwrap_err()
                .contains("not a field"));
            assert!(host.field("nope.nope").unwrap_err().contains("not defined"));
            let kept = host.filter_required_ids(vec![field_mod("cheats", &["character.health"])]);
            assert!(kept.disabled.is_empty(), "{:?}", kept.diagnostics);
        }

        // A build where the health signature no longer matches disables only the mod that needs it.
        let mut table = MockWorld::table();
        let sig =
            r#"{ "kind": "field_disp", "pattern": "11 22 33 44 55 66", "disp_at": 2, "size": 4 }"#;
        table.ids.get_mut("character.health").unwrap().signatures =
            vec![serde_json::from_str(sig).unwrap()];
        let host = boot_mock(&MockWorld::new(0, 0), &table);
        let out = host.filter_required_ids(vec![
            field_mod("cheats", &["character.health"]),
            field_mod("gold", &["player.gold"]),
        ]);
        assert_eq!(out.disabled, ["cheats"]);
        assert_eq!(out.kept.len(), 1);
        assert!(
            out.diagnostics[0].to_string().contains("FX-E304"),
            "{}",
            out.diagnostics[0]
        );
    }

    /// Serializes tests that swap the process-wide active host (`set_active`).
    static ACTIVE_HOST_LOCK: Mutex<()> = Mutex::new(());

    /// What a native plugin does at load, through the C ABI only: resolve a function ID
    /// and a field ID. The same compiled code runs against every build below.
    fn plugin_on_load() -> Result<(u64, u32), fablex_abi::FablexStatus> {
        use fablex_abi::{FablexStatus, FablexStr};
        let mut address = 0u64;
        let (mut offset, mut ty) = (0u32, 0u32);
        // SAFETY: valid strings and out-pointers for the duration of each call.
        let st = unsafe {
            ffi::host_resolve_id(
                core::ptr::null_mut(),
                FablexStr::from_str("era_plugin"),
                FablexStr::from_str("character.apply_damage"),
                &mut address,
            )
        };
        if st != FablexStatus::Ok {
            return Err(st);
        }
        // SAFETY: as above.
        let st = unsafe {
            ffi::host_resolve_field(
                core::ptr::null_mut(),
                FablexStr::from_str("era_plugin"),
                FablexStr::from_str("character.health"),
                &mut offset,
                &mut ty,
            )
        };
        if st != FablexStatus::Ok {
            return Err(st);
        }
        Ok((address, offset))
    }

    /// One native build across ID tables (issue #107): a plugin that only uses IDs keeps
    /// working on a later game build with a newer table, with no rebuild. The code moved
    /// and a struct grew between the two builds; the plugin's code is the same.
    #[test]
    fn one_plugin_build_works_across_builds_and_id_tables() {
        use fablex_addrlib::MockWorld;
        let _lock = ACTIVE_HOST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        let old_world = MockWorld::new(0, 0);
        let new_world = MockWorld::new(0x20, 0x30);
        let old_table = MockWorld::table();
        let mut new_table = MockWorld::table();
        new_table.table_version += 1;

        let mut seen = Vec::new();
        for (world, table) in [(&old_world, &old_table), (&new_world, &new_table)] {
            set_active(Some(Arc::new(boot_mock(world, table))));
            let got = plugin_on_load();
            set_active(None);
            let (address, offset) = got.expect("plugin resolves its IDs");
            // The address points at the real function on this build ...
            let rva = usize::try_from(address - world.load_base()).unwrap();
            assert_eq!(
                &world.image_mapped()[rva..rva + 5],
                &[0x48, 0x89, 0x6C, 0x24, 0x10],
                "apply_damage prologue"
            );
            // ... and the field offset is this build's.
            assert_eq!(offset, world.offsets.health);
            seen.push((address, offset));
        }
        assert_eq!(seen[1].0 - seen[0].0, 0x20, "function moved with the code");
        assert_eq!(seen[1].1 - seen[0].1, 0x30, "field moved with the struct");
    }

    /// An ID the new table no longer has fails only for the mods that require it; other
    /// mods, and plugins that do not use it, load as before.
    #[test]
    fn id_dropped_from_new_table_disables_only_its_mods() {
        use fablex_addrlib::MockWorld;
        let _lock = ACTIVE_HOST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        let world = MockWorld::new(0x20, 0x30);
        let mut table = MockWorld::table();
        table.table_version += 1;
        assert!(table.ids.remove("character.health").is_some());
        let host = Arc::new(boot_mock(&world, &table));

        let out = host.filter_required_ids(vec![
            field_mod("needs_health", &["character.health"]),
            field_mod("needs_gold", &["player.gold"]),
            field_mod("needs_nothing", &[]),
        ]);
        assert_eq!(out.disabled, ["needs_health"]);
        let kept: Vec<_> = out.kept.iter().map(|m| m.mod_id.as_str()).collect();
        assert_eq!(kept, ["needs_gold", "needs_nothing"]);
        assert!(out.diagnostics[0].to_string().contains("FX-E304"));
        assert!(out.diagnostics[0].to_string().contains("character.health"));

        // A plugin that calls resolve for the dropped ID gets a clean "not found", no crash.
        set_active(Some(Arc::clone(&host)));
        let got = plugin_on_load();
        set_active(None);
        assert_eq!(got, Err(fablex_abi::FablexStatus::ErrNotFound));
    }

    #[test]
    fn native_resolve_field_reports_offset_and_type() {
        let _lock = ACTIVE_HOST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use fablex_abi::{FablexStatus, FablexStr};
        let world = fablex_addrlib::MockWorld::new(0, 0x10);
        let host = Arc::new(boot_mock(&world, &fablex_addrlib::MockWorld::table()));
        set_active(Some(Arc::clone(&host)));
        let (mut off, mut ty) = (0u32, 0u32);
        let st = unsafe {
            ffi::host_resolve_field(
                core::ptr::null_mut(),
                FablexStr::from_str("m"),
                FablexStr::from_str("player.gold"),
                &mut off,
                &mut ty,
            )
        };
        let miss = unsafe {
            ffi::host_resolve_field(
                core::ptr::null_mut(),
                FablexStr::from_str("m"),
                FablexStr::from_str("character.apply_damage"),
                &mut off,
                core::ptr::null_mut(),
            )
        };
        set_active(None);
        assert_eq!(st, FablexStatus::Ok);
        assert_eq!(off, 0x1B0);
        assert_eq!(ty, fablex_abi::FABLEX_VALUE_I32);
        assert_eq!(miss, FablexStatus::ErrNotFound);
    }

    #[test]
    fn boot_without_table_or_image_leaves_everything_unresolved() {
        let dir = tempfile::tempdir().unwrap();
        let (host, log) = AddressingHost::boot(
            AddressingBoot {
                mods_dir: dir.path(),
                build: GameBuildInfo::default(),
                image: None,
            },
            Box::new(UnsupportedBackend),
        );
        assert_eq!(log.len(), 2, "{log:?}");
        assert!(host.resolution().is_none());
    }

    #[test]
    fn reserved_seam_target_refuses_native_and_script_hooks_with_conflict() {
        let _lock = ACTIVE_HOST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use fablex_abi::{FablexStatus, FablexStr};

        let world = fablex_addrlib::MockWorld::new(0, 0);
        let host = Arc::new(boot_mock(&world, &fablex_addrlib::MockWorld::table()));
        let target = host
            .reserve_seam_id("character.apply_damage", "combat.damage")
            .expect("character.apply_damage resolves in MockWorld");
        assert_eq!(host.reserved_seam(target).as_deref(), Some("combat.damage"));

        // Direct native hook returns HookError::Conflict naming the seam.
        let err = host
            .hook_native("bad_mod", target, 0xDEAD_BEEF)
            .expect_err("reserved seam target must refuse native hook");
        match &err {
            HookError::Conflict { target: t, owner } => {
                assert_eq!(*t, target);
                assert!(
                    owner.contains("combat.damage"),
                    "expected seam name in owner, got '{owner}'"
                );
            }
            other => panic!("expected HookError::Conflict, got {other:?}"),
        }

        // Scripted hook also returns HookError::Conflict naming the seam.
        let serr = host
            .hook_scripted("bad_lua", target, Arc::new(|args, orig| orig(args)))
            .expect_err("reserved seam target must refuse scripted hook");
        assert!(matches!(serr, HookError::Conflict { .. }), "{serr:?}");
        assert!(serr.to_string().contains("combat.damage"), "{serr}");

        // FFI `host_hook_install` returns ErrConflict.
        set_active(Some(Arc::clone(&host)));
        let mut orig: *const core::ffi::c_void = core::ptr::null();
        let mut handle = 0u64;
        let status = unsafe {
            ffi::host_hook_install(
                core::ptr::null_mut(),
                FablexStr::from_str("bad_native"),
                target,
                0xDEAD_BEEF as *const core::ffi::c_void,
                &mut orig,
                &mut handle,
            )
        };
        set_active(None);
        assert_eq!(status, FablexStatus::ErrConflict);

        // Unreserving clears the reservation cleanly.
        host.unreserve_seam_target(target);
        assert!(host.reserved_seam(target).is_none());
    }
}
