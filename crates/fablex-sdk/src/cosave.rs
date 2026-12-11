//! `<save_slot>.fablex` co-save sidecar container, IEEE 802.3 CRC32 integrity checks,
//! OOM-safe bounded parsing, and strict `<mod_id>:<slug>` namespace isolation.
//!
//! Format version 2 adds per-actor data (`(actor, mod_id, slug)` keys), a ledger of when each
//! mod was last installed (orphan cleanup), and a table for actor IDs the core issues itself.
//! Version 1 files load with those sections empty; writes are always version 2.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::config::validate_mod_id;
use crate::fs_util::{atomic_write_file, read_file_bounded, ReadBoundedError};

/// File extension used for FableExt co-save sidecar files.
pub const COSAVE_EXTENSION: &str = "fablex";

/// Reserved key of the per-save character seed in the core-issued ID table.
const CHARACTER_SEED_KEY: &[u8] = b"\0fablex.character.seed";

/// Reserved key prefix of content ID rows (`<prefix><mod_id>:<name>` to engine number) in the
/// core-issued ID table. Starts with a NUL byte, so no engine identity can use it.
const CONTENT_ID_PREFIX: &[u8] = b"\0fablex.content:";

/// 4-byte file header magic (`"FXCS"`).
pub const COSAVE_MAGIC: [u8; 4] = *b"FXCS";

/// Container revision written into the header (`2`).
///
/// The co-save format as a whole is `0.x` (unstable) until about a month after launch.
/// Version 1 files still load (as version 2 with empty actor, ledger and issued-ID
/// sections); a file newer than this reader is rejected, never overwritten silently.
pub const COSAVE_FORMAT_VERSION: u16 = 2;

/// The first container revision (global `<mod_id>:<slug>` entries only). Still readable.
pub const COSAVE_FORMAT_VERSION_V1: u16 = 1;

/// Hard maximum number of per-actor entries in one co-save.
pub const MAX_COSAVE_ACTOR_ENTRIES: usize = 1 << 20;

/// Default cap on one mod's data for one actor (64 KiB).
pub const DEFAULT_ACTOR_BYTES_PER_ACTOR: usize = 64 * 1024;

/// Default cap on one mod's per-actor data across all actors (8 MiB).
pub const DEFAULT_ACTOR_BYTES_PER_MOD: usize = 8 * 1024 * 1024;

/// Default number of saves an uninstalled mod's data is kept for (`[cosave] orphan_keep_saves`).
pub const DEFAULT_ORPHAN_KEEP_SAVES: u64 = 20;

/// Maximum length of a key in the issued-ID table.
const MAX_ISSUED_KEY_BYTES: usize = 256;

/// Minimum bytes of a v2 actor record: `actor(8) + mod_len(1) + mod(2) + slug_len(1) + slug(1) + val_len(4)`.
const MIN_ACTOR_RECORD_BYTES: usize = 17;
/// Minimum bytes of a ledger record: `mod_len(1) + mod(2) + last_seen(8)`.
const MIN_LEDGER_RECORD_BYTES: usize = 11;
/// Minimum bytes of an issued-ID record: `key_len(2) + key(1) + id(8)`.
const MIN_ISSUED_RECORD_BYTES: usize = 11;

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

    /// Actor ID `0` is reserved for "no actor".
    #[error("invalid actor ID 0 in co-save")]
    InvalidActor,

    /// A per-actor size limit would be exceeded.
    #[error("co-save per-actor data for mod '{mod_id}' would be {actual} bytes, over the {scope} limit of {max} bytes")]
    ActorQuotaExceeded {
        /// The mod writing.
        mod_id: String,
        /// `"per actor"` or `"per mod"`.
        scope: &'static str,
        /// Size after the write.
        actual: usize,
        /// The limit.
        max: usize,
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
    /// Per-actor data keyed `(actor, mod_id, slug)`, so a sweep by actor is a range scan.
    actor_entries: BTreeMap<(u64, String, String), Vec<u8>>,
    /// Running count of saves written through [`CoSaveStore::prepare_for_save`].
    save_counter: u64,
    /// Per mod: the save counter when the mod was last seen installed.
    mod_ledger: BTreeMap<String, u64>,
    /// Next sequence number for a core-issued actor ID.
    next_issued_id: u64,
    /// Engine-side identity bytes to core-issued actor ID (empty until the engine side exists).
    issued_ids: BTreeMap<Vec<u8>, u64>,
    limits: ActorLimits,
}

