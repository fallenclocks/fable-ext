//! Installing, removing, switching and listing mods in `FableExtMods/`.
//!
//! One implementation for everything outside the game that manages mods: the `fablex install`,
//! `uninstall` and `mods` commands ([`crate::commands::manage`]) and mod managers built on this
//! crate. The on/off list is `_config/disabled_mods.toml`, the same
//! file the in-game settings menu (F10) writes, so there is a single list.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use fablex_bxml::check_mods_dir;
use fablex_scene::diagnostics::SwitchedOff;
use fablex_scene::plugin_crashes::{PluginCrashes, PLUGIN_CRASHES_CODE};
use fablex_scene::solver::mods_to_disable;
use fablex_scene::{
    discover_mods_dir_with_options, Diagnostic, LoadOrderEntry, LoadOrderFile, LoadOrderGenerator,
    ManifestParseOptions, ModManifest, ModTrustLevel, SceneCheckOptions, Severity,
};
use fablex_sdk::validate_mod_id;
use serde::{Deserialize, Serialize};
use zip::ZipArchive;

use crate::commands::bisect::{load_disabled_mods, save_disabled_mods, write_atomic};
use crate::commands::check::collect_files_sorted;
use crate::commands::manage::{save_load_order, utc_rfc3339_now, LOAD_ORDER_FILE_NAME};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Marker written into every mod folder this installer creates, so callers can tell its own
/// installs from folders a player copied by hand or a mod manager deployed.
pub const INSTALL_MARKER_FILE: &str = ".fablex-install.json";

/// Maximum uncompressed bytes extracted from a single file inside a mod ZIP (`512 MiB`).
const MAX_INSTALL_FILE_BYTES: u64 = 512 * 1024 * 1024;
/// Maximum total uncompressed bytes of one install (`16 GiB`).
const MAX_INSTALL_TOTAL_BYTES: u64 = 16 * 1024 * 1024 * 1024;
/// An archive entry above [`RATIO_CHECK_FROM_BYTES`] may unpack to at most this many times its
/// packed size.
const MAX_COMPRESSION_RATIO: u64 = 200;
/// Smaller entries skip the ratio check: a short run of zeros packs far better than that.
const RATIO_CHECK_FROM_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum total files extracted from a single mod archive.
const MAX_INSTALL_FILE_COUNT: usize = 32_768;
/// Abandoned staging folders older than this are removed before the next install.
const STALE_STAGING_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// Contents of [`INSTALL_MARKER_FILE`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallMarker {
    /// Format version (`1`).
    pub schema_version: u32,
    /// Installed `mod_id`.
    pub mod_id: String,
    /// File or folder name the mod was installed from.
    pub source_name: String,
    /// UTC time of the install (RFC 3339).
    pub installed_at: String,
    /// FableExt version that installed it.
    pub fablex_version: String,
}

/// Reads the install marker in `mod_dir`; `None` when absent or unreadable.
#[must_use]
pub fn read_install_marker(mod_dir: &Path) -> Option<InstallMarker> {
    let raw = fs::read_to_string(mod_dir.join(INSTALL_MARKER_FILE)).ok()?;
    serde_json::from_str(&raw).ok()
}

/// How a replaced or removed mod folder leaves the mods folder. The CLI deletes it; a desktop
/// mod manager may move it to the Recycle Bin.
pub type DisposeFolder<'a> = &'a dyn Fn(&Path) -> Result<(), String>;

/// Deletes a folder permanently.
pub fn delete_folder(path: &Path) -> Result<(), String> {
    fs::remove_dir_all(path).map_err(|e| format!("failed removing '{}': {e}", path.display()))
}

/// The installed copy an install would replace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingInstall {
    /// Its version, when its manifest can be read.
    pub version: Option<String>,
    /// `true` when this installer created the folder ([`INSTALL_MARKER_FILE`]).
    pub managed: bool,
}

/// One mod an [`InstallPlan`] will install.
#[derive(Debug, Clone)]
pub struct PlannedMod {
    /// Validated manifest.
    pub manifest: ModManifest,
    /// `true` when the mod declares native plugins or ships files under `plugins/`.
    pub has_native_files: bool,
    /// Installed copy this would replace.
    pub existing: Option<ExistingInstall>,
    /// Files to install.
    pub file_count: usize,
    /// Final folder, `<mods_dir>/<mod_id>`.
    pub destination: PathBuf,
    files: Vec<(String, FileSource)>,
}

/// A mod archive or folder that passed the safety checks. Nothing has been written yet.
#[derive(Debug)]
pub struct InstallPlan {
    mods_dir: PathBuf,
    source: PathBuf,
    mods: Vec<PlannedMod>,
    archive: Option<ZipArchive<File>>,
}

/// An [`InstallPlan`] unpacked beside the installed mods, ready to check and commit.
///
/// The staging folders start with `.`, so neither the game nor `fablex check` sees them.
/// Dropping this without [`StagedInstall::commit`] deletes them.
#[derive(Debug)]
pub struct StagedInstall {
    mods_dir: PathBuf,
    source: PathBuf,
    mods: Vec<PlannedMod>,
    staged: Vec<PathBuf>,
}

fn is_reserved_entry_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with('_')
        || lower.starts_with('.')
        || fablex_scene::solver::is_license_folder(&lower)
        || lower == "fallback-winhttp"
        || lower == "fomod"
        || lower == "version.dll"
        || lower == "winhttp.dll"
}

