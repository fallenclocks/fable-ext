//! The versioned ID table: stable ID names, per-build RVAs and fallback signatures.
//!
//! The table is its own data file, separate from the FableExt binaries, so a game
//! patch only needs a table update. The runtime zip bundles the current table, and a
//! newer standalone `fablex-ids.json` overrides it (see [`crate::installed`]). It contains ID
//! names, RVAs and short signatures only.
//!
//! ```json
//! {
//!   "format": 1,
//!   "game": "fable",
//!   "table_version": 3,
//!   "ids": {
//!     "player.apply_damage": {
//!       "kind": "function",
//!       "description": "Applies a damage packet to a character",
//!       "signatures": [
//!         { "kind": "pattern", "pattern": "48 89 5C 24 ?? 57 48 83 EC 20 8B FA" },
//!         { "kind": "string_ref", "string": "ApplyDamage", "offset": -32 }
//!       ]
//!     }
//!   },
//!   "builds": {
//!     "<lowercase sha256 of the EXE>": {
//!       "exe_version": "1.0.0.0",
//!       "steam_build_id": 12345678,
//!       "offsets": { "player.apply_damage": "0x1A2B30" }
//!     }
//!   }
//! }
//! ```

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::AddrlibError;
use crate::sig::{Signature, MAX_FIELD_OFFSET};
use fablex_bridge_api::ValueType;
use sledgehammer_scan::{Anchor, AnchorTable};

/// Current ID table format version.
pub const ID_TABLE_FORMAT: u32 = 1;

/// What an ID points at (`function`, `data`, `vtable`, `field_offset`). Sledgehammer's
/// [`sledgehammer_scan::TargetKind`], which serializes exactly as this table always has.
pub use sledgehammer_scan::TargetKind as IdKind;

/// The type and value type of a `field_offset` ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldSpec {
    /// Type that declares the field: a decorated RTTI name (`.?AVPlayerCharacter@@`) or a
    /// readable one (`PlayerCharacter`) for types without RTTI.
    pub owner: String,
    /// Scalar type of the field.
    #[serde(rename = "type")]
    pub value_type: ValueType,
}

/// Definition of one stable ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdEntry {
    /// What the ID points at.
    pub kind: IdKind,
    /// Short description for modders.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Fallback signatures, tried in order on builds the table does not list.
    pub signatures: Vec<Signature>,
    /// For functions that take a file path (the lifecycle save and load IDs): which
    /// integer argument holds it and how it is encoded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_arg: Option<PathArg>,
    /// Owner type and value type; required for `field_offset` IDs, refused on others.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<FieldSpec>,
}

/// Highest argument index a [`PathArg`] may name (lifecycle hooks forward eight).
pub const MAX_PATH_ARG_INDEX: u8 = 7;

/// Text encoding of a path argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PathEncoding {
    /// NUL-terminated UTF-8 / ANSI bytes.
    Utf8,
    /// NUL-terminated UTF-16LE (`wchar_t*`).
    Utf16,
}

/// Where a hooked function receives a file path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PathArg {
    /// Zero-based integer argument index (0 = `rcx`, 1 = `rdx`, 2 = `r8`, 3 = `r9`,
    /// 4..=7 = stack arguments).
    pub index: u8,
    /// How the string is encoded.
    pub encoding: PathEncoding,
}

/// RVAs for one exact game build (Sledgehammer's [`sledgehammer_scan::BuildEntry`]:
/// `exe_version`, optional `steam_build_id`, `offsets`).
pub use sledgehammer_scan::BuildEntry;

/// The whole ID table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdTable {
    /// Table format version ([`ID_TABLE_FORMAT`]).
    pub format: u32,
    /// Game identifier, always `"fable"` for now.
    pub game: String,
    /// Monotonic table revision, bumped by every regeneration.
    pub table_version: u32,
    /// ID definitions keyed by stable name.
    pub ids: BTreeMap<String, IdEntry>,
    /// Known builds keyed by lowercase hex SHA-256 of the game EXE.
    #[serde(default)]
    pub builds: BTreeMap<String, BuildEntry>,
}

