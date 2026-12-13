//! Regeneration: rescan every ID against a new game build, diff it against the last
//! known build, and produce an updated table plus a report.
//!
//! This runs only on a machine that has the game installed (a local or self-hosted
//! runner). Its outputs are ID names, RVAs and signature indices: never game bytes. The
//! work is Sledgehammer's ([`sledgehammer_discover::regen`]); this module converts the
//! table and adds FX codes to failure messages.

use crate::error::with_fx_code;
use crate::pe::PeImage;
use crate::table::IdTable;

pub use sledgehammer_discover::regen::{DiffEntry, DiffReport, DiffStatus, NewBuild};

/// Rescans every ID on `image` with its signatures (ignoring stored offsets), diffs
/// against the most recent known build, and returns the updated table and report.
///
/// The new build's entry lists only IDs that resolved, so broken IDs fall back to a
/// runtime scan (and fail narrowly per mod) until someone fixes their signatures.
/// `table_version` is bumped whenever the table changes.
pub fn regenerate(
    table: &IdTable,
    build: &NewBuild,
    image: &PeImage<'_>,
) -> Result<(IdTable, DiffReport), String> {
    table.select_baseline(Some(&build.exe_sha256.to_ascii_lowercase()), None)?;
    let (anchors, mut report) = sledgehammer_discover::regenerate(&table.anchors(), build, image)?;
    for entry in &mut report.entries {
        entry.attempts = std::mem::take(&mut entry.attempts)
            .into_iter()
            .map(with_fx_code)
            .collect();
    }
    let updated = table.with_anchors(&anchors);
    updated.validate().map_err(|e| e.to_string())?;
    Ok((updated, report))
}
