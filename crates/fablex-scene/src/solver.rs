//! Load-order solver supporting MO2 `fablex_load_order.json` priorities and
//! deterministic standalone topological fallback (`FX-E101`–`FX-E112`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use fablex_bridge_api::DomainId;

use crate::diagnostics::{Diagnostic, ErrorCode, Severity};
use crate::load_order::{LoadOrderEntry, LoadOrderFile};
use crate::manifest::{parse_semver_req, parse_strict_semver, split_interface_name, ModManifest};

/// Phase 0 experimental domain version exposed by all available RPG domains (`0.1.0`).
pub const PHASE0_DOMAIN_VERSION: (u64, u64, u64) = (0, 1, 0);

/// Validated mod candidate discovered on disk or supplied directly in memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModCandidate {
    /// Parsed and validated mod manifest.
    pub manifest: ModManifest,
    /// Staging directory for this mod (if backed by disk).
    pub mod_dir: Option<PathBuf>,
    /// Path to `manifest.json` (if backed by disk).
    pub manifest_path: Option<PathBuf>,
}

impl ModCandidate {
    /// Constructs an in-memory [`ModCandidate`] from a [`ModManifest`].
    #[must_use]
    pub fn from_manifest(manifest: ModManifest) -> Self {
        Self {
            manifest,
            mod_dir: None,
            manifest_path: None,
        }
    }

    /// Attaches an on-disk mod directory and `manifest.json` path.
    #[must_use]
    pub fn with_dir(mut self, mod_dir: impl Into<PathBuf>) -> Self {
        let dir = mod_dir.into();
        self.manifest_path = Some(dir.join("manifest.json"));
        self.mod_dir = Some(dir);
        self
    }
}

/// Result of scanning a `FableExtMods/` directory for mod manifests.
#[derive(Debug, Clone, Default)]
pub struct DiscoveredMods {
    /// Valid discovered mod candidates in deterministic directory order.
    pub candidates: Vec<ModCandidate>,
    /// `FX-E101` diagnostics for malformed, missing, or duplicate manifests.
    pub diagnostics: Vec<Diagnostic>,
    /// Optional auto-discovered `fablex_load_order.json` path inside `mods_dir`.
    pub default_load_order_path: Option<PathBuf>,
}

/// Scans `mods_dir` for `<mod>/manifest.json` files in strict author mode, skipping
/// reserved framework directories (`_bin`, `_config`, `_runtime`, dotfiles).
#[allow(clippy::result_large_err)]
pub fn discover_mods_dir(mods_dir: &Path) -> Result<DiscoveredMods, Diagnostic> {
    discover_mods_dir_with_options(mods_dir, &crate::manifest::ManifestParseOptions::strict())
}

/// Scans `mods_dir` for `<mod>/manifest.json` files using explicit [`crate::ManifestParseOptions`].
#[allow(clippy::result_large_err)]
pub fn discover_mods_dir_with_options(
    mods_dir: &Path,
    parse_options: &crate::manifest::ManifestParseOptions,
) -> Result<DiscoveredMods, Diagnostic> {
    discover_with_owners(mods_dir, parse_options, &mut DiscoveredOwners::default())
}

/// Manifest identities before filtering. A failed scan cannot prove an owner is absent.
#[derive(Debug, Default)]
pub struct DiscoveredOwners {
    /// Valid declared IDs, including owners whose other manifest fields are invalid.
    pub ids: BTreeSet<String>,
    /// True only when every relevant entry and manifest identity could be inspected.
    pub complete: bool,
}

impl DiscoveredOwners {
    fn has_manifest(&mut self, path: &Path) -> bool {
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_symlink() => {
                // A dangling manifest link is different from an empty folder.
                let readable = fs::metadata(path).is_ok_and(|target| target.is_file());
                self.complete &= readable;
                readable
            }
            Ok(metadata) if metadata.is_file() => true,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
            _ => {
                self.complete = false;
                false
            }
        }
    }
}