/// Returns `true` if `name` is a valid stable ID: lowercase dotted segments of
/// `[a-z0-9_]`, at least two segments, the first starting with a letter, at most
/// 128 bytes (e.g. `player.apply_damage`).
#[must_use]
pub fn is_valid_id_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 128 {
        return false;
    }
    let mut segments = 0;
    for segment in name.split('.') {
        if segment.is_empty()
            || !segment
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            return false;
        }
        segments += 1;
    }
    segments >= 2 && name.as_bytes()[0].is_ascii_lowercase()
}

/// Returns `true` if `hash` is 64 lowercase hex digits.
pub use sledgehammer_scan::is_valid_sha256;

impl IdTable {
    /// Creates an empty table at `table_version` 1.
    #[must_use]
    pub fn new(game: &str) -> Self {
        Self {
            format: ID_TABLE_FORMAT,
            game: game.to_owned(),
            table_version: 1,
            ids: BTreeMap::new(),
            builds: BTreeMap::new(),
        }
    }

    /// Parses and validates a table from JSON text.
    pub fn from_json(text: &str) -> Result<Self, AddrlibError> {
        let table: Self = serde_json::from_str(text)?;
        table.validate()?;
        Ok(table)
    }

    /// Loads and validates a table from disk.
    pub fn load(path: &Path) -> Result<Self, AddrlibError> {
        Self::from_json(&std::fs::read_to_string(path)?)
    }

    /// Serializes to pretty JSON with a trailing newline (stable key order).
    pub fn to_json(&self) -> Result<String, AddrlibError> {
        let mut text = serde_json::to_string_pretty(self)?;
        text.push('\n');
        Ok(text)
    }

    /// Validates semantic rules that serde cannot express.
    pub fn validate(&self) -> Result<(), AddrlibError> {
        let bad = |msg: String| Err(AddrlibError::InvalidTable(msg));
        if self.format != ID_TABLE_FORMAT {
            return bad(format!(
                "unsupported format {} (this build reads format {ID_TABLE_FORMAT})",
                self.format
            ));
        }
        if self.table_version == 0 {
            return bad("table_version must be at least 1".to_owned());
        }
        for (name, entry) in &self.ids {
            if !is_valid_id_name(name) {
                return bad(format!(
                    "ID '{name}' must be lowercase dotted segments like 'player.apply_damage'"
                ));
            }
            if let Some(p) = entry.path_arg {
                if p.index > MAX_PATH_ARG_INDEX {
                    return bad(format!(
                        "ID '{name}' path_arg.index {} is above {MAX_PATH_ARG_INDEX}",
                        p.index
                    ));
                }
            }
            let is_field = entry.kind == IdKind::FieldOffset;
            match (&entry.field, is_field) {
                (None, true) => {
                    return bad(format!(
                        "field_offset ID '{name}' needs \"field\": {{ \"owner\", \"type\" }}"
                    ))
                }
                (Some(_), false) => {
                    return bad(format!(
                        "ID '{name}' has a \"field\" block but its kind is not field_offset"
                    ))
                }
                (Some(f), true) if f.owner.trim().is_empty() => {
                    return bad(format!("field_offset ID '{name}' has an empty owner type"))
                }
                _ => {}
            }
            if is_field && entry.path_arg.is_some() {
                return bad(format!("field_offset ID '{name}' cannot have a path_arg"));
            }
            if entry.signatures.is_empty() {
                return bad(format!("ID '{name}' needs at least one fallback signature"));
            }
            for (idx, sig) in entry.signatures.iter().enumerate() {
                if let Err(why) = sig.validate() {
                    return bad(format!("ID '{name}' signature #{idx}: {why}"));
                }
                if sig.is_field() != is_field {
                    return bad(format!(
                        "ID '{name}' signature #{idx}: {}",
                        if is_field {
                            "a field_offset ID only takes field_disp signatures"
                        } else {
                            "field_disp signatures belong to field_offset IDs"
                        }
                    ));
                }
            }
        }
        for (hash, build) in &self.builds {
            if !is_valid_sha256(hash) {
                return bad(format!(
                    "build key '{hash}' is not a lowercase SHA-256 hex digest"
                ));
            }
            for (id, value) in &build.offsets {
                let Some(entry) = self.ids.get(id) else {
                    return bad(format!("build {hash} lists unknown ID '{id}'"));
                };
                if entry.kind == IdKind::FieldOffset && value.0 > MAX_FIELD_OFFSET {
                    return bad(format!(
                        "build {hash}: field offset {value} of '{id}' is above {MAX_FIELD_OFFSET:#X}"
                    ));
                }
            }
        }
        Ok(())
    }

