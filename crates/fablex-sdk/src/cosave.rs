//! `<save_slot>.fablex` co-save sidecar container, IEEE 802.3 CRC32 integrity checks,
//! OOM-safe bounded parsing, and strict `<mod_id>:<slug>` namespace isolation.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::config::validate_mod_id;
use crate::fs_util::{atomic_write_file, read_file_bounded, ReadBoundedError};

/// File extension used for FableExt co-save sidecar files.
pub const COSAVE_EXTENSION: &str = "fablex";

/// 4-byte file header magic (`"FXCS"`).
pub const COSAVE_MAGIC: [u8; 4] = *b"FXCS";

/// Container revision written into the header (`1`).
///
/// The co-save format as a whole is `0.x` (unstable) until about a month after launch: a
/// breaking change bumps this number and older sidecars are rejected, not migrated.
pub const COSAVE_FORMAT_VERSION: u16 = 1;

/// Fixed 16-byte header length (`magic[4] + version[2] + flags[2] + entry_count[4] + crc32[4]`).
pub const COSAVE_HEADER_LEN: usize = 16;

/// Hard maximum byte size of a co-save sidecar file (64 MiB).
pub const MAX_COSAVE_FILE_BYTES: usize = 64 * 1024 * 1024;

/// Hard maximum number of entries in a co-save sidecar file.
pub const MAX_COSAVE_ENTRIES: usize = 65_536;

/// Maximum byte length of a full `<mod_id>:<slug>` namespaced key.
pub const MAX_COSAVE_KEY_BYTES: usize = 256;

/// Maximum byte length of a mod-local co-save slug.
pub const MAX_COSAVE_SLUG_BYTES: usize = 128;

/// Maximum byte length of a single co-save entry value (16 MiB).
pub const MAX_COSAVE_VALUE_BYTES: usize = 16 * 1024 * 1024;

/// Minimum serialized bytes for one record: `key_len(4) + min_key("ab:x", 4) + val_len(4)`.
const MIN_RECORD_BYTES: usize = 12;

/// Compile-time IEEE 802.3 CRC32 lookup table (reflected polynomial `0xEDB8_8320`).
const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

/// Computes the standard IEEE 802.3 CRC32 checksum of `bytes`.
#[must_use]
pub fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        let idx = ((crc ^ u32::from(b)) & 0xFF) as usize;
        crc = (crc >> 8) ^ CRC32_TABLE[idx];
    }
    !crc
}

/// Derives the `<save_slot>.fablex` sidecar path corresponding to a game save file.
#[must_use]
pub fn cosave_path_for_save(save_path: &Path) -> PathBuf {
    save_path.with_extension(COSAVE_EXTENSION)
}

/// Errors returned while validating, parsing, mutating, or persisting co-save sidecars.
#[derive(Debug, thiserror::Error)]
pub enum CoSaveError {
    /// Provided `mod_id` is invalid.
    #[error("invalid co-save mod_id '{mod_id}': {reason}")]
    InvalidModId {
        /// The rejected mod identifier.
        mod_id: String,
        /// Reason validation failed.
        reason: &'static str,
    },

    /// Provided mod-local co-save key slug is invalid.
    #[error("invalid co-save slug '{slug}': {reason}")]
    InvalidSlug {
        /// The rejected key slug.
        slug: String,
        /// Reason validation failed.
        reason: &'static str,
    },

    /// Stored key did not conform to `<mod_id>:<slug>`.
    #[error("invalid namespaced co-save key '{key}': {reason}")]
    InvalidNamespacedKey {
        /// The rejected full key.
        key: String,
        /// Reason validation failed.
        reason: &'static str,
    },

    /// Co-save container exceeded [`MAX_COSAVE_FILE_BYTES`].
    #[error("co-save size {actual} bytes exceeds maximum allowed {max} bytes")]
    FileTooLarge {
        /// Observed size in bytes.
        actual: u64,
        /// Hard limit in bytes.
        max: usize,
    },

