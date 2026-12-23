//! Mod manifest (`manifest.json`) parsing and strict schema-parity validation (`FX-E101`).

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::path::Path;
use std::str::FromStr;

use fablex_abi::{check_abi_for_host, is_abi_compatible_for_host, AbiCompatibility};
use fablex_bridge_api::{is_valid_capability_name, DomainId, VPath};
use fablex_sdk::{validate_mod_id, KeybindDescriptor};
use serde::{Deserialize, Serialize};

use crate::diagnostics::{Diagnostic, ErrorCode, Severity};

/// Default per-mod Lua 5.4 VM memory limit (`16 MiB`), matching `schemas/manifest.schema.json`.
pub const DEFAULT_LUA_MAX_MEMORY_BYTES: usize = 16 * 1024 * 1024;

/// Minimum allowed per-mod Lua 5.4 VM memory limit (`64 KiB`).
pub const MIN_LUA_MAX_MEMORY_BYTES: usize = 65_536;

/// Default per-call Lua 5.4 instruction budget (`1,000,000`), matching `schemas/manifest.schema.json`.
pub const DEFAULT_LUA_MAX_INSTRUCTIONS_PER_CALL: u64 = 1_000_000;

/// Minimum allowed per-call Lua 5.4 instruction budget (`1,000`).
pub const MIN_LUA_MAX_INSTRUCTIONS_PER_CALL: u64 = 1_000;

/// Default instruction budget for one mod's per-frame Lua work (`100,000`): `on_tick`,
/// `fablex.after` / `fablex.every` timers, `fablex.task` resumes and `tick` hooks.
///
/// Roughly 0.3 to 1 ms of Lua on a current desktop CPU, so a 60 fps frame (16.7 ms) can
/// absorb a few busy mods. Matches `schemas/manifest.schema.json`.
pub const DEFAULT_LUA_MAX_INSTRUCTIONS_PER_TICK: u64 = 100_000;

/// Minimum allowed per-frame Lua 5.4 instruction budget (`1,000`).
pub const MIN_LUA_MAX_INSTRUCTIONS_PER_TICK: u64 = 1_000;

/// Locked manifest schema version (`1`).
pub const MANIFEST_SCHEMA_VERSION: u32 = 1;

/// Maximum number of `requires_ids` entries per manifest (matches the JSON schema).
pub const MAX_REQUIRED_IDS: usize = 512;

/// Maximum number of `provides`, `requires_interfaces` or `required_capabilities` entries.
pub const MAX_INTERFACE_ENTRIES: usize = 64;

/// Content rating a mod declares in `manifest.json` (`content_rating`).
///
/// Information only: mod managers show it so a collection or profile can see which mods are
/// mature-rated, and `fablex check` reports it. The core makes no decision from it, and the
/// host's own adult tag stays the authority for how a mod page must be tagged.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ContentRating {
    /// Suitable for a general audience (the default when the field is absent).
    #[default]
    General,
    /// Mature content.
    Mature,
}

impl ContentRating {
    /// Returns the manifest spelling (`"general"` or `"mature"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Mature => "mature",
        }
    }

    /// Returns `true` for the default rating ([`ContentRating::General`]).
    #[must_use]
    pub const fn is_general(&self) -> bool {
        matches!(self, Self::General)
    }
}

impl fmt::Display for ContentRating {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Trust level of a FableExt mod, named identically across `fablex doctor`, `fablex check`,
/// the MO2 plugin, `SECURITY.md`, and the player FAQ (`#281`).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ModTrustLevel {
    /// Data-only mod, or Lua mod without `requires_ids`: runs strictly inside FableExt's sandbox.
    #[default]
    Sandboxed,
    /// Lua mod with `requires_ids`: files/programs/DLLs/network stay closed, but can hook game
    /// functions and read/write game memory via `fablex.addr`.
    GameMemoryAccess,
    /// Native DLL plugin (`tiers.plugins`): runs with the same OS access as the game process.
    Native,
}

impl ModTrustLevel {
    /// Machine-readable snake_case identifier (`"sandboxed"`, `"game_memory_access"`, `"native"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sandboxed => "sandboxed",
            Self::GameMemoryAccess => "game_memory_access",
            Self::Native => "native",
        }
    }

    /// Plain-English label shown to players and modders (`"sandboxed"`, `"game memory access"`, `"native"`).
    #[must_use]
    pub const fn display_label(self) -> &'static str {
        match self {
            Self::Sandboxed => "sandboxed",
            Self::GameMemoryAccess => "game memory access",
            Self::Native => "native",
        }
    }
}

impl fmt::Display for ModTrustLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_label())
    }
}

/// Returns `true` when `name` is a valid short interface name (`^[a-z0-9][a-z0-9_.-]{0,63}$`).
///
/// The full name other mods use is `<provider mod_id>/<name>`.
#[must_use]
pub fn is_valid_interface_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes.iter().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-')
        })
}

/// Splits a full interface name `<mod_id>/<name>` into `(mod_id, name)`, validating both.
pub fn split_interface_name(full: &str) -> Result<(&str, &str), String> {
    let Some((mod_id, name)) = full.split_once('/') else {
        return Err(format!(
            "interface name '{full}' must be '<mod_id>/<name>', for example 'body_framework/bodies'"
        ));
    };
    validate_mod_id(mod_id).map_err(|e| format!("interface '{full}': {e}"))?;
    if !is_valid_interface_name(name) {
        return Err(format!(
            "interface '{full}': name '{name}' must match ^[a-z0-9][a-z0-9_.-]{{0,63}}$"
        ));
    }
    Ok((mod_id, name))
}

/// Parsed ABI version (`major.minor` or `major.minor.patch`) declared by a mod manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AbiVersion {
    /// ABI major version.
    pub major: u32,
    /// ABI minor version.
    pub minor: u32,
    /// Optional ABI patch version.
    pub patch: Option<u32>,
}

impl AbiVersion {
    /// Returns `true` if this manifest's ABI target falls inside the host's supported range.
    #[must_use]
    pub const fn is_compatible_with_host(self) -> bool {
        is_abi_compatible_for_host(self.major, self.minor)
    }

    /// Classifies this manifest's ABI target against the host's supported range.
    #[must_use]
    pub const fn compatibility_with_host(self) -> AbiCompatibility {
        check_abi_for_host(self.major, self.minor)
    }
}

