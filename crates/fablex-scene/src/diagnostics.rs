//! Structured diagnostics and the locked Phase 0 `FX-E*` error code catalog.
//!
//! Every diagnostic emitted across FableExt carries six mandatory fields (`code`,
//! `severity`, `what`, `mods`, `why`, `how_to_fix`) plus an optional `location`,
//! matching `fablex check --json` and `mo2-plugin/fablex_diagnose.py`.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::manifest::{ContentRating, ModTrustLevel};

/// Severity classification for structured [`Diagnostic`] entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Fatal configuration, dependency, conflict, or runtime quarantine error.
    Error,
    /// Non-fatal conflict or deprecation notice (promoted to failure by `--strict`).
    Warning,
    /// Informational notice (e.g., Last-Writer-Wins soft override `FX-E205`).
    Info,
}

impl Severity {
    /// Returns the canonical lowercase string label (`"error"`, `"warning"`, or `"info"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Info => "info",
        }
    }
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Subsystem category for an [`ErrorCode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorCategory {
    /// `FX-E1xx`: Manifest, schema, dependency, and load-order resolution.
    ManifestAndLoadOrder,
    /// `FX-E2xx`: VFS overrides, asset headers, and `.bxml` patch engine.
    VfsAndPatchEngine,
    /// `FX-E3xx`: Engine bridge signatures and DX12 overlay runtime.
    BridgeAndOverlay,
    /// `FX-E4xx`: Tier 2 Lua sandbox, Tier 3 SEH/FFI faults, and boot rollback.
    RuntimeAndRollback,
    /// `FX-?6xx`: Character registries (tags, rules, body packages, exclusions).
    CharacterRegistries,
}

/// Complete error code catalog (`FX-E101` through `FX-E407`; mesh lint uses `FX-E220`–`FX-E233`;
/// the character registry codes `FX-E601` through `FX-I613` carry their default severity in the letter).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ErrorCode {
    /// Invalid `manifest.json` syntax, schema violation, or invalid `mod_id`.
    FxE101,
    /// Missing required mod dependency or incompatible SemVer range.
    FxE102,
    /// Mod `game_build_range` does not match the active Fable game build.
    FxE103,
    /// Dependency or `load_after` cycle detected in mod load graph.
    FxE104,
    /// Mod targets an unsupported `abi_version`.
    FxE108,
    /// Required `0.x-experimental` RPG domain is unavailable or degraded.
    FxE109,
    /// Required interface (`requires_interfaces`) is missing or too old.
    FxE110,
    /// Required capability flag (`required_capabilities`) is absent on this game build.
    FxE111,
    /// Invalid `fablex_load_order.json` syntax or schema violation.
    FxE112,
    /// Invalid `config.ui.toml` settings description (syntax, schema, or internal consistency).
    FxE113,
    /// `config.ui.toml` setting disagrees with `config.defaults.toml` (missing key, type, bounds).
    FxE114,
    /// Two mods (or a mod and FableExt) bind the same key by default.
    FxE115,
    /// Mod's `requires_fablex` version requirement is newer than the installed FableExt release.
    FxE116,
    /// Mod's `manifest.json` contains a field this FableExt version does not recognize (may need a newer FableExt).
    FxE117,
    /// Invalid `.patch.json` schema or forbidden positional selector (`[N]`).
    FxE201,
    /// Typed value coercion or arithmetic type mismatch against ForzaTech field type.
    FxE202,
    /// Invalid or corrupt ForzaTech binary asset header.
    FxE203,
    /// Informational Last-Writer-Wins `set` + `set` scalar override.
    FxE205,
    /// Exclusive virtual path or patch target ownership collision.
    FxE209,
    /// Later whole-file `assets/` override discards earlier `.bxml` patches.
    FxE210,
    /// Patch selector matched zero target nodes/attributes (`on_missing`).
    FxE214,
    /// Patch selector matched multiple targets without `allow_multi_match: true`.
    FxE215,
    /// Patch targets a node/subtree removed by an earlier mod.
    FxE216,
    /// A patch has no original file to change, so it does nothing.
    FxW217,
    /// A patch does not fit the game's own file, so it is skipped.
    FxW218,
    /// A file in `assets/` has no counterpart in the game, so it replaces nothing.
    FxW219,
    /// A vertex is skinned to a bone the skeleton lacks.
    FxE220,
    /// A vertex of a skinned mesh has no bone influence.
    FxE221,
    /// A vertex has more bone influences than the format allows.
    FxE222,
    /// Bone weights of a vertex do not sum to one.
    FxE223,
    /// A model has no LOD 0, or a gap in its LOD chain.
    FxE224,
    /// LODs of a model disagree on materials or bone set.
    FxE225,
    /// A mesh's vertex layout does not match its bound material.
    FxE226,
    /// A mesh has no UV set.
    FxE227,
    /// A mesh with normals and UVs has no tangents.
    FxE228,
    /// A body mesh does not fit its declared body family.
    FxE229,
    /// A mesh has degenerate triangles.
    FxE230,
    /// A mesh has non-finite values or out-of-range indices.
    FxE231,
    /// A mesh's bounding box is invalid or does not contain its vertices.
    FxE232,
    /// An asset path differs from another only by letter case.
    FxE233,
    /// A mesh is skinned to an extra bone that cannot be declared.
    FxE234,
    /// A glTF file does not follow the FableExt mesh conventions.
    FxE235,
    /// A shipped mesh uses the synthetic test layout the game cannot load.
    FxE236,
    /// A content file (`content/*.json`) cannot be read or does not match the schema.
    FxE240,
    /// A content ID or new file outside the mod's own namespace, or a duplicate ID.
    FxE241,
    /// A content reference (template, asset or extended record) does not resolve.
    FxE242,
    /// Two mods set the same `ext` key on the same content record.
    FxW243,
    /// An `assets/` file replaces another mod's new file.
    FxW244,
    /// Two mods declare an override on the same value pipeline seam; load order decides unless pinned.
    FxW250,
    /// One mod's declared pipeline override shadows another (higher priority or `[pipelines.winners]`).
    FxI251,
    /// A mod tried to register a strong override on a seam not listed in `manifest.json` `pipeline_overrides`.
    FxE252,
    /// Byte-pattern signature unresolved on current game build; domain degraded.
    FxE302,
    /// Byte-pattern signature matched more than once; no address is trusted.
    FxE303,
    /// Mod disabled because an address-library ID it requires did not resolve.
    FxE304,
    /// A native plugin uses IDs in an area that has field IDs but declares none: it most
    /// likely reads struct fields at hard-coded offsets, which break on game patches.
    FxE305,
    /// DX12 UI overlay disabled via safe-mode fallback (`ui.overlay_enabled = false`).
    FxE310,
    /// DX12 graphics device removed or reset.
    FxE312,
    /// Lua 5.4 syntax or runtime error caught and quarantined per-mod with traceback.
    FxE401,
    /// Lua 5.4 mod exceeded memory or per-call instruction quota and was quarantined.
    FxE402,
    /// A Lua mod uses a deprecated `fablex.*` function (still works; see the stability policy).
    FxE404,
    /// Tier 3 native SEH hardware exception attributed at the FFI boundary.
    FxE405,
    /// Tier 3 native plugin returned a logical `FablexStatus` error or failed to load.
    FxE406,
    /// Tier 3 native plugin dynamically imports the Visual C++ runtime (`VCRUNTIME140*` / `MSVCP140*`).
    FxW406,
    /// Transactional boot rollback reverted staged mounts, callbacks, and VMs.
    FxE407,
    /// A Lua function looks like a lifecycle callback but is never called.
    FxW415,
    /// Invalid character data file (`character/*.json` or the exclusion list).
    FxE601,
    /// Unknown family, package, tag, file or custom condition reference in character data.
    FxE602,
    /// A body mesh uses a bone its family does not declare.
    FxE603,
    /// An outfit and a body package whose families do not fit each other were paired.
    FxW604,
    /// Two mods' rule sets match the same actors; the winner is named (never disables a mod).
    FxW610,
    /// Two exclusive claims on the same actors collide.
    FxE611,
    /// A stored body assignment names a package that is not installed; vanilla is used.
    FxW612,
    /// An actor is excluded by the user's exclusion list.
    FxI613,
}

impl ErrorCode {
    /// All locked `FX-E*` diagnostic codes in canonical ascending order.
    pub const ALL: [Self; 73] = [
        Self::FxE101,
        Self::FxE102,
        Self::FxE103,
        Self::FxE104,
        Self::FxE108,
        Self::FxE109,
        Self::FxE110,
        Self::FxE111,
        Self::FxE112,
        Self::FxE113,
        Self::FxE114,
        Self::FxE115,
        Self::FxE116,
        Self::FxE117,
        Self::FxE201,
        Self::FxE202,
        Self::FxE203,
        Self::FxE205,
        Self::FxE209,
        Self::FxE210,
        Self::FxE214,
        Self::FxE215,
        Self::FxE216,
        Self::FxW217,
        Self::FxW218,
        Self::FxW219,
        Self::FxE220,
        Self::FxE221,
        Self::FxE222,
        Self::FxE223,
        Self::FxE224,
        Self::FxE225,
        Self::FxE226,
        Self::FxE227,
        Self::FxE228,
        Self::FxE229,
        Self::FxE230,
        Self::FxE231,
        Self::FxE232,
        Self::FxE233,
        Self::FxE234,
        Self::FxE235,
        Self::FxE236,
        Self::FxE240,
        Self::FxE241,
        Self::FxE242,
        Self::FxW243,
        Self::FxW244,
        Self::FxW250,
        Self::FxI251,
        Self::FxE252,
        Self::FxE302,
        Self::FxE303,
        Self::FxE304,
        Self::FxE305,
        Self::FxE310,
        Self::FxE312,
        Self::FxE401,
        Self::FxE402,
        Self::FxE404,
        Self::FxE405,
        Self::FxE406,
        Self::FxW406,
        Self::FxE407,
        Self::FxW415,
        Self::FxE601,
        Self::FxE602,
        Self::FxE603,
        Self::FxW604,
        Self::FxW610,
        Self::FxE611,
        Self::FxW612,
        Self::FxI613,
    ];

    /// Returns the canonical `"FX-Exxx"` string code.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FxE101 => "FX-E101",
            Self::FxE102 => "FX-E102",
            Self::FxE103 => "FX-E103",
            Self::FxE104 => "FX-E104",
            Self::FxE108 => "FX-E108",
            Self::FxE109 => "FX-E109",
            Self::FxE110 => "FX-E110",
            Self::FxE111 => "FX-E111",
            Self::FxE112 => "FX-E112",
            Self::FxE113 => "FX-E113",
            Self::FxE114 => "FX-E114",
            Self::FxE115 => "FX-E115",
            Self::FxE116 => "FX-E116",
            Self::FxE117 => "FX-E117",
            Self::FxE201 => "FX-E201",
            Self::FxE202 => "FX-E202",
            Self::FxE203 => "FX-E203",
            Self::FxE205 => "FX-E205",
            Self::FxE209 => "FX-E209",
            Self::FxE210 => "FX-E210",
            Self::FxE214 => "FX-E214",
            Self::FxE215 => "FX-E215",
            Self::FxE216 => "FX-E216",
            Self::FxW217 => "FX-W217",
            Self::FxW218 => "FX-W218",
            Self::FxW219 => "FX-W219",
            Self::FxE220 => "FX-E220",
            Self::FxE221 => "FX-E221",
            Self::FxE222 => "FX-E222",
            Self::FxE223 => "FX-E223",
            Self::FxE224 => "FX-E224",
            Self::FxE225 => "FX-E225",
            Self::FxE226 => "FX-E226",
            Self::FxE227 => "FX-E227",
            Self::FxE228 => "FX-E228",
            Self::FxE229 => "FX-E229",
            Self::FxE230 => "FX-E230",
            Self::FxE231 => "FX-E231",
            Self::FxE232 => "FX-E232",
            Self::FxE233 => "FX-E233",
            Self::FxE234 => "FX-E234",
            Self::FxE235 => "FX-E235",
            Self::FxE236 => "FX-E236",
            Self::FxE240 => "FX-E240",
            Self::FxE241 => "FX-E241",
            Self::FxE242 => "FX-E242",
            Self::FxW243 => "FX-W243",
            Self::FxW244 => "FX-W244",
            Self::FxW250 => "FX-W250",
            Self::FxI251 => "FX-I251",
            Self::FxE252 => "FX-E252",
            Self::FxE302 => "FX-E302",
            Self::FxE303 => "FX-E303",
            Self::FxE304 => "FX-E304",
            Self::FxE305 => "FX-E305",
            Self::FxE310 => "FX-E310",
            Self::FxE312 => "FX-E312",
            Self::FxE401 => "FX-E401",
            Self::FxE402 => "FX-E402",
            Self::FxE404 => "FX-E404",
            Self::FxE405 => "FX-E405",
            Self::FxE406 => "FX-E406",
            Self::FxW406 => "FX-W406",
            Self::FxE407 => "FX-E407",
            Self::FxW415 => "FX-W415",
            Self::FxE601 => "FX-E601",
            Self::FxE602 => "FX-E602",
            Self::FxE603 => "FX-E603",
            Self::FxW604 => "FX-W604",
            Self::FxW610 => "FX-W610",
            Self::FxE611 => "FX-E611",
            Self::FxW612 => "FX-W612",
            Self::FxI613 => "FX-I613",
        }
    }

    /// Returns the subsystem [`ErrorCategory`] for this diagnostic code.
    #[must_use]
    pub const fn category(self) -> ErrorCategory {
        match self {
            Self::FxE101
            | Self::FxE102
            | Self::FxE103
            | Self::FxE104
            | Self::FxE108
            | Self::FxE109
            | Self::FxE110
            | Self::FxE111
            | Self::FxE112
            | Self::FxE113
            | Self::FxE114
            | Self::FxE115
            | Self::FxE116
            | Self::FxE117 => ErrorCategory::ManifestAndLoadOrder,
            Self::FxE201
            | Self::FxE202
            | Self::FxE203
            | Self::FxE205
            | Self::FxE209
            | Self::FxE210
            | Self::FxE214
            | Self::FxE215
            | Self::FxE216
            | Self::FxW217
            | Self::FxW218
            | Self::FxW219
            | Self::FxE220
            | Self::FxE221
            | Self::FxE222
            | Self::FxE223
            | Self::FxE224
            | Self::FxE225
            | Self::FxE226
            | Self::FxE227
            | Self::FxE228
            | Self::FxE229
            | Self::FxE230
            | Self::FxE231
            | Self::FxE232
            | Self::FxE233
            | Self::FxE234
            | Self::FxE235
            | Self::FxE236
            | Self::FxE240
            | Self::FxE241
            | Self::FxE242
            | Self::FxW243
            | Self::FxW244
            | Self::FxW250
            | Self::FxI251
            | Self::FxE252 => ErrorCategory::VfsAndPatchEngine,
            Self::FxE302
            | Self::FxE303
            | Self::FxE304
            | Self::FxE305
            | Self::FxE310
            | Self::FxE312 => ErrorCategory::BridgeAndOverlay,
            Self::FxE401
            | Self::FxE402
            | Self::FxE404
            | Self::FxE405
            | Self::FxE406
            | Self::FxW406
            | Self::FxE407
            | Self::FxW415 => ErrorCategory::RuntimeAndRollback,
            Self::FxE601
            | Self::FxE602
            | Self::FxE603
            | Self::FxW604
            | Self::FxW610
            | Self::FxE611
            | Self::FxW612
            | Self::FxI613 => ErrorCategory::CharacterRegistries,
        }
    }

    /// Returns the default [`Severity`] associated with this error code.
    #[must_use]
    pub const fn default_severity(self) -> Severity {
        match self {
            Self::FxE205 | Self::FxE310 | Self::FxI251 | Self::FxI613 => Severity::Info,
            Self::FxW217
            | Self::FxW218
            | Self::FxW219
            | Self::FxW243
            | Self::FxW244
            | Self::FxW250
            | Self::FxW406
            | Self::FxW415
            | Self::FxW604
            | Self::FxW610
            | Self::FxW612 => Severity::Warning,
            Self::FxE210
            | Self::FxE216
            | Self::FxE223
            | Self::FxE224
            | Self::FxE225
            | Self::FxE227
            | Self::FxE228
            | Self::FxE230
            | Self::FxE233
            | Self::FxE302
            | Self::FxE303
            | Self::FxE304
            | Self::FxE305
            | Self::FxE404
            | Self::FxE115 => Severity::Warning,
            Self::FxE101
            | Self::FxE102
            | Self::FxE103
            | Self::FxE104
            | Self::FxE108
            | Self::FxE109
            | Self::FxE110
            | Self::FxE111
            | Self::FxE112
            | Self::FxE113
            | Self::FxE114
            | Self::FxE116
            | Self::FxE117
            | Self::FxE201
            | Self::FxE202
            | Self::FxE203
            | Self::FxE209
            | Self::FxE214
            | Self::FxE215
            | Self::FxE220
            | Self::FxE221
            | Self::FxE222
            | Self::FxE226
            | Self::FxE229
            | Self::FxE231
            | Self::FxE232
            | Self::FxE234
            | Self::FxE235
            | Self::FxE236
            | Self::FxE240
            | Self::FxE241
            | Self::FxE242
            | Self::FxE252
            | Self::FxE312
            | Self::FxE401
            | Self::FxE402
            | Self::FxE405
            | Self::FxE406
            | Self::FxE407
            | Self::FxE601
            | Self::FxE602
            | Self::FxE603
            | Self::FxE611 => Severity::Error,
        }
    }

    /// Returns a concise human-readable catalog summary for this error code.
    #[must_use]
    pub const fn catalog_summary(self) -> &'static str {
        match self {
            Self::FxE101 => "Invalid mod manifest or invalid mod_id",
            Self::FxE102 => "Missing or version-incompatible mod dependency",
            Self::FxE103 => "Mod game_build_range does not match active game build",
            Self::FxE104 => "Circular dependency or load_after cycle in mod graph",
            Self::FxE108 => "Mod requires an unsupported FableExt C ABI version",
            Self::FxE109 => "Required 0.x-experimental RPG domain is unavailable",
            Self::FxE110 => "Required interface is missing or too old",
            Self::FxE111 => "Required capability is absent on this game build",
            Self::FxE112 => "Invalid fablex_load_order.json schema or syntax",
            Self::FxE113 => "Invalid config.ui.toml settings description",
            Self::FxE114 => "config.ui.toml setting disagrees with config.defaults.toml",
            Self::FxE115 => "Two mods bind the same key by default",
            Self::FxE116 => "Mod requires a newer FableExt version",
            Self::FxE117 => "Mod manifest uses an unrecognized field (may need a newer FableExt)",
            Self::FxE201 => "Invalid patch schema or forbidden positional selector [N]",
            Self::FxE202 => "Typed coercion or arithmetic mismatch in patch operation",
            Self::FxE203 => "Invalid or corrupt ForzaTech binary asset header",
            Self::FxE205 => "Last-Writer-Wins soft scalar override between mods",
            Self::FxE209 => {
                "Two mods that cannot be used together (declared conflict or exclusive claim)"
            }
            Self::FxE210 => "Later whole-file asset override discards earlier patches",
            Self::FxE214 => "Patch selector matched zero target elements or attributes",
            Self::FxE215 => "Patch selector matched multiple targets without allow_multi_match",
            Self::FxE216 => "Patch targets a subtree removed by an earlier mod",
            Self::FxW217 => "Patch has no original file to change",
            Self::FxW218 => "Patch does not fit the game's own file and was skipped",
            Self::FxW219 => "Replacement file matches no file of the game",
            Self::FxE220 => "Mesh vertex skinned to a bone missing from the target skeleton",
            Self::FxE221 => "Skinned mesh vertex has no bone influence",
            Self::FxE222 => "Too many bone influences on a mesh vertex",
            Self::FxE223 => "Mesh bone weights do not sum to one",
            Self::FxE224 => "Missing LOD 0 or gap in the LOD chain",
            Self::FxE225 => "LODs disagree on materials or bone set",
            Self::FxE226 => "Vertex layout does not match the bound material",
            Self::FxE227 => "Mesh has no UV set",
            Self::FxE228 => "Mesh has no tangents",
            Self::FxE229 => "Body mesh does not match its body family",
            Self::FxE230 => "Mesh has degenerate triangles",
            Self::FxE231 => "Mesh has non-finite values or out-of-range indices",
            Self::FxE232 => "Mesh bounding box is invalid or too small",
            Self::FxE233 => "Asset paths differ only by letter case",
            Self::FxE234 => "Mesh is skinned to an extra bone that cannot be declared",
            Self::FxE235 => "glTF file does not follow the FableExt mesh conventions",
            Self::FxE236 => "Mesh uses the synthetic test layout",
            Self::FxE240 => "Content file cannot be read",
            Self::FxE241 => "Content ID or new file outside the mod's namespace",
            Self::FxE242 => "Content reference does not resolve",
            Self::FxW243 => "Two mods set the same ext key on a content record",
            Self::FxW244 => "A mod replaces another mod's new file",
            Self::FxW250 => "Two mods declare an override on the same pipeline seam (tie)",
            Self::FxI251 => "One mod's pipeline override shadows another",
            Self::FxE252 => "Mod registered an override on a pipeline seam it did not declare",
            Self::FxE302 => "Byte-pattern signature unresolved; RPG domain degraded",
            Self::FxE303 => "Byte-pattern signature ambiguous (matched more than once)",
            Self::FxE304 => "Mod disabled: a required address-library ID did not resolve",
            Self::FxE305 => "Native plugin declares no field IDs for an area that has them",
            Self::FxE310 => "DX12 overlay disabled via safe-mode fallback",
            Self::FxE312 => "DX12 graphics device removed or reset",
            Self::FxE401 => "Lua 5.4 syntax or runtime error quarantined per-mod",
            Self::FxE402 => "Lua 5.4 memory or instruction quota exceeded; mod quarantined",
            Self::FxE404 => "Lua mod uses a deprecated fablex function (still works)",
            Self::FxE405 => "Tier 3 native SEH hardware fault attributed at FFI boundary",
            Self::FxE406 => {
                "Tier 3 native plugin returned logical FablexStatus error or failed to load"
            }
            Self::FxW406 => {
                "Native plugin links the Visual C++ runtime dynamically instead of statically"
            }
            Self::FxE407 => "Transactional boot rollback reverted staged registrations",
            Self::FxW415 => "Lua function looks like a lifecycle callback but is never called",
            Self::FxE601 => "Invalid character data file",
            Self::FxE602 => "Unknown family, package, tag, file or condition in character data",
            Self::FxE603 => "Body mesh uses a bone its family does not declare",
            Self::FxW604 => "Outfit and body package families do not fit",
            Self::FxW610 => "Two mods' rule sets match the same actors; one wins",
            Self::FxE611 => "Two exclusive claims on the same actors collide",
            Self::FxW612 => "Stored body assignment names a package that is not installed",
            Self::FxI613 => "Actor excluded by the user's exclusion list",
        }
    }
}

impl AsRef<str> for ErrorCode {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl PartialEq<&str> for ErrorCode {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl PartialEq<str> for ErrorCode {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Error returned when parsing an unrecognized `FX-Exxx` diagnostic code string.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown or unlocked diagnostic code '{code}'")]
pub struct ParseErrorCodeError {
    /// Unrecognized code string.
    pub code: String,
}

impl FromStr for ErrorCode {
    type Err = ParseErrorCodeError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "FX-E101" => Ok(Self::FxE101),
            "FX-E102" => Ok(Self::FxE102),
            "FX-E103" => Ok(Self::FxE103),
            "FX-E104" => Ok(Self::FxE104),
            "FX-E108" => Ok(Self::FxE108),
            "FX-E109" => Ok(Self::FxE109),
            "FX-E110" => Ok(Self::FxE110),
            "FX-E111" => Ok(Self::FxE111),
            "FX-E112" => Ok(Self::FxE112),
            "FX-E113" => Ok(Self::FxE113),
            "FX-E114" => Ok(Self::FxE114),
            "FX-E115" => Ok(Self::FxE115),
            "FX-E116" => Ok(Self::FxE116),
            "FX-E117" => Ok(Self::FxE117),
            "FX-E201" => Ok(Self::FxE201),
            "FX-E202" => Ok(Self::FxE202),
            "FX-E203" => Ok(Self::FxE203),
            "FX-E205" => Ok(Self::FxE205),
            "FX-E209" => Ok(Self::FxE209),
            "FX-E210" => Ok(Self::FxE210),
            "FX-E214" => Ok(Self::FxE214),
            "FX-E215" => Ok(Self::FxE215),
            "FX-E216" => Ok(Self::FxE216),
            "FX-W217" => Ok(Self::FxW217),
            "FX-W218" => Ok(Self::FxW218),
            "FX-W219" => Ok(Self::FxW219),
            "FX-E220" => Ok(Self::FxE220),
            "FX-E221" => Ok(Self::FxE221),
            "FX-E222" => Ok(Self::FxE222),
            "FX-E223" => Ok(Self::FxE223),
            "FX-E224" => Ok(Self::FxE224),
            "FX-E225" => Ok(Self::FxE225),
            "FX-E226" => Ok(Self::FxE226),
            "FX-E227" => Ok(Self::FxE227),
            "FX-E228" => Ok(Self::FxE228),
            "FX-E229" => Ok(Self::FxE229),
            "FX-E230" => Ok(Self::FxE230),
            "FX-E231" => Ok(Self::FxE231),
            "FX-E232" => Ok(Self::FxE232),
            "FX-E233" => Ok(Self::FxE233),
            "FX-E234" => Ok(Self::FxE234),
            "FX-E235" => Ok(Self::FxE235),
            "FX-E236" => Ok(Self::FxE236),
            "FX-E240" => Ok(Self::FxE240),
            "FX-E241" => Ok(Self::FxE241),
            "FX-E242" => Ok(Self::FxE242),
            "FX-W243" => Ok(Self::FxW243),
            "FX-W244" => Ok(Self::FxW244),
            "FX-W250" => Ok(Self::FxW250),
            "FX-I251" => Ok(Self::FxI251),
            "FX-E252" => Ok(Self::FxE252),
            "FX-E302" => Ok(Self::FxE302),
            "FX-E303" => Ok(Self::FxE303),
            "FX-E304" => Ok(Self::FxE304),
            "FX-E305" => Ok(Self::FxE305),
            "FX-E310" => Ok(Self::FxE310),
            "FX-E312" => Ok(Self::FxE312),
            "FX-E401" => Ok(Self::FxE401),
            "FX-E402" => Ok(Self::FxE402),
            "FX-E404" => Ok(Self::FxE404),
            "FX-E405" => Ok(Self::FxE405),
            "FX-E406" => Ok(Self::FxE406),
            "FX-W406" => Ok(Self::FxW406),
            "FX-E407" => Ok(Self::FxE407),
            "FX-W415" => Ok(Self::FxW415),
            "FX-E601" => Ok(Self::FxE601),
            "FX-E602" => Ok(Self::FxE602),
            "FX-E603" => Ok(Self::FxE603),
            "FX-W604" => Ok(Self::FxW604),
            "FX-W610" => Ok(Self::FxW610),
            "FX-E611" => Ok(Self::FxE611),
            "FX-W612" => Ok(Self::FxW612),
            "FX-I613" => Ok(Self::FxI613),
            other => Err(ParseErrorCodeError {
                code: other.to_owned(),
            }),
        }
    }
}

impl Serialize for ErrorCode {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ErrorCode {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::from_str(&raw).map_err(serde::de::Error::custom)
    }
}

/// Structured FableExt diagnostic conforming to the locked 6-field contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    /// Locked `FX-Exxx` error code.
    pub code: ErrorCode,
    /// Severity level (`"error"`, `"warning"`, or `"info"`).
    pub severity: Severity,
    /// Concise summary of what failed or conflicted.
    pub what: String,
    /// Ordered list of involved `mod_id` identifiers (may be empty for global load-order faults).
    pub mods: Vec<String>,
    /// Technical explanation of why the fault/conflict occurred.
    pub why: String,
    /// Actionable remediation guidance for the user or mod author.
    pub how_to_fix: String,
    /// Optional source file, VPath, or script line location.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
}

fn non_empty_or_fallback(value: impl Into<String>, fallback: &'static str) -> String {
    let text = value.into();
    if text.trim().is_empty() {
        fallback.to_owned()
    } else {
        text
    }
}

impl Diagnostic {
    /// Creates a structured [`Diagnostic`] with explicit severity, guaranteeing non-empty
    /// text fields (`what`, `why`, `how_to_fix`) and filtering empty `mods` entries.
    #[must_use]
    pub fn new(
        code: ErrorCode,
        severity: Severity,
        what: impl Into<String>,
        mods: impl IntoIterator<Item = String>,
        why: impl Into<String>,
        how_to_fix: impl Into<String>,
    ) -> Self {
        let mut deduped_mods = Vec::new();
        for m in mods {
            if !m.trim().is_empty() && !deduped_mods.contains(&m) {
                deduped_mods.push(m);
            }
        }
        Self {
            code,
            severity,
            what: non_empty_or_fallback(what, code.catalog_summary()),
            mods: deduped_mods,
            why: non_empty_or_fallback(why, "Unspecified constraint violation"),
            how_to_fix: non_empty_or_fallback(
                how_to_fix,
                "Review mod configuration and run `fablex check` for details.",
            ),
            location: None,
        }
    }

    /// Creates a diagnostic using `code.default_severity()`.
    #[must_use]
    pub fn with_default_severity(
        code: ErrorCode,
        what: impl Into<String>,
        mods: impl IntoIterator<Item = String>,
        why: impl Into<String>,
        how_to_fix: impl Into<String>,
    ) -> Self {
        Self::new(code, code.default_severity(), what, mods, why, how_to_fix)
    }

    /// Attaches an optional source file or VPath location to this diagnostic.
    #[must_use]
    pub fn with_location(mut self, location: impl Into<String>) -> Self {
        let loc = location.into();
        if !loc.trim().is_empty() {
            self.location = Some(loc);
        }
        self
    }

    /// Returns `true` if this diagnostic has [`Severity::Error`].
    #[must_use]
    pub const fn is_error(&self) -> bool {
        matches!(self.severity, Severity::Error)
    }

    /// Returns `true` if this diagnostic has [`Severity::Warning`].
    #[must_use]
    pub const fn is_warning(&self) -> bool {
        matches!(self.severity, Severity::Warning)
    }

    /// Returns `true` if this diagnostic has [`Severity::Info`].
    #[must_use]
    pub const fn is_info(&self) -> bool {
        matches!(self.severity, Severity::Info)
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{} {}] {}", self.code, self.severity, self.what)?;
        if !self.mods.is_empty() {
            write!(f, " (mods: {})", self.mods.join(", "))?;
        }
        if let Some(ref loc) = self.location {
            write!(f, " at {loc}")?;
        }
        Ok(())
    }
}

/// Counts of diagnostics grouped by severity (`errors`, `warnings`, `info`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticSummary {
    /// Total [`Severity::Error`] diagnostics.
    pub errors: usize,
    /// Total [`Severity::Warning`] diagnostics.
    pub warnings: usize,
    /// Total [`Severity::Info`] diagnostics.
    pub info: usize,
}

impl DiagnosticSummary {
    /// Computes severity counts from a slice of [`Diagnostic`] records.
    #[must_use]
    pub fn from_diagnostics(diagnostics: &[Diagnostic]) -> Self {
        let mut summary = Self::default();
        for diag in diagnostics {
            match diag.severity {
                Severity::Error => summary.errors += 1,
                Severity::Warning => summary.warnings += 1,
                Severity::Info => summary.info += 1,
            }
        }
        summary
    }

    /// Returns `true` when validation succeeded (no errors, and no warnings in `strict` mode).
    #[must_use]
    pub const fn is_ok(self, strict: bool) -> bool {
        self.errors == 0 && (!strict || self.warnings == 0)
    }
}

/// Canonical JSON check envelope matching `fablex check --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckReport {
    /// Envelope schema version (locked to `1`).
    pub schema_version: u32,
    /// Overall pass/fail flag (`false` when errors > 0, or warnings > 0 under `--strict`).
    pub ok: bool,
    /// Resolved active load order (`mod_id`s from lowest to highest priority).
    pub load_order: Vec<String>,
    /// Collected structured diagnostics.
    pub diagnostics: Vec<Diagnostic>,
    /// Severity breakdown matching `diagnostics`.
    pub summary: DiagnosticSummary,
    /// Each loaded mod's `content_rating` (information only, for mod managers).
    #[serde(default)]
    pub content_ratings: BTreeMap<String, ContentRating>,
    /// Each loaded mod's trust level (`sandboxed`, `game_memory_access`, `native`, `#281`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub trust_levels: BTreeMap<String, ModTrustLevel>,
    /// Mods that will not load at the next game start, and why. For mod managers, so they don't
    /// have to work it out from `diagnostics`. Only `fablex check` fills it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub switched_off: BTreeMap<String, SwitchedOff>,
    /// What `fablex check --game` compared with the game's own files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_files: Option<GameFilesChecked>,
}

/// What was compared in a check against an installed game, in [`CheckReport::game_files`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameFilesChecked {
    /// Patch targets that the game has a file for. A patch that does not fit it has an
    /// `FX-W218`.
    pub found: Vec<String>,
    /// How many files in the mods' `assets/` folders replace one of the game's files.
    pub replaced: usize,
    /// What could not be compared.
    pub not_checked: Vec<NotChecked>,
}

/// A patch target or a file in `assets/`, in [`GameFilesChecked::not_checked`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotChecked {
    /// Its path in the game.
    pub path: String,
    /// The reason, for the mod's author.
    pub why: String,
}

/// Why a mod does not load, in [`CheckReport::switched_off`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwitchedOff {
    /// The `FX-` code of the first error that names the mod.
    pub code: String,
    /// One or two sentences for the player.
    pub reason: String,
    /// The mod that stays on instead, when two mods cannot be used together (`FX-E209`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept: Option<String>,
}

impl CheckReport {
    /// Locked envelope schema version (`1`).
    pub const SCHEMA_VERSION: u32 = 1;

    /// Builds a [`CheckReport`] from a resolved load order, diagnostics, and strictness flag.
    #[must_use]
    pub fn from_parts(load_order: Vec<String>, diagnostics: Vec<Diagnostic>, strict: bool) -> Self {
        let summary = DiagnosticSummary::from_diagnostics(&diagnostics);
        let ok = summary.is_ok(strict);
        Self {
            schema_version: Self::SCHEMA_VERSION,
            ok,
            load_order,
            diagnostics,
            summary,
            content_ratings: BTreeMap::new(),
            trust_levels: BTreeMap::new(),
            switched_off: BTreeMap::new(),
            game_files: None,
        }
    }

    /// Records the `content_rating` of each mod in `mods` (`(mod_id, rating)` pairs).
    #[must_use]
    pub fn with_content_ratings<'a>(
        mut self,
        mods: impl IntoIterator<Item = (&'a str, ContentRating)>,
    ) -> Self {
        self.content_ratings = mods
            .into_iter()
            .map(|(id, rating)| (id.to_owned(), rating))
            .collect();
        self
    }

    /// Records the [`ModTrustLevel`] of each mod in `mods` (`(mod_id, trust_level)` pairs, `#281`).
    #[must_use]
    pub fn with_trust_levels<'a>(
        mut self,
        mods: impl IntoIterator<Item = (&'a str, ModTrustLevel)>,
    ) -> Self {
        self.trust_levels = mods
            .into_iter()
            .map(|(id, level)| (id.to_owned(), level))
            .collect();
        self
    }

    /// Mods rated `mature`, in sorted order.
    #[must_use]
    pub fn mature_mods(&self) -> Vec<&str> {
        self.content_ratings
            .iter()
            .filter(|(_, r)| **r == ContentRating::Mature)
            .map(|(id, _)| id.as_str())
            .collect()
    }
}