#[allow(clippy::result_large_err)]
pub(crate) fn discover_with_owners(
    mods_dir: &Path,
    parse_options: &crate::manifest::ManifestParseOptions,
    owners: &mut DiscoveredOwners,
) -> Result<DiscoveredMods, Diagnostic> {
    if !mods_dir.exists() {
        return Err(Diagnostic::new(
            ErrorCode::FxE101,
            Severity::Error,
            format!("Mods directory '{}' does not exist", mods_dir.display()),
            Vec::<String>::new(),
            "Target mods root directory could not be found on disk.",
            "Pass a valid FableExtMods directory path to `fablex check`.",
        )
        .with_location(mods_dir.display().to_string()));
    }
    if !mods_dir.is_dir() {
        return Err(Diagnostic::new(
            ErrorCode::FxE101,
            Severity::Error,
            format!("Mods path '{}' is not a directory", mods_dir.display()),
            Vec::<String>::new(),
            "Expected a directory containing per-mod subdirectories.",
            "Pass a directory path rather than a file path.",
        )
        .with_location(mods_dir.display().to_string()));
    }

    let directory = std::fs::read_dir(mods_dir).map_err(|err| {
        Diagnostic::new(
            ErrorCode::FxE101,
            Severity::Error,
            format!("Failed to read mods directory '{}'", mods_dir.display()),
            Vec::<String>::new(),
            format!("I/O error listing mods directory: {err}"),
            "Check filesystem permissions on the mods directory.",
        )
        .with_location(mods_dir.display().to_string())
    })?;
    owners.complete = true;
    let mut entries = Vec::new();
    for entry in directory {
        match entry {
            Ok(entry) => entries.push(entry.path()),
            Err(_) => owners.complete = false,
        }
    }
    entries.sort();

    // A single mod folder (what `fablex new` suggests: `fablex check .` inside the mod) is
    // checked on its own, as if it were the only mod installed.
    if owners.has_manifest(&mods_dir.join("manifest.json")) {
        // A loose manifest at the runtime root bypasses the normal scan of installed
        // subfolders. Keep single-mod resolution, but never infer an uninstall from it.
        if parse_options.runtime_mode {
            owners.complete = false;
        }
        let own = std::fs::canonicalize(mods_dir).unwrap_or_else(|_| mods_dir.to_path_buf());
        entries = vec![own];
    }

    let mut out = DiscoveredMods::default();
    let default_lo = mods_dir.join("fablex_load_order.json");
    if default_lo.is_file() {
        out.default_load_order_path = Some(default_lo);
    }

    for entry_path in entries {
        let Some(dir_name) = entry_path.file_name().and_then(|n| n.to_str()) else {
            owners.complete = false;
            continue;
        };
        // `_bin`, `_config`, `_runtime`, `_selftest`, ... belong to FableExt, and a mod id can
        // never start with `_`. Release archives also ship license folders here.
        let mf_path = entry_path.join("manifest.json");
        if dir_name.starts_with('.') || dir_name.starts_with('_') {
            continue;
        }
        match fs::metadata(&entry_path) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => continue,
            Err(_) => {
                owners.complete = false;
                continue;
            }
        }

        if !owners.has_manifest(&mf_path) {
            if is_license_folder(dir_name) {
                continue;
            }
            let nested = nested_manifest_dir(&entry_path, owners);
            owners.complete &= nested.is_none();
            let how_to_fix = match &nested {
                Some(inner) => format!(
                    "The mod is one folder too deep: move '{}' up so its manifest.json sits at FableExtMods/<mod_id>/manifest.json, then delete the empty '{dir_name}/' folder.",
                    inner.strip_prefix(mods_dir).unwrap_or(inner).display()
                ),
                None => format!(
                    "Add a valid manifest.json inside '{dir_name}/' or remove the folder if it is not a mod."
                ),
            };
            out.diagnostics.push(
                Diagnostic::new(
                    ErrorCode::FxE101,
                    Severity::Error,
                    format!("Mod directory '{dir_name}' is missing manifest.json"),
                    vec![dir_name.to_owned()],
                    match &nested {
                        Some(inner) => format!(
                            "Directory '{}' has no manifest.json, but '{}' does (usually an archive unpacked into an extra folder).",
                            entry_path.display(),
                            inner.display()
                        ),
                        None => format!(
                            "Directory '{}' has no manifest.json file.",
                            entry_path.display()
                        ),
                    },
                    how_to_fix,
                )
                .with_location(mf_path.display().to_string()),
            );
            continue;
        }

        let mut identified = false;
        let parsed =
            ModManifest::from_file_observing_id(&mf_path, Some(dir_name), parse_options, |id| {
                owners.ids.insert(id.to_owned());
                identified = true;
            });
        owners.complete &= identified;
        match parsed {
            Ok(manifest) => {
                out.candidates.push(ModCandidate {
                    manifest,
                    mod_dir: Some(entry_path),
                    manifest_path: Some(mf_path),
                });
            }
            Err(diag) => {
                out.diagnostics.push(diag);
            }
        }
    }

    Ok(out)
}

/// `true` for the license folders FableExt's own downloads put in `FableExtMods/`: `licenses/`
/// (runtime) and `licenses-diagnostics/` (diagnostics add-on). Without a `manifest.json` they
/// are not mods.
#[must_use]
pub fn is_license_folder(name: &str) -> bool {
    name.eq_ignore_ascii_case("licenses") || name.eq_ignore_ascii_case("licenses-diagnostics")
}

/// The copy to load when a mod is installed more than once: the highest version, and of equal
/// versions the one in the folder named after the mod.
fn newest_copy(copies: &[ModCandidate]) -> usize {
    let rank = |c: &ModCandidate| {
        (
            parse_strict_semver(&c.manifest.version).ok(),
            folder_name(c) == c.manifest.mod_id,
        )
    };
    let mut best = 0;
    for (i, copy) in copies.iter().enumerate().skip(1) {
        if rank(copy) > rank(&copies[best]) {
            best = i;
        }
    }
    best
}

fn folder_name(candidate: &ModCandidate) -> String {
    candidate
        .mod_dir
        .as_deref()
        .and_then(Path::file_name)
        .map_or_else(
            || candidate.manifest.mod_id.clone(),
            |n| n.to_string_lossy().into_owned(),
        )
}

/// `FX-E101` warning for a mod installed more than once. It names the folder that is used and
/// the ones to delete.
fn duplicate_mod_diagnostic(copies: &[ModCandidate], used: usize) -> Diagnostic {
    let id = &copies[used].manifest.mod_id;
    let describe = |c: &ModCandidate| format!("'{}' ({})", folder_name(c), c.manifest.version);
    let others: Vec<String> = copies
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != used)
        .map(|(_, c)| describe(c))
        .collect();
    let others = others.join(" and ");
    let used = describe(&copies[used]);
    Diagnostic::new(
        ErrorCode::FxE101,
        Severity::Warning,
        format!("Mod '{id}' is installed more than once: {used} is used, {others} is ignored"),
        vec![id.clone()],
        format!("More than one folder in FableExtMods/ declares mod_id '{id}'. The newest version is loaded."),
        format!("Delete {others} from FableExtMods/."),
    )
}

/// A mod that an error switches off, from [`mods_to_disable`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModToDisable<'a> {
    /// The mod to leave out.
    pub mod_id: String,
    /// The error that names it.
    pub diagnostic: &'a Diagnostic,
    /// For a conflict between two mods (`FX-E209`): the one that stays on.
    pub kept: Option<&'a str>,
}

/// Which mods to leave out of the next check, given the errors of the last one. Callers repeat
/// the check with these mods excluded until the list is empty.
///
/// Every mod an error names is left out, with two exceptions. Content record errors
/// (`FX-E240` to `FX-E242`) drop the record only. For a conflict between two mods (`FX-E209`)
/// the one that loads first stays on. Conflicts wait until no other error is left and are then
/// settled one at a time in load order, so a mod is never left out because of another mod that
/// does not load either.
#[must_use]
pub fn mods_to_disable<'a>(
    diagnostics: &'a [Diagnostic],
    load_order: &[String],
    excluded: &BTreeSet<String>,
) -> Vec<ModToDisable<'a>> {
    let mut out = Vec::new();
    let mut first_conflict: Option<(usize, ModToDisable<'a>)> = None;
    for diagnostic in diagnostics {
        if diagnostic.severity != Severity::Error
            || matches!(
                diagnostic.code,
                ErrorCode::FxE240 | ErrorCode::FxE241 | ErrorCode::FxE242
            )
        {
            continue;
        }
        if diagnostic.code == ErrorCode::FxE209 {
            let mut active: Vec<(usize, &str)> = diagnostic
                .mods
                .iter()
                .filter_map(|id| Some((load_order.iter().position(|l| l == id)?, id.as_str())))
                .collect();
            active.sort_unstable();
            if let [(_, kept), .., (position, later)] = active[..] {
                if first_conflict.as_ref().is_none_or(|(p, _)| position < *p) {
                    let entry = ModToDisable {
                        mod_id: later.to_owned(),
                        diagnostic,
                        kept: Some(kept),
                    };
                    first_conflict = Some((position, entry));
                }
                continue;
            }
        }
        for id in diagnostic.mods.iter().filter(|id| !excluded.contains(*id)) {
            out.push(ModToDisable {
                mod_id: id.clone(),
                diagnostic,
                kept: None,
            });
        }
    }
    if out.is_empty() {
        out.extend(first_conflict.map(|(_, entry)| entry));
    }
    out
}

