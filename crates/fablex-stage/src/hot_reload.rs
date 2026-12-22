//! USVFS-safe polling hot-reloader using `notify::PollWatcher`.
//!
//! Developer feature: the runtime only starts it with `[dev] hot_reload = true` in
//! `_config/fablex.toml`. It watches each mod's `scripts/` folder, its
//! `config.defaults.toml`, and the top level of `_config/`, never whole mod folders (which
//! can hold gigabytes of assets).
//!
//! Avoids Windows `ReadDirectoryChangesW` OS kernel watchers so MO2 USVFS-virtualized
//! workspaces reload cleanly by watching `real_path` (from `fablex_load_order.json`)
//! when available, falling back to the staged mod directory and `_config/`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fablex_scene::LoadOrderFile;
use fablex_script::{ModVmStatus, ScriptHost};
use notify::{Config, Event, PollWatcher, RecursiveMode, Watcher};
use tracing::{info, warn};

/// Default quiet-window settle delay applied by [`HotReloader::process_reloads`] so rapid
/// multi-step editor save operations (truncate + write + rename) do not trigger false
/// mid-write syntax errors.
pub const HOT_RELOAD_DEBOUNCE: Duration = Duration::from_millis(150);

/// Mapping between a loaded mod ID and its effective watch root (`real_path` or staged dir).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchedModRoot {
    /// Mod identifier.
    pub mod_id: String,
    /// Directory watched by `PollWatcher` (`real_path` when supplied by MO2 load order).
    pub watch_root: PathBuf,
}

/// Which categories of files changed for a single mod since the last reload flush.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DirtyKinds {
    /// One or more `scripts/**/*.lua` files changed (requires full atomic Lua VM reload).
    pub script: bool,
    /// `config.defaults.toml` or `_config/<mod_id>.toml` changed (in-place config reload).
    pub config: bool,
    /// `config.ui.toml` changed (in-place settings UI refresh).
    pub config_ui: bool,
    /// `patches/*.json` or `character/*.json` changed (emits structured dev data-changed event).
    pub data: bool,
}

impl DirtyKinds {
    fn merge(&mut self, other: Self) {
        self.script |= other.script;
        self.config |= other.config;
        self.config_ui |= other.config_ui;
        self.data |= other.data;
    }
}

/// Kind of hot-reload action executed by [`HotReloader::process_reloads_detailed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReloadOutcomeKind {
    /// Full atomic Lua VM reload (`scripts/**/*.lua`).
    Script,
    /// In-place config reload preserving Lua VM state (`_config/<mod_id>.toml`, `config.defaults.toml`).
    Config,
    /// In-place `config.ui.toml` refresh preserving Lua VM state.
    ConfigUi,
    /// Notification that static `patches/*.json` or `character/*.json` files changed on disk.
    DataNotice,
}

/// Which version of a mod's scripts runs after a hot-reload action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunningVersion {
    /// What is on disk now.
    Current,
    /// The one from before: the new files never replaced it.
    Previous,
    /// None. The new version replaced the old one, then failed and was stopped.
    None,
}

impl RunningVersion {
    /// Stable name for logs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Previous => "previous",
            Self::None => "none",
        }
    }

    /// Reads it from the host after a failed reload.
    fn after_failure(host: &ScriptHost, mod_id: &str) -> Self {
        match host.mod_status(mod_id) {
            Some(ModVmStatus::Active | ModVmStatus::Suspended) => Self::Previous,
            Some(ModVmStatus::Quarantined) | None => Self::None,
        }
    }
}

/// Detailed result of one hot-reload action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReloadEvent {
    /// Mod identifier.
    pub mod_id: String,
    /// Kind of reload performed.
    pub kind: ReloadOutcomeKind,
    /// Whether the action succeeded.
    pub ok: bool,
    /// Which version of the mod's scripts runs now.
    pub running: RunningVersion,
    /// Human-readable status summary.
    pub detail: String,
}

