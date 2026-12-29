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

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::AddrlibError;
use crate::gameplay::GameplayBindings;
use crate::records::RecordBindings;
use crate::sig::{Signature, MAX_FIELD_OFFSET};
use crate::values::ValueBindings;
use fablex_bridge_api::ValueType;
use sledgehammer_scan::{Anchor, AnchorTable, Rva};

/// Current ID table format version.
pub const ID_TABLE_FORMAT: u32 = 1;

/// Highest table feature level this build reads.
///
/// A table can carry `"min_reader": <n>` at the top level or on one ID. A build whose
/// level is below `n` leaves that table or that ID out. Whoever adds a key that changes
/// what an older build would do with the parts it does understand raises the level in
/// the same change; keys that are safe to ignore need no level.
///
/// The writer ([`IdTable::to_json`]) stamps the top-level `min_reader` from
/// `IdTable::required_reader_level`. Whoever raises this level adds the rule that asks
/// for it there, in the same change, or tables that need the new level go out unmarked.
pub const ID_TABLE_READER_LEVEL: u32 = 3;
// Level 2: a build's `held` list (IDs withheld on that build because patch day's
// independent roads disagreed). A reader that ignored it would resolve a held ID from
// its signatures, one of which may be the disputed road.
// Level 3: an ID's `module` and the table's `module_builds` (IDs in a DLL of the game). A reader
// that ignored them would look for such an ID in the EXE.

/// Keys of the table object this build knows.
const TABLE_KEYS: [&str; 11] = [
    "format",
    "game",
    "table_version",
    "ids",
    "builds",
    "module_builds",
    "gameplay",
    "records",
    "pipelines",
    "save_folder",
    "min_reader",
];
/// Keys of one ID this build knows.
const ID_KEYS: [&str; 10] = [
    "kind",
    "module",
    "tier",
    "description",
    "signatures",
    "path_arg",
    "field",
    "prototype",
    "success_return",
    "min_reader",
];
/// Keys of one build this build knows.
const BUILD_KEYS: [&str; 4] = ["exe_version", "steam_build_id", "offsets", "held"];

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

/// Maximum arguments carried by the register- and stack-preserving Lua hook thunk (`#270`):
/// 4 register slots (`rcx`/`rdx`/`r8`/`r9` or `xmm0`..`xmm3`) plus 4 stack slots.
pub const MAX_SCRIPT_HOOK_ARGS: usize = 8;

/// Parameter type in a [`FunctionPrototype`] (`#269`, `#270`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamType {
    /// 64-bit pointer (`void*`, object pointer, string pointer).
    #[serde(alias = "pointer")]
    Ptr,
    /// Signed/unsigned integer fitting in a 64-bit general-purpose register (`i32`, `u32`, `i64`, `u64`).
    #[serde(alias = "integer")]
    Int,
    /// 32-bit IEEE 754 floating-point argument (`xmm0`..`xmm3` or stack slot).
    F32,
    /// 64-bit IEEE 754 floating-point argument (`xmm0`..`xmm3` or stack slot).
    F64,
    /// Boolean argument (`0` = false, non-zero = true).
    Bool,
}

/// Return type in a [`FunctionPrototype`] (`#269`, `#270`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReturnType {
    /// Function returns nothing (`void`).
    #[default]
    Void,
    /// 64-bit pointer return (`rax`).
    #[serde(alias = "pointer")]
    Ptr,
    /// Integer return (`rax`).
    #[serde(alias = "integer")]
    Int,
    /// 32-bit floating-point return (`xmm0`).
    F32,
    /// 64-bit floating-point return (`xmm0`).
    F64,
    /// Boolean return (`al`).
    Bool,
}

/// Optional calling-convention prototype of a `function` ID in `fablex-ids.json` (`#269`, `#270`).
///
/// `fablex.addr.hook` uses this to convert arguments and return values accurately through the
/// register-preserving x64 hook thunk, and refuses IDs that lack a prototype or exceed what
/// the thunk can carry. Native plugins always hook with their own exact C/Rust signature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FunctionPrototype {
    /// Ordered parameter types.
    #[serde(default)]
    pub args: Vec<ParamType>,
    /// Return type (`void` when omitted).
    #[serde(default, rename = "return", alias = "ret")]
    pub ret: ReturnType,
}

impl FunctionPrototype {
    /// Constructs a new prototype from `args` and `ret`.
    #[must_use]
    pub fn new(args: Vec<ParamType>, ret: ReturnType) -> Self {
        Self { args, ret }
    }

    /// Standard four-integer-argument prototype (`(int, int, int, int) -> int`).
    #[must_use]
    pub fn four_ints() -> Self {
        Self {
            args: vec![
                ParamType::Int,
                ParamType::Int,
                ParamType::Int,
                ParamType::Int,
            ],
            ret: ReturnType::Int,
        }
    }

    /// Checks whether the register-preserving Lua hook thunk can carry this prototype (`#269`, `#270`).
    pub fn check_script_hook_support(&self, id: &str) -> Result<(), String> {
        if self.args.len() > MAX_SCRIPT_HOOK_ARGS {
            return Err(format!(
                "function '{id}' takes {} arguments, but Lua hooks carry at most {MAX_SCRIPT_HOOK_ARGS}; hook this function from a native plugin (Tier 3) instead",
                self.args.len()
            ));
        }
        Ok(())
    }
}

/// How a hooked lifecycle function's integer return value signals success (`#273`).
///
/// When absent on `game.save_game`, every return is treated as succeeded (backwards-compatible).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SuccessReturn {
    /// Any non-zero return value means success (typical `bool` / `BOOL`).
    NonZero,
    /// Zero means success (typical `errno` / `0 == OK`).
    Zero,
    /// Signed 32-bit return `>= 0` means success (typical Win32 `HRESULT` `SUCCEEDED(hr)`).
    NonNegative,
}