/// Optional load-order source supplied to [`LoadOrderSolver::solve`].
#[derive(Debug, Clone)]
pub enum LoadOrderInput {
    /// Path to a `fablex_load_order.json` file on disk.
    File(PathBuf),
    /// Raw JSON string contents of `fablex_load_order.json`.
    Json(String),
    /// Pre-parsed [`LoadOrderFile`] (still re-validated).
    Parsed(LoadOrderFile),
}

/// Configuration options for [`LoadOrderSolver::solve`].
#[derive(Debug, Clone, Default)]
pub struct SolveOptions {
    /// Optional explicit MO2/CLI load-order override; when `None`, standalone topological sort runs.
    pub load_order: Option<LoadOrderInput>,
    /// Optional active Fable game build version or Steam BuildID for `game_build_range` (`FX-E103`).
    pub game_build: Option<String>,
    /// Optional runtime RPG domain availability matrix (`FX-E109`); when `None`, all 6 Phase 0 domains are assumed at `0.1.0`.
    pub available_domains: Option<BTreeMap<DomainId, bool>>,
    /// Optional live capability flags (`FX-E111`); when `None`, `required_capabilities` is not
    /// checked (offline `fablex check` without `--capabilities`).
    pub available_capabilities: Option<BTreeSet<String>>,
    /// Mods the runtime has disabled for this session (failed checks, failed plugins, missing
    /// address-library IDs). They are treated as not enabled, without an `FX-E112` error.
    pub excluded_mods: BTreeSet<String>,
}

/// Single resolved active mod in load order (ascending priority).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedMod {
    /// Resolved mod identifier.
    pub mod_id: String,
    /// Effective zero-based ascending priority (later wins LWW).
    pub priority: u64,
    /// Validated manifest.
    pub manifest: ModManifest,
    /// Mod staging directory on disk (if known).
    pub mod_dir: Option<PathBuf>,
    /// Optional real MO2 mod directory path from `fablex_load_order.json`.
    pub real_path: Option<String>,
    /// Optional MO2 display name from `fablex_load_order.json`.
    pub source_mod_name: Option<String>,
}

/// Complete output of [`LoadOrderSolver::solve`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SolvedLoadOrder {
    /// Active mods sorted from lowest to highest load-order priority.
    pub ordered_mods: Vec<ResolvedMod>,
    /// Ordered `mod_id` strings matching `ordered_mods`.
    pub load_order_ids: Vec<String>,
    /// Directed dependency/`load_after` edges `(earlier_mod, later_mod)`.
    pub dependency_edges: Vec<(String, String)>,
    /// All structured diagnostics emitted during manifest, domain, build, and graph resolution.
    pub diagnostics: Vec<Diagnostic>,
}

/// Deterministic load-order solver supporting MO2 priority ordering and standalone
/// topological fallback with lexicographical tie-breaking.
#[derive(Debug, Default, Clone, Copy)]
pub struct LoadOrderSolver;

