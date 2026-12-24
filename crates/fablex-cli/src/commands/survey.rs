//! `fablex recon <install dir> --assets`: a read-only survey of a game install for
//! release day.
//!
//! Answers the asset-loading questions the first hour needs: which archive formats the
//! game ships, how their entries are compressed or encrypted, how many `.modelbin`
//! meshes there are and whether FableExt's parser reads a sample of them, which
//! middleware DLLs sit next to the game (DirectStorage, Streamline, upscalers) and
//! whether anti-cheat files are present.
//!
//! The survey reads archive central directories and, for the `.modelbin` sample, the
//! sampled entries. It writes nothing into the install. Its report holds paths
//! relative to the install folder, counts, sizes and four-byte magics: no file
//! contents and no absolute paths (which can carry the user's name).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Serialize;

use fablex_formats::{
    extract_zip_entry_from_file, parse_minizip, parse_modelbin, DEFAULT_MAX_ZIP_ENTRY_BYTES,
};

/// Deepest folder level walked.
const MAX_DEPTH: usize = 16;
/// Files whose magic is read per extension.
const MAGIC_SAMPLES_PER_EXT: usize = 200;
/// Distinct magics kept per extension.
const MAGICS_KEPT: usize = 6;
/// Entry extensions kept per archive and overall.
const TOP_EXTENSIONS: usize = 40;
/// Bytes read from a `.minizip` to parse its header and directory.
const MINIZIP_HEAD_BYTES: u64 = 32 * 1024 * 1024;

/// Middleware and runtime DLLs worth knowing about on day one (lowercase).
const NOTABLE_DLLS: &[&str] = &[
    "dstorage.dll",
    "dstoragecore.dll",
    "sl.interposer.dll",
    "sl.common.dll",
    "sl.dlss_g.dll",
    "nvngx_dlss.dll",
    "nvngx_dlssg.dll",
    "amd_fidelityfx_dx12.dll",
    "amd_fidelityfx_upscaler_dx12.dll",
    "amd_fidelityfx_framegeneration_dx12.dll",
    "libxess.dll",
    "steam_api64.dll",
    "gameoverlayrenderer64.dll",
    "xgameruntime.dll",
    "partyxboxlive.dll",
    "bink2w64.dll",
    "oo2core_9_win64.dll",
    "version.dll",
    "winhttp.dll",
    "dxgi.dll",
    "d3d12.dll",
];

/// Name fragments that indicate anti-cheat (lowercase).
const ANTI_CHEAT_MARKERS: &[&str] = &[
    "easyanticheat",
    "battleye",
    "beservice",
    "anticheat",
    "eac_",
    "vanguard",
];

/// One archive in the install.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ArchiveSurvey {
    /// Path relative to the install folder (`/` separators).
    pub path: String,
    /// `zip` or `minizip`.
    pub kind: String,
    /// Size on disk.
    pub bytes: u64,
    /// Entries listed in the directory.
    pub entries: usize,
    /// ZIP compression method number -> entries (0 store, 8 deflate, 21 Forza LZX,
    /// 22 encrypted, 31 LZ4).
    pub methods: BTreeMap<u16, usize>,
    /// Entries flagged as encrypted (method 22 or the general-purpose bit).
    pub encrypted: usize,
    /// Entry extension -> count (top extensions only).
    pub entry_extensions: BTreeMap<String, usize>,
    /// Why the directory could not be read, if it could not.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Result of parsing a sample of `.modelbin` files.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ModelbinSample {
    /// Meshes found (loose files plus archive entries).
    pub found: usize,
    /// Of those, inside archives with encrypted entries (not readable offline).
    pub encrypted: usize,
    /// Sampled and read.
    pub sampled: usize,
    /// Parsed by `fablex-formats`.
    pub parsed: usize,
    /// `major.minor` -> parsed count.
    pub versions: BTreeMap<String, usize>,
    /// Parse error kind -> count (messages only, no bytes).
    pub errors: BTreeMap<String, usize>,
}