fn is_windows_reserved_segment(seg: &str) -> bool {
    let stem = seg.split('.').next().unwrap_or(seg).to_ascii_lowercase();
    matches!(
        stem.as_str(),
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

fn normalize_and_validate_rel(raw: &str) -> Result<String, String> {
    if raw.contains('\0') {
        return Err(format!("path contains NUL byte: '{raw}'"));
    }
    let norm = raw.replace('\\', "/");
    let trimmed = norm.trim_start_matches('/');
    if trimmed.is_empty() {
        return Err("empty archive path".to_owned());
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(format!(
            "archive path contains Windows drive letter: '{raw}'"
        ));
    }
    let mut clean = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(format!("unsafe archive path segment in '{raw}'"));
        }
        // `name:stream` would write a hidden NTFS alternate data stream.
        if seg
            .chars()
            .any(|c| c.is_control() || matches!(c, ':' | '<' | '>' | '"' | '|' | '?' | '*'))
        {
            return Err(format!(
                "archive path contains a character Windows does not allow in file names: '{raw}'"
            ));
        }
        if seg.ends_with(' ') || seg.ends_with('.') {
            return Err(format!(
                "archive path segment ends with trailing space or dot: '{raw}'"
            ));
        }
        if is_windows_reserved_segment(seg) {
            return Err(format!(
                "Windows reserved filename in archive path: '{raw}'"
            ));
        }
        clean.push(seg);
    }
    Ok(clean.join("/"))
}

fn is_proxy_or_framework_path(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    if lower == "version.dll"
        || lower == "winhttp.dll"
        || lower.starts_with("fallback-winhttp/")
        || lower.starts_with("_bin/")
        || lower.starts_with("_config/")
        || lower.starts_with("_runtime/")
        || lower.starts_with("_saves/")
    {
        return true;
    }
    if let Some(rest) = lower.strip_prefix("fableextmods/") {
        return rest.starts_with("_bin/")
            || rest.starts_with("_config/")
            || rest.starts_with("_runtime/")
            || rest.starts_with("_saves/");
    }
    false
}

fn unique_temp_dir(parent: &Path, label: &str) -> Result<PathBuf, String> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".fablex-{label}-{pid}-{ts}-{seq}"));
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(format!(
                    "failed to create staging dir '{}': {e}",
                    candidate.display()
                ))
            }
        }
    }
    Err(format!(
        "failed to allocate unique staging dir in '{}'",
        parent.display()
    ))
}

#[derive(Debug, Clone)]
enum FileSource {
    Disk(PathBuf),
    ZipEntry(usize),
}

#[derive(Debug, Clone)]
struct StagedEntry {
    rel: String,
    source: FileSource,
}

pub(crate) fn validate_installable_mod_id(mod_id: &str) -> Result<(), String> {
    if is_reserved_entry_name(mod_id) || is_windows_reserved_segment(mod_id) {
        return Err(format!("refusing reserved mod identifier '{mod_id}'"));
    }
    validate_mod_id(mod_id).map_err(|e| format!("invalid mod_id '{mod_id}': {e}"))
}

fn unwrap_single_wrapper(entries: &[StagedEntry]) -> Vec<StagedEntry> {
    let mut top: BTreeSet<&str> = BTreeSet::new();
    for e in entries {
        if let Some(first) = e.rel.split('/').next() {
            top.insert(first);
        }
    }
    if top.len() == 1 {
        let only = *top.iter().next().unwrap();
        let low = only.to_ascii_lowercase();
        let has_direct_manifest = entries
            .iter()
            .any(|e| e.rel.eq_ignore_ascii_case(&format!("{only}/manifest.json")));
        if low != "fableextmods"
            && !low.starts_with('_')
            && !has_direct_manifest
            && entries.iter().all(|e| e.rel.contains('/'))
        {
            let prefix = format!("{only}/");
            return entries
                .iter()
                .filter_map(|e| {
                    e.rel.strip_prefix(&prefix).map(|rest| StagedEntry {
                        rel: rest.to_owned(),
                        source: e.source.clone(),
                    })
                })
                .collect();
        }
    }
    entries.to_vec()
}

pub(crate) fn scan_installed_manifests(mods_dir: &Path) -> BTreeMap<String, ModManifest> {
    let mut out = BTreeMap::new();
    let Ok(entries) = fs::read_dir(mods_dir) else {
        return out;
    };
    for ent in entries.flatten() {
        let path = ent.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if is_reserved_entry_name(name) {
            continue;
        }
        let mf_path = path.join("manifest.json");
        if !mf_path.is_file() {
            continue;
        }
        if let Ok(mf) = ModManifest::from_file(&mf_path, Some(name)) {
            out.insert(mf.mod_id.clone(), mf);
        }
    }
    out
}

pub(crate) fn find_enabled_dependents(
    mods_dir: &Path,
    target_mod_id: &str,
    disabled: &BTreeSet<String>,
) -> Vec<String> {
    let mut deps = Vec::new();
    for (mod_id, mf) in scan_installed_manifests(mods_dir) {
        if mod_id == target_mod_id || disabled.contains(&mod_id) {
            continue;
        }
        if mf.dependencies.contains_key(target_mod_id) {
            deps.push(mod_id);
        }
    }
    deps
}

fn parse_manifest(
    source: &FileSource,
    archive: Option<&mut ZipArchive<File>>,
    fallback: Option<&str>,
    location: &str,
) -> Result<ModManifest, String> {
    let bytes = read_entry_bytes(source, archive)?;
    let text =
        std::str::from_utf8(&bytes).map_err(|e| format!("{location} is not valid UTF-8: {e}"))?;
    let manifest = ModManifest::from_json_str(text, fallback, Some(location))
        .map_err(|d| format!("invalid {location}: {} ({})", d.what, d.code))?;
    validate_installable_mod_id(&manifest.mod_id)?;
    Ok(manifest)
}

