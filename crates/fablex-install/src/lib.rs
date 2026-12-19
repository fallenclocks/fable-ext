//! Built-in FableExt mod installer, archive safety checks, player on/off switch list,
//! and running-game lock (`#286`).
//!
//! Both `fablex-cli` (`fablex install`, `fablex mods`, `fablex doctor`) and the Windows
//! desktop app (`FableExt Mods.exe`, `#287`) call into this crate so install logic,
//! archive safety, and switch-state persistence live in one place.

#![deny(missing_docs)]

pub mod archive;
pub mod error;
pub mod marker;
pub mod recycle;
pub mod state;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use fablex_addrlib::{IdTable, ID_TABLE_FILE};
use fablex_scene::{
    check_discovered_mods, check_mods_dir, discover_mods_dir_with_options, CheckReport,
    LoadOrderFile, ManifestParseOptions, ModCandidate, ModManifest, ModTrustLevel,
    SceneCheckOptions, Severity,
};
use fablex_sdk::validate_mod_id;
use serde::{Deserialize, Serialize};

pub use archive::{
    ArchiveLimits, DEFAULT_MAX_COMPRESSION_RATIO, DEFAULT_MAX_ENTRIES, DEFAULT_MAX_UNPACKED_BYTES,
    DEFAULT_RATIO_MIN_BYTES,
};
pub use error::InstallError;
pub use marker::{
    read_install_marker, write_install_marker, InstallMarker, INSTALL_MARKER_FILE,
    INSTALL_MARKER_SCHEMA_VERSION,
};
pub use recycle::move_to_recycle_bin;
pub use state::{
    acquire_running_lock, is_game_running, load_mods_state, mods_state_path, running_lock_path,
    save_mods_state, ModsState, RunningLockGuard, MODS_STATE_FILE, MODS_STATE_SCHEMA_VERSION,
    RUNNING_LOCK_FILE, RUNNING_LOCK_REL_DIR,
};

/// Canonical workspace crate name for `fablex-install`.
pub const CRATE_NAME: &str = "fablex-install";

/// Subdirectory under `FableExtMods/` where archives are staged before atomic rename.
///
/// Starts with `_` so `fablex-scene` mod discovery ignores it automatically.
pub const INCOMING_DIR: &str = "_incoming";

/// RAII handle for a `FableExtMods/_incoming/<random>/` staging directory.
///
/// Automatically deletes the staging folder on drop so cancellations, errors, or panics
/// never leave partial files behind.
#[derive(Debug)]
struct StagingDirGuard {
    path: PathBuf,
}

