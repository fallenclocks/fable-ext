//! Finds functions that look like lifecycle callbacks but are never called (`FX-W415`).
//!
//! FableExt calls a callback by its exact global name. `OnWorldReady`, `on_update` and
//! `local function on_world_ready` are valid Lua, so nothing fails: the code just never runs.

use fablex_scene::{Diagnostic, ErrorCode, Severity};

use crate::deprecation::{long_bracket_level, skip_long_bracket};

/// Every global function that FableExt calls by name.
pub const LIFECYCLE_CALLBACKS: [&str; 8] = [
    "on_init",
    "on_world_pre_init",
    "on_world_ready",
    "on_tick",
    "on_reload",
    "on_save",
    "on_load",
    "on_shutdown",
];

/// Names from other games and engines, compared without case and underscores.
const FOREIGN_NAMES: [(&str, &str); 17] = [
    ("onupdate", "on_tick"),
    ("onframe", "on_tick"),
    ("oneveryframe", "on_tick"),
    ("onstart", "on_init"),
    ("oninitialize", "on_init"),
    ("onready", "on_world_ready"),
    ("onworldloaded", "on_world_ready"),
    ("onworldload", "on_world_ready"),
    ("onplayerready", "on_world_ready"),
    ("ongameloaded", "on_load"),
    ("ongameload", "on_load"),
    ("onloaded", "on_load"),
    ("ongamesaved", "on_save"),
    ("ongamesave", "on_save"),
    ("onsaving", "on_save"),
    ("onquit", "on_shutdown"),
    ("onexit", "on_shutdown"),
];

/// The callback that `name` was probably meant to be. `None` for a correct or unrelated name.
fn meant(name: &str) -> Option<&'static str> {
    if LIFECYCLE_CALLBACKS.contains(&name) {
        return None;
    }
    let plain: String = name
        .chars()
        .filter(|c| *c != '_')
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if !plain.starts_with("on") {
        return None;
    }
    LIFECYCLE_CALLBACKS
        .into_iter()
        .find(|real| real.replace('_', "") == plain)
        .or_else(|| {
            FOREIGN_NAMES
                .iter()
                .find(|(foreign, _)| *foreign == plain)
                .map(|(_, real)| *real)
        })
        .or_else(|| {
            // One typo in a name long enough that no other word is that close.
            LIFECYCLE_CALLBACKS
                .into_iter()
                .find(|real| real.len() >= 9 && one_edit_apart(&real.replace('_', ""), &plain))
        })
}

fn one_edit_apart(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let rest = a.len().min(b.len()) - start;
    let end = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take(rest)
        .take_while(|(x, y)| x == y)
        .count();
    a.len().max(b.len()) - start - end <= 1
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Token<'a> {
    text: &'a str,
    line: usize,
}

/// Identifiers and single punctuation characters outside comments and strings.
fn tokens(source: &str) -> Vec<Token<'_>> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let mut line = 1;
    while i < bytes.len() {
        let c = bytes[i];
        match c {
            b'\n' => {
                line += 1;
                i += 1;
            }
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                i += 2;
                if let Some(level) = long_bracket_level(bytes, i) {
                    i = skip_long_bracket(bytes, i, level, &mut line);
                } else {
                    while i < bytes.len() && bytes[i] != b'\n' {
                        i += 1;
                    }
                }
            }
            b'[' if long_bracket_level(bytes, i).is_some() => {
                let level = long_bracket_level(bytes, i).unwrap_or(0);
                i = skip_long_bracket(bytes, i, level, &mut line);
            }
            b'"' | b'\'' => {
                i += 1;
                while i < bytes.len() && bytes[i] != c {
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    if bytes.get(i) == Some(&b'\n') {
                        line += 1;
                    }
                    i += 1;
                }
                i += 1;
            }
            _ if c == b'_' || c.is_ascii_alphanumeric() => {
                let start = i;
                while i < bytes.len() && (bytes[i] == b'_' || bytes[i].is_ascii_alphanumeric()) {
                    i += 1;
                }
                out.push(Token {
                    text: &source[start..i],
                    line,
                });
            }
            _ if c.is_ascii_punctuation() => {
                out.push(Token {
                    text: &source[i..=i],
                    line,
                });
                i += 1;
            }
            _ => i += 1,
        }
    }
    out
}

