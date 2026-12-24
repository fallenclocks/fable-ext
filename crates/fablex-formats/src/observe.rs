//! Typed, read-only observations from supported metadata files, for offline discovery.
//!
//! Each reader turns one file (or one archive member) into a list of [`Fact`]s that an
//! external discovery tool can join: a dialogue choice that requests an action, an action
//! that uses a selector or stops at a data record, the text a key displays, and the schema
//! of a database table. Formats are identified by structure ([`detect_format`] with no file
//! name hint), never by path. Nothing here assumes a particular game's layout: which BXML
//! tags and attributes carry keys comes from caller-supplied [`Rules`].
//!
//! Readers never decrypt, never write, never follow nested archives and never assert a
//! native binding (no `routes_to`, `calls`, `reads` or `writes`). An unsupported or unsafe
//! input yields a [`Reason`] code instead of facts. Reason codes carry no file content, so
//! callers can log them; facts and member paths are private and must stay local.

use serde::{Deserialize, Serialize};

use crate::archive::{extract_zip_entry, parse_zip_archive, ZipCompressionMethod};
use crate::bxml::{BxmlDocument, BxmlNode};
use crate::detect::{detect_format, AssetFormat};
use crate::error::FormatError;
use crate::slt::open_slt_schema;
use crate::str_table::{StrFormatKind, StrTable};

/// Version of every reader in this module. Bump when the facts a reader emits change.
pub const READER_VERSION: &str = "1";

/// Predicates that only a native-code analysis may report. Rules can never produce them.
pub const NATIVE_PREDICATES: &[&str] = &["routes_to", "calls", "reads", "writes"];

/// Outcome of one reader attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// The whole input was read and its facts delivered.
    Supported,
    /// The input is recognized but cannot be read here (format, encryption, nesting).
    Unsupported,
    /// Reading stopped at a limit. No facts are delivered for the input.
    Partial,
    /// Malformed input or an unsafe path.
    Invalid,
}

/// Why an input produced no facts. Codes are stable and contain no file content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// No reader for this structure.
    UnsupportedFormat,
    /// Encrypted content; no keys are bundled and none are derived.
    Encrypted,
    /// An archive inside an archive. Never expanded.
    NestedArchive,
    /// An archive compression method with no reader.
    UnsupportedCompression,
    /// An archive member path is absolute, has a drive, a backslash, `.` or `..`.
    PathEscape,
    /// A file or member is larger than the per-input limit.
    TooLarge,
    /// The total decompressed byte budget is spent.
    ByteBudget,
    /// The fact limit is reached.
    FactLimit,
    /// Nesting is deeper than allowed.
    DepthLimit,
    /// A decoded text field is longer than allowed.
    FieldTooLong,
    /// Structurally broken input.
    Malformed,
    /// The caller cancelled the read.
    Cancelled,
}

impl Reason {
    /// The status a reason implies.
    #[must_use]
    pub fn status(self) -> Status {
        match self {
            Self::UnsupportedFormat
            | Self::Encrypted
            | Self::NestedArchive
            | Self::UnsupportedCompression => Status::Unsupported,
            Self::TooLarge
            | Self::ByteBudget
            | Self::FactLimit
            | Self::DepthLimit
            | Self::Cancelled => Status::Partial,
            Self::PathEscape | Self::FieldTooLong | Self::Malformed => Status::Invalid,
        }
    }
}

/// One reported relation. `scope` is a content domain, a registry and width such as
/// `quest_vm.u16`, or a language tag, depending on the predicate.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Fact {
    /// Key being described.
    pub subject: String,
    /// Relation name.
    pub predicate: String,
    /// Value or destination key.
    pub object: String,
    /// Domain, registry scope or language.
    pub scope: String,
}

/// What one reader produced for one file or archive member.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Extraction {
    /// Reader name such as `bxml`, or `archive` for a refused member.
    pub reader: &'static str,
    /// Normalized member path inside an archive, when the input was a member and its
    /// path was safe. Never set for a [`Reason::PathEscape`] refusal.
    pub member: Option<String>,
    /// Declaration namespace the facts were read in (see [`Rules::domain_for`]).
    pub domain: String,
    /// `uses_selector` values left out because they were not a number that fits the
    /// scope's width. The rest of the file is still delivered.
    pub bad_selectors: usize,
    /// Outcome.
    pub status: Status,
    /// Why there are no facts, when not supported.
    pub reason: Option<Reason>,
    /// Sorted, de-duplicated facts. Empty unless supported.
    pub facts: Vec<Fact>,
}