/// `rel` without a leading `FableExtMods/`.
fn in_mods_folder(rel: &str) -> &str {
    match rel.split_once('/') {
        Some((top, rest)) if top.eq_ignore_ascii_case("FableExtMods") => rest,
        _ => rel,
    }
}

fn ships(entries: &[StagedEntry], rel: &str) -> bool {
    entries
        .iter()
        .any(|e| in_mods_folder(&e.rel).eq_ignore_ascii_case(rel))
}

/// Refuses while the game has FableExt loaded: Windows then does not let anyone write to
/// `_bin/fablex_core.dll`. Other systems have no such lock, so this always passes there.
pub fn refuse_while_game_runs(mods_dir: &Path) -> Result<(), String> {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    let core = mods_dir.join("_bin").join("fablex_core.dll");
    match fs::OpenOptions::new().append(true).open(core) {
        Err(e) if cfg!(windows) && e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => {
            Err("the game is running. Close it first, then try again".to_owned())
        }
        _ => Ok(()),
    }
}

/// An ID table download (`fablex-ids-<game build>.zip`), checked and ready to install.
#[derive(Debug)]
pub struct IdTablePlan {
    /// `table_version` of the new table.
    pub table_version: u32,
    /// Where it goes: `_bin/fablex-ids.json`.
    pub destination: PathBuf,
    text: String,
}

impl IdTablePlan {
    /// Reads `source` as an ID table download. `Ok(None)` when it is something else.
    pub fn read(source: &Path, mods_dir: &Path) -> Result<Option<Self>, String> {
        const TABLE: &str = "_bin/fablex-ids.json";
        if !source.is_file() {
            return Ok(None);
        }
        let Some(mut zip) = File::open(source)
            .ok()
            .and_then(|f| ZipArchive::new(f).ok())
        else {
            return Ok(None);
        };
        let entries = collect_archive(&mut zip)?;
        if !ships(&entries, TABLE) {
            return Ok(None);
        }
        // Only the table and text beside it. Anything else makes it a mod that ships
        // framework files, which `InstallPlan` refuses.
        let only_table = entries.iter().all(|e| {
            let rel = in_mods_folder(&e.rel);
            rel.eq_ignore_ascii_case(TABLE)
                || rel.eq_ignore_ascii_case("SHA256SUMS.txt")
                || rel.to_ascii_lowercase().starts_with("licenses")
                || (!rel.contains('/') && rel.to_ascii_lowercase().ends_with(".txt"))
        });
        let Some(entry) = entries
            .iter()
            .find(|e| only_table && in_mods_folder(&e.rel).eq_ignore_ascii_case(TABLE))
        else {
            return Ok(None);
        };
        let bytes = read_entry_bytes(&entry.source, Some(&mut zip))?;
        let text = String::from_utf8(bytes)
            .map_err(|_| format!("the ID table in '{}' is not text", source.display()))?;
        let table = fablex_addrlib::IdTable::from_json(&text)
            .and_then(|t| t.validate().map(|()| t))
            .map_err(|e| format!("the ID table in '{}' is damaged: {e}", source.display()))?;
        Ok(Some(Self {
            table_version: table.table_version,
            destination: mods_dir.join(TABLE),
            text,
        }))
    }

    /// Writes the table in one step, over any earlier one.
    pub fn commit(&self) -> Result<(), String> {
        if let Some(parent) = self.destination.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed creating '{}': {e}", parent.display()))?;
        }
        write_atomic(&self.destination, self.text.as_bytes())
    }
}

fn collect_folder(source: &Path) -> Result<Vec<StagedEntry>, String> {
    let mut out = Vec::new();
    for abs in collect_files_sorted(source) {
        let Ok(rel_path) = abs.strip_prefix(source) else {
            continue;
        };
        let mut parts = Vec::new();
        for comp in rel_path.components() {
            let Component::Normal(os) = comp else {
                return Err(format!("unsupported path '{}'", abs.display()));
            };
            let s = os
                .to_str()
                .ok_or_else(|| format!("non-UTF-8 path '{}'", abs.display()))?;
            parts.push(s);
        }
        let rel = normalize_and_validate_rel(&parts.join("/"))?;
        out.push(StagedEntry {
            rel,
            source: FileSource::Disk(abs),
        });
    }
    Ok(out)
}

fn collect_archive(archive: &mut ZipArchive<File>) -> Result<Vec<StagedEntry>, String> {
    let mut out = Vec::new();
    let mut seen_ci = BTreeSet::new();
    for idx in 0..archive.len() {
        let entry = archive
            .by_index(idx)
            .map_err(|e| format!("failed reading ZIP entry #{idx}: {e}"))?;
        if entry.is_dir() {
            continue;
        }
        let raw_name = entry
            .name()
            .map_err(|e| format!("invalid ZIP entry name #{idx}: {e}"))?
            .into_owned();
        if entry.is_symlink() {
            return Err(format!("archive member '{raw_name}' is a link, not a file"));
        }
        if entry.size() > MAX_INSTALL_FILE_BYTES {
            return Err(format!(
                "archive member '{raw_name}' exceeds maximum supported file size ({MAX_INSTALL_FILE_BYTES} bytes)"
            ));
        }
        if entry.size() > RATIO_CHECK_FROM_BYTES
            && entry.size() / entry.compressed_size().max(1) > MAX_COMPRESSION_RATIO
        {
            return Err(format!(
                "archive member '{raw_name}' unpacks to more than {MAX_COMPRESSION_RATIO} times its packed size, which looks like a zip bomb"
            ));
        }
        let rel = normalize_and_validate_rel(&raw_name)?;
        if !seen_ci.insert(rel.to_ascii_lowercase()) {
            return Err(format!(
                "archive contains case-colliding duplicate entry '{rel}'"
            ));
        }
        out.push(StagedEntry {
            rel,
            source: FileSource::ZipEntry(idx),
        });
        if out.len() > MAX_INSTALL_FILE_COUNT {
            return Err(format!(
                "archive exceeds maximum supported file count ({MAX_INSTALL_FILE_COUNT})"
            ));
        }
    }
    Ok(out)
}