    /// Single value exceeded [`MAX_COSAVE_VALUE_BYTES`].
    #[error("co-save value size {actual} bytes exceeds maximum allowed {max} bytes")]
    ValueTooLarge {
        /// Observed value size in bytes.
        actual: usize,
        /// Hard limit in bytes.
        max: usize,
    },

    /// Entry count exceeded [`MAX_COSAVE_ENTRIES`].
    #[error("co-save entry count {actual} exceeds maximum allowed {max}")]
    EntryLimitExceeded {
        /// Observed or requested entry count.
        actual: usize,
        /// Hard entry limit.
        max: usize,
    },

    /// Header did not begin with `FXCS`.
    #[error("invalid co-save magic header: expected FXCS, found {found:?}")]
    InvalidMagic {
        /// The 4 bytes read from offset 0.
        found: [u8; 4],
    },

    /// Header version is not supported by this reader.
    #[error("unsupported co-save format version {version} (expected {expected})")]
    UnsupportedVersion {
        /// Version number found in the header.
        version: u16,
        /// Expected supported version.
        expected: u16,
    },

    /// Header contained unknown non-zero flag bits.
    #[error("unsupported co-save flags 0x{flags:04x} (expected 0x0000)")]
    UnsupportedFlags {
        /// Unrecognized flags bitmask.
        flags: u16,
    },

    /// Computed IEEE CRC32 did not match the stored header checksum.
    #[error("co-save CRC32 mismatch: expected 0x{expected:08x}, computed 0x{actual:08x}")]
    ChecksumMismatch {
        /// Checksum recorded in the 16-byte header.
        expected: u32,
        /// Checksum computed over the payload bytes.
        actual: u32,
    },

    /// Container ended prematurely or declared lengths exceeding remaining bytes.
    #[error("truncated or out-of-bounds co-save data: {detail}")]
    Truncated {
        /// Description of the bounds failure.
        detail: &'static str,
    },

    /// Stored key bytes were not valid UTF-8.
    #[error("invalid UTF-8 in co-save key: {source}")]
    InvalidUtf8 {
        /// Underlying UTF-8 error.
        #[source]
        source: std::str::Utf8Error,
    },

    /// Container contained duplicate keys.
    #[error("duplicate co-save key '{key}'")]
    DuplicateKey {
        /// The duplicated key.
        key: String,
    },

    /// Container keys were not in strict ascending UTF-8 byte order.
    #[error("unsorted co-save key '{key}' following '{previous}'")]
    UnsortedKeys {
        /// Previous key encountered.
        previous: String,
        /// Out-of-order key encountered.
        key: String,
    },

    /// Unexpected trailing bytes remained after parsing all declared entries.
    #[error("unexpected {remaining} trailing byte(s) in co-save payload")]
    TrailingBytes {
        /// Count of unconsumed trailing bytes.
        remaining: usize,
    },

    /// JSON helper serialization or deserialization failure.
    #[error("co-save JSON error: {source}")]
    Json {
        /// Underlying `serde_json` error.
        #[source]
        source: serde_json::Error,
    },

    /// Filesystem I/O failure reading or saving a co-save sidecar.
    #[error("co-save I/O error at '{path}': {source}")]
    Io {
        /// Path of the co-save file.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: io::Error,
    },
}