impl StagingDirGuard {
    fn create(mods_dir: &Path) -> Result<Self, InstallError> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let incoming_root = mods_dir.join(INCOMING_DIR);
        fs::create_dir_all(&incoming_root).map_err(|e| InstallError::io(&incoming_root, e))?;

        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = incoming_root.join(format!("stage-{pid}-{nanos:x}-{seq}"));
        fs::create_dir_all(&path).map_err(|e| InstallError::io(&path, e))?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for StagingDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Preview metadata for one mod staged for installation.
#[derive(Debug, Clone)]
pub struct PlannedModInstall {
    /// Parsed and validated mod manifest.
    pub manifest: ModManifest,
    /// Staged mod root directory inside `FableExtMods/_incoming/<random>/`.
    pub staged_dir: PathBuf,
    /// Final target directory (`FableExtMods/<mod_id>`).
    pub target_dir: PathBuf,
    /// Original archive or source folder name.
    pub archive_name: String,
    /// Lowercase SHA-256 of the source archive, or `"folder"`.
    pub sha256: String,
    /// Trust classification from `#281` (elevated to [`ModTrustLevel::Native`] if any file exists
    /// under `plugins/`).
    pub trust_level: ModTrustLevel,
    /// `true` if the mod declares `tiers.plugins` or ships any file under `plugins/`.
    pub has_native_files: bool,
    /// If `target_dir` already exists on disk, its existing version (when readable).
    pub existing_version: Option<String>,
    /// `true` if `target_dir` already exists on disk.
    pub already_installed: bool,
    /// `true` if `target_dir` exists AND carries `.fablex-install.json`.
    pub existing_has_marker: bool,
}

/// Preview metadata for a standalone ID table staged for installation.
#[derive(Debug, Clone)]
pub struct PlannedIdTableInstall {
    /// Staged path to the validated `fablex-ids.json`.
    pub staged_file: PathBuf,
    /// Target path (`FableExtMods/_bin/fablex-ids.json`).
    pub target_file: PathBuf,
    /// Original archive or file name.
    pub archive_name: String,
    /// Lowercase SHA-256 of the source archive/file.
    pub sha256: String,
    /// Game name from the ID table.
    pub game: String,
    /// Table version number.
    pub table_version: u32,
    /// Number of IDs defined in the table.
    pub id_count: usize,
    /// Number of known builds in the table.
    pub build_count: usize,
}

/// What a staged [`InstallPlan`] will install on [`commit_install`].
#[derive(Debug)]
pub enum PlannedPayload {
    /// One or more mods staged into `FableExtMods/_incoming/<random>/`.
    Mods {
        /// Mods to be installed/updated.
        mods: Vec<PlannedModInstall>,
        /// Full scene check report simulating the staged mod(s) alongside currently installed mods.
        check_report: CheckReport,
    },
    /// A validated standalone address-library ID table (`FableExtMods/_bin/fablex-ids.json`).
    IdTable(PlannedIdTableInstall),
}

/// A validated, staged installation awaiting user confirmation and [`commit_install`].
///
/// Dropping an [`InstallPlan`] without calling [`commit_install`] deletes the temporary
/// `_incoming/<random>/` staging directory and leaves `FableExtMods/` completely untouched.
#[derive(Debug)]
pub struct InstallPlan {
    mods_dir: PathBuf,
    source_path: PathBuf,
    _staging: StagingDirGuard,
    /// Staged payload and preview check results.
    pub payload: PlannedPayload,
}

impl InstallPlan {
    /// Path to `FableExtMods/`.
    #[must_use]
    pub fn mods_dir(&self) -> &Path {
        &self.mods_dir
    }

    /// Original archive or folder path passed to [`prepare_install`].
    #[must_use]
    pub fn source_path(&self) -> &Path {
        &self.source_path
    }
}

/// Options controlling [`commit_install`].
#[derive(Debug, Clone, Copy, Default)]
pub struct CommitOptions {
    /// When `true`, allow replacing an existing mod folder that lacks `.fablex-install.json`.
    pub force: bool,
    /// Test-only seam: inject a failure after staging/checks and before renaming into place.
    pub fail_before_rename_for_test: bool,
}

/// Summary of one mod installed or updated by [`commit_install`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledModRecord {
    /// Installed `mod_id`.
    pub mod_id: String,
    /// Display name.
    pub name: String,
    /// Newly installed version.
    pub version: String,
    /// Previous version if this was an update.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_version: Option<String>,
    /// Final directory path (`FableExtMods/<mod_id>`).
    pub target_dir: PathBuf,
    /// Trust label (`#281`).
    pub trust_level: ModTrustLevel,
}

/// Summary returned after [`commit_install`] succeeds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstallOutcome {
    /// One or more mods were installed or updated.
    Mods(Vec<InstalledModRecord>),
    /// Standalone ID table installed at `FableExtMods/_bin/fablex-ids.json`.
    IdTable {
        /// Installed table file path.
        target_file: PathBuf,
        /// Table version number.
        table_version: u32,
        /// Number of IDs.
        id_count: usize,
        /// Number of known builds.
        build_count: usize,
    },
}