impl InstallPlan {
    /// Reads a mod `.zip` or folder, applies the archive safety rules, and works out which mods
    /// it installs. Writes nothing.
    pub fn read(source: &Path, mods_dir: &Path) -> Result<Self, String> {
        if !source.exists() {
            return Err(format!("mod source '{}' does not exist", source.display()));
        }
        let mut archive: Option<ZipArchive<File>> = None;
        let raw_entries = if source.is_dir() {
            collect_folder(source)?
        } else {
            let file = File::open(source)
                .map_err(|e| format!("failed opening archive '{}': {e}", source.display()))?;
            let mut zip = ZipArchive::new(file).map_err(|e| match other_archive_kind(source) {
                Some(kind) => format!(
                    "'{}' is a {kind} archive, and this command only reads ZIP files. Unpack it first, then install the unpacked folder",
                    source.display()
                ),
                None => format!(
                    "'{}' is not a valid ZIP archive: {e}. Download it again",
                    source.display()
                ),
            })?;
            let entries = collect_archive(&mut zip)?;
            archive = Some(zip);
            entries
        };
        if raw_entries.is_empty() {
            return Err(format!("'{}' contains no files", source.display()));
        }
        if ships(&raw_entries, "_bin/fablex_core.dll") {
            return Err(format!(
                "'{}' is FableExt itself, not a mod. Close the game and extract it into the game folder; see https://fablex.dev/getting-started/install-for-players/",
                source.display()
            ));
        }
        if let Some(e) = raw_entries
            .iter()
            .find(|e| in_mods_folder(&e.rel).eq_ignore_ascii_case("fomod/ModuleConfig.xml"))
        {
            let xml = read_entry_bytes(&e.source, archive.as_mut())?;
            if String::from_utf8_lossy(&xml).contains("<installSteps") {
                return Err(format!(
                    "'{}' has an installer with choices, which this command cannot show. Install it with Mod Organizer 2, or unpack it and install the folder you want",
                    source.display()
                ));
            }
        }
        for entry in &raw_entries {
            if is_proxy_or_framework_path(&entry.rel) {
                return Err(format!(
                    "refusing to install '{}': mod packages may not ship proxy DLLs or framework directories (_bin, _config, _runtime, _saves)",
                    entry.rel
                ));
            }
        }

        let stripped = unwrap_single_wrapper(&raw_entries);
        let normalized: Vec<StagedEntry> = if stripped
            .iter()
            .all(|e| e.rel.to_ascii_lowercase().starts_with("fableextmods/"))
        {
            stripped
                .into_iter()
                .filter_map(|e| {
                    let sub = e.rel.split_once('/').map(|(_, rest)| rest.to_owned())?;
                    (!sub.is_empty()).then_some(StagedEntry {
                        rel: sub,
                        source: e.source,
                    })
                })
                .collect()
        } else {
            stripped
        };

        let mut mods = Vec::new();
        if let Some(root_mf) = normalized
            .iter()
            .find(|e| e.rel.eq_ignore_ascii_case("manifest.json"))
        {
            let fallback = source
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| validate_mod_id(s).is_ok());
            let manifest =
                parse_manifest(&root_mf.source, archive.as_mut(), fallback, "manifest.json")?;
            if let Some(e) = normalized
                .iter()
                .find(|e| is_proxy_or_framework_path(&e.rel))
            {
                return Err(format!("refusing to install framework path '{}'", e.rel));
            }
            let files = normalized.into_iter().map(|e| (e.rel, e.source)).collect();
            mods.push(PlannedMod::new(manifest, files, mods_dir));
        } else {
            let mut by_folder: BTreeMap<String, ModManifest> = BTreeMap::new();
            for e in &normalized {
                let Some((folder, "manifest.json")) = e.rel.split_once('/').map(|(f, rest)| {
                    (
                        f,
                        if rest.eq_ignore_ascii_case("manifest.json") {
                            "manifest.json"
                        } else {
                            rest
                        },
                    )
                }) else {
                    continue;
                };
                if is_reserved_entry_name(folder) {
                    return Err(format!(
                        "refusing to install into reserved folder '{folder}'"
                    ));
                }
                let manifest = parse_manifest(
                    &e.source,
                    archive.as_mut(),
                    Some(folder),
                    &format!("{folder}/manifest.json"),
                )?;
                if by_folder.values().any(|m| m.mod_id == manifest.mod_id) {
                    return Err(format!(
                        "'{}' contains the mod '{}' twice",
                        source.display(),
                        manifest.mod_id
                    ));
                }
                by_folder.insert(folder.to_owned(), manifest);
            }
            if by_folder.is_empty() {
                return Err(format!(
                    "'{}' does not contain a FableExt manifest.json",
                    source.display()
                ));
            }
            for (folder, manifest) in by_folder {
                let prefix = format!("{folder}/");
                let files = normalized
                    .iter()
                    .filter_map(|e| {
                        let rest = e.rel.strip_prefix(&prefix)?;
                        (!rest.is_empty()).then(|| (rest.to_owned(), e.source.clone()))
                    })
                    .collect();
                mods.push(PlannedMod::new(manifest, files, mods_dir));
            }
            mods.sort_by(|a, b| a.manifest.mod_id.cmp(&b.manifest.mod_id));
        }

