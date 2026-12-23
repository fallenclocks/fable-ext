//! Deprecated Lua API entries (`FX-E404`).
//!
//! The stability policy (docs: `reference/stability.md`) promises that a `fablex.*` function
//! keeps its name, arguments and return values from launch on. When one has to change, the old
//! name stays and is listed in [`DEPRECATED_LUA_API`]. Then:
//!
//! - the runtime wraps it so the first call from each mod logs one `FX-E404` warning naming the
//!   mod, the function and its replacement;
//! - `fablex check` warns on every script that names it ([`scan_deprecated_uses`]);
//! - the LuaLS stubs mark it `---@deprecated`, so editors strike it through ([`mark_stubs`]).

use std::collections::BTreeSet;

use fablex_scene::{Diagnostic, ErrorCode, Severity};
use mlua::{Function, Lua, Result as LuaResult, Table, Value};

/// One deprecated `fablex.*` function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Deprecation {
    /// Full dotted path, for example `"fablex.config.load"`.
    pub path: &'static str,
    /// What to call instead, for example `"fablex.config.get_all"`.
    pub replacement: &'static str,
    /// FableExt version whose runtime first warns about it, for example `"0.3.0"`.
    pub since: &'static str,
}

impl Deprecation {
    /// The one-line warning the runtime logs and `fablex check` reports.
    #[must_use]
    pub fn message(&self, mod_id: &str) -> String {
        format!(
            "FX-E404: mod '{mod_id}' calls {}, deprecated since FableExt {}. It still works; use {} instead.",
            self.path, self.since, self.replacement
        )
    }
}

/// Every deprecated Lua function. Empty at launch: nothing has been deprecated yet.
///
/// To deprecate a function, keep its binding, add an entry here and regenerate the stubs
/// (`fablex codegen`). Never remove a binding in the release that first lists it.
pub const DEPRECATED_LUA_API: &[Deprecation] = &[];

/// Replaces each deprecated function on the global `fablex` table with a Lua closure that calls
/// `on_first_use` and then the original. The closure is plain Lua, so functions that yield
/// (`fablex.wait`) keep working inside tasks. Paths that do not resolve to a function are skipped.
pub(crate) fn wrap_deprecated_functions(
    lua: &Lua,
    entries: &'static [Deprecation],
    on_first_use: impl Fn(&'static Deprecation) + Send + Clone + 'static,
) -> LuaResult<()> {
    if entries.is_empty() {
        return Ok(());
    }
    let make_wrapper: Function = lua
        .load(
            "local orig, warn = ...\n\
             local warned = false\n\
             return function(...)\n\
               if not warned then warned = true; warn() end\n\
               return orig(...)\n\
             end",
        )
        .set_name("=fablex.deprecation")
        .into_function()?;
    let root: Table = lua.globals().raw_get("fablex")?;
    for entry in entries {
        let Some((parent, name)) = resolve_parent(&root, entry.path)? else {
            continue;
        };
        let Value::Function(orig) = parent.raw_get::<Value>(name)? else {
            continue;
        };
        let notify = on_first_use.clone();
        let warn = lua.create_function(move |_, ()| {
            notify(entry);
            Ok(())
        })?;
        let wrapped: Function = make_wrapper.call((orig, warn))?;
        parent.raw_set(name, wrapped)?;
    }
    Ok(())
}

/// Walks `fablex.a.b.c` to the table holding `c`. Returns `None` when a segment is missing.
fn resolve_parent<'p>(root: &Table, path: &'p str) -> LuaResult<Option<(Table, &'p str)>> {
    let mut segments = path.split('.');
    if segments.next() != Some("fablex") {
        return Ok(None);
    }
    let rest: Vec<&str> = segments.collect();
    let Some((last, middle)) = rest.split_last() else {
        return Ok(None);
    };
    let mut table = root.clone();
    for seg in middle {
        match table.raw_get::<Value>(*seg)? {
            Value::Table(t) => table = t,
            _ => return Ok(None),
        }
    }
    Ok(Some((table, last)))
}

