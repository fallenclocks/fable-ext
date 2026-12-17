//! Machine-readable Lua API reference (`sdk-types/fablex_api.json`).
//!
//! Built by parsing the generated LuaLS stubs, so the JSON, the editor autocomplete and the
//! runtime (checked by the `luals_coverage` test) cannot drift apart. Coding assistants and
//! tools read this file, or ask `fablex api <name>`, instead of scraping the Markdown docs.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::codegen::generate_luals_stubs;

/// Version of the JSON layout. Bump it when a field is renamed or removed.
pub const API_JSON_SCHEMA: &str = "fablex-lua-api/1";

/// The whole Lua API surface.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LuaApi {
    /// Always [`API_JSON_SCHEMA`].
    pub schema: String,
    /// Every function a mod can call, by full path (`fablex.player.set_health`).
    pub functions: Vec<LuaFunction>,
    /// Global functions a mod may define, which the runtime calls (`on_init`, `on_tick`).
    pub callbacks: Vec<LuaCallback>,
    /// Table shapes passed to or returned from functions (`FablexHookContext`).
    pub classes: Vec<LuaClass>,
    /// Named types, such as the list of hook points.
    pub aliases: Vec<LuaAlias>,
}

/// One callable function.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LuaFunction {
    /// Full path from the `fablex` global, such as `fablex.config.get`.
    pub path: String,
    /// Lua call signature, such as `fablex.config.get(key, default)`.
    pub signature: String,
    /// What it does. May be empty.
    pub description: String,
    /// Stability guarantee at 0.1.0 (`"stable"`, `"preview"`, or `"parked"`, `#284`).
    #[serde(default)]
    pub stability: String,
    /// Parameters, in order.
    pub params: Vec<LuaParam>,
    /// Return values, in order.
    pub returns: Vec<LuaReturn>,
}

/// One function parameter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LuaParam {
    /// Parameter name.
    pub name: String,
    /// LuaLS type, such as `string` or `fun(ctx: FablexHookContext)`.
    #[serde(rename = "type")]
    pub ty: String,
    /// Whether the argument may be left out.
    pub optional: bool,
    /// Extra notes (range, units). May be empty.
    pub description: String,
}

/// One return value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LuaReturn {
    /// LuaLS type.
    #[serde(rename = "type")]
    pub ty: String,
    /// Name, when the stub gives one.
    pub name: String,
    /// Extra notes. May be empty.
    pub description: String,
}

/// A global a mod may define.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LuaCallback {
    /// Global name, such as `on_world_ready`.
    pub name: String,
    /// LuaLS function type.
    #[serde(rename = "type")]
    pub ty: String,
    /// When the runtime calls it.
    pub description: String,
}

/// A table shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LuaClass {
    /// Class name, such as `FablexHookContext`.
    pub name: String,
    /// The `fablex.*` path whose functions belong to this class, when there is one.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub path: Option<String>,
    /// Description. May be empty.
    pub description: String,
    /// Fields, in order.
    pub fields: Vec<LuaField>,
    /// Methods called with `:` on a value of this class (`actor:get("key")`), in order.
    /// Their `path` is `Class:method`.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub methods: Vec<LuaFunction>,
}

/// A field of a class.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LuaField {
    /// Field name.
    pub name: String,
    /// LuaLS type.
    #[serde(rename = "type")]
    pub ty: String,
    /// Whether the field may be nil.
    pub optional: bool,
    /// Description. May be empty.
    pub description: String,
}

/// A named type.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LuaAlias {
    /// Alias name.
    pub name: String,
    /// The type it stands for, when it is not a list of values.
    #[serde(rename = "type")]
    pub ty: String,
    /// Allowed literal values (for string enums), in order.
    pub values: Vec<String>,
}

/// Parses the current LuaLS stubs into a [`LuaApi`].
#[must_use]
pub fn lua_api() -> LuaApi {
    parse_luals_stubs(&generate_luals_stubs())
}

/// Generates `sdk-types/fablex_api.json`: pretty JSON with LF line endings and a final newline.
#[must_use]
pub fn generate_api_json() -> String {
    let mut text = serde_json::to_string_pretty(&lua_api()).expect("API serializes");
    text.push('\n');
    text
}