/// USVFS-safe polling watcher monitoring Lua scripts, configs, `config.ui.toml`, patches, and
/// character JSON files.
pub struct HotReloader {
    watcher: PollWatcher,
    dirty_mods: Arc<Mutex<BTreeMap<String, (Instant, DirtyKinds)>>>,
    watched_roots: Vec<WatchedModRoot>,
    mods_dir: PathBuf,
}

impl std::fmt::Debug for HotReloader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HotReloader")
            .field("watched_roots", &self.watched_roots.len())
            .finish_non_exhaustive()
    }
}

impl HotReloader {
    /// Builds [`WatchedModRoot`] targets preferring `real_path` from `fablex_load_order.json`.
    #[must_use]
    pub fn resolve_watch_roots(
        mods_dir: &Path,
        load_order: Option<&LoadOrderFile>,
        resolved_dirs: &[(String, PathBuf)],
    ) -> Vec<WatchedModRoot> {
        let mut real_path_by_id: BTreeMap<String, PathBuf> = BTreeMap::new();
        if let Some(lo) = load_order {
            for entry in &lo.mods {
                if let Some(ref raw_real_path) = entry.real_path {
                    let candidate = PathBuf::from(raw_real_path);
                    if candidate.is_dir() {
                        real_path_by_id.insert(entry.mod_id.clone(), candidate);
                    }
                }
            }
        }

        let mut out = Vec::with_capacity(resolved_dirs.len());
        for (mod_id, staged_dir) in resolved_dirs {
            let root = real_path_by_id.get(mod_id).cloned().unwrap_or_else(|| {
                let direct = mods_dir.join(mod_id);
                if staged_dir.is_dir() {
                    staged_dir.clone()
                } else {
                    direct
                }
            });
            out.push(WatchedModRoot {
                mod_id: mod_id.clone(),
                watch_root: root,
            });
        }
        out
    }

