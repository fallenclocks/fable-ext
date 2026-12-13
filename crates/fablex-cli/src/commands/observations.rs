//! `fablex observations`: export typed metadata observations for Sledgehammer's offline
//! discovery (`sledgehammer-discover index --observations <file>`), and check an exchange.
//!
//! This is a developer adapter. It reads a game folder with the game closed, never writes
//! inside it, and writes one private JSON file elsewhere. The file holds game keys and text,
//! so it must stay on the developer's machine. Everything printed to the terminal is counts
//! and reason codes only, never paths, keys or text.
//!
//! The exchange schema is pinned: [`SCHEMA_FAMILY`] major [`SCHEMA_MAJOR`], minors up to
//! [`SCHEMA_MINOR`]. Minor 1 adds `member` to a source. Another major is refused. The
//! importer on the Sledgehammer side applies the same rule; both repositories test the
//! same synthetic example.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use forzatech_formats::observe::{
    canonical_selector, observe, Budget, Extraction, Limits, Reason, Rules, Status,
    NATIVE_PREDICATES, READER_VERSION,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::cli::{ObservationsArgs, ObservationsCommand};

/// Schema family shared with Sledgehammer.
pub const SCHEMA_FAMILY: &str = "sledgehammer.observations";
/// The only supported major version.
pub const SCHEMA_MAJOR: u32 = 1;
/// Newest supported minor version.
pub const SCHEMA_MINOR: u32 = 1;
/// Schema of the counts-only report printed with `--json`.
pub const REPORT_SCHEMA: &str = "fablex.observations-report/1";

const MAX_FILES: usize = 1_000_000;
/// Sledgehammer's importer refuses a document with more sources plus records.
pub const IMPORTER_ENTRIES: usize = 65_536;
/// Sledgehammer's importer refuses a document, or its canonical form, past this size.
pub const IMPORTER_BYTES: usize = 16 * 1024 * 1024;
/// Sledgehammer's limits on one text field and on path components.
const FIELD_BYTES: usize = 4096;
const PATH_DEPTH: usize = 32;
const MAX_EXCHANGE_BYTES: u64 = 256 * 1024 * 1024;

/// A source occurrence in the exchange.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    /// Document-local alias.
    pub id: String,
    /// `content` for everything this adapter writes.
    pub kind: String,
    /// Installation-relative, slash-separated path of the file or package.
    pub locator: String,
    /// SHA-256 of the file at `locator`.
    pub sha256: String,
    /// Reader that supplied the facts.
    pub reader: String,
    /// Reader version.
    pub version: String,
    /// Declaration namespace.
    pub domain: String,
    /// Archive member inside the package, schema 1.1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member: Option<String>,
}

/// One fact in the exchange.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    /// Document-local alias.
    pub id: String,
    /// Owning source alias.
    pub source: String,
    /// Key being described.
    pub subject: String,
    /// Relation.
    pub predicate: String,
    /// Value or destination.
    pub object: String,
    /// Domain, registry scope or language.
    pub scope: String,
}

/// The exchange envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exchange {
    /// `sledgehammer.observations/MAJOR[.MINOR]`.
    pub schema: String,
    /// Always false here: a fixture can never describe a real build.
    pub fixture: bool,
    /// SHA-256 of the selected main EXE.
    pub build: String,
    /// Source occurrences.
    pub sources: Vec<Source>,
    /// Facts.
    pub records: Vec<Record>,
}

/// Parse `sledgehammer.observations/MAJOR[.MINOR]`. A missing minor is 0.
#[must_use]
pub fn schema_version(schema: &str) -> Option<(u32, u32)> {
    let version = schema.strip_prefix(SCHEMA_FAMILY)?.strip_prefix('/')?;
    let (major, minor) = version.split_once('.').unwrap_or((version, "0"));
    let number = |s: &str| {
        (!s.is_empty() && s.len() <= 9 && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse().ok())
            .flatten()
    };
    Some((number(major)?, number(minor)?))
}

/// A refused exchange. `code` is stable and carries no content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExchangeError {
    /// Reason code such as `unsupported_major`.
    pub code: &'static str,
}

impl std::fmt::Display for ExchangeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "observation exchange refused: {}", self.code)
    }
}

impl std::error::Error for ExchangeError {}

fn refuse(code: &'static str) -> ExchangeError {
    ExchangeError { code }
}

