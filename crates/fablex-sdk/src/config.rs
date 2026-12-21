//! Layered TOML configuration loading and MO2 USVFS-safe user override persistence.
//!
//! Mods ship immutable defaults at `<mod_dir>/config.defaults.toml` and write user
//! overrides strictly to `<config_override_dir>/<mod_id>.toml` (conventionally
//! `FableExtMods/_config/<mod_id>.toml`), never mutating the mod staging directory.

use std::io;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::fs_util::{atomic_write_file, read_file_bounded, ReadBoundedError};

/// Maximum permitted nesting depth when deep-merging TOML tables.
pub const MAX_TOML_MERGE_DEPTH: usize = 64;

/// Maximum permitted configuration file size in bytes (4 MiB).
pub const MAX_CONFIG_FILE_BYTES: usize = 4 * 1024 * 1024;

/// Errors emitted while validating `mod_id`s or loading/saving layered TOML configs.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// Provided `mod_id` violated the canonical `manifest.schema.json` contract.
    #[error("invalid mod_id '{mod_id}': {reason}")]
    InvalidModId {
        /// The rejected mod identifier.
        mod_id: String,
        /// Explanation of which validation rule failed.
        reason: &'static str,
    },

    /// Configuration file exceeded [`MAX_CONFIG_FILE_BYTES`].
    #[error("config file '{path}' exceeds maximum allowed size ({actual} > {max} bytes)")]
    FileTooLarge {
        /// Path of the oversized configuration file.
        path: PathBuf,
        /// Observed size in bytes.
        actual: u64,
        /// Maximum allowed size in bytes.
        max: usize,
    },

    /// Filesystem I/O error reading or writing configuration files.
    #[error("config I/O error at '{path}': {source}")]
    Io {
        /// Path involved in the failed I/O operation.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: io::Error,
    },

    /// TOML syntax error in defaults or override file.
    #[error("failed to parse TOML at '{path}': {source}")]
    Parse {
        /// Path or label of the malformed TOML input.
        path: PathBuf,
        /// Underlying TOML parser error.
        #[source]
        source: Box<toml::de::Error>,
    },

    /// Error serializing a user configuration override struct to TOML.
    #[error("failed to serialize config override to TOML: {source}")]
    Serialize {
        /// Underlying TOML serializer error.
        #[source]
        source: Box<toml::ser::Error>,
    },

    /// Error deserializing the merged TOML document into the target Rust type.
    #[error("failed to deserialize merged TOML config: {source}")]
    Deserialize {
        /// Underlying TOML deserialization error.
        #[source]
        source: Box<toml::de::Error>,
    },

    /// TOML table nesting exceeded [`MAX_TOML_MERGE_DEPTH`] during deep merge.
    #[error("TOML table merge exceeded maximum nesting depth of {max_depth}")]
    NestingDepthExceeded {
        /// Configured nesting depth ceiling.
        max_depth: usize,
    },
}

/// Validates a `mod_id` against the locked `schemas/manifest.schema.json` contract
/// (`^[a-z0-9][a-z0-9_-]{1,63}$`).
///
/// Explicitly rejects empty or 1-character IDs, IDs longer than 64 bytes, uppercase
/// letters, path traversal sequences (`..`, `/`, `\`), NUL bytes, and reserved leading
/// underscores (`_bin`, `_config`, `_runtime`).
pub fn validate_mod_id(mod_id: &str) -> Result<(), ConfigError> {
    if mod_id.contains('\0') {
        return Err(ConfigError::InvalidModId {
            mod_id: mod_id.to_owned(),
            reason: "mod_id must not contain NUL bytes",
        });
    }
    if mod_id.contains('/') || mod_id.contains('\\') || mod_id.contains("..") {
        return Err(ConfigError::InvalidModId {
            mod_id: mod_id.to_owned(),
            reason: "mod_id must not contain path separators or traversal sequences",
        });
    }
    if mod_id.starts_with('_') {
        return Err(ConfigError::InvalidModId {
            mod_id: mod_id.to_owned(),
            reason: "mod_id must not start with '_' (reserved for _bin, _config, _runtime)",
        });
    }
    let bytes = mod_id.as_bytes();
    if bytes.len() < 2 || bytes.len() > 64 {
        return Err(ConfigError::InvalidModId {
            mod_id: mod_id.to_owned(),
            reason: "mod_id must be between 2 and 64 ASCII characters",
        });
    }
    if !matches!(bytes[0], b'a'..=b'z' | b'0'..=b'9') {
        return Err(ConfigError::InvalidModId {
            mod_id: mod_id.to_owned(),
            reason: "mod_id must start with a lowercase ASCII letter or digit",
        });
    }
    if !bytes[1..]
        .iter()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
    {
        return Err(ConfigError::InvalidModId {
            mod_id: mod_id.to_owned(),
            reason: "mod_id may only contain lowercase ASCII letters, digits, '_' or '-'",
        });
    }
    if is_windows_reserved_device_name(mod_id) {
        return Err(ConfigError::InvalidModId {
            mod_id: mod_id.to_owned(),
            reason: "mod_id must not be a Windows reserved device name (con, prn, aux, nul, com1-9, lpt1-9)",
        });
    }
    Ok(())
}

