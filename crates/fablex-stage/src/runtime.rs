//! 10-step FableExt runtime bootstrap orchestrator, cache materializer, rollback,
//! and C ABI lifecycle exports (`fablex_bootstrap`, `fablex_tick`, `fablex_shutdown`, `fablex_is_bootstrapped`).

#![allow(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use fablex_abi::{FablexStatus, FABLEX_ABI_MAJOR, FABLEX_ABI_MINOR};
use fablex_bridge_api::{DomainId, EngineBridge, HookContext, HookPoint, OverrideSource, VPath};
use fablex_scene::data_doc::DataDocument;
use fablex_scene::{LoadOrderFile, SceneCheckOptions, TransactionLog};
use fablex_script::{ScriptHost, ScriptHostOptions};
use forzatech_bridge::{
    detect_safe_mode_from_env_and_args, gating_build_string, probe_current_process, BridgeConfig,
    BuildIdentity, ForzaTechBridge, FX_E310_CODE,
};
use tracing::{error, info, warn};

#[cfg(windows)]
use crate::crash_protocol::win_host::CrashWatchSession;
use crate::hot_reload::HotReloader;
use crate::isolation::{check_with_isolation, dependents_closure};
use crate::native_loader::{NativeHostContext, NativePluginManager};

static IS_BOOTSTRAPPED: AtomicBool = AtomicBool::new(false);
static RUNTIME_CELL: OnceLock<Mutex<Option<StageRuntime>>> = OnceLock::new();

fn runtime_lock() -> &'static Mutex<Option<StageRuntime>> {
    RUNTIME_CELL.get_or_init(|| Mutex::new(None))
}

/// Complete active runtime instance managed by `fablex_core.dll`.
pub struct StageRuntime {
    /// Active mods root directory.
    pub mods_dir: PathBuf,
    /// Active ForzaTech bridge (Win32 hooks, VFS, DX12 overlay, Recon).
    pub bridge: Arc<ForzaTechBridge>,
    /// Active Tier 2 Lua 5.4 script host.
    pub script_host: Arc<ScriptHost>,
    /// Active Tier 3 native C ABI plugin manager (wrapped in MSVC C SEH shim).
    pub native_plugins: NativePluginManager,
    /// USVFS-safe polling hot-reloader (`notify::PollWatcher`).
    pub hot_reloader: Option<HotReloader>,
    /// Transactional rollback handles committed during bootstrap.
    pub transaction_log: Option<TransactionLog>,
    #[cfg(windows)]
    crashwatch: Option<CrashWatchSession>,
}

impl std::fmt::Debug for StageRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StageRuntime")
            .field("mods_dir", &self.mods_dir)
            .field("native_plugins", &self.native_plugins.loaded_count())
            .finish_non_exhaustive()
    }
}

/// User-level `_config/fablex.toml` flags parsed during bootstrap.
#[derive(Debug, Clone, Default)]
pub struct FablexUserFlags {
    /// `ui.overlay_enabled` (defaults to `true`; `false` triggers safe-mode `FX-E310`).
    pub overlay_enabled: bool,
    /// `fablex.recon` (defaults to `false`).
    pub recon_enabled: bool,
    /// `dev.game_build_override`: pretend to be this game build for `game_build_range`
    /// checks (for testing mods against a future build). Not for players.
    pub game_build_override: Option<String>,
}