impl fmt::Display for AbiVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.patch {
            Some(p) => write!(f, "{}.{}.{}", self.major, self.minor, p),
            None => write!(f, "{}.{}", self.major, self.minor),
        }
    }
}

impl FromStr for AbiVersion {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let parts: Vec<&str> = raw.split('.').collect();
        if parts.len() != 2 && parts.len() != 3 {
            return Err(format!(
                "abi_version '{raw}' must be in 'major.minor' or 'major.minor.patch' format"
            ));
        }
        let mut nums = [0u32; 3];
        for (idx, seg) in parts.iter().enumerate() {
            if !is_canonical_uint(seg) {
                return Err(format!(
                    "abi_version component '{seg}' in '{raw}' must be a non-negative integer without leading zeros"
                ));
            }
            nums[idx] = seg.parse::<u32>().map_err(|e| {
                format!("abi_version component '{seg}' in '{raw}' overflows u32: {e}")
            })?;
        }
        Ok(Self {
            major: nums[0],
            minor: nums[1],
            patch: if parts.len() == 3 {
                Some(nums[2])
            } else {
                None
            },
        })
    }
}

/// Declarative authoring tiers shipped inside `<mod_id>/manifest.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TiersConfig {
    /// True when the mod ships Tier 1 virtual asset overrides under `assets/`.
    #[serde(default)]
    pub assets: bool,
    /// Relative paths to Tier 1 declarative `.patch.json` files.
    #[serde(default)]
    pub patches: Vec<VPath>,
    /// Relative paths to Tier 2 Lua 5.4 entry scripts.
    #[serde(default)]
    pub scripts: Vec<VPath>,
    /// Relative paths to Tier 3 native C-ABI DLLs.
    #[serde(default)]
    pub plugins: Vec<VPath>,
}

/// Optional per-mod Tier 2 Lua 5.4 VM memory and instruction quotas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LuaLimits {
    /// Maximum Lua VM memory usage in bytes (minimum `65536`, default `16 MiB`).
    #[serde(default = "default_lua_max_memory")]
    pub max_memory_bytes: usize,
    /// Maximum Lua VM instructions executed per callback call (minimum `1000`, default `1,000,000`).
    #[serde(default = "default_lua_max_instructions")]
    pub max_instructions_per_call: u64,
    /// Maximum Lua VM instructions for one mod's work in a single frame (minimum `1000`,
    /// default `100,000`). Clamped to `max_instructions_per_call`. Going over stops that
    /// frame's work with an `FX-W410` warning instead of quarantining the mod; three
    /// overruns close together quarantine it (`FX-E402`).
    #[serde(default = "default_lua_max_instructions_per_tick")]
    pub max_instructions_per_tick: u64,
    /// Wall-clock time limit per callback run in milliseconds (`1..=60_000`, default `2000`).
    /// It stops work that costs few instructions but much time, such as joining long texts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_run_ms: Option<u32>,
}

const fn default_lua_max_instructions_per_tick() -> u64 {
    DEFAULT_LUA_MAX_INSTRUCTIONS_PER_TICK
}

const fn default_lua_max_memory() -> usize {
    DEFAULT_LUA_MAX_MEMORY_BYTES
}

const fn default_lua_max_instructions() -> u64 {
    DEFAULT_LUA_MAX_INSTRUCTIONS_PER_CALL
}

impl Default for LuaLimits {
    fn default() -> Self {
        Self {
            max_memory_bytes: DEFAULT_LUA_MAX_MEMORY_BYTES,
            max_instructions_per_call: DEFAULT_LUA_MAX_INSTRUCTIONS_PER_CALL,
            max_instructions_per_tick: DEFAULT_LUA_MAX_INSTRUCTIONS_PER_TICK,
            max_run_ms: None,
        }
    }
}

/// Optional co-save data schema declaration in `manifest.json` (`cosave`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoSaveManifestConfig {
    /// Positive integer version of this mod's saved co-save schema (default `1`).
    #[serde(default = "default_cosave_schema")]
    pub schema: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CoSaveManifestWire {
    #[serde(default = "default_cosave_schema")]
    schema: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    migrations: Vec<fablex_sdk::CoSaveMigrationStep>,
}

const fn default_cosave_schema() -> u32 {
    1
}

impl Default for CoSaveManifestConfig {
    fn default() -> Self {
        Self { schema: 1 }
    }
}

/// Shared contract declarations in `manifest.json` (`contracts`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContractsManifestConfig {
    /// Shared contracts this mod answers (`contract.<name>` or `<mod_id>:<name>`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provides: Vec<String>,
    /// Shared contracts this mod queries (`contract.<name>` or `<mod_id>:<name>`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uses: Vec<String>,
}

/// Default `lua_limits.max_run_ms`: far above what a healthy call needs, even on a slow PC.
pub const DEFAULT_LUA_MAX_RUN_MS: u32 = 2_000;

/// Maximum wall-clock limit accepted for `lua_limits.max_run_ms` (60 seconds).
pub const MAX_LUA_RUN_MS: u32 = 60_000;

