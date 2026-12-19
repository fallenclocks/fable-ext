//! Install provenance marker (`.fablex-install.json`) written inside every mod folder
//! installed by `fablex-install` (`#286`).

use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::InstallError;
use crate::state::atomic_write;

/// Marker file placed inside `FableExtMods/<mod_id>/` by the built-in installer.
///
/// Only folders carrying this marker are replaced or removed without `--force`, so mods
/// deployed by MO2/Vortex or copied by hand are never overwritten accidentally.
pub const INSTALL_MARKER_FILE: &str = ".fablex-install.json";

/// Schema version for `.fablex-install.json`.
pub const INSTALL_MARKER_SCHEMA_VERSION: u32 = 1;

/// Contents of `.fablex-install.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallMarker {
    /// Format version (`1`).
    pub schema_version: u32,
    /// Installed `mod_id`.
    pub mod_id: String,
    /// Original archive or source folder name.
    pub archive_name: String,
    /// Lowercase hex SHA-256 of the source archive (or `"folder"` for folder installs).
    pub sha256: String,
    /// Unix timestamp (seconds) when installed.
    pub installed_unix_secs: u64,
    /// FableExt version that performed the install.
    pub fablex_version: String,
}

impl InstallMarker {
    /// Constructs a new marker stamped with the current time and crate version.
    #[must_use]
    pub fn new(
        mod_id: impl Into<String>,
        archive_name: impl Into<String>,
        sha256: impl Into<String>,
    ) -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        Self {
            schema_version: INSTALL_MARKER_SCHEMA_VERSION,
            mod_id: mod_id.into(),
            archive_name: archive_name.into(),
            sha256: sha256.into(),
            installed_unix_secs: now,
            fablex_version: env!("CARGO_PKG_VERSION").to_owned(),
        }
    }
}

/// Reads `.fablex-install.json` inside `mod_dir`, returning `None` if absent or unreadable.
#[must_use]
pub fn read_install_marker(mod_dir: &Path) -> Option<InstallMarker> {
    let raw = fs::read_to_string(mod_dir.join(INSTALL_MARKER_FILE)).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Writes `.fablex-install.json` atomically inside `mod_dir`.
pub fn write_install_marker(mod_dir: &Path, marker: &InstallMarker) -> Result<(), InstallError> {
    let mut bytes = serde_json::to_vec_pretty(marker)?;
    bytes.push(b'\n');
    atomic_write(&mod_dir.join(INSTALL_MARKER_FILE), &bytes)
}