impl FablexUserFlags {
    /// Reads `<mods_dir>/_config/fablex.toml` merged with process env and CLI flags.
    #[must_use]
    pub fn load(mods_dir: &Path) -> Self {
        let mut overlay_enabled = !detect_safe_mode_from_env_and_args();
        let mut recon_enabled = std::env::var("FABLEX_RECON")
            .map(|v| v.trim() == "1" || v.trim().eq_ignore_ascii_case("true"))
            .unwrap_or(false);

        let mut game_build_override = None;
        let cfg_path = mods_dir.join("_config").join("fablex.toml");
        if let Ok(raw) = fs::read_to_string(&cfg_path) {
            if let Ok(val) = raw.parse::<toml::Value>() {
                if let Some(flag) = val
                    .get("ui")
                    .and_then(|t| t.get("overlay_enabled"))
                    .and_then(toml::Value::as_bool)
                {
                    overlay_enabled = overlay_enabled && flag;
                }
                if let Some(flag) = val
                    .get("fablex")
                    .and_then(|t| t.get("recon"))
                    .and_then(toml::Value::as_bool)
                {
                    recon_enabled = recon_enabled || flag;
                }
                game_build_override = val
                    .get("dev")
                    .and_then(|t| t.get("game_build_override"))
                    .and_then(toml::Value::as_str)
                    .map(str::to_owned);
            }
        }

        Self {
            overlay_enabled,
            recon_enabled,
            game_build_override,
        }
    }
}

/// Resolves `mods_dir` using `FABLEX_MODS_DIR`, `--mods-dir` CLI arg, or `<exe_dir>\FableExtMods`.
#[must_use]
pub fn resolve_mods_dir(explicit: Option<&Path>) -> PathBuf {
    if let Some(p) = explicit {
        return p.to_path_buf();
    }
    if let Some(env_val) = std::env::var_os("FABLEX_MODS_DIR") {
        if !env_val.is_empty() {
            return PathBuf::from(env_val);
        }
    }
    let mut next_is_mods = false;
    for arg in std::env::args_os() {
        if next_is_mods {
            return PathBuf::from(arg);
        }
        let lossy = arg.to_string_lossy();
        if lossy == "--mods-dir" {
            next_is_mods = true;
        } else if let Some(rest) = lossy.strip_prefix("--mods-dir=") {
            return PathBuf::from(rest);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.join("FableExtMods");
        }
    }
    PathBuf::from("FableExtMods")
}