/// Returns `true` when `name` is a valid shared contract name: either a core contract
/// (`contract.<seg>[.<seg>...]`) or a mod-namespaced contract (`<mod_id>:<name>`).
#[must_use]
pub fn is_valid_contract_name(name: &str) -> bool {
    if name.len() < 4 || name.len() > 128 {
        return false;
    }
    if let Some(rest) = name.strip_prefix("contract.") {
        return !rest.is_empty()
            && rest.split('.').all(|seg| {
                !seg.is_empty()
                    && seg
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            });
    }
    if let Some((mod_id, short)) = name.split_once(':') {
        return validate_mod_id(mod_id).is_ok() && is_valid_interface_name(short);
    }
    false
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ModManifestWire {
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    schema_uri: Option<String>,
    schema_version: u32,
    mod_id: String,
    name: String,
    version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    abi_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    requires_fablex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    license: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    homepage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    nexus_mod_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    game_build_range: Option<String>,
    #[serde(default)]
    dependencies: BTreeMap<String, String>,
    #[serde(default)]
    optional_dependencies: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    conflicts: BTreeMap<String, String>,
    #[serde(default)]
    load_after: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    load_before: Vec<String>,
    #[serde(default)]
    required_domains: BTreeMap<DomainId, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    requires_ids: Vec<String>,
    #[serde(default)]
    exclusive_paths: Vec<VPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tiers: Option<TiersConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lua_limits: Option<LuaLimits>,
    #[serde(default)]
    keybinds: Vec<KeybindDescriptor>,
    #[serde(default, skip_serializing_if = "ContentRating::is_general")]
    content_rating: ContentRating,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    provides: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    requires_interfaces: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    required_capabilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pipeline_overrides: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cosave: Option<CoSaveManifestWire>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    contracts: Option<ContractsManifestConfig>,
}

impl From<ModManifestWire> for ModManifest {
    fn from(w: ModManifestWire) -> Self {
        let (cosave, cosave_migrations) = match w.cosave {
            Some(c) => (
                Some(CoSaveManifestConfig { schema: c.schema }),
                c.migrations,
            ),
            None => (None, Vec::new()),
        };
        Self {
            schema_version: w.schema_version,
            mod_id: w.mod_id,
            name: w.name,
            version: w.version,
            abi_version: w.abi_version,
            requires_fablex: w.requires_fablex,
            author: w.author,
            description: w.description,
            license: w.license,
            homepage: w.homepage,
            nexus_mod_id: w.nexus_mod_id,
            game_build_range: w.game_build_range,
            dependencies: w.dependencies,
            optional_dependencies: w.optional_dependencies,
            conflicts: w.conflicts,
            load_after: w.load_after,
            load_before: w.load_before,
            required_domains: w.required_domains,
            requires_ids: w.requires_ids,
            exclusive_paths: w.exclusive_paths,
            tiers: w.tiers,
            lua_limits: w.lua_limits,
            keybinds: w.keybinds,
            content_rating: w.content_rating,
            provides: w.provides,
            requires_interfaces: w.requires_interfaces,
            required_capabilities: w.required_capabilities,
            pipeline_overrides: w.pipeline_overrides,
            cosave,
            cosave_migrations,
            contracts: w.contracts,
        }
    }
}

impl From<ModManifest> for ModManifestWire {
    fn from(m: ModManifest) -> Self {
        let cosave = if m.cosave.is_none() && m.cosave_migrations.is_empty() {
            None
        } else {
            Some(CoSaveManifestWire {
                schema: m.cosave.map_or(1, |c| c.schema),
                migrations: m.cosave_migrations,
            })
        };
        Self {
            schema_uri: None,
            schema_version: m.schema_version,
            mod_id: m.mod_id,
            name: m.name,
            version: m.version,
            abi_version: m.abi_version,
            requires_fablex: m.requires_fablex,
            author: m.author,
            description: m.description,
            license: m.license,
            homepage: m.homepage,
            nexus_mod_id: m.nexus_mod_id,
            game_build_range: m.game_build_range,
            dependencies: m.dependencies,
            optional_dependencies: m.optional_dependencies,
            conflicts: m.conflicts,
            load_after: m.load_after,
            load_before: m.load_before,
            required_domains: m.required_domains,
            requires_ids: m.requires_ids,
            exclusive_paths: m.exclusive_paths,
            tiers: m.tiers,
            lua_limits: m.lua_limits,
            keybinds: m.keybinds,
            content_rating: m.content_rating,
            provides: m.provides,
            requires_interfaces: m.requires_interfaces,
            required_capabilities: m.required_capabilities,
            pipeline_overrides: m.pipeline_overrides,
            cosave,
            contracts: m.contracts,
        }
    }
}

/// Canonical deserialized FableExt mod manifest (`<mod_id>/manifest.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "ModManifestWire", into = "ModManifestWire")]
pub struct ModManifest {
    /// Manifest schema version (locked to `1`).
    pub schema_version: u32,
    /// Unique lowercase ASCII mod identifier (`^[a-z0-9][a-z0-9_-]{1,63}$`).
    pub mod_id: String,
    /// Human-readable display name (`1..=128` Unicode chars).
    pub name: String,
    /// Strict SemVer 2.0.0 mod version.
    pub version: String,
    /// Optional target FableExt C ABI version (`major.minor` or `major.minor.patch`).
    /// Checked only for mods that ship Tier 3 native plugins (`tiers.plugins`).
    pub abi_version: Option<String>,
    /// Optional SemVer requirement matched against the running FableExt version
    /// (e.g. `">=0.2.0"`), checked before strict parsing (`FX-E116`).
    pub requires_fablex: Option<String>,
    /// Optional author or team name (`1..=128` chars).
    pub author: Option<String>,
    /// Optional short summary (`<= 4096` chars).
    pub description: Option<String>,
    /// Optional SPDX license string (`1..=128` chars).
    pub license: Option<String>,
    /// Optional repository or Nexus Mods HTTP/HTTPS homepage URL.
    pub homepage: Option<String>,
    /// Optional positive Nexus Mods numeric identifier.
    pub nexus_mod_id: Option<u64>,
    /// Optional SemVer requirement matched against the active Fable game build.
    pub game_build_range: Option<String>,
    /// Required mod dependencies mapped from `mod_id` to SemVer requirement.
    pub dependencies: BTreeMap<String, String>,
    /// Optional mod dependencies ordered earlier and SemVer-checked when installed.
    pub optional_dependencies: BTreeMap<String, String>,
    /// Declared incompatible mods mapped from `mod_id` to conflicting SemVer range (`FX-E209`).
    pub conflicts: BTreeMap<String, String>,
    /// Soft ordering hints naming `mod_id`s that should load earlier when installed.
    pub load_after: Vec<String>,
    /// Soft ordering hints naming `mod_id`s that should load later when installed.
    pub load_before: Vec<String>,
    /// Capability-gated `0.x-experimental` RPG domains required by this mod.
    pub required_domains: BTreeMap<DomainId, String>,
    /// Address-library IDs this mod needs; an unresolved ID disables only this mod
    /// (and its dependents) with `FX-E304`.
    pub requires_ids: Vec<String>,
    /// Virtual paths over which this mod claims exclusive ownership (`FX-E209`).
    pub exclusive_paths: Vec<VPath>,
    /// Optional declarative tier entrypoints.
    pub tiers: Option<TiersConfig>,
    /// Optional per-mod Lua 5.4 memory and instruction quotas.
    pub lua_limits: Option<LuaLimits>,
    /// Declarative keybind descriptors.
    pub keybinds: Vec<KeybindDescriptor>,
    /// Content rating (`general` by default, or `mature`). Information only.
    pub content_rating: ContentRating,
    /// Interfaces this mod publishes with `fablex.interop.provide`, short name to SemVer
    /// version. Other mods address them as `<this mod_id>/<name>`.
    pub provides: BTreeMap<String, String>,
    /// Interfaces this mod needs, full name `<mod_id>/<name>` to SemVer requirement. A missing
    /// or too-old interface disables this mod with `FX-E110`.
    pub requires_interfaces: BTreeMap<String, String>,
    /// Capability flags this mod needs (`fablex.has`). An absent one disables the mod with
    /// `FX-E111`.
    pub required_capabilities: Vec<String>,
    /// Value pipeline seams on which this mod is allowed to register an override (e.g.
    /// `economy.price`). Collisions are reported by `fablex check` before launch.
    pub pipeline_overrides: Vec<String>,
    /// Co-save data schema version declaration (default schema `1`).
    pub cosave: Option<CoSaveManifestConfig>,
    /// Declarative forward co-save schema migration steps (`cosave.migrations` in JSON).
    pub cosave_migrations: Vec<fablex_sdk::CoSaveMigrationStep>,
    /// Shared contracts this mod answers (`provides`) or queries (`uses`).
    pub contracts: Option<ContractsManifestConfig>,
}

/// Controls how [`ModManifest`] handles version gates and unknown fields during parsing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManifestParseOptions {
    /// When `true` (runtime boot / mock game), unknown manifest fields emit `FX-E117`
    /// ("this mod may need a newer FableExt") instead of an author schema error (`FX-E101`).
    /// `fablex check` keeps this `false` so typos are still caught strictly for authors.
    pub runtime_mode: bool,
    /// Running FableExt SemVer version used to evaluate `requires_fablex`. `None` uses
    /// the compiled crate version (`env!("CARGO_PKG_VERSION")`).
    pub fablex_version: Option<String>,
}