fn safe_relative(path: &str) -> bool {
    path.len() <= FIELD_BYTES
        && path.split('/').count() <= PATH_DEPTH
        && !path.contains(['\\', ':', '\0'])
        && !path.starts_with('/')
        && !path.split('/').any(|p| matches!(p, "" | "." | ".."))
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Parse and structurally check an exchange: pinned schema, digests, safe locators and
/// members, resolvable sources and consistent IDs. It does not check that the sources still
/// match an installation; the importer does that against its own inventory.
///
/// # Errors
/// Returns a reason code for the first problem found.
pub fn check_exchange(bytes: &[u8]) -> Result<Exchange, ExchangeError> {
    // Read the version first so a future major is "unsupported", not "malformed".
    #[derive(Deserialize)]
    struct Head {
        schema: String,
    }
    let head: Head = serde_json::from_slice(bytes).map_err(|_| refuse("malformed"))?;
    let minor = match schema_version(&head.schema) {
        Some((SCHEMA_MAJOR, minor)) if minor <= SCHEMA_MINOR => minor,
        Some((SCHEMA_MAJOR, _)) => return Err(refuse("unsupported_minor")),
        Some(_) => return Err(refuse("unsupported_major")),
        None => return Err(refuse("unsupported_schema")),
    };
    let doc: Exchange = serde_json::from_slice(bytes).map_err(|_| refuse("malformed"))?;
    if doc.sources.len() + doc.records.len() > IMPORTER_ENTRIES
        || canonical_estimate(bytes.len(), &doc) > IMPORTER_BYTES
    {
        return Err(refuse("exchange_too_large"));
    }
    if doc.fixture {
        return Err(refuse("fixture"));
    }
    if !is_sha256(&doc.build) {
        return Err(refuse("bad_build"));
    }
    let mut sources = BTreeMap::new();
    for s in &doc.sources {
        if !is_sha256(&s.sha256) || !safe_relative(&s.locator) {
            return Err(refuse("unsafe_source"));
        }
        if let Some(member) = &s.member {
            if minor < 1 {
                return Err(refuse("member_needs_1_1"));
            }
            if !safe_relative(member) {
                return Err(refuse("path_escape"));
            }
        }
        if [&s.id, &s.kind, &s.reader, &s.version, &s.domain]
            .iter()
            .any(|f| f.trim().is_empty())
        {
            return Err(refuse("malformed"));
        }
        if sources.insert(&s.id, s).is_some_and(|old| old != s) {
            return Err(refuse("conflicting_id"));
        }
    }
    let mut records = BTreeMap::new();
    for r in &doc.records {
        let Some(source) = sources.get(&r.source) else {
            return Err(refuse("dangling_source"));
        };
        if [&r.id, &r.subject, &r.predicate, &r.object, &r.scope]
            .iter()
            .any(|f| f.trim().is_empty() || f.len() > FIELD_BYTES)
        {
            return Err(refuse("malformed"));
        }
        // The importer rejects the whole document for either of these.
        match r.predicate.as_str() {
            "uses_selector"
                if !r.object.starts_with("0x")
                    || canonical_selector(&r.object, &r.scope).is_none() =>
            {
                return Err(refuse("bad_selector"));
            }
            "requests" | "content_only" if r.scope != source.domain => {
                return Err(refuse("scope_not_domain"));
            }
            _ => (),
        }
        if source.kind == "content" && NATIVE_PREDICATES.contains(&r.predicate.as_str()) {
            return Err(refuse("native_from_content"));
        }
        if records.insert(&r.id, r).is_some_and(|old| old != r) {
            return Err(refuse("conflicting_id"));
        }
    }
    Ok(doc)
}

/// Upper bound on the importer's canonical form, where every source and record ID
/// and every source reference becomes a 64-digit key.
fn canonical_estimate(len: usize, doc: &Exchange) -> usize {
    len + doc.sources.len() * 64 + doc.records.len() * 128
}

/// Counts-only summary of an export or check. Safe to print and share.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Summary {
    /// Report schema.
    pub schema: &'static str,
    /// Files examined, excluding the selected EXE.
    pub files: usize,
    /// Sources in the exchange.
    pub sources: usize,
    /// Records in the exchange.
    pub records: usize,
    /// Reader attempts by reader name.
    pub readers: BTreeMap<String, usize>,
    /// Reader attempts by status.
    pub statuses: BTreeMap<String, usize>,
    /// Refusals by reason code.
    pub reasons: BTreeMap<String, usize>,
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn code(value: impl Serialize) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Inputs for [`export`].
#[derive(Debug, Clone)]
pub struct ExportOptions<'a> {
    /// Game folder.
    pub root: &'a Path,
    /// Selected main EXE (inside or outside the root).
    pub exe: &'a Path,
    /// Mapping rules.
    pub rules: &'a Rules,
    /// Resource limits.
    pub limits: Limits,
}