/// Executes the full 10-step FableExt bootstrap pipeline for `mods_dir` cleanly.
///
/// Performs transactional rollback (`FX-E407`) if preflight validation, cache materialization,
/// or Tier 3 native plugin loading fails.
pub fn bootstrap_runtime_with_dir(explicit_mods_dir: Option<&Path>) -> Result<(), String> {
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .try_init();

    let mut slot = runtime_lock().lock().unwrap_or_else(|e| e.into_inner());
    if slot.is_some() {
        IS_BOOTSTRAPPED.store(true, Ordering::Release);
        return Ok(());
    }

    let mods_dir = resolve_mods_dir(explicit_mods_dir);
    let _ = fs::create_dir_all(mods_dir.join("_runtime").join("logs"));
    let _ = fs::create_dir_all(mods_dir.join("_runtime").join("cache"));
    let _ = fs::create_dir_all(mods_dir.join("_runtime").join("crash_reports"));

    let flags = FablexUserFlags::load(&mods_dir);
    let identity = probe_current_process(Some(&mods_dir.join("_runtime").join("cache")));
    log_build_identity(&mods_dir, &identity);
    let bridge_cfg = BridgeConfig {
        build_info: identity.info.clone(),
        overlay_enabled: flags.overlay_enabled,
        recon_enabled: flags.recon_enabled,
        vfs_hooks_enabled: true,
        dx12_hooks_enabled: true,
        mods_dir: Some(mods_dir.clone()),
    };

    let bridge = Arc::new(ForzaTechBridge::new(bridge_cfg));

    #[cfg(windows)]
    let crashwatch = CrashWatchSession::start(&mods_dir.join("_runtime").join("crash_reports"));

    // Log startup & safe-mode FX-E310 if disabled.
    if !flags.overlay_enabled {
        let log_line = serde_json::json!({
            "code": FX_E310_CODE,
            "level": "warn",
            "component": "fablex-stage",
            "message": "Safe mode active: DX12 ImGui overlay disabled"
        })
        .to_string();
        append_runtime_log(&mods_dir, &log_line);
        #[cfg(windows)]
        if let Some(ref cw) = crashwatch {
            cw.push_log(&log_line);
        }
    }

    let startup_log = serde_json::json!({
        "code": "FX-I001",
        "level": "info",
        "component": "fablex-stage",
        "mods_dir": mods_dir.to_string_lossy(),
    })
    .to_string();
    append_runtime_log(&mods_dir, &startup_log);
    #[cfg(windows)]
    if let Some(ref cw) = crashwatch {
        cw.push_log(&startup_log);
    }

    // Steps 1-3: Discovery, manifest/schema checks, load-order solver, VFS + patch dry-run.
    // A failing mod is disabled together with its dependents; the rest still boot.
    let mut tx = TransactionLog::new();
    let check_opts = SceneCheckOptions {
        available_domains: Some(domain_availability_map(&*bridge)),
        game_build: flags
            .game_build_override
            .clone()
            .or_else(|| gating_build_string(&identity.info)),
        ..SceneCheckOptions::default()
    };
    let isolated = check_with_isolation(&mods_dir, &check_opts);
    let outcome = &isolated.outcome;
    let mut disabled_mods: BTreeSet<String> = BTreeSet::new();
    for disabled in &isolated.disabled {
        disabled_mods.insert(disabled.mod_id.clone());
    }
    // Report every diagnostic seen across passes once: the disabled mods' own errors come from
    // the pass that disabled them, so log them through the per-mod FX-E407 lines below.
    for diag in &outcome.report.diagnostics {
        let line = serde_json::json!({
            "code": diag.code.as_str(),
            "level": diag.severity.to_string(),
            "component": "fablex-scene",
            "message": diag.what,
            "mods": diag.mods,
        })
        .to_string();
        append_runtime_log(&mods_dir, &line);
        #[cfg(windows)]
        if let Some(ref cw) = crashwatch {
            cw.push_log(&line);
        }
    }
    for disabled in &isolated.disabled {
        let line = mod_disabled_log_line(&disabled.mod_id, &disabled.codes, &disabled.reason);
        append_runtime_log(&mods_dir, &line);
        #[cfg(windows)]
        if let Some(ref cw) = crashwatch {
            cw.push_log(&line);
        }
    }

    // Step 4: Materialize patched cache files into `_runtime/cache/` and mount VFS overrides.
    if let Err(err) = materialize_cache_and_vfs(
        &mods_dir,
        &outcome.patched_documents,
        &outcome.vfs,
        &bridge,
        &mut tx,
    ) {
        let report = tx.rollback(err.clone(), outcome.report.load_order.clone());
        bridge.shutdown();
        return Err(format!(
            "FX-E407: cache/VFS mount failed ({err}); rolled back {} steps",
            report.reverted_steps.len()
        ));
    }

    // Step 5: Shared script host state (event bus, co-saves) used by both tiers.
    let cfg_override_dir = mods_dir.join("_config");
    let script_host = Arc::new(ScriptHost::new(ScriptHostOptions {
        engine_bridge: bridge.clone(),
        multiplexer: Arc::new(fablex_scene::CallbackMultiplexer::new()),
        cosave: Arc::new(Mutex::new(fablex_sdk::CoSaveStore::new())),
        config_override_dir: cfg_override_dir
            .is_dir()
            .then_some(cfg_override_dir.clone()),
    }));
    // Step 6: Load Tier 3 native plugins under the C SEH guard. Native plugins load before Lua
    // so a failing plugin disables its dependents before any of their scripts run.
    let mut merged_configs = BTreeMap::new();
    for resolved in &outcome.resolved_mods {
        let user_toml = mods_dir
            .join("_config")
            .join(format!("{}.toml", resolved.mod_id));
        if let Ok(raw) = fs::read_to_string(&user_toml) {
            merged_configs.insert(resolved.mod_id.clone(), raw);
        }
    }
    let mut native_plugins = NativePluginManager::new(NativeHostContext {
        event_bus: Arc::clone(script_host.event_bus()),
        cosave: Arc::clone(script_host.cosave()),
        merged_configs: Mutex::new(merged_configs),
        domain_available: domain_availability_array(&*bridge),
    });

    for resolved in &outcome.resolved_mods {
        if disabled_mods.contains(&resolved.mod_id) {
            continue;
        }
        if let (Some(ref mod_dir), Some(ref tiers)) = (&resolved.mod_dir, &resolved.manifest.tiers)
        {
            for rel_dll in &tiers.plugins {
                let dll_path = mod_dir.join(rel_dll.as_str());
                let init_log = serde_json::json!({
                    "code": "FX-I010",
                    "level": "info",
                    "component": "fablex-stage",
                    "mod_id": resolved.mod_id,
                    "plugin": dll_path.to_string_lossy(),
                })
                .to_string();
                append_runtime_log(&mods_dir, &init_log);
                #[cfg(windows)]
                if let Some(ref cw) = crashwatch {
                    cw.push_log(&init_log);
                }

                if let Err(err) = native_plugins.load_plugin(&resolved.mod_id, &dll_path) {
                    // Disable this mod and everything that requires it; keep the rest.
                    let closure = dependents_closure(&resolved.mod_id, &outcome.resolved_mods);
                    for id in &closure {
                        if !disabled_mods.insert(id.clone()) {
                            continue;
                        }
                        native_plugins.unload_mod(id);
                        let (codes, reason) = if id == &resolved.mod_id {
                            (
                                vec!["FX-E406".to_owned()],
                                format!("native plugin '{}' failed: {err}", dll_path.display()),
                            )
                        } else {
                            (
                                vec!["FX-E102".to_owned()],
                                format!("requires '{}', which was disabled", resolved.mod_id),
                            )
                        };
                        let line = mod_disabled_log_line(id, &codes, &reason);
                        append_runtime_log(&mods_dir, &line);
                        #[cfg(windows)]
                        if let Some(ref cw) = crashwatch {
                            cw.push_log(&line);
                        }
                    }
                    break;
                }
            }
        }
    }

    // Step 7: Boot Tier 2 Lua 5.4 VMs (with per-mod quarantine isolation) for enabled mods.
    let lua_mods: Vec<_> = outcome
        .resolved_mods
        .iter()
        .filter(|m| !disabled_mods.contains(&m.mod_id))
        .cloned()
        .collect();
    script_host.load_resolved_mods(&lua_mods, Some(&mut tx));
    let lua_diags = script_host.take_diagnostics();
    for diag in &lua_diags {
        let line = serde_json::json!({
            "code": diag.code.as_str(),
            "level": diag.severity.to_string(),
            "component": "fablex-script",
            "message": diag.what,
        })
        .to_string();
        append_runtime_log(&mods_dir, &line);
        #[cfg(windows)]
        if let Some(ref cw) = crashwatch {
            cw.push_log(&line);
        }
    }

    // Step 8: Start USVFS-safe PollWatcher hot-reloader (supporting `real_path`).
    let lo_file = load_order_if_present(&mods_dir);
    let resolved_dirs: Vec<(String, PathBuf)> = outcome
        .resolved_mods
        .iter()
        .filter(|m| !disabled_mods.contains(&m.mod_id))
        .filter_map(|m| m.mod_dir.as_ref().map(|d| (m.mod_id.clone(), d.clone())))
        .collect();
    let watch_roots = HotReloader::resolve_watch_roots(&mods_dir, lo_file.as_ref(), &resolved_dirs);
    let hot_reloader = HotReloader::start(&mods_dir, watch_roots).ok();

    // Step 9: Update CrashWatch shared memory snapshots.
    #[cfg(windows)]
    if let Some(ref cw) = crashwatch {
        let load_order_json = serde_json::to_string_pretty(&outcome.report.load_order)
            .unwrap_or_else(|_| "[]".to_string());
        let mod_graph_json = serde_json::to_string_pretty(
            &outcome
                .resolved_mods
                .iter()
                .map(|m| {
                    serde_json::json!({
                        "mod_id": m.mod_id,
                        "version": m.manifest.version,
                        "dependencies": m.manifest.dependencies,
                    })
                })
                .collect::<Vec<_>>(),
        )
        .unwrap_or_else(|_| "[]".to_string());
        let domains_json = serde_json::to_string(&domain_availability_map(&*bridge))
            .unwrap_or_else(|_| "{}".to_string());
        let env_json = serde_json::json!({
            "game_build": identity.info,
            "abi_major": FABLEX_ABI_MAJOR,
            "abi_minor": FABLEX_ABI_MINOR,
            "mods_dir": mods_dir.to_string_lossy(),
            "recon_enabled": flags.recon_enabled,
            "overlay_enabled": flags.overlay_enabled,
        })
        .to_string();
        cw.update_snapshots(&load_order_json, &mod_graph_json, &domains_json, &env_json);
    }
    let _ = (FABLEX_ABI_MAJOR, FABLEX_ABI_MINOR);

    // Step 10: Fire Tier 2 `on_init` lifecycle global hook and commit transaction.
    let _ = script_host.dispatch_lifecycle_global("on_init", None);

    if flags.recon_enabled {
        if let Err(err) = bridge.recon().write_report_json() {
            warn!("Failed writing recon_report.json during bootstrap: {err}");
        }
    }

    *slot = Some(StageRuntime {
        mods_dir,
        bridge,
        script_host,
        native_plugins,
        hot_reloader,
        transaction_log: Some(tx),
        #[cfg(windows)]
        crashwatch,
    });
    IS_BOOTSTRAPPED.store(true, Ordering::Release);
    info!("FableExt runtime bootstrapped successfully");
    Ok(())
}

