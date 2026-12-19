//! `fablex mods [list|on|off|remove]` — inspect, switch, and remove mods via [`fablex_install`]
//! (`#286`).

use std::io::{self, IsTerminal};

use fablex_install::{list_mods, remove_mod, set_mod_enabled, ModLoadState};

use crate::cli::{ModsArgs, ModsCommand};
use crate::codes;
use crate::commands::doctor::resolve_game_dir;
use crate::commands::install::{prompt_yes_no, resolve_mods_dir};

/// Executes `fablex mods`.
pub fn execute(args: &ModsArgs) -> Result<(), String> {
    let game_dir = resolve_game_dir(args.game_dir.as_deref()).ok_or_else(|| {
        "Could not find the Fable game folder. Run from the game folder, or pass --game-dir <path>."
            .to_owned()
    })?;
    let mods_dir = resolve_mods_dir(&game_dir);

    match &args.command {
        None => run_list(&mods_dir, args.json),
        Some(ModsCommand::List { json }) => run_list(&mods_dir, args.json || *json),
        Some(ModsCommand::On { mod_id }) => {
            let changed = set_mod_enabled(&mods_dir, mod_id, true).map_err(|e| e.to_string())?;
            if changed {
                println!("Switched '{mod_id}' ON (applies on next game start).");
            } else {
                println!("'{mod_id}' is already ON.");
            }
            Ok(())
        }
        Some(ModsCommand::Off { mod_id }) => {
            let changed = set_mod_enabled(&mods_dir, mod_id, false).map_err(|e| e.to_string())?;
            if changed {
                println!(
                    "Switched '{mod_id}' OFF (applies on next game start; its co-save data is kept)."
                );
            } else {
                println!("'{mod_id}' is already OFF.");
            }
            Ok(())
        }
        Some(ModsCommand::Remove { mod_id, force, yes }) => {
            if !*yes {
                if !io::stdin().is_terminal() {
                    return Err(
                        "Confirmation required in non-interactive mode; re-run with --yes to remove."
                            .to_owned(),
                    );
                }
                if !prompt_yes_no(&format!("Move mod '{mod_id}' to the Recycle Bin? [y/N]: "))? {
                    println!("Cancelled.");
                    return Ok(());
                }
            }
            let outcome = remove_mod(&mods_dir, mod_id, *force).map_err(|e| e.to_string())?;
            println!(
                "Removed '{}' ({} sent to Recycle Bin; settings in _config/{}.toml kept).",
                outcome.mod_id,
                outcome.removed_dir.display(),
                outcome.mod_id
            );
            Ok(())
        }
    }
}

fn run_list(mods_dir: &std::path::Path, json: bool) -> Result<(), String> {
    let report = list_mods(mods_dir).map_err(|e| e.to_string())?;
    if json {
        let out = serde_json::to_string_pretty(&report)
            .map_err(|e| format!("failed to serialize mod list: {e}"))?;
        println!("{out}");
        return Ok(());
    }

    if let Some(warn) = &report.state_warning {
        eprintln!("warning: {warn}");
    }
    if report.game_running {
        println!("Note: the game is currently running (install/remove locked; switches apply on next start).");
    }
    if report.mods.is_empty() {
        println!("No mods installed in {}.", report.mods_dir.display());
        return Ok(());
    }

    println!(
        "{:<24} {:<10} {:<18} {:<15} {:<9} REASON",
        "MOD_ID", "VERSION", "TRUST", "STATE", "INSTALLER"
    );
    for m in &report.mods {
        let version = if m.version.is_empty() {
            "-"
        } else {
            &m.version
        };
        let managed = if m.managed_by_installer {
            "built-in"
        } else {
            "external"
        };
        let reason = match &m.state {
            ModLoadState::On => String::new(),
            ModLoadState::OffByPlayer => "switched off by the player (FX-I011)".to_owned(),
            ModLoadState::OffInManager => "disabled in fablex_load_order.json".to_owned(),
            ModLoadState::OmittedFromLoadOrder => {
                "installed on disk, omitted by fablex_load_order.json".to_owned()
            }
            ModLoadState::NotLoaded { code, summary, .. } => {
                let plain = codes::lookup(code).map_or("", |h| h.title);
                if plain.is_empty() {
                    format!("{code}: {summary}")
                } else {
                    format!("{code}: {plain} — {summary}")
                }
            }
        };
        println!(
            "{:<24} {:<10} {:<18} {:<15} {:<9} {}",
            m.mod_id,
            version,
            m.trust_level.display_label(),
            m.state.short_label(),
            managed,
            reason
        );
    }

    Ok(())
}