/// One attribute of a matched BXML node that becomes a fact about the node's key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttrFact {
    /// Attribute name.
    pub attr: String,
    /// Predicate to report, for example `requests`, `uses_selector` or `content_only`.
    pub predicate: String,
    /// Scope. Defaults to the rules' domain. `uses_selector` needs a registry and width.
    #[serde(default)]
    pub scope: Option<String>,
}

/// Selects BXML nodes by tag and names the attribute that holds their key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BxmlRule {
    /// Element tag to match.
    pub tag: String,
    /// Attribute holding the node's key.
    pub key: String,
    /// Attributes reported as typed facts.
    #[serde(default)]
    pub facts: Vec<AttrFact>,
}

/// Language tag for string tables under a path prefix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LanguagePrefix {
    /// Slash-separated relative prefix, matched against `locator` or `locator/member`.
    pub prefix: String,
    /// Language tag such as `en`.
    pub language: String,
}

/// Declaration namespace for files under a path prefix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DomainPrefix {
    /// Slash-separated relative prefix, matched against `locator` or `locator/member`.
    pub prefix: String,
    /// Domain such as `quest` or `ui`.
    pub domain: String,
}

/// Caller-supplied mapping from structure to meaning. Empty rules still read every
/// supported file and report string tables and database schemas.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    /// Default declaration namespace of the content, for example `quest`.
    #[serde(default = "default_domain")]
    pub domain: String,
    /// Per-path domains, for example base game and DLC packages or UI tables. The
    /// longest matching prefix wins; unmatched files use `domain`.
    #[serde(default)]
    pub domains: Vec<DomainPrefix>,
    /// BXML node rules.
    #[serde(default)]
    pub bxml: Vec<BxmlRule>,
    /// String-table languages by path prefix. Unmatched tables use `und`.
    #[serde(default)]
    pub languages: Vec<LanguagePrefix>,
}

fn default_domain() -> String {
    "content".into()
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            domain: default_domain(),
            domains: Vec::new(),
            bxml: Vec::new(),
            languages: Vec::new(),
        }
    }
}

impl Rules {
    /// Reject rules that would assert native bindings or produce empty keys.
    ///
    /// # Errors
    /// Returns a static description of the first problem.
    pub fn validate(&self) -> Result<(), &'static str> {
        let blank = |s: &str| s.trim().is_empty();
        if blank(&self.domain) {
            return Err("rules need a domain");
        }
        for rule in &self.bxml {
            if blank(&rule.tag) || blank(&rule.key) {
                return Err("a BXML rule needs a tag and a key attribute");
            }
            for fact in &rule.facts {
                if blank(&fact.attr) || blank(&fact.predicate) {
                    return Err("a BXML fact needs an attribute and a predicate");
                }
                if NATIVE_PREDICATES.contains(&fact.predicate.as_str()) {
                    return Err("metadata rules cannot report native bindings");
                }
                if matches!(fact.predicate.as_str(), "requests" | "content_only")
                    && fact.scope.is_some()
                {
                    return Err("requests and content_only use the file's domain; leave scope out");
                }
                if fact.predicate == "uses_selector"
                    && !fact
                        .scope
                        .as_deref()
                        .and_then(|s| s.rsplit_once('.'))
                        .is_some_and(|(r, w)| {
                            !r.is_empty() && matches!(w, "u8" | "u16" | "u32" | "u64")
                        })
                {
                    return Err("uses_selector needs a registry.width scope such as quest_vm.u16");
                }
            }
        }
        for d in &self.domains {
            if blank(&d.prefix) || blank(&d.domain) {
                return Err("a domain prefix needs a prefix and a domain");
            }
        }
        for lang in &self.languages {
            if blank(&lang.prefix) || blank(&lang.language) {
                return Err("a language prefix needs a prefix and a tag");
            }
        }
        Ok(())
    }

    /// Domain for an installation-relative path (or `locator/member`).
    #[must_use]
    pub fn domain_for(&self, path: &str) -> &str {
        self.domains
            .iter()
            .filter(|d| path.starts_with(&d.prefix))
            .max_by_key(|d| d.prefix.len())
            .map_or(self.domain.as_str(), |d| d.domain.as_str())
    }

    fn language(&self, path: &str) -> &str {
        self.languages
            .iter()
            .filter(|l| path.starts_with(&l.prefix))
            .max_by_key(|l| l.prefix.len())
            .map_or("und", |l| l.language.as_str())
    }
}