/// Unpacks/copies `source` (`.zip`, directory, or `fablex-ids.json`) into
/// `FableExtMods/_incoming/<random>/`, runs safety validation, parses manifests, and simulates
/// the scene check alongside existing mods without modifying `FableExtMods/`.
pub fn prepare_install(
    mods_dir: &Path,
    source: &Path,
    limits: &ArchiveLimits,
) -> Result<InstallPlan, InstallError> {
    if is_game_running(mods_dir) {
        return Err(InstallError::GameRunning);
    }

    let staging = StagingDirGuard::create(mods_dir)?;
    let extract_dir = staging.path().join("extract");
    let staged_source = archive::stage_input(source, &extract_dir, limits)?;
    let payload_kind = archive::discover_staged_payload(source, &staged_source.extract_dir)?;

    match payload_kind {
        archive::DiscoveredPayload::IdTable(id_file) => {
            let raw = fs::read_to_string(&id_file).map_err(|e| InstallError::io(&id_file, e))?;
            let table = IdTable::from_json(&raw).map_err(|e| InstallError::InvalidIdTable {
                path: id_file.clone(),
                reason: e.to_string(),
            })?;
            let target_file = mods_dir.join("_bin").join(ID_TABLE_FILE);
            Ok(InstallPlan {
                mods_dir: mods_dir.to_path_buf(),
                source_path: source.to_path_buf(),
                _staging: staging,
                payload: PlannedPayload::IdTable(PlannedIdTableInstall {
                    staged_file: id_file,
                    target_file,
                    archive_name: staged_source.archive_name,
                    sha256: staged_source.sha256,
                    game: table.game,
                    table_version: table.table_version,
                    id_count: table.ids.len(),
                    build_count: table.builds.len(),
                }),
            })
        }
        archive::DiscoveredPayload::Mods(mod_dirs) => {
            let ready_root = staging.path().join("ready");
            fs::create_dir_all(&ready_root).map_err(|e| InstallError::io(&ready_root, e))?;

            let mut planned = Vec::with_capacity(mod_dirs.len());
            let mut seen_ids = BTreeSet::new();

            for src_mod_dir in mod_dirs {
                let mf_path = src_mod_dir.join("manifest.json");
                let manifest = ModManifest::from_file_with_options(
                    &mf_path,
                    None,
                    &ManifestParseOptions::runtime(),
                )
                .map_err(|diag| InstallError::InvalidManifest {
                    path: mf_path.clone(),
                    reason: format!("{}: {} ({})", diag.code, diag.what, diag.why),
                })?;

                if !seen_ids.insert(manifest.mod_id.clone()) {
                    return Err(InstallError::DuplicateModId(manifest.mod_id));
                }

                // If the mod lived directly at `extract/`, strip ignored metadata dirs (`fomod/`,
                // `__MACOSX/`) before staging so they never land inside `FableExtMods/<mod_id>/`.
                if src_mod_dir == staged_source.extract_dir {
                    archive::strip_ignored_metadata_dirs(&src_mod_dir);
                }

                let ready_dir = ready_root.join(&manifest.mod_id);
                fs::rename(&src_mod_dir, &ready_dir)
                    .map_err(|e| InstallError::io(&ready_dir, e))?;

                let has_native_files = manifest.has_native_plugins()
                    || archive::has_files_under_plugins_dir(&ready_dir);
                let trust_level = if has_native_files {
                    ModTrustLevel::Native
                } else {
                    manifest.trust_level()
                };

                let target_dir = mods_dir.join(&manifest.mod_id);
                let already_installed = target_dir.exists();
                let existing_has_marker =
                    already_installed && read_install_marker(&target_dir).is_some();
                let existing_version = if already_installed {
                    ModManifest::from_file_with_options(
                        &target_dir.join("manifest.json"),
                        Some(&manifest.mod_id),
                        &ManifestParseOptions::runtime(),
                    )
                    .ok()
                    .map(|m| m.version)
                } else {
                    None
                };

                planned.push(PlannedModInstall {
                    manifest,
                    staged_dir: ready_dir,
                    target_dir,
                    archive_name: staged_source.archive_name.clone(),
                    sha256: staged_source.sha256.clone(),
                    trust_level,
                    has_native_files,
                    existing_version,
                    already_installed,
                    existing_has_marker,
                });
            }

            let check_report = preview_scene_check(mods_dir, &planned);

            Ok(InstallPlan {
                mods_dir: mods_dir.to_path_buf(),
                source_path: source.to_path_buf(),
                _staging: staging,
                payload: PlannedPayload::Mods {
                    mods: planned,
                    check_report,
                },
            })
        }
    }
}