impl LoadOrderSolver {
    /// Resolves `candidates` under `options`, returning ordered active mods and all diagnostics.
    #[must_use]
    pub fn solve(
        candidates: &[ModCandidate],
        pre_diagnostics: Vec<Diagnostic>,
        options: &SolveOptions,
    ) -> SolvedLoadOrder {
        let mut diagnostics = pre_diagnostics;
        let mut copies: BTreeMap<String, Vec<ModCandidate>> = BTreeMap::new();
        let mut invalid_mod_ids: HashSet<String> = HashSet::new();

        for d in &diagnostics {
            for m in &d.mods {
                invalid_mod_ids.insert(m.clone());
            }
        }

        // 1. Validate uniqueness and revalidate candidate manifests.
        for candidate in candidates {
            let id = &candidate.manifest.mod_id;
            if let Err(reason) = candidate.manifest.validate() {
                invalid_mod_ids.insert(id.clone());
                let mut diag = Diagnostic::new(
                    ErrorCode::FxE101,
                    Severity::Error,
                    format!("Invalid manifest for mod '{id}'"),
                    vec![id.clone()],
                    reason,
                    "Fix the invalid manifest.json fields according to schemas/manifest.schema.json.",
                );
                if let Some(ref p) = candidate.manifest_path {
                    diag = diag.with_location(p.display().to_string());
                }
                diagnostics.push(diag);
                continue;
            }
            copies
                .entry(id.clone())
                .or_default()
                .push(candidate.clone());
        }
        let mut by_id: BTreeMap<String, ModCandidate> = BTreeMap::new();
        for (id, mut copies) in copies {
            let used = newest_copy(&copies);
            if copies.len() > 1 && !options.excluded_mods.contains(&id) {
                diagnostics.push(duplicate_mod_diagnostic(&copies, used));
            }
            by_id.insert(id, copies.swap_remove(used));
        }

        // 2. Parse explicit load order if provided (FX-E112).
        let explicit_lo = match &options.load_order {
            Some(LoadOrderInput::File(path)) => match LoadOrderFile::from_file(path) {
                Ok(lo) => Some(lo),
                Err(diag) => {
                    diagnostics.push(diag);
                    return SolvedLoadOrder {
                        ordered_mods: Vec::new(),
                        load_order_ids: Vec::new(),
                        dependency_edges: Vec::new(),
                        diagnostics,
                    };
                }
            },
            Some(LoadOrderInput::Json(raw)) => match LoadOrderFile::from_json_str(raw, None) {
                Ok(lo) => Some(lo),
                Err(diag) => {
                    diagnostics.push(diag);
                    return SolvedLoadOrder {
                        ordered_mods: Vec::new(),
                        load_order_ids: Vec::new(),
                        dependency_edges: Vec::new(),
                        diagnostics,
                    };
                }
            },
            Some(LoadOrderInput::Parsed(lo)) => {
                if let Err(reason) = lo.validate() {
                    diagnostics.push(Diagnostic::new(
                        ErrorCode::FxE112,
                        Severity::Error,
                        "Invalid fablex_load_order.json payload",
                        Vec::<String>::new(),
                        reason,
                        "Regenerate fablex_load_order.json against schemas/load_order.schema.json.",
                    ));
                    return SolvedLoadOrder {
                        ordered_mods: Vec::new(),
                        load_order_ids: Vec::new(),
                        dependency_edges: Vec::new(),
                        diagnostics,
                    };
                }
                Some(lo.clone())
            }
            None => None,
        };

        // 3. Determine active candidate set.
        let mut active_entries: Vec<(String, Option<&LoadOrderEntry>)> = Vec::new();
        if let Some(ref lo) = explicit_lo {
            let mut enabled: Vec<(usize, &LoadOrderEntry)> = lo
                .mods
                .iter()
                .enumerate()
                .filter(|(_, e)| e.enabled)
                .collect();
            enabled.sort_by_key(|(idx, e)| (e.priority, *idx));
            for (_, entry) in enabled {
                if options.excluded_mods.contains(&entry.mod_id) {
                    continue;
                }
                if by_id.contains_key(&entry.mod_id) {
                    active_entries.push((entry.mod_id.clone(), Some(entry)));
                } else if !invalid_mod_ids.contains(&entry.mod_id) {
                    diagnostics.push(Diagnostic::new(
                        ErrorCode::FxE112,
                        Severity::Error,
                        format!(
                            "Load-order references enabled mod '{}' which is not installed",
                            entry.mod_id
                        ),
                        vec![entry.mod_id.clone()],
                        format!(
                            "fablex_load_order.json lists '{}' as enabled, but no matching staged mod exists.",
                            entry.mod_id
                        ),
                        format!(
                            "Install '{}' or regenerate fablex_load_order.json.",
                            entry.mod_id
                        ),
                    ));
                }
            }
        } else {
            for id in by_id.keys() {
                if !options.excluded_mods.contains(id) {
                    active_entries.push((id.clone(), None));
                }
            }
        }

        let active_set: BTreeSet<String> =
            active_entries.iter().map(|(id, _)| id.clone()).collect();
        let active_versions: HashMap<String, semver::Version> = active_set
            .iter()
            .filter_map(|id| {
                let mf = &by_id[id].manifest;
                parse_strict_semver(&mf.version)
                    .ok()
                    .map(|ver| (id.clone(), ver))
            })
            .collect();

        // Parse optional game_build target once.
        let parsed_build = match &options.game_build {
            Some(raw_build) => match parse_game_build_semver(raw_build) {
                Ok(v) => Some((raw_build.clone(), v)),
                Err(reason) => {
                    diagnostics.push(Diagnostic::new(
                        ErrorCode::FxE103,
                        Severity::Error,
                        format!("Invalid --game-build version '{raw_build}'"),
                        Vec::<String>::new(),
                        reason,
                        "Provide a valid game build version such as '1.0.0' or Steam BuildID.",
                    ));
                    None
                }
            },
            None => None,
        };

        // 4. Per-mod ABI (FX-E108), game build (FX-E103), domain availability (FX-E109),
        //    and dependency version checks (FX-E102).
        for id in &active_set {
            let candidate = &by_id[id];
            let mf = &candidate.manifest;
            let loc = candidate
                .manifest_path
                .as_ref()
                .map(|p| p.display().to_string());

            if mf.has_native_plugins() {
                let abi_diag = match mf.parsed_abi_version() {
                    None => Some((
                        format!("Native mod '{id}' is missing required abi_version"),
                        format!(
                            "Mod '{id}' ships native plugin DLLs but declares no abi_version (host supports {}.{}..={}.{}).",
                            fablex_abi::FABLEX_ABI_MIN_MAJOR,
                            fablex_abi::FABLEX_ABI_MIN_MINOR,
                            fablex_abi::FABLEX_ABI_MAJOR,
                            fablex_abi::FABLEX_ABI_MINOR
                        ),
                        format!(
                            "Update mod '{id}' to declare abi_version \"{}.{}\".",
                            fablex_abi::FABLEX_ABI_MAJOR,
                            fablex_abi::FABLEX_ABI_MINOR
                        ),
                    )),
                    Some(Ok(abi)) => match abi.compatibility_with_host() {
                        fablex_abi::AbiCompatibility::Compatible => None,
                        fablex_abi::AbiCompatibility::PluginTooOld => Some((
                            format!("Native mod '{id}' targets an older FableExt ABI version '{abi}'"),
                            format!(
                                "Host FableExt C ABI supports {}.{}..={}.{}, and mod '{id}' targets older ABI '{abi}'.",
                                fablex_abi::FABLEX_ABI_MIN_MAJOR,
                                fablex_abi::FABLEX_ABI_MIN_MINOR,
                                fablex_abi::FABLEX_ABI_MAJOR,
                                fablex_abi::FABLEX_ABI_MINOR
                            ),
                            format!(
                                "Update mod '{id}' for FableExt ABI {}.{}..={}.{}.",
                                fablex_abi::FABLEX_ABI_MIN_MAJOR,
                                fablex_abi::FABLEX_ABI_MIN_MINOR,
                                fablex_abi::FABLEX_ABI_MAJOR,
                                fablex_abi::FABLEX_ABI_MINOR
                            ),
                        )),
                        fablex_abi::AbiCompatibility::HostTooOld => Some((
                            format!("Native mod '{id}' targets a newer FableExt ABI version '{abi}'"),
                            format!(
                                "Host FableExt C ABI supports {}.{}..={}.{}, which is older than mod target '{abi}'.",
                                fablex_abi::FABLEX_ABI_MIN_MAJOR,
                                fablex_abi::FABLEX_ABI_MIN_MINOR,
                                fablex_abi::FABLEX_ABI_MAJOR,
                                fablex_abi::FABLEX_ABI_MINOR
                            ),
                            format!(
                                "Update FableExt to a release supporting ABI '{abi}'."
                            ),
                        )),
                    },
                    Some(Err(_)) => None,
                };
                if let Some((what, why, how_to_fix)) = abi_diag {
                    let mut diag = Diagnostic::new(
                        ErrorCode::FxE108,
                        Severity::Error,
                        what,
                        vec![id.clone()],
                        why,
                        how_to_fix,
                    );
                    if let Some(ref l) = loc {
                        diag = diag.with_location(l.clone());
                    }
                    diagnostics.push(diag);
                }
            }

            if let (Some(ref range_str), Some((raw_build, build_ver))) =
                (&mf.game_build_range, &parsed_build)
            {
                if let Ok(req) = parse_semver_req("game_build_range", range_str) {
                    if !req.matches(build_ver) {
                        let mut diag = Diagnostic::new(
                            ErrorCode::FxE103,
                            Severity::Error,
                            format!(
                                "Mod '{id}' is incompatible with game build '{raw_build}'"
                            ),
                            vec![id.clone()],
                            format!(
                                "Mod '{id}' requires game_build_range '{range_str}', but active build is '{raw_build}'."
                            ),
                            format!(
                                "Update '{id}' for game build '{raw_build}' or adjust game_build_range if verified compatible."
                            ),
                        );
                        if let Some(ref l) = loc {
                            diag = diag.with_location(l.clone());
                        }
                        diagnostics.push(diag);
                    }
                }
            }

            let phase0_ver = semver::Version::new(
                PHASE0_DOMAIN_VERSION.0,
                PHASE0_DOMAIN_VERSION.1,
                PHASE0_DOMAIN_VERSION.2,
            );
            for (domain, req_str) in &mf.required_domains {
                let available = options
                    .available_domains
                    .as_ref()
                    .is_none_or(|m| m.get(domain).copied().unwrap_or(false));
                let version_ok = parse_semver_req("required_domains", req_str)
                    .is_ok_and(|req| req.matches(&phase0_ver));
                if !available || !version_ok {
                    let why = if !available {
                        format!(
                            "Mod '{id}' requires domain '{domain}' ({req_str}), which is unavailable or degraded on the active game build."
                        )
                    } else {
                        format!(
                            "Mod '{id}' requires domain '{domain}' matching '{req_str}', but active runtime exposes {phase0_ver}."
                        )
                    };
                    let mut diag = Diagnostic::new(
                        ErrorCode::FxE109,
                        Severity::Error,
                        format!("Required RPG domain '{domain}' unavailable for mod '{id}'"),
                        vec![id.clone()],
                        why,
                        format!(
                            "Disable '{id}' until the '{domain}' adapter is restored or update '{id}'."
                        ),
                    );
                    if let Some(ref l) = loc {
                        diag = diag.with_location(l.clone());
                    }
                    diagnostics.push(diag);
                }
            }

            // Required capability flags (FX-E111).
            if let Some(ref caps) = options.available_capabilities {
                for cap in &mf.required_capabilities {
                    if !caps.contains(cap) {
                        let mut diag = Diagnostic::new(
                            ErrorCode::FxE111,
                            Severity::Error,
                            format!("Required capability '{cap}' is absent for mod '{id}'"),
                            vec![id.clone()],
                            format!(
                                "Mod '{id}' lists '{cap}' in required_capabilities, but this game build does not provide it yet."
                            ),
                            format!(
                                "Wait for a FableExt update that provides '{cap}', or update '{id}' to check fablex.has(\"{cap}\") at runtime instead."
                            ),
                        );
                        if let Some(ref l) = loc {
                            diag = diag.with_location(l.clone());
                        }
                        diagnostics.push(diag);
                    }
                }
            }

            // Required interfaces (FX-E110): the provider must be active and declare the
            // interface in `provides` at a version matching the requirement.
            for (full, req_str) in &mf.requires_interfaces {
                let Ok((provider, short)) = split_interface_name(full) else {
                    continue;
                };
                let offered = active_set
                    .contains(provider)
                    .then(|| by_id[provider].manifest.provides.get(short))
                    .flatten();
                let problem = match offered {
                    None if !active_set.contains(provider) => Some(format!(
                        "Interface '{full}' comes from mod '{provider}', which {}.",
                        if by_id.contains_key(provider) {
                            "is installed, but is switched off or cannot load"
                        } else {
                            "is not installed"
                        }
                    )),
                    None => Some(format!(
                        "Mod '{provider}' is enabled but does not declare '{short}' in its manifest's provides."
                    )),
                    Some(ver_str) => match (
                        parse_semver_req("requires_interfaces", req_str),
                        parse_strict_semver(ver_str),
                    ) {
                        (Ok(req), Ok(ver)) if !req.matches(&ver) => Some(format!(
                            "Mod '{provider}' provides '{short}' {ver}, which does not satisfy '{req_str}'."
                        )),
                        _ => None,
                    },
                };
                if let Some(why) = problem {
                    let mut diag = Diagnostic::new(
                        ErrorCode::FxE110,
                        Severity::Error,
                        format!("Mod '{id}' needs interface '{full}' ({req_str})"),
                        vec![id.clone()],
                        why,
                        format!(
                            "Install or update '{provider}' so it provides '{short}' matching '{req_str}', or move '{full}' out of requires_interfaces and treat it as optional with fablex.interop.get."
                        ),
                    );
                    if let Some(ref l) = loc {
                        diag = diag.with_location(l.clone());
                    }
                    diagnostics.push(diag);
                }
            }

            // Required dependencies (FX-E102)
            for (dep_id, req_str) in &mf.dependencies {
                match active_versions.get(dep_id) {
                    None => {
                        let mut diag = Diagnostic::new(
                            ErrorCode::FxE102,
                            Severity::Error,
                            format!(
                                "Mod '{id}' is missing required dependency '{dep_id}' ({req_str})"
                            ),
                            vec![id.clone()],
                            if by_id.contains_key(dep_id) {
                                format!(
                                    "Required dependency '{dep_id}' is installed, but it is switched off or cannot load."
                                )
                            } else {
                                format!("Required dependency '{dep_id}' is not installed.")
                            },
                            if by_id.contains_key(dep_id) {
                                format!("Switch '{dep_id}' on, or fix the problem reported for it.")
                            } else {
                                format!("Install '{dep_id}' satisfying '{req_str}'.")
                            },
                        );
                        if let Some(ref l) = loc {
                            diag = diag.with_location(l.clone());
                        }
                        diagnostics.push(diag);
                    }
                    Some(dep_ver) => {
                        if let Ok(req) = parse_semver_req("dependencies", req_str) {
                            if !req.matches(dep_ver) {
                                let mut diag = Diagnostic::new(
                                    ErrorCode::FxE102,
                                    Severity::Error,
                                    format!(
                                        "Mod '{id}' requires '{dep_id}' {req_str}, found {dep_ver}"
                                    ),
                                    // Only the mod that asks. Naming the library too would switch
                                    // it off, and every other mod that uses it.
                                    vec![id.clone()],
                                    format!(
                                        "Installed version {dep_ver} of '{dep_id}' does not satisfy requirement '{req_str}'."
                                    ),
                                    format!(
                                        "Update '{dep_id}' to a version matching '{req_str}'."
                                    ),
                                );
                                if let Some(ref l) = loc {
                                    diag = diag.with_location(l.clone());
                                }
                                diagnostics.push(diag);
                            }
                        }
                    }
                }
            }

            // Optional dependencies: SemVer-checked only when installed & active.
            for (opt_id, req_str) in &mf.optional_dependencies {
                if let Some(opt_ver) = active_versions.get(opt_id) {
                    if let Ok(req) = parse_semver_req("optional_dependencies", req_str) {
                        if !req.matches(opt_ver) {
                            let mut diag = Diagnostic::new(
                                ErrorCode::FxE102,
                                Severity::Error,
                                format!(
                                    "Mod '{id}' has incompatible optional dependency '{opt_id}' (requires {req_str}, found {opt_ver})"
                                ),
                                vec![id.clone()],
                                format!(
                                    "Optional dependency '{opt_id}' is active at version {opt_ver}, violating '{req_str}'."
                                ),
                                format!(
                                    "Update '{opt_id}' to satisfy '{req_str}' or disable it."
                                ),
                            );
                            if let Some(ref l) = loc {
                                diag = diag.with_location(l.clone());
                            }
                            diagnostics.push(diag);
                        }
                    }
                }
            }

            // Declared incompatibilities (`conflicts`): FX-E209 when a matching version is active,
            // so only the later of the two is switched off (see `mods_to_disable`).
            for (conflict_id, req_str) in &mf.conflicts {
                if let Some(other_ver) = active_versions.get(conflict_id) {
                    if let Ok(req) = parse_semver_req("conflicts", req_str) {
                        if req.matches(other_ver) {
                            let mut diag = Diagnostic::new(
                                ErrorCode::FxE209,
                                Severity::Error,
                                format!("Mods '{id}' and '{conflict_id}' cannot be used together"),
                                vec![id.clone(), conflict_id.clone()],
                                format!(
                                    "Mod '{id}' says it does not work with '{conflict_id}' ({req_str}), and version {other_ver} is installed. The one that loads first stays on."
                                ),
                                format!(
                                    "Choose one: switch '{id}' or '{conflict_id}' off, or install a version of '{conflict_id}' outside '{req_str}'."
                                ),
                            );
                            if let Some(ref l) = loc {
                                diag = diag.with_location(l.clone());
                            }
                            diagnostics.push(diag);
                        }
                    }
                }
            }
        }

        // 5. Build directed ordering constraint graph: `earlier -> later`.
        let mut adj: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut in_degree: BTreeMap<String, usize> = BTreeMap::new();
        for id in &active_set {
            adj.insert(id.clone(), BTreeSet::new());
            in_degree.insert(id.clone(), 0);
        }

        let mut dependency_edges: Vec<(String, String)> = Vec::new();
        for id in &active_set {
            let mf = &by_id[id].manifest;
            let mut predecessors: BTreeSet<&str> = BTreeSet::new();
            for dep in mf.dependencies.keys() {
                if active_set.contains(dep) {
                    predecessors.insert(dep.as_str());
                }
            }
            for opt in mf.optional_dependencies.keys() {
                if active_set.contains(opt) {
                    predecessors.insert(opt.as_str());
                }
            }
            for after in &mf.load_after {
                if active_set.contains(after) {
                    predecessors.insert(after.as_str());
                }
            }
            // A provider loads before the mods that require its interfaces, so the
            // interface is registered by the time they call `fablex.interop.get`.
            for full in mf.requires_interfaces.keys() {
                if let Ok((provider, _)) = split_interface_name(full) {
                    if provider != id && active_set.contains(provider) {
                        predecessors.insert(provider);
                    }
                }
            }

            for pred in predecessors {
                if let Some(targets) = adj.get_mut(pred) {
                    if targets.insert(id.clone()) {
                        if let Some(deg) = in_degree.get_mut(id) {
                            *deg += 1;
                        }
                        dependency_edges.push((pred.to_owned(), id.clone()));
                    }
                }
            }

            // `load_before`: this mod (`id`) should load earlier than each active target.
            for before in &mf.load_before {
                if active_set.contains(before) {
                    if let Some(targets) = adj.get_mut(id) {
                        if targets.insert(before.clone()) {
                            if let Some(deg) = in_degree.get_mut(before) {
                                *deg += 1;
                            }
                            dependency_edges.push((id.clone(), before.clone()));
                        }
                    }
                }
            }
        }

        // 6. Detect cycles across the constraint graph (FX-E104) in both MO2 and standalone modes.
        let cycle_groups = find_cycle_sccs(&adj);
        for scc in &cycle_groups {
            let joined = scc.join(" -> ");
            diagnostics.push(Diagnostic::new(
                ErrorCode::FxE104,
                Severity::Error,
                format!("Dependency/load_after/load_before cycle detected involving: {joined}"),
                scc.clone(),
                format!(
                    "Mods [{}] form a circular dependency, load_after, or load_before loop.",
                    scc.join(", ")
                ),
                "Break the cycle by removing one dependency, load_after, or load_before constraint in manifest.json.",
            ));
        }

        // 7. Resolve final ordered mod list.
        let ordered_mods: Vec<ResolvedMod> = if explicit_lo.is_some() {
            active_entries
                .into_iter()
                .enumerate()
                .map(|(idx, (id, entry_opt))| {
                    let cand = &by_id[&id];
                    let entry = entry_opt.expect("explicit load order entry must be present");
                    ResolvedMod {
                        mod_id: id,
                        priority: entry.priority,
                        manifest: cand.manifest.clone(),
                        mod_dir: cand.mod_dir.clone(),
                        real_path: entry.real_path.clone(),
                        source_mod_name: entry.source_mod_name.clone(),
                    }
                    .with_fallback_idx(idx as u64)
                })
                .collect()
        } else {
            // Standalone deterministic Kahn topological sort with lexicographical BTreeSet tie-breaking.
            let mut ready: BTreeSet<String> = in_degree
                .iter()
                .filter_map(|(id, &deg)| (deg == 0).then_some(id.clone()))
                .collect();
            let mut topo_ids: Vec<String> = Vec::with_capacity(active_set.len());

            while let Some(next_id) = ready.pop_first() {
                topo_ids.push(next_id.clone());
                if let Some(neighbors) = adj.get(&next_id) {
                    for neigh in neighbors {
                        if let Some(deg) = in_degree.get_mut(neigh) {
                            *deg = deg.saturating_sub(1);
                            if *deg == 0 {
                                ready.insert(neigh.clone());
                            }
                        }
                    }
                }
            }

            // If a cycle left unvisited nodes, append remaining mods deterministically after
            // acyclic prefixes so downstream checks can still surface diagnostics cleanly.
            if topo_ids.len() < active_set.len() {
                let visited: HashSet<String> = topo_ids.iter().cloned().collect();
                for id in &active_set {
                    if !visited.contains(id.as_str()) {
                        topo_ids.push(id.clone());
                    }
                }
            }

            topo_ids
                .into_iter()
                .enumerate()
                .map(|(idx, id)| {
                    let cand = &by_id[&id];
                    ResolvedMod {
                        mod_id: id,
                        priority: idx as u64,
                        manifest: cand.manifest.clone(),
                        mod_dir: cand.mod_dir.clone(),
                        real_path: None,
                        source_mod_name: None,
                    }
                })
                .collect()
        };

        let load_order_ids = ordered_mods.iter().map(|m| m.mod_id.clone()).collect();
        SolvedLoadOrder {
            ordered_mods,
            load_order_ids,
            dependency_edges,
            diagnostics,
        }
    }
}

