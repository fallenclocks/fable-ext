//! `fablex addrlib`: validate, scan and regenerate the address library ID table.
//!
//! `scan` and `regen` read a game EXE from local disk. Their outputs contain only ID
//! names, RVAs and signature indices, never bytes from the EXE.

use std::fmt::Write as _;
use std::path::Path;
use std::process::ExitCode;

use fablex_addrlib::testing::{sample_game, sample_table_json};
use fablex_addrlib::{regenerate, resolve, IdTable, NewBuild, PeImage, ResolveOptions};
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