/// The whole survey.
#[derive(Debug, Clone, Default, Serialize)]
pub struct AssetSurvey {
    /// Survey format version.
    pub schema_version: u32,
    /// Files walked.
    pub files: usize,
    /// Their total size.
    pub bytes: u64,
    /// Top-level entries: name -> bytes below it.
    pub top_level: BTreeMap<String, u64>,
    /// Extension (lowercase, `(none)` for none) -> (files, bytes).
    pub extensions: BTreeMap<String, (usize, u64)>,
    /// Extension -> distinct first-four-byte magics seen (hex), for formats to identify.
    pub magics: BTreeMap<String, Vec<String>>,
    /// Notable DLLs found, relative paths.
    pub notable_dlls: Vec<String>,
    /// Files or folders whose names suggest anti-cheat, relative paths.
    pub anti_cheat: Vec<String>,
    /// Archives (`.zip`, `.minizip`).
    pub archives: Vec<ArchiveSurvey>,
    /// Archive entry extension -> count, over all archives.
    pub archive_entry_extensions: BTreeMap<String, usize>,
    /// `.modelbin` sample.
    pub modelbin: ModelbinSample,
    /// `.slt` databases: `sqlite` or `encrypted` -> count.
    pub slt: BTreeMap<String, usize>,
    /// Things worth a closer look, in words.
    pub findings: Vec<String>,
}

fn rel(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn ext_of(name: &str) -> String {
    Path::new(name).extension().map_or_else(
        || "(none)".to_owned(),
        |e| e.to_string_lossy().to_ascii_lowercase(),
    )
}

fn read_magic(path: &Path) -> Option<[u8; 4]> {
    let mut f = File::open(path).ok()?;
    let mut buf = [0u8; 4];
    f.read_exact(&mut buf).ok()?;
    Some(buf)
}

fn magic_text(m: [u8; 4]) -> String {
    let hex = m.iter().map(|b| format!("{b:02X}")).collect::<String>();
    let ascii: String = m
        .iter()
        .map(|&b| if b.is_ascii_graphic() { b as char } else { '.' })
        .collect();
    format!("{hex} '{ascii}'")
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>, dirs: &mut Vec<PathBuf>) {
    if depth > MAX_DEPTH {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.filter_map(Result::ok).collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for e in entries {
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            dirs.push(e.path());
            walk(&e.path(), depth + 1, out, dirs);
        } else if ft.is_file() {
            out.push(e.path());
        }
    }
}

fn top_extensions(map: BTreeMap<String, usize>) -> BTreeMap<String, usize> {
    let mut v: Vec<(String, usize)> = map.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    v.truncate(TOP_EXTENSIONS);
    v.into_iter().collect()
}

/// Reads a ZIP's central directory without loading the archive.
fn survey_zip(root: &Path, path: &Path, bytes: u64) -> (ArchiveSurvey, Vec<String>) {
    let mut a = ArchiveSurvey {
        path: rel(root, path),
        kind: "zip".to_owned(),
        bytes,
        ..ArchiveSurvey::default()
    };
    let mut modelbins = Vec::new();
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) => {
            a.error = Some(e.to_string());
            return (a, modelbins);
        }
    };
    let mut zip = match zip::ZipArchive::new(std::io::BufReader::new(file)) {
        Ok(z) => z,
        Err(e) => {
            a.error = Some(format!("central directory unreadable: {e}"));
            return (a, modelbins);
        }
    };
    a.entries = zip.len();
    let mut exts = BTreeMap::new();
    for i in 0..zip.len() {
        let Ok(entry) = zip.by_index_raw(i) else {
            continue;
        };
        #[allow(deprecated)]
        let method = entry.compression().to_u16();
        *a.methods.entry(method).or_default() += 1;
        let encrypted = method == 22 || entry.encrypted();
        if encrypted {
            a.encrypted += 1;
        }
        let name = entry.name().map(|n| n.into_owned()).unwrap_or_default();
        let ext = ext_of(&name);
        if ext == "modelbin" && !encrypted {
            modelbins.push(name.clone());
        }
        *exts.entry(ext).or_default() += 1;
    }
    a.entry_extensions = exts;
    (a, modelbins)
}

fn survey_minizip(root: &Path, path: &Path, bytes: u64) -> ArchiveSurvey {
    let mut a = ArchiveSurvey {
        path: rel(root, path),
        kind: "minizip".to_owned(),
        bytes,
        ..ArchiveSurvey::default()
    };
    let mut head = Vec::new();
    match File::open(path).and_then(|f| f.take(MINIZIP_HEAD_BYTES).read_to_end(&mut head)) {
        Ok(_) => match parse_minizip(&head) {
            Ok(s) => {
                a.entries = s.entries.len();
                for e in &s.entries {
                    *a.methods.entry(e.compression_method.to_u16()).or_default() += 1;
                    if e.compression_method.to_u16() == 22 {
                        a.encrypted += 1;
                    }
                }
            }
            Err(e) => a.error = Some(format!("header: {e}")),
        },
        Err(e) => a.error = Some(e.to_string()),
    }
    a
}

fn error_kind(e: &impl std::fmt::Display) -> String {
    // Keep the message's leading words only: enough to group, never data.
    let text = e.to_string();
    text.split([':', '('])
        .next()
        .unwrap_or("error")
        .trim()
        .chars()
        .take(80)
        .collect()
}