impl ManifestParseOptions {
    /// Strict author-facing mode (`fablex check`, `fablex pack`).
    #[must_use]
    pub const fn strict() -> Self {
        Self {
            runtime_mode: false,
            fablex_version: None,
        }
    }

    /// Runtime mode (game launch, `fablex run`), where unknown manifest fields advise
    /// updating FableExt (`FX-E117`) rather than blaming the mod as malformed (`FX-E101`).
    #[must_use]
    pub const fn runtime() -> Self {
        Self {
            runtime_mode: true,
            fablex_version: None,
        }
    }
}

const KNOWN_MANIFEST_FIELDS: &[&str] = &[
    "$schema",
    "schema_version",
    "mod_id",
    "name",
    "version",
    "abi_version",
    "requires_fablex",
    "author",
    "description",
    "license",
    "homepage",
    "nexus_mod_id",
    "game_build_range",
    "dependencies",
    "optional_dependencies",
    "conflicts",
    "load_after",
    "load_before",
    "required_domains",
    "requires_ids",
    "exclusive_paths",
    "tiers",
    "lua_limits",
    "keybinds",
    "content_rating",
    "provides",
    "requires_interfaces",
    "required_capabilities",
    "pipeline_overrides",
    "cosave",
    "contracts",
];

fn extract_unknown_field_from_serde_error(msg: &str) -> Option<&str> {
    let marker = "unknown field `";
    let start = msg.find(marker)? + marker.len();
    let rest = &msg[start..];
    let end = rest.find('`')?;
    Some(&rest[..end])
}

impl ModManifest {
    /// Parses and validates a `manifest.json` file from disk in strict author mode,
    /// returning structured `FX-E101`/`FX-E116` diagnostics on violations.
    #[allow(clippy::result_large_err)]
    pub fn from_file(path: &Path, fallback_mod_id: Option<&str>) -> Result<Self, Diagnostic> {
        Self::from_file_with_options(path, fallback_mod_id, &ManifestParseOptions::strict())
    }

    /// Parses and validates a `manifest.json` file from disk with explicit [`ManifestParseOptions`].
    #[allow(clippy::result_large_err)]
    pub fn from_file_with_options(
        path: &Path,
        fallback_mod_id: Option<&str>,
        options: &ManifestParseOptions,
    ) -> Result<Self, Diagnostic> {
        Self::from_file_observing_id(path, fallback_mod_id, options, |_| {})
    }

    /// Report a declared owner before validation, never a diagnostic's folder fallback.
    #[allow(clippy::result_large_err)]
    pub(crate) fn from_file_observing_id(
        path: &Path,
        fallback_mod_id: Option<&str>,
        options: &ManifestParseOptions,
        observe: impl FnOnce(&str),
    ) -> Result<Self, Diagnostic> {
        let loc = path.display().to_string();
        let fallback_mods: Vec<String> = fallback_mod_id
            .filter(|id| !id.trim().is_empty())
            .map(|id| vec![id.to_owned()])
            .unwrap_or_default();

        let raw = std::fs::read_to_string(path).map_err(|err| {
            Diagnostic::new(
                ErrorCode::FxE101,
                Severity::Error,
                format!("Failed to read mod manifest at '{}'", path.display()),
                fallback_mods.clone(),
                format!("I/O error reading manifest.json: {err}"),
                "Ensure manifest.json exists, is readable UTF-8, and has valid JSON contents.",
            )
            .with_location(loc.clone())
        })?;

        let value = Self::parse_manifest_json(&raw, fallback_mod_id, Some(&loc))?;
        if let Some(id) = value
            .get("mod_id")
            .and_then(|v| v.as_str())
            .filter(|id| validate_mod_id(id).is_ok())
        {
            observe(id);
        }
        Self::from_json_value_with_options(value, fallback_mod_id, Some(&loc), options)
    }

    /// Parses and validates a JSON string against the `manifest.schema.json` contract in strict mode.
    #[allow(clippy::result_large_err)]
    pub fn from_json_str(
        raw: &str,
        fallback_mod_id: Option<&str>,
        location: Option<&str>,
    ) -> Result<Self, Diagnostic> {
        Self::from_json_str_with_options(
            raw,
            fallback_mod_id,
            location,
            &ManifestParseOptions::strict(),
        )
    }

    /// Parses and validates a JSON string with explicit [`ManifestParseOptions`].
    #[allow(clippy::result_large_err)]
    pub fn from_json_str_with_options(
        raw: &str,
        fallback_mod_id: Option<&str>,
        location: Option<&str>,
        options: &ManifestParseOptions,
    ) -> Result<Self, Diagnostic> {
        let value = Self::parse_manifest_json(raw, fallback_mod_id, location)?;
        Self::from_json_value_with_options(value, fallback_mod_id, location, options)
    }