/// Parses LuaLS stub text, as written by [`generate_luals_stubs`].
///
/// # Panics
/// When a function belongs to a class that is not reachable from the `fablex` global, because
/// the stub would then describe a function that no mod can call.
#[must_use]
pub fn parse_luals_stubs(stubs: &str) -> LuaApi {
    let class_path = class_paths(stubs);

    let mut api = LuaApi {
        schema: API_JSON_SCHEMA.to_owned(),
        functions: Vec::new(),
        callbacks: Vec::new(),
        classes: Vec::new(),
        aliases: Vec::new(),
    };

    let mut doc: Vec<String> = Vec::new();
    let mut params: Vec<LuaParam> = Vec::new();
    let mut returns: Vec<LuaReturn> = Vec::new();
    let mut type_ann: Option<String> = None;
    let mut current_class: Option<usize> = None;
    let mut current_alias: Option<usize> = None;

    let reset = |doc: &mut Vec<String>,
                 params: &mut Vec<LuaParam>,
                 returns: &mut Vec<LuaReturn>,
                 type_ann: &mut Option<String>| {
        doc.clear();
        params.clear();
        returns.clear();
        *type_ann = None;
    };

    for raw in stubs.lines() {
        let line = raw.trim_end();

        if let Some(rest) = line.strip_prefix("---@alias ") {
            let (name, ty) = split_word(rest);
            api.aliases.push(LuaAlias {
                name: name.to_owned(),
                ty: ty.trim().to_owned(),
                values: Vec::new(),
            });
            current_alias = Some(api.aliases.len() - 1);
            current_class = None;
            doc.clear();
            continue;
        }
        if let Some(rest) = line.strip_prefix("---| ") {
            if let Some(i) = current_alias {
                let value = rest.trim();
                let value = value
                    .strip_prefix('"')
                    .and_then(|v| v.strip_suffix('"'))
                    .unwrap_or(value);
                api.aliases[i].values.push(value.to_owned());
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("---@class ") {
            let name = rest.trim().to_owned();
            api.classes.push(LuaClass {
                path: class_path.get(&name).cloned(),
                name,
                description: doc.join(" "),
                fields: Vec::new(),
                methods: Vec::new(),
            });
            current_class = Some(api.classes.len() - 1);
            current_alias = None;
            doc.clear();
            continue;
        }
        if let Some(rest) = line.strip_prefix("---@field ") {
            if let Some(i) = current_class {
                let (name, rest) = split_word(rest);
                let (ty, description) = split_type(rest);
                let optional = name.ends_with('?') || type_is_optional(&ty);
                api.classes[i].fields.push(LuaField {
                    name: name.trim_end_matches('?').to_owned(),
                    ty,
                    optional,
                    description,
                });
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("---@param ") {
            let (name, rest) = split_word(rest);
            let (ty, description) = split_type(rest);
            params.push(LuaParam {
                optional: name.ends_with('?') || type_is_optional(&ty),
                name: name.trim_end_matches('?').to_owned(),
                ty,
                description,
            });
            continue;
        }
        if let Some(rest) = line.strip_prefix("---@return ") {
            let (ty, rest) = split_type(rest);
            let (name, description) = split_word(&rest);
            returns.push(LuaReturn {
                ty,
                name: name.to_owned(),
                description: description.trim().to_owned(),
            });
            continue;
        }
        if let Some(rest) = line.strip_prefix("---@type ") {
            type_ann = Some(rest.trim().to_owned());
            continue;
        }
        if line.starts_with("---@") {
            continue;
        }
        if let Some(rest) = line.strip_prefix("---") {
            let text = rest.trim();
            if !text.is_empty() && !text.starts_with("Stability:") {
                doc.push(text.to_owned());
            }
            continue;
        }

        // A code line ends the current annotation block.
        current_alias = None;
        if let Some(rest) = line.strip_prefix("function ") {
            current_class = None;
            if let Some((qualified, _)) = rest.split_once('(') {
                let args = rest
                    .split_once('(')
                    .and_then(|(_, a)| a.split_once(')'))
                    .map_or("", |(a, _)| a);
                if let Some((class, method)) = qualified.split_once(':') {
                    let owner = api
                        .classes
                        .iter_mut()
                        .find(|c| c.name == class)
                        .unwrap_or_else(|| panic!("method on undeclared class '{class}'"));
                    owner.methods.push(LuaFunction {
                        path: qualified.to_owned(),
                        signature: format!("{class}:{method}({args})"),
                        description: doc.join(" "),
                        stability: crate::stability::namespace_stability(qualified)
                            .as_str()
                            .to_owned(),
                        params: std::mem::take(&mut params),
                        returns: std::mem::take(&mut returns),
                    });
                    reset(&mut doc, &mut params, &mut returns, &mut type_ann);
                    continue;
                }
                let path = match qualified.rsplit_once('.') {
                    Some((class, func)) => {
                        let base = class_path.get(class).unwrap_or_else(|| {
                            panic!("stub class '{class}' is not reachable from `fablex`")
                        });
                        format!("{base}.{func}")
                    }
                    None => qualified.to_owned(),
                };
                let stability = crate::stability::namespace_stability(&path)
                    .as_str()
                    .to_owned();
                api.functions.push(LuaFunction {
                    signature: format!("{path}({args})"),
                    path,
                    description: doc.join(" "),
                    stability,
                    params: std::mem::take(&mut params),
                    returns: std::mem::take(&mut returns),
                });
            }
            reset(&mut doc, &mut params, &mut returns, &mut type_ann);
            continue;
        }
        if let Some((name, value)) = line.split_once(" = ") {
            if value.trim() == "nil" && !name.contains('.') {
                if let Some(ty) = type_ann.take() {
                    api.callbacks.push(LuaCallback {
                        name: name.trim().to_owned(),
                        ty,
                        description: doc.join(" "),
                    });
                }
            }
        }
        if !line.starts_with("--") {
            current_class = None;
            reset(&mut doc, &mut params, &mut returns, &mut type_ann);
        }
    }
    api
}

/// Maps class names to their `fablex.*` path (`FablexLog` -> `fablex.log`).
fn class_paths(stubs: &str) -> BTreeMap<String, String> {
    let mut class_path = BTreeMap::new();
    class_path.insert("fablex".to_owned(), "fablex".to_owned());

    for line in stubs.lines() {
        if let Some(rest) = line.strip_prefix("fablex.") {
            if let Some((field, class)) = rest.split_once(" = ") {
                let class = class.trim();
                if class.starts_with("Fablex") {
                    class_path.insert(class.to_owned(), format!("fablex.{field}"));
                }
            }
        }
    }
    // `---@field character FablexCharacterDomain?` inside `---@class FablexDomains`.
    let mut in_domains = false;
    for line in stubs.lines() {
        if line.starts_with("---@class ") {
            in_domains = line.trim() == "---@class FablexDomains";
            continue;
        }
        if in_domains {
            if let Some(rest) = line.strip_prefix("---@field ") {
                let mut parts = rest.split_whitespace();
                if let (Some(field), Some(class)) = (parts.next(), parts.next()) {
                    class_path.insert(
                        class.trim_end_matches('?').to_owned(),
                        format!("fablex.domains.{field}"),
                    );
                }
            } else if !line.starts_with("---") {
                in_domains = false;
            }
        }
    }
    class_path
}

/// Whether a type admits nil at the top level. In `fun(a: T): R?` the `?` belongs to the
/// return type, so the function itself is required.
fn type_is_optional(ty: &str) -> bool {
    if !ty.ends_with('?') {
        return false;
    }
    if let Some(inner) = ty.strip_prefix("fun(") {
        let mut depth = 1i32;
        for (i, c) in inner.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return &inner[i + 1..] == "?";
                    }
                }
                _ => {}
            }
        }
    }
    true
}

