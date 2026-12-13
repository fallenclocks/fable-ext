//! Patch day: regenerate the ID table for a new game build, check every result,
//! repair what broke, and write one machine-readable report for people and agents.
//!
//! The work is Sledgehammer's ([`sledgehammer_discover::patch`](mod@sledgehammer_discover::patch)): it runs
//! [`regenerate`](crate::regen::regenerate), then
//!
//! * **checks** every ID that resolved: do all of its signatures agree, and does a
//!   function ID still land on a function start? A signature that matches but lands
//!   mid-function is the dangerous case, because nothing fails until a hook crashes.
//! * **repairs** every broken or suspect ID with [`crate::repair`], comparing the
//!   new build with the previous one when its EXE is available locally.
//! * **applies** `high` confidence repairs (when asked) and the candidates a
//!   maintainer or agent accepted, then regenerates again so the new build's offsets
//!   are recorded.
//!
//! This module converts the table, writes the result back into `fablex-ids.json`'s
//! shape (descriptions, path arguments and field metadata kept), stamps FableExt's
//! report schema and adds FX codes to failure messages.
//!
//! The [`PatchReport`] (`schemas/patch_report.schema.json`) holds ID names, RVAs,
//! scores, counts and proposed signatures only. It is safe to paste into a pull
//! request or an AI chat; game bytes and strings never appear outside signatures.

use crate::error::with_fx_code;
use crate::pe::PeImage;
use crate::regen::NewBuild;
use crate::table::IdTable;

pub use sledgehammer_discover::patch::{
    drill, Accept, ApplyPolicy, Baseline, DrillReport, DrillScore, PatchEntry, PatchOptions,
    PatchReport, PatchStatus,
};

/// Schema identifier written into every report.
pub const PATCH_REPORT_SCHEMA: &str = "fablex.patch-report/1";

/// Runs patch day with an unambiguous baseline. Use [`patch_with_baseline`]
/// when the previous file's SHA-256 is available.
pub fn patch(
    table: &IdTable,
    build: &NewBuild,
    new_image: &PeImage<'_>,
    old_image: Option<&PeImage<'_>>,
    options: &PatchOptions,
) -> Result<(IdTable, PatchReport), String> {
    patch_with_baseline(table, build, new_image, old_image, None, options)
}

/// Run patch day against the specific previous EXE. The caller must compute
/// `previous` from the same file bytes used to parse `old_image`.
pub fn patch_with_baseline(
    table: &IdTable,
    build: &NewBuild,
    new_image: &PeImage<'_>,
    old_image: Option<&PeImage<'_>>,
    previous: Option<&str>,
    options: &PatchOptions,
) -> Result<(IdTable, PatchReport), String> {
    let target = build.exe_sha256.to_ascii_lowercase();
    let selected = table
        .select_baseline(Some(&target), previous)?
        .map(|(sha, _)| sha);
    let mut input = table.anchors();
    // f228593d only accepts an ordering via steam_build_id. Encode the
    // selection in the private comparison copy, keeping every offset and
    // the target (for idempotent reruns). Never publish these ranks.
    let override_order = input.baseline(Some(&target)).map(|(sha, _)| sha) != selected;
    if override_order {
        for (sha, entry) in &mut input.builds {
            if *sha != target {
                entry.steam_build_id = Some(u64::from(Some(sha.as_str()) == selected));
            }
        }
    }
    let (mut anchors, mut report) =
        sledgehammer_discover::patch(&input, build, new_image, old_image, options)?;
    if report.baseline.as_ref().map(|b| b.exe_sha256.as_str()) != selected {
        return Err("patcher selected a different baseline".into());
    }
    if override_order {
        if let Some(baseline) = &mut report.baseline {
            baseline.steam_build_id = table.builds[&baseline.exe_sha256].steam_build_id;
        }
        for (sha, entry) in &mut anchors.builds {
            if *sha != target {
                entry.steam_build_id = table.builds[sha].steam_build_id;
            }
        }
    }
    PATCH_REPORT_SCHEMA.clone_into(&mut report.schema);
    for entry in &mut report.ids {
        entry.attempts = std::mem::take(&mut entry.attempts)
            .into_iter()
            .map(with_fx_code)
            .collect();
    }
    let updated = table.with_anchors(&anchors);
    updated.validate().map_err(|e| e.to_string())?;
    Ok((updated, report))
}