/// Size limits on per-actor data. Not stored in the file; set by the runtime from
/// `[cosave]` in `fablex.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActorLimits {
    /// Cap on one mod's data for one actor.
    pub bytes_per_actor: usize,
    /// Cap on one mod's per-actor data across all actors.
    pub bytes_per_mod: usize,
}

impl Default for ActorLimits {
    fn default() -> Self {
        Self {
            bytes_per_actor: DEFAULT_ACTOR_BYTES_PER_ACTOR,
            bytes_per_mod: DEFAULT_ACTOR_BYTES_PER_MOD,
        }
    }
}

/// What [`CoSaveStore::prepare_for_save`] removed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SaveSweepReport {
    /// Per-actor entries dropped because their actor is no longer live.
    pub dropped_actor_entries: usize,
    /// Distinct actors whose data was dropped.
    pub dropped_actors: usize,
    /// Uninstalled mods whose data was dropped after the keep window, with entry counts.
    pub dropped_orphan_mods: BTreeMap<String, usize>,
    /// Uninstalled mods whose data is still kept, with saves left before it is dropped.
    pub kept_orphan_mods: BTreeMap<String, u64>,
}

fn record_bytes(slug: &str, val: &[u8]) -> usize {
    slug.len() + val.len()
}

/// Little-endian bounded reader over a co-save payload.
struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    fn take(&mut self, n: usize, detail: &'static str) -> Result<&'a [u8], CoSaveError> {
        if n > self.remaining() {
            return Err(CoSaveError::Truncated { detail });
        }
        let out = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(out)
    }

    fn u8(&mut self, detail: &'static str) -> Result<u8, CoSaveError> {
        Ok(self.take(1, detail)?[0])
    }

    fn u16(&mut self, detail: &'static str) -> Result<u16, CoSaveError> {
        let b = self.take(2, detail)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self, detail: &'static str) -> Result<u32, CoSaveError> {
        let b = self.take(4, detail)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self, detail: &'static str) -> Result<u64, CoSaveError> {
        let b = self.take(8, detail)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Ok(u64::from_le_bytes(a))
    }

    fn str_u8(&mut self, detail: &'static str) -> Result<&'a str, CoSaveError> {
        let len = self.u8(detail)? as usize;
        let bytes = self.take(len, detail)?;
        std::str::from_utf8(bytes).map_err(|source| CoSaveError::InvalidUtf8 { source })
    }

    /// Checks that `count` records of at least `min` bytes can fit before allocating.
    fn check_count(
        &self,
        count: usize,
        min: usize,
        detail: &'static str,
    ) -> Result<(), CoSaveError> {
        if count
            .checked_mul(min)
            .is_none_or(|need| need > self.remaining())
        {
            return Err(CoSaveError::Truncated { detail });
        }
        Ok(())
    }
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

    /// Parses a binary `FXCS` v1 or v2 co-save container using OOM-safe bounded validation.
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
        if version != COSAVE_FORMAT_VERSION && version != COSAVE_FORMAT_VERSION_V1 {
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
        // Version 1 ends after the global records; version 2 has at least 24 more bytes.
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

        let mut store = Self {
            entries,
            ..Self::default()
        };
        if version == COSAVE_FORMAT_VERSION {
            let mut rd = Reader { buf: payload, pos };
            store.read_v2_sections(&mut rd)?;
            pos = rd.pos;
        }

        if pos != payload.len() {
            return Err(CoSaveError::TrailingBytes {
                remaining: payload.len() - pos,
            });
        }

        Ok(store)
    }

    fn read_v2_sections(&mut self, rd: &mut Reader<'_>) -> Result<(), CoSaveError> {
        // Actor entries, strictly ascending by (actor, mod_id, slug).
        let count = rd.u32("unexpected EOF reading actor entry count")? as usize;
        if count > MAX_COSAVE_ACTOR_ENTRIES {
            return Err(CoSaveError::EntryLimitExceeded {
                actual: count,
                max: MAX_COSAVE_ACTOR_ENTRIES,
            });
        }
        rd.check_count(
            count,
            MIN_ACTOR_RECORD_BYTES,
            "declared actor entry count exceeds remaining payload",
        )?;
        let mut prev: Option<(u64, String, String)> = None;
        for _ in 0..count {
            let actor = rd.u64("unexpected EOF reading actor ID")?;
            if actor == 0 {
                return Err(CoSaveError::InvalidActor);
            }
            let mod_id = rd.str_u8("unexpected EOF reading actor entry mod_id")?;
            validate_mod_id_for_cosave(mod_id)?;
            let slug = rd.str_u8("unexpected EOF reading actor entry slug")?;
            validate_cosave_slug(slug)?;
            let val_len = rd.u32("unexpected EOF reading actor entry value length")? as usize;
            if val_len > MAX_COSAVE_VALUE_BYTES {
                return Err(CoSaveError::ValueTooLarge {
                    actual: val_len,
                    max: MAX_COSAVE_VALUE_BYTES,
                });
            }
            let val = rd.take(
                val_len,
                "declared actor value length exceeds remaining payload",
            )?;
            let key = (actor, mod_id.to_owned(), slug.to_owned());
            if let Some(ref p) = prev {
                if &key <= p {
                    let shown = format!("{actor}/{mod_id}:{slug}");
                    return Err(if &key == p {
                        CoSaveError::DuplicateKey { key: shown }
                    } else {
                        CoSaveError::UnsortedKeys {
                            previous: format!("{}/{}:{}", p.0, p.1, p.2),
                            key: shown,
                        }
                    });
                }
            }
            prev = Some(key.clone());
            self.actor_entries.insert(key, val.to_vec());
        }

        // Mod ledger.
        self.save_counter = rd.u64("unexpected EOF reading save counter")?;
        let count = rd.u32("unexpected EOF reading ledger count")? as usize;
        rd.check_count(
            count,
            MIN_LEDGER_RECORD_BYTES,
            "declared ledger count exceeds remaining payload",
        )?;
        let mut prev_mod: Option<String> = None;
        for _ in 0..count {
            let mod_id = rd.str_u8("unexpected EOF reading ledger mod_id")?;
            validate_mod_id_for_cosave(mod_id)?;
            let seen = rd.u64("unexpected EOF reading ledger save number")?;
            if prev_mod.as_deref().is_some_and(|p| mod_id <= p) {
                return Err(CoSaveError::UnsortedKeys {
                    previous: prev_mod.unwrap_or_default(),
                    key: mod_id.to_owned(),
                });
            }
            prev_mod = Some(mod_id.to_owned());
            self.mod_ledger.insert(mod_id.to_owned(), seen);
        }

        // Core-issued actor IDs.
        self.next_issued_id = rd.u64("unexpected EOF reading next issued ID")?;
        let count = rd.u32("unexpected EOF reading issued ID count")? as usize;
        rd.check_count(
            count,
            MIN_ISSUED_RECORD_BYTES,
            "declared issued ID count exceeds remaining payload",
        )?;
        let mut prev_key: Option<Vec<u8>> = None;
        for _ in 0..count {
            let len = rd.u16("unexpected EOF reading issued ID key length")? as usize;
            if len == 0 || len > MAX_ISSUED_KEY_BYTES {
                return Err(CoSaveError::Truncated {
                    detail: "issued ID key length out of range",
                });
            }
            let key = rd.take(
                len,
                "declared issued ID key length exceeds remaining payload",
            )?;
            let id = rd.u64("unexpected EOF reading issued ID")?;
            if prev_key.as_deref().is_some_and(|p| key <= p) {
                return Err(CoSaveError::UnsortedKeys {
                    previous: "<issued id key>".to_owned(),
                    key: "<issued id key>".to_owned(),
                });
            }
            prev_key = Some(key.to_vec());
            self.issued_ids.insert(key.to_vec(), id);
        }
        Ok(())
    }

    fn write_v2_sections(&self, out: &mut Vec<u8>) -> Result<(), CoSaveError> {
        out.extend_from_slice(&(self.actor_entries.len() as u32).to_le_bytes());
        for ((actor, mod_id, slug), val) in &self.actor_entries {
            out.extend_from_slice(&actor.to_le_bytes());
            out.push(mod_id.len() as u8);
            out.extend_from_slice(mod_id.as_bytes());
            out.push(slug.len() as u8);
            out.extend_from_slice(slug.as_bytes());
            out.extend_from_slice(&(val.len() as u32).to_le_bytes());
            out.extend_from_slice(val);
        }
        out.extend_from_slice(&self.save_counter.to_le_bytes());
        out.extend_from_slice(&(self.mod_ledger.len() as u32).to_le_bytes());
        for (mod_id, seen) in &self.mod_ledger {
            out.push(mod_id.len() as u8);
            out.extend_from_slice(mod_id.as_bytes());
            out.extend_from_slice(&seen.to_le_bytes());
        }
        out.extend_from_slice(&self.next_issued_id.to_le_bytes());
        out.extend_from_slice(&(self.issued_ids.len() as u32).to_le_bytes());
        for (key, id) in &self.issued_ids {
            out.extend_from_slice(&(key.len() as u16).to_le_bytes());
            out.extend_from_slice(key);
            out.extend_from_slice(&id.to_le_bytes());
        }
        if out.len() > MAX_COSAVE_FILE_BYTES {
            return Err(CoSaveError::FileTooLarge {
                actual: out.len() as u64,
                max: MAX_COSAVE_FILE_BYTES,
            });
        }
        Ok(())
    }

    /// Sets the per-actor size limits (not stored in the file).
    pub fn set_actor_limits(&mut self, limits: ActorLimits) {
        self.limits = limits;
    }

    /// Returns the per-actor size limits in force.
    #[must_use]
    pub fn actor_limits(&self) -> ActorLimits {
        self.limits
    }

    /// Total number of per-actor entries across all mods.
    #[must_use]
    pub fn actor_entry_count(&self) -> usize {
        self.actor_entries.len()
    }

    /// Bytes of per-actor data `mod_id` holds (slugs plus values), for the console `perf`
    /// command and the per-mod limit.
    #[must_use]
    pub fn mod_actor_bytes(&self, mod_id: &str) -> usize {
        self.actor_entries
            .iter()
            .filter(|((_, m, _), _)| m == mod_id)
            .map(|((_, _, slug), v)| record_bytes(slug, v))
            .sum()
    }

    /// Bytes of global data `mod_id` holds (keys plus values).
    #[must_use]
    pub fn mod_global_bytes(&self, mod_id: &str) -> usize {
        let prefix = format!("{mod_id}:");
        self.entries
            .iter()
            .filter(|(k, _)| k.starts_with(&prefix))
            .map(|(k, v)| k.len() + v.len())
            .sum()
    }

    /// Every mod that has any data in this co-save (global or per-actor), sorted.
    #[must_use]
    pub fn mods_with_data(&self) -> BTreeSet<String> {
        let mut out: BTreeSet<String> = self
            .entries
            .keys()
            .filter_map(|k| k.split_once(':').map(|(m, _)| m.to_owned()))
            .collect();
        out.extend(self.actor_entries.keys().map(|(_, m, _)| m.clone()));
        out
    }

    /// Number of saves written through [`Self::prepare_for_save`].
    #[must_use]
    pub fn save_counter(&self) -> u64 {
        self.save_counter
    }

    /// Runs the save-time cleanup, then counts this save. Call right before writing.
    ///
    /// - `installed`: every mod installed now (enabled or disabled for this session). A mod
    ///   with data that is not installed is an orphan: its data is kept, unreadable by other
    ///   mods, for `orphan_keep_saves` saves, then dropped. Reinstalling within the window
    ///   restores everything.
    /// - `live_actors`: every actor live in the world, or `None` when the bridge cannot
    ///   enumerate. Per-actor entries for actors not in the list are dropped. With `None`
    ///   nothing is dropped: data is deleted only on positive knowledge.
    pub fn prepare_for_save(
        &mut self,
        installed: &BTreeSet<String>,
        live_actors: Option<&BTreeSet<u64>>,
        orphan_keep_saves: u64,
    ) -> SaveSweepReport {
        let mut report = SaveSweepReport::default();
        self.save_counter = self.save_counter.saturating_add(1);
        let now = self.save_counter;

        if let Some(live) = live_actors {
            let mut dropped_actors = BTreeSet::new();
            self.actor_entries.retain(|(actor, _, _), _| {
                let keep = live.contains(actor);
                if !keep {
                    dropped_actors.insert(*actor);
                    report.dropped_actor_entries += 1;
                }
                keep
            });
            report.dropped_actors = dropped_actors.len();
        }

        for m in installed {
            if self.mod_ledger.contains_key(m) || self.mods_with_data().contains(m) {
                self.mod_ledger.insert(m.clone(), now);
            }
        }
        for m in self.mods_with_data() {
            if installed.contains(&m) {
                continue;
            }
            // First time seen missing (or a version 1 file): the window starts now.
            let last_seen = *self.mod_ledger.entry(m.clone()).or_insert(now - 1);
            let missing_for = now.saturating_sub(last_seen);
            if missing_for > orphan_keep_saves {
                let prefix = format!("{m}:");
                let before = self.entries.len() + self.actor_entries.len();
                self.entries.retain(|k, _| !k.starts_with(&prefix));
                self.actor_entries.retain(|(_, mod_id, _), _| mod_id != &m);
                let removed = before - (self.entries.len() + self.actor_entries.len());
                self.mod_ledger.remove(&m);
                report.dropped_orphan_mods.insert(m, removed);
            } else {
                report
                    .kept_orphan_mods
                    .insert(m, orphan_keep_saves + 1 - missing_for);
            }
        }
        // Ledger rows for mods that are neither installed nor holding data are dead weight.
        let with_data = self.mods_with_data();
        self.mod_ledger
            .retain(|m, _| installed.contains(m) || with_data.contains(m));
        report
    }

    /// Per-save seed for stable character rule picks (`chance` conditions and weighted
    /// choices). Created on first use from the clock and saved with the co-save, so the same
    /// actor gets the same pick on every load of this save while a new game gets a fresh mix.
    ///
    /// Stored in the core section of the file under a reserved key that no engine identity can
    /// use (it starts with a NUL byte), so the file format does not change.
    pub fn character_seed(&mut self) -> u64 {
        if let Some(&seed) = self.issued_ids.get(CHARACTER_SEED_KEY) {
            return seed;
        }
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        let mut z = nanos ^ ((self as *const Self as usize as u64).rotate_left(32));
        z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        let seed = (z ^ (z >> 31)).max(1);
        self.issued_ids.insert(CHARACTER_SEED_KEY.to_vec(), seed);
        seed
    }

    /// Sets the character seed (tests and tools).
    pub fn set_character_seed(&mut self, seed: u64) {
        self.issued_ids.insert(CHARACTER_SEED_KEY.to_vec(), seed);
    }

    /// Content ID rows this save holds: full `<mod_id>:<name>` ID to engine number.
    #[must_use]
    pub fn content_ids(&self) -> BTreeMap<String, u32> {
        self.issued_ids
            .range(CONTENT_ID_PREFIX.to_vec()..)
            .take_while(|(k, _)| k.starts_with(CONTENT_ID_PREFIX))
            .filter_map(|(k, &v)| {
                let id = std::str::from_utf8(&k[CONTENT_ID_PREFIX.len()..]).ok()?;
                Some((id.to_owned(), u32::try_from(v).ok()?))
            })
            .collect()
    }

    /// Replaces the content ID rows with `rows`. IDs too long for a key are skipped.
    pub fn set_content_ids(&mut self, rows: &BTreeMap<String, u32>) {
        self.issued_ids
            .retain(|k, _| !k.starts_with(CONTENT_ID_PREFIX));
        for (id, &raw) in rows {
            let mut key = CONTENT_ID_PREFIX.to_vec();
            key.extend_from_slice(id.as_bytes());
            if key.len() <= MAX_ISSUED_KEY_BYTES {
                self.issued_ids.insert(key, u64::from(raw));
            }
        }
    }

    /// Issues (or returns the already issued) core actor ID for engine identity `key`.
    ///
    /// For actors the game gives no stable ID. The returned value has the top bit set
    /// (`PersistentActorId::CORE_ISSUED_BIT`). Empty keys or keys over 256 bytes are refused.
    pub fn issue_actor_id(&mut self, key: &[u8]) -> Option<u64> {
        if key.is_empty() || key.len() > MAX_ISSUED_KEY_BYTES {
            return None;
        }
        if let Some(&id) = self.issued_ids.get(key) {
            return Some(id);
        }
        self.next_issued_id = self.next_issued_id.max(1);
        let id = self.next_issued_id | (1 << 63);
        self.next_issued_id += 1;
        self.issued_ids.insert(key.to_vec(), id);
        Some(id)
    }

    /// Serializes this store into canonical `FXCS` v2 binary format with IEEE CRC32.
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

        self.write_v2_sections(&mut out)?;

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

    /// Read-only view of this mod's data for one actor (a persistent actor ID, not `0`).
    pub fn actor(&self, actor: u64) -> Result<ActorCoSaveRef<'a>, CoSaveError> {
        if actor == 0 {
            return Err(CoSaveError::InvalidActor);
        }
        Ok(ActorCoSaveRef {
            store: self.store,
            mod_id: self.mod_id,
            actor,
        })
    }

    /// Sorted actor IDs this mod holds data for.
    #[must_use]
    pub fn actor_ids(&self) -> Vec<u64> {
        actor_ids_of(self.store, self.mod_id)
    }
}