/// Validates a mod-local co-save key slug (`1..=128` bytes of `[A-Za-z0-9_.-]`,
/// rejecting `:`, whitespace, control characters, slashes, `.`, and `..`).
pub fn validate_cosave_slug(slug: &str) -> Result<(), CoSaveError> {
    if slug.is_empty() || slug.len() > MAX_COSAVE_SLUG_BYTES {
        return Err(CoSaveError::InvalidSlug {
            slug: slug.to_owned(),
            reason: "slug must be between 1 and 128 ASCII bytes",
        });
    }
    if slug == "." || slug == ".." {
        return Err(CoSaveError::InvalidSlug {
            slug: slug.to_owned(),
            reason: "slug must not be '.' or '..'",
        });
    }
    if slug.contains(':') {
        return Err(CoSaveError::InvalidSlug {
            slug: slug.to_owned(),
            reason: "slug must not contain ':' (reserved for <mod_id>:<slug> namespace separator)",
        });
    }
    if !slug
        .bytes()
        .all(|b| matches!(b, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-'))
    {
        return Err(CoSaveError::InvalidSlug {
            slug: slug.to_owned(),
            reason: "slug may only contain ASCII alphanumeric characters, '_', '.', or '-'",
        });
    }
    Ok(())
}

/// Validates a full `<mod_id>:<slug>` namespaced key and returns `(mod_id, slug)`.
pub fn validate_namespaced_key(full_key: &str) -> Result<(&str, &str), CoSaveError> {
    if full_key.len() > MAX_COSAVE_KEY_BYTES {
        return Err(CoSaveError::InvalidNamespacedKey {
            key: full_key.to_owned(),
            reason: "key exceeds maximum allowed byte length",
        });
    }
    let Some((mod_id, slug)) = full_key.split_once(':') else {
        return Err(CoSaveError::InvalidNamespacedKey {
            key: full_key.to_owned(),
            reason: "key must contain a '<mod_id>:<slug>' namespace separator",
        });
    };
    validate_mod_id(mod_id).map_err(|err| CoSaveError::InvalidNamespacedKey {
        key: full_key.to_owned(),
        reason: match err {
            crate::config::ConfigError::InvalidModId { reason, .. } => reason,
            _ => "invalid mod_id prefix",
        },
    })?;
    validate_cosave_slug(slug).map_err(|err| CoSaveError::InvalidNamespacedKey {
        key: full_key.to_owned(),
        reason: match err {
            CoSaveError::InvalidSlug { reason, .. } => reason,
            _ => "invalid key slug",
        },
    })?;
    Ok((mod_id, slug))
}

fn validate_mod_id_for_cosave(mod_id: &str) -> Result<(), CoSaveError> {
    validate_mod_id(mod_id).map_err(|err| CoSaveError::InvalidModId {
        mod_id: mod_id.to_owned(),
        reason: match err {
            crate::config::ConfigError::InvalidModId { reason, .. } => reason,
            _ => "invalid mod_id",
        },
    })
}

/// In-memory representation of a `<save_slot>.fablex` co-save sidecar container.
///
/// Entries are stored in a [`BTreeMap`] keyed by strictly validated `<mod_id>:<slug>`
/// namespaced keys, guaranteeing deterministic byte-identical serialization independent
/// of insertion order.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CoSaveStore {
    entries: BTreeMap<String, Vec<u8>>,
}

impl CoSaveStore {
    /// Creates an empty co-save store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the total number of entries across all mods in this store.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if the store contains zero entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns a read-only view restricted strictly to `mod_id`'s namespace.
    pub fn scoped<'a>(&'a self, mod_id: &'a str) -> Result<ScopedCoSaveRef<'a>, CoSaveError> {
        validate_mod_id_for_cosave(mod_id)?;
        Ok(ScopedCoSaveRef {
            store: self,
            mod_id,
            prefix: format!("{mod_id}:"),
        })
    }

    /// Returns a mutable view restricted strictly to `mod_id`'s namespace.
    pub fn scoped_mut<'a>(&'a mut self, mod_id: &'a str) -> Result<ScopedCoSave<'a>, CoSaveError> {
        validate_mod_id_for_cosave(mod_id)?;
        Ok(ScopedCoSave {
            store: self,
            mod_id,
            prefix: format!("{mod_id}:"),
        })
    }

    /// Parses a binary `FXCS` v1 co-save container using OOM-safe bounded validation.
    ///
    /// Validates total size, header magic, version, flags, IEEE CRC32 checksum, and
    /// entry-count lower bounds BEFORE allocating any entry storage.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, CoSaveError> {
        if bytes.len() > MAX_COSAVE_FILE_BYTES {
            return Err(CoSaveError::FileTooLarge {
                actual: bytes.len() as u64,
                max: MAX_COSAVE_FILE_BYTES,
            });
        }
        if bytes.len() < COSAVE_HEADER_LEN {
            return Err(CoSaveError::Truncated {
                detail: "input shorter than 16-byte FXCS header",
            });
        }

        let magic: [u8; 4] = [bytes[0], bytes[1], bytes[2], bytes[3]];
        if magic != COSAVE_MAGIC {
            return Err(CoSaveError::InvalidMagic { found: magic });
        }

        let version = u16::from_le_bytes([bytes[4], bytes[5]]);
        if version != COSAVE_FORMAT_VERSION {
            return Err(CoSaveError::UnsupportedVersion {
                version,
                expected: COSAVE_FORMAT_VERSION,
            });
        }

        let flags = u16::from_le_bytes([bytes[6], bytes[7]]);
        if flags != 0 {
            return Err(CoSaveError::UnsupportedFlags { flags });
        }

        let entry_count = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
        let expected_crc = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);

        let payload = &bytes[COSAVE_HEADER_LEN..];
        let actual_crc = crc32_ieee(payload);
        if actual_crc != expected_crc {
            return Err(CoSaveError::ChecksumMismatch {
                expected: expected_crc,
                actual: actual_crc,
            });
        }

        if entry_count > MAX_COSAVE_ENTRIES {
            return Err(CoSaveError::EntryLimitExceeded {
                actual: entry_count,
                max: MAX_COSAVE_ENTRIES,
            });
        }

        let min_required_bytes = entry_count.checked_mul(MIN_RECORD_BYTES);
        if min_required_bytes.is_none_or(|min| min > payload.len()) {
            return Err(CoSaveError::Truncated {
                detail: "declared entry_count exceeds remaining payload capacity",
            });
        }

        let mut entries = BTreeMap::new();
        let mut pos = 0usize;
        let mut prev_key: Option<String> = None;

        for _ in 0..entry_count {
            let remaining = payload.len().saturating_sub(pos);
            if remaining < 4 {
                return Err(CoSaveError::Truncated {
                    detail: "unexpected EOF reading key_len",
                });
            }
            let key_len = u32::from_le_bytes([
                payload[pos],
                payload[pos + 1],
                payload[pos + 2],
                payload[pos + 3],
            ]) as usize;
            pos += 4;

            if key_len > MAX_COSAVE_KEY_BYTES {
                return Err(CoSaveError::InvalidNamespacedKey {
                    key: format!("<{key_len}-byte key>"),
                    reason: "key length exceeds MAX_COSAVE_KEY_BYTES",
                });
            }
            if key_len > payload.len().saturating_sub(pos) {
                return Err(CoSaveError::Truncated {
                    detail: "declared key_len exceeds remaining payload bytes",
                });
            }
            let key_bytes = &payload[pos..pos + key_len];
            pos += key_len;

            let key_str = std::str::from_utf8(key_bytes)
                .map_err(|source| CoSaveError::InvalidUtf8 { source })?;
            validate_namespaced_key(key_str)?;

            if let Some(ref prev) = prev_key {
                match key_str.cmp(prev.as_str()) {
                    std::cmp::Ordering::Equal => {
                        return Err(CoSaveError::DuplicateKey {
                            key: key_str.to_owned(),
                        });
                    }
                    std::cmp::Ordering::Less => {
                        return Err(CoSaveError::UnsortedKeys {
                            previous: prev.clone(),
                            key: key_str.to_owned(),
                        });
                    }
                    std::cmp::Ordering::Greater => {}
                }
            }

            if payload.len().saturating_sub(pos) < 4 {
                return Err(CoSaveError::Truncated {
                    detail: "unexpected EOF reading val_len",
                });
            }
            let val_len = u32::from_le_bytes([
                payload[pos],
                payload[pos + 1],
                payload[pos + 2],
                payload[pos + 3],
            ]) as usize;
            pos += 4;

            if val_len > MAX_COSAVE_VALUE_BYTES {
                return Err(CoSaveError::ValueTooLarge {
                    actual: val_len,
                    max: MAX_COSAVE_VALUE_BYTES,
                });
            }
            if val_len > payload.len().saturating_sub(pos) {
                return Err(CoSaveError::Truncated {
                    detail: "declared val_len exceeds remaining payload bytes",
                });
            }
            let val_bytes = payload[pos..pos + val_len].to_vec();
            pos += val_len;

            let key_owned = key_str.to_owned();
            prev_key = Some(key_owned.clone());
            entries.insert(key_owned, val_bytes);
        }

        if pos != payload.len() {
            return Err(CoSaveError::TrailingBytes {
                remaining: payload.len() - pos,
            });
        }

        Ok(Self { entries })
    }

    /// Serializes this store into canonical `FXCS` v1 binary format with IEEE CRC32.
    pub fn to_bytes(&self) -> Result<Vec<u8>, CoSaveError> {
        if self.entries.len() > MAX_COSAVE_ENTRIES {
            return Err(CoSaveError::EntryLimitExceeded {
                actual: self.entries.len(),
                max: MAX_COSAVE_ENTRIES,
            });
        }

        let mut total_size = COSAVE_HEADER_LEN;
        for (key, val) in &self.entries {
            validate_namespaced_key(key)?;
            if val.len() > MAX_COSAVE_VALUE_BYTES {
                return Err(CoSaveError::ValueTooLarge {
                    actual: val.len(),
                    max: MAX_COSAVE_VALUE_BYTES,
                });
            }
            let record_len = 4usize
                .checked_add(key.len())
                .and_then(|n| n.checked_add(4))
                .and_then(|n| n.checked_add(val.len()));
            let Some(next_total) = record_len.and_then(|r| total_size.checked_add(r)) else {
                return Err(CoSaveError::FileTooLarge {
                    actual: u64::MAX,
                    max: MAX_COSAVE_FILE_BYTES,
                });
            };
            if next_total > MAX_COSAVE_FILE_BYTES {
                return Err(CoSaveError::FileTooLarge {
                    actual: next_total as u64,
                    max: MAX_COSAVE_FILE_BYTES,
                });
            }
            total_size = next_total;
        }

        let mut out = Vec::with_capacity(total_size);
        out.extend_from_slice(&COSAVE_MAGIC);
        out.extend_from_slice(&COSAVE_FORMAT_VERSION.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        let entry_count =
            u32::try_from(self.entries.len()).map_err(|_| CoSaveError::EntryLimitExceeded {
                actual: self.entries.len(),
                max: MAX_COSAVE_ENTRIES,
            })?;
        out.extend_from_slice(&entry_count.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // CRC32 placeholder

        for (key, val) in &self.entries {
            let key_len =
                u32::try_from(key.len()).map_err(|_| CoSaveError::InvalidNamespacedKey {
                    key: key.clone(),
                    reason: "key length overflows u32",
                })?;
            let val_len = u32::try_from(val.len()).map_err(|_| CoSaveError::ValueTooLarge {
                actual: val.len(),
                max: MAX_COSAVE_VALUE_BYTES,
            })?;
            out.extend_from_slice(&key_len.to_le_bytes());
            out.extend_from_slice(key.as_bytes());
            out.extend_from_slice(&val_len.to_le_bytes());
            out.extend_from_slice(val);
        }

        let crc = crc32_ieee(&out[COSAVE_HEADER_LEN..]);
        out[12..16].copy_from_slice(&crc.to_le_bytes());
        Ok(out)
    }

    /// Loads and validates a co-save sidecar directly from `path`.
    pub fn load_from_file(path: &Path) -> Result<Self, CoSaveError> {
        let bytes = read_file_bounded(path, MAX_COSAVE_FILE_BYTES).map_err(|err| match err {
            ReadBoundedError::Io(source) => CoSaveError::Io {
                path: path.to_path_buf(),
                source,
            },
            ReadBoundedError::FileTooLarge { actual, max } => {
                CoSaveError::FileTooLarge { actual, max }
            }
        })?;
        Self::from_bytes(&bytes)
    }

    /// Loads a co-save sidecar from `path`, returning an empty store ONLY if the file
    /// does not exist. Corrupt or unreadable files always return `Err`.
    pub fn load_or_new(path: &Path) -> Result<Self, CoSaveError> {
        match Self::load_from_file(path) {
            Ok(store) => Ok(store),
            Err(CoSaveError::Io { ref source, .. }) if source.kind() == io::ErrorKind::NotFound => {
                Ok(Self::new())
            }
            Err(err) => Err(err),
        }
    }

    /// Atomically persists this co-save store to `path` via sibling temp + sync + rename.
    pub fn save_to_file(&self, path: &Path) -> Result<(), CoSaveError> {
        let bytes = self.to_bytes()?;
        atomic_write_file(path, &bytes).map_err(|source| CoSaveError::Io {
            path: path.to_path_buf(),
            source,
        })
    }

    /// Loads the `<save_slot>.fablex` sidecar paired with `save_path`.
    pub fn load_for_save(save_path: &Path) -> Result<Self, CoSaveError> {
        let sidecar = cosave_path_for_save(save_path);
        Self::load_from_file(&sidecar)
    }

    /// Loads the `<save_slot>.fablex` sidecar paired with `save_path`, or creates a new
    /// empty store if the sidecar file does not yet exist.
    pub fn load_or_new_for_save(save_path: &Path) -> Result<Self, CoSaveError> {
        let sidecar = cosave_path_for_save(save_path);
        Self::load_or_new(&sidecar)
    }

    /// Atomically writes this co-save store to the `<save_slot>.fablex` sidecar paired
    /// with `save_path`.
    pub fn save_for_save(&self, save_path: &Path) -> Result<(), CoSaveError> {
        let sidecar = cosave_path_for_save(save_path);
        self.save_to_file(&sidecar)
    }
}

/// Read-only namespace-isolated view into a [`CoSaveStore`] for a single `mod_id`.
#[derive(Debug)]
pub struct ScopedCoSaveRef<'a> {
    store: &'a CoSaveStore,
    mod_id: &'a str,
    prefix: String,
}