        for m in &mods {
            let mod_id = &m.manifest.mod_id;
            if let Some(folder) = other_folder_of(mods_dir, mod_id) {
                return Err(format!(
                    "mod '{mod_id}' is already installed in the folder '{folder}'. FableExt uses only the newer of two copies, so delete '{}' first",
                    mods_dir.join(&folder).display()
                ));
            }
        }

        Ok(Self {
            mods_dir: mods_dir.to_path_buf(),
            source: source.to_path_buf(),
            mods,
            archive,
        })
    }

    /// Mods this will install, sorted by `mod_id`.
    #[must_use]
    pub fn mods(&self) -> &[PlannedMod] {
        &self.mods
    }

    /// Unpacks every mod into a staging folder inside the mods folder. A failure removes them
    /// all and leaves the installed mods untouched.
    pub fn stage(mut self) -> Result<StagedInstall, String> {
        remove_stale_staging(&self.mods_dir);
        let zone = read_zone_mark(&self.source);
        let mut out = StagedInstall {
            mods_dir: self.mods_dir,
            source: self.source,
            mods: self.mods,
            staged: Vec::new(),
        };
        let mut budget = MAX_INSTALL_TOTAL_BYTES;
        for m in &out.mods {
            let id = &m.manifest.mod_id;
            let dir = unique_temp_dir(&out.mods_dir, &format!("{STAGING_LABEL}{id}"))?;
            // Recorded before the first write, so a failure below cleans it up.
            out.staged.push(dir.clone());
            for (rel, src) in &m.files {
                // A marker shipped inside an archive says nothing about this install.
                if rel.eq_ignore_ascii_case(INSTALL_MARKER_FILE) {
                    continue;
                }
                let path = dir.join(rel);
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| format!("failed creating '{}': {e}", parent.display()))?;
                }
                budget = budget
                    .checked_sub(write_entry(src, self.archive.as_mut(), &path)?)
                    .ok_or_else(|| {
                        format!("mod files exceed {MAX_INSTALL_TOTAL_BYTES} bytes in total")
                    })?;
                write_zone_mark(&path, zone.as_deref());
            }
            write_install_marker(&dir, id, &out.source)?;
        }
        Ok(out)
    }
}

impl PlannedMod {
    fn new(manifest: ModManifest, files: Vec<(String, FileSource)>, mods_dir: &Path) -> Self {
        let destination = mods_dir.join(&manifest.mod_id);
        let existing = destination.exists().then(|| ExistingInstall {
            version: ModManifest::from_file_with_options(
                &destination.join("manifest.json"),
                Some(&manifest.mod_id),
                &ManifestParseOptions::runtime(),
            )
            .ok()
            .map(|m| m.version),
            managed: read_install_marker(&destination).is_some(),
        });
        Self {
            has_native_files: manifest.has_native_plugins()
                || files
                    .iter()
                    .any(|(rel, _)| rel.to_ascii_lowercase().starts_with("plugins/")),
            existing,
            file_count: files.len(),
            destination,
            files,
            manifest,
        }
    }
}

impl StagedInstall {
    /// Archive or folder this came from.
    #[must_use]
    pub fn source(&self) -> &Path {
        &self.source
    }

    /// Mods about to be installed, sorted by `mod_id`.
    #[must_use]
    pub fn mods(&self) -> &[PlannedMod] {
        &self.mods
    }

    /// Checks the new mods together with the installed, switched-on ones, and returns the
    /// problems that involve a new mod.
    #[must_use]
    pub fn preview(&self) -> Vec<Diagnostic> {
        // A mod the load order does not list is not checked, so check with the order that
        // `commit` is going to write.
        let order_dir = load_order_with(&self.mods_dir, &self.mods).and_then(|order| {
            let dir = unique_temp_dir(&self.mods_dir, &format!("{STAGING_LABEL}order")).ok()?;
            let _ = save_load_order(&dir.join(LOAD_ORDER_FILE_NAME), &order);
            Some(dir)
        });
        let load_order_path = order_dir
            .as_ref()
            .map(|dir| dir.join(LOAD_ORDER_FILE_NAME))
            .filter(|path| path.is_file());
        let ids: BTreeSet<&str> = self
            .mods
            .iter()
            .map(|m| m.manifest.mod_id.as_str())
            .collect();
        let (mut disabled, _) = load_disabled_mods(&self.mods_dir);
        disabled.retain(|id| !ids.contains(id.as_str()));
        let report = check_mods_dir(
            &self.mods_dir,
            &SceneCheckOptions {
                load_order_path,
                excluded_mods: disabled,
                runtime_manifest_mode: true,
                preview_mod_dirs: self.staged.clone(),
                ..SceneCheckOptions::default()
            },
        )
        .report;
        if let Some(dir) = order_dir {
            let _ = fs::remove_dir_all(dir);
        }
        report
            .diagnostics
            .into_iter()
            .filter(|d| d.severity != Severity::Info)
            .filter(|d| d.mods.iter().any(|m| ids.contains(m.as_str())))
            .collect()
    }