fn note_modelbin(sample: &mut ModelbinSample, bytes: &[u8]) {
    sample.sampled += 1;
    match parse_modelbin(bytes) {
        Ok(m) => {
            sample.parsed += 1;
            *sample
                .versions
                .entry(format!(
                    "{}.{}",
                    m.header.version_major, m.header.version_minor
                ))
                .or_default() += 1;
        }
        Err(e) => *sample.errors.entry(error_kind(&e)).or_default() += 1,
    }
}

/// Surveys the install folder at `root`, parsing up to `modelbin_samples` meshes.
pub fn survey(root: &Path, modelbin_samples: usize) -> Result<AssetSurvey, String> {
    if !root.is_dir() {
        return Err(format!("{} is not a folder", root.display()));
    }
    let mut s = AssetSurvey {
        schema_version: 1,
        ..AssetSurvey::default()
    };
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    walk(root, 0, &mut files, &mut dirs);

    for d in &dirs {
        let name = d
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if ANTI_CHEAT_MARKERS.iter().any(|m| name.contains(m)) {
            s.anti_cheat.push(rel(root, d));
        }
    }

    let mut magic_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut loose_modelbins = Vec::new();
    let mut zip_modelbins: Vec<(PathBuf, String)> = Vec::new();
    let mut entry_exts: BTreeMap<String, usize> = BTreeMap::new();
    for path in &files {
        let Ok(meta) = path.metadata() else { continue };
        let size = meta.len();
        s.files += 1;
        s.bytes += size;
        let r = rel(root, path);
        let top = r.split('/').next().unwrap_or("").to_owned();
        *s.top_level.entry(top).or_default() += size;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let ext = ext_of(&name);
        let slot = s.extensions.entry(ext.clone()).or_default();
        slot.0 += 1;
        slot.1 += size;
        if NOTABLE_DLLS.contains(&name.as_str()) {
            s.notable_dlls.push(r.clone());
        }
        if ANTI_CHEAT_MARKERS.iter().any(|m| name.contains(m)) {
            s.anti_cheat.push(r.clone());
        }
        let seen = magic_counts.entry(ext.clone()).or_default();
        let magic = if *seen < MAGIC_SAMPLES_PER_EXT {
            *seen += 1;
            read_magic(path)
        } else {
            None
        };
        if let Some(m) = magic {
            let list = s.magics.entry(ext.clone()).or_default();
            let text = magic_text(m);
            if list.len() < MAGICS_KEPT && !list.contains(&text) {
                list.push(text);
            }
        }
        match ext.as_str() {
            "zip" => {
                let (a, mbs) = survey_zip(root, path, size);
                for (e, n) in &a.entry_extensions {
                    *entry_exts.entry(e.clone()).or_default() += n;
                }
                s.modelbin.found += a.entry_extensions.get("modelbin").copied().unwrap_or(0);
                if a.encrypted > 0 {
                    s.modelbin.encrypted += a
                        .entry_extensions
                        .get("modelbin")
                        .copied()
                        .unwrap_or(0)
                        .saturating_sub(mbs.len());
                }
                zip_modelbins.extend(mbs.into_iter().map(|n| (path.clone(), n)));
                let mut a = a;
                a.entry_extensions = top_extensions(a.entry_extensions);
                s.archives.push(a);
            }
            "minizip" => s.archives.push(survey_minizip(root, path, size)),
            "modelbin" => {
                s.modelbin.found += 1;
                loose_modelbins.push(path.clone());
            }
            "slt" => {
                let kind = if magic.is_some_and(|m| &m == b"SQLi") {
                    "sqlite"
                } else {
                    "encrypted"
                };
                *s.slt.entry(kind.to_owned()).or_default() += 1;
            }
            _ => {}
        }
    }
    s.archive_entry_extensions = top_extensions(entry_exts);
    s.anti_cheat.sort();
    s.anti_cheat.dedup();

    // Sample meshes evenly from loose files first, then readable archive entries.
    let budget = modelbin_samples;
    let loose_take = budget.min(loose_modelbins.len());
    for p in pick_evenly(&loose_modelbins, loose_take) {
        match std::fs::read(p) {
            Ok(bytes) => note_modelbin(&mut s.modelbin, &bytes),
            Err(e) => *s.modelbin.errors.entry(error_kind(&e)).or_default() += 1,
        }
    }
    let rest = budget - loose_take;
    for (archive, entry) in pick_evenly(&zip_modelbins, rest.min(zip_modelbins.len())) {
        match extract_zip_entry_from_file(archive, entry, DEFAULT_MAX_ZIP_ENTRY_BYTES) {
            Ok(bytes) => note_modelbin(&mut s.modelbin, &bytes),
            Err(e) => *s.modelbin.errors.entry(error_kind(&e)).or_default() += 1,
        }
    }

    s.findings = findings(&s);
    Ok(s)
}