fn is_windows_reserved_device_name(stem: &str) -> bool {
    matches!(
        stem,
        "con"
            | "prn"
            | "aux"
            | "nul"
            | "com1"
            | "com2"
            | "com3"
            | "com4"
            | "com5"
            | "com6"
            | "com7"
            | "com8"
            | "com9"
            | "lpt1"
            | "lpt2"
            | "lpt3"
            | "lpt4"
            | "lpt5"
            | "lpt6"
            | "lpt7"
            | "lpt8"
            | "lpt9"
    )
}

/// Recursively deep-merges `overlay` into `base`.
///
/// Nested TOML tables are merged key-by-key up to [`MAX_TOML_MERGE_DEPTH`] so
/// untouched defaults are preserved. Scalars, arrays, datetimes, and type mismatches
/// are replaced directly by the overlay value.
pub fn deep_merge_toml(base: &mut toml::Value, overlay: toml::Value) -> Result<(), ConfigError> {
    deep_merge_toml_inner(base, overlay, 0)
}

fn deep_merge_toml_inner(
    base: &mut toml::Value,
    overlay: toml::Value,
    depth: usize,
) -> Result<(), ConfigError> {
    match (base, overlay) {
        (toml::Value::Table(base_tbl), toml::Value::Table(overlay_tbl)) => {
            if depth >= MAX_TOML_MERGE_DEPTH {
                return Err(ConfigError::NestingDepthExceeded {
                    max_depth: MAX_TOML_MERGE_DEPTH,
                });
            }
            for (key, value) in overlay_tbl {
                match base_tbl.get_mut(&key) {
                    Some(existing) if existing.is_table() && value.is_table() => {
                        deep_merge_toml_inner(existing, value, depth + 1)?;
                    }
                    _ => {
                        base_tbl.insert(key, value);
                    }
                }
            }
            Ok(())
        }
        (slot, replacement) => {
            *slot = replacement;
            Ok(())
        }
    }
}

pub(crate) fn read_toml_value_file(path: &Path) -> Result<toml::Value, ConfigError> {
    let raw = read_file_bounded(path, MAX_CONFIG_FILE_BYTES).map_err(|err| match err {
        ReadBoundedError::Io(source) => ConfigError::Io {
            path: path.to_path_buf(),
            source,
        },
        ReadBoundedError::FileTooLarge { actual, max } => ConfigError::FileTooLarge {
            path: path.to_path_buf(),
            actual,
            max,
        },
    })?;
    let text = String::from_utf8(raw).map_err(|err| ConfigError::Io {
        path: path.to_path_buf(),
        source: io::Error::new(io::ErrorKind::InvalidData, err),
    })?;
    toml::from_str::<toml::Value>(&text).map_err(|source| ConfigError::Parse {
        path: path.to_path_buf(),
        source: Box::new(source),
    })
}

/// Loads layered TOML configuration for `mod_id` by reading immutable defaults from
/// `<mod_dir>/config.defaults.toml` and deep-merging `<config_override_dir>/<mod_id>.toml`
/// if present.
///
/// This function is strictly read-only and never modifies `<mod_dir>` or
/// `<config_override_dir>`.
pub fn load_mod_config<T: DeserializeOwned>(
    mod_dir: &Path,
    config_override_dir: &Path,
    mod_id: &str,
) -> Result<T, ConfigError> {
    validate_mod_id(mod_id)?;

    let defaults_path = mod_dir.join("config.defaults.toml");
    let mut merged = read_toml_value_file(&defaults_path)?;

    let override_path = config_override_dir.join(format!("{mod_id}.toml"));
    match read_toml_value_file(&override_path) {
        Ok(overlay) => {
            deep_merge_toml(&mut merged, overlay)?;
        }
        Err(ConfigError::Io { ref source, .. }) if source.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }

    merged
        .try_into::<T>()
        .map_err(|source| ConfigError::Deserialize {
            source: Box::new(source),
        })
}

/// Atomically persists user configuration overrides strictly to
/// `<config_override_dir>/<mod_id>.toml`, creating `config_override_dir` if absent.
///
/// Never touches the mod's read-only staging directory (compatible with MO2 USVFS).
pub fn save_user_config_override<T: Serialize>(
    config_override_dir: &Path,
    mod_id: &str,
    value: &T,
) -> Result<(), ConfigError> {
    validate_mod_id(mod_id)?;

    let serialized = toml::to_string_pretty(value).map_err(|source| ConfigError::Serialize {
        source: Box::new(source),
    })?;
    let target_path = config_override_dir.join(format!("{mod_id}.toml"));

    atomic_write_file(&target_path, serialized.as_bytes()).map_err(|source| ConfigError::Io {
        path: target_path,
        source,
    })
}