    /// Renames every staged folder into place. A replaced folder goes to `dispose` once its
    /// successor is in place; if a rename fails, the old folder is put back. When there is a
    /// load order file, new mods go to its end: the game skips a mod that it does not list.
    pub fn commit(mut self, dispose: DisposeFolder<'_>) -> Result<Vec<PlannedMod>, String> {
        let mods = std::mem::take(&mut self.mods);
        // Entries already renamed no longer exist, so dropping `self` only removes the rest.
        for (m, staged) in mods.iter().zip(&self.staged) {
            let id = &m.manifest.mod_id;
            let dest = &m.destination;
            let old = if dest.exists() {
                // Keeps the mod's own folder name, which is what the Recycle Bin shows.
                let parent = unique_temp_dir(&self.mods_dir, &format!("old-{id}"))?;
                let old = parent.join(id);
                fs::rename(dest, &old).map_err(|e| {
                    let _ = fs::remove_dir(&parent);
                    format!("failed preparing replacement for '{}': {e}", dest.display())
                })?;
                Some((parent, old))
            } else {
                None
            };
            if let Err(e) = fs::rename(staged, dest) {
                if let Some((parent, old)) = old {
                    if fs::rename(&old, dest).is_ok() {
                        let _ = fs::remove_dir(&parent);
                    }
                }
                return Err(format!(
                    "failed installing '{id}' to '{}': {e}",
                    dest.display()
                ));
            }
            // The new files get another try. The runtime compares them too, so failing is harmless.
            let _ = PluginCrashes::forgive(&self.mods_dir, id);
            if let Some((parent, old)) = old {
                // The new version is installed, so a leftover old copy is not a failure.
                let _ = dispose(&old);
                let _ = fs::remove_dir(&parent);
            }
        }
        if let Some(order) = load_order_with(&self.mods_dir, &mods) {
            save_load_order(&self.mods_dir.join(LOAD_ORDER_FILE_NAME), &order)?;
        }
        Ok(mods)
    }
}

/// The load order file with `mods` added at the end. `None` when there is no readable file or
/// it already lists them all.
fn load_order_with(mods_dir: &Path, mods: &[PlannedMod]) -> Option<LoadOrderFile> {
    let path = mods_dir.join(LOAD_ORDER_FILE_NAME);
    let mut order = path
        .is_file()
        .then(|| LoadOrderFile::from_file(&path).ok())??;
    let before = order.mods.len();
    for m in mods {
        let mod_id = &m.manifest.mod_id;
        if order.mods.iter().any(|e| &e.mod_id == mod_id) {
            continue;
        }
        let priority = order.mods.iter().map(|e| e.priority + 1).max().unwrap_or(0);
        order.mods.push(LoadOrderEntry {
            mod_id: mod_id.clone(),
            enabled: true,
            priority,
            staging_dir: None,
            real_path: None,
            source_mod_name: None,
        });
    }
    if order.mods.len() == before {
        return None;
    }
    order.generated_by = LoadOrderGenerator::Cli;
    order.generated_at = utc_rfc3339_now();
    Some(order)
}

/// Another folder than `<mods_dir>/<mod_id>` that already holds this mod, such as
/// `swords-1.0` from an archive unpacked by hand. The game uses only the newer copy of a
/// mod that is there twice, so the player should not end up with two.
fn other_folder_of(mods_dir: &Path, mod_id: &str) -> Option<String> {
    fs::read_dir(mods_dir)
        .ok()?
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| !is_reserved_entry_name(name) && !name.eq_ignore_ascii_case(mod_id))
        .find(|name| {
            ModManifest::from_file(&mods_dir.join(name).join("manifest.json"), Some(name))
                .is_ok_and(|m| m.mod_id == mod_id)
        })
}

/// What an archive is when it is not a ZIP, by its first bytes.
fn other_archive_kind(source: &Path) -> Option<&'static str> {
    let mut head = [0u8; 6];
    File::open(source).ok()?.read_exact(&mut head).ok()?;
    match &head {
        b"7z\xBC\xAF\x27\x1C" => Some("7z"),
        [b'R', b'a', b'r', b'!', ..] => Some("RAR"),
        _ => None,
    }
}