/// Resource limits for one export.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Largest file or member read, in bytes.
    pub input_bytes: usize,
    /// Total bytes read plus decompressed across the export.
    pub total_bytes: u64,
    /// Total facts across the export.
    pub facts: usize,
    /// Deepest BXML node or member path.
    pub depth: usize,
    /// Longest decoded text field, in bytes.
    pub field_bytes: usize,
    /// Most members examined per archive.
    pub members: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            input_bytes: 64 * 1024 * 1024,
            total_bytes: 4 * 1024 * 1024 * 1024,
            // Sledgehammer's importer accepts at most 65,536 sources plus records.
            facts: 65_536,
            depth: 32,
            field_bytes: 4096,
            members: 65_536,
        }
    }
}

/// Running totals shared by every reader call of one export.
#[derive(Debug, Default)]
pub struct Budget {
    /// Bytes read or decompressed so far.
    pub bytes: u64,
    /// Facts delivered so far.
    pub facts: usize,
}

/// Read one file's bytes. `path` is its installation-relative, slash-separated path; it
/// is used only to pick a string-table language, never to identify the format. An archive
/// yields one extraction per member; any other input yields exactly one.
pub fn observe(
    bytes: &[u8],
    path: &str,
    rules: &Rules,
    limits: &Limits,
    budget: &mut Budget,
    cancelled: &dyn Fn() -> bool,
) -> Vec<Extraction> {
    if cancelled() {
        return vec![refused("file", None, Reason::Cancelled)];
    }
    if bytes.len() > limits.input_bytes {
        return vec![refused("file", None, Reason::TooLarge)];
    }
    if !charge(budget, limits, bytes.len()) {
        return vec![refused("file", None, Reason::ByteBudget)];
    }
    match detect_format(bytes, None) {
        AssetFormat::ZipArchive => observe_zip(bytes, path, rules, limits, budget, cancelled),
        _ => vec![observe_one(bytes, path, None, rules, limits, budget)],
    }
}

fn charge(budget: &mut Budget, limits: &Limits, n: usize) -> bool {
    let total = budget.bytes.saturating_add(n as u64);
    if total > limits.total_bytes {
        return false;
    }
    budget.bytes = total;
    true
}

fn refused(reader: &'static str, member: Option<String>, reason: Reason) -> Extraction {
    Extraction {
        reader,
        member,
        domain: String::new(),
        bad_selectors: 0,
        status: reason.status(),
        reason: Some(reason),
        facts: Vec::new(),
    }
}

/// Normalize an archive member path, or `None` if it could leave its package.
#[must_use]
pub fn safe_member_path(name: &str, depth: usize) -> Option<String> {
    if name.is_empty()
        || name.contains(['\\', ':', '\0'])
        || name.starts_with('/')
        || name.split('/').count() > depth
        || name.split('/').any(|p| matches!(p, "" | "." | ".."))
    {
        return None;
    }
    Some(name.to_owned())
}

fn observe_zip(
    bytes: &[u8],
    path: &str,
    rules: &Rules,
    limits: &Limits,
    budget: &mut Budget,
    cancelled: &dyn Fn() -> bool,
) -> Vec<Extraction> {
    let summary = match parse_zip_archive(bytes) {
        Ok(summary) => summary,
        Err(e) => return vec![refused("archive", None, reason_for(&e))],
    };
    let mut out = Vec::new();
    for (index, entry) in summary.entries.iter().enumerate() {
        if index >= limits.members {
            out.push(refused("archive", None, Reason::FactLimit));
            break;
        }
        if cancelled() {
            out.push(refused("archive", None, Reason::Cancelled));
            break;
        }
        if entry.name.ends_with('/') && entry.uncompressed_size == 0 {
            continue; // Directory marker.
        }
        let member = match safe_member_path(&entry.name, limits.depth) {
            Some(m) if !entry.has_suspicious_path => m,
            _ => {
                // The unsafe name is not recorded anywhere.
                out.push(refused("archive", None, Reason::PathEscape));
                continue;
            }
        };
        if entry.is_encrypted {
            out.push(refused("archive", Some(member), Reason::Encrypted));
            continue;
        }
        if let ZipCompressionMethod::Other(_) = entry.compression_method {
            out.push(refused(
                "archive",
                Some(member),
                Reason::UnsupportedCompression,
            ));
            continue;
        }
        if entry.uncompressed_size > limits.input_bytes as u64 {
            out.push(refused("archive", Some(member), Reason::TooLarge));
            continue;
        }
        if budget
            .bytes
            .saturating_add(entry.uncompressed_size)
            .gt(&limits.total_bytes)
        {
            out.push(refused("archive", Some(member), Reason::ByteBudget));
            continue;
        }
        let data = match extract_zip_entry(bytes, &entry.name, limits.input_bytes) {
            Ok(data) => data,
            Err(e) => {
                out.push(refused("archive", Some(member), reason_for(&e)));
                continue;
            }
        };
        if !charge(budget, limits, data.len()) {
            out.push(refused("archive", Some(member), Reason::ByteBudget));
            continue;
        }
        let full = format!("{path}/{member}");
        out.push(observe_one(
            &data,
            &full,
            Some(member),
            rules,
            limits,
            budget,
        ));
    }
    out
}

