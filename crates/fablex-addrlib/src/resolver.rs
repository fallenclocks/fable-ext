//! Startup resolution of every ID in an [`IdTable`] against the running game image.
//!
//! The work is Sledgehammer's ([`sledgehammer_scan::resolver`]): this module hands it the
//! table's IDs as anchors and adds FableExt's FX codes to the failure messages.

use crate::error::with_fx_code;
use crate::pe::PeImage;
use crate::table::IdTable;

pub use sledgehammer_scan::resolver::{
    missing_ids, CacheFile, Resolution, ResolveFailure, ResolveOptions, ResolvePolicy,
    ResolveStats, Resolved, ResolvedSource, VerifiedCacheFile, CACHE_FORMAT, VERIFIED_CACHE_FORMAT,
};

fn with_fx_codes(mut failure: ResolveFailure) -> ResolveFailure {
    if failure.attempts.is_empty() {
        let why = "it has no signature, and the table has no offset for this build";
        failure.attempts.push(why.to_owned());
    }
    failure.attempts = failure.attempts.into_iter().map(with_fx_code).collect();
    failure
}

/// Scans one ID's signatures in order; the first that resolves (uniquely, and to the
/// right kind of section and function start) wins.
pub fn scan_id(image: &PeImage<'_>, table: &IdTable, id: &str) -> Result<Resolved, ResolveFailure> {
    let Some(entry) = table.ids.get(id) else {
        return Err(ResolveFailure {
            attempts: vec![format!("ID '{id}' is not defined in the table")],
        });
    };
    let anchor = sledgehammer_scan::Anchor::new(entry.kind, entry.signatures.clone());
    sledgehammer_scan::scan_anchor(image, &anchor).map_err(with_fx_codes)
}

/// Resolves every ID that `table` has in the EXE, for the running build, under [`ResolvePolicy::Standard`].
///
/// For the IDs in a DLL, give the DLL's [`IdTable::part`], hash and image.
///
/// `exe_sha256` must be the lowercase hex SHA-256 of the game EXE, as reported by the
/// engine bridge's `build_info()`. This function never hashes the EXE itself.
///
/// Order of precedence per ID:
/// 1. Stored offset for a known build (validated against the target kind, including `.pdata`
///    function-start verification for `function` IDs, and cross-checked against signatures
///    when multiple signatures exist).
/// 2. This machine's scan cache (`_runtime/addrlib/<sha256>.json`), re-validated against
///    the target kind so a stale mid-function offset is never served.
/// 3. A single-pass batched signature scan (all needed patterns, strings, `lea` references,
///    and RTTI vtables swept in one pass per section).
///
/// For normal game startups that should avoid repeating full code sweeps on repeat launches
/// with the same EXE and table fingerprint, call [`resolve_with_policy`] with
/// [`ResolvePolicy::VerifiedOnce`].
pub fn resolve(
    table: &IdTable,
    exe_sha256: &str,
    image: &PeImage<'_>,
    options: &ResolveOptions,
) -> Resolution {
    resolve_with_policy(
        table,
        exe_sha256,
        image,
        options,
        ResolvePolicy::Standard,
        1,
    )
    .0
}

/// Resolves every ID that `table` has in the EXE with an explicit [`ResolvePolicy`] and scoped-thread cap,
/// returning both the [`Resolution`] and [`ResolveStats`] (full pass count and source counts).
///
/// Under [`ResolvePolicy::VerifiedOnce`]:
/// - On the first launch for a given `(exe_sha256, table_fingerprint)` (or when
///   `options.ignore_cache` is true), performs the full agreement check using a single batched
///   sweep across up to `max_threads` scoped threads, and writes a sibling verified snapshot
///   (`_runtime/addrlib/<sha256>.verified.json`) holding each resolved RVA and, for functions,
///   the first 16 bytes. A run that resolved nothing or read encrypted code writes nothing.
/// - On repeat launches for the same EXE and table fingerprint, performs **zero full sweeps**
///   (`stats.total_full_passes() == 0`): each ID is validated in O(1) via `kind.check`
///   (including `.pdata` function-start verification) and, for functions, byte comparison
///   against the snapshot.
/// - An ID that failed last time, or whose function bytes changed, is searched for again. All
///   of them share one sweep. Changed bytes are accepted only when a signature still finds the
///   same function.
pub fn resolve_with_policy(
    table: &IdTable,
    exe_sha256: &str,
    image: &PeImage<'_>,
    options: &ResolveOptions,
    policy: ResolvePolicy,
    max_threads: usize,
) -> (Resolution, ResolveStats) {
    let (mut resolution, stats) = sledgehammer_scan::resolve_with_stats(
        &table.anchors(),
        exe_sha256,
        image,
        options,
        None,
        policy,
        max_threads,
    );
    resolution.failed = std::mem::take(&mut resolution.failed)
        .into_iter()
        .map(|(id, f)| (id, with_fx_codes(f)))
        .collect();
    (resolution, stats)
}
