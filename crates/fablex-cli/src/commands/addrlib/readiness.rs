//! Read-only lifecycle preflight. A PE check cannot establish the semantics of a hook.
use super::{
    parse_table, print_json, read, sha256_hex, verify_snapshot, IdKind, PeImage, EXIT_BROKEN_IDS,
};
use fablex_addrlib::{Rva, SigError, Signature};
use serde::Serialize;
use std::{path::Path, process::ExitCode};

pub(super) const REQUIRED: [&str; 3] = ["game.world_loaded", "game.save_game", "game.load_game"];
const OPTIONAL: &str = "game.update";

#[derive(Serialize)]
struct Row {
    id: &'static str,
    required: bool,
    status: &'static str,
}

fn check_signatures(
    id: &str,
    signatures: &[Signature],
    pe: &PeImage<'_>,
    expected: Rva,
    warnings: &mut Vec<String>,
    next: &mut Vec<&'static str>,
) -> &'static str {
    let mut matched = false;
    let mut conflict = false;
    let mut ambiguous = false;
    let mut invalid = false;
    for (index, sig) in signatures.iter().enumerate() {
        let issue = match sig.resolve(pe) {
            Ok(hit) if hit == expected => {
                matched = true;
                continue;
            }
            Ok(_) => {
                conflict = true;
                "resolves to a different address"
            }
            // Older signatures may have no match on this build.
            Err(SigError::NotFound { .. }) => continue,
            Err(SigError::Ambiguous { .. }) => {
                ambiguous = true;
                "matches multiple locations"
            }
            Err(SigError::OutOfBounds { .. }) => {
                invalid = true;
                "computes an out-of-bounds address"
            }
        };
        warnings.push(format!("{id}: signature #{index} {issue}."));
    }
    // Report all problems while giving conflicting hits priority in the row.
    let mut status = "verified";
    for (present, code, advice) in [
        (invalid, "signature_invalid", "Check the signature offset and operand against the executable in Sledgehammer before regenerating it."),
        (ambiguous, "signature_ambiguous", "Narrow the ambiguous signature in Sledgehammer until it has one unique match."),
        (conflict, "signature_mismatch", "Compare all hits with the recorded offset in Sledgehammer and correct the signature or offset before using that ID."),
    ] {
        if present {
            status = code;
            if !next.contains(&advice) {
                next.push(advice);
            }
        }
    }
    if status == "verified" && !matched {
        status = "structural_only";
        warnings.push(format!(
            "{id}: structural checks only. No signature matched this build."
        ));
    }
    status
}

struct Audit {
    rows: Vec<Row>,
    warnings: Vec<String>,
    blockers: Vec<&'static str>,
    next: Vec<&'static str>,
}

pub(super) fn verified_ids(
    table: &super::IdTable,
    image: &PeImage<'_>,
    sha: &str,
) -> Result<Vec<String>, String> {
    let audit = audit(table, Some(image), Some(sha));
    if !audit.blockers.is_empty() {
        let failures = audit
            .rows
            .iter()
            .filter(|row| row.required && row.status != "verified")
            .map(|row| format!("{} {}", row.id, row.status))
            .collect::<Vec<_>>();
        return Err(format!(
            "Readiness failed. {} {} Run addrlib readiness for details.",
            audit.blockers.join(" "),
            failures.join(", ")
        ));
    }
    Ok(audit
        .rows
        .into_iter()
        .filter(|row| row.required)
        .map(|row| row.id.to_owned())
        .collect())
}

