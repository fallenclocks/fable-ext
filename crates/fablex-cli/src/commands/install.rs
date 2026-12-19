//! `fablex install <zip or folder>...` — install one or more mods (or a standalone ID table)
//! using [`fablex_install`] (`#286`).

use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;

use fablex_install::{
    commit_install, prepare_install, ArchiveLimits, CommitOptions, InstallOutcome, PlannedPayload,
};
use fablex_scene::{ModTrustLevel, Severity};

use crate::cli::InstallArgs;
use crate::codes;
use crate::commands::doctor::resolve_game_dir;

/// Executes `fablex install`.
pub fn execute(args: &InstallArgs) -> Result<(), String> {
    if args.paths.is_empty() {
        return Err("Provide at least one mod .zip archive or folder to install.".to_owned());
    }

    let game_dir = resolve_game_dir(args.game_dir.as_deref()).ok_or_else(|| {
        "Could not find the Fable game folder. Run from the game folder, or pass --game-dir <path>."
            .to_owned()
    })?;
    let mods_dir = resolve_mods_dir(&game_dir);

    for source in &args.paths {
        install_one(&mods_dir, source, args.yes, args.force)?;
    }

    Ok(())
}

pub(crate) fn resolve_mods_dir(game_dir: &std::path::Path) -> PathBuf {
    if game_dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("FableExtMods"))
    {
        game_dir.to_path_buf()
    } else {
        game_dir.join("FableExtMods")
    }
}

fn install_one(
    mods_dir: &std::path::Path,
    source: &std::path::Path,
    yes: bool,
    force: bool,
) -> Result<(), String> {
    let plan =
        prepare_install(mods_dir, source, &ArchiveLimits::default()).map_err(|e| e.to_string())?;

    print_plan_preview(&plan, force);

    if !yes {
        if !io::stdin().is_terminal() {
            return Err(
                "Confirmation required in non-interactive mode; re-run with --yes to proceed."
                    .to_owned(),
            );
        }
        if !prompt_yes_no("Proceed with install? [y/N]: ")? {
            println!("Cancelled.");
            return Ok(());
        }
    }

    let outcome = commit_install(
        plan,
        CommitOptions {
            force,
            fail_before_rename_for_test: false,
        },
    )
    .map_err(|e| e.to_string())?;

    match outcome {
        InstallOutcome::Mods(records) => {
            for rec in records {
                if let Some(old) = rec.replaced_version {
                    println!(
                        "Updated {} ({}) from v{} to v{} at {} (previous folder sent to Recycle Bin; settings in _config/{}.toml kept).",
                        rec.name,
                        rec.mod_id,
                        old,
                        rec.version,
                        rec.target_dir.display(),
                        rec.mod_id
                    );
                } else {
                    println!(
                        "Installed {} ({}) v{} to {}.",
                        rec.name,
                        rec.mod_id,
                        rec.version,
                        rec.target_dir.display()
                    );
                }
            }
        }
        InstallOutcome::IdTable {
            target_file,
            table_version,
            id_count,
            build_count,
        } => {
            println!(
                "Installed ID table v{table_version} ({id_count} IDs, {build_count} known build(s)) to {}.",
                target_file.display()
            );
        }
    }

    Ok(())
}

fn print_plan_preview(plan: &fablex_install::InstallPlan, force: bool) {
    println!("Source: {}", plan.source_path().display());
    match &plan.payload {
        PlannedPayload::IdTable(id) => {
            println!(
                "  Address-library ID table ({}) v{}: {} IDs, {} known build(s)",
                id.game, id.table_version, id.id_count, id.build_count
            );
            println!("  Target: {}", id.target_file.display());
        }
        PlannedPayload::Mods { mods, check_report } => {
            for item in mods {
                let action = match (&item.existing_version, item.already_installed) {
                    (Some(old), _) => format!("update v{old} -> v{}", item.manifest.version),
                    (None, true) => {
                        format!("replace existing folder -> v{}", item.manifest.version)
                    }
                    (None, false) => format!("new install v{}", item.manifest.version),
                };
                println!(
                    "  Mod: {} [{}] — {action}",
                    item.manifest.name, item.manifest.mod_id
                );
                let trust_note = match item.trust_level {
                    ModTrustLevel::Native => {
                        "native (contains native code under plugins/ — runs with full game-process OS access)"
                    }
                    ModTrustLevel::GameMemoryAccess => {
                        "game memory access (Lua with requires_ids — sandboxed from files/network, can read/write game memory)"
                    }
                    ModTrustLevel::Sandboxed => "sandboxed (data or sandboxed Lua)",
                };
                println!("    Trust: {trust_note}");
                if item.already_installed && !item.existing_has_marker {
                    if force {
                        println!(
                            "    Note: existing folder has no .fablex-install.json marker; --force will replace it."
                        );
                    } else {
                        println!(
                            "    WARNING: existing folder was not installed by FableExt's built-in installer (no .fablex-install.json). Pass --force to replace it."
                        );
                    }
                }
            }

            let errs = check_report.summary.errors;
            let warns = check_report.summary.warnings;
            if errs == 0 && warns == 0 {
                println!("  Check: OK — no conflicts or missing requirements.");
            } else {
                println!(
                    "  Check: {errs} problem(s), {warns} warning(s) when combined with installed mods:"
                );
                for diag in check_report
                    .diagnostics
                    .iter()
                    .filter(|d| d.severity != Severity::Info)
                    .take(10)
                {
                    let code = diag.code.as_str();
                    let title = codes::lookup(code).map_or("", |h| h.title);
                    let mods_tag = if diag.mods.is_empty() {
                        String::new()
                    } else {
                        format!(" [{}]", diag.mods.join(", "))
                    };
                    if title.is_empty() {
                        println!("    - {code}{mods_tag}: {}", diag.what);
                    } else {
                        println!("    - {code}{mods_tag}: {title}. {}", diag.what);
                    }
                }
            }
        }
    }
}

pub(crate) fn prompt_yes_no(prompt: &str) -> Result<bool, String> {
    print!("{prompt}");
    io::stdout()
        .flush()
        .map_err(|e| format!("failed to flush stdout: {e}"))?;
    let mut line = String::new();
    io::stdin()
        .read_line(&mut line)
        .map_err(|e| format!("failed to read confirmation: {e}"))?;
    let trimmed = line.trim().to_ascii_lowercase();
    Ok(matches!(trimmed.as_str(), "y" | "yes"))
}