impl ResolvedMod {
    const fn with_fallback_idx(self, _idx: u64) -> Self {
        self
    }
}

/// Parses a game build string (`"1.2.0"`, `"1.2.3.4"`, `"15849201"`) into a [`semver::Version`].
pub fn parse_game_build_semver(raw: &str) -> Result<semver::Version, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("game build version string must not be empty".to_owned());
    }
    if let Ok(v) = semver::Version::parse(trimmed) {
        return Ok(v);
    }
    if trimmed.bytes().all(|b| b.is_ascii_digit()) {
        let build_num = trimmed
            .parse::<u64>()
            .map_err(|e| format!("invalid numeric game build '{trimmed}': {e}"))?;
        return Ok(semver::Version::new(build_num, 0, 0));
    }
    let (core, pre_suffix) = match trimmed.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (trimmed, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() == 4 && parts.iter().all(|p| p.bytes().all(|b| b.is_ascii_digit())) {
        let rebuilt = match pre_suffix {
            Some(pre) => format!("{}.{}.{}-{pre}", parts[0], parts[1], parts[2]),
            None => format!("{}.{}.{}", parts[0], parts[1], parts[2]),
        };
        return semver::Version::parse(&rebuilt)
            .map_err(|e| format!("invalid 4-part game build '{trimmed}': {e}"));
    }
    Err(format!(
        "game build '{trimmed}' is neither a SemVer version nor a Steam BuildID"
    ))
}

