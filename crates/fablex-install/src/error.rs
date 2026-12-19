//! Error types for [`crate`] mod installation, switching, and removal (`#286`).

use std::io;
use std::path::PathBuf;

/// Failures returned by `fablex-install` operations.
#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    /// Filesystem I/O error.
    #[error("I/O error at '{path}': {source}")]
    Io {
        /// Involved path.
        path: PathBuf,
        /// Underlying OS error.
        #[source]
        source: io::Error,
    },
    /// Game is currently running (`_runtime/running.lock` is held).
    #[error("The game is currently running (FableExtMods/_runtime/running.lock is locked). Close the game before installing or removing mods. (You can still switch mods on or off; switches apply on the next start.)")]
    GameRunning,
    /// Input path does not exist or is neither a file nor directory.
    #[error("Input path does not exist: '{0}'")]
    MissingInput(PathBuf),
    /// `.7z` or `.rar` archive was passed directly.
    #[error("'{path}' is a {format} archive, which FableExt does not unpack directly. Unpack it first (for example with 7-Zip), then install the unpacked folder.")]
    UnsupportedArchiveFormat {
        /// Archive path.
        path: PathBuf,
        /// Format label (`.7z` or `.rar`).
        format: &'static str,
    },
    /// Archive failed safety validation (path traversal, reserved name, case collision, bomb, etc.).
    #[error("Refused unsafe archive '{path}': {reason}")]
    UnsafeArchive {
        /// Archive path.
        path: PathBuf,
        /// Specific safety violation (including cap numbers when triggered).
        reason: String,
    },
    /// Archive is the FableExt runtime release zip rather than a mod.
    #[error("'{0}' is the FableExt runtime archive, not a mod. Unpack it directly into your game folder (next to the game's .exe), not with `fablex install`.")]
    RuntimeArchive(PathBuf),
    /// Archive contains an interactive FOMOD installer with choices.
    #[error("'{0}' contains a FOMOD installer with choices that FableExt's built-in installer cannot run. Use Mod Organizer 2, or unpack the archive and install the specific mod folder you want.")]
    FomodWithChoices(PathBuf),
    /// No valid `manifest.json` or `fablex-ids.json` was found in the archive or folder.
    #[error("No FableExt mod (manifest.json) or ID table (fablex-ids.json) found in '{0}'.")]
    NoModFound(PathBuf),
    /// Manifest failed to parse or validate.
    #[error("Invalid mod manifest in '{path}': {reason}")]
    InvalidManifest {
        /// Manifest path.
        path: PathBuf,
        /// Explanation.
        reason: String,
    },
    /// ID table JSON failed validation (`fablex addrlib validate` rules).
    #[error("Invalid ID table '{path}': {reason}")]
    InvalidIdTable {
        /// File path.
        path: PathBuf,
        /// Explanation.
        reason: String,
    },
    /// Target mod folder exists without `.fablex-install.json` (deployed by a manager or copied by hand).
    #[error("Mod '{mod_id}' at '{path}' was not installed by FableExt's built-in installer (no .fablex-install.json marker). It may be managed by MO2/Vortex or copied by hand. Pass --force to override, or manage it where you installed it.")]
    UnmanagedMod {
        /// Offending mod ID.
        mod_id: String,
        /// Mod directory path.
        path: PathBuf,
    },
    /// Mod ID not found when removing or switching.
    #[error("Mod '{0}' is not installed in FableExtMods.")]
    ModNotInstalled(String),
    /// Two mods in the same archive declare the same `mod_id`.
    #[error("Archive contains duplicate mod_id '{0}'.")]
    DuplicateModId(String),
    /// State or marker JSON failed to serialize.
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    /// Injected test failure prior to rename (verifies rollback atomicity).
    #[error("Injected failure before rename (test seam)")]
    InjectedBeforeRename,
}

impl InstallError {
    pub(crate) fn io(path: impl Into<PathBuf>, source: io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }
}