impl SuccessReturn {
    /// Evaluates whether `raw_return` from the game function indicates success.
    #[must_use]
    pub const fn is_success(self, raw_return: u64) -> bool {
        match self {
            Self::NonZero => raw_return != 0,
            Self::Zero => raw_return == 0,
            Self::NonNegative => (raw_return as i32) >= 0,
        }
    }
}

/// Definition of one stable ID.
/// Patch-day criticality tier of an ID in `fablex-ids.json`.
///
/// Separating critical `boot` hooks (`game.world_loaded`, `game.save_game`, `game.load_game`,
/// `game.update`) from `common` shared mod IDs and optional `domain` RPG hooks lets patch-day
/// hotfixes ship a 5-ID `boot` update first so 90%+ of data/Lua mods keep running while
/// lower-tier signatures are verified.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdTier {
    /// Core lifecycle/tick hooks needed by FableExt itself on patch day.
    Boot,
    /// High-traffic shared gameplay/actor IDs used across general mods.
    Common,
    /// Optional `0.x-experimental` domain bridge IDs.
    Domain,
}

impl IdTier {
    /// Lowercase snake_case label matching `fablex-ids.json`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Boot => "boot",
            Self::Common => "common",
            Self::Domain => "domain",
        }
    }
}

/// One named game anchor in `fablex-ids.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdEntry {
    /// What the ID points at.
    pub kind: IdKind,
    /// The DLL of the game that holds it, as a file name in lower case
    /// (`game-win64-shipping.dll`). Absent for the game's EXE.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module: Option<String>,
    /// Optional patch-day criticality tier (`boot`, `common`, `domain`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<IdTier>,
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
    /// Optional calling-convention prototype for `function` IDs (`#269`, `#270`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prototype: Option<FunctionPrototype>,
    /// Optional return-value success rule for lifecycle `function` IDs such as `game.save_game` (`#273`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub success_return: Option<SuccessReturn>,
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

/// Where the game keeps its saves, so that a load or save without a path can be matched to a
/// file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveFolder {
    /// The folder. `%VAR%` is expanded, for example `%LOCALAPPDATA%\\Game\\Saves`. Its
    /// subfolders count too.
    pub path: String,
    /// Which file names are saves (`*` and `?`), for a game that keeps index or settings files
    /// among them. Every file counts when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<String>,
}

impl SaveFolder {
    fn validate(&self) -> Result<(), String> {
        if self.path.trim().is_empty() {
            return Err("save_folder.path is empty".to_owned());
        }
        match self.files.as_deref() {
            Some("") => Err("save_folder.files is empty".to_owned()),
            Some(files) if files.contains(['/', '\\']) => Err(format!(
                "save_folder.files '{files}' must be a file name pattern without folders"
            )),
            _ => Ok(()),
        }
    }
}

/// RVAs for one exact game build (Sledgehammer's [`sledgehammer_scan::BuildEntry`]:
/// `exe_version`, optional `steam_build_id`, `offsets`, and `held`: IDs withheld on
/// this build, which fail to resolve on it under every policy).
pub use sledgehammer_scan::BuildEntry;

/// Known builds of the game's DLLs: file name in lower case, then SHA-256 of the DLL.
pub type ModuleBuilds = BTreeMap<String, BTreeMap<String, BuildEntry>>;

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
    /// The same for the game's DLLs: by the file name that IDs give as their `module`, and
    /// then by the lowercase hex SHA-256 of that DLL.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub module_builds: ModuleBuilds,
    /// How the gameplay functions (`fablex.player`, `fablex.inventory`, ...) use the IDs.
    #[serde(default, skip_serializing_if = "GameplayBindings::is_empty")]
    pub gameplay: GameplayBindings,
    /// Where residents and settlements are (`fablex.residents`, `fablex.settlements`).
    #[serde(default, skip_serializing_if = "RecordBindings::is_empty")]
    pub records: RecordBindings,
    /// Which game functions work out the values that mods change (`fablex.pipeline`).
    #[serde(default, skip_serializing_if = "ValueBindings::is_empty")]
    pub pipelines: ValueBindings,
    /// Where the game keeps its saves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub save_folder: Option<SaveFolder>,
}

/// What [`IdTable::from_json`] deserializes: the top-level `min_reader` marker and the
/// fields of [`IdTable`], with the same serde attributes. Keep the two in step; the full
/// struct literal in `from_json` fails to compile when a field is missing here.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTable {
    #[serde(default)]
    min_reader: u32,
    format: u32,
    game: String,
    table_version: u32,
    ids: BTreeMap<String, IdEntry>,
    #[serde(default)]
    builds: BTreeMap<String, BuildEntry>,
    #[serde(default)]
    module_builds: ModuleBuilds,
    #[serde(default)]
    gameplay: GameplayBindings,
    #[serde(default)]
    records: RecordBindings,
    #[serde(default)]
    pipelines: ValueBindings,
    #[serde(default)]
    save_folder: Option<SaveFolder>,
}