/// Runs `fablex-scene`'s full check over currently installed mods combined with the staged
/// mod(s) so conflicts, missing dependencies, and version mismatches are shown before commit.
fn preview_scene_check(mods_dir: &Path, planned: &[PlannedModInstall]) -> CheckReport {
    let parse_opts = ManifestParseOptions::runtime();
    let mut discovered = discover_mods_dir_with_options(mods_dir, &parse_opts).unwrap_or_default();

    let replacing_ids: BTreeSet<&str> =
        planned.iter().map(|m| m.manifest.mod_id.as_str()).collect();
    discovered
        .candidates
        .retain(|c| !replacing_ids.contains(c.manifest.mod_id.as_str()));

    for item in planned {
        discovered.candidates.push(ModCandidate {
            manifest: item.manifest.clone(),
            manifest_path: Some(item.staged_dir.join("manifest.json")),
            mod_dir: Some(item.staged_dir.clone()),
        });
    }
    discovered
        .candidates
        .sort_by(|a, b| a.manifest.mod_id.cmp(&b.manifest.mod_id));

    let (mods_state, _) = load_mods_state(mods_dir);
    let check_opts = SceneCheckOptions {
        excluded_mods: mods_state.off.clone(),
        player_off_mods: mods_state.off,
        runtime_manifest_mode: true,
        // Preview without an existing manager load-order file so the newly staged mod is always
        // checked even if a stale `fablex_load_order.json` does not list it yet.
        load_order_path: None,
        ..SceneCheckOptions::default()
    };
    discovered.default_load_order_path = None;

    check_discovered_mods(discovered, &check_opts).report
}

/// Commits a previously staged [`InstallPlan`] into `FableExtMods/`.
///
/// Refuses if the game is running (`_runtime/running.lock`) or if any existing target mod
/// lacks `.fablex-install.json` and `options.force` is `false`. Replaced mod folders are sent
/// to the Recycle Bin (`move_to_recycle_bin`) while preserving `_config/<mod_id>.toml`.
pub fn commit_install(
    plan: InstallPlan,
    options: CommitOptions,
) -> Result<InstallOutcome, InstallError> {
    if is_game_running(&plan.mods_dir) {
        return Err(InstallError::GameRunning);
    }

    match &plan.payload {
        PlannedPayload::IdTable(id_plan) => {
            if options.fail_before_rename_for_test {
                return Err(InstallError::InjectedBeforeRename);
            }
            let bytes = fs::read(&id_plan.staged_file)
                .map_err(|e| InstallError::io(&id_plan.staged_file, e))?;
            state::atomic_write(&id_plan.target_file, &bytes)?;
            Ok(InstallOutcome::IdTable {
                target_file: id_plan.target_file.clone(),
                table_version: id_plan.table_version,
                id_count: id_plan.id_count,
                build_count: id_plan.build_count,
            })
        }
        PlannedPayload::Mods { mods, .. } => {
            // Check marker provenance on EVERY target before modifying any folder.
            for item in mods {
                if item.target_dir.exists()
                    && read_install_marker(&item.target_dir).is_none()
                    && !options.force
                {
                    return Err(InstallError::UnmanagedMod {
                        mod_id: item.manifest.mod_id.clone(),
                        path: item.target_dir.clone(),
                    });
                }
            }

            if options.fail_before_rename_for_test {
                return Err(InstallError::InjectedBeforeRename);
            }

            let backup_root = plan._staging.path().join("backup");
            fs::create_dir_all(&backup_root).map_err(|e| InstallError::io(&backup_root, e))?;

            let mut outcomes = Vec::with_capacity(mods.len());
            for item in mods {
                let marker =
                    InstallMarker::new(&item.manifest.mod_id, &item.archive_name, &item.sha256);
                write_install_marker(&item.staged_dir, &marker)?;

                let mut backup_path: Option<PathBuf> = None;
                if item.target_dir.exists() {
                    let b = backup_root.join(&item.manifest.mod_id);
                    fs::rename(&item.target_dir, &b)
                        .map_err(|e| InstallError::io(&item.target_dir, e))?;
                    backup_path = Some(b);
                }

                if let Err(err) = fs::rename(&item.staged_dir, &item.target_dir) {
                    // Roll back the backup immediately so the old mod remains intact.
                    if let Some(ref b) = backup_path {
                        let _ = fs::rename(b, &item.target_dir);
                    }
                    return Err(InstallError::io(&item.target_dir, err));
                }

                if let Some(b) = backup_path {
                    // Move old version to Recycle Bin (best-effort rollback safety already achieved).
                    move_to_recycle_bin(&b)?;
                }

                outcomes.push(InstalledModRecord {
                    mod_id: item.manifest.mod_id.clone(),
                    name: item.manifest.name.clone(),
                    version: item.manifest.version.clone(),
                    replaced_version: item.existing_version.clone(),
                    target_dir: item.target_dir.clone(),
                    trust_level: item.trust_level,
                });
            }

            Ok(InstallOutcome::Mods(outcomes))
        }
    }
}