impl<'a> ScopedCoSaveRef<'a> {
    /// Returns the `mod_id` owning this namespace view.
    #[must_use]
    pub fn mod_id(&self) -> &'a str {
        self.mod_id
    }

    /// Reads the raw bytes stored at `<mod_id>:<slug>`, if present.
    pub fn get(&self, slug: &str) -> Result<Option<&'a [u8]>, CoSaveError> {
        validate_cosave_slug(slug)?;
        let full_key = format!("{}{slug}", self.prefix);
        Ok(self.store.entries.get(&full_key).map(Vec::as_slice))
    }

    /// Deserializes a JSON payload stored at `<mod_id>:<slug>`, if present.
    pub fn get_json<T: DeserializeOwned>(&self, slug: &str) -> Result<Option<T>, CoSaveError> {
        match self.get(slug)? {
            Some(bytes) => serde_json::from_slice(bytes)
                .map(Some)
                .map_err(|source| CoSaveError::Json { source }),
            None => Ok(None),
        }
    }

    /// Returns all sorted slugs belonging strictly to `self.mod_id` (prefix stripped).
    #[must_use]
    pub fn keys(&self) -> Vec<&'a str> {
        self.store
            .entries
            .keys()
            .filter_map(|k| k.strip_prefix(&self.prefix))
            .collect()
    }
}