/// Read every supported file under `root` and build the exchange in memory.
///
/// # Errors
/// Fails on unreadable roots, an unreadable EXE, invalid rules or too many files.
pub fn export(options: &ExportOptions<'_>) -> Result<(Exchange, Summary), String> {
    options.rules.validate().map_err(str::to_owned)?;
    let root = fs::canonicalize(options.root).map_err(|e| format!("game folder: {e}"))?;
    let exe = fs::canonicalize(options.exe).map_err(|e| format!("main EXE: {e}"))?;
    let build = sha256_hex(&fs::read(&exe).map_err(|e| format!("main EXE: {e}"))?);
    let mut files = Vec::new();
    let mut summary = Summary {
        schema: REPORT_SCHEMA,
        ..Summary::default()
    };
    collect(&root, &root, &exe, &mut files, &mut summary)?;
    let mut budget = Budget::default();
    let never = || false;
    let mut found: BTreeMap<Source, BTreeSet<(String, String, String, String)>> = BTreeMap::new();
    for (path, locator) in &files {
        summary.files += 1;
        let mut tally = |e: &Extraction| {
            *summary.readers.entry(e.reader.to_owned()).or_default() += 1;
            *summary.statuses.entry(code(e.status)).or_default() += 1;
            if let Some(reason) = e.reason {
                *summary.reasons.entry(code(reason)).or_default() += 1;
            }
            if e.bad_selectors > 0 {
                *summary.reasons.entry("bad_selector".into()).or_default() += e.bad_selectors;
            }
        };
        let len = fs::metadata(path).map(|m| m.len()).unwrap_or(u64::MAX);
        if len > options.limits.input_bytes as u64 {
            tally(&refusal(Reason::TooLarge));
            continue;
        }
        let Ok(bytes) = fs::read(path) else {
            *summary.reasons.entry("unreadable".into()).or_default() += 1;
            continue;
        };
        let digest = sha256_hex(&bytes);
        for e in observe(
            &bytes,
            locator,
            options.rules,
            &options.limits,
            &mut budget,
            &never,
        ) {
            tally(&e);
            if e.status != Status::Supported || e.facts.is_empty() {
                continue;
            }
            let source = Source {
                id: String::new(),
                kind: "content".into(),
                locator: locator.clone(),
                sha256: digest.clone(),
                reader: format!("fablex.{}", e.reader),
                version: READER_VERSION.into(),
                domain: e.domain.clone(),
                member: e.member.clone(),
            };
            let rows = found.entry(source).or_default();
            for f in e.facts {
                rows.insert((f.subject, f.predicate, f.object, f.scope));
            }
        }
    }
    // A partial export would look complete to the importer. Refuse it instead.
    for stop in [Reason::ByteBudget, Reason::FactLimit, Reason::Cancelled] {
        if summary.reasons.contains_key(&code(stop)) {
            return Err(format!("export incomplete: {}", code(stop)));
        }
    }
    let members = found.keys().any(|s| s.member.is_some());
    let mut doc = Exchange {
        schema: format!("{SCHEMA_FAMILY}/{}", if members { "1.1" } else { "1" }),
        fixture: false,
        build,
        sources: Vec::new(),
        records: Vec::new(),
    };
    for (index, (mut source, rows)) in found.into_iter().enumerate() {
        source.id = format!("s{}", index + 1);
        for (subject, predicate, object, scope) in rows {
            doc.records.push(Record {
                id: format!("r{}", doc.records.len() + 1),
                source: source.id.clone(),
                subject,
                predicate,
                object,
                scope,
            });
        }
        doc.sources.push(source);
    }
    summary.sources = doc.sources.len();
    summary.records = doc.records.len();
    let len = to_bytes(&doc)?.len();
    if summary.sources + summary.records > IMPORTER_ENTRIES
        || canonical_estimate(len, &doc) > IMPORTER_BYTES
    {
        return Err(
            "export incomplete: exchange_too_large (narrow --rules or export a smaller folder)"
                .into(),
        );
    }
    Ok((doc, summary))
}