/// Finds all strongly connected components representing cycles (size >= 2 or self-loop)
/// using iterative Tarjan's SCC algorithm, returning sorted member `mod_id` lists.
fn find_cycle_sccs(adj: &BTreeMap<String, BTreeSet<String>>) -> Vec<Vec<String>> {
    struct TarjanState<'a> {
        adj: &'a BTreeMap<String, BTreeSet<String>>,
        index: usize,
        indices: HashMap<&'a str, usize>,
        lowlink: HashMap<&'a str, usize>,
        stack: Vec<&'a str>,
        on_stack: HashSet<&'a str>,
        cycles: Vec<Vec<String>>,
    }

    fn strongconnect<'a>(v: &'a str, st: &mut TarjanState<'a>) {
        let v_idx = st.index;
        st.indices.insert(v, v_idx);
        st.lowlink.insert(v, v_idx);
        st.index += 1;
        st.stack.push(v);
        st.on_stack.insert(v);

        if let Some(neighbors) = st.adj.get(v) {
            for w in neighbors {
                let w_str = w.as_str();
                if !st.indices.contains_key(w_str) {
                    strongconnect(w_str, st);
                    let w_low = st.lowlink[w_str];
                    let v_low = st.lowlink[v];
                    if w_low < v_low {
                        st.lowlink.insert(v, w_low);
                    }
                } else if st.on_stack.contains(w_str) {
                    let w_idx = st.indices[w_str];
                    let v_low = st.lowlink[v];
                    if w_idx < v_low {
                        st.lowlink.insert(v, w_idx);
                    }
                }
            }
        }

        if st.lowlink[v] == st.indices[v] {
            let mut scc = Vec::new();
            while let Some(w) = st.stack.pop() {
                st.on_stack.remove(w);
                scc.push(w.to_owned());
                if w == v {
                    break;
                }
            }
            let has_self_loop = scc.len() == 1
                && st
                    .adj
                    .get(scc[0].as_str())
                    .is_some_and(|n| n.contains(scc[0].as_str()));
            if scc.len() >= 2 || has_self_loop {
                scc.sort();
                st.cycles.push(scc);
            }
        }
    }

    let mut state = TarjanState {
        adj,
        index: 0,
        indices: HashMap::new(),
        lowlink: HashMap::new(),
        stack: Vec::new(),
        on_stack: HashSet::new(),
        cycles: Vec::new(),
    };

    for node in adj.keys() {
        if !state.indices.contains_key(node.as_str()) {
            strongconnect(node.as_str(), &mut state);
        }
    }

    state.cycles.sort();
    state.cycles
}