impl Drop for StagedInstall {
    fn drop(&mut self) {
        for dir in &self.staged {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

const STAGING_LABEL: &str = "install-";

/// Removes staging folders a killed install left behind. The creation time is part of the name
/// (see [`unique_temp_dir`]), so a running install is never touched.
fn remove_stale_staging(mods_dir: &Path) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let Ok(entries) = fs::read_dir(mods_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(rest) = name
            .to_str()
            .and_then(|n| n.strip_prefix(".fablex-")?.strip_prefix(STAGING_LABEL))
        else {
            continue;
        };
        let created: Option<u128> = rest.rsplit('-').nth(1).and_then(|t| t.parse().ok());
        if created.is_some_and(|t| now.saturating_sub(t) > STALE_STAGING_AGE.as_millis()) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

fn write_install_marker(dir: &Path, mod_id: &str, source: &Path) -> Result<(), String> {
    let marker = InstallMarker {
        schema_version: 1,
        mod_id: mod_id.to_owned(),
        source_name: source
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        installed_at: utc_rfc3339_now(),
        fablex_version: env!("CARGO_PKG_VERSION").to_owned(),
    };
    let json = serde_json::to_string_pretty(&marker).map_err(|e| e.to_string())?;
    let path = dir.join(INSTALL_MARKER_FILE);
    fs::write(&path, json + "\n").map_err(|e| format!("failed writing '{}': {e}", path.display()))
}

/// Windows' "downloaded from the internet" mark (the `Zone.Identifier` stream) on `source`.
fn read_zone_mark(source: &Path) -> Option<Vec<u8>> {
    if !cfg!(windows) || !source.is_file() {
        return None;
    }
    fs::read(zone_stream(source)).ok().filter(|b| !b.is_empty())
}

/// Copies the mark onto an unpacked DLL, as Explorer does, so Windows' own checks still see
/// where it came from. File systems without streams are skipped.
fn write_zone_mark(path: &Path, mark: Option<&[u8]>) {
    let is_dll = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("dll"));
    if let (Some(mark), true) = (mark, is_dll) {
        let _ = fs::write(zone_stream(path), mark);
    }
}

fn zone_stream(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(":Zone.Identifier");
    PathBuf::from(s)
}

/// Copies one file to `out`, never past [`MAX_INSTALL_FILE_BYTES`] whatever the ZIP header claims.
fn copy_entry(
    src: &FileSource,
    archive: Option<&mut ZipArchive<File>>,
    out: &mut dyn Write,
) -> Result<u64, String> {
    let copy = |reader: &mut dyn Read, name: &str, out: &mut dyn Write| {
        let n = io::copy(&mut reader.take(MAX_INSTALL_FILE_BYTES + 1), out)
            .map_err(|e| format!("failed copying {name}: {e}"))?;
        if n > MAX_INSTALL_FILE_BYTES {
            return Err(format!(
                "{name} exceeds maximum supported file size ({MAX_INSTALL_FILE_BYTES} bytes)"
            ));
        }
        Ok(n)
    };
    match src {
        FileSource::Disk(path) => {
            let name = format!("'{}'", path.display());
            let mut f = File::open(path).map_err(|e| format!("failed reading {name}: {e}"))?;
            copy(&mut f, &name, out)
        }
        FileSource::ZipEntry(idx) => {
            let arc = archive.ok_or_else(|| "internal error: missing ZIP handle".to_owned())?;
            let mut entry = arc
                .by_index(*idx)
                .map_err(|e| format!("failed opening ZIP entry #{idx}: {e}"))?;
            copy(&mut entry, &format!("ZIP entry #{idx}"), out)
        }
    }
}

fn read_entry_bytes(
    src: &FileSource,
    archive: Option<&mut ZipArchive<File>>,
) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    copy_entry(src, archive, &mut buf)?;
    Ok(buf)
}

fn write_entry(
    src: &FileSource,
    archive: Option<&mut ZipArchive<File>>,
    dest: &Path,
) -> Result<u64, String> {
    let mut file =
        File::create(dest).map_err(|e| format!("failed writing '{}': {e}", dest.display()))?;
    copy_entry(src, archive, &mut file)
}

/// Removes an installed mod and its entries in the on/off list and the load order. Its
/// settings (`_config/<mod_id>.toml`) stay.
pub fn remove_mod(mods_dir: &Path, mod_id: &str, dispose: DisposeFolder<'_>) -> Result<(), String> {
    validate_installable_mod_id(mod_id)?;
    dispose(&mods_dir.join(mod_id))?;

    let (mut disabled, disabled_existed) = load_disabled_mods(mods_dir);
    if disabled.remove(mod_id) && disabled_existed {
        save_disabled_mods(mods_dir, &disabled)?;
    }
    let lo_path = mods_dir.join(LOAD_ORDER_FILE_NAME);
    if lo_path.is_file() {
        if let Ok(mut cfg) = LoadOrderFile::from_file(&lo_path) {
            let before = cfg.mods.len();
            cfg.mods.retain(|e| e.mod_id != mod_id);
            if cfg.mods.len() != before {
                for (idx, entry) in cfg.mods.iter_mut().enumerate() {
                    entry.priority = idx as u64;
                }
                cfg.generated_by = LoadOrderGenerator::Cli;
                cfg.generated_at = utc_rfc3339_now();
                save_load_order(&lo_path, &cfg)?;
            }
        }
    }
    Ok(())
}

/// Result of [`set_mod_enabled`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModSwitch {
    /// `false` when the mod was already in that state.
    pub changed: bool,
    /// Switched-on mods that need the mod that was switched off.
    pub dependents: Vec<String>,
}

/// Switches a mod on or off for the next game start (`_config/disabled_mods.toml`).
pub fn set_mod_enabled(mods_dir: &Path, mod_id: &str, enable: bool) -> Result<ModSwitch, String> {
    validate_installable_mod_id(mod_id)?;
    let (mut disabled, _) = load_disabled_mods(mods_dir);
    let changed = if enable {
        disabled.remove(mod_id)
    } else {
        disabled.insert(mod_id.to_owned())
    };
    if changed {
        save_disabled_mods(mods_dir, &disabled)?;
    }
    // Switching it on also means: try it again although its plugin crashed the game.
    let retry = enable
        && PluginCrashes::forgive(mods_dir, mod_id)
            .map_err(|e| format!("write _runtime/plugin_crashes.json: {e}"))?;
    let changed = changed || retry;
    let dependents = if enable {
        Vec::new()
    } else {
        find_enabled_dependents(mods_dir, mod_id, &disabled)
    };
    Ok(ModSwitch {
        changed,
        dependents,
    })
}

/// Whether an installed mod loads at the next game start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModState {
    /// It loads.
    On,
    /// Switched off by the player (`_config/disabled_mods.toml`).
    Off,
    /// Switched off in the mod manager (`"enabled": false` in `fablex_load_order.json`).
    OffInManager,
    /// `fablex_load_order.json` exists and does not list it.
    NotInLoadOrder,
    /// A check stops it from loading.
    Blocked {
        /// `FX-` code.
        code: String,
        /// What is wrong.
        reason: String,
    },
}