fn reason_for(e: &FormatError) -> Reason {
    match e {
        FormatError::EncryptedNoKeys { .. } => Reason::Encrypted,
        FormatError::DepthLimitExceeded { .. } => Reason::DepthLimit,
        FormatError::UnsupportedVersion { .. } => Reason::UnsupportedFormat,
        FormatError::BoundsOverflow { .. } => Reason::TooLarge,
        _ => Reason::Malformed,
    }
}

fn observe_one(
    bytes: &[u8],
    path: &str,
    member: Option<String>,
    rules: &Rules,
    limits: &Limits,
    budget: &mut Budget,
) -> Extraction {
    let domain = rules.domain_for(path);
    let mut bad_selectors = 0;
    let (reader, result) = match detect_format(bytes, None) {
        AssetFormat::Bxml => (
            "bxml",
            read_bxml(bytes, rules, domain, limits, &mut bad_selectors),
        ),
        AssetFormat::StrTable => ("str", read_str(bytes, rules.language(path))),
        AssetFormat::SltSqlite => ("slt", read_slt(bytes, domain)),
        AssetFormat::ZipArchive | AssetFormat::MiniZip if member.is_some() => {
            ("archive", Err(Reason::NestedArchive))
        }
        _ => ("file", Err(Reason::UnsupportedFormat)),
    };
    let facts = match result.and_then(|facts| finish(facts, limits, budget)) {
        Ok(facts) => facts,
        Err(reason) => return refused(reader, member, reason),
    };
    Extraction {
        reader,
        member,
        domain: domain.to_owned(),
        bad_selectors,
        status: Status::Supported,
        reason: None,
        facts,
    }
}

fn finish(mut facts: Vec<Fact>, limits: &Limits, budget: &mut Budget) -> Result<Vec<Fact>, Reason> {
    facts.sort();
    facts.dedup();
    let blank = |s: &str| s.trim().is_empty() || s.contains('\0');
    if facts.iter().any(|f| {
        [&f.subject, &f.predicate, &f.object, &f.scope]
            .iter()
            .any(|s| s.len() > limits.field_bytes)
    }) {
        return Err(Reason::FieldTooLong);
    }
    // Empty keys or values cannot be joined; leave them out rather than fail the file.
    facts.retain(|f| {
        ![&f.subject, &f.predicate, &f.object, &f.scope]
            .iter()
            .any(|s| blank(s))
    });
    if budget.facts.saturating_add(facts.len()) > limits.facts {
        return Err(Reason::FactLimit);
    }
    budget.facts += facts.len();
    Ok(facts)
}

/// Canonical selector text for a registry scope such as `quest_vm.u16`: `0x` and
/// upper-case hex padded to the width. Accepts `0x` hex or plain decimal input.
#[must_use]
pub fn canonical_selector(value: &str, scope: &str) -> Option<String> {
    let digits = match scope.rsplit_once('.')? {
        ("", _) => return None,
        (_, "u8") => 2,
        (_, "u16") => 4,
        (_, "u32") => 8,
        (_, "u64") => 16,
        _ => return None,
    };
    let number = match value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        Some(hex) if !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()) => {
            let hex = hex.trim_start_matches('0');
            if hex.len() > digits {
                return None;
            }
            u64::from_str_radix(if hex.is_empty() { "0" } else { hex }, 16).ok()?
        }
        Some(_) => return None,
        None if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) => {
            value.parse().ok()?
        }
        None => return None,
    };
    let bits = digits * 4;
    if bits < 64 && number >> bits != 0 {
        return None;
    }
    Some(format!("0x{number:0digits$X}"))
}