fn pick_evenly<T>(items: &[T], n: usize) -> Vec<&T> {
    if n == 0 || items.is_empty() {
        return Vec::new();
    }
    let step = items.len() as f64 / n as f64;
    (0..n)
        .map(|k| &items[((k as f64 * step) as usize).min(items.len() - 1)])
        .collect()
}

fn findings(s: &AssetSurvey) -> Vec<String> {
    let mut f = Vec::new();
    let encrypted: usize = s.archives.iter().map(|a| a.encrypted).sum();
    let lzx: usize = s
        .archives
        .iter()
        .map(|a| a.methods.get(&21).copied().unwrap_or(0))
        .sum();
    if encrypted > 0 {
        f.push(format!(
            "{encrypted} archive entries are encrypted (method 22 or flag): replacements must be served in memory after decryption (post_decryption_loader), not as files."
        ));
    }
    if lzx > 0 {
        f.push(format!(
            "{lzx} entries use Forza LZX (method 21): FableExt decodes these offline."
        ));
    }
    if s.archives.is_empty() {
        f.push(
            "No .zip or .minizip archives: look at `magics` for the game's container format."
                .to_owned(),
        );
    }
    if s.archives.iter().any(|a| {
        a.methods
            .keys()
            .any(|m| !matches!(*m, 0 | 8 | 21 | 22 | 31))
    }) {
        f.push("Some archive entries use an unknown compression method: see `methods`.".to_owned());
    }
    if s.modelbin.found > 0 && s.modelbin.sampled == 0 {
        f.push(format!(
            "{} .modelbin meshes found, none readable offline (encrypted archives).",
            s.modelbin.found
        ));
    }
    if s.modelbin.sampled > 0 && s.modelbin.parsed < s.modelbin.sampled {
        f.push(format!(
            "The .modelbin parser read {} of {} sampled meshes: check `modelbin.errors` and file an asset-loading issue.",
            s.modelbin.parsed, s.modelbin.sampled
        ));
    }
    if s.notable_dlls.iter().any(|d| d.ends_with("dstorage.dll")) {
        f.push("DirectStorage ships with the game: file hooks below the IoRing see no reads (internal_forzatech_mount).".to_owned());
    }
    if s.notable_dlls
        .iter()
        .any(|d| d.ends_with("sl.interposer.dll"))
    {
        f.push(
            "NVIDIA Streamline is present: check the overlay with frame generation on and off."
                .to_owned(),
        );
    }
    if s.notable_dlls.iter().any(|d| {
        d.ends_with("version.dll") || d.ends_with("winhttp.dll") || d.ends_with("dxgi.dll")
    }) {
        f.push("A proxy-able DLL (version/winhttp/dxgi) already sits in the install: another loader may be present, or the game ships it.".to_owned());
    }
    if !s.anti_cheat.is_empty() {
        f.push("Anti-cheat files are present: confirm the single-player executable does not load them before running anything injected.".to_owned());
    }
    f
}

