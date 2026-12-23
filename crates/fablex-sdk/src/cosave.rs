//! `<save_slot>.fablex` co-save sidecar container, IEEE 802.3 CRC32 integrity checks,
//! OOM-safe bounded parsing, and strict `<mod_id>:<slug>` namespace isolation.
//!
//! Format version 3 widens the header to 160 bytes with playthrough lineage, checkpoint counter,
//! save-bytes SHA-256 pairing hash, replaced-save hash, game build hash, and separate header and
//! body CRC-32 checksums, and extends the per-mod ledger with each mod's data schema version and
//! parked flag. Version 1 and version 2 files still load cleanly; writes are always version 3.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Read};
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

/// Reserved key prefix of isolated mod content items (`<prefix><mod_id>:<name>` to held count)
/// stripped from live state before saving and restored after saving / on load (Rule 9).
const ISOLATED_ITEM_PREFIX: &[u8] = b"\0fablex.isolated_item:";

/// 4-byte file header magic (`"FXCS"`).
pub const COSAVE_MAGIC: [u8; 4] = *b"FXCS";

/// Container revision written into the header (`3`).
///
/// The co-save format as a whole is `0.x` (unstable) until about a month after launch.
/// Version 1 and version 2 files still load and upgrade to version 3 on save; a file newer
/// than this reader is rejected, never overwritten silently.
pub const COSAVE_FORMAT_VERSION: u16 = 3;

/// The second container revision (16-byte header, per-actor entries, basic mod ledger, issued IDs). Still readable.
pub const COSAVE_FORMAT_VERSION_V2: u16 = 2;

/// The first container revision (global `<mod_id>:<slug>` entries only). Still readable.
pub const COSAVE_FORMAT_VERSION_V1: u16 = 1;

/// Header flag bit 0: pending co-save written before the game finished its save (no save hash yet).
pub const COSAVE_FLAG_PENDING: u16 = 1 << 0;

/// Header flag bit 1: this co-save holds parked data for at least one absent or downgraded mod.
pub const COSAVE_FLAG_HAS_PARKED: u16 = 1 << 1;

/// Header flag bit 2: this co-save carries a bounded change journal.
pub const COSAVE_FLAG_HAS_JOURNAL: u16 = 1 << 2;

/// Bitmask of all header flag bits recognized by format version 3.
const COSAVE_KNOWN_FLAGS: u16 =
    COSAVE_FLAG_PENDING | COSAVE_FLAG_HAS_PARKED | COSAVE_FLAG_HAS_JOURNAL;

/// Hash algorithm code `1` in the v3 header: SHA-256.
pub const COSAVE_HASH_ALG_SHA256: u8 = 1;

/// Fixed 16-byte header length used by format versions 1 and 2.
pub const COSAVE_HEADER_LEN_V1_V2: usize = 16;

/// Standard 160-byte header length written by format version 3.
pub const COSAVE_V3_HEADER_LEN: usize = 160;

/// Upper bound on a forward-compatible v3 `header_len` (64 KiB) to prevent OOM or huge skips.
const MAX_COSAVE_HEADER_LEN: usize = 64 * 1024;

/// Hard maximum number of per-actor entries in one co-save.
pub const MAX_COSAVE_ACTOR_ENTRIES: usize = 1 << 20;

/// Default cap on one mod's data for one actor (64 KiB).
pub const DEFAULT_ACTOR_BYTES_PER_ACTOR: usize = 64 * 1024;

/// Default cap on one mod's per-actor data across all actors (8 MiB).
pub const DEFAULT_ACTOR_BYTES_PER_MOD: usize = 8 * 1024 * 1024;

/// Default number of saves an uninstalled mod's data is kept when age-based dropping is enabled.
pub const DEFAULT_ORPHAN_KEEP_SAVES: u64 = 20;

/// Default maximum bytes kept for parked (uninstalled/downgraded) mod data per co-save (16 MiB).
pub const DEFAULT_PARKED_BYTES_MAX: usize = 16 * 1024 * 1024;

/// Maximum number of change-journal entries retained per co-save checkpoint (Rule 13).
pub const MAX_COSAVE_JOURNAL_ENTRIES: usize = 256;

/// Minimum serialized bytes of one change-journal record:
/// `mod_len(1) + mod(2) + key_len(2) + key(1) + op(1) + size(4) + frame(8)`.
const MIN_JOURNAL_RECORD_BYTES: usize = 19;

/// Maximum byte length of a journal entry key (`actor:<u64>/<slug>` or `<slug>`).
const MAX_JOURNAL_KEY_BYTES: usize = 320;

/// Maximum length of a key in the issued-ID table.
const MAX_ISSUED_KEY_BYTES: usize = 256;

/// Minimum bytes of a v2/v3 actor record: `actor(8) + mod_len(1) + mod(2) + slug_len(1) + slug(1) + val_len(4)`.
const MIN_ACTOR_RECORD_BYTES: usize = 17;
/// Minimum bytes of a v2 ledger record: `mod_len(1) + mod(2) + last_seen(8)`.
const MIN_LEDGER_RECORD_BYTES_V2: usize = 11;
/// Minimum bytes of a v3 ledger record: `mod_len(1) + mod(2) + last_seen(8) + schema_version(4) + flags(1)`.
const MIN_LEDGER_RECORD_BYTES_V3: usize = 16;
/// Minimum bytes of an issued-ID record: `key_len(2) + key(1) + id(8)`.
const MIN_ISSUED_RECORD_BYTES: usize = 11;

/// Header length of the active co-save container format (160 bytes in format version 3).
pub const COSAVE_HEADER_LEN: usize = COSAVE_V3_HEADER_LEN;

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
    #[error("unsupported co-save flags 0x{flags:04x}")]
    UnsupportedFlags {
        /// Unrecognized flags bitmask.
        flags: u16,
    },

    /// Declared v3 header length was shorter than 160 bytes or exceeded the safety cap.
    #[error("invalid co-save header length {length} (minimum {min})")]
    InvalidHeaderLength {
        /// Header length recorded in the header.
        length: u32,
        /// Minimum allowed length for this version.
        min: usize,
    },

    /// Header specified an unknown hash algorithm identifier.
    #[error("unsupported co-save hash algorithm {alg} (expected 1 for SHA-256)")]
    UnsupportedHashAlgorithm {
        /// Unrecognized hash algorithm byte.
        alg: u8,
    },

    /// Computed IEEE CRC32 over the v3 header did not match the stored header checksum.
    #[error("co-save header CRC32 mismatch: expected 0x{expected:08x}, computed 0x{actual:08x}")]
    HeaderChecksumMismatch {
        /// Header checksum recorded at bytes 156..160.
        expected: u32,
        /// Checksum computed over header bytes 0..156.
        actual: u32,
    },

    /// Computed IEEE CRC32 over the payload did not match the stored body checksum.
    #[error("co-save body CRC32 mismatch: expected 0x{expected:08x}, computed 0x{actual:08x}")]
    ChecksumMismatch {
        /// Body checksum recorded in the header.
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

    /// Combined payload across the mod's global and actor records would grow past its limit.
    #[error("co-save data for mod '{mod_id}' would grow to {actual} bytes (global + actor limit {max} bytes). Remove unused keys or reduce data before retrying. See [cosave] mod_total_limit_mib.")]
    ModQuotaExceeded {
        /// The mod writing.
        mod_id: String,
        /// Combined bytes after the attempted write.
        actual: usize,
        /// Configured byte budget.
        max: usize,
    },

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

/// Start of the co-save keys that hold a mod's own world flags (`SetWorldFlag`).
pub const WORLD_FLAG_KEY_PREFIX: &str = "__world_flag.";

/// The co-save key that holds the mod's own world flag `<mod_id>:<name>` as JSON.
///
/// Flag names are lowercase and may contain `/`, which a key cannot hold. It is stored as `S`,
/// so two different flags never share a key.
#[must_use]
pub fn world_flag_key(flag: &str) -> String {
    let name = flag.split_once(':').map_or(flag, |(_, name)| name);
    format!("{WORLD_FLAG_KEY_PREFIX}{}", name.replace('/', "S"))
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

/// Kind of co-save mutation recorded in the bounded change journal (Rule 13, `F-24`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum CoSaveJournalOp {
    /// Global `<mod_id>:<slug>` write.
    Set = 0,
    /// Global `<mod_id>:<slug>` deletion.
    Delete = 1,
    /// Per-actor `(actor, mod_id, slug)` write.
    ActorSet = 2,
    /// Per-actor `(actor, mod_id, slug)` deletion.
    ActorDelete = 3,
}

impl CoSaveJournalOp {
    fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Set),
            1 => Some(Self::Delete),
            2 => Some(Self::ActorSet),
            3 => Some(Self::ActorDelete),
            _ => None,
        }
    }

    /// Canonical lowercase label for CLI/JSON reports.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Set => "set",
            Self::Delete => "delete",
            Self::ActorSet => "actor_set",
            Self::ActorDelete => "actor_delete",
        }
    }
}