fn actor_ids_of(store: &CoSaveStore, mod_id: &str) -> Vec<u64> {
    let mut out: Vec<u64> = store
        .actor_entries
        .keys()
        .filter(|(_, m, _)| m == mod_id)
        .map(|(a, _, _)| *a)
        .collect();
    out.dedup();
    out
}

fn actor_range<'s>(
    store: &'s CoSaveStore,
    actor: u64,
    mod_id: &'s str,
) -> impl Iterator<Item = (&'s (u64, String, String), &'s Vec<u8>)> + 's {
    store
        .actor_entries
        .range((actor, mod_id.to_owned(), String::new())..)
        .take_while(move |((a, m, _), _)| *a == actor && m == mod_id)
}

/// Read-only view of one mod's data for one actor.
#[derive(Debug)]
pub struct ActorCoSaveRef<'a> {
    store: &'a CoSaveStore,
    mod_id: &'a str,
    actor: u64,
}

impl<'a> ActorCoSaveRef<'a> {
    /// The actor this view is for.
    #[must_use]
    pub fn actor(&self) -> u64 {
        self.actor
    }

    /// Reads the bytes stored at `slug` for this actor.
    pub fn get(&self, slug: &str) -> Result<Option<&'a [u8]>, CoSaveError> {
        validate_cosave_slug(slug)?;
        Ok(self
            .store
            .actor_entries
            .get(&(self.actor, self.mod_id.to_owned(), slug.to_owned()))
            .map(Vec::as_slice))
    }

    /// Deserializes a JSON payload stored at `slug` for this actor.
    pub fn get_json<T: DeserializeOwned>(&self, slug: &str) -> Result<Option<T>, CoSaveError> {
        match self.get(slug)? {
            Some(bytes) => serde_json::from_slice(bytes)
                .map(Some)
                .map_err(|source| CoSaveError::Json { source }),
            None => Ok(None),
        }
    }

    /// Sorted slugs this mod stores for this actor.
    #[must_use]
    pub fn keys(&self) -> Vec<&'a str> {
        actor_range(self.store, self.actor, self.mod_id)
            .map(|((_, _, slug), _)| slug.as_str())
            .collect()
    }
}