/// One installed mod.
#[derive(Debug, Clone)]
pub struct InstalledMod {
    /// `mod_id`, or the folder name when the manifest cannot be read.
    pub mod_id: String,
    /// Display name.
    pub name: String,
    /// Version; empty when the manifest cannot be read.
    pub version: String,
    /// Trust label.
    pub trust_level: ModTrustLevel,
    /// Mod folder.
    pub path: PathBuf,
    /// `true` when this installer created the folder ([`INSTALL_MARKER_FILE`]).
    pub managed: bool,
    /// `false` when the manifest cannot be read, so there is no ID to switch.
    pub readable: bool,
    /// Whether it loads.
    pub state: ModState,
}

/// Works out which mods load the way the runtime does at boot (`check_with_isolation` in
/// `fablex-stage`): a mod an error names is left out, and the check runs again until it settles,
/// so mods that need it are left out too. Returns the loaded mods with their folder and, for the
/// others, the `FX-` code and reason.
pub(crate) fn simulate_boot(
    mods_dir: &Path,
    mut options: SceneCheckOptions,
) -> (
    BTreeMap<String, Option<PathBuf>>,
    BTreeMap<String, SwitchedOff>,
) {
    options.runtime_manifest_mode = true;
    let mut blocked = BTreeMap::new();
    loop {
        let outcome = check_mods_dir(mods_dir, &options);
        let before = options.excluded_mods.len();
        for found in mods_to_disable(
            &outcome.report.diagnostics,
            &outcome.report.load_order,
            &options.excluded_mods.clone(),
        ) {
            let d = found.diagnostic;
            if options.excluded_mods.insert(found.mod_id.clone()) {
                let reason = format!("{}. {}", d.what.trim_end_matches('.'), d.why);
                blocked.insert(
                    found.mod_id,
                    SwitchedOff {
                        code: d.code.as_str().to_owned(),
                        reason,
                        kept: found.kept.map(str::to_owned),
                    },
                );
            }
        }
        if options.excluded_mods.len() == before {
            let loaded = outcome
                .resolved_mods
                .into_iter()
                .map(|m| (m.mod_id, m.mod_dir))
                .collect();
            return (loaded, blocked);
        }
    }
}

/// Lists every mod folder with its state at the next game start, sorted by `mod_id`.
#[must_use]
pub fn list_installed(mods_dir: &Path) -> Vec<InstalledMod> {
    let (disabled, _) = load_disabled_mods(mods_dir);
    let order_path = mods_dir.join(LOAD_ORDER_FILE_NAME);
    let load_order = LoadOrderFile::from_file(&order_path).ok();
    let order_unreadable = load_order.is_none() && order_path.is_file();
    let Ok(discovered) = discover_mods_dir_with_options(mods_dir, &ManifestParseOptions::runtime())
    else {
        return Vec::new();
    };
    let (loaded, blocked) = simulate_boot(
        mods_dir,
        SceneCheckOptions {
            excluded_mods: disabled.clone(),
            ..SceneCheckOptions::default()
        },
    );

    let crashed = PluginCrashes::load(mods_dir).set_aside;
    let mut mods: Vec<InstalledMod> = Vec::new();
    for cand in &discovered.candidates {
        let id = cand.manifest.mod_id.clone();
        let listed = load_order
            .as_ref()
            .map(|lo| lo.mods.iter().find(|e| e.mod_id == id));
        let state = if disabled.contains(&id) {
            ModState::Off
        } else if let Some(crash) = crashed.get(&id).filter(|_| loaded.contains_key(&id)) {
            ModState::Blocked {
                code: PLUGIN_CRASHES_CODE.to_owned(),
                reason: crash.reason(),
            }
        } else if let Some(off) = blocked.get(&id).cloned() {
            ModState::Blocked {
                code: off.code,
                reason: off.reason,
            }
        } else if let Some(used) = loaded.get(&id) {
            if used.is_none() || *used == cand.mod_dir {
                ModState::On
            } else {
                ModState::Blocked {
                    code: "FX-E101".to_owned(),
                    reason: "Another copy of this mod is used. Delete this folder.".to_owned(),
                }
            }
        } else {
            match listed {
                Some(None) => ModState::NotInLoadOrder,
                Some(Some(e)) if !e.enabled => ModState::OffInManager,
                _ if order_unreadable => ModState::Blocked {
                    code: "FX-E112".to_owned(),
                    reason: format!("{LOAD_ORDER_FILE_NAME} cannot be read, so no mod loads. Delete it to let FableExt order the mods itself."),
                },
                _ => ModState::Blocked {
                    code: "FX-E101".to_owned(),
                    reason: "This mod cannot be loaded.".to_owned(),
                },
            }
        };
        let path = cand.mod_dir.clone().unwrap_or_else(|| mods_dir.join(&id));
        mods.push(InstalledMod {
            name: cand.manifest.name.clone(),
            version: cand.manifest.version.clone(),
            trust_level: cand.manifest.trust_level(),
            managed: read_install_marker(&path).is_some(),
            path,
            readable: true,
            state,
            mod_id: id,
        });
    }
    // Folders whose manifest is missing or broken: shown, so the player learns why they do nothing.
    for d in &discovered.diagnostics {
        for id in &d.mods {
            let path = mods_dir.join(id);
            if mods.iter().any(|m| &m.mod_id == id) || !path.is_dir() {
                continue;
            }
            mods.push(InstalledMod {
                mod_id: id.clone(),
                name: id.clone(),
                version: String::new(),
                trust_level: ModTrustLevel::Sandboxed,
                managed: read_install_marker(&path).is_some(),
                path,
                readable: false,
                state: ModState::Blocked {
                    code: d.code.as_str().to_owned(),
                    reason: d.what.clone(),
                },
            });
        }
    }
    mods.sort_by(|a, b| a.mod_id.cmp(&b.mod_id));
    mods
}