    /// Starts [`PollWatcher`] with a 200ms poll interval and content-compare hashing.
    pub fn start(mods_dir: &Path, watched_roots: Vec<WatchedModRoot>) -> notify::Result<Self> {
        let dirty_mods: Arc<Mutex<BTreeMap<String, (Instant, DirtyKinds)>>> =
            Arc::new(Mutex::new(BTreeMap::new()));
        let dirty_ref = Arc::clone(&dirty_mods);
        let mapping: Vec<(String, String)> = watched_roots
            .iter()
            .map(|r| (normalize_path_key(&r.watch_root), r.mod_id.clone()))
            .collect();
        let config_dir = mods_dir.join("_config");
        let config_key = normalize_path_key(&config_dir);

        let poll_cfg = Config::default()
            .with_poll_interval(Duration::from_millis(200))
            .with_compare_contents(true);

        let mut watcher = PollWatcher::new(
            move |res: notify::Result<Event>| {
                let Ok(event) = res else {
                    return;
                };
                let now = Instant::now();
                for path in &event.paths {
                    let ext = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|s| s.to_ascii_lowercase());
                    let is_relevant = matches!(ext.as_deref(), Some("lua" | "toml" | "json"));
                    if !is_relevant {
                        continue;
                    }
                    let norm = normalize_path_key(path);
                    let mut guard = dirty_ref.lock().unwrap_or_else(|e| e.into_inner());
                    if norm.starts_with(&config_key) && ext.as_deref() == Some("toml") {
                        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                            let id = stem.to_ascii_lowercase();
                            if id != "fablex" && id != "disabled_mods" {
                                let entry = guard.entry(id).or_insert((now, DirtyKinds::default()));
                                entry.0 = now;
                                entry.1.config = true;
                            }
                        }
                        continue;
                    }
                    let fname = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(|s| s.to_ascii_lowercase());
                    for (root_key, mod_id) in &mapping {
                        if !norm.starts_with(root_key) {
                            continue;
                        }
                        let kind = match ext.as_deref() {
                            Some("lua") => DirtyKinds {
                                script: true,
                                ..Default::default()
                            },
                            Some("toml") if fname.as_deref() == Some("config.ui.toml") => {
                                DirtyKinds {
                                    config_ui: true,
                                    ..Default::default()
                                }
                            }
                            Some("toml") => DirtyKinds {
                                config: true,
                                ..Default::default()
                            },
                            Some("json")
                                if norm.contains("\\patches\\")
                                    || norm.contains("\\character\\") =>
                            {
                                DirtyKinds {
                                    data: true,
                                    ..Default::default()
                                }
                            }
                            _ => continue,
                        };
                        let entry = guard
                            .entry(mod_id.clone())
                            .or_insert((now, DirtyKinds::default()));
                        entry.0 = now;
                        entry.1.merge(kind);
                    }
                }
            },
            poll_cfg,
        )?;

        for item in &watched_roots {
            let scripts_dir = item.watch_root.join("scripts");
            if scripts_dir.is_dir() {
                let _ = watcher.watch(&scripts_dir, RecursiveMode::Recursive);
            }
            let defaults = item.watch_root.join("config.defaults.toml");
            if defaults.is_file() {
                let _ = watcher.watch(&defaults, RecursiveMode::NonRecursive);
            }
            let config_ui = item.watch_root.join("config.ui.toml");
            if config_ui.is_file() {
                let _ = watcher.watch(&config_ui, RecursiveMode::NonRecursive);
            }
            let patches_dir = item.watch_root.join("patches");
            if patches_dir.is_dir() {
                let _ = watcher.watch(&patches_dir, RecursiveMode::NonRecursive);
            }
            let char_dir = item.watch_root.join("character");
            if char_dir.is_dir() {
                let _ = watcher.watch(&char_dir, RecursiveMode::NonRecursive);
            }
        }
        if config_dir.is_dir() {
            let _ = watcher.watch(&config_dir, RecursiveMode::NonRecursive);
        }

        Ok(Self {
            watcher,
            dirty_mods,
            watched_roots,
            mods_dir: mods_dir.to_path_buf(),
        })
    }

    /// Manually triggers one synchronous poll cycle and waits for events to be recorded.
    pub fn poll_now(&mut self) {
        let _ = self.watcher.poll_blocking();
    }

    /// Returns the currently tracked [`WatchedModRoot`] list.
    #[must_use]
    pub fn watched_roots(&self) -> &[WatchedModRoot] {
        &self.watched_roots
    }

    /// Marks `mod_id` script-dirty manually (e.g., programmatic reload test), resetting its settle timer.
    pub fn mark_dirty(&self, mod_id: &str) {
        self.mark_dirty_kind(
            mod_id,
            DirtyKinds {
                script: true,
                ..Default::default()
            },
        );
    }

    /// Marks `mod_id` dirty with specific [`DirtyKinds`], resetting its settle timer.
    pub fn mark_dirty_kind(&self, mod_id: &str, kinds: DirtyKinds) {
        let now = Instant::now();
        let mut guard = self.dirty_mods.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard
            .entry(mod_id.to_string())
            .or_insert((now, DirtyKinds::default()));
        entry.0 = now;
        entry.1.merge(kinds);
    }

    /// Drains all dirty mod identifiers discovered since the last drain immediately (ignoring
    /// the settle window).
    #[must_use]
    pub fn drain_dirty_mods(&self) -> Vec<String> {
        self.drain_dirty_entries()
            .into_iter()
            .map(|(id, _)| id)
            .collect()
    }

    /// Drains all dirty `(mod_id, DirtyKinds)` entries immediately.
    #[must_use]
    pub fn drain_dirty_entries(&self) -> Vec<(String, DirtyKinds)> {
        let mut guard = self.dirty_mods.lock().unwrap_or_else(|e| e.into_inner());
        let list: Vec<(String, DirtyKinds)> =
            guard.iter().map(|(id, (_, k))| (id.clone(), *k)).collect();
        guard.clear();
        list
    }

    /// Drains only dirty mod identifiers whose last file-change timestamp has been quiet for
    /// at least `quiet_window`, keeping actively-written files queued until settled.
    #[must_use]
    pub fn drain_settled_dirty_mods(&self, quiet_window: Duration) -> Vec<String> {
        self.drain_settled_dirty_entries(quiet_window)
            .into_iter()
            .map(|(id, _)| id)
            .collect()
    }

    /// Drains settled `(mod_id, DirtyKinds)` entries quiet for at least `quiet_window`.
    #[must_use]
    pub fn drain_settled_dirty_entries(&self, quiet_window: Duration) -> Vec<(String, DirtyKinds)> {
        let now = Instant::now();
        let mut guard = self.dirty_mods.lock().unwrap_or_else(|e| e.into_inner());
        let settled: Vec<(String, DirtyKinds)> = guard
            .iter()
            .filter(|(_, (ts, _))| now.saturating_duration_since(*ts) >= quiet_window)
            .map(|(id, (_, k))| (id.clone(), *k))
            .collect();
        for (id, _) in &settled {
            guard.remove(id);
        }
        settled
    }

    /// Polls once synchronously, then reloads every modified mod immediately (tests and tools).
    pub fn process_reloads_now(&mut self, script_host: &ScriptHost) -> Vec<(String, bool)> {
        self.process_reloads_now_detailed(script_host, None)
            .into_iter()
            .map(|ev| (ev.mod_id, ev.ok))
            .collect()
    }

    /// Polls once synchronously and applies smart reloads (in-place config vs full script VM reload).
    pub fn process_reloads_now_detailed(
        &mut self,
        script_host: &ScriptHost,
        native_configs: Option<&Arc<Mutex<BTreeMap<String, String>>>>,
    ) -> Vec<ReloadEvent> {
        self.poll_now();
        let dirty = self.drain_dirty_entries();
        self.apply_dirty_entries(dirty, script_host, native_configs)
    }

    /// Reloads mods the background poller marked dirty once they have settled for
    /// [`HOT_RELOAD_DEBOUNCE`] (150 ms). Cheap when nothing changed, so it is safe to call
    /// every frame (it never scans the disk itself).
    pub fn process_reloads(&mut self, script_host: &ScriptHost) -> Vec<(String, bool)> {
        self.process_reloads_detailed(script_host, None)
            .into_iter()
            .map(|ev| (ev.mod_id, ev.ok))
            .collect()
    }

    /// Detailed variant of [`Self::process_reloads`] that reloads config files in place without
    /// tearing down Lua VMs, updates live native plugin configs, and emits dev data-change notices.
    pub fn process_reloads_detailed(
        &mut self,
        script_host: &ScriptHost,
        native_configs: Option<&Arc<Mutex<BTreeMap<String, String>>>>,
    ) -> Vec<ReloadEvent> {
        let dirty = self.drain_settled_dirty_entries(HOT_RELOAD_DEBOUNCE);
        self.apply_dirty_entries(dirty, script_host, native_configs)
    }

    fn refresh_native_config(
        &self,
        mod_id: &str,
        native_configs: Option<&Arc<Mutex<BTreeMap<String, String>>>>,
    ) {
        let Some(shared) = native_configs else {
            return;
        };
        let mod_dir = self
            .watched_roots
            .iter()
            .find(|r| r.mod_id == mod_id)
            .map(|r| r.watch_root.clone())
            .unwrap_or_else(|| self.mods_dir.join(mod_id));
        let override_dir = self.mods_dir.join("_config");
        if let Some(merged) =
            crate::native_loader::merged_config_toml(Some(&mod_dir), &override_dir, mod_id)
        {
            shared
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(mod_id.to_owned(), merged);
        }
    }

    fn apply_dirty_entries(
        &self,
        dirty: Vec<(String, DirtyKinds)>,
        script_host: &ScriptHost,
        native_configs: Option<&Arc<Mutex<BTreeMap<String, String>>>>,
    ) -> Vec<ReloadEvent> {
        let mut results = Vec::with_capacity(dirty.len());
        for (mod_id, kinds) in dirty {
            if kinds.script {
                if kinds.config {
                    self.refresh_native_config(&mod_id, native_configs);
                }
                match script_host.reload_mod(&mod_id) {
                    Ok(()) => {
                        info!(mod_id = %mod_id, "Hot-reloaded Lua VM atomically");
                        results.push(ReloadEvent {
                            detail: format!("Hot-reloaded Lua scripts for '{mod_id}'"),
                            running: RunningVersion::Current,
                            mod_id: mod_id.clone(),
                            kind: ReloadOutcomeKind::Script,
                            ok: true,
                        });
                    }
                    Err(diag) => {
                        warn!(
                            mod_id = %mod_id,
                            code = %diag.code,
                            "Hot reload failed: {} {}",
                            diag.what,
                            diag.why
                        );
                        let running = RunningVersion::after_failure(script_host, &mod_id);
                        results.push(ReloadEvent {
                            detail: if running == RunningVersion::Previous {
                                format!(
                                    "Hot-reload failed for '{mod_id}'; the previous version is still running"
                                )
                            } else {
                                format!(
                                    "Hot-reload failed for '{mod_id}'; the new version was stopped by an error, so none of this mod's scripts run until you fix and save it"
                                )
                            },
                            running,
                            mod_id: mod_id.clone(),
                            kind: ReloadOutcomeKind::Script,
                            ok: false,
                        });
                    }
                }
            } else if kinds.config {
                self.refresh_native_config(&mod_id, native_configs);
                match script_host.reload_mod_config(&mod_id) {
                    Ok(changed) => {
                        info!(
                            mod_id = %mod_id,
                            changed,
                            "Hot-reloaded mod config in place (VM preserved)"
                        );
                        results.push(ReloadEvent {
                            detail: format!(
                                "Hot-reloaded config for '{mod_id}' in place ({changed} key(s) changed)"
                            ),
                            running: RunningVersion::Current,
                            mod_id: mod_id.clone(),
                            kind: ReloadOutcomeKind::Config,
                            ok: true,
                        });
                    }
                    Err(diag) => {
                        warn!(
                            mod_id = %mod_id,
                            code = %diag.code,
                            "Config hot reload failed: {} {}",
                            diag.what,
                            diag.why
                        );
                        results.push(ReloadEvent {
                            detail: format!(
                                "Config hot-reload failed for '{mod_id}': {}",
                                diag.why
                            ),
                            running: RunningVersion::after_failure(script_host, &mod_id),
                            mod_id: mod_id.clone(),
                            kind: ReloadOutcomeKind::Config,
                            ok: false,
                        });
                    }
                }
            } else if kinds.config_ui && script_host.reload_mod_config_ui(&mod_id) {
                info!(mod_id = %mod_id, "Hot-reloaded config.ui.toml in place");
                results.push(ReloadEvent {
                    detail: format!("Refreshed settings UI schema for '{mod_id}'"),
                    running: RunningVersion::Current,
                    mod_id: mod_id.clone(),
                    kind: ReloadOutcomeKind::ConfigUi,
                    ok: true,
                });
            }

            if kinds.data {
                let payload = serde_json::json!({
                    "mod_id": mod_id,
                    "scope": "data",
                });
                let _ = script_host
                    .event_bus()
                    .emit("fablex.dev.data_changed", &payload);
                info!(
                    mod_id = %mod_id,
                    "Detected patch/character JSON change on disk (restart required to re-mount static data)"
                );
                results.push(ReloadEvent {
                    detail: format!(
                        "Static patch/character files changed for '{mod_id}'; restart to re-mount Stage 0 data"
                    ),
                    running: RunningVersion::Current,
                    mod_id,
                    kind: ReloadOutcomeKind::DataNotice,
                    ok: true,
                });
            }
        }
        results
    }
}