    /// Stable fingerprint of the ID definitions, used to invalidate scan caches when
    /// signatures change. FNV-1a 64 over the canonical JSON of `ids`.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        let canonical = serde_json::to_vec(&self.ids).unwrap_or_default();
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in canonical {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
        }
        format!("{hash:016x}")
    }

    /// The anchors Sledgehammer resolves, regenerates and repairs: each ID's kind and
    /// signatures, the known builds, and `table_version` as the revision.
    #[must_use]
    pub fn anchors(&self) -> AnchorTable {
        AnchorTable {
            revision: self.table_version,
            anchors: self
                .ids
                .iter()
                .map(|(name, e)| (name.clone(), Anchor::new(e.kind, e.signatures.clone())))
                .collect(),
            builds: self.builds.clone(),
        }
    }

    /// This table with the builds, revision and signatures of `anchors` (a result of
    /// [`Self::anchors`] after regeneration or repair). Descriptions, path arguments and
    /// field metadata are kept; anchors this table does not define are ignored.
    #[must_use]
    pub fn with_anchors(&self, anchors: &AnchorTable) -> Self {
        let mut out = self.clone();
        out.table_version = anchors.revision;
        out.builds = anchors.builds.clone();
        for (name, entry) in &mut out.ids {
            if let Some(a) = anchors.anchors.get(name) {
                entry.signatures = a.signatures.clone();
            }
        }
        out
    }

    /// Returns the latest build only if its identity is unambiguous.
    #[must_use]
    pub fn latest_build(&self) -> Option<(&str, &BuildEntry)> {
        self.select_baseline(None, None).ok().flatten()
    }

    // Keep in sync with AnchorTable::select_baseline until the Sledgehammer pin
    // supports explicit predecessors. A missing Steam ID cannot be ordered.
    pub(crate) fn select_baseline(
        &self,
        exclude: Option<&str>,
        previous: Option<&str>,
    ) -> Result<Option<(&str, &BuildEntry)>, String> {
        let history = self
            .builds
            .iter()
            .filter(|(k, _)| Some(k.as_str()) != exclude)
            .map(|(k, b)| (k.as_str(), b));
        let latest = history.clone().filter_map(|(_, b)| b.steam_build_id).max();
        if let Some(sha) = previous {
            if Some(sha) == exclude {
                return Err(
                    "--old-exe matches the target. Supply a different previous build".into(),
                );
            }
            let (key, entry) = self
                .builds
                .get_key_value(sha)
                .ok_or_else(|| format!("--old-exe SHA-256 {sha} is absent from the table"))?;
            if entry.steam_build_id.is_some() && entry.steam_build_id != latest {
                return Err(format!(
                    "--old-exe {sha} is older than the latest prior Steam build"
                ));
            }
            return Ok(Some((key, entry)));
        }
        let mut candidates =
            history.filter(|(_, b)| b.steam_build_id.is_none() || b.steam_build_id == latest);
        let first = candidates.next();
        if candidates.next().is_some() {
            return Err("ambiguous baseline: use addrlib patch --old-exe with the previous build or complete the Steam build IDs".into());
        }
        Ok(first)
    }
}