/// Mutable view of one mod's data for one actor.
#[derive(Debug)]
pub struct ActorCoSave<'s> {
    store: &'s mut CoSaveStore,
    mod_id: String,
    actor: u64,
}

impl ActorCoSave<'_> {
    /// The actor this view is for.
    #[must_use]
    pub fn actor(&self) -> u64 {
        self.actor
    }

    /// Reads the bytes stored at `slug` for this actor.
    pub fn get(&self, slug: &str) -> Result<Option<&[u8]>, CoSaveError> {
        validate_cosave_slug(slug)?;
        Ok(self
            .store
            .actor_entries
            .get(&(self.actor, self.mod_id.clone(), slug.to_owned()))
            .map(Vec::as_slice))
    }

    /// Deserializes a JSON payload stored at `slug` for this actor.
    pub fn get_json<T: DeserializeOwned>(&self, slug: &str) -> Result<Option<T>, CoSaveError> {
        match self.get(slug)? {
            Some(bytes) => serde_json::from_slice(bytes)
                .map(Some)
                .map_err(|source| CoSaveError::Json { source }),
            None => Ok(None),
        }
    }

    /// Writes `value` at `slug` for this actor, enforcing the per-actor and per-mod limits
    /// ([`ActorLimits`]) and [`MAX_COSAVE_ACTOR_ENTRIES`].
    pub fn set(&mut self, slug: &str, value: impl Into<Vec<u8>>) -> Result<(), CoSaveError> {
        validate_cosave_slug(slug)?;
        let bytes = value.into();
        if bytes.len() > MAX_COSAVE_VALUE_BYTES {
            return Err(CoSaveError::ValueTooLarge {
                actual: bytes.len(),
                max: MAX_COSAVE_VALUE_BYTES,
            });
        }
        let key = (self.actor, self.mod_id.clone(), slug.to_owned());
        let old = self
            .store
            .actor_entries
            .get(&key)
            .map_or(0, |v| record_bytes(slug, v));
        let new = record_bytes(slug, &bytes);
        let limits = self.store.limits;
        let actor_total: usize = actor_range(self.store, self.actor, &self.mod_id)
            .map(|((_, _, s), v)| record_bytes(s, v))
            .sum::<usize>()
            - old
            + new;
        if actor_total > limits.bytes_per_actor {
            return Err(CoSaveError::ActorQuotaExceeded {
                mod_id: self.mod_id.clone(),
                scope: "per actor",
                actual: actor_total,
                max: limits.bytes_per_actor,
            });
        }
        let mod_total = self.store.mod_actor_bytes(&self.mod_id) - old + new;
        if mod_total > limits.bytes_per_mod {
            return Err(CoSaveError::ActorQuotaExceeded {
                mod_id: self.mod_id.clone(),
                scope: "per mod",
                actual: mod_total,
                max: limits.bytes_per_mod,
            });
        }
        if old == 0
            && !self.store.actor_entries.contains_key(&key)
            && self.store.actor_entries.len() >= MAX_COSAVE_ACTOR_ENTRIES
        {
            return Err(CoSaveError::EntryLimitExceeded {
                actual: self.store.actor_entries.len() + 1,
                max: MAX_COSAVE_ACTOR_ENTRIES,
            });
        }
        self.store.actor_entries.insert(key, bytes);
        Ok(())
    }

    /// Serializes `value` as JSON and writes it at `slug` for this actor.
    pub fn set_json<T: Serialize>(&mut self, slug: &str, value: &T) -> Result<(), CoSaveError> {
        let bytes = serde_json::to_vec(value).map_err(|source| CoSaveError::Json { source })?;
        self.set(slug, bytes)
    }

    /// Deletes `slug` for this actor, returning `true` if a value was removed.
    pub fn delete(&mut self, slug: &str) -> Result<bool, CoSaveError> {
        validate_cosave_slug(slug)?;
        Ok(self
            .store
            .actor_entries
            .remove(&(self.actor, self.mod_id.clone(), slug.to_owned()))
            .is_some())
    }

    /// Removes everything this mod stores for this actor; returns the entry count.
    pub fn clear(&mut self) -> usize {
        let before = self.store.actor_entries.len();
        let (actor, mod_id) = (self.actor, self.mod_id.clone());
        self.store
            .actor_entries
            .retain(|(a, m, _), _| !(*a == actor && *m == mod_id));
        before - self.store.actor_entries.len()
    }

    /// Sorted slugs this mod stores for this actor.
    #[must_use]
    pub fn keys(&self) -> Vec<&str> {
        actor_range(self.store, self.actor, &self.mod_id)
            .map(|((_, _, slug), _)| slug.as_str())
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

    /// Mutable view of this mod's data for one actor (a persistent actor ID, not `0`).
    pub fn actor(&mut self, actor: u64) -> Result<ActorCoSave<'_>, CoSaveError> {
        if actor == 0 {
            return Err(CoSaveError::InvalidActor);
        }
        Ok(ActorCoSave {
            store: self.store,
            mod_id: self.mod_id.to_owned(),
            actor,
        })
    }

    /// Sorted actor IDs this mod holds data for.
    #[must_use]
    pub fn actor_ids(&self) -> Vec<u64> {
        actor_ids_of(self.store, self.mod_id)
    }
}
