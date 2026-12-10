//! `fablex mesh survey`: statistics about every model bundle under a folder.
//!
//! The report is built to be safe to share after each game patch: it holds counts, version
//! numbers, 4CC tags and error codes, and nothing else. No file contents, no names stored in
//! the files, no vertex data, and file paths only with `--paths`. The number of distinct keys
//! is capped so that even a crafted file cannot smuggle data out through tag names.
//! `schemas/mesh_survey.schema.json` pins that shape and the tests check it.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use forzatech_formats::{
    extract_zip_entry_from_file, normalize_zip_entry_path, Endianness, FormatError, GrubBundle,
    ModelBinTag, DEFAULT_MAX_ZIP_ENTRY_BYTES,
};
use serde::Serialize;
use serde_json::Value;

use super::decode::{decode, DecodeOutcome};
use super::tag_label;
use crate::commands::check::collect_files_sorted;

/// Version of the survey JSON report.
pub const MESH_SURVEY_SCHEMA_VERSION: u32 = 1;

/// Most distinct tag keys kept per histogram; the rest are counted under `other`.
pub const MAX_DISTINCT_KEYS: usize = 256;

/// Files bigger than this are counted as `too_large` and not read.
pub const MAX_SURVEY_FILE_BYTES: u64 = 512 * 1024 * 1024;

/// Key used for everything past [`MAX_DISTINCT_KEYS`].
pub const OTHER_KEY: &str = "other";

/// What to survey.
#[derive(Debug, Clone, Default)]
pub struct SurveyOptions {
    /// Read every file that starts with `'Grub'` magic, not only `.modelbin`.
    pub all_grub: bool,
    /// Look inside `.zip` archives.
    pub archives: bool,
    /// List each file with its result.
    pub paths: bool,
    /// Free-text label such as a game name and patch.
    pub label: Option<String>,
}

/// Per-tag counters.
#[derive(Debug, Clone, Default, Serialize)]
pub struct TagStats {
    /// `true` when this tool knows the tag.
    pub known: bool,
    /// Occurrences.
    pub count: u64,
    /// Bundles that contain the tag at least once.
    pub bundles: u64,
    /// Occurrences per `major.minor` version.
    pub versions: BTreeMap<String, u64>,
}

/// Per-metadata-tag counters.
#[derive(Debug, Clone, Default, Serialize)]
pub struct MetaStats {
    /// Occurrences.
    pub count: u64,
    /// Occurrences per 4-bit version.
    pub versions: BTreeMap<String, u64>,
}

/// Totals.
#[derive(Debug, Clone, Default, Serialize)]
pub struct SurveyTotals {
    /// Files looked at under the folder.
    pub files_seen: u64,
    /// Candidates (by extension or magic) read, including archive members.
    pub candidates: u64,
    /// Candidates that parsed as a bundle.
    pub bundles_parsed: u64,
    /// Candidates that failed to parse.
    pub parse_failures: u64,
    /// Archives opened.
    pub archives_opened: u64,
    /// Archive members that were candidates.
    pub archive_members: u64,
}

/// Decoder coverage.
#[derive(Debug, Clone, Default, Serialize)]
pub struct DecodedStats {
    /// Bundles a decoder read.
    pub bundles_decoded: u64,
    /// Bundles without a decoder, per reason.
    pub not_decoded: BTreeMap<String, u64>,
    /// Vertex layouts seen in decoded meshes.
    pub vertex_layouts: BTreeMap<String, u64>,
    /// Skeleton bone counts (bucketed).
    pub bone_counts: BTreeMap<String, u64>,
    /// Most influences per vertex in each skinned mesh.
    pub max_influences: BTreeMap<String, u64>,
    /// Morph target counts (bucketed).
    pub morph_target_counts: BTreeMap<String, u64>,
}

/// One path line (only with `--paths`).
#[derive(Debug, Clone, Serialize)]
pub struct PathResult {
    /// Path relative to the surveyed folder; archive members as `archive.zip!member`.
    pub path: String,
    /// `parsed` or an error code.
    pub result: String,
}