/// Returns `FX-E404` warnings for each deprecated path that `source` names, with its first line.
///
/// This is a token scan, not a type check: it finds `fablex.config.load` and
/// uses such as `local f = fablex.config.load`, but not a call made
/// through a local alias (`local c = fablex.config; c.load()`). The runtime warning covers those.
#[must_use]
pub fn scan_deprecated_uses(
    source: &str,
    chunk_label: &str,
    mod_id: &str,
    entries: &[Deprecation],
) -> Vec<Diagnostic> {
    if entries.is_empty() {
        return Vec::new();
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for (line, chain) in dotted_chains(source) {
        for entry in entries {
            let hit = chain == entry.path
                || chain
                    .strip_prefix(entry.path)
                    .is_some_and(|rest| rest.starts_with('.') || rest.starts_with(':'));
            if hit && seen.insert(entry.path) {
                out.push(
                    Diagnostic::new(
                        ErrorCode::FxE404,
                        Severity::Warning,
                        format!(
                            "'{chunk_label}' line {line} uses {}, which is deprecated",
                            entry.path
                        ),
                        vec![mod_id.to_owned()],
                        entry.message(mod_id),
                        format!(
                            "Replace {} with {}. The old name keeps working for now; see the stability policy for when it goes.",
                            entry.path, entry.replacement
                        ),
                    )
                    .with_location(format!("{chunk_label}:{line}")),
                );
            }
        }
    }
    out
}

/// Yields `(line, "a.b.c")` for every identifier chain joined by `.` outside comments and
/// strings. Whitespace around the dots is allowed, as Lua allows it.
fn dotted_chains(source: &str) -> Vec<(usize, String)> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let mut line = 1;
    let mut chain = String::new();
    let mut chain_line = 1;
    let mut expect_ident = false;

    let flush = |chain: &mut String, chain_line: usize, out: &mut Vec<(usize, String)>| {
        if chain.contains('.') {
            out.push((chain_line, std::mem::take(chain)));
        } else {
            chain.clear();
        }
    };

    while i < bytes.len() {
        let c = bytes[i];
        match c {
            b'\n' => {
                line += 1;
                i += 1;
            }
            b' ' | b'\t' | b'\r' => i += 1,
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                flush(&mut chain, chain_line, &mut out);
                expect_ident = false;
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
                flush(&mut chain, chain_line, &mut out);
                expect_ident = false;
                let level = long_bracket_level(bytes, i).unwrap_or(0);
                i = skip_long_bracket(bytes, i, level, &mut line);
            }
            b'"' | b'\'' => {
                flush(&mut chain, chain_line, &mut out);
                expect_ident = false;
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
            b'.' if bytes.get(i + 1) != Some(&b'.') && !chain.is_empty() && !expect_ident => {
                chain.push('.');
                expect_ident = true;
                i += 1;
            }
            b':' if bytes.get(i + 1) != Some(&b':') && !chain.is_empty() && !expect_ident => {
                chain.push(':');
                expect_ident = true;
                i += 1;
            }
            _ if c == b'_' || c.is_ascii_alphabetic() => {
                let start = i;
                while i < bytes.len() && (bytes[i] == b'_' || bytes[i].is_ascii_alphanumeric()) {
                    i += 1;
                }
                let ident = &source[start..i];
                if expect_ident {
                    chain.push_str(ident);
                    expect_ident = false;
                } else {
                    flush(&mut chain, chain_line, &mut out);
                    chain.push_str(ident);
                    chain_line = line;
                }
            }
            _ => {
                flush(&mut chain, chain_line, &mut out);
                expect_ident = false;
                i += 1;
            }
        }
    }
    flush(&mut chain, chain_line, &mut out);
    out
}