/// Mutable namespace-isolated view into a [`CoSaveStore`] for a single `mod_id`.
#[derive(Debug)]
pub struct ScopedCoSave<'a> {
    store: &'a mut CoSaveStore,
    mod_id: &'a str,
    prefix: String,
}

impl<'a> ScopedCoSave<'a> {
    /// Returns the `mod_id` owning this namespace view.
    #[must_use]
    pub fn mod_id(&self) -> &'a str {
        self.mod_id
    }

    /// Reads the raw bytes stored at `<mod_id>:<slug>`, if present.
    pub fn get(&self, slug: &str) -> Result<Option<&[u8]>, CoSaveError> {
        validate_cosave_slug(slug)?;
        let full_key = format!("{}{slug}", self.prefix);
        Ok(self.store.entries.get(&full_key).map(Vec::as_slice))
    }

    /// Deserializes a JSON payload stored at `<mod_id>:<slug>`, if present.
    pub fn get_json<T: DeserializeOwned>(&self, slug: &str) -> Result<Option<T>, CoSaveError> {
        match self.get(slug)? {
            Some(bytes) => serde_json::from_slice(bytes)
                .map(Some)
                .map_err(|source| CoSaveError::Json { source }),
            None => Ok(None),
        }
    }

    /// Writes `value` into `<mod_id>:<slug>`, enforcing value size and entry count caps.
    pub fn set(&mut self, slug: &str, value: impl Into<Vec<u8>>) -> Result<(), CoSaveError> {
        validate_cosave_slug(slug)?;
        let bytes = value.into();
        if bytes.len() > MAX_COSAVE_VALUE_BYTES {
            return Err(CoSaveError::ValueTooLarge {
                actual: bytes.len(),
                max: MAX_COSAVE_VALUE_BYTES,
            });
        }
        let full_key = format!("{}{slug}", self.prefix);
        if full_key.len() > MAX_COSAVE_KEY_BYTES {
            return Err(CoSaveError::InvalidNamespacedKey {
                key: full_key,
                reason: "full namespaced key exceeds MAX_COSAVE_KEY_BYTES",
            });
        }
        if !self.store.entries.contains_key(&full_key)
            && self.store.entries.len() >= MAX_COSAVE_ENTRIES
        {
            return Err(CoSaveError::EntryLimitExceeded {
                actual: self.store.entries.len() + 1,
                max: MAX_COSAVE_ENTRIES,
            });
        }
        self.store.entries.insert(full_key, bytes);
        Ok(())
    }

    /// Serializes `value` as JSON and writes it to `<mod_id>:<slug>`.
    pub fn set_json<T: Serialize>(&mut self, slug: &str, value: &T) -> Result<(), CoSaveError> {
        let bytes = serde_json::to_vec(value).map_err(|source| CoSaveError::Json { source })?;
        self.set(slug, bytes)
    }

    /// Deletes `<mod_id>:<slug>`, returning `true` if a value was removed.
    pub fn delete(&mut self, slug: &str) -> Result<bool, CoSaveError> {
        validate_cosave_slug(slug)?;
        let full_key = format!("{}{slug}", self.prefix);
        Ok(self.store.entries.remove(&full_key).is_some())
    }

    /// Removes all entries belonging strictly to `self.mod_id`, leaving all other mods intact.
    pub fn clear(&mut self) {
        self.store
            .entries
            .retain(|k, _| !k.starts_with(&self.prefix));
    }

    /// Returns all sorted slugs belonging strictly to `self.mod_id` (prefix stripped).
    #[must_use]
    pub fn keys(&self) -> Vec<&str> {
        self.store
            .entries
            .keys()
            .filter_map(|k| k.strip_prefix(&self.prefix))
            .collect()
    }
}