/// The survey report.
#[derive(Debug, Clone, Serialize)]
pub struct SurveyReport {
    /// Always [`MESH_SURVEY_SCHEMA_VERSION`].
    pub schema_version: u32,
    /// Always `"mesh_survey"`.
    pub report: &'static str,
    /// Version of fablex that wrote it.
    pub fablex_version: &'static str,
    /// Label passed with `--label`.
    pub label: Option<String>,
    /// What was surveyed.
    pub scope: SurveyScope,
    /// Totals.
    pub totals: SurveyTotals,
    /// Candidates per file extension.
    pub extensions: BTreeMap<String, u64>,
    /// Bundle header versions.
    pub bundle_versions: BTreeMap<String, u64>,
    /// Byte order.
    pub endianness: BTreeMap<String, u64>,
    /// Blob tags.
    pub blob_tags: BTreeMap<String, TagStats>,
    /// Metadata tags.
    pub metadata_tags: BTreeMap<String, MetaStats>,
    /// Blobs per bundle (bucketed).
    pub blobs_per_bundle: BTreeMap<String, u64>,
    /// Bundle sizes (bucketed).
    pub bundle_sizes: BTreeMap<String, u64>,
    /// Read or parse failures per error code.
    pub failures: BTreeMap<String, u64>,
    /// Decoder coverage.
    pub decoded: DecodedStats,
    /// Present only with `--paths`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paths: Option<Vec<PathResult>>,
}

/// Survey scope flags.
#[derive(Debug, Clone, Serialize)]
pub struct SurveyScope {
    /// `--all-grub`.
    pub all_grub: bool,
    /// Archives were opened.
    pub archives: bool,
}

/// Stable short code for a parse error.
#[must_use]
pub fn error_code(err: &FormatError) -> &'static str {
    match err {
        FormatError::Truncated { .. } => "truncated",
        FormatError::InvalidMagic { .. } => "invalid_magic",
        FormatError::UnsupportedVersion { .. } => "unsupported_version",
        FormatError::BoundsOverflow { .. } => "bounds_overflow",
        FormatError::CorruptArchive { .. } => "corrupt_archive",
        FormatError::EncryptedNoKeys { .. } => "encrypted",
        FormatError::EntryNotFound { .. } => "entry_not_found",
        FormatError::Io(_) => "io_error",
        _ => "other_error",
    }
}

fn bucket(n: u64, edges: &[(u64, &'static str)], last: &'static str) -> &'static str {
    for &(max, label) in edges {
        if n <= max {
            return label;
        }
    }
    last
}

fn blobs_bucket(n: u64) -> &'static str {
    bucket(
        n,
        &[
            (0, "0"),
            (1, "1"),
            (4, "2-4"),
            (8, "5-8"),
            (16, "9-16"),
            (32, "17-32"),
            (64, "33-64"),
        ],
        "65+",
    )
}

fn size_bucket(n: u64) -> &'static str {
    bucket(
        n,
        &[
            (4 * 1024 - 1, "<4KiB"),
            (64 * 1024 - 1, "4KiB-64KiB"),
            (1024 * 1024 - 1, "64KiB-1MiB"),
            (16 * 1024 * 1024 - 1, "1MiB-16MiB"),
        ],
        "16MiB+",
    )
}

fn count_bucket(n: u64) -> &'static str {
    bucket(
        n,
        &[
            (0, "0"),
            (1, "1"),
            (8, "2-8"),
            (32, "9-32"),
            (64, "33-64"),
            (128, "65-128"),
            (256, "129-256"),
        ],
        "257+",
    )
}

fn ext_key(path: &Path) -> String {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext.is_empty() {
        "(none)".to_owned()
    } else if ext.len() <= 12
        && ext
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        ext
    } else {
        OTHER_KEY.to_owned()
    }
}

fn bump_capped<V: Default>(map: &mut BTreeMap<String, V>, key: String) -> &mut V {
    if map.contains_key(&key) || map.len() < MAX_DISTINCT_KEYS {
        map.entry(key).or_default()
    } else {
        map.entry(OTHER_KEY.to_owned()).or_default()
    }
}

struct Surveyor<'a> {
    opts: &'a SurveyOptions,
    report: SurveyReport,
}