/// Effective load status of an installed mod as reported by [`list_mods`], `fablex mods`,
/// `fablex doctor`, and `FableExt Mods.exe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ModLoadState {
    /// Mod is enabled and passes scene validation.
    On,
    /// Mod is switched off by the player in `FableExtMods/_config/fablex_mods.json`.
    OffByPlayer,
    /// Mod is disabled (`"enabled": false`) in `fablex_load_order.json`.
    OffInManager,
    /// An existing `fablex_load_order.json` does not list this installed mod (so it will not load).
    OmittedFromLoadOrder,
    /// Mod failed scene validation and will not load.
    NotLoaded {
        /// Diagnostic FX code (e.g. `FX-E102`).
        code: String,
        /// Short summary from the solver/checker.
        summary: String,
        /// Detailed explanation.
        detail: String,
    },
}

impl ModLoadState {
    /// Human-readable short status label for CLI tables and UI rows.
    #[must_use]
    pub fn short_label(&self) -> &'static str {
        match self {
            Self::On => "on",
            Self::OffByPlayer => "off (player)",
            Self::OffInManager => "off (manager)",
            Self::OmittedFromLoadOrder => "off (omitted)",
            Self::NotLoaded { .. } => "not loaded",
        }
    }
}

/// Condensed diagnostic attached to a [`ModListEntry`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModDiagnosticSummary {
    /// Diagnostic FX code (e.g. `FX-E102`).
    pub code: String,
    /// Severity (`error`, `warning`, `info`).
    pub severity: String,
    /// Short summary.
    pub summary: String,
    /// Detailed explanation.
    pub detail: String,
    /// Actionable fix hint.
    pub how_to_fix: String,
}

/// One installed mod entry returned by [`list_mods`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModListEntry {
    /// Unique mod identifier (`mod_id`, or directory name if manifest failed to parse).
    pub mod_id: String,
    /// Human-readable display name.
    pub name: String,
    /// SemVer version (or `""` if manifest failed to parse).
    pub version: String,
    /// Optional mod author.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// Optional short description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Mod folder on disk (`FableExtMods/<mod_id>`).
    pub path: PathBuf,
    /// Trust badge (`sandboxed`, `game_memory_access`, `native`) (`#281`).
    pub trust_level: ModTrustLevel,
    /// `true` if the mod declares `tiers.plugins` or ships any file under `plugins/`.
    pub has_native_files: bool,
    /// `true` if `.fablex-install.json` is present inside the mod folder.
    pub managed_by_installer: bool,
    /// Parsed install marker when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_marker: Option<InstallMarker>,
    /// `true` if `mod_id` is in `_config/fablex_mods.json` `off`.
    pub player_off: bool,
    /// Effective load state and reason.
    pub state: ModLoadState,
    /// All scene-check diagnostics referencing this mod.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<ModDiagnosticSummary>,
}

/// Full mod inventory returned by [`list_mods`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModListReport {
    /// Path to `FableExtMods/`.
    pub mods_dir: PathBuf,
    /// `true` while `FableExtMods/_runtime/running.lock` is held by a running game.
    pub game_running: bool,
    /// `true` when `FableExtMods/fablex_load_order.json` exists.
    pub load_order_present: bool,
    /// Warning emitted if `_config/fablex_mods.json` was corrupt or unreadable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_warning: Option<String>,
    /// Sorted list of all discovered mods.
    pub mods: Vec<ModListEntry>,
}