/// A rehearsal ID table for a real game build: `samples` functions spread over the
/// EXE, each with the signatures `fablex addrlib find` would propose (a `string_ref`
/// and a byte pattern), named `drill.fNNNN`. It holds the game's strings and byte
/// patterns, so it must stay on the machine that made it (`local/` is git-ignored).
#[must_use]
pub fn drill_table(image: &PeImage<'_>, samples: usize) -> IdTable {
    let anchors = sledgehammer_discover::drill_table(image, samples);
    let mut table = IdTable::new("drill");
    for (name, anchor) in anchors.anchors {
        table.ids.insert(
            name,
            crate::table::IdEntry {
                kind: anchor.kind,
                description: "Patch-day rehearsal sample".to_owned(),
                signatures: anchor.signatures,
                path_arg: None,
                field: None,
            },
        );
    }
    table
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::regen::regenerate;
    use crate::repair::Confidence;
    use crate::resolver::scan_id;
    use crate::rva::Rva;
    use crate::testing::patch_pair;
    use std::collections::BTreeMap;

    fn sha(bytes: &[u8]) -> String {
        // Fixture-only stand-in hash: distinct per input, valid hex.
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in bytes {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0000_0100_0000_01B3);
        }
        format!("{h:016x}").repeat(4)
    }

    fn build(bytes: &[u8], steam: u64) -> NewBuild {
        NewBuild {
            exe_sha256: sha(bytes),
            exe_version: String::new(),
            steam_build_id: Some(steam),
        }
    }

    /// The table after regenerating on the old build (what main holds before the patch).
    fn baseline(pair: &crate::testing::PatchPair) -> IdTable {
        let table = IdTable::from_json(&pair.table_json).unwrap();
        let old = PeImage::from_file_bytes(&pair.old).unwrap();
        let (t, report) = regenerate(&table, &build(&pair.old, 100), &old).unwrap();
        assert!(
            !report.has_broken(),
            "fixture must resolve on the old build: {report:?}"
        );
        for (id, rva) in &pair.old_rvas {
            assert_eq!(t.builds[&sha(&pair.old)].offsets[*id], Rva(*rva), "{id}");
        }
        t
    }

    fn entry<'a>(r: &'a PatchReport, id: &str) -> &'a PatchEntry {
        r.ids.iter().find(|e| e.id == id).unwrap()
    }

    fn expected(pair: &crate::testing::PatchPair, id: &str) -> Rva {
        Rva(pair.new_rvas.iter().find(|(n, _)| *n == id).unwrap().1)
    }

    #[test]
    fn explicit_predecessor_survives_repair_and_retains_full_history() {
        let pair = patch_pair();
        let old = PeImage::from_file_bytes(&pair.old).unwrap();
        let new = PeImage::from_file_bytes(&pair.new).unwrap();
        let target = build(&pair.new, 200);
        let previous = sha(&pair.old);
        let mut table = baseline(&pair);
        let other = "f".repeat(64);
        assert!(other > previous);
        table.builds.insert(
            other,
            crate::BuildEntry {
                steam_build_id: Some(100),
                ..Default::default()
            },
        );
        let opts = PatchOptions {
            apply: ApplyPolicy::High,
            ..Default::default()
        };
        assert!(table.latest_build().is_none());
        assert!(regenerate(&table, &target, &new).is_err());
        assert!(patch(&table, &target, &new, None, &opts).is_err());
        let (updated, report) =
            patch_with_baseline(&table, &target, &new, Some(&old), Some(&previous), &opts).unwrap();
        assert_eq!(report.count(PatchStatus::Repaired), 3);
        let baseline = report.baseline.unwrap();
        assert_eq!(baseline.exe_sha256, previous);
        assert_eq!(baseline.steam_build_id, Some(100));
        assert_eq!(updated.builds.len(), 3);
        for (key, entry) in &table.builds {
            assert_eq!(&updated.builds[key], entry);
        }
        assert_eq!(updated.latest_build().unwrap().0, target.exe_sha256);
        assert!(patch_with_baseline(
            &updated,
            &target,
            &new,
            Some(&new),
            Some(&target.exe_sha256),
            &opts
        )
        .is_err());
    }

    #[test]
    fn repairs_a_realistic_patch_and_flags_the_rest() {
        let pair = patch_pair();
        let table = baseline(&pair);
        let old = PeImage::from_file_bytes(&pair.old).unwrap();
        let new = PeImage::from_file_bytes(&pair.new).unwrap();
        let opts = PatchOptions {
            apply: ApplyPolicy::High,
            ..PatchOptions::default()
        };
        let (updated, report) =
            patch(&table, &build(&pair.new, 200), &new, Some(&old), &opts).unwrap();

        assert_eq!(entry(&report, "game.gamma").status, PatchStatus::Moved);
        for id in ["game.alpha", "game.beta", "game.global"] {
            let e = entry(&report, id);
            assert_eq!(e.status, PatchStatus::Repaired, "{id}: {e:#?}");
            assert_eq!(e.applied.as_deref(), Some("auto"));
            assert_eq!(e.new_rva, Some(expected(&pair, id)), "{id}");
            // The new signatures work on their own (the next unknown build uses them).
            assert_eq!(
                scan_id(&new, &updated, id).unwrap().rva,
                expected(&pair, id),
                "{id}"
            );
        }
        let delta = entry(&report, "game.delta");
        assert_eq!(delta.status, PatchStatus::NeedsReview, "{delta:#?}");
        let r = delta.repair.as_ref().unwrap();
        assert_ne!(r.confidence, Some(Confidence::High));
        assert!(r
            .candidates
            .iter()
            .any(|c| c.target == expected(&pair, "game.delta")));

        // zeta still "resolves", but four bytes into its function: caught by the check.
        let zeta = entry(&report, "game.zeta");
        assert_eq!(zeta.status, PatchStatus::Suspect, "{zeta:#?}");
        assert!(zeta.checks.iter().any(|c| c.contains("function start")));
        let best = &zeta.repair.as_ref().unwrap().candidates[0];
        assert_eq!(best.target, expected(&pair, "game.zeta"));

        assert_eq!(report.needs_attention, 2);
        assert_eq!(report.table_version_after, table.table_version + 1);
        assert!(updated.builds.contains_key(&sha(&pair.new)));
        assert!(!updated.builds[&sha(&pair.new)]
            .offsets
            .contains_key("game.delta"));
    }

    #[test]
    fn accepted_candidates_are_applied() {
        let pair = patch_pair();
        let table = baseline(&pair);
        let old = PeImage::from_file_bytes(&pair.old).unwrap();
        let new = PeImage::from_file_bytes(&pair.new).unwrap();
        let (_, first) = patch(
            &table,
            &build(&pair.new, 200),
            &new,
            Some(&old),
            &PatchOptions::default(),
        )
        .unwrap();
        let delta_pick = entry(&first, "game.delta")
            .repair
            .as_ref()
            .unwrap()
            .candidates
            .iter()
            .position(|c| c.target == expected(&pair, "game.delta"))
            .unwrap()
            + 1;
        let opts = PatchOptions {
            apply: ApplyPolicy::High,
            accept: BTreeMap::from([
                ("game.delta".to_owned(), Accept::Candidate(delta_pick)),
                (
                    "game.zeta".to_owned(),
                    Accept::Function(expected(&pair, "game.zeta")),
                ),
            ]),
        };
        let (updated, report) =
            patch(&table, &build(&pair.new, 200), &new, Some(&old), &opts).unwrap();
        // delta's copies are byte-identical, so a pattern cannot tell them apart:
        // accepting it must fail loudly or produce a signature that works.
        for id in ["game.zeta", "game.delta"] {
            let e = entry(&report, id);
            assert_eq!(e.status, PatchStatus::Repaired, "{id}: {e:#?}");
            assert_eq!(e.applied.as_deref(), Some("accepted"));
            assert_eq!(
                scan_id(&new, &updated, id).unwrap().rva,
                expected(&pair, id)
            );
        }
        assert_eq!(report.needs_attention, 0, "{}", report.to_markdown());
    }

    #[test]
    fn without_the_old_exe_nothing_is_applied() {
        let pair = patch_pair();
        let table = baseline(&pair);
        let new = PeImage::from_file_bytes(&pair.new).unwrap();
        let opts = PatchOptions {
            apply: ApplyPolicy::High,
            ..PatchOptions::default()
        };
        let (_, report) = patch(&table, &build(&pair.new, 200), &new, None, &opts).unwrap();
        assert_eq!(report.count(PatchStatus::Repaired), 0);
        assert!(!report.baseline.as_ref().unwrap().exe_available);
        assert!(report.needs_attention >= 4);
    }

    #[test]
    fn markdown_and_evidence_hold_no_game_strings_or_bytes() {
        let pair = patch_pair();
        let table = baseline(&pair);
        let old = PeImage::from_file_bytes(&pair.old).unwrap();
        let new = PeImage::from_file_bytes(&pair.new).unwrap();
        let (_, report) = patch(
            &table,
            &build(&pair.new, 200),
            &new,
            Some(&old),
            &PatchOptions::default(),
        )
        .unwrap();
        let md = report.to_markdown();
        assert!(!md.contains("Routine") && !md.contains("Zeta"), "{md}");
        assert!(!md.contains(" 8B 05"), "{md}");
        for e in &report.ids {
            for a in &e.attempts {
                assert!(!a.contains("Routine"), "{a}");
            }
            for c in e.repair.iter().flat_map(|r| &r.candidates) {
                for ev in c.evidence.iter().chain(&c.notes) {
                    assert!(!ev.contains("Routine") && !ev.contains("Zeta"), "{ev}");
                }
            }
        }
    }

    #[test]
    fn drill_measures_the_matcher_on_two_builds() {
        let pair = patch_pair();
        let old = PeImage::from_file_bytes(&pair.old).unwrap();
        let new = PeImage::from_file_bytes(&pair.new).unwrap();
        let d = drill(&old, &new, 50);
        assert!(d.with_truth >= 10, "{d:#?}");
        assert_eq!(d.moved, d.with_truth);
        assert!(d.passed, "{d:#?}");
        assert_eq!(d.full.top1_correct, d.with_truth, "{d:#?}");
        assert!(d.bytes_only.high_correct > 0, "{d:#?}");
    }

    #[test]
    fn rejects_unknown_accept() {
        let pair = patch_pair();
        let table = baseline(&pair);
        let new = PeImage::from_file_bytes(&pair.new).unwrap();
        let opts = PatchOptions {
            accept: BTreeMap::from([("game.nope".to_owned(), Accept::Candidate(1))]),
            ..PatchOptions::default()
        };
        assert!(patch(&table, &build(&pair.new, 200), &new, None, &opts).is_err());
    }
}