/// Executes one runtime frame tick (`PollWatcher` hot-reload, Lua tick, and SEH-guarded native tick).
pub fn tick_runtime(dt_seconds: f32) -> FablexStatus {
    let mut slot = runtime_lock().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ref mut rt) = *slot else {
        return FablexStatus::ErrNotFound;
    };

    if let Some(ref mut reloader) = rt.hot_reloader {
        let events = reloader.process_reloads(&rt.script_host);
        for (mod_id, ok) in events {
            let line = serde_json::json!({
                "code": if ok { "FX-I020" } else { "FX-E401" },
                "level": if ok { "info" } else { "error" },
                "component": "fablex-hot-reload",
                "mod_id": mod_id,
                "reloaded": ok,
            })
            .to_string();
            append_runtime_log(&rt.mods_dir, &line);
            #[cfg(windows)]
            if let Some(ref cw) = rt.crashwatch {
                cw.push_log(&line);
            }
        }
    }

    let mut hook_ctx = HookContext::tick(dt_seconds);
    rt.script_host
        .dispatch_hook(&HookPoint::Tick, &mut hook_ctx);
    rt.bridge.dispatch_hook(HookPoint::Tick, &mut hook_ctx);
    let _ = rt
        .script_host
        .dispatch_lifecycle_global("on_tick", Some(f64::from(dt_seconds)));

    rt.native_plugins.tick_all(dt_seconds);
    FablexStatus::Ok
}