/// Lists every installed mod under `mods_dir` together with its trust level, install marker,
/// player switch state, manager load-order state, and any blocking FX diagnostics.
pub fn list_mods(mods_dir: &Path) -> Result<ModListReport, InstallError> {
    let game_running = is_game_running(mods_dir);
    let (mods_state, state_warning) = load_mods_state(mods_dir);

    let lo_path = mods_dir.join("fablex_load_order.json");
    let load_order_present = lo_path.is_file();
    let load_order = if load_order_present {
        LoadOrderFile::from_file(&lo_path).ok()
    } else {
        None
    };

    if !mods_dir.is_dir() {
        return Ok(ModListReport {
            mods_dir: mods_dir.to_path_buf(),
            game_running,
            load_order_present,
            state_warning,
            mods: Vec::new(),
        });
    }

    let parse_opts = ManifestParseOptions::runtime();
    let discovered = discover_mods_dir_with_options(mods_dir, &parse_opts).unwrap_or_default();

    let check_opts = SceneCheckOptions {
        excluded_mods: mods_state.off.clone(),
        player_off_mods: mods_state.off.clone(),
        runtime_manifest_mode: true,
        ..SceneCheckOptions::default()
    };
    let outcome = check_mods_dir(mods_dir, &check_opts);
    let loaded_ids: BTreeSet<&str> = outcome
        .resolved_mods
        .iter()
        .map(|m| m.mod_id.as_str())
        .collect();

    let mut diags_by_mod: BTreeMap<String, Vec<ModDiagnosticSummary>> = BTreeMap::new();
    for d in &outcome.report.diagnostics {
        let summary = ModDiagnosticSummary {
            code: d.code.as_str().to_owned(),
            severity: match d.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
                Severity::Info => "info",
            }
            .to_owned(),
            summary: d.what.clone(),
            detail: d.why.clone(),
            how_to_fix: d.how_to_fix.clone(),
        };
        for m in &d.mods {
            diags_by_mod
                .entry(m.clone())
                .or_default()
                .push(summary.clone());
        }
    }

    let mut entries_by_id: BTreeMap<String, ModListEntry> = BTreeMap::new();

    for cand in &discovered.candidates {
        let mod_id = cand.manifest.mod_id.clone();
        let mod_dir = cand
            .mod_dir
            .clone()
            .unwrap_or_else(|| mods_dir.join(&mod_id));
        let install_marker = read_install_marker(&mod_dir);
        let managed_by_installer = install_marker.is_some();
        let has_native_files =
            cand.manifest.has_native_plugins() || archive::has_files_under_plugins_dir(&mod_dir);
        let trust_level = if has_native_files {
            ModTrustLevel::Native
        } else {
            cand.manifest.trust_level()
        };
        let player_off = mods_state.off.contains(&mod_id);
        let mod_diags = diags_by_mod.remove(&mod_id).unwrap_or_default();

        let state = classify_mod_state(
            &mod_id,
            player_off,
            loaded_ids.contains(mod_id.as_str()),
            load_order.as_ref(),
            &mod_diags,
        );

        entries_by_id.insert(
            mod_id.clone(),
            ModListEntry {
                mod_id,
                name: cand.manifest.name.clone(),
                version: cand.manifest.version.clone(),
                author: cand.manifest.author.clone(),
                description: cand.manifest.description.clone(),
                path: mod_dir,
                trust_level,
                has_native_files,
                managed_by_installer,
                install_marker,
                player_off,
                state,
                diagnostics: mod_diags,
            },
        );
    }

    // Also include broken mod folders (failed manifest parse / missing manifest) that showed up
    // in discovery diagnostics so `fablex mods`, `doctor`, and the desktop app surface why they
    // are not loading.
    for (mod_id, mod_diags) in diags_by_mod {
        if entries_by_id.contains_key(&mod_id) {
            continue;
        }
        let mod_dir = mods_dir.join(&mod_id);
        if !mod_dir.is_dir() {
            continue;
        }
        let install_marker = read_install_marker(&mod_dir);
        let managed_by_installer = install_marker.is_some();
        let has_native_files = archive::has_files_under_plugins_dir(&mod_dir);
        let player_off = mods_state.off.contains(&mod_id);
        let state = classify_mod_state(&mod_id, player_off, false, load_order.as_ref(), &mod_diags);
        entries_by_id.insert(
            mod_id.clone(),
            ModListEntry {
                mod_id: mod_id.clone(),
                name: mod_id,
                version: String::new(),
                author: None,
                description: None,
                path: mod_dir,
                trust_level: if has_native_files {
                    ModTrustLevel::Native
                } else {
                    ModTrustLevel::Sandboxed
                },
                has_native_files,
                managed_by_installer,
                install_marker,
                player_off,
                state,
                diagnostics: mod_diags,
            },
        );
    }

    Ok(ModListReport {
        mods_dir: mods_dir.to_path_buf(),
        game_running,
        load_order_present,
        state_warning,
        mods: entries_by_id.into_values().collect(),
    })
}