/// One write recorded in the co-save's bounded change journal since the previous checkpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct CoSaveJournalEntry {
    /// Owning mod ID.
    pub mod_id: String,
    /// Mod-local slug (for global entries) or `actor:<id>/<slug>` (for actor entries).
    pub key: String,
    /// Mutation operation kind.
    pub op: CoSaveJournalOp,
    /// Payload size in bytes (`0` for deletes).
    pub size: u32,
    /// Game frame number when the write occurred.
    pub frame: u64,
}

/// Per-mod metadata stored in a co-save's ledger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModLedgerEntry {
    /// Save counter when this mod was last seen installed.
    pub last_seen: u64,
    /// Mod's declared `cosave.schema` version when last saved (default `1`).
    pub schema_version: u32,
    /// True when this mod's data is parked (uninstalled or disabled for this save).
    pub parked: bool,
}

impl Default for ModLedgerEntry {
    fn default() -> Self {
        Self {
            last_seen: 0,
            schema_version: 1,
            parked: false,
        }
    }
}

/// Parsed header of an `FXCS` co-save file (version 1, 2, or 3).
///
/// Returned by [`CoSaveStore::read_header_from_bytes`] and [`CoSaveStore::read_header_from_file`]
/// without reading or allocating the co-save payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoSaveHeader {
    /// Container format version (`1`, `2`, or `3`).
    pub version: u16,
    /// Header flags bitmask (`COSAVE_FLAG_*` in v3; `0` in v1/v2).
    pub flags: u16,
    /// Byte length of the header (`16` for v1/v2; `>= 160` for v3).
    pub header_len: u32,
    /// Number of global `<mod_id>:<slug>` payload entries.
    pub entry_count: u32,
    /// Playthrough lineage ID (v3; `0` for v1/v2).
    pub lineage: u128,
    /// Monotonically increasing checkpoint number within the lineage (v3; `0` for v1/v2).
    pub checkpoint: u64,
    /// Timestamp when this co-save was written, in milliseconds since the Unix epoch (v3).
    pub written_unix_ms: u64,
    /// Hash algorithm code (`1` = SHA-256 in v3; `0` for v1/v2).
    pub hash_alg: u8,
    /// SHA-256 of the game save this co-save was written for (`None` when pending or unbound).
    pub save_hash: Option<[u8; 32]>,
    /// SHA-256 of the slot's previous save before this checkpoint (`None` for a new slot).
    pub replaces: Option<[u8; 32]>,
    /// SHA-256 of the game executable (all zeros when unavailable).
    pub game_build: [u8; 32],
    /// IEEE CRC-32 over the payload bytes after `header_len`.
    pub body_crc32: u32,
    /// IEEE CRC-32 over v3 header bytes `0..156` (`0` for v1/v2).
    pub header_crc32: u32,
}

impl CoSaveHeader {
    /// Returns `true` if `COSAVE_FLAG_PENDING` is set.
    #[must_use]
    pub const fn is_pending(&self) -> bool {
        (self.flags & COSAVE_FLAG_PENDING) != 0
    }

    /// Returns `true` if `COSAVE_FLAG_HAS_PARKED` is set.
    #[must_use]
    pub const fn has_parked(&self) -> bool {
        (self.flags & COSAVE_FLAG_HAS_PARKED) != 0
    }

    /// Returns `true` if `COSAVE_FLAG_HAS_JOURNAL` is set.
    #[must_use]
    pub const fn has_journal(&self) -> bool {
        (self.flags & COSAVE_FLAG_HAS_JOURNAL) != 0
    }

    /// Projects this header into the pairing metadata consumed by [`crate::pairing::decide`].
    #[must_use]
    pub const fn to_meta(&self) -> crate::pairing::CoSaveMeta {
        crate::pairing::CoSaveMeta {
            lineage: self.lineage,
            checkpoint: self.checkpoint,
            save_hash: self.save_hash,
            replaces: self.replaces,
            written_unix_ms: self.written_unix_ms,
        }
    }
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
    /// Per mod: last-seen save counter, declared schema version, and parked flag.
    mod_ledger: BTreeMap<String, ModLedgerEntry>,
    /// Next sequence number for a core-issued actor ID.
    next_issued_id: u64,
    /// Engine-side identity bytes to core-issued actor ID (empty until the engine side exists).
    issued_ids: BTreeMap<Vec<u8>, u64>,
    /// Playthrough lineage ID (v3 header).
    lineage: u128,
    /// Monotonically increasing checkpoint number within the lineage (v3 header).
    checkpoint: u64,
    /// Write timestamp in milliseconds since Unix epoch (v3 header).
    written_unix_ms: u64,
    /// SHA-256 of the paired game save, or `None` while pending/unbound (v3 header).
    save_hash: Option<[u8; 32]>,
    /// SHA-256 of the save previously in this slot, or `None` for a new slot (v3 header).
    replaces: Option<[u8; 32]>,
    /// SHA-256 of the game executable (v3 header).
    game_build: [u8; 32],
    /// Whether this store represents an unbound `.fablex.pending` snapshot.
    pending: bool,
    /// Bounded change journal of writes since the previous checkpoint (Rule 13).
    journal: Vec<CoSaveJournalEntry>,
    /// Number of journal entries evicted because the bounded journal exceeded capacity.
    journal_overflow: u64,
    /// Runtime-only toggle enabling automatic journal recording on `set`/`delete` mutations.
    journal_enabled: bool,
    /// Runtime-only current frame counter stamped onto new journal entries.
    current_frame: u64,
    limits: ActorLimits,
    // Derived on load, never serialized. Keep zero-usage mods out of the index.
    usage: BTreeMap<String, ModUsage>,
    mod_limit: Option<usize>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct ModUsage {
    global: usize,
    actors: usize,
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

/// Policy governing save-time retention of uninstalled mods' co-save data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SaveSweepPolicy {
    /// Maximum total bytes kept across all parked mods (default [`DEFAULT_PARKED_BYTES_MAX`] = 16 MiB).
    /// When exceeded, the least-recently-seen parked mods are evicted (`FX-W037`).
    pub parked_bytes_max: usize,
    /// Optional explicit age-based drop limit (`[cosave] orphan_keep_saves`). When `None` (the
    /// default), parked data is kept indefinitely and only bounded by [`Self::parked_bytes_max`].
    pub orphan_keep_saves: Option<u64>,
}

impl Default for SaveSweepPolicy {
    fn default() -> Self {
        Self {
            parked_bytes_max: DEFAULT_PARKED_BYTES_MAX,
            orphan_keep_saves: None,
        }
    }
}

/// Summary of one parked mod evicted because total parked data exceeded `parked_bytes_max`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EvictedParkedMod {
    /// Number of global and per-actor entries removed for this mod.
    pub entries: usize,
    /// Approximate byte size freed by evicting this mod.
    pub bytes: usize,
}

