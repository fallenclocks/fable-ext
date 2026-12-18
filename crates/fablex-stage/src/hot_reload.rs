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
use fablex_script::ScriptHost;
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

/// USVFS-safe polling watcher monitoring Lua scripts and `_config/*.toml` overrides.
pub struct HotReloader {
    watcher: PollWatcher,
    dirty_mods: Arc<Mutex<BTreeMap<String, Instant>>>,
    watched_roots: Vec<WatchedModRoot>,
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
        let dirty_mods = Arc::new(Mutex::new(BTreeMap::new()));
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
                    let is_relevant = matches!(ext.as_deref(), Some("lua" | "toml"));
                    if !is_relevant {
                        continue;
                    }
                    let norm = normalize_path_key(path);
                    let mut guard = dirty_ref.lock().unwrap_or_else(|e| e.into_inner());
                    if norm.starts_with(&config_key) && ext.as_deref() == Some("toml") {
                        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                            guard.insert(stem.to_ascii_lowercase(), now);
                        }
                        continue;
                    }
                    for (root_key, mod_id) in &mapping {
                        if norm.starts_with(root_key) {
                            guard.insert(mod_id.clone(), now);
                        }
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
            // The mod folder itself, one level only, for `config.defaults.toml`.
            let defaults = item.watch_root.join("config.defaults.toml");
            if defaults.is_file() {
                let _ = watcher.watch(&defaults, RecursiveMode::NonRecursive);
            }
        }
        if config_dir.is_dir() {
            let _ = watcher.watch(&config_dir, RecursiveMode::NonRecursive);
        }

        Ok(Self {
            watcher,
            dirty_mods,
            watched_roots,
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

    /// Marks `mod_id` dirty manually (e.g., programmatic reload test), resetting its settle timer.
    pub fn mark_dirty(&self, mod_id: &str) {
        self.dirty_mods
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(mod_id.to_string(), Instant::now());
    }

    /// Drains all dirty mod identifiers discovered since the last drain immediately (ignoring
    /// the settle window).
    #[must_use]
    pub fn drain_dirty_mods(&self) -> Vec<String> {
        let mut guard = self.dirty_mods.lock().unwrap_or_else(|e| e.into_inner());
        let list: Vec<String> = guard.keys().cloned().collect();
        guard.clear();
        list
    }

    /// Drains only dirty mod identifiers whose last file-change timestamp has been quiet for
    /// at least `quiet_window`, keeping actively-written files queued until settled.
    #[must_use]
    pub fn drain_settled_dirty_mods(&self, quiet_window: Duration) -> Vec<String> {
        let now = Instant::now();
        let mut guard = self.dirty_mods.lock().unwrap_or_else(|e| e.into_inner());
        let settled: Vec<String> = guard
            .iter()
            .filter(|(_, ts)| now.saturating_duration_since(**ts) >= quiet_window)
            .map(|(id, _)| id.clone())
            .collect();
        for id in &settled {
            guard.remove(id);
        }
        settled
    }

    /// Polls once synchronously, then reloads every modified mod immediately (tests and tools).
    pub fn process_reloads_now(&mut self, script_host: &ScriptHost) -> Vec<(String, bool)> {
        self.poll_now();
        let dirty = self.drain_dirty_mods();
        Self::reload_dirty_list(dirty, script_host)
    }

    /// Reloads mods the background poller marked dirty once they have settled for
    /// [`HOT_RELOAD_DEBOUNCE`] (150 ms). Cheap when nothing changed, so it is safe to call
    /// every frame (it never scans the disk itself).
    pub fn process_reloads(&mut self, script_host: &ScriptHost) -> Vec<(String, bool)> {
        let dirty = self.drain_settled_dirty_mods(HOT_RELOAD_DEBOUNCE);
        Self::reload_dirty_list(dirty, script_host)
    }

    fn reload_dirty_list(dirty: Vec<String>, script_host: &ScriptHost) -> Vec<(String, bool)> {
        let mut results = Vec::with_capacity(dirty.len());
        for mod_id in dirty {
            match script_host.reload_mod(&mod_id) {
                Ok(()) => {
                    info!(mod_id = %mod_id, "Hot-reloaded Lua VM atomically");
                    results.push((mod_id, true));
                }
                Err(diag) => {
                    warn!(
                        mod_id = %mod_id,
                        code = %diag.code,
                        "Hot reload failed: {} {}",
                        diag.what,
                        diag.why
                    );
                    results.push((mod_id, false));
                }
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
}