fn classify_mod_state(
    mod_id: &str,
    player_off: bool,
    loaded: bool,
    load_order: Option<&LoadOrderFile>,
    mod_diags: &[ModDiagnosticSummary],
) -> ModLoadState {
    if player_off {
        return ModLoadState::OffByPlayer;
    }
    if loaded {
        return ModLoadState::On;
    }
    if let Some(lo) = load_order {
        match lo.mods.iter().find(|e| e.mod_id == mod_id) {
            Some(entry) if !entry.enabled => return ModLoadState::OffInManager,
            None => return ModLoadState::OmittedFromLoadOrder,
            Some(_) => {}
        }
    }
    if let Some(err) = mod_diags
        .iter()
        .find(|d| d.severity == "error")
        .or_else(|| mod_diags.first())
    {
        return ModLoadState::NotLoaded {
            code: err.code.clone(),
            summary: err.summary.clone(),
            detail: err.detail.clone(),
        };
    }
    ModLoadState::NotLoaded {
        code: "FX-E101".to_owned(),
        summary: "Mod could not be loaded".to_owned(),
        detail: "See `fablex doctor` for details.".to_owned(),
    }
}

/// Switches a mod on (`enabled = true`) or off (`enabled = false`) in
/// `FableExtMods/_config/fablex_mods.json`.
///
/// Works even while the game is running (the switch applies on the next game start).
/// Returns `Ok(true)` if the state changed, or `Ok(false)` if the mod was already in that state.
pub fn set_mod_enabled(mods_dir: &Path, mod_id: &str, enabled: bool) -> Result<bool, InstallError> {
    if validate_mod_id(mod_id).is_err() {
        return Err(InstallError::ModNotInstalled(mod_id.to_owned()));
    }
    let (mut state, _) = load_mods_state(mods_dir);
    let mod_dir = mods_dir.join(mod_id);
    if !mod_dir.is_dir() && !(enabled && state.off.contains(mod_id)) {
        return Err(InstallError::ModNotInstalled(mod_id.to_owned()));
    }

    let changed = if enabled {
        state.off.remove(mod_id)
    } else {
        state.off.insert(mod_id.to_owned())
    };
    if changed {
        save_mods_state(mods_dir, &state)?;
    }
    Ok(changed)
}

/// Outcome returned by [`remove_mod`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveOutcome {
    /// Removed `mod_id`.
    pub mod_id: String,
    /// Directory path that was sent to the Recycle Bin.
    pub removed_dir: PathBuf,
}

/// Removes an installed mod folder by moving it to the Recycle Bin (`move_to_recycle_bin`),
/// preserving `_config/<mod_id>.toml`.
///
/// Refuses while the game is running (`_runtime/running.lock`) and refuses folders without
/// `.fablex-install.json` unless `force` is `true`.
pub fn remove_mod(
    mods_dir: &Path,
    mod_id: &str,
    force: bool,
) -> Result<RemoveOutcome, InstallError> {
    if is_game_running(mods_dir) {
        return Err(InstallError::GameRunning);
    }
    if validate_mod_id(mod_id).is_err() {
        return Err(InstallError::ModNotInstalled(mod_id.to_owned()));
    }

    let target_dir = mods_dir.join(mod_id);
    if !target_dir.is_dir() {
        return Err(InstallError::ModNotInstalled(mod_id.to_owned()));
    }

    if read_install_marker(&target_dir).is_none() && !force {
        return Err(InstallError::UnmanagedMod {
            mod_id: mod_id.to_owned(),
            path: target_dir,
        });
    }

    move_to_recycle_bin(&target_dir)?;

    // If the mod was switched off in `fablex_mods.json`, clean up its entry so reinstalling it
    // later starts switched on.
    if mods_state_path(mods_dir).is_file() {
        let (mut state, warn) = load_mods_state(mods_dir);
        if warn.is_none() && state.off.remove(mod_id) {
            let _ = save_mods_state(mods_dir, &state);
        }
    }

    Ok(RemoveOutcome {
        mod_id: mod_id.to_owned(),
        removed_dir: target_dir,
    })
}
