//! `fablex addrlib`: validate, scan and regenerate the address library ID table.
//!
//! `scan` and `regen` read a game EXE from local disk. Their outputs contain only ID
//! names, RVAs and signature indices, never bytes from the EXE.

use std::fmt::Write as _;
use std::path::Path;
use std::process::ExitCode;

use fablex_addrlib::testing::{sample_game, sample_table_json};
use std::collections::BTreeMap;

use fablex_addrlib::{
    regenerate, resolve, BuildEntry, IdEntry, IdKind, IdTable, NewBuild, PeImage, ResolveOptions,
    ResolvedSource, Rva, Signature,
};
use sha2::{Digest, Sha256};

use crate::cli::{AddrlibArgs, AddrlibCommand};

/// Exit code for `regen` when at least one ID is broken.
pub const EXIT_BROKEN_IDS: u8 = 2;

/// Lowercase hex SHA-256 of `bytes`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("failed to read {}: {e}", path.display()))
}

fn load_table(path: &Path) -> Result<IdTable, String> {
    IdTable::load(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn write_text(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    std::fs::write(path, text).map_err(|e| format!("failed to write {}: {e}", path.display()))
}

/// Runs `fablex addrlib`.
pub fn execute(args: &AddrlibArgs) -> Result<ExitCode, String> {
    match &args.command {
        AddrlibCommand::Validate { table } => {
            let t = load_table(table)?;
            println!(
                "OK: {} IDs, {} known builds, table v{}",
                t.ids.len(),
                t.builds.len(),
                t.table_version
            );
            Ok(ExitCode::SUCCESS)
        }
        AddrlibCommand::Scan { table, exe, json } => {
            let t = load_table(table)?;
            let bytes = read(exe)?;
            let image = PeImage::from_file_bytes(&bytes).map_err(|e| e.to_string())?;
            let sha = sha256_hex(&bytes);
            let res = resolve(&t, &sha, &image, &ResolveOptions::default());
            if *json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&res).map_err(|e| e.to_string())?
                );
            } else {
                println!("{}", res.build_label());
                for (id, r) in &res.resolved {
                    println!("  ok      {id} = {} ({:?})", r.rva, r.source);
                }
                for (id, f) in &res.failed {
                    println!("  FAILED  {id}: {}", f.summary());
                }
                println!(
                    "{} resolved, {} failed",
                    res.resolved.len(),
                    res.failed.len()
                );
            }
            Ok(if res.failed.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(EXIT_BROKEN_IDS)
            })
        }
        AddrlibCommand::Regen {
            table,
            exe,
            steam_build_id,
            exe_version,
            write,
            report_md,
            report_json,
        } => {
            let t = load_table(table)?;
            let bytes = read(exe)?;
            let image = PeImage::from_file_bytes(&bytes).map_err(|e| e.to_string())?;
            let build = NewBuild {
                exe_sha256: sha256_hex(&bytes),
                exe_version: exe_version.clone(),
                steam_build_id: *steam_build_id,
            };
            let (updated, report) = regenerate(&t, &build, &image)?;
            let md = report.to_markdown();
            println!("{md}");
            if let Some(path) = report_md {
                write_text(path, &md)?;
            }
            if let Some(path) = report_json {
                let json = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
                write_text(path, &(json + "\n"))?;
            }
            if *write {
                write_text(table, &updated.to_json().map_err(|e| e.to_string())?)?;
            }
            Ok(if report.has_broken() {
                ExitCode::from(EXIT_BROKEN_IDS)
            } else {
                ExitCode::SUCCESS
            })
        }
        AddrlibCommand::StandinTable { exe, out } => {
            let bytes = read(exe)?;
            let (table, summary) = standin_table(&bytes)?;
            write_text(out, &table.to_json().map_err(|e| e.to_string())?)?;
            println!("wrote {} ({summary})", out.display());
            Ok(ExitCode::SUCCESS)
        }
        AddrlibCommand::Sample { out, variant } => {
            let game = match variant {
                0 => sample_game(0, false, false),
                1 => sample_game(0x40, false, false),
                2 => sample_game(0x40, false, true),
                other => return Err(format!("unknown sample variant {other} (expected 0-2)")),
            };
            std::fs::create_dir_all(out)
                .map_err(|e| format!("failed to create {}: {e}", out.display()))?;
            let exe = out.join(format!("sample_game_v{variant}.exe"));
            std::fs::write(&exe, game.builder.build_file())
                .map_err(|e| format!("failed to write {}: {e}", exe.display()))?;
            let table = out.join("fablex-ids.json");
            if !table.exists() {
                write_text(&table, sample_table_json())?;
            }
            println!("wrote {} and {}", exe.display(), table.display());
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// Stand-in ID resolved from the table's stored offset.
pub const STANDIN_OFFSET_ID: &str = "selftest.entry_by_offset";
/// Stand-in ID resolved by signature scan only.
pub const STANDIN_SIGNATURE_ID: &str = "selftest.entry_by_signature";

/// Reads `AddressOfEntryPoint` from a PE32+ file.
fn entry_point_rva(bytes: &[u8]) -> Result<u32, String> {
    let u32_at = |at: usize| -> Option<u32> {
        bytes
            .get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let e_lfanew = u32_at(0x3C).ok_or("not a PE file")? as usize;
    if u32_at(e_lfanew) != Some(0x0000_4550) {
        return Err("not a PE file (no PE signature)".to_owned());
    }
    // PE signature (4) + COFF header (20) + AddressOfEntryPoint at optional header +16.
    let rva = u32_at(e_lfanew + 4 + 20 + 16).ok_or("truncated optional header")?;
    if rva == 0 {
        return Err("EXE has no entry point".to_owned());
    }
    Ok(rva)
}

/// IDA-style pattern for `code`, wildcarding the rel32 of `call`/`jmp` (E8/E9).
fn pattern_for(code: &[u8]) -> String {
    let mut parts = Vec::with_capacity(code.len());
    let mut i = 0;
    while i < code.len() {
        parts.push(format!("{:02X}", code[i]));
        if matches!(code[i], 0xE8 | 0xE9) && i + 4 < code.len() {
            parts.extend(std::iter::repeat_n("??".to_owned(), 4));
            i += 5;
        } else {
            i += 1;
        }
    }
    parts.join(" ")
}

/// Builds the stand-in table for an EXE: the shortest entry-point pattern (16 to 96
/// bytes) that resolves uniquely back to the entry point.
///
/// Returns the table and a summary without any bytes from the EXE.
pub fn standin_table(bytes: &[u8]) -> Result<(IdTable, String), String> {
    let image = PeImage::from_file_bytes(bytes).map_err(|e| e.to_string())?;
    let entry = entry_point_rva(bytes)?;
    if !image.is_code(u64::from(entry)) {
        return Err("entry point is not in an executable section".to_owned());
    }
    let sha = sha256_hex(bytes);
    let mut last_err = String::from("no candidate pattern");
    for len in (16..=96).step_by(8) {
        let Some(code) = image.read(Rva(entry), len) else {
            break;
        };
        let pattern = pattern_for(code);
        let sig: Signature = serde_json::from_value(serde_json::json!({
            "kind": "pattern",
            "pattern": pattern,
        }))
        .map_err(|e| format!("pattern: {e}"))?;
        let entry_def = |description: &str| IdEntry {
            kind: IdKind::Function,
            description: description.to_owned(),
            signatures: vec![sig.clone()],
        };
        let mut table = IdTable::new("selftest-standin");
        table.ids.insert(
            STANDIN_OFFSET_ID.to_owned(),
            entry_def("Stand-in game entry point (stored offset)"),
        );
        table.ids.insert(
            STANDIN_SIGNATURE_ID.to_owned(),
            entry_def("Stand-in game entry point (signature only)"),
        );
        table.builds.insert(
            sha.clone(),
            BuildEntry {
                exe_version: String::new(),
                steam_build_id: None,
                offsets: BTreeMap::from([(STANDIN_OFFSET_ID.to_owned(), Rva(entry))]),
            },
        );
        table.validate().map_err(|e| e.to_string())?;
        let res = resolve(&table, &sha, &image, &ResolveOptions::default());
        let by_sig = res.resolved.get(STANDIN_SIGNATURE_ID);
        match by_sig {
            Some(r) if r.rva == Rva(entry) && matches!(r.source, ResolvedSource::Scan { .. }) => {
                let summary = format!(
                    "entry point pattern of {len} bytes resolves uniquely; build {}",
                    sha.get(..12).unwrap_or(&sha)
                );
                return Ok((table, summary));
            }
            Some(_) => last_err = format!("{len}-byte pattern resolved elsewhere"),
            None => {
                last_err = res
                    .failed
                    .get(STANDIN_SIGNATURE_ID)
                    .map_or_else(|| "not resolved".to_owned(), |f| f.summary());
            }
        }
    }
    Err(format!(
        "could not build a unique entry-point signature: {last_err}"
    ))
}

#[cfg(test)]
mod standin_tests {
    use super::*;
    use fablex_addrlib::testing::{section_rva, Blob, PeBuilder, SCN_CODE};

    fn exe_with_entry(code: &[u8], at: usize) -> Vec<u8> {
        let mut blob = Blob::code(section_rva(0), 0x400);
        let _ = blob.put(at, code);
        let mut file = PeBuilder::new()
            .section(".text", SCN_CODE, blob.bytes.clone())
            .build_file();
        let e_lfanew = u32::from_le_bytes([file[0x3C], file[0x3D], file[0x3E], file[0x3F]]);
        let at_ep = e_lfanew as usize + 24 + 16;
        let rva = section_rva(0) + at as u32;
        file[at_ep..at_ep + 4].copy_from_slice(&rva.to_le_bytes());
        file
    }

    #[test]
    fn pattern_wildcards_call_and_jmp_operands() {
        let p = pattern_for(&[0x48, 0x83, 0xEC, 0x28, 0xE8, 1, 2, 3, 4, 0x90]);
        assert_eq!(p, "48 83 EC 28 E8 ?? ?? ?? ?? 90");
    }

    #[test]
    fn standin_table_resolves_entry_by_offset_and_signature() {
        let stub: Vec<u8> = (0u8..48)
            .map(|i| i.wrapping_mul(37).wrapping_add(11))
            .collect();
        let exe = exe_with_entry(&stub, 0x80);
        let (table, summary) = standin_table(&exe).unwrap();
        assert!(
            !summary.contains("0B"),
            "summary must not leak bytes: {summary}"
        );
        let image = PeImage::from_file_bytes(&exe).unwrap();
        let res = resolve(
            &table,
            &sha256_hex(&exe),
            &image,
            &ResolveOptions::default(),
        );
        let off = &res.resolved[STANDIN_OFFSET_ID];
        assert_eq!(off.rva, Rva(section_rva(0) + 0x80));
        assert!(matches!(off.source, ResolvedSource::Table));
        assert!(matches!(
            res.resolved[STANDIN_SIGNATURE_ID].source,
            ResolvedSource::Scan { .. }
        ));
    }

    #[test]
    fn rejects_non_pe() {
        assert!(standin_table(b"not a pe").is_err());
    }
}
