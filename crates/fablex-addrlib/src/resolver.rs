//! Startup resolution of every ID in an [`IdTable`] against the running game image.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{AddrlibError, SigError};
use crate::pe::PeImage;
use crate::rva::Rva;
use crate::table::{is_valid_sha256, IdKind, IdTable};

/// Format version of the on-disk scan cache.
pub const CACHE_FORMAT: u32 = 1;

/// Where a resolved RVA came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum ResolvedSource {
    /// Stored offset for a build the table lists.
    Table,
    /// Offset from this machine's scan cache.
    Cache,
    /// Fresh signature scan; `signature` is the index of the signature that won.
    Scan {
        /// Index into the ID's `signatures` list.
        signature: usize,
    },
}

/// A successfully resolved ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resolved {
    /// RVA of the ID on the running build.
    pub rva: Rva,
    /// How it was resolved.
    #[serde(flatten)]
    pub source: ResolvedSource,
}

/// Why an ID could not be resolved, with one entry per attempted signature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolveFailure {
    /// One message per attempt (stored offset check and each signature).
    pub attempts: Vec<String>,
}

impl ResolveFailure {
    /// Single-line summary of every attempt.
    #[must_use]
    pub fn summary(&self) -> String {
        self.attempts.join("; ")
    }
}

/// Result of resolving a whole table on one build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resolution {
    /// Lowercase SHA-256 of the running EXE.
    pub exe_sha256: String,
    /// `true` if the table lists this build.
    pub known_build: bool,
    /// Table revision used.
    pub table_version: u32,
    /// Successfully resolved IDs.
    pub resolved: BTreeMap<String, Resolved>,
    /// IDs that could not be resolved, with reasons.
    pub failed: BTreeMap<String, ResolveFailure>,
}

impl Resolution {
    /// Returns the RVA of `id`, if it resolved.
    #[must_use]
    pub fn rva(&self, id: &str) -> Option<Rva> {
        self.resolved.get(id).map(|r| r.rva)
    }

    /// Returns the absolute address of `id` for a module loaded at `base`.
    ///
    /// For a `field_offset` ID this is meaningless; use [`Self::rva`] (the offset) instead.
    #[must_use]
    pub fn address(&self, id: &str, base: u64) -> Option<u64> {
        self.rva(id).map(|r| r.to_address(base))
    }

    /// Short label for messages, e.g. `table v3, build 1a2b3c4d (unknown)`.
    #[must_use]
    pub fn build_label(&self) -> String {
        let short = self.exe_sha256.get(..12).unwrap_or(&self.exe_sha256);
        let known = if self.known_build { "known" } else { "unknown" };
        format!("table v{}, build {short} ({known})", self.table_version)
    }
}

/// On-disk cache of a previous scan of an unknown build: `_runtime/addrlib/<sha256>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CacheFile {
    /// Cache format ([`CACHE_FORMAT`]).
    pub format: u32,
    /// EXE hash the cache belongs to.
    pub exe_sha256: String,
    /// [`IdTable::fingerprint`] of the ID definitions it was scanned with.
    pub table_fingerprint: String,
    /// Resolved RVAs.
    pub offsets: BTreeMap<String, Rva>,
    /// IDs that failed, with reasons, so a failing scan is not repeated every boot.
    #[serde(default)]
    pub failed: BTreeMap<String, String>,
}

/// Options for [`resolve`].
#[derive(Debug, Clone, Default)]
pub struct ResolveOptions {
    /// `FableExtMods/_runtime` directory. When set, a scan (on an unknown build, or for
    /// IDs a known build has no valid offset for) is cached in `addrlib/<sha256>.json`.
    pub runtime_dir: Option<PathBuf>,
    /// Ignore and overwrite any existing cache (used by `fablex addrlib scan`).
    pub ignore_cache: bool,
}

impl ResolveOptions {
    /// Path of the cache file for `exe_sha256`, when a runtime dir is configured.
    #[must_use]
    pub fn cache_path(&self, exe_sha256: &str) -> Option<PathBuf> {
        self.runtime_dir
            .as_ref()
            .map(|dir| dir.join("addrlib").join(format!("{exe_sha256}.json")))
    }
}

pub(crate) fn check_kind(image: &PeImage<'_>, kind: IdKind, rva: Rva) -> Result<(), String> {
    let rva64 = u64::from(rva.0);
    let ok = match kind {
        IdKind::Function => image.is_code(rva64),
        IdKind::Data => image.section_for(rva64).is_some(),
        IdKind::Vtable => image.section_for(rva64).is_some_and(|s| !s.is_executable()),
        IdKind::FieldOffset => rva.0 <= crate::sig::MAX_FIELD_OFFSET,
    };
    if ok {
        Ok(())
    } else {
        let expected = match kind {
            IdKind::Function => "an executable section",
            IdKind::Data => "any section",
            IdKind::Vtable => "a data section",
            IdKind::FieldOffset => "the field offset range (0..=0x100000)",
        };
        Err(format!("RVA {rva} is not inside {expected}"))
    }
}

