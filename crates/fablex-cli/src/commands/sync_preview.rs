//! `fablex sync-preview`: Sledgehammer Desktop `package-sync-v1` read-only sync checker.
//!
//! Validates a staged Sledgehammer portable address package (`manifest.json` + `table.shrt`)
//! against the pinned manifest digest, target executable, optional parent release manifest,
//! optional feature requirements, and the checkout's baseline `fablex-ids.json`.
//!
//! Writes the validated candidate `IdTable` strictly to `--out-candidate` (never modifying
//! `--baseline` or touching git) and prints a pure `sledgehammer.sync-preview/1` JSON summary
//! on stdout.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Path, PathBuf};

use fablex_addrlib::{
    discover, rtti::undecorate_type_name, table::is_valid_id_name, table::is_valid_sha256,
    BuildEntry, FieldSpec, IdEntry, IdKind, IdTable, PeImage, RipOperand, Rva, Signature,
    MAX_FIELD_OFFSET,
};
use fablex_bridge_api::ValueType;
use serde::{Deserialize, Serialize};
use sledgehammer_scan::shrt::ShrtTable;

use crate::cli::SyncPreviewArgs;
use crate::commands::addrlib::sha256_hex;

/// Sledgehammer Desktop sync preview schema identifier.
pub const SYNC_PREVIEW_SCHEMA: &str = "sledgehammer.sync-preview/1";
/// Supported Sledgehammer Desktop sync protocol identifier.
pub const SYNC_PROTOCOL: &str = "package-sync-v1";
/// Framework identifier matching `id = "fable-ext"` in `sledgehammer.toml`.
pub const FRAMEWORK_ID: &str = "fable-ext";

const PACKAGE_SCHEMA: &str = "sledgehammer.address-package/1";
const PACKAGE_TARGET: &str = "x86_64-pc-windows-msvc";
const FIELD_SPECS_SCHEMA: &str = "sledgehammer.field-specs/1";

