//! `fablex api [QUERY] [--json]`: look up the Lua API from the command line.
//!
//! Reads the same reference as `sdk-types/fablex_api.json`, so people and coding assistants
//! can check a signature without opening the docs.

use std::fmt::Write as _;

use fablex_script::api_json::{LuaAlias, LuaCallback, LuaClass, LuaFunction};
use fablex_script::{lua_api, LuaApi, LuaApiStability};
use serde::Serialize;

use crate::cli::ApiArgs;

/// One search hit.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Hit<'a> {
    Function(&'a LuaFunction),
    Callback(&'a LuaCallback),
    Class(&'a LuaClass),
    Alias(&'a LuaAlias),
}

impl Hit<'_> {
    fn name(&self) -> &str {
        match self {
            Hit::Function(f) => &f.path,
            Hit::Callback(c) => &c.name,
            Hit::Class(c) => &c.name,
            Hit::Alias(a) => &a.name,
        }
    }
}

/// Executes `fablex api`.
pub fn execute(args: &ApiArgs) -> Result<(), String> {
    let api = lua_api();
    let Some(query) = args
        .query
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
    else {
        if args.json {
            println!("{}", to_json(&api)?);
        } else {
            print!("{}", overview(&api));
        }
        return Ok(());
    };

    let hits = search(&api, query);
    if hits.is_empty() {
        return Err(format!(
            "nothing in the Lua API matches '{query}'. Run `fablex api` to list everything."
        ));
    }
    if args.json {
        println!("{}", to_json(&hits)?);
        return Ok(());
    }
    if hits.len() == 1 {
        print!("{}", detail(&hits[0]));
    } else {
        println!("{} matches for '{query}':", hits.len());
        for h in &hits {
            println!("  {}", one_line(h));
        }
        println!(
            "\nAsk for one by its full name, such as `fablex api {}`.",
            hits[0].name()
        );
    }
    Ok(())
}

fn to_json<T: Serialize + ?Sized>(value: &T) -> Result<String, String> {
    serde_json::to_string_pretty(value).map_err(|e| format!("failed to serialize: {e}"))
}

/// Exact name first (with or without `fablex.`), else every name containing the query.
fn search<'a>(api: &'a LuaApi, query: &str) -> Vec<Hit<'a>> {
    let all: Vec<Hit<'a>> = api
        .functions
        .iter()
        .map(Hit::Function)
        .chain(
            api.classes
                .iter()
                .flat_map(|c| c.methods.iter().map(Hit::Function)),
        )
        .chain(api.callbacks.iter().map(Hit::Callback))
        .chain(api.classes.iter().map(Hit::Class))
        .chain(api.aliases.iter().map(Hit::Alias))
        .collect();

    let q = query.to_ascii_lowercase();
    let q = q.trim_end_matches("()");
    let qualified = format!("fablex.{q}");
    let exact: Vec<Hit<'a>> = all
        .iter()
        .filter(|h| {
            let n = h.name().to_ascii_lowercase();
            n == q || n == qualified
        })
        .copied()
        .collect();
    if !exact.is_empty() {
        return exact;
    }
    all.iter()
        .filter(|h| h.name().to_ascii_lowercase().contains(q))
        .copied()
        .collect()
}

fn one_line(h: &Hit<'_>) -> String {
    match h {
        Hit::Function(f) => f.signature.clone(),
        Hit::Callback(c) => format!("{} (callback you define): {}", c.name, c.ty),
        Hit::Class(c) => format!("{} (table)", c.name),
        Hit::Alias(a) => format!("{} (type)", a.name),
    }
}

fn detail(h: &Hit<'_>) -> String {
    let mut out = String::new();
    match h {
        Hit::Function(f) => {
            let _ = writeln!(out, "{}", f.signature);
            if f.stability == LuaApiStability::Experimental.as_str() {
                let _ = writeln!(
                    out,
                    "\nExperimental: does nothing in Fable yet, only in the mock game."
                );
            }
            if !f.description.is_empty() {
                let _ = writeln!(out, "\n{}", f.description);
            }
            if !f.params.is_empty() {
                let _ = writeln!(out, "\nParameters:");
                for p in &f.params {
                    let opt = if p.optional { " (optional)" } else { "" };
                    let _ = write!(out, "  {}: {}{opt}", p.name, p.ty);
                    if !p.description.is_empty() {
                        let _ = write!(out, " - {}", p.description);
                    }
                    out.push('\n');
                }
            }
            if !f.returns.is_empty() {
                let _ = writeln!(out, "\nReturns:");
                for r in &f.returns {
                    let _ = write!(out, "  {}", r.ty);
                    if !r.name.is_empty() {
                        let _ = write!(out, " {}", r.name);
                    }
                    if !r.description.is_empty() {
                        let _ = write!(out, " - {}", r.description);
                    }
                    out.push('\n');
                }
            }
        }
        Hit::Callback(c) => {
            let _ = writeln!(out, "{} (a global function your mod may define)", c.name);
            let _ = writeln!(out, "\nType: {}", c.ty);
            if !c.description.is_empty() {
                let _ = writeln!(out, "\n{}", c.description);
            }
        }
        Hit::Class(c) => {
            let _ = writeln!(out, "{} (table)", c.name);
            if let Some(p) = &c.path {
                let _ = writeln!(
                    out,
                    "\nFunctions are under {p}. Run `fablex api {p}.` to list them."
                );
            }
            if !c.description.is_empty() {
                let _ = writeln!(out, "\n{}", c.description);
            }
            if !c.methods.is_empty() {
                let _ = writeln!(out, "\nMethods (call with `:`):");
                for m in &c.methods {
                    let _ = writeln!(out, "  {}", m.signature);
                }
            }
            if !c.fields.is_empty() {
                let _ = writeln!(out, "\nFields:");
                for f in &c.fields {
                    let _ = write!(out, "  {}: {}", f.name, f.ty);
                    if !f.description.is_empty() {
                        let _ = write!(out, " - {}", f.description);
                    }
                    out.push('\n');
                }
            }
        }
        Hit::Alias(a) => {
            let _ = writeln!(out, "{} (type)", a.name);
            if !a.ty.is_empty() {
                let _ = writeln!(out, "\n= {}", a.ty);
            }
            if !a.values.is_empty() {
                let _ = writeln!(out, "\nValues:");
                for v in &a.values {
                    let _ = writeln!(out, "  {v}");
                }
            }
        }
    }
    out
}

fn overview(api: &LuaApi) -> String {
    let mut out = String::from("Functions:\n");
    for f in &api.functions {
        let _ = writeln!(out, "  {}", f.signature);
    }
    out.push_str("\nCallbacks your mod may define:\n");
    for c in &api.callbacks {
        let _ = writeln!(out, "  {}: {}", c.name, c.ty);
    }
    out.push_str(
        "\nRun `fablex api <name>` for details, or `fablex api --json` for everything as JSON.\n",
    );
    out
}
