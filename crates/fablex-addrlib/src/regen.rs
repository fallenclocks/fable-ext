//! Regeneration: rescan every ID against a new game build, diff it against the last
//! known build, and produce an updated table plus a report.
//!
//! This runs only on a machine that has the game installed (a local or self-hosted
//! runner). Its outputs are ID names, RVAs and signature indices: never game bytes. The
//! work is Sledgehammer's ([`sledgehammer_discover::regen`]); this module converts the
//! table and adds FX codes to failure messages.

use crate::error::with_fx_code;
use crate::pe::PeImage;
use crate::pinned;
use crate::table::IdTable;

pub use sledgehammer_discover::regen::{DiffEntry, DiffReport, DiffStatus, NewBuild};

/// Rescans every ID on `image` with its signatures (ignoring stored offsets), diffs
/// against the most recent known build, and returns the updated table and report.
///
/// The new build's entry lists only IDs that resolved, so broken IDs fall back to a
/// runtime scan (and fail narrowly per mod) until someone fixes their signatures.
/// `table_version` is bumped whenever the table changes. A field without a signature keeps
/// the offsets it has, and is broken on a build that has none for it.
pub fn regenerate(
    table: &IdTable,
    build: &NewBuild,
    image: &PeImage<'_>,
) -> Result<(IdTable, DiffReport), String> {
    let (known, pinned) = pinned::split(table);
    let (mut anchors, mut report) = sledgehammer_discover::regenerate(&known, build, image)?;
    for entry in &mut report.entries {
        entry.attempts = std::mem::take(&mut entry.attempts)
            .into_iter()
            .map(with_fx_code)
            .collect();
    }
    let baseline = report.baseline_sha256.clone();
    for (id, here, old_rva) in pinned.on(&build.exe_sha256, baseline.as_deref()) {
        let status = if here.is_ok() {
            DiffStatus::Unchanged
        } else {
            DiffStatus::Broken
        };
        *report.counts.entry(status).or_insert(0) += 1;
        report.entries.push(DiffEntry {
            id: id.clone(),
            status,
            old_rva,
            new_rva: here.as_ref().ok().copied(),
            signature: None,
            attempts: here.err().into_iter().collect(),
        });
    }
    report.entries.sort_by(|a, b| a.id.cmp(&b.id));
    pinned.join(&mut anchors);
    let updated = table.with_anchors(&anchors).map_err(|e| e.to_string())?;
    updated.validate().map_err(|e| e.to_string())?;
    Ok((updated, report))
}