/// Shuts down the active FableExt runtime, unloading native plugins, Lua VMs, and bridge hooks cleanly.
pub fn shutdown_runtime() -> FablexStatus {
    IS_BOOTSTRAPPED.store(false, Ordering::Release);
    let mut slot = runtime_lock().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(mut rt) = slot.take() {
        let _ = rt
            .script_host
            .dispatch_lifecycle_global("on_shutdown", None);
        rt.native_plugins.unload_all();
        if let Some(tx) = rt.transaction_log.take() {
            let _ = tx.rollback("runtime shutdown cleanup", std::iter::empty::<String>());
        }
        rt.bridge.shutdown();
    }
    FablexStatus::Ok
}

/// Evaluates an expression/inspect call on the active `ScriptHost` (useful in tests & host checks).
#[must_use]
pub fn active_script_host() -> Option<Arc<ScriptHost>> {
    let slot = runtime_lock().lock().unwrap_or_else(|e| e.into_inner());
    slot.as_ref().map(|rt| Arc::clone(&rt.script_host))
}

/// Triggers an immediate poll cycle and reload check on the active [`HotReloader`].
pub fn poll_hot_reloads_now() -> Vec<(String, bool)> {
    let mut slot = runtime_lock().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ref mut rt) = *slot else {
        return Vec::new();
    };
    let host = Arc::clone(&rt.script_host);
    if let Some(ref mut reloader) = rt.hot_reloader {
        reloader.process_reloads(&host)
    } else {
        Vec::new()
    }
}