/// What [`IdTable::from_json_tolerant`] left out of a table it accepted.
///
/// A table from a newer FableExt can hold things this build does not understand. The
/// tolerant reader leaves out the smallest part that could behave differently because of
/// them (one signature, one ID, one stored offset, one build) and lists it here, so a
/// game patch table still reaches a build that shipped before the table grew.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TableReadReport {
    /// IDs left out, each with the reason.
    pub skipped_ids: BTreeMap<String, String>,
    /// Signatures left out, by ID: `#<index in the file>: <reason>`.
    pub dropped_signatures: BTreeMap<String, Vec<String>>,
    /// Builds left out, each with the reason.
    pub skipped_builds: BTreeMap<String, String>,
    /// Stored offsets left out, by build: `<id>: <reason>`.
    pub dropped_offsets: BTreeMap<String, Vec<String>>,
    /// Gameplay recipes left out, by key (`functions.player.set_health`), with the reason.
    pub skipped_gameplay: BTreeMap<String, String>,
    /// Parts of the `records` block left out (`residents`, `residents.name`), with the reason.
    pub skipped_records: BTreeMap<String, String>,
    /// Recipes of the `pipelines` block left out (`economy.price[0]`), with the reason.
    pub skipped_pipelines: BTreeMap<String, String>,
    /// Keys this build does not know and ignored (`<key>`, `ids.*.<key>`, `builds.*.<key>`).
    pub ignored_keys: BTreeSet<String>,
}

impl TableReadReport {
    /// `true` when nothing was left out or ignored.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.skipped_ids.is_empty()
            && self.dropped_signatures.is_empty()
            && self.skipped_builds.is_empty()
            && self.dropped_offsets.is_empty()
            && self.skipped_gameplay.is_empty()
            && self.skipped_records.is_empty()
            && self.skipped_pipelines.is_empty()
            && self.ignored_keys.is_empty()
    }

    /// One log line per kind of omission, naming at most eight items each.
    #[must_use]
    pub fn log_lines(&self) -> Vec<String> {
        fn named<'a>(names: impl Iterator<Item = &'a String>) -> String {
            let all: Vec<&str> = names.map(String::as_str).collect();
            let shown = all.iter().take(8).copied().collect::<Vec<_>>().join(", ");
            if all.len() > 8 {
                format!("{shown} and {} more", all.len() - 8)
            } else {
                shown
            }
        }
        let mut out = Vec::new();
        if !self.skipped_ids.is_empty() {
            out.push(format!(
                "{} ID(s) need a newer FableExt and are unavailable: {}",
                self.skipped_ids.len(),
                named(self.skipped_ids.keys())
            ));
        }
        if !self.dropped_signatures.is_empty() {
            out.push(format!(
                "signatures this build cannot read were left out for: {}",
                named(self.dropped_signatures.keys())
            ));
        }
        if !self.skipped_builds.is_empty() {
            out.push(format!(
                "{} build entry(ies) could not be read and were left out",
                self.skipped_builds.len()
            ));
        }
        if !self.dropped_offsets.is_empty() {
            out.push(format!(
                "stored offsets were left out for {} build(s)",
                self.dropped_offsets.len()
            ));
        }
        if !self.skipped_gameplay.is_empty() {
            out.push(format!(
                "{} gameplay recipe(s) could not be used and are off: {}",
                self.skipped_gameplay.len(),
                named(self.skipped_gameplay.keys())
            ));
        }
        if !self.skipped_records.is_empty() {
            out.push(format!(
                "{} part(s) of the residents and settlements could not be used and are off: {}",
                self.skipped_records.len(),
                named(self.skipped_records.keys())
            ));
        }
        if !self.skipped_pipelines.is_empty() {
            out.push(format!(
                "{} value recipe(s) could not be used and are off: {}",
                self.skipped_pipelines.len(),
                named(self.skipped_pipelines.keys())
            ));
        }
        if !self.ignored_keys.is_empty() {
            out.push(format!(
                "ignored keys from a newer table format: {}",
                named(self.ignored_keys.iter())
            ));
        }
        out
    }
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

/// Returns `true` if `name` can be the `module` of an ID: the file name of a DLL, in lower
/// case and without a folder.
#[must_use]
pub fn is_valid_module_name(name: &str) -> bool {
    name.len() <= 128
        && name.len() > ".dll".len()
        && name.ends_with(".dll")
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(|c| c.is_uppercase() || c.is_control())
}

/// Returns `true` if `hash` is 64 lowercase hex digits.
pub use sledgehammer_scan::is_valid_sha256;

impl IdTable {
    /// Fields that a `gameplay` or `pipelines` recipe writes through and that have fewer than two different
    /// signatures. Nothing would notice if the only one found another field after an update,
    /// and a mod would then write there.
    #[must_use]
    pub fn written_fields_without_cross_check(&self) -> Vec<String> {
        let mut fields = self.gameplay.written_fields(&self.ids);
        fields.extend(self.pipelines.written_fields());
        fields
            .into_iter()
            .filter(|id| {
                let signatures = &self.ids[*id].signatures;
                signatures.iter().all(|s| *s == signatures[0])
            })
            .map(str::to_owned)
            .collect()
    }

    /// Creates an empty table at `table_version` 1.
    #[must_use]
    pub fn new(game: &str) -> Self {
        Self {
            format: ID_TABLE_FORMAT,
            game: game.to_owned(),
            table_version: 1,
            ids: BTreeMap::new(),
            builds: BTreeMap::new(),
            module_builds: BTreeMap::new(),
            gameplay: GameplayBindings::default(),
            records: RecordBindings::default(),
            pipelines: ValueBindings::default(),
            save_folder: None,
        }
    }