fn read_bxml(
    bytes: &[u8],
    rules: &Rules,
    domain: &str,
    limits: &Limits,
    bad_selectors: &mut usize,
) -> Result<Vec<Fact>, Reason> {
    let doc = BxmlDocument::from_bytes(bytes).map_err(|e| reason_for(&e))?;
    let mut facts = Vec::new();
    let mut keys = std::collections::BTreeSet::new();
    let mut matched = Vec::new();
    walk(&doc.root, &mut Vec::new(), rules, limits, &mut matched)?;
    for (node, rule, ancestry) in &matched {
        let Some(key) = node.attr(&rule.key) else {
            continue;
        };
        keys.insert(key.to_owned());
        facts.push(Fact {
            subject: key.to_owned(),
            predicate: "bxml.ancestry".into(),
            object: ancestry.clone(),
            scope: domain.to_owned(),
        });
        for fact in &rule.facts {
            let Some(value) = node.attr(&fact.attr) else {
                continue;
            };
            let scope = fact.scope.clone().unwrap_or_else(|| domain.to_owned());
            let object = if fact.predicate == "uses_selector" {
                match canonical_selector(value, &scope) {
                    Some(selector) => selector,
                    None => {
                        *bad_selectors += 1;
                        continue;
                    }
                }
            } else {
                value.to_owned()
            };
            facts.push(Fact {
                subject: key.to_owned(),
                predicate: fact.predicate.clone(),
                object,
                scope,
            });
        }
    }
    // Recurring IDs: an unmapped attribute whose value is another matched node's key.
    for (node, rule, _) in &matched {
        let Some(key) = node.attr(&rule.key) else {
            continue;
        };
        for attr in &node.attributes {
            let mapped = attr.name == rule.key || rule.facts.iter().any(|f| f.attr == attr.name);
            if !mapped && attr.value != key && keys.contains(&attr.value) {
                facts.push(Fact {
                    subject: key.to_owned(),
                    predicate: "references".into(),
                    object: attr.value.clone(),
                    scope: domain.to_owned(),
                });
            }
        }
    }
    Ok(facts)
}

type Matched<'a> = (&'a BxmlNode, &'a BxmlRule, String);

fn walk<'a>(
    node: &'a BxmlNode,
    path: &mut Vec<&'a str>,
    rules: &'a Rules,
    limits: &Limits,
    out: &mut Vec<Matched<'a>>,
) -> Result<(), Reason> {
    if path.len() >= limits.depth {
        return Err(Reason::DepthLimit);
    }
    if let Some(rule) = rules.bxml.iter().find(|r| r.tag == node.tag) {
        out.push((node, rule, path.join("/")));
    }
    path.push(&node.tag);
    for child in &node.children {
        walk(child, path, rules, limits, out)?;
    }
    path.pop();
    Ok(())
}

fn read_str(bytes: &[u8], language: &str) -> Result<Vec<Fact>, Reason> {
    let table = StrTable::from_bytes(bytes).map_err(|e| reason_for(&e))?;
    let digits = match table.dialect {
        StrFormatKind::ForzaLsbl | StrFormatKind::ForzaLsb2 => 4,
        StrFormatKind::ForzaNamed => 8,
        StrFormatKind::FstrUtf8 | StrFormatKind::FstrUtf16Le => 16,
    };
    Ok(table
        .entries
        .iter()
        .map(|e| Fact {
            subject: e
                .key
                .clone()
                .unwrap_or_else(|| format!("str.0x{:0digits$X}", e.key_hash)),
            predicate: "display_text".into(),
            object: e.value.clone(),
            scope: language.to_owned(),
        })
        .collect())
}

fn read_slt(bytes: &[u8], domain: &str) -> Result<Vec<Fact>, Reason> {
    let schema = open_slt_schema(bytes).map_err(|e| reason_for(&e))?;
    let mut facts = Vec::new();
    for table in &schema.tables {
        let subject = format!("table.{}", table.name);
        for column in &table.columns {
            facts.push(Fact {
                subject: subject.clone(),
                predicate: "slt.column".into(),
                object: column.name.clone(),
                scope: domain.to_owned(),
            });
        }
        for key in &table.primary_keys {
            facts.push(Fact {
                subject: subject.clone(),
                predicate: "slt.primary_key".into(),
                object: key.clone(),
                scope: domain.to_owned(),
            });
        }
    }
    Ok(facts)
}