fn audit(table: &super::IdTable, image: Option<&PeImage<'_>>, digest: Option<&str>) -> Audit {
    let build = digest.and_then(|key| table.builds.get(key));
    let mut rows = Vec::new();
    let mut warnings = Vec::new();
    let mut blockers = Vec::new();
    let mut next = Vec::new();
    if table.ids.contains_key("recon.sample_function") {
        blockers.push("Remove recon.sample_function from the candidate before release.");
    }
    if image.is_none() {
        next.push("Supply --exe to verify recorded offsets against the exact local build.");
    }
    if digest.is_some() && build.is_none() {
        blockers.push("Unknown executable SHA-256. No exact build in the table.");
    }
    if build.is_some_and(|b| b.steam_build_id.is_none()) {
        warnings.push("No Steam build ID recorded. Check publication build selection.".to_owned());
    }
    for id in REQUIRED.into_iter().chain([OPTIONAL]) {
        let required = id != OPTIONAL;
        let entry = table.ids.get(id);
        let status = match (entry, image, build) {
            (None, _, _) => "missing",
            // The offsets of the EXE say nothing about it. `addrlib validate --exe <dll>` does.
            (Some(e), _, _) if e.module.is_some() => "in_dll",
            (_, _, Some(b)) if b.held.contains(id) => "held",
            (Some(e), _, _) if e.kind != IdKind::Function => "wrong_kind",
            (_, None, _) => "unchecked",
            (_, _, None) => "unknown_build",
            (Some(e), Some(pe), Some(b)) => match b.offsets.get(id) {
                None => "unrecorded",
                Some(rva) if e.kind.check(pe, *rva).is_err() => "invalid",
                Some(rva)
                    if REQUIRED.into_iter().chain([OPTIONAL]).any(|other| {
                        other != id
                            && b.offsets.get(other) == Some(rva)
                            && table
                                .ids
                                .get(other)
                                .is_some_and(|entry| entry.kind == IdKind::Function)
                    }) =>
                {
                    "duplicate_rva"
                }
                // kind.check accepts leaf functions without unwind data. That's useful for
                // scanning but insufficient evidence for an automatic lifecycle preflight.
                Some(rva) if pe.function_start(rva.0) != Some(*rva) => "unconfirmed_start",
                Some(rva) => {
                    check_signatures(id, &e.signatures, pe, *rva, &mut warnings, &mut next)
                }
            },
        };
        if id == OPTIONAL && status == "missing" {
            warnings.push(format!(
                "{id}: missing. Mods will tick from the drawing thread (Present) instead of the game's update."
            ));
        }
        if matches!(id, "game.load_game" | "game.save_game") {
            if let Some(e) = entry {
                if e.path_arg.is_none() && table.save_folder.is_none() {
                    warnings.push(format!(
                        "{id}: no path_arg, and the table has no save_folder. FableExt cannot tell which save is meant."
                    ));
                }
                if id == "game.save_game" && e.success_return.is_none() {
                    warnings.push(format!(
                        "{id}: success_return absent. Confirm how failures are detected."
                    ));
                }
            }
        }
        rows.push(Row {
            id,
            required,
            status,
        });
    }
    let unchecked = table.written_fields_without_cross_check();
    if !unchecked.is_empty() {
        for id in &unchecked {
            warnings.push(format!(
                "{id}: mods can write through this field, but it has fewer than two different signatures."
            ));
        }
        blockers.push("Fields that mods can write need two different signatures.");
        next.push("Find another instruction that reads each field and run addrlib find --rva <first> --field <offset> --also <second> --emit-id <id>.");
    }
    if rows.iter().any(|r| r.status == "structural_only") {
        next.push("Use Sledgehammer to obtain a matching signature for this exact build. Verify that it uniquely identifies the recorded function start.");
    }
    if rows.iter().any(|r| r.required && r.status != "verified") {
        blockers.push("All three required lifecycle functions need distinct verified offsets.");
        if rows
            .iter()
            .any(|r| r.required && !matches!(r.status, "unchecked" | "verified"))
        {
            next.push("Review lifecycle IDs in Sledgehammer and check the candidate with fablex sync-preview.");
        }
        if image.is_some() {
            next.push("For signatures, inspect fablex addrlib scan and review addrlib regen before recording offsets. Never override held IDs without review.");
        }
    }
    if rows.iter().any(|r| r.status == "in_dll") {
        next.push(
            "This check covers the EXE only. Check IDs in a DLL with addrlib validate and scan, with --exe <the DLL>.",
        );
    }
    if rows.iter().any(|r| r.status == "unconfirmed_start") {
        next.push(
            "No .pdata evidence for a function start. Review the binding manually before using it.",
        );
    }
    Audit {
        rows,
        warnings,
        blockers,
        next,
    }
}

pub(super) fn run(
    path: &Path,
    exe: Option<&Path>,
    report: Option<&Path>,
    json: bool,
) -> Result<ExitCode, String> {
    if let Some(module) = exe.and_then(super::module_of) {
        return Err(format!(
            "readiness checks the game's EXE, not {module}. Use addrlib validate and scan for a DLL"
        ));
    }
    let bytes = read(path)?;
    let table = parse_table(path, &bytes)?;
    let binary = exe.map(read).transpose()?;
    let digest = binary.as_deref().map(sha256_hex);
    let image = binary
        .as_deref()
        .map(PeImage::from_file_bytes)
        .transpose()
        .map_err(|e| e.to_string())?;
    let build = digest.as_ref().and_then(|key| table.builds.get(key));
    let Audit {
        rows,
        warnings,
        mut blockers,
        mut next,
    } = audit(&table, image.as_ref(), digest.as_deref());
    let canary = match report {
        None => "not_supplied",
        Some(file) if verify_snapshot(path, &table, &bytes, file, digest.as_deref()).is_ok() => {
            "passed"
        }
        Some(_) => {
            blockers.push("Canary verification failed. Use addrlib verify-canary with --exe-sha256 for details.");
            "failed"
        }
    };
    if canary != "passed" {
        next.push(
            "Run the canary on the exact build and candidate, then supply --exe and --report.",
        );
    }
    let scope = if image.is_some() {
        "exact_exe"
    } else {
        "inventory_only"
    };
    let passed = blockers.is_empty();
    if json {
        print_json(&serde_json::json!({
            "schema": "fablex.addrlib-readiness/1", "scope": scope, "passed": passed,
            "exe_sha256": digest, "table_digest": format!("sha256:{}", sha256_hex(&bytes)),
            "known_build": build.is_some(), "ids": rows, "canary": canary,
            "blockers": blockers, "warnings": warnings, "next_steps": next
        }))?;
    } else {
        println!(
            "Lifecycle preflight ({scope}): {} | Canary: {canary}",
            if passed { "passed" } else { "incomplete" }
        );
        if let Some(hash) = digest {
            println!(
                "EXE SHA-256: {hash} ({})",
                if build.is_some() {
                    "known build"
                } else {
                    "unknown build"
                }
            );
        }
        for row in rows {
            println!(
                "  {}{}: {}",
                row.id,
                if row.required { "" } else { " (optional)" },
                row.status
            );
        }
        for line in blockers {
            println!("Blocked: {line}");
        }
        for line in warnings {
            println!("Warning: {line}");
        }
        for line in next {
            println!("Next: {line}");
        }
    }
    Ok(if passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(EXIT_BROKEN_IDS)
    })
}