/// C ABI entry point called by `fablex-proxy` post-loader-lock bootstrap.
#[no_mangle]
pub extern "C" fn fablex_bootstrap() -> i32 {
    match bootstrap_runtime_with_dir(None) {
        Ok(()) => FablexStatus::Ok.as_i32(),
        Err(err) => {
            error!("{err}");
            FablexStatus::ErrInternal.as_i32()
        }
    }
}

/// C ABI per-frame tick hook (`dt_seconds` elapsed frame delta).
#[no_mangle]
pub extern "C" fn fablex_tick(dt_seconds: f32) -> i32 {
    tick_runtime(dt_seconds).as_i32()
}

/// C ABI graceful shutdown export.
#[no_mangle]
pub extern "C" fn fablex_shutdown() -> i32 {
    shutdown_runtime().as_i32()
}

/// C ABI predicate returning `1` when [`fablex_bootstrap`] has completed successfully, or `0` otherwise.
#[no_mangle]
pub extern "C" fn fablex_is_bootstrapped() -> i32 {
    i32::from(IS_BOOTSTRAPPED.load(Ordering::Acquire))
}

/// C ABI helper allowing host test binaries to pass an explicit UTF-8 `mods_dir` before rebooting.
///
/// # Safety
///
/// When `mods_dir_utf8` is non-null and `len > 0`, it must point to `len` valid UTF-8 bytes.
#[no_mangle]
pub unsafe extern "C" fn fablex_bootstrap_with_mods_dir(
    mods_dir_utf8: *const u8,
    len: usize,
) -> i32 {
    let path_opt = if mods_dir_utf8.is_null() || len == 0 {
        None
    } else {
        // SAFETY: Caller supplies valid readable UTF-8 slice of length `len`.
        let slice = unsafe { core::slice::from_raw_parts(mods_dir_utf8, len) };
        std::str::from_utf8(slice).ok().map(PathBuf::from)
    };
    match bootstrap_runtime_with_dir(path_opt.as_deref()) {
        Ok(()) => FablexStatus::Ok.as_i32(),
        Err(err) => {
            error!("{err}");
            FablexStatus::ErrInternal.as_i32()
        }
    }
}

fn materialize_cache_and_vfs(
    mods_dir: &Path,
    patched_docs: &BTreeMap<VPath, DataDocument>,
    vfs: &fablex_scene::VfsRegistry,
    bridge: &Arc<ForzaTechBridge>,
    tx: &mut TransactionLog,
) -> Result<(), String> {
    let cache_dir = mods_dir.join("_runtime").join("cache");
    fs::create_dir_all(&cache_dir).map_err(|e| format!("create cache dir: {e}"))?;

    for (vpath, doc) in patched_docs {
        let rel = vpath.as_str().trim_start_matches('/');
        let out_file = cache_dir.join(rel);
        if let Some(parent) = out_file.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create cache parent: {e}"))?;
        }
        let serialized = serde_json::to_string_pretty(doc)
            .map_err(|e| format!("serialize patched doc '{vpath}': {e}"))?;
        fs::write(&out_file, serialized.as_bytes())
            .map_err(|e| format!("write cache file {}: {e}", out_file.display()))?;
        tx.record_cache_file(out_file.clone());

        let handle = bridge
            .mount_virtual_override(vpath, OverrideSource::FilePath(out_file))
            .map_err(|e| format!("mount patched '{vpath}': {e}"))?;
        tx.record_bridge_override(bridge.clone(), handle, vpath.to_string());
    }

    for layer in vfs.active_overrides() {
        let handle = bridge
            .mount_virtual_override(&layer.vpath, layer.source.clone())
            .map_err(|e| format!("mount VFS layer '{}': {e}", layer.vpath))?;
        tx.record_bridge_override(bridge.clone(), handle, layer.vpath.to_string());
    }

    let manifest_cache = cache_dir.join("cache_index.json");
    let index_json = serde_json::json!({
        "patched_targets": patched_docs.keys().map(|v| v.as_str()).collect::<Vec<_>>(),
        "vfs_layers": vfs.active_overrides().len(),
    })
    .to_string();
    fs::write(&manifest_cache, index_json)
        .map_err(|e| format!("write cache index {}: {e}", manifest_cache.display()))?;
    tx.record_cache_file(manifest_cache);
    Ok(())
}