/// Markdown summary, safe to paste into an issue: counts only. Archives are summed up, because
/// their names are the game's own. The JSON report lists them one by one.
#[must_use]
pub fn to_markdown(s: &AssetSurvey) -> String {
    let mut md = String::new();
    let gib = |b: u64| b as f64 / (1024.0 * 1024.0 * 1024.0);
    let _ = writeln!(md, "## Install survey\n");
    let _ = writeln!(md, "{} files, {:.2} GiB.\n", s.files, gib(s.bytes));
    if !s.findings.is_empty() {
        let _ = writeln!(md, "### Findings\n");
        for f in &s.findings {
            let _ = writeln!(md, "- {f}");
        }
        md.push('\n');
    }
    let _ = writeln!(md, "### Largest file types\n");
    let _ = writeln!(
        md,
        "| Extension | Files | GiB | Magics |\n| :-- | --: | --: | :-- |"
    );
    let mut exts: Vec<_> = s.extensions.iter().collect();
    exts.sort_by_key(|e| std::cmp::Reverse(e.1 .1));
    for (ext, (n, b)) in exts.into_iter().take(20) {
        let magics = s.magics.get(ext).map(|m| m.join(", ")).unwrap_or_default();
        let _ = writeln!(md, "| `{ext}` | {n} | {:.2} | {magics} |", gib(*b));
    }
    md.push('\n');
    if !s.archives.is_empty() {
        let _ = writeln!(md, "### Archives\n");
        let _ = writeln!(
            md,
            "| Kind | Archives | Unreadable | Entries | Methods | Encrypted |\n| :-- | --: | --: | --: | :-- | --: |"
        );
        let mut kinds: BTreeMap<&str, (usize, usize, ArchiveSurvey)> = BTreeMap::new();
        for a in &s.archives {
            let (count, unreadable, sum) = kinds.entry(&a.kind).or_default();
            *count += 1;
            *unreadable += usize::from(a.error.is_some());
            sum.entries += a.entries;
            sum.encrypted += a.encrypted;
            for (method, n) in &a.methods {
                *sum.methods.entry(*method).or_default() += n;
            }
        }
        for (kind, (count, unreadable, sum)) in &kinds {
            let methods = sum
                .methods
                .iter()
                .map(|(m, n)| format!("{m}: {n}"))
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(
                md,
                "| {kind} | {count} | {unreadable} | {} | {methods} | {} |",
                sum.entries, sum.encrypted
            );
        }
        md.push('\n');
        if !s.archive_entry_extensions.is_empty() {
            let list = s
                .archive_entry_extensions
                .iter()
                .map(|(e, n)| format!("`{e}` {n}"))
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(md, "Entry types: {list}\n");
        }
    }
    let m = &s.modelbin;
    let _ = writeln!(
        md,
        "### Meshes (.modelbin)\n\nFound {}, in encrypted archives {}, sampled {}, parsed {}.",
        m.found, m.encrypted, m.sampled, m.parsed
    );
    if !m.versions.is_empty() {
        let _ = writeln!(md, "Versions: {:?}", m.versions);
    }
    if !m.errors.is_empty() {
        let _ = writeln!(md, "Errors: {:?}", m.errors);
    }
    md.push('\n');
    let _ = writeln!(
        md,
        "### Middleware and anti-cheat\n\nDLLs: {}\n\nAnti-cheat: {}\n",
        if s.notable_dlls.is_empty() {
            "none".to_owned()
        } else {
            s.notable_dlls.join(", ")
        },
        if s.anti_cheat.is_empty() {
            "none".to_owned()
        } else {
            s.anti_cheat.join(", ")
        }
    );
    if !s.slt.is_empty() {
        let _ = writeln!(md, "SLT databases: {:?}\n", s.slt);
    }
    md
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let f = File::create(path).unwrap();
        let mut z = zip::ZipWriter::new(f);
        for (name, data) in entries {
            z.start_file(
                *name,
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored),
            )
            .unwrap();
            z.write_all(data).unwrap();
        }
        z.finish().unwrap();
    }

    #[test]
    fn surveys_a_fake_install() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Game");
        std::fs::create_dir_all(root.join("Media/Packages")).unwrap();
        std::fs::create_dir_all(root.join("EasyAntiCheat")).unwrap();
        std::fs::write(root.join("Game.exe"), b"MZ\x90\x00rest").unwrap();
        std::fs::write(root.join("dstorage.dll"), b"MZ\x90\x00").unwrap();
        std::fs::write(root.join("Media/body.modelbin"), b"not a real mesh").unwrap();
        write_zip(
            &root.join("Media/Packages/Data.zip"),
            &[
                ("Media/a.bxml", b"x"),
                ("Media/b.modelbin", b"also not a mesh"),
            ],
        );
        let s = survey(&root, 10).unwrap();
        assert_eq!(s.files, 4);
        assert_eq!(s.archives.len(), 1);
        assert_eq!(s.archives[0].path, "Media/Packages/Data.zip");
        assert_eq!(s.archives[0].entries, 2);
        assert_eq!(s.archives[0].methods.get(&0), Some(&2));
        assert_eq!(s.modelbin.found, 2);
        assert_eq!(s.modelbin.sampled, 2);
        assert_eq!(s.modelbin.parsed, 0);
        assert_eq!(s.notable_dlls, vec!["dstorage.dll".to_owned()]);
        assert_eq!(s.anti_cheat, vec!["EasyAntiCheat".to_owned()]);
        assert!(s.magics["exe"][0].starts_with("4D5A9000"));
        let md = to_markdown(&s);
        assert!(md.contains("| zip | 1 | 0 | 2 | 0: 2 | 0 |"), "{md}");
        assert!(!md.contains("Data.zip"), "no names of archives");
        assert!(
            !md.contains(&dir.path().to_string_lossy().to_string()),
            "no absolute paths in the report"
        );
    }
}