/// `None` unless token `i` is the name in a function definition; then whether it is `local`.
fn defined_at(toks: &[Token<'_>], i: usize) -> Option<bool> {
    let at = |i: usize| toks.get(i).map_or("", |t| t.text);
    let before = |n: usize| i.checked_sub(n).map_or("", |j| toks[j].text);
    // `function name(`, `local function name(`, `name = function(`, `local name = function(`
    let named = before(1) == "function" && at(i + 1) == "(";
    let assigned = at(i + 1) == "=" && at(i + 2) == "function";
    // `t.name`, `t:name` and the fields of a table are not globals.
    if !(named || assigned && !matches!(before(1), "." | ":" | "{" | ",")) {
        return None;
    }
    Some(if named { before(2) } else { before(1) } == "local")
}

/// Whether `source` defines a global function with one of these `names`.
pub(crate) fn defines_any(source: &str, names: &[&str]) -> bool {
    let toks = tokens(source);
    (0..toks.len()).any(|i| names.contains(&toks[i].text) && defined_at(&toks, i) == Some(false))
}

/// `FX-W415` warnings for the `(label, source)` scripts of one mod. A name that any of them
/// uses again, for example as an argument of `fablex.hooks.on`, is left alone.
#[must_use]
pub fn scan_unused_callbacks(mod_id: &str, scripts: &[(String, String)]) -> Vec<Diagnostic> {
    let files: Vec<(&str, Vec<Token<'_>>)> = scripts
        .iter()
        .map(|(label, source)| (label.as_str(), tokens(source)))
        .collect();
    let uses = |name: &str| {
        files
            .iter()
            .flat_map(|(_, toks)| toks)
            .filter(|t| t.text == name)
            .count()
    };
    let mut out = Vec::new();
    for (label, toks) in &files {
        for (i, tok) in toks.iter().enumerate() {
            let Some(local) = defined_at(toks, i) else {
                continue;
            };
            let name = tok.text;
            let (what, why, fix) = if let Some(real) = meant(name) {
                (
                    format!("'{name}' in '{label}' line {} is never called", tok.line),
                    format!("FableExt has no callback named '{name}'. It calls '{real}'."),
                    format!(
                        "Rename it to '{real}', or call it yourself if it is your own function."
                    ),
                )
            } else if local && LIFECYCLE_CALLBACKS.contains(&name) {
                (
                    format!(
                        "'{name}' in '{label}' line {} is local, so it is never called",
                        tok.line
                    ),
                    "FableExt finds callbacks by their global name and cannot see a local one."
                        .to_owned(),
                    format!("Remove 'local' in front of '{name}'."),
                )
            } else {
                continue;
            };
            if uses(name) > 1 {
                continue;
            }
            out.push(
                Diagnostic::new(
                    ErrorCode::FxW415,
                    Severity::Warning,
                    what,
                    vec![mod_id.to_owned()],
                    why,
                    fix,
                )
                .with_location(format!("{label}:{}", tok.line)),
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(source: &str) -> Vec<String> {
        scan_unused_callbacks("m", &[("scripts/init.lua".into(), source.into())])
            .into_iter()
            .map(|d| {
                format!(
                    "{}: {} {}",
                    d.location.unwrap_or_default(),
                    d.what,
                    d.how_to_fix
                )
            })
            .collect()
    }

    #[test]
    fn misnamed_and_local_callbacks_are_found() {
        for (code, fix) in [
            ("function OnWorldReady() end", "'on_world_ready'"),
            ("function onTick(dt) end", "'on_tick'"),
            ("function on_update(dt) end", "'on_tick'"),
            ("on_update = function(dt) end", "'on_tick'"),
            ("function on_world_redy() end", "'on_world_ready'"),
            ("local function on_world_ready() end", "Remove 'local'"),
            ("local on_save = function() end", "Remove 'local'"),
        ] {
            let found = scan(&format!("\n{code}"));
            assert_eq!(found.len(), 1, "{code}: {found:?}");
            assert!(found[0].contains(fix), "{code}: {found:?}");
            assert!(found[0].starts_with("scripts/init.lua:2: "), "{found:?}");
        }
    }

    #[test]
    fn working_code_is_left_alone() {
        for code in [
            "function on_world_ready() end function on_tick(dt) end",
            "local function on_tick(dt) end fablex.hooks.on('tick', on_tick)",
            "local function on_update() end fablex.every(1, on_update)",
            "local function on_save() end _G.on_save = on_save",
            "local M = {} function M.on_update() end function M:OnTick() end return M",
            "local ui = { on_update = function() end, on_exit = function() end }",
            "function on_item_added() end function once() end function on_hit() end",
            "-- function OnTick() end\n--[[ function on_update() end ]] local s = 'function OnTick()'",
        ] {
            assert_eq!(scan(code), Vec::<String>::new(), "{code}");
        }
        let split = [
            ("a.lua".to_owned(), "function on_start() end".to_owned()),
            ("b.lua".to_owned(), "on_start()".to_owned()),
        ];
        assert!(scan_unused_callbacks("m", &split).is_empty());
    }
}