/// Logs the probed game build (`FX-I002`), or `FX-W002` when nothing identified it, in which
/// case `game_build_range` checks are skipped.
fn log_build_identity(mods_dir: &Path, identity: &BuildIdentity) {
    let line = if identity.is_unknown() {
        serde_json::json!({
            "code": "FX-W002",
            "level": "warn",
            "component": "fablex-stage",
            "message": "Could not identify the game build; game_build_range checks are skipped",
            "exe_path": identity.exe_path,
        })
    } else {
        serde_json::json!({
            "code": "FX-I002",
            "level": "info",
            "component": "fablex-stage",
            "message": "Game build identified",
            "exe_path": identity.exe_path,
            "exe_version": identity.info.exe_version,
            "exe_sha256": identity.info.exe_sha256,
            "steam_app_id": identity.info.steam_app_id,
            "steam_build_id": identity.info.steam_build_id,
            "appmanifest": identity.appmanifest,
            "hash_from_cache": identity.hash_from_cache,
        })
    };
    append_runtime_log(mods_dir, &line.to_string());
}

/// `FX-E407` line for one mod disabled for this session (its dependents get their own line).
fn mod_disabled_log_line(mod_id: &str, codes: &[String], reason: &str) -> String {
    serde_json::json!({
        "code": "FX-E407",
        "level": "warn",
        "component": "fablex-stage",
        "message": format!("Mod '{mod_id}' disabled for this session: {reason}"),
        "mod_id": mod_id,
        "disabled": true,
        "cause_codes": codes,
    })
    .to_string()
}

fn load_order_if_present(mods_dir: &Path) -> Option<LoadOrderFile> {
    let candidate = mods_dir.join("fablex_load_order.json");
    if candidate.is_file() {
        LoadOrderFile::from_file(&candidate).ok()
    } else {
        None
    }
}

fn domain_availability_map(bridge: &dyn EngineBridge) -> BTreeMap<DomainId, bool> {
    let mut map = BTreeMap::new();
    let rpg = bridge.query_rpg_domain();
    for dom in DomainId::ALL {
        let avail = rpg.is_some_and(|r| r.is_domain_available(dom));
        map.insert(dom, avail);
    }
    map
}

/// `[Character, Ui, Economy, NpcSocial, Combat, World]` availability for the native host.
fn domain_availability_array(bridge: &dyn EngineBridge) -> [bool; 6] {
    let map = domain_availability_map(bridge);
    [
        DomainId::Character,
        DomainId::Ui,
        DomainId::Economy,
        DomainId::NpcSocial,
        DomainId::Combat,
        DomainId::World,
    ]
    .map(|d| map.get(&d).copied().unwrap_or(false))
}

fn append_runtime_log(mods_dir: &Path, json_line: &str) {
    let logs_dir = mods_dir.join("_runtime").join("logs");
    if fs::create_dir_all(&logs_dir).is_err() {
        return;
    }
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(logs_dir.join("fablex.jsonl"))
    {
        let _ = writeln!(f, "{json_line}");
    }
    warn_if_needed(json_line);
}

fn warn_if_needed(json_line: &str) {
    if json_line.contains(FX_E310_CODE) {
        warn!("{json_line}");
    }
}
