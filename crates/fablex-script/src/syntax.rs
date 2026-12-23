//! Static Lua 5.4 syntax checking (`FX-E401`) without executing mod code.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use fablex_scene::{Diagnostic, ErrorCode, ModManifest, Severity};
use mlua::chunk::ChunkMode;
use mlua::{Error as LuaError, Lua, LuaOptions, StdLib};

/// Validates Lua 5.4 source syntax without executing the chunk (`FX-E401`).
///
/// Empty or comment-only scripts parse cleanly to a no-op chunk and return `Ok(())`.
/// Syntax errors produce a structured [`Diagnostic`] attributing only `mod_id` with
/// exact script file name and line/syntax details.
#[allow(clippy::result_large_err)]
pub fn check_lua_syntax(source: &str, chunk_name: &str, mod_id: &str) -> Result<(), Diagnostic> {
    let lua = Lua::new_with(StdLib::NONE, LuaOptions::default()).map_err(|err| {
        Diagnostic::new(
            ErrorCode::FxE401,
            Severity::Error,
            format!("Failed to initialize Lua 5.4 parser for '{chunk_name}'"),
            vec![mod_id.to_owned()],
            format!("Lua parser initialization failed: {err}"),
            "Verify fablex-script Lua 5.4 runtime initialization.",
        )
        .with_location(chunk_name)
    })?;

    let full_chunk = format!("@{chunk_name}");
    let compile_res = lua
        .load(source)
        .set_name(&full_chunk)
        .set_mode(ChunkMode::Text)
        .into_function();

    match compile_res {
        Ok(_) => Ok(()),
        Err(LuaError::SyntaxError {
            message,
            incomplete_input,
        }) => {
            let line_hint = extract_line_hint(&message);
            let what = if let Some(line) = line_hint {
                format!("Lua syntax error in '{chunk_name}' line {line} (mod '{mod_id}')")
            } else {
                format!("Lua syntax error in '{chunk_name}' (mod '{mod_id}')")
            };
            let suffix = if incomplete_input {
                " (unexpected EOF / incomplete block)"
            } else {
                ""
            };
            Err(Diagnostic::new(
                ErrorCode::FxE401,
                Severity::Error,
                what,
                vec![mod_id.to_owned()],
                format!("Lua 5.4 parser rejected '{chunk_name}'{suffix}: {message}"),
                format!(
                    "Fix the Lua 5.4 syntax error in '{chunk_name}' and re-run `fablex check`."
                ),
            )
            .with_location(chunk_name))
        }
        Err(other) => Err(Diagnostic::new(
            ErrorCode::FxE401,
            Severity::Error,
            format!("Lua compilation error in '{chunk_name}' (mod '{mod_id}')"),
            vec![mod_id.to_owned()],
            format!("Lua 5.4 compiler rejected '{chunk_name}': {other}"),
            format!(
                "Ensure '{chunk_name}' is valid UTF-8 Lua 5.4 text source (not precompiled bytecode)."
            ),
        )
        .with_location(chunk_name)),
    }
}

/// Validates all Lua 5.4 script files declared in `manifest.tiers.scripts` and
/// present under `<mod_dir>/scripts/` (`FX-E401`), and warns on deprecated `fablex.*`
/// functions they name (`FX-E404`).
#[must_use]
pub fn check_mod_scripts(mod_id: &str, mod_dir: &Path, manifest: &ModManifest) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let mut checked_paths: BTreeSet<PathBuf> = BTreeSet::new();

    if let Some(ref tiers) = manifest.tiers {
        for rel_vp in &tiers.scripts {
            let abs = mod_dir.join(rel_vp.as_str());
            checked_paths.insert(abs.clone());
            check_single_script_file(&abs, rel_vp.as_str(), mod_id, true, &mut diagnostics);
        }
    }

    let scripts_dir = mod_dir.join("scripts");
    if scripts_dir.is_dir() {
        for abs in collect_lua_files_sorted(&scripts_dir) {
            if checked_paths.insert(abs.clone()) {
                let rel_display = abs
                    .strip_prefix(mod_dir)
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_else(|_| abs.display().to_string());
                check_single_script_file(&abs, &rel_display, mod_id, false, &mut diagnostics);
            }
        }
    }

    diagnostics.extend(check_mod_callbacks(mod_id, mod_dir, manifest));
    diagnostics
}