/// One mod whose saved co-save data was written by a newer `cosave.schema` version than the
/// version currently installed (`FX-E409`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaDowngrade {
    /// The downgraded mod identifier.
    pub mod_id: String,
    /// Schema version recorded in the loaded co-save.
    pub saved_schema: u32,
    /// Schema version declared by the currently installed mod.
    pub installed_schema: u32,
}

/// What [`CoSaveStore::prepare_for_save_with_policy`] (and [`CoSaveStore::prepare_for_save`])
/// cleaned up or parked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SaveSweepReport {
    /// Per-actor entries dropped because their actor is no longer live.
    pub dropped_actor_entries: usize,
    /// Distinct actors whose data was dropped.
    pub dropped_actors: usize,
    /// Uninstalled mods whose data was dropped after an explicit `orphan_keep_saves` window,
    /// with entry counts (`FX-I033`).
    pub dropped_orphan_mods: BTreeMap<String, usize>,
    /// Uninstalled mods whose data is still kept under an explicit `orphan_keep_saves` window,
    /// with saves left before it is dropped.
    pub kept_orphan_mods: BTreeMap<String, u64>,
    /// Uninstalled or save-disabled mods whose data remains parked in this co-save.
    pub parked_mods: BTreeSet<String>,
    /// Absent mods evicted (oldest unseen first) because their total parked bytes exceeded
    /// `parked_bytes_max` (`FX-W037`).
    pub evicted_parked_mods: BTreeMap<String, EvictedParkedMod>,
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

    /// Parses only the `FXCS` header (version 1, 2, or 3) from `bytes` without allocating or
    /// validating the body payload.
    ///
    /// For version 3 headers, verifies the header CRC-32 over bytes `0..156`, flags, header
    /// length, and hash algorithm.
    pub fn read_header_from_bytes(bytes: &[u8]) -> Result<CoSaveHeader, CoSaveError> {
        if bytes.len() < COSAVE_HEADER_LEN_V1_V2 {
            return Err(CoSaveError::Truncated {
                detail: "input shorter than 16-byte FXCS header",
            });
        }
        let magic: [u8; 4] = [bytes[0], bytes[1], bytes[2], bytes[3]];
        if magic != COSAVE_MAGIC {
            return Err(CoSaveError::InvalidMagic { found: magic });
        }
        let version = u16::from_le_bytes([bytes[4], bytes[5]]);
        match version {
            COSAVE_FORMAT_VERSION_V1 | COSAVE_FORMAT_VERSION_V2 => {
                let flags = u16::from_le_bytes([bytes[6], bytes[7]]);
                if flags != 0 {
                    return Err(CoSaveError::UnsupportedFlags { flags });
                }
                let entry_count = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
                let body_crc32 = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
                Ok(CoSaveHeader {
                    version,
                    flags,
                    header_len: COSAVE_HEADER_LEN_V1_V2 as u32,
                    entry_count,
                    lineage: 0,
                    checkpoint: 0,
                    written_unix_ms: 0,
                    hash_alg: 0,
                    save_hash: None,
                    replaces: None,
                    game_build: [0u8; 32],
                    body_crc32,
                    header_crc32: 0,
                })
            }
            COSAVE_FORMAT_VERSION => {
                if bytes.len() < COSAVE_V3_HEADER_LEN {
                    return Err(CoSaveError::Truncated {
                        detail: "input shorter than 160-byte FXCS v3 header",
                    });
                }
                let expected_header_crc =
                    u32::from_le_bytes([bytes[156], bytes[157], bytes[158], bytes[159]]);
                let actual_header_crc = crc32_ieee(&bytes[0..156]);
                if actual_header_crc != expected_header_crc {
                    return Err(CoSaveError::HeaderChecksumMismatch {
                        expected: expected_header_crc,
                        actual: actual_header_crc,
                    });
                }
                let flags = u16::from_le_bytes([bytes[6], bytes[7]]);
                if (flags & !COSAVE_KNOWN_FLAGS) != 0 {
                    return Err(CoSaveError::UnsupportedFlags { flags });
                }
                let header_len = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
                if (header_len as usize) < COSAVE_V3_HEADER_LEN
                    || (header_len as usize) > MAX_COSAVE_HEADER_LEN
                {
                    return Err(CoSaveError::InvalidHeaderLength {
                        length: header_len,
                        min: COSAVE_V3_HEADER_LEN,
                    });
                }
                let hash_alg = bytes[48];
                if hash_alg != COSAVE_HASH_ALG_SHA256 {
                    return Err(CoSaveError::UnsupportedHashAlgorithm { alg: hash_alg });
                }
                let entry_count = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
                let mut lineage_bytes = [0u8; 16];
                lineage_bytes.copy_from_slice(&bytes[16..32]);
                let lineage = u128::from_le_bytes(lineage_bytes);
                let mut cp_bytes = [0u8; 8];
                cp_bytes.copy_from_slice(&bytes[32..40]);
                let checkpoint = u64::from_le_bytes(cp_bytes);
                let mut ts_bytes = [0u8; 8];
                ts_bytes.copy_from_slice(&bytes[40..48]);
                let written_unix_ms = u64::from_le_bytes(ts_bytes);
                let mut raw_save_hash = [0u8; 32];
                raw_save_hash.copy_from_slice(&bytes[56..88]);
                let save_hash = if (flags & COSAVE_FLAG_PENDING) != 0 || raw_save_hash == [0u8; 32]
                {
                    None
                } else {
                    Some(raw_save_hash)
                };
                let mut raw_replaces = [0u8; 32];
                raw_replaces.copy_from_slice(&bytes[88..120]);
                let replaces = if raw_replaces == [0u8; 32] {
                    None
                } else {
                    Some(raw_replaces)
                };
                let mut game_build = [0u8; 32];
                game_build.copy_from_slice(&bytes[120..152]);
                let body_crc32 =
                    u32::from_le_bytes([bytes[152], bytes[153], bytes[154], bytes[155]]);
                Ok(CoSaveHeader {
                    version,
                    flags,
                    header_len,
                    entry_count,
                    lineage,
                    checkpoint,
                    written_unix_ms,
                    hash_alg,
                    save_hash,
                    replaces,
                    game_build,
                    body_crc32,
                    header_crc32: expected_header_crc,
                })
            }
            _ => Err(CoSaveError::UnsupportedVersion {
                version,
                expected: COSAVE_FORMAT_VERSION,
            }),
        }
    }

    /// Reads and validates only the header of a co-save file on disk (at most 160 bytes),
    /// avoiding loading the body during save-folder scans.
    pub fn read_header_from_file(path: &Path) -> Result<CoSaveHeader, CoSaveError> {
        let mut file = File::open(path).map_err(|source| CoSaveError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let file_len = file
            .metadata()
            .map_err(|source| CoSaveError::Io {
                path: path.to_path_buf(),
                source,
            })?
            .len();
        let mut buf = [0u8; COSAVE_V3_HEADER_LEN];
        let mut total = 0usize;
        while total < buf.len() {
            match file.read(&mut buf[total..]) {
                Ok(0) => break,
                Ok(n) => total += n,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(source) => {
                    return Err(CoSaveError::Io {
                        path: path.to_path_buf(),
                        source,
                    })
                }
            }
        }
        let header = Self::read_header_from_bytes(&buf[..total])?;
        if file_len < u64::from(header.header_len) {
            return Err(CoSaveError::Truncated {
                detail: "file shorter than declared FXCS header_len",
            });
        }
        Ok(header)
    }

    /// Parses a binary `FXCS` v1, v2, or v3 co-save container using OOM-safe bounded validation.
    ///
    /// Validates total size, header magic, version, flags, header CRC32 (v3), body CRC32, and
    /// entry-count lower bounds BEFORE allocating any entry storage.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, CoSaveError> {
        Self::decode_with_header(bytes).map(|(_, store)| store)
    }

    fn decode_with_header(bytes: &[u8]) -> Result<(CoSaveHeader, Self), CoSaveError> {
        if bytes.len() > MAX_COSAVE_FILE_BYTES {
            return Err(CoSaveError::FileTooLarge {
                actual: bytes.len() as u64,
                max: MAX_COSAVE_FILE_BYTES,
            });
        }

        let header = Self::read_header_from_bytes(bytes)?;
        let header_len = header.header_len as usize;
        if bytes.len() < header_len {
            return Err(CoSaveError::Truncated {
                detail: "input shorter than declared FXCS header_len",
            });
        }

        let payload = &bytes[header_len..];
        let actual_crc = crc32_ieee(payload);
        if actual_crc != header.body_crc32 {
            return Err(CoSaveError::ChecksumMismatch {
                expected: header.body_crc32,
                actual: actual_crc,
            });
        }

        let entry_count = header.entry_count as usize;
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

        let mut store = Self {
            entries,
            lineage: header.lineage,
            checkpoint: header.checkpoint,
            written_unix_ms: header.written_unix_ms,
            save_hash: header.save_hash,
            replaces: header.replaces,
            game_build: header.game_build,
            pending: header.is_pending(),
            ..Self::default()
        };
        if header.version >= COSAVE_FORMAT_VERSION_V2 {
            let mut rd = Reader { buf: payload, pos };
            store.read_extended_sections(&mut rd, header.version, header.flags)?;
            pos = rd.pos;
        }
        if header.version == COSAVE_FORMAT_VERSION_V2 {
            store.checkpoint = store.save_counter;
        }

        if pos != payload.len() {
            return Err(CoSaveError::TrailingBytes {
                remaining: payload.len() - pos,
            });
        }

        store.rebuild_usage();
        Ok((header, store))
    }

    fn read_extended_sections(
        &mut self,
        rd: &mut Reader<'_>,
        version: u16,
        flags: u16,
    ) -> Result<(), CoSaveError> {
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
        let min_ledger_bytes = if version >= COSAVE_FORMAT_VERSION {
            MIN_LEDGER_RECORD_BYTES_V3
        } else {
            MIN_LEDGER_RECORD_BYTES_V2
        };
        rd.check_count(
            count,
            min_ledger_bytes,
            "declared ledger count exceeds remaining payload",
        )?;
        let mut prev_mod: Option<String> = None;
        for _ in 0..count {
            let mod_id = rd.str_u8("unexpected EOF reading ledger mod_id")?;
            validate_mod_id_for_cosave(mod_id)?;
            let last_seen = rd.u64("unexpected EOF reading ledger save number")?;
            let (schema_version, parked) = if version >= COSAVE_FORMAT_VERSION {
                let sv = rd.u32("unexpected EOF reading ledger schema version")?;
                let fl = rd.u8("unexpected EOF reading ledger flags")?;
                if (fl & !1) != 0 {
                    return Err(CoSaveError::UnsupportedFlags {
                        flags: u16::from(fl),
                    });
                }
                (sv.max(1), (fl & 1) != 0)
            } else {
                (1, false)
            };
            if prev_mod.as_deref().is_some_and(|p| mod_id <= p) {
                return Err(CoSaveError::UnsortedKeys {
                    previous: prev_mod.unwrap_or_default(),
                    key: mod_id.to_owned(),
                });
            }
            prev_mod = Some(mod_id.to_owned());
            self.mod_ledger.insert(
                mod_id.to_owned(),
                ModLedgerEntry {
                    last_seen,
                    schema_version,
                    parked,
                },
            );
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

        // Bounded change journal (FXCS v3 when `COSAVE_FLAG_HAS_JOURNAL` is set).
        if version >= COSAVE_FORMAT_VERSION && (flags & COSAVE_FLAG_HAS_JOURNAL) != 0 {
            self.journal_overflow = rd.u64("unexpected EOF reading journal overflow count")?;
            let count = rd.u32("unexpected EOF reading journal entry count")? as usize;
            if count > MAX_COSAVE_JOURNAL_ENTRIES {
                return Err(CoSaveError::EntryLimitExceeded {
                    actual: count,
                    max: MAX_COSAVE_JOURNAL_ENTRIES,
                });
            }
            rd.check_count(
                count,
                MIN_JOURNAL_RECORD_BYTES,
                "declared journal count exceeds remaining payload",
            )?;
            let mut journal = Vec::with_capacity(count);
            for _ in 0..count {
                let mod_id = rd.str_u8("unexpected EOF reading journal mod_id")?;
                validate_mod_id_for_cosave(mod_id)?;
                let key_len = rd.u16("unexpected EOF reading journal key length")? as usize;
                if key_len == 0 || key_len > MAX_JOURNAL_KEY_BYTES {
                    return Err(CoSaveError::Truncated {
                        detail: "journal key length out of range",
                    });
                }
                let key_bytes = rd.take(
                    key_len,
                    "declared journal key length exceeds remaining payload",
                )?;
                let key = std::str::from_utf8(key_bytes)
                    .map_err(|source| CoSaveError::InvalidUtf8 { source })?;
                let op_raw = rd.u8("unexpected EOF reading journal op")?;
                let Some(op) = CoSaveJournalOp::from_u8(op_raw) else {
                    return Err(CoSaveError::Truncated {
                        detail: "unknown co-save journal op tag",
                    });
                };
                let size = rd.u32("unexpected EOF reading journal value size")?;
                let frame = rd.u64("unexpected EOF reading journal frame")?;
                journal.push(CoSaveJournalEntry {
                    mod_id: mod_id.to_owned(),
                    key: key.to_owned(),
                    op,
                    size,
                    frame,
                });
            }
            self.journal = journal;
        }
        Ok(())
    }

    fn write_v3_sections(&self, out: &mut Vec<u8>) -> Result<(), CoSaveError> {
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
        for (mod_id, entry) in &self.mod_ledger {
            out.push(mod_id.len() as u8);
            out.extend_from_slice(mod_id.as_bytes());
            out.extend_from_slice(&entry.last_seen.to_le_bytes());
            out.extend_from_slice(&entry.schema_version.max(1).to_le_bytes());
            out.push(u8::from(entry.parked));
        }
        out.extend_from_slice(&self.next_issued_id.to_le_bytes());
        out.extend_from_slice(&(self.issued_ids.len() as u32).to_le_bytes());
        for (key, id) in &self.issued_ids {
            out.extend_from_slice(&(key.len() as u16).to_le_bytes());
            out.extend_from_slice(key);
            out.extend_from_slice(&id.to_le_bytes());
        }
        if self.has_journal() {
            out.extend_from_slice(&self.journal_overflow.to_le_bytes());
            out.extend_from_slice(&(self.journal.len() as u32).to_le_bytes());
            for entry in &self.journal {
                out.push(entry.mod_id.len() as u8);
                out.extend_from_slice(entry.mod_id.as_bytes());
                out.extend_from_slice(&(entry.key.len() as u16).to_le_bytes());
                out.extend_from_slice(entry.key.as_bytes());
                out.push(entry.op as u8);
                out.extend_from_slice(&entry.size.to_le_bytes());
                out.extend_from_slice(&entry.frame.to_le_bytes());
            }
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

    /// Sets the combined global and actor budget in bytes for each mod, without
    /// deleting existing data. Over-budget mods may still replace without growth.
    /// Runtime-only, like the actor limits. Defaults to the file size ceiling.
    pub fn set_mod_total_limit(&mut self, bytes: usize) {
        self.mod_limit = (bytes < MAX_COSAVE_FILE_BYTES).then_some(bytes);
    }

    /// Combined byte budget for each mod. File framing and the journal are separate.
    #[must_use]
    pub fn mod_total_limit(&self) -> usize {
        self.mod_limit.unwrap_or(MAX_COSAVE_FILE_BYTES)
    }

    fn rebuild_usage(&mut self) {
        self.usage.clear();
        for (key, value) in &self.entries {
            let (id, _) = key.split_once(':').expect("validated global key");
            self.usage.entry(id.to_owned()).or_default().global += record_bytes(key, value);
        }
        for ((_, id, slug), value) in &self.actor_entries {
            self.usage.entry(id.clone()).or_default().actors += record_bytes(slug, value);
        }
    }

    fn usage_for(&self, id: &str) -> ModUsage {
        self.usage.get(id).copied().unwrap_or_default()
    }

    fn update_usage(&mut self, id: &str, usage: ModUsage) {
        if usage == ModUsage::default() {
            self.usage.remove(id);
        } else if let Some(current) = self.usage.get_mut(id) {
            *current = usage;
        } else {
            self.usage.insert(id.to_owned(), usage);
        }
    }

    fn check_growth(&self, id: &str, old: usize, new: usize) -> Result<(), CoSaveError> {
        let actual = self.mod_total_bytes(id) - old + new;
        let max = self.mod_total_limit();
        if new > old && actual > max {
            return Err(CoSaveError::ModQuotaExceeded {
                mod_id: id.to_owned(),
                actual,
                max,
            });
        }
        Ok(())
    }

    /// Bytes of per-actor data (slugs plus values).
    #[must_use]
    pub fn mod_actor_bytes(&self, mod_id: &str) -> usize {
        self.usage_for(mod_id).actors
    }

    /// Bytes of global data (namespaced keys plus values).
    #[must_use]
    pub fn mod_global_bytes(&self, mod_id: &str) -> usize {
        self.usage_for(mod_id).global
    }

    /// Every mod that has any data in this co-save (global or per-actor), sorted.
    #[must_use]
    pub fn mods_with_data(&self) -> BTreeSet<String> {
        self.usage.keys().cloned().collect()
    }

    /// Total bytes of global + per-actor data `mod_id` holds.
    #[must_use]
    pub fn mod_total_bytes(&self, mod_id: &str) -> usize {
        let usage = self.usage_for(mod_id);
        usage.global + usage.actors
    }

    /// Playthrough lineage ID stored in the v3 header (`0` until initialized).
    #[must_use]
    pub fn lineage(&self) -> u128 {
        self.lineage
    }

    /// Sets the playthrough lineage ID.
    pub fn set_lineage(&mut self, lineage: u128) {
        self.lineage = lineage;
    }

    /// Ensures this store has a non-zero playthrough lineage ID, generating one once from clock
    /// and address entropy if unset and preserving it on subsequent saves.
    pub fn ensure_lineage(&mut self) -> u128 {
        if self.lineage != 0 {
            return self.lineage;
        }
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let addr = self as *const Self as usize as u128;
        let mut lo = (nanos as u64) ^ (addr as u64).rotate_left(17);
        lo = lo.wrapping_add(0x9e37_79b9_7f4a_7c15);
        lo = (lo ^ (lo >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        lo = (lo ^ (lo >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        lo ^= lo >> 31;
        let mut hi = ((nanos >> 64) as u64) ^ lo.rotate_left(29) ^ 0xA076_1D64_78BD_642F;
        hi = hi.wrapping_add(0x9e37_79b9_7f4a_7c15);
        hi = (hi ^ (hi >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        hi = (hi ^ (hi >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        hi ^= hi >> 31;
        let id = ((u128::from(hi) << 64) | u128::from(lo)).max(1);
        self.lineage = id;
        id
    }

    /// Checkpoint number stored in the v3 header.
    #[must_use]
    pub fn checkpoint(&self) -> u64 {
        self.checkpoint
    }

    /// Sets the checkpoint number in the v3 header.
    pub fn set_checkpoint(&mut self, checkpoint: u64) {
        self.checkpoint = checkpoint;
    }

    /// Write timestamp (milliseconds since Unix epoch) stored in the v3 header.
    #[must_use]
    pub fn written_unix_ms(&self) -> u64 {
        self.written_unix_ms
    }

    /// Sets the write timestamp (milliseconds since Unix epoch).
    pub fn set_written_unix_ms(&mut self, ms: u64) {
        self.written_unix_ms = ms;
    }

    /// SHA-256 of the game save this co-save is paired with, or `None` while pending/unbound.
    #[must_use]
    pub fn save_hash(&self) -> Option<[u8; 32]> {
        if self.pending {
            None
        } else {
            self.save_hash
        }
    }

    /// Sets the SHA-256 of the paired game save (setting `Some` clears the pending flag).
    pub fn set_save_hash(&mut self, hash: Option<[u8; 32]>) {
        self.save_hash = hash;
        if hash.is_some() {
            self.pending = false;
        }
    }

    /// SHA-256 of the slot's previous save before this checkpoint, if any.
    #[must_use]
    pub fn replaces(&self) -> Option<[u8; 32]> {
        self.replaces
    }

    /// Sets the SHA-256 of the slot's previous save.
    pub fn set_replaces(&mut self, hash: Option<[u8; 32]>) {
        self.replaces = hash;
    }

    /// SHA-256 of the game executable recorded in the v3 header.
    #[must_use]
    pub fn game_build(&self) -> [u8; 32] {
        self.game_build
    }

    /// Sets the SHA-256 of the game executable recorded in the v3 header.
    pub fn set_game_build(&mut self, build: [u8; 32]) {
        self.game_build = build;
    }

    /// Whether this store is marked pending (waiting to be bound to a finished save file).
    #[must_use]
    pub fn is_pending(&self) -> bool {
        self.pending
    }

    /// Marks or unmarks this store as pending. Marking pending clears `save_hash`.
    pub fn set_pending(&mut self, pending: bool) {
        self.pending = pending;
        if pending {
            self.save_hash = None;
        }
    }

    /// Returns `true` if any mod in the ledger currently has parked data.
    #[must_use]
    pub fn has_parked_data(&self) -> bool {
        self.mod_ledger.values().any(|e| e.parked)
    }

    /// Returns `true` if this store carries any change-journal entries or overflow count.
    #[must_use]
    pub fn has_journal(&self) -> bool {
        !self.journal.is_empty() || self.journal_overflow > 0
    }

    /// Enables or disables automatic change-journal recording on `set`/`delete` mutations.
    pub fn set_journal_enabled(&mut self, enabled: bool) {
        self.journal_enabled = enabled;
    }

    /// Returns whether automatic change-journal recording is currently enabled.
    #[must_use]
    pub fn journal_enabled(&self) -> bool {
        self.journal_enabled
    }

    /// Updates the runtime frame counter stamped onto newly recorded journal entries.
    pub fn set_current_frame(&mut self, frame: u64) {
        self.current_frame = frame;
    }

    /// Returns the runtime frame counter stamped onto new journal entries.
    #[must_use]
    pub fn current_frame(&self) -> u64 {
        self.current_frame
    }

    /// Returns the bounded change journal entries recorded since the previous checkpoint.
    #[must_use]
    pub fn journal(&self) -> &[CoSaveJournalEntry] {
        &self.journal
    }

    /// Returns the number of change-journal entries dropped due to hitting
    /// [`MAX_COSAVE_JOURNAL_ENTRIES`].
    #[must_use]
    pub fn journal_overflow(&self) -> u64 {
        self.journal_overflow
    }

    /// Clears the change journal and resets its overflow count (call after persisting a
    /// checkpoint or loading a save).
    pub fn clear_journal(&mut self) {
        self.journal.clear();
        self.journal_overflow = 0;
    }

    /// Appends one entry to the bounded change journal, evicting the oldest entry and
    /// incrementing [`Self::journal_overflow`] when already at [`MAX_COSAVE_JOURNAL_ENTRIES`].
    pub fn record_journal_entry(
        &mut self,
        mod_id: &str,
        key: impl Into<String>,
        op: CoSaveJournalOp,
        size: usize,
    ) {
        let mut key = key.into();
        if key.len() > MAX_JOURNAL_KEY_BYTES {
            let mut end = MAX_JOURNAL_KEY_BYTES;
            while !key.is_char_boundary(end) {
                end -= 1;
            }
            key.truncate(end);
        }
        if self.journal.len() >= MAX_COSAVE_JOURNAL_ENTRIES {
            self.journal.remove(0);
            self.journal_overflow = self.journal_overflow.saturating_add(1);
        }
        self.journal.push(CoSaveJournalEntry {
            mod_id: mod_id.to_owned(),
            key,
            op,
            size: u32::try_from(size).unwrap_or(u32::MAX),
            frame: self.current_frame,
        });
    }

    /// Read-only view of all global `<mod_id>:<slug>` entries in canonical key order.
    #[must_use]
    pub fn entries(&self) -> &BTreeMap<String, Vec<u8>> {
        &self.entries
    }

    /// Read-only view of all per-actor `(actor, mod_id, slug)` entries in canonical key order.
    #[must_use]
    pub fn actor_entries(&self) -> &BTreeMap<(u64, String, String), Vec<u8>> {
        &self.actor_entries
    }

    /// Removes all global and per-actor entries AND the ledger row for `mod_id`, returning the
    /// number of data entries deleted (`fablex save park --drop`).
    pub fn drop_mod_data(&mut self, mod_id: &str) -> usize {
        let removed = self.remove_mod_data(mod_id);
        self.mod_ledger.remove(mod_id);
        removed
    }

    /// Returns the per-mod ledger map (last-seen save counter, schema version, parked flag).
    #[must_use]
    pub fn mod_ledger(&self) -> &BTreeMap<String, ModLedgerEntry> {
        &self.mod_ledger
    }

    /// Returns the recorded `cosave.schema` version for `mod_id`, if present in the ledger.
    #[must_use]
    pub fn mod_schema_version(&self, mod_id: &str) -> Option<u32> {
        self.mod_ledger.get(mod_id).map(|e| e.schema_version)
    }

    /// Records the declared `cosave.schema` version for `mod_id` (`>= 1`).
    pub fn set_mod_schema_version(
        &mut self,
        mod_id: &str,
        schema_version: u32,
    ) -> Result<(), CoSaveError> {
        validate_mod_id_for_cosave(mod_id)?;
        let entry = self.mod_ledger.entry(mod_id.to_owned()).or_default();
        entry.schema_version = schema_version.max(1);
        Ok(())
    }

    /// Returns whether `mod_id`'s data is currently marked parked in the ledger.
    #[must_use]
    pub fn is_mod_parked(&self, mod_id: &str) -> bool {
        self.mod_ledger.get(mod_id).is_some_and(|e| e.parked)
    }

    /// Checks installed mods' declared `cosave.schema` versions against this co-save's ledger.
    ///
    /// Any mod whose saved schema version is newer than the installed version is marked
    /// `parked = true` (leaving its saved data and schema version untouched) and returned so the
    /// runtime can disable that mod for this save and log `FX-E409`.
    pub fn check_schema_downgrades(
        &mut self,
        installed_schemas: &BTreeMap<String, u32>,
    ) -> Vec<SchemaDowngrade> {
        let mut downgrades = Vec::new();
        for (mod_id, &installed_raw) in installed_schemas {
            let installed_schema = installed_raw.max(1);
            if let Some(entry) = self.mod_ledger.get_mut(mod_id) {
                if entry.schema_version > installed_schema {
                    entry.parked = true;
                    downgrades.push(SchemaDowngrade {
                        mod_id: mod_id.clone(),
                        saved_schema: entry.schema_version,
                        installed_schema,
                    });
                }
            }
        }
        downgrades
    }

    /// Marks or unmarks `mod_id`'s data as parked in the ledger.
    pub fn set_mod_parked(&mut self, mod_id: &str, parked: bool) -> Result<(), CoSaveError> {
        validate_mod_id_for_cosave(mod_id)?;
        let entry = self.mod_ledger.entry(mod_id.to_owned()).or_default();
        entry.parked = parked;
        Ok(())
    }

    /// Returns the header fields that would be written for this store (CRCs are `0` until
    /// serialized).
    #[must_use]
    pub fn header_preview(&self) -> CoSaveHeader {
        let mut flags = 0u16;
        if self.pending {
            flags |= COSAVE_FLAG_PENDING;
        }
        if self.has_parked_data() {
            flags |= COSAVE_FLAG_HAS_PARKED;
        }
        if self.has_journal() {
            flags |= COSAVE_FLAG_HAS_JOURNAL;
        }
        CoSaveHeader {
            version: COSAVE_FORMAT_VERSION,
            flags,
            header_len: COSAVE_V3_HEADER_LEN as u32,
            entry_count: self.entries.len() as u32,
            lineage: self.lineage,
            checkpoint: self.checkpoint,
            written_unix_ms: self.written_unix_ms,
            hash_alg: COSAVE_HASH_ALG_SHA256,
            save_hash: self.save_hash(),
            replaces: self.replaces,
            game_build: self.game_build,
            body_crc32: 0,
            header_crc32: 0,
        }
    }

    /// Number of saves written through [`Self::prepare_for_save`].
    #[must_use]
    pub fn save_counter(&self) -> u64 {
        self.save_counter
    }

    /// Runs save-time cleanup with an explicit age-based `orphan_keep_saves` window.
    ///
    /// Prefer [`Self::prepare_for_save_with_policy`] to use parking + [`DEFAULT_PARKED_BYTES_MAX`]
    /// without a default age countdown.
    pub fn prepare_for_save(
        &mut self,
        installed: &BTreeSet<String>,
        live_actors: Option<&BTreeSet<u64>>,
        orphan_keep_saves: u64,
    ) -> SaveSweepReport {
        self.prepare_for_save_with_policy(
            installed,
            live_actors,
            SaveSweepPolicy {
                parked_bytes_max: DEFAULT_PARKED_BYTES_MAX,
                orphan_keep_saves: Some(orphan_keep_saves),
            },
        )
    }

    /// Runs save-time cleanup under `policy`, then counts this save. Call right before writing.
    ///
    /// - `installed`: every active installed mod for this save. A mod with data that is not in
    ///   `installed` has its data parked (`parked = true`) and retained untouched across saves
    ///   unless either an explicit `policy.orphan_keep_saves` limit expires (`FX-I033`) or total
    ///   parked bytes exceed `policy.parked_bytes_max`, in which case least-recently-seen parked
    ///   mods are evicted (`FX-W037`).
    /// - `live_actors`: every actor live in the world, or `None` when the bridge cannot
    ///   enumerate. Per-actor entries for actors not in the list are dropped. With `None`
    ///   nothing is dropped: data is deleted only on positive knowledge.
    pub fn prepare_for_save_with_policy(
        &mut self,
        installed: &BTreeSet<String>,
        live_actors: Option<&BTreeSet<u64>>,
        policy: SaveSweepPolicy,
    ) -> SaveSweepReport {
        self.prepare_for_save_with_protected_mods(installed, &BTreeSet::new(), live_actors, policy)
    }

    /// Like [`Self::prepare_for_save_with_policy`], with explicit protection for mods
    /// disabled for this save by a schema downgrade or failed migration.
    ///
    /// Protected owners stay parked, including their actor data and schema-only
    /// ledger rows. They are excluded from both age and byte limits for absent
    /// mods. Supply the current save's disabled set on every sweep. Protection
    /// takes precedence over membership in `installed`.
    pub fn prepare_for_save_with_protected_mods(
        &mut self,
        installed: &BTreeSet<String>,
        protected: &BTreeSet<String>,
        live_actors: Option<&BTreeSet<u64>>,
        policy: SaveSweepPolicy,
    ) -> SaveSweepReport {
        let mut report = SaveSweepReport::default();
        self.save_counter = self.save_counter.saturating_add(1);
        self.checkpoint = self.checkpoint.saturating_add(1).max(self.save_counter);
        let now = self.save_counter;

        if let Some(live) = live_actors {
            let mut dropped_actors = BTreeSet::new();
            self.actor_entries.retain(|(actor, owner, _), _| {
                let keep = protected.contains(owner) || live.contains(actor);
                if !keep {
                    dropped_actors.insert(*actor);
                    report.dropped_actor_entries += 1;
                }
                keep
            });
            if report.dropped_actor_entries != 0 {
                self.rebuild_usage();
            }
            report.dropped_actors = dropped_actors.len();
        }

        let with_data_before = self.mods_with_data();
        // A disabled owner may have only a schema ledger row. Preserve its last
        // compatible save and schema even if the caller also lists it as installed.
        for m in protected {
            if self.mod_ledger.contains_key(m) || with_data_before.contains(m) {
                self.mod_ledger.entry(m.clone()).or_default().parked = true;
            }
        }
        for m in installed.difference(protected) {
            if self.mod_ledger.contains_key(m) || with_data_before.contains(m) {
                let entry = self.mod_ledger.entry(m.clone()).or_default();
                entry.last_seen = now;
                entry.parked = false;
            }
        }
        for m in with_data_before {
            if installed.contains(&m) || protected.contains(&m) {
                continue;
            }
            // First time seen missing (or a version 1 file): mark parked starting at `now - 1`.
            let entry = self.mod_ledger.entry(m.clone()).or_insert(ModLedgerEntry {
                last_seen: now - 1,
                schema_version: 1,
                parked: true,
            });
            entry.parked = true;
            let last_seen = entry.last_seen;
            if let Some(orphan_keep_saves) = policy.orphan_keep_saves {
                let missing_for = now.saturating_sub(last_seen);
                if missing_for > orphan_keep_saves {
                    let removed = self.remove_mod_data(&m);
                    self.mod_ledger.remove(&m);
                    report.dropped_orphan_mods.insert(m, removed);
                } else {
                    report
                        .kept_orphan_mods
                        .insert(m, orphan_keep_saves + 1 - missing_for);
                }
            }
        }

        // Enforce the total parked byte budget by evicting least-recently-seen parked mods.
        let mut parked_candidates: Vec<(u64, String, usize)> = self
            .mod_ledger
            .iter()
            .filter(|(m, e)| e.parked && !installed.contains(*m) && !protected.contains(*m))
            .filter_map(|(m, e)| {
                let bytes = self.mod_total_bytes(m);
                (bytes > 0).then(|| (e.last_seen, m.clone(), bytes))
            })
            .collect();
        let mut total_parked_bytes: usize = parked_candidates.iter().map(|(_, _, b)| *b).sum();
        if total_parked_bytes > policy.parked_bytes_max {
            parked_candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            for (_, mod_id, bytes) in parked_candidates {
                if total_parked_bytes <= policy.parked_bytes_max {
                    break;
                }
                let entries = self.remove_mod_data(&mod_id);
                self.mod_ledger.remove(&mod_id);
                total_parked_bytes = total_parked_bytes.saturating_sub(bytes);
                report
                    .evicted_parked_mods
                    .insert(mod_id, EvictedParkedMod { entries, bytes });
            }
        }

        // Discard empty ledger rows only for absent, unprotected mods.
        let with_data = self.mods_with_data();
        self.mod_ledger
            .retain(|m, _| installed.contains(m) || protected.contains(m) || with_data.contains(m));
        for (m, e) in &self.mod_ledger {
            if e.parked {
                report.parked_mods.insert(m.clone());
            }
        }
        report
    }

    fn remove_mod_data(&mut self, mod_id: &str) -> usize {
        let prefix = format!("{mod_id}:");
        let before = self.entries.len() + self.actor_entries.len();
        self.usage.remove(mod_id);
        self.entries.retain(|k, _| !k.starts_with(&prefix));
        self.actor_entries.retain(|(_, m, _), _| m != mod_id);
        before - (self.entries.len() + self.actor_entries.len())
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

    /// Isolated mod-range items stored in this co-save (`<mod_id>:<name>` to count), stripped
    /// from live engine state before saving so the game's own save never holds mod IDs.
    #[must_use]
    pub fn isolated_mod_items(&self) -> BTreeMap<String, u32> {
        self.issued_ids
            .range(ISOLATED_ITEM_PREFIX.to_vec()..)
            .take_while(|(k, _)| k.starts_with(ISOLATED_ITEM_PREFIX))
            .filter_map(|(k, &v)| {
                let id = std::str::from_utf8(&k[ISOLATED_ITEM_PREFIX.len()..]).ok()?;
                let count = u32::try_from(v).ok()?;
                (count > 0).then(|| (id.to_owned(), count))
            })
            .collect()
    }

    /// Replaces the isolated mod-range item rows with `rows` (entries with count `0` are omitted).
    pub fn set_isolated_mod_items(&mut self, rows: &BTreeMap<String, u32>) {
        self.issued_ids
            .retain(|k, _| !k.starts_with(ISOLATED_ITEM_PREFIX));
        for (id, &count) in rows {
            if count == 0 {
                continue;
            }
            let mut key = ISOLATED_ITEM_PREFIX.to_vec();
            key.extend_from_slice(id.as_bytes());
            if key.len() <= MAX_ISSUED_KEY_BYTES {
                self.issued_ids.insert(key, u64::from(count));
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

    /// Serializes this store into canonical `FXCS` v3 binary format with separate header and body
    /// IEEE CRC32 checksums.
    pub fn to_bytes(&self) -> Result<Vec<u8>, CoSaveError> {
        if self.entries.len() > MAX_COSAVE_ENTRIES {
            return Err(CoSaveError::EntryLimitExceeded {
                actual: self.entries.len(),
                max: MAX_COSAVE_ENTRIES,
            });
        }

        let mut total_size = COSAVE_V3_HEADER_LEN;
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

        let mut flags = 0u16;
        if self.pending {
            flags |= COSAVE_FLAG_PENDING;
        }
        if self.has_parked_data() {
            flags |= COSAVE_FLAG_HAS_PARKED;
        }
        if self.has_journal() {
            flags |= COSAVE_FLAG_HAS_JOURNAL;
        }
        let entry_count =
            u32::try_from(self.entries.len()).map_err(|_| CoSaveError::EntryLimitExceeded {
                actual: self.entries.len(),
                max: MAX_COSAVE_ENTRIES,
            })?;

        let mut out = Vec::with_capacity(total_size);
        out.extend_from_slice(&COSAVE_MAGIC); // 0..4
        out.extend_from_slice(&COSAVE_FORMAT_VERSION.to_le_bytes()); // 4..6
        out.extend_from_slice(&flags.to_le_bytes()); // 6..8
        out.extend_from_slice(&(COSAVE_V3_HEADER_LEN as u32).to_le_bytes()); // 8..12
        out.extend_from_slice(&entry_count.to_le_bytes()); // 12..16
        out.extend_from_slice(&self.lineage.to_le_bytes()); // 16..32
        out.extend_from_slice(&self.checkpoint.to_le_bytes()); // 32..40
        out.extend_from_slice(&self.written_unix_ms.to_le_bytes()); // 40..48
        out.push(COSAVE_HASH_ALG_SHA256); // 48
        out.extend_from_slice(&[0u8; 7]); // 49..56 reserved
        let save_hash = if self.pending {
            [0u8; 32]
        } else {
            self.save_hash.unwrap_or([0u8; 32])
        };
        out.extend_from_slice(&save_hash); // 56..88
        out.extend_from_slice(&self.replaces.unwrap_or([0u8; 32])); // 88..120
        out.extend_from_slice(&self.game_build); // 120..152
        out.extend_from_slice(&0u32.to_le_bytes()); // 152..156 body CRC32 placeholder
        out.extend_from_slice(&0u32.to_le_bytes()); // 156..160 header CRC32 placeholder
        debug_assert_eq!(out.len(), COSAVE_V3_HEADER_LEN);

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

        self.write_v3_sections(&mut out)?;

        let body_crc = crc32_ieee(&out[COSAVE_V3_HEADER_LEN..]);
        out[152..156].copy_from_slice(&body_crc.to_le_bytes());
        let header_crc = crc32_ieee(&out[0..156]);
        out[156..160].copy_from_slice(&header_crc.to_le_bytes());
        Ok(out)
    }

    /// Loads and validates a co-save sidecar directly from `path`.
    pub fn load_from_file(path: &Path) -> Result<Self, CoSaveError> {
        Self::load_from_file_with_header(path).map(|(_, store)| store)
    }

    /// Returns the on-disk header, including checksums, and validated store
    /// from one bounded read so callers can verify a prior selection.
    pub fn load_from_file_with_header(path: &Path) -> Result<(CoSaveHeader, Self), CoSaveError> {
        let bytes = read_file_bounded(path, MAX_COSAVE_FILE_BYTES).map_err(|err| match err {
            ReadBoundedError::Io(source) => CoSaveError::Io {
                path: path.to_path_buf(),
                source,
            },
            ReadBoundedError::FileTooLarge { actual, max } => {
                CoSaveError::FileTooLarge { actual, max }
            }
        })?;
        Self::decode_with_header(&bytes)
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
        if new > old && actor_total > limits.bytes_per_actor {
            return Err(CoSaveError::ActorQuotaExceeded {
                mod_id: self.mod_id.clone(),
                scope: "per actor",
                actual: actor_total,
                max: limits.bytes_per_actor,
            });
        }
        let mod_total = self.store.mod_actor_bytes(&self.mod_id) - old + new;
        if new > old && mod_total > limits.bytes_per_mod {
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
        let size = bytes.len();
        self.store.check_growth(&self.mod_id, old, new)?;
        self.store.actor_entries.insert(key, bytes);
        self.store
            .usage
            .entry(self.mod_id.clone())
            .or_default()
            .actors = mod_total;
        if self.store.journal_enabled {
            let jkey = format!("actor:{}/{slug}", self.actor);
            self.store
                .record_journal_entry(&self.mod_id, jkey, CoSaveJournalOp::ActorSet, size);
        }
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
        let Some(value) =
            self.store
                .actor_entries
                .remove(&(self.actor, self.mod_id.clone(), slug.to_owned()))
        else {
            return Ok(false);
        };
        let mut usage = self.store.usage_for(&self.mod_id);
        usage.actors -= record_bytes(slug, &value);
        self.store.update_usage(&self.mod_id, usage);
        if self.store.journal_enabled {
            let jkey = format!("actor:{}/{slug}", self.actor);
            self.store
                .record_journal_entry(&self.mod_id, jkey, CoSaveJournalOp::ActorDelete, 0);
        }
        Ok(true)
    }

    /// Removes everything this mod stores for this actor; returns the entry count.
    pub fn clear(&mut self) -> usize {
        let before = self.store.actor_entries.len();
        let (actor, mod_id) = (self.actor, self.mod_id.clone());
        let mut usage = self.store.usage_for(&mod_id);
        self.store.actor_entries.retain(|(a, m, slug), value| {
            if *a == actor && *m == mod_id {
                usage.actors -= record_bytes(slug, value);
                return false;
            }
            true
        });
        self.store.update_usage(&mod_id, usage);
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
        let size = bytes.len();
        let old = self
            .store
            .entries
            .get(&full_key)
            .map_or(0, |v| record_bytes(&full_key, v));
        let new = record_bytes(&full_key, &bytes);
        self.store.check_growth(self.mod_id, old, new)?;
        self.store.entries.insert(full_key, bytes);
        let mut usage = self.store.usage_for(self.mod_id);
        usage.global = usage.global - old + new;
        self.store.update_usage(self.mod_id, usage);
        if self.store.journal_enabled {
            self.store
                .record_journal_entry(self.mod_id, slug, CoSaveJournalOp::Set, size);
        }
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
        let Some(value) = self.store.entries.remove(&full_key) else {
            return Ok(false);
        };
        let mut usage = self.store.usage_for(self.mod_id);
        usage.global -= record_bytes(&full_key, &value);
        self.store.update_usage(self.mod_id, usage);
        if self.store.journal_enabled {
            self.store
                .record_journal_entry(self.mod_id, slug, CoSaveJournalOp::Delete, 0);
        }
        Ok(true)
    }

    /// Removes all entries belonging strictly to `self.mod_id`, leaving all other mods intact.
    pub fn clear(&mut self) {
        self.store
            .entries
            .retain(|k, _| !k.starts_with(&self.prefix));
        let mut usage = self.store.usage_for(self.mod_id);
        usage.global = 0;
        self.store.update_usage(self.mod_id, usage);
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