/// Scans one ID's signatures in order; the first that resolves (uniquely, and to the
/// right kind of section) wins.
pub fn scan_id(image: &PeImage<'_>, table: &IdTable, id: &str) -> Result<Resolved, ResolveFailure> {
    let mut attempts = Vec::new();
    let Some(entry) = table.ids.get(id) else {
        return Err(ResolveFailure {
            attempts: vec![format!("ID '{id}' is not defined in the table")],
        });
    };
    for (idx, sig) in entry.signatures.iter().enumerate() {
        match sig.resolve(image) {
            Ok(rva) => match check_kind(image, entry.kind, rva) {
                Ok(()) => {
                    return Ok(Resolved {
                        rva,
                        source: ResolvedSource::Scan { signature: idx },
                    })
                }
                Err(why) => attempts.push(format!("signature #{idx} ({}): {why}", sig.describe())),
            },
            Err(
                err @ (SigError::NotFound { .. }
                | SigError::Ambiguous { .. }
                | SigError::OutOfBounds { .. }),
            ) => {
                attempts.push(format!("signature #{idx}: {err}"));
            }
        }
    }
    Err(ResolveFailure { attempts })
}

fn read_cache(path: &Path, exe_sha256: &str, fingerprint: &str) -> Option<CacheFile> {
    let text = std::fs::read_to_string(path).ok()?;
    let cache: CacheFile = serde_json::from_str(&text).ok()?;
    (cache.format == CACHE_FORMAT
        && cache.exe_sha256 == exe_sha256
        && cache.table_fingerprint == fingerprint)
        .then_some(cache)
}

fn write_cache(path: &Path, cache: &CacheFile) -> Result<(), AddrlibError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(cache)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Resolves every ID in `table` for the running build.
///
/// `exe_sha256` must be the lowercase hex SHA-256 of the game EXE, as reported by the
/// engine bridge's `build_info()`. This function never hashes the EXE itself.
///
/// Order of precedence per ID: stored offset for a known build (after a bounds
/// check), then this machine's cache for an unknown build, then a signature scan.
/// A cache write failure is not fatal; the scan result is still returned.
pub fn resolve(
    table: &IdTable,
    exe_sha256: &str,
    image: &PeImage<'_>,
    options: &ResolveOptions,
) -> Resolution {
    let exe_sha256 = exe_sha256.to_ascii_lowercase();
    let build = table.builds.get(&exe_sha256);
    let mut resolution = Resolution {
        exe_sha256: exe_sha256.clone(),
        known_build: build.is_some(),
        table_version: table.table_version,
        resolved: BTreeMap::new(),
        failed: BTreeMap::new(),
    };

    let fingerprint = table.fingerprint();
    // Known builds use the cache too: it only matters for IDs whose stored offset is
    // missing or stale, and keeps a broken ID from being rescanned on every boot.
    let cache_path = if is_valid_sha256(&exe_sha256) {
        options.cache_path(&exe_sha256)
    } else {
        None
    };
    let cache = match (&cache_path, options.ignore_cache) {
        (Some(path), false) => read_cache(path, &exe_sha256, &fingerprint),
        _ => None,
    };

    let mut scanned_any = false;
    for (id, entry) in &table.ids {
        let mut stale = None;

        if let Some(rva) = build.and_then(|b| b.offsets.get(id)) {
            match check_kind(image, entry.kind, *rva) {
                Ok(()) => {
                    resolution.resolved.insert(
                        id.clone(),
                        Resolved {
                            rva: *rva,
                            source: ResolvedSource::Table,
                        },
                    );
                    continue;
                }
                Err(why) => stale = Some(format!("stored offset rejected: {why}")),
            }
        }

        if let Some(cache) = &cache {
            if let Some(rva) = cache.offsets.get(id) {
                if check_kind(image, entry.kind, *rva).is_ok() {
                    resolution.resolved.insert(
                        id.clone(),
                        Resolved {
                            rva: *rva,
                            source: ResolvedSource::Cache,
                        },
                    );
                    continue;
                }
            } else if let Some(reason) = cache.failed.get(id) {
                resolution.failed.insert(
                    id.clone(),
                    ResolveFailure {
                        attempts: vec![format!("cached failure: {reason}")],
                    },
                );
                continue;
            }
        }

        scanned_any = true;
        match scan_id(image, table, id) {
            Ok(found) => {
                resolution.resolved.insert(id.clone(), found);
            }
            Err(mut failure) => {
                if let Some(why) = stale {
                    failure.attempts.insert(0, why);
                }
                resolution.failed.insert(id.clone(), failure);
            }
        }
    }

    if let (Some(path), true) = (cache_path, scanned_any) {
        let cache = CacheFile {
            format: CACHE_FORMAT,
            exe_sha256,
            table_fingerprint: fingerprint,
            offsets: resolution
                .resolved
                .iter()
                .map(|(id, r)| (id.clone(), r.rva))
                .collect(),
            failed: resolution
                .failed
                .iter()
                .map(|(id, f)| (id.clone(), f.summary()))
                .collect(),
        };
        // Best effort: a read-only game folder must not break resolution.
        let _ = write_cache(&path, &cache);
    }

    resolution
}

/// Returns the subset of `ids` that did not resolve, keeping order and dropping
/// duplicates.
#[must_use]
pub fn missing_ids<'a>(resolution: &Resolution, ids: &'a [String]) -> Vec<&'a str> {
    let mut seen = BTreeSet::new();
    ids.iter()
        .map(String::as_str)
        .filter(|id| !resolution.resolved.contains_key(*id) && seen.insert(*id))
        .collect()
}