impl Surveyor<'_> {
    fn record_path(&mut self, path: String, result: &str) {
        if let Some(paths) = &mut self.report.paths {
            paths.push(PathResult {
                path,
                result: result.to_owned(),
            });
        }
    }

    fn fail(&mut self, code: &str, path: String) {
        self.report.totals.parse_failures += 1;
        *self.report.failures.entry(code.to_owned()).or_default() += 1;
        self.record_path(path, code);
    }

    fn survey_bytes(&mut self, bytes: &[u8], ext: String, path: String) {
        self.report.totals.candidates += 1;
        *bump_capped(&mut self.report.extensions, ext) += 1;
        let bundle = match GrubBundle::parse(bytes) {
            Ok(b) => b,
            Err(e) => {
                self.fail(error_code(&e), path);
                return;
            }
        };
        let r = &mut self.report;
        r.totals.bundles_parsed += 1;
        let h = &bundle.header;
        *r.bundle_versions
            .entry(format!("{}.{}", h.version_major, h.version_minor))
            .or_default() += 1;
        let endian = match h.endian {
            Endianness::Little => "little",
            Endianness::Big => "big",
        };
        *r.endianness.entry(endian.to_owned()).or_default() += 1;
        *r.blobs_per_bundle
            .entry(blobs_bucket(bundle.blobs.len() as u64).to_owned())
            .or_default() += 1;
        *r.bundle_sizes
            .entry(size_bucket(bytes.len() as u64).to_owned())
            .or_default() += 1;

        let mut seen_in_bundle: BTreeMap<String, ()> = BTreeMap::new();
        for blob in &bundle.blobs {
            let known = !ModelBinTag::from_fourcc(blob.tag).is_unknown();
            let label = tag_label(blob.tag);
            let stats = bump_capped(&mut r.blob_tags, label);
            stats.known = stats.known || known;
            stats.count += 1;
            *stats
                .versions
                .entry(format!("{}.{}", blob.version_major, blob.version_minor))
                .or_default() += 1;
            let key = if r.blob_tags.contains_key(&tag_label(blob.tag)) {
                tag_label(blob.tag)
            } else {
                OTHER_KEY.to_owned()
            };
            seen_in_bundle.insert(key, ());
            for meta in &blob.metadata {
                let m = bump_capped(&mut r.metadata_tags, tag_label(meta.tag));
                m.count += 1;
                *m.versions.entry(meta.version.to_string()).or_default() += 1;
            }
        }
        for key in seen_in_bundle.into_keys() {
            if let Some(s) = r.blob_tags.get_mut(&key) {
                s.bundles += 1;
            }
        }

        match decode(&bundle) {
            DecodeOutcome::NotDecoded { reason } => {
                *bump_capped(&mut r.decoded.not_decoded, reason) += 1;
            }
            DecodeOutcome::Decoded(model) => {
                r.decoded.bundles_decoded += 1;
                for m in &model.meshes {
                    *bump_capped(&mut r.decoded.vertex_layouts, m.layout.describe()) += 1;
                    if m.skin.is_some() {
                        *r.decoded
                            .max_influences
                            .entry(m.max_influences_used().to_string())
                            .or_default() += 1;
                    }
                }
                let bones = model.skeleton.as_ref().map_or(0, |s| s.bones.len()) as u64;
                *r.decoded
                    .bone_counts
                    .entry(count_bucket(bones).to_owned())
                    .or_default() += 1;
                *r.decoded
                    .morph_target_counts
                    .entry(count_bucket(model.morph_targets.len() as u64).to_owned())
                    .or_default() += 1;
            }
        }
        self.record_path(path, "parsed");
    }

    fn is_candidate_name(&self, name: &str) -> bool {
        name.to_ascii_lowercase().ends_with(".modelbin")
    }

    fn survey_file(&mut self, root: &Path, file: &Path) {
        self.report.totals.files_seen += 1;
        let rel = file
            .strip_prefix(root)
            .unwrap_or(file)
            .to_string_lossy()
            .replace('\\', "/");
        let ext = ext_key(file);
        if self.opts.archives && ext == "zip" {
            self.survey_archive(file, &rel);
            return;
        }
        let by_ext = ext == "modelbin";
        if !by_ext && !(self.opts.all_grub && has_grub_magic(file)) {
            return;
        }
        let size = fs::metadata(file).map(|m| m.len()).unwrap_or(0);
        if size > MAX_SURVEY_FILE_BYTES {
            self.report.totals.candidates += 1;
            *bump_capped(&mut self.report.extensions, ext) += 1;
            self.fail("too_large", rel);
            return;
        }
        match fs::read(file) {
            Ok(bytes) => self.survey_bytes(&bytes, ext, rel),
            Err(_) => {
                self.report.totals.candidates += 1;
                *bump_capped(&mut self.report.extensions, ext) += 1;
                self.fail("io_error", rel);
            }
        }
    }

    fn survey_archive(&mut self, file: &Path, rel: &str) {
        let names = match File::open(file)
            .map_err(|e| e.to_string())
            .and_then(|f| zip::ZipArchive::new(f).map_err(|e| e.to_string()))
        {
            Ok(mut archive) => {
                let mut names = Vec::new();
                for i in 0..archive.len() {
                    if let Ok(entry) = archive.by_index_raw(i) {
                        if let Ok(name) = entry.name() {
                            names.push(name.into_owned());
                        }
                    }
                }
                names
            }
            Err(_) => {
                *self
                    .report
                    .failures
                    .entry("unreadable_archive".to_owned())
                    .or_default() += 1;
                self.record_path(rel.to_owned(), "unreadable_archive");
                return;
            }
        };
        self.report.totals.archives_opened += 1;
        let mut names: Vec<String> = names
            .into_iter()
            .filter(|n| self.opts.all_grub || self.is_candidate_name(n))
            .collect();
        names.sort();
        for name in names {
            let member_path = format!("{rel}!{}", normalize_zip_entry_path(&name));
            let ext = ext_key(Path::new(&name));
            match extract_zip_entry_from_file(file, &name, DEFAULT_MAX_ZIP_ENTRY_BYTES) {
                Ok(bytes) => {
                    if !self.is_candidate_name(&name)
                        && !bytes.starts_with(b"burG")
                        && !bytes.starts_with(b"Grub")
                    {
                        continue;
                    }
                    self.report.totals.archive_members += 1;
                    self.survey_bytes(&bytes, ext, member_path);
                }
                Err(e) => {
                    if !self.is_candidate_name(&name) {
                        continue;
                    }
                    self.report.totals.archive_members += 1;
                    self.report.totals.candidates += 1;
                    *bump_capped(&mut self.report.extensions, ext) += 1;
                    self.fail(error_code(&e), member_path);
                }
            }
        }
    }
}