    #[allow(clippy::result_large_err)]
    fn parse_manifest_json(
        raw: &str,
        fallback_mod_id: Option<&str>,
        location: Option<&str>,
    ) -> Result<serde_json::Value, Diagnostic> {
        let fallback_mods: Vec<String> = fallback_mod_id
            .filter(|id| !id.trim().is_empty())
            .map(|id| vec![id.to_owned()])
            .unwrap_or_default();

        serde_json::from_str(raw).map_err(|err| {
            let mut diag = Diagnostic::new(
                ErrorCode::FxE101,
                Severity::Error,
                "Malformed JSON in mod manifest.json",
                fallback_mods.clone(),
                format!("manifest.json is not valid JSON: {err}"),
                "Fix the JSON syntax error in manifest.json and re-run `fablex check`.",
            );
            if let Some(loc) = location {
                diag = diag.with_location(loc);
            }
            diag
        })
    }

    /// Parses and validates a [`serde_json::Value`] against `manifest.schema.json` in strict mode.
    #[allow(clippy::result_large_err)]
    pub fn from_json_value(
        value: serde_json::Value,
        fallback_mod_id: Option<&str>,
        location: Option<&str>,
    ) -> Result<Self, Diagnostic> {
        Self::from_json_value_with_options(
            value,
            fallback_mod_id,
            location,
            &ManifestParseOptions::strict(),
        )
    }

    /// Parses and validates a [`serde_json::Value`] with explicit [`ManifestParseOptions`].
    ///
    /// Performs a lenient first pass to evaluate `requires_fablex` before strict validation
    /// so manifests written for a newer FableExt release (even those carrying newer fields)
    /// always report `FX-E116` ("update FableExt") cleanly.
    #[allow(clippy::result_large_err)]
    pub fn from_json_value_with_options(
        value: serde_json::Value,
        fallback_mod_id: Option<&str>,
        location: Option<&str>,
        options: &ManifestParseOptions,
    ) -> Result<Self, Diagnostic> {
        let best_mod_id = value
            .get("mod_id")
            .and_then(|v| v.as_str())
            .filter(|s| validate_mod_id(s).is_ok())
            .or(fallback_mod_id)
            .filter(|s| !s.trim().is_empty())
            .map(|s| vec![s.to_owned()])
            .unwrap_or_default();
        let display_id = best_mod_id
            .first()
            .map(String::as_str)
            .unwrap_or("<unknown>");

        // Lenient first pass: evaluate `requires_fablex` before strict field checks.
        if let Some(req_raw) = value.get("requires_fablex").and_then(|v| v.as_str()) {
            if let Ok(req) = parse_semver_req("requires_fablex", req_raw) {
                let running_str = options
                    .fablex_version
                    .as_deref()
                    .unwrap_or(env!("CARGO_PKG_VERSION"));
                if let Ok(running_ver) = parse_strict_semver(running_str) {
                    if !req.matches(&running_ver) {
                        let mut diag = Diagnostic::new(
                            ErrorCode::FxE116,
                            Severity::Error,
                            format!(
                                "Mod '{display_id}' needs FableExt {req_raw}, this is {running_str}"
                            ),
                            best_mod_id.clone(),
                            format!(
                                "manifest.json declares requires_fablex '{req_raw}', which is not satisfied by FableExt {running_str}. The mod is skipped for this session."
                            ),
                            format!(
                                "Update FableExt to a release matching '{req_raw}'."
                            ),
                        );
                        if let Some(loc) = location {
                            diag = diag.with_location(loc);
                        }
                        return Err(diag);
                    }
                }
            }
        }

        // In runtime mode, unknown top-level fields mean the manifest may target a newer
        // FableExt release rather than being a broken mod.
        if options.runtime_mode {
            if let Some(obj) = value.as_object() {
                let mut unknown: Vec<&str> = obj
                    .keys()
                    .map(String::as_str)
                    .filter(|k| !KNOWN_MANIFEST_FIELDS.contains(k))
                    .collect();
                unknown.sort_unstable();
                if !unknown.is_empty() {
                    let fields = unknown.join(", ");
                    let mut diag = Diagnostic::new(
                        ErrorCode::FxE117,
                        Severity::Error,
                        format!(
                            "Mod '{display_id}' uses unrecognized manifest field(s): {fields}"
                        ),
                        best_mod_id.clone(),
                        format!(
                            "This mod may need a newer FableExt: manifest.json contains field(s) ({fields}) that FableExt {} does not understand. The mod stays disabled for this session.",
                            options
                                .fablex_version
                                .as_deref()
                                .unwrap_or(env!("CARGO_PKG_VERSION"))
                        ),
                        "Update FableExt to the latest release.",
                    );
                    if let Some(loc) = location {
                        diag = diag.with_location(loc);
                    }
                    return Err(diag);
                }
            }
        }

        let manifest: Self = serde_json::from_value(value).map_err(|err| {
            let err_text = err.to_string();
            if options.runtime_mode {
                if let Some(field) = extract_unknown_field_from_serde_error(&err_text) {
                    let mut diag = Diagnostic::new(
                        ErrorCode::FxE117,
                        Severity::Error,
                        format!("Mod '{display_id}' uses unrecognized manifest field '{field}'"),
                        best_mod_id.clone(),
                        format!(
                            "This mod may need a newer FableExt: manifest.json contains field '{field}' that this FableExt version does not understand. The mod stays disabled for this session."
                        ),
                        "Update FableExt to the latest release.",
                    );
                    if let Some(loc) = location {
                        diag = diag.with_location(loc);
                    }
                    return diag;
                }
            }
            let mut diag = Diagnostic::new(
                ErrorCode::FxE101,
                Severity::Error,
                "Mod manifest failed schema deserialization",
                best_mod_id.clone(),
                format!("manifest.json violated manifest.schema.json structure: {err_text}"),
                "Ensure required fields (schema_version=1, mod_id, name, version) and types match schemas/manifest.schema.json with no unknown fields.",
            );
            if let Some(loc) = location {
                diag = diag.with_location(loc);
            }
            diag
        })?;

        if let Err(reason) = manifest.validate() {
            let mods = if validate_mod_id(&manifest.mod_id).is_ok() {
                vec![manifest.mod_id.clone()]
            } else {
                best_mod_id
            };
            let mut diag = Diagnostic::new(
                ErrorCode::FxE101,
                Severity::Error,
                format!("Invalid mod manifest for '{}'", manifest.mod_id),
                mods,
                reason,
                "Correct the invalid field in manifest.json according to schemas/manifest.schema.json.",
            );
            if let Some(loc) = location {
                diag = diag.with_location(loc);
            }
            return Err(diag);
        }

        Ok(manifest)
    }