fn refusal(reason: Reason) -> Extraction {
    Extraction {
        reader: "file",
        member: None,
        domain: String::new(),
        bad_selectors: 0,
        status: reason.status(),
        reason: Some(reason),
        facts: Vec::new(),
    }
}

fn collect(
    root: &Path,
    dir: &Path,
    exe: &Path,
    out: &mut Vec<(PathBuf, String)>,
    summary: &mut Summary,
) -> Result<(), String> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|e| format!("game folder: {e}"))?
        .filter_map(Result::ok)
        .collect();
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            *summary.reasons.entry("link_skipped".into()).or_default() += 1;
        } else if meta.is_dir() {
            collect(root, &path, exe, out, summary)?;
        } else if meta.is_file() && path != exe {
            let locator = path
                .strip_prefix(root)
                .ok()
                .and_then(|p| {
                    p.components()
                        .map(|c| c.as_os_str().to_str())
                        .collect::<Option<Vec<_>>>()
                })
                .map(|parts| parts.join("/"))
                .filter(|l| safe_relative(l));
            match locator {
                Some(locator) => out.push((path, locator)),
                None => {
                    *summary
                        .reasons
                        .entry("unsupported_path".into())
                        .or_default() += 1
                }
            }
            if out.len() > MAX_FILES {
                return Err("too many files under the game folder".into());
            }
        }
    }
    Ok(())
}

/// Serialize deterministically: two-space JSON with a trailing newline.
///
/// # Errors
/// Only on serializer failure.
pub fn to_bytes(doc: &Exchange) -> Result<Vec<u8>, String> {
    let mut bytes = serde_json::to_vec_pretty(doc).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn inside(path: &Path, root: &Path) -> bool {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    let dir = parent.map_or_else(|| Path::new(".").to_path_buf(), Path::to_path_buf);
    match (fs::canonicalize(dir), fs::canonicalize(root)) {
        (Ok(dir), Ok(root)) => dir.starts_with(root),
        _ => false,
    }
}

fn print(summary: &Summary, json: bool) -> Result<(), String> {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(summary).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "{} files, {} sources, {} records",
            summary.files, summary.sources, summary.records
        );
        for (reason, n) in &summary.reasons {
            println!("  {reason}: {n}");
        }
    }
    Ok(())
}

/// Run `fablex observations ...`.
///
/// # Errors
/// Returns a message without game content.
pub fn execute(args: &ObservationsArgs) -> Result<(), String> {
    match &args.command {
        ObservationsCommand::Export {
            root,
            exe,
            out,
            rules,
            json,
        } => {
            if inside(out, root) {
                return Err(
                    "refusing to write inside the game folder; pick --out elsewhere".into(),
                );
            }
            let rules = match rules {
                Some(path) => {
                    serde_json::from_slice(&fs::read(path).map_err(|e| format!("rules file: {e}"))?)
                        .map_err(|_| "rules file is not valid rules JSON".to_owned())?
                }
                None => Rules::default(),
            };
            let (doc, summary) = export(&ExportOptions {
                root,
                exe,
                rules: &rules,
                limits: Limits::default(),
            })?;
            let bytes = to_bytes(&doc)?;
            // Check our own output with the same rules as any consumer.
            check_exchange(&bytes).map_err(|e| e.to_string())?;
            let tmp = out.with_extension("tmp");
            fs::write(&tmp, &bytes).map_err(|e| format!("output: {e}"))?;
            fs::rename(&tmp, out).map_err(|e| format!("output: {e}"))?;
            print(&summary, *json)
        }
        ObservationsCommand::Check { file, json } => {
            let mut bytes = Vec::new();
            fs::File::open(file)
                .map_err(|e| format!("exchange: {e}"))?
                .take(MAX_EXCHANGE_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| format!("exchange: {e}"))?;
            if bytes.len() as u64 > MAX_EXCHANGE_BYTES {
                return Err(refuse("too_large").to_string());
            }
            let doc = check_exchange(&bytes).map_err(|e| e.to_string())?;
            let mut summary = Summary {
                schema: REPORT_SCHEMA,
                sources: doc.sources.len(),
                records: doc.records.len(),
                ..Summary::default()
            };
            for s in &doc.sources {
                *summary.readers.entry(s.reader.clone()).or_default() += 1;
            }
            print(&summary, *json)
        }
    }
}