fn has_grub_magic(file: &Path) -> bool {
    let mut magic = [0u8; 4];
    File::open(file)
        .and_then(|mut f| f.read_exact(&mut magic))
        .is_ok()
        && (&magic == b"burG" || &magic == b"Grub")
}

/// Surveys every candidate file under `root`. Deterministic: files are visited in sorted order
/// and every map is sorted.
#[must_use]
pub fn survey_dir(root: &Path, opts: &SurveyOptions) -> SurveyReport {
    let mut s = Surveyor {
        opts,
        report: SurveyReport {
            schema_version: MESH_SURVEY_SCHEMA_VERSION,
            report: "mesh_survey",
            fablex_version: env!("CARGO_PKG_VERSION"),
            label: opts.label.clone(),
            scope: SurveyScope {
                all_grub: opts.all_grub,
                archives: opts.archives,
            },
            totals: SurveyTotals::default(),
            extensions: BTreeMap::new(),
            bundle_versions: BTreeMap::new(),
            endianness: BTreeMap::new(),
            blob_tags: BTreeMap::new(),
            metadata_tags: BTreeMap::new(),
            blobs_per_bundle: BTreeMap::new(),
            bundle_sizes: BTreeMap::new(),
            failures: BTreeMap::new(),
            decoded: DecodedStats::default(),
            paths: opts.paths.then(Vec::new),
        },
    };
    if root.is_file() {
        let parent = root.parent().unwrap_or(Path::new(""));
        s.survey_file(parent, root);
    } else {
        for file in collect_files_sorted(root) {
            s.survey_file(root, &file);
        }
    }
    s.report
}

/// Human-readable survey summary.
#[must_use]
pub fn render_text(r: &SurveyReport) -> String {
    let mut s = String::new();
    let t = &r.totals;
    if let Some(label) = &r.label {
        let _ = writeln!(s, "Survey: {label}");
    }
    let _ = writeln!(
        s,
        "Files seen: {}  candidates: {}  parsed: {}  failed: {}  archives: {} ({} members)",
        t.files_seen,
        t.candidates,
        t.bundles_parsed,
        t.parse_failures,
        t.archives_opened,
        t.archive_members
    );
    let hist = |s: &mut String, title: &str, m: &BTreeMap<String, u64>| {
        if !m.is_empty() {
            let items: Vec<String> = m.iter().map(|(k, v)| format!("{k}: {v}")).collect();
            let _ = writeln!(s, "{title}: {}", items.join(", "));
        }
    };
    hist(&mut s, "Bundle versions", &r.bundle_versions);
    hist(&mut s, "Byte order", &r.endianness);
    if !r.blob_tags.is_empty() {
        let _ = writeln!(s, "Blob tags:");
        for (tag, st) in &r.blob_tags {
            let versions: Vec<String> = st
                .versions
                .iter()
                .map(|(k, v)| format!("v{k}: {v}"))
                .collect();
            let _ = writeln!(
                s,
                "  {tag}{} {} in {} bundles ({})",
                if st.known { " " } else { "?" },
                st.count,
                st.bundles,
                versions.join(", ")
            );
        }
    }
    if !r.metadata_tags.is_empty() {
        let items: Vec<String> = r
            .metadata_tags
            .iter()
            .map(|(k, v)| format!("{k}: {}", v.count))
            .collect();
        let _ = writeln!(s, "Metadata tags: {}", items.join(", "));
    }
    hist(&mut s, "Blobs per bundle", &r.blobs_per_bundle);
    hist(&mut s, "Bundle sizes", &r.bundle_sizes);
    hist(&mut s, "Failures", &r.failures);
    let _ = writeln!(s, "Decoded: {} bundles", r.decoded.bundles_decoded);
    hist(&mut s, "Not decoded", &r.decoded.not_decoded);
    if let Some(paths) = &r.paths {
        let _ = writeln!(s, "Paths:");
        for p in paths {
            let _ = writeln!(s, "  {}  {}", p.result, p.path);
        }
    }
    s
}