/// `Some(level)` when `bytes[i..]` opens a long bracket `[[` or `[==[`.
pub(crate) fn long_bracket_level(bytes: &[u8], i: usize) -> Option<usize> {
    if bytes.get(i) != Some(&b'[') {
        return None;
    }
    let mut j = i + 1;
    while bytes.get(j) == Some(&b'=') {
        j += 1;
    }
    (bytes.get(j) == Some(&b'[')).then_some(j - i - 1)
}

/// Skips past the long bracket opened at `i`, counting newlines. Returns the index after it.
pub(crate) fn skip_long_bracket(bytes: &[u8], i: usize, level: usize, line: &mut usize) -> usize {
    let mut j = i + level + 2;
    while j < bytes.len() {
        if bytes[j] == b'\n' {
            *line += 1;
        }
        if bytes[j] == b']'
            && bytes.get(j + 1 + level) == Some(&b']')
            && bytes[j + 1..j + 1 + level].iter().all(|&b| b == b'=')
        {
            return j + level + 2;
        }
        j += 1;
    }
    bytes.len()
}

/// Adds a `---@deprecated` line above each deprecated function in the LuaLS stubs.
///
/// `fablex.<field>.<name>` is found through the stubs' `fablex.<field> = <Class>` lines, so the
/// marker lands on `function <Class>.<name>(`; `fablex.<name>` lands on `function fablex.<name>(`.
#[must_use]
pub fn mark_stubs(stubs: &str, entries: &[Deprecation]) -> String {
    if entries.is_empty() {
        return stubs.to_owned();
    }
    let mut targets = Vec::new();
    for entry in entries {
        let parts: Vec<&str> = entry.path.split('.').collect();
        let decl = match parts.as_slice() {
            ["fablex", name] => Some(format!("function fablex.{name}(")),
            ["fablex", field, name] => {
                let assign = format!("fablex.{field} = ");
                stubs
                    .lines()
                    .find_map(|l| l.strip_prefix(&assign))
                    .map(|class| format!("function {}.{name}(", class.trim()))
            }
            _ => None,
        };
        if let Some(decl) = decl {
            targets.push((decl, entry));
        }
    }

    let lines: Vec<&str> = stubs.split('\n').collect();
    let mut out = String::with_capacity(stubs.len() + 128);
    let mut pending: Vec<String> = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        if !line.starts_with("---") {
            if let Some((_, entry)) = targets.iter().find(|(d, _)| line.starts_with(d.as_str())) {
                // Insert right after the description lines, before the first `---@` tag.
                let tag_at = pending
                    .iter()
                    .position(|l| l.starts_with("---@"))
                    .unwrap_or(pending.len());
                pending.insert(
                    tag_at,
                    format!(
                        "---@deprecated Since FableExt {}: use `{}` instead.",
                        entry.since, entry.replacement
                    ),
                );
            }
            for p in pending.drain(..) {
                out.push_str(&p);
                out.push('\n');
            }
            out.push_str(line);
            if idx + 1 < lines.len() {
                out.push('\n');
            }
        } else {
            pending.push((*line).to_owned());
        }
    }
    for p in pending {
        out.push_str(&p);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    static TEST_ENTRIES: &[Deprecation] = &[
        Deprecation {
            path: "fablex.config.load",
            replacement: "fablex.config.get_all",
            since: "0.3.0",
        },
        Deprecation {
            path: "fablex.old_now",
            replacement: "fablex.now",
            since: "0.3.0",
        },
    ];

    #[test]
    fn listed_entries_are_well_formed_and_tagged_in_the_stubs() {
        let stubs = crate::codegen::generate_luals_stubs();
        for entry in DEPRECATED_LUA_API {
            assert!(entry.path.starts_with("fablex."), "{}", entry.path);
            assert!(
                entry.replacement.starts_with("fablex."),
                "{}",
                entry.replacement
            );
            semver::Version::parse(entry.since).expect("since is a SemVer version");
            let tag = format!("use `{}` instead.", entry.replacement);
            assert!(stubs.contains(&tag), "{} has no stub to tag", entry.path);
        }
    }

    #[test]
    fn wrapper_warns_once_and_forwards_arguments_and_results() {
        let lua = Lua::new();
        lua.load(
            "fablex = { config = { load = function(a, b) return a + b, 'ok' end }, \
                        old_now = function() return 7 end }",
        )
        .exec()
        .unwrap();
        let warned: Arc<Mutex<Vec<&'static str>>> = Arc::default();
        let sink = Arc::clone(&warned);
        wrap_deprecated_functions(&lua, TEST_ENTRIES, move |d| {
            sink.lock().unwrap().push(d.path);
        })
        .unwrap();

        let (sum, tag): (i64, String) = lua
            .load("local s, t = fablex.config.load(2, 3); fablex.config.load(1, 1); return s, t")
            .eval()
            .unwrap();
        assert_eq!((sum, tag.as_str()), (5, "ok"));
        let now: i64 = lua.load("return fablex.old_now()").eval().unwrap();
        assert_eq!(now, 7);
        assert_eq!(
            *warned.lock().unwrap(),
            vec!["fablex.config.load", "fablex.old_now"]
        );
    }

    #[test]
    fn wrapper_keeps_yielding_functions_yieldable() {
        let lua = Lua::new();
        lua.load("fablex = { old_now = coroutine.yield }")
            .exec()
            .unwrap();
        wrap_deprecated_functions(&lua, TEST_ENTRIES, |_| {}).unwrap();
        let got: i64 = lua
            .load(
                "local co = coroutine.wrap(function() fablex.old_now(41); return 1 end)\n\
                 return co() + 1",
            )
            .eval()
            .unwrap();
        assert_eq!(got, 42);
    }

    #[test]
    fn wrapper_skips_missing_paths() {
        let lua = Lua::new();
        lua.load("fablex = {}").exec().unwrap();
        wrap_deprecated_functions(&lua, TEST_ENTRIES, |_| {}).unwrap();
    }

    #[test]
    fn scan_finds_uses_outside_comments_and_strings() {
        let src = "-- fablex.config.load() in a comment\n\
                   local s = \"fablex.config.load\"\n\
                   --[[ fablex.config.load\n ]]\n\
                   local cfg = fablex.config.load()\n\
                   local again = fablex . config . load\n\
                   local fine = fablex.config.get_all()\n";
        let diags = scan_deprecated_uses(src, "scripts/init.lua", "demo", TEST_ENTRIES);
        assert_eq!(diags.len(), 1, "{diags:#?}");
        let d = &diags[0];
        assert_eq!(d.code, ErrorCode::FxE404);
        assert_eq!(d.severity, Severity::Warning);
        assert_eq!(d.location.as_deref(), Some("scripts/init.lua:5"));
        assert!(d.how_to_fix.contains("fablex.config.get_all"));
    }

    #[test]
    fn scan_ignores_longer_names_sharing_a_prefix() {
        let src = "fablex.config.loader()\nfablex.old_nowhere()\n";
        assert!(scan_deprecated_uses(src, "a.lua", "demo", TEST_ENTRIES).is_empty());
        let method = "fablex.old_now:thing()\n";
        assert_eq!(
            scan_deprecated_uses(method, "a.lua", "demo", TEST_ENTRIES).len(),
            1
        );
    }

    #[test]
    fn stubs_get_deprecated_tags() {
        let stubs = crate::codegen::generate_luals_stubs_unmarked();
        let with_load = stubs.replace(
            "function FablexConfig.get_all() end",
            "function FablexConfig.get_all() end\n\n---Old name.\n---@return table\nfunction FablexConfig.load() end",
        );
        let marked = mark_stubs(&with_load, TEST_ENTRIES);
        assert!(marked.contains(
            "---Old name.\n---@deprecated Since FableExt 0.3.0: use `fablex.config.get_all` instead.\n---@return table\nfunction FablexConfig.load() end"
        ));
        assert_eq!(mark_stubs(&stubs, &[]), stubs);
    }
}
