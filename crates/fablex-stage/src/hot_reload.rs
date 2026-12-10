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

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fablex_scene::LoadOrderFile;
use fablex_script::ScriptHost;
use notify::{Config, Event, PollWatcher, RecursiveMode, Watcher};
use tracing::{info, warn};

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
    dirty_mods: Arc<Mutex<BTreeSet<String>>>,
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
        let dirty_mods = Arc::new(Mutex::new(BTreeSet::new()));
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
                            guard.insert(stem.to_ascii_lowercase());
                        }
                        continue;
                    }
                    for (root_key, mod_id) in &mapping {
                        if norm.starts_with(root_key) {
                            guard.insert(mod_id.clone());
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

    /// Marks `mod_id` dirty manually (e.g., programmatic reload test).
    pub fn mark_dirty(&self, mod_id: &str) {
        self.dirty_mods
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(mod_id.to_string());
    }

    /// Drains all dirty mod identifiers discovered since the last drain.
    #[must_use]
    pub fn drain_dirty_mods(&self) -> Vec<String> {
        let mut guard = self.dirty_mods.lock().unwrap_or_else(|e| e.into_inner());
        let list: Vec<String> = guard.iter().cloned().collect();
        guard.clear();
        list
    }

    /// Polls once synchronously, then reloads every modified mod (tests and tools).
    pub fn process_reloads_now(&mut self, script_host: &ScriptHost) -> Vec<(String, bool)> {
        self.poll_now();
        self.process_reloads(script_host)
    }

    /// Reloads mods the background poller marked dirty. Cheap when nothing changed, so it is
    /// safe to call every frame (it never scans the disk itself).
    pub fn process_reloads(&mut self, script_host: &ScriptHost) -> Vec<(String, bool)> {
        let dirty = self.drain_dirty_mods();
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