/// Splits off the first whitespace-separated word.
fn split_word(s: &str) -> (&str, &str) {
    let s = s.trim_start();
    match s.find(char::is_whitespace) {
        Some(i) => (&s[..i], s[i..].trim_start()),
        None => (s, ""),
    }
}

/// Splits a LuaLS type off the front of `s`. Types may hold spaces inside brackets
/// (`table<string, T>`), after `:` or `,` (`fun(a: T): R`), or around `|`.
fn split_type(s: &str) -> (String, String) {
    let s = s.trim_start();
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    let mut in_str = false;
    let mut end = s.len();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if in_str {
            if c == b'"' {
                in_str = false;
            }
        } else {
            match c {
                b'"' => in_str = true,
                b'(' | b'<' | b'{' | b'[' => depth += 1,
                b')' | b'>' | b'}' | b']' => depth -= 1,
                b' ' | b'\t' if depth == 0 => {
                    let prev = s[..i].trim_end().as_bytes().last().copied();
                    let next = s[i..].trim_start().as_bytes().first().copied();
                    let joins =
                        matches!(prev, Some(b':' | b',' | b'|')) || matches!(next, Some(b'|'));
                    if !joins {
                        end = i;
                        break;
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    (s[..end].to_owned(), s[end..].trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_type_handles_function_and_generic_types() {
        assert_eq!(
            split_type("fun(ctx: FablexHookContext): FablexHookControl? the handler"),
            (
                "fun(ctx: FablexHookContext): FablexHookControl?".to_owned(),
                "the handler".to_owned()
            )
        );
        assert_eq!(
            split_type("table<string, FablexJsonValue>"),
            ("table<string, FablexJsonValue>".to_owned(), String::new())
        );
        assert_eq!(
            split_type("number 0 to 31536000"),
            ("number".to_owned(), "0 to 31536000".to_owned())
        );
        assert_eq!(
            split_type("fun(key: string, source: \"script\"|\"menu\")"),
            (
                "fun(key: string, source: \"script\"|\"menu\")".to_owned(),
                String::new()
            )
        );
    }

    #[test]
    fn return_type_question_mark_does_not_make_a_callback_optional() {
        assert!(!type_is_optional(
            "fun(ctx: FablexHookContext): FablexHookControl?"
        ));
        assert!(type_is_optional("fun()?"));
        assert!(type_is_optional("integer?"));
        assert!(!type_is_optional("integer"));
    }

    #[test]
    fn parses_functions_callbacks_classes_and_aliases() {
        let api = lua_api();
        let get = api
            .functions
            .iter()
            .find(|f| f.path == "fablex.config.get")
            .expect("fablex.config.get");
        assert_eq!(get.signature, "fablex.config.get(key, default)");
        assert_eq!(get.params.len(), 2);
        assert!(get.params[1].optional);
        assert_eq!(get.returns[0].ty, "FablexJsonValue");
        assert!(!get.description.is_empty());

        let after = api
            .functions
            .iter()
            .find(|f| f.path == "fablex.after")
            .expect("fablex.after");
        assert_eq!(after.params[0].description, "0 to 31536000");
        assert_eq!(after.returns[0].name, "id");
        let on = api
            .functions
            .iter()
            .find(|f| f.path == "fablex.hooks.on")
            .expect("fablex.hooks.on");
        assert!(!on.params[1].optional, "the hook callback is required");

        assert!(api
            .functions
            .iter()
            .any(|f| f.path.starts_with("fablex.domains.character.")));
        assert!(api
            .functions
            .iter()
            .any(|f| f.path.starts_with("fablex.player.")));
        assert!(api.callbacks.iter().any(|c| c.name == "on_world_ready"));
        let tick = api
            .callbacks
            .iter()
            .find(|c| c.name == "on_tick")
            .expect("on_tick");
        assert_eq!(tick.ty, "fun(dt_seconds: number)?");

        let hook_points = api
            .aliases
            .iter()
            .find(|a| a.name == "FablexHookPoint")
            .expect("FablexHookPoint");
        assert!(hook_points.values.iter().any(|v| v == "tick"));

        let ctx = api
            .classes
            .iter()
            .find(|c| c.name == "FablexHookContext")
            .expect("FablexHookContext");
        assert!(ctx
            .fields
            .iter()
            .any(|f| f.name == "source_mod" && f.optional));
        let log = api
            .classes
            .iter()
            .find(|c| c.name == "FablexLog")
            .expect("FablexLog");
        assert_eq!(log.path.as_deref(), Some("fablex.log"));
    }

    #[test]
    fn every_function_has_a_unique_path() {
        let api = lua_api();
        let mut seen = std::collections::BTreeSet::new();
        for f in &api.functions {
            assert!(seen.insert(f.path.clone()), "duplicate path {}", f.path);
        }
    }
}
