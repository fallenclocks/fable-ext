//! Startup resolution of every ID in an [`IdTable`] against the running game image.
//!
//! The work is Sledgehammer's ([`sledgehammer_scan::resolver`]): this module hands it the
//! table's IDs as anchors and adds FableExt's FX codes to the failure messages.

use crate::error::with_fx_code;
use crate::pe::PeImage;
use crate::table::IdTable;

pub use sledgehammer_scan::resolver::{
    missing_ids, CacheFile, Resolution, ResolveFailure, ResolveOptions, Resolved, ResolvedSource,
    CACHE_FORMAT,
};

fn with_fx_codes(mut failure: ResolveFailure) -> ResolveFailure {
    failure.attempts = failure.attempts.into_iter().map(with_fx_code).collect();
    failure
}

/// Scans one ID's signatures in order; the first that resolves (uniquely, and to the
/// right kind of section) wins.
pub fn scan_id(image: &PeImage<'_>, table: &IdTable, id: &str) -> Result<Resolved, ResolveFailure> {
    let Some(entry) = table.ids.get(id) else {
        return Err(ResolveFailure {
            attempts: vec![format!("ID '{id}' is not defined in the table")],
        });
    };
    let anchor = sledgehammer_scan::Anchor::new(entry.kind, entry.signatures.clone());
    sledgehammer_scan::scan_anchor(image, &anchor).map_err(with_fx_codes)
}

/// Resolves every ID in `table` for the running build.
///
/// `exe_sha256` must be the lowercase hex SHA-256 of the game EXE, as reported by the
/// engine bridge's `build_info()`. This function never hashes the EXE itself.
///
/// Order of precedence per ID: stored offset for a known build (after a bounds
/// check), then this machine's cache (`_runtime/addrlib/<sha256>.json`), then a
/// signature scan. A cache write failure is not fatal; the scan result is still returned.
pub fn resolve(
    table: &IdTable,
    exe_sha256: &str,
    image: &PeImage<'_>,
    options: &ResolveOptions,
) -> Resolution {
    let mut resolution = sledgehammer_scan::resolve(&table.anchors(), exe_sha256, image, options);
    resolution.failed = std::mem::take(&mut resolution.failed)
        .into_iter()
        .map(|(id, f)| (id, with_fx_codes(f)))
        .collect();
    resolution
}