    /// Validates all field constraints against `schemas/manifest.schema.json`.
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != MANIFEST_SCHEMA_VERSION {
            return Err(format!(
                "unsupported schema_version {} (expected {MANIFEST_SCHEMA_VERSION})",
                self.schema_version
            ));
        }

        validate_mod_id(&self.mod_id).map_err(|e| e.to_string())?;

        let name_len = self.name.chars().count();
        if name_len == 0 || name_len > 128 {
            return Err(format!(
                "name length {name_len} must be between 1 and 128 Unicode characters"
            ));
        }

        parse_strict_semver(&self.version)?;
        if let Some(ref abi) = self.abi_version {
            let _ = AbiVersion::from_str(abi)?;
        }
        if let Some(ref req) = self.requires_fablex {
            parse_semver_req("requires_fablex", req)?;
        }

        if let Some(ref author) = self.author {
            let len = author.chars().count();
            if len == 0 || len > 128 {
                return Err(format!(
                    "author length {len} must be between 1 and 128 Unicode characters"
                ));
            }
        }
        if let Some(ref desc) = self.description {
            let len = desc.chars().count();
            if len > 4096 {
                return Err(format!(
                    "description length {len} exceeds maximum of 4096 Unicode characters"
                ));
            }
        }
        if let Some(ref lic) = self.license {
            let len = lic.chars().count();
            if len == 0 || len > 128 {
                return Err(format!(
                    "license length {len} must be between 1 and 128 Unicode characters"
                ));
            }
        }
        if let Some(ref url) = self.homepage {
            validate_homepage_url(url)?;
        }
        if let Some(nexus_id) = self.nexus_mod_id {
            if nexus_id < 1 {
                return Err("nexus_mod_id must be >= 1".to_owned());
            }
        }
        if let Some(ref build_req) = self.game_build_range {
            parse_semver_req("game_build_range", build_req)?;
        }

        for (dep_id, req) in &self.dependencies {
            validate_mod_id(dep_id)
                .map_err(|e| format!("invalid dependency mod_id '{dep_id}': {e}"))?;
            parse_semver_req(&format!("dependencies.{dep_id}"), req)?;
        }

        for (dep_id, req) in &self.optional_dependencies {
            validate_mod_id(dep_id)
                .map_err(|e| format!("invalid optional_dependencies mod_id '{dep_id}': {e}"))?;
            parse_semver_req(&format!("optional_dependencies.{dep_id}"), req)?;
        }

        for (conflict_id, req) in &self.conflicts {
            validate_mod_id(conflict_id)
                .map_err(|e| format!("invalid conflicts mod_id '{conflict_id}': {e}"))?;
            if conflict_id == &self.mod_id {
                return Err(format!(
                    "conflicts cannot reference this mod itself ('{conflict_id}')"
                ));
            }
            parse_semver_req(&format!("conflicts.{conflict_id}"), req)?;
        }

        let mut seen_after = HashSet::with_capacity(self.load_after.len());
        for after_id in &self.load_after {
            validate_mod_id(after_id)
                .map_err(|e| format!("invalid load_after mod_id '{after_id}': {e}"))?;
            if !seen_after.insert(after_id.as_str()) {
                return Err(format!("duplicate entry '{after_id}' in load_after"));
            }
        }

        let mut seen_before = HashSet::with_capacity(self.load_before.len());
        for before_id in &self.load_before {
            validate_mod_id(before_id)
                .map_err(|e| format!("invalid load_before mod_id '{before_id}': {e}"))?;
            if before_id == &self.mod_id {
                return Err(format!(
                    "load_before cannot reference this mod itself ('{before_id}')"
                ));
            }
            if !seen_before.insert(before_id.as_str()) {
                return Err(format!("duplicate entry '{before_id}' in load_before"));
            }
        }

        for (domain, req) in &self.required_domains {
            parse_semver_req(&format!("required_domains.{domain}"), req)?;
        }

        if self.requires_ids.len() > MAX_REQUIRED_IDS {
            return Err(format!(
                "requires_ids lists {} IDs (maximum {MAX_REQUIRED_IDS})",
                self.requires_ids.len()
            ));
        }
        let mut seen_ids = HashSet::with_capacity(self.requires_ids.len());
        for id in &self.requires_ids {
            if !fablex_addrlib::table::is_valid_id_name(id) {
                return Err(format!(
                    "invalid requires_ids entry '{id}' (expected lowercase dotted segments like 'player.apply_damage')"
                ));
            }
            if !seen_ids.insert(id.as_str()) {
                return Err(format!("duplicate entry '{id}' in requires_ids"));
            }
        }

        ensure_unique_vpaths("exclusive_paths", &self.exclusive_paths)?;

        if let Some(ref tiers) = self.tiers {
            ensure_unique_vpaths("tiers.patches", &tiers.patches)?;
            ensure_unique_vpaths("tiers.scripts", &tiers.scripts)?;
            ensure_unique_vpaths("tiers.plugins", &tiers.plugins)?;
        }

        if let Some(limits) = self.lua_limits {
            if limits.max_memory_bytes < MIN_LUA_MAX_MEMORY_BYTES {
                return Err(format!(
                    "lua_limits.max_memory_bytes ({}) must be >= {MIN_LUA_MAX_MEMORY_BYTES}",
                    limits.max_memory_bytes
                ));
            }
            if limits.max_instructions_per_call < MIN_LUA_MAX_INSTRUCTIONS_PER_CALL {
                return Err(format!(
                    "lua_limits.max_instructions_per_call ({}) must be >= {MIN_LUA_MAX_INSTRUCTIONS_PER_CALL}",
                    limits.max_instructions_per_call
                ));
            }
            if limits.max_instructions_per_tick < MIN_LUA_MAX_INSTRUCTIONS_PER_TICK {
                return Err(format!(
                    "lua_limits.max_instructions_per_tick ({}) must be >= {MIN_LUA_MAX_INSTRUCTIONS_PER_TICK}",
                    limits.max_instructions_per_tick
                ));
            }
            if let Some(ms) = limits.max_run_ms {
                if ms == 0 || ms > MAX_LUA_RUN_MS {
                    return Err(format!(
                        "lua_limits.max_run_ms ({ms}) must be in 1..={MAX_LUA_RUN_MS}"
                    ));
                }
            }
        }