/// Returns the first subfolder (up to two levels down) of `dir` that has a `manifest.json`.
fn nested_manifest_dir(dir: &Path, owners: &mut DiscoveredOwners) -> Option<PathBuf> {
    fn subdirs(dir: &Path, owners: &mut DiscoveredOwners) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        let Ok(entries) = fs::read_dir(dir) else {
            owners.complete = false;
            return dirs;
        };
        for entry in entries {
            match entry
                .map(|e| e.path())
                .and_then(|path| fs::metadata(&path).map(|meta| (path, meta)))
            {
                Ok((path, meta)) if meta.is_dir() => dirs.push(path),
                Ok(_) => {}
                Err(_) => owners.complete = false,
            }
        }
        dirs.sort();
        dirs
    }

    let children = subdirs(dir, owners);
    for sub in &children {
        if owners.has_manifest(&sub.join("manifest.json")) {
            return Some(sub.clone());
        }
    }
    for sub in &children {
        if let Some(found) = subdirs(sub, owners)
            .into_iter()
            .find(|p| owners.has_manifest(&p.join("manifest.json")))
        {
            return Some(found);
        }
    }
    None
}

/// Generates `count` deterministic topological load-order permutations of `resolved` that
/// respect every `dependencies`, `optional_dependencies`, `load_after`, and
/// `requires_interfaces` constraint (`F-78`).
///
/// Permutation `0` uses ascending alphabetical tie-breaking; when `count >= 2`, permutation `1`
/// uses descending tie-breaking so every unconstrained pair is guaranteed to flip immediately;
/// subsequent permutations pick uniformly from the currently ready set using SplitMix64 seeded
/// from `(seed, permutation_index)`.
#[must_use]
pub fn generate_valid_load_orders(
    resolved: &[ResolvedMod],
    count: usize,
    seed: u64,
) -> Vec<Vec<ResolvedMod>> {
    if count == 0 || resolved.is_empty() {
        return Vec::new();
    }

    let by_id: BTreeMap<&str, &ResolvedMod> =
        resolved.iter().map(|m| (m.mod_id.as_str(), m)).collect();
    let active_set: BTreeSet<&str> = by_id.keys().copied().collect();

    let mut adj: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut base_in_degree: BTreeMap<&str, usize> = BTreeMap::new();
    for &id in &active_set {
        adj.insert(id, BTreeSet::new());
        base_in_degree.insert(id, 0);
    }

    for &id in &active_set {
        let mf = &by_id[id].manifest;
        let mut predecessors: BTreeSet<&str> = BTreeSet::new();
        for dep in mf.dependencies.keys() {
            if active_set.contains(dep.as_str()) && dep.as_str() != id {
                predecessors.insert(dep.as_str());
            }
        }
        for opt in mf.optional_dependencies.keys() {
            if active_set.contains(opt.as_str()) && opt.as_str() != id {
                predecessors.insert(opt.as_str());
            }
        }
        for after in &mf.load_after {
            if active_set.contains(after.as_str()) && after.as_str() != id {
                predecessors.insert(after.as_str());
            }
        }
        for full in mf.requires_interfaces.keys() {
            if let Ok((provider, _)) = split_interface_name(full) {
                if provider != id && active_set.contains(provider) {
                    predecessors.insert(provider);
                }
            }
        }
        for pred in predecessors {
            if let Some(targets) = adj.get_mut(pred) {
                if targets.insert(id) {
                    if let Some(deg) = base_in_degree.get_mut(id) {
                        *deg += 1;
                    }
                }
            }
        }
    }

    let mut out = Vec::with_capacity(count);
    for perm_idx in 0..count {
        let mut in_deg = base_in_degree.clone();
        let mut ready: Vec<&str> = in_deg
            .iter()
            .filter_map(|(&id, &d)| (d == 0).then_some(id))
            .collect();
        ready.sort_unstable();

        // Seeded SplitMix64 state for randomized Kahn selection.
        let mut rng_state = seed
            .wrapping_add((perm_idx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
            ^ 0xD1B5_4A32_D192_ED03;
        let mut next_u64 = || {
            rng_state = rng_state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = rng_state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };

        let mut order: Vec<ResolvedMod> = Vec::with_capacity(resolved.len());
        while !ready.is_empty() {
            let pick_idx = match perm_idx {
                0 => 0,
                1 => ready.len() - 1,
                _ => (next_u64() as usize) % ready.len(),
            };
            let id = ready.remove(pick_idx);
            let mut cloned = (*by_id[id]).clone();
            cloned.priority = order.len() as u64;
            order.push(cloned);

            if let Some(neighbors) = adj.get(id) {
                for &next in neighbors {
                    if let Some(deg) = in_deg.get_mut(next) {
                        *deg = deg.saturating_sub(1);
                        if *deg == 0 {
                            let pos = ready.binary_search(&next).unwrap_or_else(|i| i);
                            ready.insert(pos, next);
                        }
                    }
                }
            }
        }
        // Fallback if input somehow contained a cycle: append remaining in original order.
        if order.len() < resolved.len() {
            let seen: BTreeSet<String> = order.iter().map(|m| m.mod_id.clone()).collect();
            for m in resolved {
                if !seen.contains(&m.mod_id) {
                    let mut cloned = m.clone();
                    cloned.priority = order.len() as u64;
                    order.push(cloned);
                }
            }
        }
        out.push(order);
    }
    out
}

#[cfg(all(test, unix))]
mod manifest_link_tests {
    use super::*;

    #[test]
    fn dangling_manifest_link_defers_cleanup_until_its_target_is_readable() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("linked");
        fs::create_dir(&folder).unwrap();
        let target = root.path().join("target.json");
        std::os::unix::fs::symlink(&target, folder.join("manifest.json")).unwrap();
        let options = crate::manifest::ManifestParseOptions::strict();
        let mut missing = DiscoveredOwners::default();
        discover_with_owners(root.path(), &options, &mut missing).unwrap();
        assert!(!missing.complete);
        assert!(missing.ids.is_empty());

        fs::write(&target, r#"{"schema_version":1,"mod_id":"linked","name":"linked","version":"1.0.0","author":"Test"}"#).unwrap();
        let mut restored = DiscoveredOwners::default();
        let result = discover_with_owners(root.path(), &options, &mut restored).unwrap();
        assert!(restored.complete);
        assert!(restored.ids.contains("linked"));
        assert_eq!(result.candidates.len(), 1);
    }
}