    /// Parses and validates a table from JSON text, refusing anything this build does
    /// not know. Tools that write tables use this, so nothing is lost on the way through.
    pub fn from_json(text: &str) -> Result<Self, AddrlibError> {
        // Read through a mirror of `IdTable` plus the top-level marker. A mirror (and not
        // `#[serde(flatten)]`) keeps serde's own errors at the line they happened on,
        // which matters for tables edited by hand.
        let raw: RawTable = serde_json::from_str(text)?;
        if raw.min_reader > ID_TABLE_READER_LEVEL {
            return Err(AddrlibError::InvalidTable(format!(
                "this table {}",
                reader_level_error(u64::from(raw.min_reader))
            )));
        }
        // A full struct literal: a field added to `IdTable` fails to compile here until
        // `RawTable` follows.
        let RawTable {
            min_reader: _,
            format,
            game,
            table_version,
            ids,
            builds,
            module_builds,
            gameplay,
            records,
            pipelines,
            save_folder,
        } = raw;
        let table = Self {
            format,
            game,
            table_version,
            ids,
            builds,
            module_builds,
            gameplay,
            records,
            pipelines,
            save_folder,
        };
        table.validate()?;
        Ok(table)
    }

    /// Loads and validates a table from disk (strict, see [`Self::from_json`]).
    pub fn load(path: &Path) -> Result<Self, AddrlibError> {
        Self::from_json(&std::fs::read_to_string(path)?)
    }

    /// Parses a table the way an installed runtime must: parts this build does not
    /// understand are left out and reported instead of making the whole table unreadable.
    ///
    /// The table is still refused when it is not JSON, when `format` differs, when the
    /// top-level `min_reader` is above [`ID_TABLE_READER_LEVEL`], or when `game`,
    /// `table_version` or `ids` are missing or malformed. Otherwise:
    ///
    /// - an unknown key on the table, an ID or a build is ignored;
    /// - a signature of an unknown kind, or with a field this build does not know, is
    ///   left out;
    /// - an ID is left out when its `kind`, `field` or `path_arg` cannot be read, or its
    ///   `min_reader` is above this build's level;
    /// - an ID whose signatures were all left out stays usable on the builds that store
    ///   an offset for it, and is left out when no build does;
    /// - a stored offset is left out when its ID is unknown or its value cannot be read;
    /// - a `save_folder` this build cannot read is ignored;
    /// - a gameplay or value recipe is left out when it cannot be read, breaks a rule, or uses an ID
    ///   or a recipe that was left out.
    ///
    /// Never write a table read this way back to disk: what it left out would be lost.
    pub fn from_json_tolerant(text: &str) -> Result<(Self, TableReadReport), AddrlibError> {
        let bad = |msg: String| AddrlibError::InvalidTable(msg);
        let root: Value = serde_json::from_str(text)?;
        let Value::Object(root) = root else {
            return Err(bad("the table is not a JSON object".to_owned()));
        };
        let mut report = TableReadReport::default();

        let format = root.get("format").and_then(Value::as_u64);
        if format != Some(u64::from(ID_TABLE_FORMAT)) {
            return Err(bad(format!(
                "unsupported format {} (this build reads format {ID_TABLE_FORMAT})",
                root.get("format")
                    .map_or_else(|| "(none)".to_owned(), Value::to_string)
            )));
        }
        check_min_reader(&root).map_err(|why| bad(format!("this table {why}")))?;
        let game = root
            .get("game")
            .and_then(Value::as_str)
            .ok_or_else(|| bad("\"game\" must be a string".to_owned()))?
            .to_owned();
        let table_version = root
            .get("table_version")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|v| *v >= 1)
            .ok_or_else(|| {
                bad("\"table_version\" must be a whole number of at least 1".to_owned())
            })?;
        let ids_value = root
            .get("ids")
            .and_then(Value::as_object)
            .ok_or_else(|| bad("\"ids\" must be an object".to_owned()))?;
        note_unknown_keys(&root, &TABLE_KEYS, "", &mut report);

        let mut ids = BTreeMap::new();
        for (name, value) in ids_value {
            match read_id_tolerant(name, value, &mut report) {
                Ok(entry) => {
                    ids.insert(name.clone(), entry);
                }
                Err(why) => {
                    report.dropped_signatures.remove(name);
                    report.skipped_ids.insert(name.clone(), why);
                }
            }
        }

        let mut builds = match root.get("builds") {
            None | Some(Value::Null) => BTreeMap::new(),
            Some(Value::Object(map)) => read_builds_tolerant(map, None, &ids, &mut report),
            Some(_) => return Err(bad("\"builds\" must be an object".to_owned())),
        };
        let mut module_builds = ModuleBuilds::new();
        match root.get("module_builds") {
            None | Some(Value::Null) => {}
            Some(Value::Object(modules)) => {
                for (module, value) in modules {
                    match value {
                        Value::Object(map) if is_valid_module_name(module) => {
                            let read = read_builds_tolerant(map, Some(module), &ids, &mut report);
                            module_builds.insert(module.clone(), read);
                        }
                        _ => {
                            let why = "not the builds of a DLL".to_owned();
                            report.skipped_builds.insert(module.clone(), why);
                        }
                    }
                }
            }
            Some(_) => return Err(bad("\"module_builds\" must be an object".to_owned())),
        }

        // An ID with no signature left can still be served from a stored offset. With
        // neither, nothing could ever resolve it.
        let unlocatable: Vec<String> = ids
            .iter()
            .filter(|(name, entry)| {
                entry.signatures.is_empty()
                    && !builds
                        .values()
                        .chain(module_builds.values().flat_map(BTreeMap::values))
                        .any(|b: &BuildEntry| b.offsets.contains_key(*name))
            })
            .map(|(name, _)| name.clone())
            .collect();
        for name in unlocatable {
            ids.remove(&name);
            let unread = report.dropped_signatures.remove(&name).unwrap_or_default();
            let why = if unread.is_empty() {
                "no signature and no stored offset".to_owned()
            } else {
                format!(
                    "no signature this build can read ({}) and no stored offset",
                    unread.join("; ")
                )
            };
            report.skipped_ids.insert(name, why);
        }