        if self.provides.len() > MAX_INTERFACE_ENTRIES {
            return Err(format!(
                "provides lists {} interfaces (maximum {MAX_INTERFACE_ENTRIES})",
                self.provides.len()
            ));
        }
        for (name, version) in &self.provides {
            if !is_valid_interface_name(name) {
                return Err(format!(
                    "invalid provides entry '{name}' (expected a short name matching ^[a-z0-9][a-z0-9_.-]{{0,63}}$, without the mod_id)"
                ));
            }
            parse_strict_semver(version).map_err(|e| format!("provides.{name}: {e}"))?;
        }
        if self.requires_interfaces.len() > MAX_INTERFACE_ENTRIES {
            return Err(format!(
                "requires_interfaces lists {} interfaces (maximum {MAX_INTERFACE_ENTRIES})",
                self.requires_interfaces.len()
            ));
        }
        for (full, req) in &self.requires_interfaces {
            split_interface_name(full).map_err(|e| format!("requires_interfaces: {e}"))?;
            parse_semver_req(&format!("requires_interfaces.{full}"), req)?;
        }
        if self.required_capabilities.len() > MAX_INTERFACE_ENTRIES {
            return Err(format!(
                "required_capabilities lists {} names (maximum {MAX_INTERFACE_ENTRIES})",
                self.required_capabilities.len()
            ));
        }
        let mut seen_caps = HashSet::with_capacity(self.required_capabilities.len());
        for cap in &self.required_capabilities {
            if !is_valid_capability_name(cap) {
                return Err(format!(
                    "invalid required_capabilities entry '{cap}' (expected lowercase dotted words like 'bodies.assign')"
                ));
            }
            if !seen_caps.insert(cap.as_str()) {
                return Err(format!("duplicate entry '{cap}' in required_capabilities"));
            }
        }

        if self.pipeline_overrides.len() > MAX_INTERFACE_ENTRIES {
            return Err(format!(
                "pipeline_overrides lists {} seams (maximum {MAX_INTERFACE_ENTRIES})",
                self.pipeline_overrides.len()
            ));
        }
        let mut seen_seams = HashSet::with_capacity(self.pipeline_overrides.len());
        for seam in &self.pipeline_overrides {
            if !fablex_bridge_api::is_valid_seam_id(seam) {
                return Err(format!(
                    "invalid pipeline_overrides entry '{seam}' (expected lowercase dotted seam like 'economy.price')"
                ));
            }
            if !seen_seams.insert(seam.as_str()) {
                return Err(format!("duplicate entry '{seam}' in pipeline_overrides"));
            }
        }

        if let Some(cosave) = self.cosave {
            fablex_sdk::validate_cosave_migrations(cosave.schema, &self.cosave_migrations)?;
        } else if !self.cosave_migrations.is_empty() {
            fablex_sdk::validate_cosave_migrations(1, &self.cosave_migrations)?;
        }

        if let Some(ref contracts) = self.contracts {
            for (field, list) in [
                ("contracts.provides", &contracts.provides),
                ("contracts.uses", &contracts.uses),
            ] {
                if list.len() > MAX_INTERFACE_ENTRIES {
                    return Err(format!(
                        "{field} lists {} contracts (maximum {MAX_INTERFACE_ENTRIES})",
                        list.len()
                    ));
                }
                let mut seen = HashSet::with_capacity(list.len());
                for name in list {
                    if !is_valid_contract_name(name) {
                        return Err(format!(
                            "invalid {field} entry '{name}' (expected 'contract.<name>' or '<mod_id>:<name>')"
                        ));
                    }
                    if !seen.insert(name.as_str()) {
                        return Err(format!("duplicate entry '{name}' in {field}"));
                    }
                }
            }
        }

        let mut seen_keybinds = HashSet::with_capacity(self.keybinds.len());
        for kb in &self.keybinds {
            kb.validate().map_err(|e| e.to_string())?;
            if !seen_keybinds.insert(kb) {
                return Err(format!("duplicate keybind descriptor '{}'", kb.id));
            }
        }

        Ok(())
    }

    /// Parses and returns the validated [`semver::Version`] for this mod.
    pub fn parsed_version(&self) -> Result<semver::Version, String> {
        parse_strict_semver(&self.version)
    }

    /// Returns `true` when this mod declares one or more Tier 3 native plugin DLLs.
    #[must_use]
    pub fn has_native_plugins(&self) -> bool {
        self.tiers.as_ref().is_some_and(|t| !t.plugins.is_empty())
    }

    /// Classifies this mod into one of FableExt's three trust levels (`#281`):
    /// `Native` (DLL plugins), `GameMemoryAccess` (Lua with `requires_ids`), or `Sandboxed`.
    #[must_use]
    pub fn trust_level(&self) -> ModTrustLevel {
        if self.has_native_plugins() {
            ModTrustLevel::Native
        } else if !self.requires_ids.is_empty() {
            ModTrustLevel::GameMemoryAccess
        } else {
            ModTrustLevel::Sandboxed
        }
    }

    /// Parses and returns the validated [`AbiVersion`] for this mod, when declared.
    pub fn parsed_abi_version(&self) -> Option<Result<AbiVersion, String>> {
        self.abi_version.as_deref().map(AbiVersion::from_str)
    }

    /// Returns the effective [`LuaLimits`] (configured or Phase 0 defaults).
    #[must_use]
    pub fn effective_lua_limits(&self) -> LuaLimits {
        self.lua_limits.unwrap_or_default()
    }
}

fn ensure_unique_vpaths(field: &str, vpaths: &[VPath]) -> Result<(), String> {
    let mut seen = HashSet::with_capacity(vpaths.len());
    for vp in vpaths {
        if !seen.insert(vp.as_str()) {
            return Err(format!("duplicate virtual path '{vp}' in {field}"));
        }
    }
    Ok(())
}

pub(crate) fn is_canonical_uint(s: &str) -> bool {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    s == "0" || !s.starts_with('0')
}

/// Parses a strict SemVer 2.0.0 version string matching `schemas/manifest.schema.json`.
pub fn parse_strict_semver(raw: &str) -> Result<semver::Version, String> {
    if raw.trim() != raw {
        return Err(format!(
            "semver '{raw}' must not have leading or trailing whitespace"
        ));
    }
    semver::Version::parse(raw).map_err(|e| format!("invalid SemVer 2.0.0 version '{raw}': {e}"))
}