// ---------------------------------------------------------------------------------------------
// survey-diff
// ---------------------------------------------------------------------------------------------

/// One changed counter between two surveys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SurveyChange {
    /// Slash-separated key, such as `blob_tags/Mesh/versions/1.12`.
    pub key: String,
    /// Value in the first report (0 when absent).
    pub a: u64,
    /// Value in the second report (0 when absent).
    pub b: u64,
}

/// `fablex mesh survey-diff` output.
#[derive(Debug, Clone, Serialize)]
pub struct SurveyDiff {
    /// Always 1.
    pub schema_version: u32,
    /// Always `"mesh_survey_diff"`.
    pub report: &'static str,
    /// Label of the first report.
    pub a_label: Option<String>,
    /// Label of the second report.
    pub b_label: Option<String>,
    /// Counters that differ, sorted by key.
    pub changes: Vec<SurveyChange>,
}

const DIFF_SKIP: &[&str] = &[
    "schema_version",
    "fablex_version",
    "label",
    "paths",
    "report",
    "scope",
];

fn flatten(prefix: &str, v: &Value, out: &mut BTreeMap<String, u64>) {
    match v {
        Value::Object(map) => {
            for (k, child) in map {
                if prefix.is_empty() && DIFF_SKIP.contains(&k.as_str()) {
                    continue;
                }
                let key = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}/{k}")
                };
                flatten(&key, child, out);
            }
        }
        Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                out.insert(prefix.to_owned(), u);
            }
        }
        _ => {}
    }
}

/// Compares two survey JSON reports.
pub fn diff_surveys(a: &Value, b: &Value) -> Result<SurveyDiff, String> {
    for (name, v) in [("first", a), ("second", b)] {
        if v.get("report").and_then(Value::as_str) != Some("mesh_survey") {
            return Err(format!(
                "the {name} file is not a `fablex mesh survey --json` report"
            ));
        }
        if v.get("schema_version").and_then(Value::as_u64)
            != Some(u64::from(MESH_SURVEY_SCHEMA_VERSION))
        {
            return Err(format!(
                "the {name} report has an unsupported schema_version"
            ));
        }
    }
    let mut fa = BTreeMap::new();
    let mut fb = BTreeMap::new();
    flatten("", a, &mut fa);
    flatten("", b, &mut fb);
    let mut keys: Vec<&String> = fa.keys().chain(fb.keys()).collect();
    keys.sort();
    keys.dedup();
    let changes = keys
        .into_iter()
        .filter_map(|k| {
            let va = fa.get(k).copied().unwrap_or(0);
            let vb = fb.get(k).copied().unwrap_or(0);
            (va != vb).then(|| SurveyChange {
                key: k.clone(),
                a: va,
                b: vb,
            })
        })
        .collect();
    let label = |v: &Value| v.get("label").and_then(Value::as_str).map(str::to_owned);
    Ok(SurveyDiff {
        schema_version: 1,
        report: "mesh_survey_diff",
        a_label: label(a),
        b_label: label(b),
        changes,
    })
}

/// Human-readable diff.
#[must_use]
pub fn render_diff_text(d: &SurveyDiff) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "Comparing {} -> {}",
        d.a_label.as_deref().unwrap_or("first"),
        d.b_label.as_deref().unwrap_or("second")
    );
    if d.changes.is_empty() {
        let _ = writeln!(s, "No differences.");
    }
    for c in &d.changes {
        let mark = if c.a == 0 {
            "+"
        } else if c.b == 0 {
            "-"
        } else {
            "~"
        };
        let _ = writeln!(s, "{mark} {}: {} -> {}", c.key, c.a, c.b);
    }
    s
}