        // A hold on an ID that was left out has nothing left to hold.
        let of_modules = module_builds.values_mut().flat_map(BTreeMap::values_mut);
        for build in builds.values_mut().chain(of_modules) {
            build.held.retain(|id| ids.contains_key(id));
        }

        // Read last: a recipe that uses an ID left out above has to go too.
        let gameplay = match root.get("gameplay") {
            None | Some(Value::Null) => GameplayBindings::default(),
            Some(block) => {
                let (gameplay, skipped) = GameplayBindings::from_value_tolerant(block, &ids);
                report.skipped_gameplay = skipped;
                gameplay
            }
        };

        let records = match root.get("records") {
            None | Some(Value::Null) => RecordBindings::default(),
            Some(block) => {
                let (records, skipped) = RecordBindings::from_value_tolerant(block, &ids);
                report.skipped_records = skipped;
                records
            }
        };

        let pipelines = match root.get("pipelines") {
            None | Some(Value::Null) => ValueBindings::default(),
            Some(block) => {
                let (pipelines, skipped) = ValueBindings::from_value_tolerant(block, &ids);
                report.skipped_pipelines = skipped;
                pipelines
            }
        };

        // Without it, a load that gives no path pauses co-save writes, as it did before.
        let save_folder = root
            .get("save_folder")
            .and_then(|v| serde_json::from_value::<SaveFolder>(v.clone()).ok())
            .filter(|folder| folder.validate().is_ok());
        if save_folder.is_none() && root.get("save_folder").is_some_and(|v| !v.is_null()) {
            report.ignored_keys.insert("save_folder".to_owned());
        }