/// `FX-W415` warnings for the functions of a mod's scripts that look like lifecycle callbacks
/// but are never called. Unreadable files are left to [`check_mod_scripts`].
#[must_use]
pub fn check_mod_callbacks(
    mod_id: &str,
    mod_dir: &Path,
    manifest: &ModManifest,
) -> Vec<Diagnostic> {
    let scripts = read_scripts(mod_dir, manifest);
    crate::callback_names::scan_unused_callbacks(mod_id, &scripts)
}

/// Whether a script of the mod defines a global function with one of these `names`.
#[must_use]
pub fn defines_any(mod_dir: &Path, manifest: &ModManifest, names: &[&str]) -> bool {
    read_scripts(mod_dir, manifest)
        .iter()
        .any(|(_, source)| crate::callback_names::defines_any(source, names))
}

/// `(path in the mod, source)` of every readable script of a mod.
fn read_scripts(mod_dir: &Path, manifest: &ModManifest) -> Vec<(String, String)> {
    let mut paths: BTreeSet<PathBuf> = manifest
        .tiers
        .iter()
        .flat_map(|tiers| &tiers.scripts)
        .map(|rel| mod_dir.join(rel.as_str()))
        .collect();
    paths.extend(collect_lua_files_sorted(&mod_dir.join("scripts")));
    paths
        .into_iter()
        .filter_map(|abs| {
            let label = abs.strip_prefix(mod_dir).unwrap_or(&abs);
            let label = label.to_string_lossy().replace('\\', "/");
            Some((label, std::fs::read_to_string(&abs).ok()?))
        })
        .collect()
}

fn check_single_script_file(
    abs_path: &Path,
    chunk_label: &str,
    mod_id: &str,
    required: bool,
    diagnostics: &mut Vec<Diagnostic>,
) {
    match std::fs::read_to_string(abs_path) {
        Ok(source) => {
            if let Err(diag) = check_lua_syntax(&source, chunk_label, mod_id) {
                diagnostics.push(diag);
            } else {
                diagnostics.extend(crate::deprecation::scan_deprecated_uses(
                    &source,
                    chunk_label,
                    mod_id,
                    crate::deprecation::DEPRECATED_LUA_API,
                ));
            }
        }
        Err(err) => {
            if required || err.kind() != std::io::ErrorKind::NotFound {
                diagnostics.push(
                    Diagnostic::new(
                        ErrorCode::FxE401,
                        Severity::Error,
                        format!("Failed to read Lua script '{chunk_label}' in mod '{mod_id}'"),
                        vec![mod_id.to_owned()],
                        format!("I/O error reading '{chunk_label}': {err}"),
                        format!(
                            "Verify '{chunk_label}' exists inside mod '{mod_id}' and is valid UTF-8."
                        ),
                    )
                    .with_location(chunk_label),
                );
            }
        }
    }
}

fn collect_lua_files_sorted(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            // Links and junctions are skipped, never followed.
            let Ok(ft) = entry.file_type() else { continue };
            let p = entry.path();
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("lua"))
            {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

fn extract_line_hint(message: &str) -> Option<u32> {
    // mlua formats syntax errors as "[string \"@file.lua\"]:LINE: message" or "file.lua:LINE: ..."
    let mut rest = message;
    if let Some(after_bracket) = rest.strip_prefix("[string ") {
        if let Some(idx) = after_bracket.find("]:") {
            rest = &after_bracket[idx + 2..];
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            return digits.parse::<u32>().ok();
        }
    }
    for part in rest.split(':') {
        let trimmed = part.trim();
        if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit()) {
            if let Ok(line) = trimmed.parse::<u32>() {
                return Some(line);
            }
        }
    }
    None
}