fn normalize_path_key(path: &Path) -> String {
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    abs.to_string_lossy()
        .replace('/', "\\")
        .strip_prefix(r"\\?\")
        .unwrap_or(&abs.to_string_lossy().replace('/', "\\"))
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debounce_waits_for_quiet_window_while_immediate_drain_flushes() {
        let dir = tempfile::tempdir().unwrap();
        let reloader = HotReloader::start(dir.path(), Vec::new()).unwrap();

        reloader.mark_dirty("quick_edit");
        assert!(
            reloader
                .drain_settled_dirty_mods(HOT_RELOAD_DEBOUNCE)
                .is_empty(),
            "freshly edited mod must wait for the 150ms quiet window"
        );
        // Zero quiet window / drain_dirty_mods still flushes immediately for synchronous callers.
        assert_eq!(
            reloader.drain_settled_dirty_mods(Duration::ZERO),
            vec!["quick_edit".to_owned()]
        );

        reloader.mark_dirty("settled_edit");
        std::thread::sleep(HOT_RELOAD_DEBOUNCE + Duration::from_millis(20));
        assert_eq!(
            reloader.drain_settled_dirty_mods(HOT_RELOAD_DEBOUNCE),
            vec!["settled_edit".to_owned()]
        );
    }

    /// The three outcomes of a script reload, and one heartbeat after a fix (`#334`).
    #[test]
    fn a_failed_reload_says_which_version_runs_and_a_fix_restores_one_heartbeat() {
        let dir = tempfile::tempdir().unwrap();
        let mods_dir = dir.path();
        let mod_dir = mods_dir.join("beat");
        std::fs::create_dir_all(mod_dir.join("scripts")).unwrap();
        std::fs::write(
            mod_dir.join("manifest.json"),
            r#"{"schema_version":1,"mod_id":"beat","name":"Beat","version":"1.0.0","tiers":{"scripts":["scripts/main.lua"]}}"#,
        )
        .unwrap();
        let main = mod_dir.join("scripts/main.lua");
        let beat =
            |rev: u32| format!("fablex.every(1, function() fablex.log.info(\"beat {rev}\") end)\n");
        std::fs::write(&main, beat(1)).unwrap();

        let host = ScriptHost::new(fablex_script::ScriptHostOptions {
            engine_bridge: Arc::new(fablex_bridge_api::MockEngineBridge::new()),
            multiplexer: Arc::new(fablex_scene::CallbackMultiplexer::new()),
            cosave: Arc::new(Mutex::new(fablex_sdk::CoSaveStore::new())),
            config_override_dir: None,
        });
        let manifest =
            fablex_scene::ModManifest::from_file(&mod_dir.join("manifest.json"), None).unwrap();
        host.load_resolved_mods(
            &[fablex_scene::ResolvedMod {
                mod_id: "beat".to_owned(),
                manifest,
                priority: 0,
                mod_dir: Some(mod_dir.clone()),
                real_path: None,
                source_mod_name: None,
            }],
            None,
        );
        let mut reloader = HotReloader::start(mods_dir, Vec::new()).unwrap();
        let mut reload = |source: &str| {
            std::fs::write(&main, source).unwrap();
            reloader.mark_dirty("beat");
            let mut events = reloader.process_reloads_now_detailed(&host, None);
            assert_eq!(events.len(), 1);
            events.remove(0)
        };
        // Two and a half seconds of game time: two beats of a one-second timer.
        let beats = || {
            let (_, from) = host.logs_since(usize::MAX - 1);
            for _ in 0..25 {
                let _ = host.run_frame(0.1);
            }
            let (lines, _) = host.logs_since(from);
            lines.into_iter().map(|l| l.message).collect::<Vec<_>>()
        };
        assert_eq!(beats(), ["beat 1", "beat 1"]);

        let ev = reload("fablex.every(1, function( end\n");
        assert!(!ev.ok);
        assert_eq!(ev.running, RunningVersion::Previous);
        assert!(ev.detail.contains("still running"), "{}", ev.detail);
        assert!(beats().iter().all(|b| b == "beat 1"));

        let ev = reload(&format!("{}error(\"boom\")\n", beat(2)));
        assert!(!ev.ok);
        assert_eq!(ev.running, RunningVersion::None);
        assert!(!ev.detail.contains("still running"), "{}", ev.detail);
        assert!(beats().is_empty(), "no old or half-started heartbeat");

        // A typo while nothing runs must not claim an earlier version is alive.
        let ev = reload("local x = = 1\n");
        assert_eq!(ev.running, RunningVersion::None);
        assert!(!host
            .diagnostics()
            .last()
            .is_some_and(|d| d.why.contains("still running")));

        let ev = reload(&beat(3));
        assert!(ev.ok, "{}", ev.detail);
        assert_eq!(ev.running, RunningVersion::Current);
        assert_eq!(beats(), ["beat 3", "beat 3"]);
    }

    #[test]
    fn config_only_edit_reloads_in_place_without_tearing_down_lua_vm() {
        let dir = tempfile::tempdir().unwrap();
        let mods_dir = dir.path();
        let mod_dir = mods_dir.join("cfg_hot");
        std::fs::create_dir_all(mod_dir.join("scripts")).unwrap();
        std::fs::create_dir_all(mods_dir.join("_config")).unwrap();
        std::fs::write(
            mod_dir.join("manifest.json"),
            r#"{"schema_version":1,"mod_id":"cfg_hot","name":"Cfg Hot","version":"1.0.0","tiers":{"scripts":["scripts/main.lua"]}}"#,
        )
        .unwrap();
        std::fs::write(mod_dir.join("config.defaults.toml"), "rate = 1\n").unwrap();
        std::fs::write(
            mod_dir.join("scripts/main.lua"),
            r#"
vm_gen = (vm_gen or 0) + 1
changes = 0
last_rate = fablex.config.get("rate")
fablex.config.on_change("rate", function(k, v)
  changes = changes + 1
  last_rate = v
end)
function on_tick()
  fablex.log.info("gen=" .. tostring(vm_gen) .. " rate=" .. tostring(last_rate) .. " changes=" .. tostring(changes))
end
"#,
        )
        .unwrap();

        let bridge = Arc::new(fablex_bridge_api::MockEngineBridge::new());
        let host = ScriptHost::new(fablex_script::ScriptHostOptions {
            engine_bridge: bridge,
            multiplexer: Arc::new(fablex_scene::CallbackMultiplexer::new()),
            cosave: Arc::new(Mutex::new(fablex_sdk::CoSaveStore::new())),
            config_override_dir: Some(mods_dir.join("_config")),
        });
        let manifest =
            fablex_scene::ModManifest::from_file(&mod_dir.join("manifest.json"), None).unwrap();
        host.load_resolved_mods(
            &[fablex_scene::ResolvedMod {
                mod_id: "cfg_hot".to_owned(),
                manifest,
                priority: 0,
                mod_dir: Some(mod_dir.clone()),
                real_path: None,
                source_mod_name: None,
            }],
            None,
        );

        let mut reloader = HotReloader::start(
            mods_dir,
            vec![WatchedModRoot {
                mod_id: "cfg_hot".to_owned(),
                watch_root: mod_dir.clone(),
            }],
        )
        .unwrap();

        // Write a config override and trigger a config-only reload.
        std::fs::write(mods_dir.join("_config/cfg_hot.toml"), "rate = 7\n").unwrap();
        reloader.mark_dirty_kind(
            "cfg_hot",
            DirtyKinds {
                config: true,
                ..Default::default()
            },
        );
        let events = reloader.process_reloads_now_detailed(&host, None);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, ReloadOutcomeKind::Config);
        assert!(events[0].ok);

        host.run_frame(0.016);
        let (logs, _) = host.logs_since(0);
        assert!(
            logs.iter().any(|l| l.message == "gen=1 rate=7 changes=1"),
            "expected VM gen=1 preserved with rate=7 changes=1, got: {logs:?}"
        );
    }
}