        let table = Self {
            format: ID_TABLE_FORMAT,
            game,
            table_version,
            ids,
            builds,
            module_builds,
            gameplay,
            records,
            pipelines,
            save_folder,
        };
        table.validate_rules(true)?;
        Ok((table, report))
    }

    /// Loads a table from disk the tolerant way (see [`Self::from_json_tolerant`]).
    pub fn load_tolerant(path: &Path) -> Result<(Self, TableReadReport), AddrlibError> {
        Self::from_json_tolerant(&std::fs::read_to_string(path)?)
    }

    /// Serializes to pretty JSON with a trailing newline (stable key order). A table
    /// that needs a reader level (see `required_reader_level`) gets a top-level
    /// `"min_reader"` as its first key; any other table is written without it.
    pub fn to_json(&self) -> Result<String, AddrlibError> {
        #[derive(Serialize)]
        struct Marked<'a> {
            min_reader: u32,
            #[serde(flatten)]
            table: &'a IdTable,
        }
        let mut text = match self.required_reader_level() {
            0 => serde_json::to_string_pretty(self)?,
            level => serde_json::to_string_pretty(&Marked {
                min_reader: level,
                table: self,
            })?,
        };
        text.push('\n');
        Ok(text)
    }

    /// The lowest table reader level that reads this table correctly: 0 when every
    /// reader does, 2 when a build holds an ID (an older reader would resolve a held ID
    /// from its signatures), 3 when an ID is in a DLL (an older reader would look for it in
    /// the EXE). Add the rule for a new level here.
    #[must_use]
    pub fn required_reader_level(&self) -> u32 {
        if !self.modules().is_empty() {
            3
        } else if self.builds.values().any(|b| !b.held.is_empty()) {
            2
        } else {
            0
        }
    }

    /// Validates semantic rules that serde cannot express.
    pub fn validate(&self) -> Result<(), AddrlibError> {
        self.validate_rules(false)
    }

    /// [`Self::validate`], optionally allowing IDs without signatures (the tolerant
    /// reader keeps those when a build stores an offset for them).
    fn validate_rules(&self, allow_offset_only: bool) -> Result<(), AddrlibError> {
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
        if let Some(Err(why)) = self.save_folder.as_ref().map(SaveFolder::validate) {
            return bad(why);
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
            if let Some(module) = &entry.module {
                if !is_valid_module_name(module) {
                    return bad(format!(
                        "ID '{name}' module '{module}' must be the file name of a DLL in lower case, without a folder"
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
            if entry.kind != IdKind::Function && entry.prototype.is_some() {
                return bad(format!(
                    "ID '{name}' has a \"prototype\" block but its kind is not function"
                ));
            }
            if entry.kind != IdKind::Function && entry.success_return.is_some() {
                return bad(format!(
                    "ID '{name}' has a \"success_return\" rule but its kind is not function"
                ));
            }
            // An offset is only ever used on the build that lists it, so data may do without a
            // signature: the game never runs it. A function may not. A hook on a wrong one
            // crashes the game.
            let is_data = is_field || entry.kind == IdKind::Data;
            let pinned = || is_data && self.has_offset(name, entry.module.as_deref());
            if entry.signatures.is_empty() && !allow_offset_only && !pinned() {
                return bad(format!(
                    "ID '{name}' needs at least one fallback signature{}",
                    if is_data {
                        ", or an offset for a build"
                    } else {
                        ""
                    }
                ));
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
        for module in self.module_builds.keys() {
            if !is_valid_module_name(module) {
                return bad(format!(
                    "module_builds key '{module}' must be the file name of a DLL in lower case"
                ));
            }
        }
        let of_exe = self.builds.iter().map(|b| (None, b));
        let of_modules = self
            .module_builds
            .iter()
            .flat_map(|(module, builds)| builds.iter().map(move |b| (Some(module.as_str()), b)));
        for (module, (hash, build)) in of_exe.chain(of_modules) {
            if !is_valid_sha256(hash) {
                return bad(format!(
                    "build key '{hash}' is not a lowercase SHA-256 hex digest"
                ));
            }
            for id in &build.held {
                if !self.ids.contains_key(id) {
                    return bad(format!("build {hash} holds unknown ID '{id}'"));
                }
                if build.offsets.contains_key(id) {
                    return bad(format!(
                        "build {hash} both holds '{id}' and stores an offset for it"
                    ));
                }
            }
            for (id, value) in &build.offsets {
                let Some(entry) = self.ids.get(id) else {
                    return bad(format!("build {hash} lists unknown ID '{id}'"));
                };
                if entry.module.as_deref() != module {
                    return bad(format!(
                        "build {hash} is a build of {}, but '{id}' is in {}",
                        module.unwrap_or("the EXE"),
                        entry.module.as_deref().unwrap_or("the EXE")
                    ));
                }
                if entry.kind == IdKind::FieldOffset && value.0 > MAX_FIELD_OFFSET {
                    return bad(format!(
                        "build {hash}: field offset {value} of '{id}' is above {MAX_FIELD_OFFSET:#X}"
                    ));
                }
            }
        }
        if let Err(why) = self.gameplay.validate(&self.ids) {
            return bad(why);
        }
        if let Err(why) = self.records.validate(&self.ids) {
            return bad(why);
        }
        if let Err(why) = self.pipelines.validate(&self.ids) {
            return bad(why);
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

    /// The DLLs that the table's IDs are in.
    #[must_use]
    pub fn modules(&self) -> BTreeSet<&str> {
        let of_ids = self.ids.values().filter_map(|e| e.module.as_deref());
        of_ids
            .chain(self.module_builds.keys().map(String::as_str))
            .collect()
    }

    /// The part of the table for one DLL: a table of its own with that DLL's IDs and builds in
    /// the places of the EXE's. What works on one file of the game ([`crate::resolve`],
    /// [`crate::regenerate`], [`crate::patch()`]) looks at the EXE's IDs, and at a DLL's when it
    /// is given the DLL's part. [`Self::with_part`] puts a changed part back.
    ///
    /// What joins IDs of several files (`gameplay`, `records`, `pipelines`) is not in a part.
    #[must_use]
    pub fn part(&self, module: &str) -> Self {
        let mut part = Self::new(&self.game);
        part.table_version = self.table_version;
        for (name, entry) in &self.ids {
            if entry.module.as_deref() == Some(module) {
                let entry = IdEntry {
                    module: None,
                    ..entry.clone()
                };
                part.ids.insert(name.clone(), entry);
            }
        }
        part.builds = self.module_builds.get(module).cloned().unwrap_or_default();
        part
    }

    /// This table with the IDs, builds and version of `part`, a changed [`Self::part`] of
    /// `module`. IDs of other files stay as they are.
    ///
    /// # Errors
    /// `part` has an ID that this table keeps in another file, or the result breaks a rule.
    pub fn with_part(&self, module: &str, part: Self) -> Result<Self, AddrlibError> {
        let mut out = self.clone();
        out.ids.retain(|_, e| e.module.as_deref() != Some(module));
        for (name, mut entry) in part.ids {
            if let Some(other) = out.ids.get(&name) {
                return Err(AddrlibError::InvalidTable(format!(
                    "ID '{name}' is already in {}",
                    other.module.as_deref().unwrap_or("the EXE")
                )));
            }
            entry.module = Some(module.to_owned());
            out.ids.insert(name, entry);
        }
        if part.builds.is_empty() {
            out.module_builds.remove(module);
        } else {
            out.module_builds.insert(module.to_owned(), part.builds);
        }
        out.table_version = part.table_version;
        out.validate()?;
        Ok(out)
    }

    /// Whether a build of the file that `id` is in has an offset for it.
    fn has_offset(&self, id: &str, module: Option<&str>) -> bool {
        let builds = match module {
            None => Some(&self.builds),
            Some(module) => self.module_builds.get(module),
        };
        let mut builds = builds.into_iter().flat_map(BTreeMap::values);
        builds.any(|b| b.offsets.contains_key(id))
    }

    /// The IDs in the EXE itself.
    fn exe_ids(&self) -> impl Iterator<Item = (&String, &IdEntry)> {
        self.ids.iter().filter(|(_, e)| e.module.is_none())
    }

    /// The anchors Sledgehammer resolves, regenerates and repairs: the kind and signatures of
    /// each ID in the EXE, the known builds, and `table_version` as the revision. IDs in a DLL
    /// are left out, so that nothing looks for them in the EXE: see [`Self::part`].
    #[must_use]
    pub fn anchors(&self) -> AnchorTable {
        AnchorTable {
            revision: self.table_version,
            anchors: self
                .exe_ids()
                .map(|(name, e)| (name.clone(), Anchor::new(e.kind, e.signatures.clone())))
                .collect(),
            builds: self.builds.clone(),
        }
    }

    /// This table with the revision, builds and signatures of `anchors` (a result of
    /// [`Self::anchors`] after regeneration or repair). Descriptions, path arguments and
    /// field metadata are kept.
    ///
    /// Refuses with [`AddrlibError::InvalidTable`], applying nothing, when the anchors
    /// do not belong to this table: an ID has no anchor, an anchor has another kind than
    /// its ID, an anchor is not an ID of this table, or a build stores an offset or a
    /// hold for a key this table does not define. A table must not take another
    /// project's anchors, and a silent no-op would let patch day report success while
    /// writing nothing.
    pub fn with_anchors(&self, anchors: &AnchorTable) -> Result<Self, AddrlibError> {
        let bad = |msg: String| Err(AddrlibError::InvalidTable(msg));
        let of_exe = |name: &String| self.ids.get(name).is_some_and(|e| e.module.is_none());
        for (name, entry) in self.exe_ids() {
            match anchors.anchors.get(name) {
                None => return bad(format!("anchors have no anchor for ID \"{name}\"")),
                Some(a) if a.kind != entry.kind => {
                    return bad(format!(
                        "anchor \"{name}\" is a {:?} but the ID is a {:?}",
                        a.kind, entry.kind
                    ));
                }
                Some(_) => {}
            }
        }
        if let Some(name) = anchors.anchors.keys().find(|k| !of_exe(k)) {
            return bad(format!("anchor \"{name}\" is not an ID of this table"));
        }
        for (sha, build) in &anchors.builds {
            if let Some(key) = build.offsets.keys().find(|k| !of_exe(k)) {
                return bad(format!(
                    "build {sha} stores an offset for \"{key}\", which is not an ID of this table"
                ));
            }
            if let Some(key) = build.held.iter().find(|k| !of_exe(k)) {
                return bad(format!(
                    "build {sha} holds \"{key}\", which is not an ID of this table"
                ));
            }
        }
        let mut out = self.clone();
        out.table_version = anchors.revision;
        out.builds = anchors.builds.clone();
        for (name, entry) in &mut out.ids {
            if let Some(a) = anchors.anchors.get(name) {
                entry.signatures = a.signatures.clone();
            }
        }
        Ok(out)
    }

    /// Returns the latest build only if its identity is unambiguous.
    #[must_use]
    pub fn latest_build(&self) -> Option<(&str, &BuildEntry)> {
        let anchors = self.anchors();
        let (sha, _) = anchors.baseline(None)?;
        self.builds
            .get_key_value(sha)
            .map(|(key, entry)| (key.as_str(), entry))
    }
}

/// Records the keys of `obj` that are not in `known`.
fn note_unknown_keys(
    obj: &Map<String, Value>,
    known: &[&str],
    prefix: &str,
    report: &mut TableReadReport,
) {
    for key in obj.keys() {
        if !known.contains(&key.as_str()) {
            report.ignored_keys.insert(format!("{prefix}{key}"));
        }
    }
}

/// The refusal for a `min_reader` above this build's level (shared by both readers).
fn reader_level_error(level: u64) -> String {
    format!(
        "needs a newer FableExt (table reader level {level}, this build has level {ID_TABLE_READER_LEVEL})"
    )
}

/// `Ok` when `obj` asks for no more than this build's table reader level.
fn check_min_reader(obj: &Map<String, Value>) -> Result<(), String> {
    match obj.get("min_reader") {
        None => Ok(()),
        Some(value) => match value.as_u64() {
            Some(level) if level <= u64::from(ID_TABLE_READER_LEVEL) => Ok(()),
            Some(level) => Err(reader_level_error(level)),
            None => Err("has a \"min_reader\" that is not a whole number".to_owned()),
        },
    }
}

/// Reads one ID, leaving out the signatures this build cannot use. `Err` is the reason
/// the whole ID is left out.
fn read_id_tolerant(
    name: &str,
    value: &Value,
    report: &mut TableReadReport,
) -> Result<IdEntry, String> {
    if !is_valid_id_name(name) {
        return Err("the name is not lowercase dotted segments".to_owned());
    }
    let Value::Object(obj) = value else {
        return Err("the definition is not a JSON object".to_owned());
    };
    check_min_reader(obj)?;
    let kind: IdKind = match obj.get("kind") {
        Some(kind) => serde_json::from_value(kind.clone()).map_err(|e| format!("kind: {e}"))?,
        None => return Err("no \"kind\"".to_owned()),
    };
    // Without it, the ID would be looked for in the EXE.
    let module = match obj.get("module") {
        None | Some(Value::Null) => None,
        Some(Value::String(name)) if is_valid_module_name(name) => Some(name.clone()),
        Some(_) => return Err("\"module\" is not the file name of a DLL".to_owned()),
    };
    let is_field = kind == IdKind::FieldOffset;
    let tier: Option<IdTier> = match obj.get("tier") {
        None | Some(Value::Null) => None,
        Some(v) => serde_json::from_value(v.clone()).ok(),
    };
    let description = obj
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();

    // These two blocks say how memory is read, so an unknown key inside one of them
    // leaves the ID out instead of being ignored.
    let path_arg: Option<PathArg> = match obj.get("path_arg") {
        None | Some(Value::Null) => None,
        Some(v) => Some(serde_json::from_value(v.clone()).map_err(|e| format!("path_arg: {e}"))?),
    };
    if let Some(p) = path_arg {
        if p.index > MAX_PATH_ARG_INDEX {
            return Err(format!(
                "path_arg.index {} is above {MAX_PATH_ARG_INDEX}",
                p.index
            ));
        }
    }
    let field: Option<FieldSpec> = match obj.get("field") {
        None | Some(Value::Null) => None,
        Some(v) => Some(serde_json::from_value(v.clone()).map_err(|e| format!("field: {e}"))?),
    };
    match (&field, is_field) {
        (None, true) => return Err("a field_offset ID needs a \"field\" block".to_owned()),
        (Some(_), false) => {
            return Err("has a \"field\" block but its kind is not field_offset".to_owned())
        }
        (Some(f), true) if f.owner.trim().is_empty() => {
            return Err("the field has an empty owner type".to_owned())
        }
        _ => {}
    }
    if is_field && path_arg.is_some() {
        return Err("a field_offset ID cannot have a path_arg".to_owned());
    }
    let prototype: Option<FunctionPrototype> = match obj.get("prototype") {
        None | Some(Value::Null) => None,
        Some(v) => Some(serde_json::from_value(v.clone()).map_err(|e| format!("prototype: {e}"))?),
    };
    if kind != IdKind::Function && prototype.is_some() {
        return Err("has a \"prototype\" block but its kind is not function".to_owned());
    }
    let success_return: Option<SuccessReturn> = match obj.get("success_return") {
        None | Some(Value::Null) => None,
        Some(v) => {
            Some(serde_json::from_value(v.clone()).map_err(|e| format!("success_return: {e}"))?)
        }
    };
    if kind != IdKind::Function && success_return.is_some() {
        return Err("has a \"success_return\" rule but its kind is not function".to_owned());
    }

    let mut signatures = Vec::new();
    match obj.get("signatures") {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) => {
            for (idx, item) in items.iter().enumerate() {
                match read_signature(item, is_field) {
                    Ok(sig) => signatures.push(sig),
                    Err(why) => report
                        .dropped_signatures
                        .entry(name.to_owned())
                        .or_default()
                        .push(format!("#{idx}: {why}")),
                }
            }
        }
        Some(_) => return Err("\"signatures\" is not an array".to_owned()),
    }

    note_unknown_keys(obj, &ID_KEYS, "ids.*.", report);
    Ok(IdEntry {
        kind,
        module,
        tier,
        description,
        signatures,
        path_arg,
        field,
        prototype,
        success_return,
    })
}

/// Reads one signature. A kind or a field this build does not know is an error: a
/// signature is used whole or not at all.
fn read_signature(value: &Value, is_field: bool) -> Result<Signature, String> {
    let sig: Signature = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
    sig.validate()?;
    if sig.is_field() != is_field {
        return Err(if is_field {
            "a field_offset ID only takes field_disp signatures".to_owned()
        } else {
            "field_disp signatures belong to field_offset IDs".to_owned()
        });
    }
    Ok(sig)
}

/// Reads the builds of one file: the EXE, or a DLL.
fn read_builds_tolerant(
    map: &Map<String, Value>,
    module: Option<&str>,
    ids: &BTreeMap<String, IdEntry>,
    report: &mut TableReadReport,
) -> BTreeMap<String, BuildEntry> {
    let mut builds = BTreeMap::new();
    for (sha, value) in map {
        match read_build_tolerant(sha, value, module, ids, report) {
            Ok(build) => {
                builds.insert(sha.clone(), build);
            }
            Err(why) => {
                report.dropped_offsets.remove(sha);
                report.skipped_builds.insert(sha.clone(), why);
            }
        }
    }
    builds
}

/// Reads one build, leaving out the offsets this build cannot use. `Err` is the reason
/// the whole build is left out.
fn read_build_tolerant(
    sha: &str,
    value: &Value,
    module: Option<&str>,
    ids: &BTreeMap<String, IdEntry>,
    report: &mut TableReadReport,
) -> Result<BuildEntry, String> {
    if !is_valid_sha256(sha) {
        return Err("the key is not a lowercase SHA-256 hex digest".to_owned());
    }
    let Value::Object(obj) = value else {
        return Err("the entry is not a JSON object".to_owned());
    };
    let mut offsets = BTreeMap::new();
    match obj.get("offsets") {
        None | Some(Value::Null) => {}
        Some(Value::Object(map)) => {
            for (id, raw) in map {
                let dropped = match (ids.get(id), serde_json::from_value::<Rva>(raw.clone())) {
                    // Its ID was left out and already reported.
                    (None, _) if report.skipped_ids.contains_key(id) => continue,
                    (None, _) => "the table does not define this ID".to_owned(),
                    (Some(entry), _) if entry.module.as_deref() != module => {
                        "the ID is in another file".to_owned()
                    }
                    (Some(_), Err(e)) => e.to_string(),
                    (Some(entry), Ok(rva))
                        if entry.kind == IdKind::FieldOffset && rva.0 > MAX_FIELD_OFFSET =>
                    {
                        format!("field offset {rva} is above {MAX_FIELD_OFFSET:#X}")
                    }
                    (Some(_), Ok(rva)) => {
                        offsets.insert(id.clone(), rva);
                        continue;
                    }
                };
                report
                    .dropped_offsets
                    .entry(sha.to_owned())
                    .or_default()
                    .push(format!("{id}: {dropped}"));
            }
        }
        Some(_) => return Err("\"offsets\" is not an object".to_owned()),
    }
    // A held ID must never resolve on this build, so a list this build cannot read
    // leaves out the whole build rather than the hold.
    let mut held = BTreeSet::new();
    match obj.get("held") {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) => {
            for item in items {
                let Some(id) = item.as_str() else {
                    return Err("\"held\" holds something that is not an ID name".to_owned());
                };
                if !ids.contains_key(id) {
                    // Unknown or already left out: it cannot resolve here anyway.
                    continue;
                }
                if offsets.remove(id).is_some() {
                    report
                        .dropped_offsets
                        .entry(sha.to_owned())
                        .or_default()
                        .push(format!("{id}: held on this build"));
                }
                held.insert(id.to_owned());
            }
        }
        Some(_) => return Err("\"held\" is not an array".to_owned()),
    }
    note_unknown_keys(obj, &BUILD_KEYS, "builds.*.", report);
    Ok(BuildEntry {
        exe_version: obj
            .get("exe_version")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        steam_build_id: obj.get("steam_build_id").and_then(Value::as_u64),
        offsets,
        held,
    })
}