/// Validates and parses a `semver::VersionReq` matching `schemas/manifest.schema.json` `$defs/semverReq`.
pub fn parse_semver_req(field: &str, raw: &str) -> Result<semver::VersionReq, String> {
    let char_len = raw.chars().count();
    if char_len == 0 || char_len > 128 {
        return Err(format!(
            "{field} SemVer requirement '{raw}' must be between 1 and 128 characters"
        ));
    }
    if raw != "*" {
        for clause in raw.split(',') {
            let trimmed = clause.trim();
            if trimmed.is_empty() {
                return Err(format!(
                    "{field} SemVer requirement '{raw}' contains an empty clause"
                ));
            }
            if !is_valid_semver_req_clause(trimmed) {
                return Err(format!(
                    "{field} SemVer requirement '{raw}' has invalid clause '{trimmed}'"
                ));
            }
        }
    }
    semver::VersionReq::parse(raw)
        .map_err(|e| format!("{field} has invalid SemVer requirement '{raw}': {e}"))
}

fn is_valid_semver_req_clause(clause: &str) -> bool {
    let rest = if let Some(r) = clause
        .strip_prefix(">=")
        .or_else(|| clause.strip_prefix("<="))
        .or_else(|| clause.strip_prefix('>'))
        .or_else(|| clause.strip_prefix('<'))
        .or_else(|| clause.strip_prefix('='))
        .or_else(|| clause.strip_prefix('^'))
        .or_else(|| clause.strip_prefix('~'))
    {
        r.trim_start_matches(' ')
    } else {
        clause
    };

    if rest.is_empty() {
        return false;
    }

    // Split optional +build then -pre on the version pattern
    let (ver_pre, build) = match rest.split_once('+') {
        Some((vp, b)) => {
            if b.is_empty() || !b.split('.').all(is_build_ident) {
                return false;
            }
            (vp, Some(b))
        }
        None => (rest, None),
    };
    let (core, pre) = match ver_pre.split_once('-') {
        Some((c, p)) => {
            if p.is_empty() || !p.split('.').all(is_pre_ident) {
                return false;
            }
            (c, Some(p))
        }
        None => (ver_pre, None),
    };

    let parts: Vec<&str> = core.split('.').collect();
    match parts.len() {
        1 => pre.is_none() && build.is_none() && is_canonical_uint(parts[0]),
        2 => {
            pre.is_none()
                && build.is_none()
                && is_canonical_uint(parts[0])
                && (is_wildcard(parts[1]) || is_canonical_uint(parts[1]))
        }
        3 => {
            if !is_canonical_uint(parts[0]) {
                return false;
            }
            if is_wildcard(parts[1]) {
                false
            } else if is_wildcard(parts[2]) {
                pre.is_none() && build.is_none() && is_canonical_uint(parts[1])
            } else {
                is_canonical_uint(parts[1]) && is_canonical_uint(parts[2])
            }
        }
        _ => false,
    }
}

fn is_wildcard(seg: &str) -> bool {
    matches!(seg, "*" | "x" | "X")
}

fn is_pre_ident(seg: &str) -> bool {
    if seg.is_empty() {
        return false;
    }
    if seg.bytes().all(|b| b.is_ascii_digit()) {
        return is_canonical_uint(seg);
    }
    seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn is_build_ident(seg: &str) -> bool {
    !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn validate_homepage_url(url: &str) -> Result<(), String> {
    if url.chars().count() > 2048 {
        return Err("homepage URL exceeds 2048 characters".to_owned());
    }
    let after_scheme = if let Some(rest) = url.strip_prefix("https://") {
        rest
    } else if let Some(rest) = url.strip_prefix("http://") {
        rest
    } else {
        return Err(format!(
            "homepage URL '{url}' must start with http:// or https://"
        ));
    };

    let (authority, tail) = match after_scheme.find(['/', '?', '#']) {
        Some(idx) => (&after_scheme[..idx], Some(&after_scheme[idx..])),
        None => (after_scheme, None),
    };

    if authority.is_empty() {
        return Err(format!("homepage URL '{url}' has an empty host authority"));
    }

    let host = if authority.starts_with('[') {
        let Some(end_bracket) = authority.find(']') else {
            return Err(format!(
                "homepage URL '{url}' has unclosed IPv6 host bracket"
            ));
        };
        let ipv6_inner = &authority[1..end_bracket];
        if ipv6_inner.is_empty()
            || !ipv6_inner
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        {
            return Err(format!(
                "homepage URL '{url}' has invalid IPv6 host literal"
            ));
        }
        let remainder = &authority[end_bracket + 1..];
        validate_optional_port(url, remainder)?;
        ipv6_inner
    } else {
        let (domain, port_part) = match authority.split_once(':') {
            Some((d, p)) => (d, Some(p)),
            None => (authority, None),
        };
        if let Some(p) = port_part {
            if p.is_empty() || p.len() > 5 || !p.bytes().all(|b| b.is_ascii_digit()) {
                return Err(format!("homepage URL '{url}' has invalid port ':{p}'"));
            }
        }
        if domain.is_empty() || !domain.split('.').all(is_valid_host_label) {
            return Err(format!("homepage URL '{url}' has invalid domain host"));
        }
        domain
    };

    let _ = host;

    if let Some(rest) = tail {
        if !rest.bytes().all(is_rfc3986_tail_byte) {
            return Err(format!(
                "homepage URL '{url}' contains forbidden or unsafe URI characters"
            ));
        }
    }

    Ok(())
}

fn validate_optional_port(url: &str, remainder: &str) -> Result<(), String> {
    if remainder.is_empty() {
        return Ok(());
    }
    let Some(port) = remainder.strip_prefix(':') else {
        return Err(format!("homepage URL '{url}' has invalid host suffix"));
    };
    if port.is_empty() || port.len() > 5 || !port.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("homepage URL '{url}' has invalid port ':{port}'"));
    }
    Ok(())
}

fn is_valid_host_label(label: &str) -> bool {
    if label.is_empty() || label.starts_with('-') || label.ends_with('-') {
        return false;
    }
    label
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn is_rfc3986_tail_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'.' | b'_'
                | b'~'
                | b':'
                | b'/'
                | b'?'
                | b'#'
                | b'['
                | b']'
                | b'@'
                | b'!'
                | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b'%'
                | b'-'
        )
}