const MAX_JSON_BYTES: u64 = 16 << 20;
const MAX_PAYLOAD_BYTES: u64 = 32 << 20;
const MAX_REQUIREMENTS_BYTES: u64 = 4 << 20;
const MAX_WARNINGS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum PackageStatus {
    Available,
    Held,
    Retired,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PackageSymbol {
    key: String,
    id: u64,
    kind: IdKind,
    domain: String,
    contract_revision: u32,
    status: PackageStatus,
    owner: Option<String>,
    width: Option<u64>,
    record_sha256: Option<String>,
    contract_sha256: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PackageManifest {
    schema: String,
    library: String,
    release: u32,
    parent_sha256: Option<String>,
    build: String,
    database_sha256: String,
    target: String,
    payload_sha256: String,
    symbols: Vec<PackageSymbol>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FieldSpecSidecarEntry {
    owner: String,
    #[serde(rename = "type")]
    value_type: ValueType,
    width: u64,
    offset: u32,
    signatures: Vec<Signature>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FieldSpecsSidecar {
    schema: String,
    library: String,
    build: String,
    fields: BTreeMap<String, FieldSpecSidecarEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Requirements {
    library: String,
    features: Vec<Feature>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Feature {
    name: String,
    dependencies: Vec<Dependency>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Dependency {
    key: Option<String>,
    id: Option<u64>,
    kind: IdKind,
    domain: String,
    contract_revision: u32,
    #[serde(default)]
    contract_sha256: Option<String>,
    #[serde(default)]
    optional: bool,
}

#[derive(Debug, Default, Serialize)]
struct SyncDiff {
    added: Vec<String>,
    moved: Vec<String>,
    restored: Vec<String>,
    held: Vec<String>,
    unchanged: Vec<String>,
}

#[derive(Debug, Serialize)]
struct SyncPreviewReport {
    schema: &'static str,
    protocol: &'static str,
    framework: &'static str,
    library: String,
    build: String,
    release: u32,
    manifest_sha256: String,
    payload_sha256: String,
    baseline_sha256: String,
    candidate_sha256: String,
    table_revision: u32,
    min_reader: u32,
    diff: SyncDiff,
    warnings: Vec<String>,
}

fn digest_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn is_valid_package_ident(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
}

fn is_valid_domain(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && !s.bytes().any(|b| b.is_ascii_uppercase())
        && is_valid_package_ident(s)
}

fn read_bounded(path: &Path, limit: u64, label: &str) -> Result<Vec<u8>, String> {
    let file = File::open(path)
        .map_err(|e| format!("failed to open {label} ({}): {e}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("failed to read {label} ({}): {e}", path.display()))?;
    if bytes.is_empty() {
        return Err(format!("{label} ({}) is empty", path.display()));
    }
    if bytes.len() as u64 > limit {
        return Err(format!(
            "{label} ({}) exceeds {} MiB limit",
            path.display(),
            limit >> 20
        ));
    }
    Ok(bytes)
}

fn resolve_path_for_collision(path: &Path) -> Result<PathBuf, String> {
    if let Ok(canon) = fs::canonicalize(path) {
        return Ok(canon);
    }
    let abs =
        std::path::absolute(path).map_err(|e| format!("invalid path {}: {e}", path.display()))?;
    let Some(name) = abs.file_name() else {
        return Ok(abs);
    };
    if let Some(parent) = abs.parent() {
        if let Ok(canon_parent) = fs::canonicalize(parent) {
            return Ok(canon_parent.join(name));
        }
    }
    Ok(abs)
}

fn ensure_safe_out_candidate(
    baseline: &Path,
    package_dir: &Path,
    field_specs: Option<&Path>,
    out_candidate: &Path,
) -> Result<(), String> {
    let base_res = fs::canonicalize(baseline)
        .map_err(|e| format!("failed to resolve baseline {}: {e}", baseline.display()))?;
    let pkg_res = fs::canonicalize(package_dir)
        .map_err(|e| format!("failed to resolve package {}: {e}", package_dir.display()))?;
    let out_res = resolve_path_for_collision(out_candidate)?;
    if out_res == base_res {
        return Err("--out-candidate must not target --baseline".into());
    }
    if out_res.starts_with(&pkg_res) {
        return Err("--out-candidate must not be written inside --package".into());
    }
    if let Some(specs) = field_specs {
        if let Ok(specs_res) = fs::canonicalize(specs) {
            if out_res == specs_res {
                return Err("--out-candidate must not target --field-specs".into());
            }
        }
    }
    if let Ok(meta) = fs::symlink_metadata(out_candidate) {
        if meta.file_type().is_symlink() || meta.is_dir() {
            return Err(format!(
                "--out-candidate ({}) must be a regular file path, not a link or directory",
                out_candidate.display()
            ));
        }
    }
    Ok(())
}

impl PackageManifest {
    fn parse_and_validate(bytes: &[u8], expected_pin: &str, library: &str) -> Result<Self, String> {
        if !is_valid_sha256(expected_pin) {
            return Err("--manifest-sha256 must be a 64-character lowercase hex SHA-256".into());
        }
        if sha256_hex(bytes) != expected_pin {
            return Err("manifest.json SHA-256 does not match --manifest-sha256".into());
        }
        let manifest: Self = serde_json::from_slice(bytes)
            .map_err(|e| format!("failed to parse package manifest.json: {e}"))?;
        if manifest.schema != PACKAGE_SCHEMA
            || manifest.target != PACKAGE_TARGET
            || manifest.library != library
            || !is_valid_package_ident(library)
            || manifest.release == 0
            || (manifest.release == 1) != manifest.parent_sha256.is_none()
            || manifest
                .parent_sha256
                .as_deref()
                .is_some_and(|sha| !is_valid_sha256(sha))
            || !is_valid_sha256(&manifest.database_sha256)
            || !is_valid_sha256(&manifest.build)
            || !is_valid_sha256(&manifest.payload_sha256)
            || manifest.symbols.is_empty()
        {
            return Err("invalid package schema, library, target, release, or digest".into());
        }
        let mut last_id = 0u64;
        let mut keys = BTreeSet::new();
        for sym in &manifest.symbols {
            let field_ok = match (&sym.owner, sym.width) {
                (Some(owner), Some(1 | 2 | 4 | 8)) => {
                    sym.kind == IdKind::FieldOffset && is_valid_package_ident(owner)
                }
                (None, None) => sym.kind != IdKind::FieldOffset,
                _ => false,
            };
            if sym.id <= last_id
                || !keys.insert(&sym.key)
                || !is_valid_package_ident(&sym.key)
                || !sym.key.contains('.')
                || !is_valid_domain(&sym.domain)
                || !field_ok
                || sym.contract_revision == 0
                || sym
                    .contract_sha256
                    .as_deref()
                    .is_some_and(|v| !is_valid_sha256(v))
                || sym
                    .record_sha256
                    .as_deref()
                    .is_some_and(|v| !is_valid_sha256(v))
                || (sym.status == PackageStatus::Available && sym.contract_sha256.is_none())
                || (sym.record_sha256.is_some()
                    != (matches!(sym.kind, IdKind::Function | IdKind::Vtable)
                        && sym.contract_sha256.is_some()))
            {
                return Err(format!(
                    "symbol '{}' failed package identity, ordering, or contract validation",
                    sym.key
                ));
            }
            last_id = sym.id;
        }
        Ok(manifest)
    }

    fn verify_parent(&self, parent_bytes: Option<&[u8]>) -> Result<Option<Self>, String> {
        let parent = match (&self.parent_sha256, parent_bytes) {
            (None, None) => return Ok(None),
            (Some(pin), Some(bytes)) => Self::parse_and_validate(bytes, pin, &self.library)?,
            (None, Some(_)) => {
                return Err("--parent-manifest cannot be provided for release 1".into())
            }
            (Some(_), None) => {
                return Err("release > 1 requires --parent-manifest matching parent_sha256".into())
            }
        };
        if parent.release.checked_add(1) != Some(self.release) {
            return Err(format!(
                "parent release {} does not precede child release {}",
                parent.release, self.release
            ));
        }
        let child_by_id: BTreeMap<u64, &PackageSymbol> =
            self.symbols.iter().map(|s| (s.id, s)).collect();
        for prev in &parent.symbols {
            let Some(curr) = child_by_id.get(&prev.id) else {
                return Err(format!(
                    "child release dropped parent symbol '{}' (id {})",
                    prev.key, prev.id
                ));
            };
            if curr.key != prev.key
                || curr.domain != prev.domain
                || curr.kind != prev.kind
                || curr.owner != prev.owner
                || curr.width != prev.width
                || (prev.status == PackageStatus::Retired && curr.status != PackageStatus::Retired)
                || curr.contract_revision < prev.contract_revision
                || (curr.status != PackageStatus::Available
                    && (curr.contract_revision != prev.contract_revision
                        || curr.contract_sha256 != prev.contract_sha256
                        || curr.record_sha256 != prev.record_sha256))
                || (prev.contract_sha256.is_some()
                    && curr.contract_sha256 != prev.contract_sha256
                    && curr.contract_revision == prev.contract_revision)
            {
                return Err(format!(
                    "parent/child symbol '{}' broke package history invariants",
                    prev.key
                ));
            }
        }
        Ok(Some(parent))
    }
}

fn check_requirements(
    req_bytes: &[u8],
    manifest: &PackageManifest,
    warnings: &mut Vec<String>,
) -> Result<(), String> {
    if req_bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Err("requirements JSON starts with a UTF-8 BOM; save as UTF-8 without BOM".into());
    }
    let req: Requirements = serde_json::from_slice(req_bytes)
        .map_err(|e| format!("failed to parse --requirements JSON: {e}"))?;
    if req.library != manifest.library {
        return Err(format!(
            "requirements library '{}' does not match package library '{}'",
            req.library, manifest.library
        ));
    }
    let by_key: BTreeMap<&str, &PackageSymbol> = manifest
        .symbols
        .iter()
        .map(|s| (s.key.as_str(), s))
        .collect();
    let by_id: BTreeMap<u64, &PackageSymbol> = manifest.symbols.iter().map(|s| (s.id, s)).collect();

    for feature in &req.features {
        for dep in &feature.dependencies {
            let sym = match (&dep.key, dep.id) {
                (Some(k), None) => by_key.get(k.as_str()).copied(),
                (None, Some(id)) => by_id.get(&id).copied(),
                _ => {
                    return Err(format!(
                        "feature '{}' dependency must set exactly one of key or id",
                        feature.name
                    ));
                }
            };
            let problem = match sym {
                None => Some("missing from package"),
                Some(s) if s.status != PackageStatus::Available => Some("held or retired"),
                Some(s) if s.kind != dep.kind => Some("kind mismatch"),
                Some(s) if s.domain != dep.domain => Some("domain mismatch"),
                Some(s) if s.contract_revision != dep.contract_revision => {
                    Some("contract_revision mismatch")
                }
                Some(s)
                    if dep.contract_sha256.is_some()
                        && s.contract_sha256 != dep.contract_sha256 =>
                {
                    Some("contract_sha256 mismatch")
                }
                Some(_) => None,
            };
            if let Some(reason) = problem {
                let label = dep
                    .key
                    .clone()
                    .unwrap_or_else(|| format!("#{}", dep.id.unwrap_or(0)));
                if dep.optional {
                    push_warning(
                        warnings,
                        format!(
                            "Optional dependency '{label}' for feature '{}' unavailable: {reason}.",
                            feature.name
                        ),
                    );
                } else {
                    return Err(format!(
                        "required dependency '{label}' for feature '{}' failed: {reason}",
                        feature.name
                    ));
                }
            }
        }
    }
    Ok(())
}

fn push_warning(warnings: &mut Vec<String>, msg: String) {
    if warnings.len() >= MAX_WARNINGS {
        return;
    }
    let clean: String = msg
        .trim()
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(256)
        .collect();
    if !clean.is_empty() {
        warnings.push(clean);
    }
}

/// Synthesizes at least one verified fallback [`Signature`] for a brand-new `function` ID.
fn synthesize_function_signatures(
    image: &PeImage<'_>,
    target: Rva,
) -> Result<Vec<Signature>, String> {
    let (proposals, _) = discover::propose_signatures(image, target, &[]);
    let mut sigs: Vec<Signature> = proposals
        .into_iter()
        .map(|p| p.signature)
        .filter(|sig| sig.resolve(image) == Ok(target))
        .collect();
    if !sigs.is_empty() {
        return Ok(sigs);
    }

    // Fallback: unique `call rel32` (0xE8) or `jmp rel32` (0xE9) callsite targeting `target`.
    for (section, bytes) in image.code_sections() {
        if bytes.len() < 5 {
            continue;
        }
        for i in 0..=(bytes.len() - 5) {
            if !matches!(bytes[i], 0xE8 | 0xE9) {
                continue;
            }
            let disp = i32::from_le_bytes([bytes[i + 1], bytes[i + 2], bytes[i + 3], bytes[i + 4]]);
            let insn_rva = i64::from(section.virtual_address) + i as i64;
            if insn_rva + 5 + i64::from(disp) != i64::from(target.0) {
                continue;
            }
            let Ok(at) = u32::try_from(insn_rva) else {
                continue;
            };
            if let Some(sig) = pattern_with_rip_near(
                image,
                Rva(at),
                target,
                RipOperand {
                    disp_at: 1,
                    insn_len: 5,
                },
            ) {
                sigs.push(sig);
                return Ok(sigs);
            }
        }
    }

    Err(format!(
        "could not synthesize a unique fallback signature for function at {target}"
    ))
}

/// Synthesizes a verified RIP-relative [`Signature::Pattern`] pointing at a `data` or `vtable` RVA.
fn synthesize_rip_target_signature(
    image: &PeImage<'_>,
    target: Rva,
) -> Result<Vec<Signature>, String> {
    for (section, bytes) in image.code_sections() {
        if bytes.len() < 6 {
            continue;
        }
        for i in 0..=(bytes.len() - 6) {
            let b = bytes[i];
            let (disp_at, insn_len, op_idx) = if (0x40..=0x4F).contains(&b) {
                if i + 7 > bytes.len() {
                    continue;
                }
                (3u8, 7u8, i + 1)
            } else {
                (2u8, 6u8, i)
            };
            let op = bytes[op_idx];
            let modrm = bytes[op_idx + 1];
            if !matches!(
                op,
                0x8D | 0x8B | 0x89 | 0x03 | 0x2B | 0x3B | 0x39 | 0x63 | 0x85 | 0x33 | 0x0B | 0x23
            ) || (modrm & 0xC7) != 0x05
            {
                continue;
            }
            let disp_off = i + usize::from(disp_at);
            let disp = i32::from_le_bytes([
                bytes[disp_off],
                bytes[disp_off + 1],
                bytes[disp_off + 2],
                bytes[disp_off + 3],
            ]);
            let insn_rva = i64::from(section.virtual_address) + i as i64;
            if insn_rva + i64::from(insn_len) + i64::from(disp) != i64::from(target.0) {
                continue;
            }
            let Ok(at) = u32::try_from(insn_rva) else {
                continue;
            };
            if let Some(sig) =
                pattern_with_rip_near(image, Rva(at), target, RipOperand { disp_at, insn_len })
            {
                return Ok(vec![sig]);
            }
        }
    }
    Err(format!(
        "could not synthesize a unique RIP-relative fallback signature for target at {target}"
    ))
}

fn pattern_with_rip_near(
    image: &PeImage<'_>,
    insn_rva: Rva,
    target: Rva,
    rip: RipOperand,
) -> Option<Signature> {
    // Try anchoring right at the referencing instruction first, then slightly before it
    // if the referencing instruction alone needs more leading context for uniqueness.
    for lead in [0u32, 4, 8, 12, 16] {
        let Some(anchor) = insn_rva.0.checked_sub(lead) else {
            continue;
        };
        if !image.is_code(u64::from(anchor)) {
            continue;
        }
        let Ok((Signature::Pattern { pattern, .. }, _)) =
            discover::unique_pattern_at(image, Rva(anchor))
        else {
            continue;
        };
        let Ok(offset) = i32::try_from(lead) else {
            continue;
        };
        let candidate = Signature::Pattern {
            pattern,
            offset,
            rip: Some(rip),
        };
        if candidate.resolve(image) == Ok(target) {
            return Some(candidate);
        }
    }
    None
}

fn normalize_owner_ident(raw: &str) -> String {
    undecorate_type_name(raw.trim()).replace("::", ".")
}

fn owners_compatible(table_owner: &str, package_owner: &str) -> bool {
    table_owner == package_owner
        || discover::decorate_type_name(package_owner) == table_owner
        || discover::decorate_type_name(table_owner) == package_owner
        || normalize_owner_ident(table_owner) == normalize_owner_ident(package_owner)
}

fn load_and_verify_field_specs(
    path: Option<&Path>,
    pin: Option<&str>,
    library: &str,
    build: &str,
) -> Result<Option<FieldSpecsSidecar>, String> {
    match (path, pin) {
        (None, None) => Ok(None),
        (Some(_), None) | (None, Some(_)) => {
            Err("--field-specs and --field-specs-sha256 must be provided together".into())
        }
        (Some(path), Some(pin)) => {
            if !is_valid_sha256(pin) {
                return Err(
                    "--field-specs-sha256 must be a lowercase 64-hex SHA-256 digest".into(),
                );
            }
            let bytes = read_bounded(path, MAX_JSON_BYTES, "field-specs JSON")?;
            if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
                return Err(
                    "field-specs JSON starts with a UTF-8 BOM (EF BB BF); re-save as UTF-8 without BOM"
                        .into(),
                );
            }
            if sha256_hex(&bytes) != pin {
                return Err("field-specs.json SHA-256 does not match --field-specs-sha256".into());
            }
            let parsed: FieldSpecsSidecar = serde_json::from_slice(&bytes)
                .map_err(|e| format!("invalid field-specs JSON {}: {e}", path.display()))?;
            if parsed.schema != FIELD_SPECS_SCHEMA {
                return Err(format!(
                    "unsupported field-specs schema '{}' (expected '{FIELD_SPECS_SCHEMA}')",
                    parsed.schema
                ));
            }
            if parsed.library != library || parsed.build != build {
                return Err(
                    "field-specs.json library or build does not match the staged package".into(),
                );
            }
            Ok(Some(parsed))
        }
    }
}

/// Runs `fablex sync-preview`: verifies the staged package, writes `--out-candidate`,
/// leaves `--baseline` untouched, and prints a `sledgehammer.sync-preview/1` JSON report.
pub fn execute(args: &SyncPreviewArgs) -> Result<(), String> {
    if !args.json {
        return Err("sync-preview requires --json".into());
    }
    ensure_safe_out_candidate(
        &args.baseline,
        &args.package,
        args.field_specs.as_deref(),
        &args.out_candidate,
    )?;

    let baseline_bytes = read_bounded(&args.baseline, MAX_JSON_BYTES, "baseline table")?;
    if baseline_bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Err(
            "baseline table starts with a UTF-8 BOM (EF BB BF); re-save as UTF-8 without BOM"
                .into(),
        );
    }
    let baseline_sha256 = sha256_hex(&baseline_bytes);
    let baseline_text = std::str::from_utf8(&baseline_bytes)
        .map_err(|e| format!("baseline table is not valid UTF-8: {e}"))?;
    let baseline = IdTable::from_json(baseline_text)
        .map_err(|e| format!("invalid baseline table {}: {e}", args.baseline.display()))?;
    if baseline.game != "fable" {
        return Err(format!(
            "baseline table game is '{}', expected 'fable'",
            baseline.game
        ));
    }

    let exe_bytes = fs::read(&args.exe)
        .map_err(|e| format!("failed to read --exe {}: {e}", args.exe.display()))?;
    let exe_build = sha256_hex(&exe_bytes);
    let image = PeImage::from_file_bytes(&exe_bytes)
        .map_err(|e| format!("invalid PE32+ executable {}: {e}", args.exe.display()))?;

    let manifest_path = args.package.join("manifest.json");
    let payload_path = args.package.join("table.shrt");
    let manifest_bytes = read_bounded(&manifest_path, MAX_JSON_BYTES, "package manifest.json")?;
    let payload_bytes = read_bounded(&payload_path, MAX_PAYLOAD_BYTES, "package table.shrt")?;
    let manifest_sha256 = sha256_hex(&manifest_bytes);
    let payload_sha256 = sha256_hex(&payload_bytes);

    let manifest =
        PackageManifest::parse_and_validate(&manifest_bytes, &args.manifest_sha256, &args.library)?;
    if manifest.build != exe_build {
        return Err(format!(
            "package build '{}' does not match --exe SHA-256 '{exe_build}'",
            manifest.build
        ));
    }
    if manifest.payload_sha256 != payload_sha256 {
        return Err("package table.shrt SHA-256 does not match manifest.payload_sha256".into());
    }

    let parent_bytes = args
        .parent_manifest
        .as_deref()
        .map(|p| read_bounded(p, MAX_JSON_BYTES, "parent manifest.json"))
        .transpose()?;
    let parent = manifest.verify_parent(parent_bytes.as_deref())?;

    let shrt = ShrtTable::parse(payload_bytes.into())
        .map_err(|e| format!("invalid table.shrt payload: {e}"))?;
    let sym_count = manifest.symbols.len();
    if digest_hex(shrt.build()) != manifest.build
        || shrt.table_version() != manifest.release
        || shrt.id_base() != 1
        || shrt.id_count() != sym_count
        || shrt.entries().count() != sym_count
        || shrt.names().count() != sym_count
    {
        return Err("table.shrt header build, release, or symbol count mismatch".into());
    }

    // Validate every SHRT entry matches manifest.json before mutating any table state.
    let mut seen_slots = BTreeSet::new();
    let mut seen_domains = BTreeSet::new();
    let mut resolved_values: Vec<u32> = Vec::with_capacity(sym_count);
    for sym in &manifest.symbols {
        let Some((slot, entry)) = shrt.find(&sym.key) else {
            return Err(format!("package table.shrt missing symbol '{}'", sym.key));
        };
        seen_domains.insert(sym.domain.as_str());
        let withheld = sym.status != PackageStatus::Available;
        if !seen_slots.insert(slot)
            || entry.kind != sym.kind
            || entry.domain.and_then(|i| shrt.domain(i)) != Some(sym.domain.as_str())
            || entry.hook.is_some()
            || entry.prologue.is_some()
            || (entry.icf_shared && (entry.kind != IdKind::Function || entry.quarantined))
            || entry.quarantined != withheld
            || (withheld && entry.value != 0)
            || (!withheld
                && if entry.kind == IdKind::FieldOffset {
                    entry.value > MAX_FIELD_OFFSET
                } else {
                    entry.value == 0
                })
        {
            return Err(format!(
                "symbol '{}' has inconsistent or unsupported SHRT metadata",
                sym.key
            ));
        }
        resolved_values.push(entry.value);
    }
    if seen_domains.len() != shrt.domain_count() {
        return Err("table.shrt contains extra domains not referenced by manifest.json".into());
    }

    let mut warnings = Vec::new();
    if let Some(ref req_path) = args.requirements {
        let req_bytes = read_bounded(req_path, MAX_REQUIREMENTS_BYTES, "requirements JSON")?;
        check_requirements(&req_bytes, &manifest, &mut warnings)?;
    }

    let field_specs = load_and_verify_field_specs(
        args.field_specs.as_deref(),
        args.field_specs_sha256.as_deref(),
        &manifest.library,
        &manifest.build,
    )?;

    // Choose the prior build snapshot for diff classification (same build > parent build > latest).
    let prev_build: Option<&BuildEntry> = baseline
        .builds
        .get(&manifest.build)
        .or_else(|| parent.as_ref().and_then(|p| baseline.builds.get(&p.build)))
        .or_else(|| baseline.latest_build().map(|(_, b)| b));

    let mut candidate = baseline.clone();
    let mut current_build = candidate
        .builds
        .get(&manifest.build)
        .cloned()
        .unwrap_or_default();

    // Metadata comes only from the exact manifest build or explicit local observations.
    // prev_build is a diff reference and may describe an entirely different executable.
    if let Some(id) = args.steam_build_id {
        if id == 0 {
            return Err("--steam-build-id must be positive".into());
        }
        if current_build
            .steam_build_id
            .is_some_and(|previous| previous != id)
        {
            return Err("--steam-build-id conflicts with the exact build in the baseline".into());
        }
        current_build.steam_build_id = Some(id);
    }
    if let Some(version) = args.exe_version.as_deref() {
        if version.trim().is_empty() {
            return Err("--exe-version cannot be blank".into());
        }
        if !current_build.exe_version.is_empty() && current_build.exe_version != version {
            return Err("--exe-version conflicts with the exact build in the baseline".into());
        }
        current_build.exe_version = version.to_owned();
    }

    let mut diff = SyncDiff::default();
    let mut newly_declared_ids: Vec<String> = Vec::new();

    for (sym, value) in manifest.symbols.iter().zip(resolved_values) {
        if !is_valid_id_name(&sym.key) {
            return Err(format!(
                "symbol '{}' is not a valid FableExt ID name (expected lowercase dotted [a-z0-9_])",
                sym.key
            ));
        }
        let existing = baseline.ids.get(&sym.key);
        match (existing, sym.status) {
            (Some(entry), PackageStatus::Available) => {
                if entry.kind != sym.kind {
                    return Err(format!(
                        "symbol '{}' kind ({:?}) disagrees with baseline table ({:?})",
                        sym.key, sym.kind, entry.kind
                    ));
                }
                if entry.kind == IdKind::FieldOffset {
                    let Some(ref field) = entry.field else {
                        return Err(format!(
                            "baseline field_offset ID '{}' is missing field metadata",
                            sym.key
                        ));
                    };
                    let owner_ok = sym
                        .owner
                        .as_deref()
                        .is_some_and(|o| owners_compatible(&field.owner, o));
                    let width_ok = sym.width == Some(field.value_type.size() as u64);
                    if !owner_ok || !width_ok {
                        return Err(format!(
                            "symbol '{}' field metadata does not match baseline owner/type",
                            sym.key
                        ));
                    }
                }
                entry.kind.check(&image, Rva(value)).map_err(|e| {
                    format!("symbol '{}' at 0x{value:X} failed EXE check: {e}", sym.key)
                })?;
                current_build.held.remove(&sym.key);
                current_build.offsets.insert(sym.key.clone(), Rva(value));

                if let Some(prev) = prev_build {
                    if prev.held.contains(&sym.key) {
                        diff.restored.push(sym.key.clone());
                    } else if let Some(&old_rva) = prev.offsets.get(&sym.key) {
                        if old_rva == Rva(value) {
                            diff.unchanged.push(sym.key.clone());
                        } else {
                            diff.moved.push(sym.key.clone());
                        }
                    } else {
                        diff.added.push(sym.key.clone());
                    }
                } else {
                    diff.added.push(sym.key.clone());
                }
            }
            (Some(entry), PackageStatus::Held | PackageStatus::Retired) => {
                if entry.kind != sym.kind {
                    return Err(format!(
                        "withheld symbol '{}' kind ({:?}) disagrees with baseline table ({:?})",
                        sym.key, sym.kind, entry.kind
                    ));
                }
                current_build.offsets.remove(&sym.key);
                current_build.held.insert(sym.key.clone());
                diff.held.push(sym.key.clone());
            }
            (None, PackageStatus::Available) => {
                sym.kind.check(&image, Rva(value)).map_err(|e| {
                    format!(
                        "new symbol '{}' at 0x{value:X} failed EXE check: {e}",
                        sym.key
                    )
                })?;
                let (signatures, field_meta) = match sym.kind {
                    IdKind::Function => (
                        synthesize_function_signatures(&image, Rva(value)).map_err(|e| {
                            format!(
                                "new function '{}': {e}; declare it in the baseline table first",
                                sym.key
                            )
                        })?,
                        None,
                    ),
                    IdKind::Data | IdKind::Vtable => (
                        synthesize_rip_target_signature(&image, Rva(value)).map_err(|e| {
                            format!(
                                "new {:?} '{}': {e}; declare it in the baseline table first",
                                sym.kind, sym.key
                            )
                        })?,
                        None,
                    ),
                    IdKind::FieldOffset => {
                        let Some(spec) = field_specs.as_ref().and_then(|s| s.fields.get(&sym.key))
                        else {
                            return Err(format!(
                                "new field_offset ID '{}' must be declared in the baseline table with field.owner, field.type, and a field_disp/field_insn signature (or supplied via verified --field-specs) before syncing",
                                sym.key
                            ));
                        };
                        let owner = spec.owner.trim();
                        if owner.is_empty()
                            || owner.len() > 160
                            || owner.chars().any(char::is_control)
                        {
                            return Err(format!(
                                "field-specs '{}' has an invalid owner name",
                                sym.key
                            ));
                        }
                        let owner_ok = sym
                            .owner
                            .as_deref()
                            .is_some_and(|o| owners_compatible(owner, o));
                        let type_width = spec.value_type.size() as u64;
                        if !owner_ok
                            || spec.width != type_width
                            || sym.width != Some(type_width)
                            || spec.offset != value
                            || spec.offset > MAX_FIELD_OFFSET
                        {
                            return Err(format!(
                                "field-specs '{}' owner, type width, or offset disagrees with package manifest/table.shrt",
                                sym.key
                            ));
                        }
                        if spec.signatures.is_empty() {
                            return Err(format!(
                                "field-specs '{}' requires at least one verified field signature",
                                sym.key
                            ));
                        }
                        for (idx, sig) in spec.signatures.iter().enumerate() {
                            sig.validate().map_err(|e| {
                                format!("field-specs '{}' signature #{idx}: {e}", sym.key)
                            })?;
                            if !sig.is_field() {
                                return Err(format!(
                                    "field-specs '{}' signature #{idx} must be a field_disp or field_insn locator",
                                    sym.key
                                ));
                            }
                            let resolved = sig.resolve(&image).map_err(|e| {
                                format!(
                                    "field-specs '{}' signature #{idx} failed on --exe: {e}",
                                    sym.key
                                )
                            })?;
                            if resolved != Rva(value) {
                                return Err(format!(
                                    "field-specs '{}' signature #{idx} resolved to {resolved}, expected 0x{value:X}",
                                    sym.key
                                ));
                            }
                        }
                        (
                            spec.signatures.clone(),
                            Some(FieldSpec {
                                owner: owner.to_owned(),
                                value_type: spec.value_type,
                            }),
                        )
                    }
                };
                candidate.ids.insert(
                    sym.key.clone(),
                    IdEntry {
                        kind: sym.kind,
                        tier: None,
                        description: String::new(),
                        signatures,
                        path_arg: None,
                        field: field_meta,
                        prototype: None,
                        success_return: None,
                    },
                );
                newly_declared_ids.push(sym.key.clone());
                current_build.held.remove(&sym.key);
                current_build.offsets.insert(sym.key.clone(), Rva(value));
                diff.added.push(sym.key.clone());
                if matches!(
                    sym.key.as_str(),
                    "game.world_loaded" | "game.save_game" | "game.load_game"
                ) {
                    push_warning(
                        &mut warnings,
                        format!(
                            "Lifecycle ID '{}' was added without path_arg; verify calling convention and path_arg before merging.",
                            sym.key
                        ),
                    );
                }
            }
            (None, PackageStatus::Held | PackageStatus::Retired) => {
                if sym.status == PackageStatus::Retired
                    || (sym.status == PackageStatus::Held && sym.contract_sha256.is_none())
                {
                    push_warning(
                        &mut warnings,
                        format!(
                            "Skipped unowned withheld package symbol '{}' (not declared in baseline table).",
                            sym.key
                        ),
                    );
                } else {
                    return Err(format!(
                        "withheld symbol '{}' carries a contract but is missing from the baseline table",
                        sym.key
                    ));
                }
            }
        }
    }

    candidate
        .builds
        .insert(manifest.build.clone(), current_build);

    // Definitions are shared across builds. Hold newly added IDs on every historical build
    // so older builds cannot silently resolve them through unreviewed signature fallback.
    if !newly_declared_ids.is_empty() {
        for (digest, historical) in &mut candidate.builds {
            if digest != &manifest.build {
                for key in &newly_declared_ids {
                    historical.held.insert(key.clone());
                }
            }
        }
    }

    candidate.table_version = candidate
        .table_version
        .checked_add(1)
        .ok_or("table_version overflow")?;
    candidate
        .validate()
        .map_err(|e| format!("candidate table failed validation: {e}"))?;

    let candidate_text = candidate
        .to_json()
        .map_err(|e| format!("failed to serialize candidate table: {e}"))?;
    IdTable::from_json(&candidate_text)
        .map_err(|e| format!("candidate table failed strict round-trip check: {e}"))?;

    let candidate_sha256 = sha256_hex(candidate_text.as_bytes());
    if candidate_sha256 == baseline_sha256 {
        return Err("candidate table is identical to the baseline; nothing to sync".into());
    }

    if let Some(parent_dir) = args
        .out_candidate
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
    {
        fs::create_dir_all(parent_dir)
            .map_err(|e| format!("failed to create {}: {e}", parent_dir.display()))?;
    }
    fs::write(&args.out_candidate, candidate_text.as_bytes()).map_err(|e| {
        format!(
            "failed to write candidate {}: {e}",
            args.out_candidate.display()
        )
    })?;

    diff.added.sort();
    diff.moved.sort();
    diff.restored.sort();
    diff.held.sort();
    diff.unchanged.sort();

    let min_reader = if candidate.builds.values().any(|b| !b.held.is_empty()) {
        2
    } else {
        1
    };

    let report = SyncPreviewReport {
        schema: SYNC_PREVIEW_SCHEMA,
        protocol: SYNC_PROTOCOL,
        framework: FRAMEWORK_ID,
        library: manifest.library,
        build: manifest.build,
        release: manifest.release,
        manifest_sha256,
        payload_sha256,
        baseline_sha256,
        candidate_sha256,
        table_revision: candidate.table_version,
        min_reader,
        diff,
        warnings,
    };
    let json = serde_json::to_string(&report)
        .map_err(|e| format!("failed to serialize sync-preview summary: {e}"))?;
    println!("{json}");
    Ok(())
}
