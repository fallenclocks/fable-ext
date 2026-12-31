//! Keeps the promise on the stability page: nothing in the stable Lua API is removed or changed.
//!
//! `sdk-types/stable_lua_api.json` lists what mods may rely on: the stable functions, the
//! lifecycle callbacks, and the table shapes and named types those use. The test fails when the
//! API no longer covers a listed entry, and when a new stable entry is not listed yet.
//!
//! Add new entries with `FABLEX_UPDATE_STABLE_API=1 cargo test -p fablex-script --test stable_api`.
//! That never edits or removes one. After 0.1.0 is out, don't do so by hand either: deprecate the
//! function and keep it working (see the stability page).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use fablex_script::api_json::{lua_api, LuaApi, LuaFunction};
use serde::{Deserialize, Serialize};

const SCHEMA: &str = "fablex.stable-lua-api/1";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Value {
    #[serde(rename = "type")]
    ty: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    optional: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Function {
    params: Vec<Value>,
    returns: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Stable {
    schema: String,
    /// `fablex.log.info`, or `Class:method`.
    functions: BTreeMap<String, Function>,
    callbacks: BTreeMap<String, String>,
    /// `Class.field`.
    fields: BTreeMap<String, Value>,
    /// Named types: the type, or the allowed values.
    types: BTreeMap<String, BTreeSet<String>>,
}

fn function(f: &LuaFunction) -> Function {
    Function {
        params: f
            .params
            .iter()
            .map(|p| Value {
                ty: p.ty.clone(),
                optional: p.optional,
            })
            .collect(),
        returns: f.returns.iter().map(|r| r.ty.clone()).collect(),
    }
}

/// The stable part of `api`, with every class and named type it mentions.
fn stable_part(api: &LuaApi) -> Stable {
    let mut out = Stable {
        schema: SCHEMA.to_owned(),
        functions: BTreeMap::new(),
        callbacks: BTreeMap::new(),
        fields: BTreeMap::new(),
        types: BTreeMap::new(),
    };
    let mut todo: Vec<String> = Vec::new();
    let mut add = |path: &str, f: &LuaFunction, todo: &mut Vec<String>| {
        let shape = function(f);
        todo.extend(shape.params.iter().map(|p| p.ty.clone()));
        todo.extend(shape.returns.iter().cloned());
        out.functions.insert(path.to_owned(), shape);
    };
    for f in api.functions.iter().filter(|f| f.stability == "stable") {
        add(&f.path, f, &mut todo);
    }
    let mut seen = BTreeSet::new();
    for c in &api.callbacks {
        todo.push(c.ty.clone());
    }
    while let Some(ty) = todo.pop() {
        for word in ty.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
            if let Some(class) = api.classes.iter().find(|c| c.name == word) {
                if !seen.insert(word.to_owned()) {
                    continue;
                }
                for m in &class.methods {
                    add(&m.path, m, &mut todo);
                }
            }
            if api.aliases.iter().any(|a| a.name == word) {
                seen.insert(word.to_owned());
            }
        }
        // Fields of the classes found so far can name more types.
        for class in api.classes.iter().filter(|c| seen.contains(&c.name)) {
            for field in &class.fields {
                let key = format!("{}.{}", class.name, field.name);
                if out.fields.contains_key(&key) {
                    continue;
                }
                todo.push(field.ty.clone());
                out.fields.insert(
                    key,
                    Value {
                        ty: field.ty.clone(),
                        optional: field.optional,
                    },
                );
            }
        }
    }
    for c in &api.callbacks {
        out.callbacks.insert(c.name.clone(), c.ty.clone());
    }
    for a in api.aliases.iter().filter(|a| seen.contains(&a.name)) {
        let values = if a.values.is_empty() {
            BTreeSet::from([a.ty.clone()])
        } else {
            a.values.iter().cloned().collect()
        };
        out.types.insert(a.name.clone(), values);
    }
    out
}

/// What a mod written against `listed` could no longer do with `now`.
fn broken_promises(listed: &Stable, now: &Stable) -> Vec<String> {
    let mut out = Vec::new();
    for (path, old) in &listed.functions {
        let Some(new) = now.functions.get(path) else {
            out.push(format!("{path} is gone, or is no longer stable"));
            continue;
        };
        for (i, p) in old.params.iter().enumerate() {
            match new.params.get(i) {
                None => out.push(format!("{path}: argument {} is gone", i + 1)),
                Some(n) if n.ty != p.ty => out.push(format!(
                    "{path}: argument {} was {}, now {}",
                    i + 1,
                    p.ty,
                    n.ty
                )),
                Some(n) if p.optional && !n.optional => {
                    out.push(format!("{path}: argument {} must now be given", i + 1));
                }
                Some(_) => {}
            }
        }
        for (i, n) in new.params.iter().enumerate().skip(old.params.len()) {
            if !n.optional {
                out.push(format!("{path}: new argument {} has to be optional", i + 1));
            }
        }
        if !new.returns.starts_with(&old.returns) {
            out.push(format!(
                "{path}: returned ({}), now ({})",
                old.returns.join(", "),
                new.returns.join(", ")
            ));
        }
    }
    for (name, ty) in &listed.callbacks {
        match now.callbacks.get(name) {
            None => out.push(format!("callback {name} is gone")),
            Some(n) if n != ty => out.push(format!("callback {name} was {ty}, now {n}")),
            Some(_) => {}
        }
    }
    for (name, old) in &listed.fields {
        match now.fields.get(name) {
            None => out.push(format!("field {name} is gone")),
            Some(n) if n != old => out.push(format!(
                "field {name} was {}{}, now {}{}",
                old.ty,
                if old.optional { "?" } else { "" },
                n.ty,
                if n.optional { "?" } else { "" }
            )),
            Some(_) => {}
        }
    }
    for (name, old) in &listed.types {
        let gone: Vec<&str> = match now.types.get(name) {
            None => vec!["the whole type"],
            Some(n) => old.difference(n).map(String::as_str).collect(),
        };
        if !gone.is_empty() {
            out.push(format!("type {name} lost {}", gone.join(", ")));
        }
    }
    out
}

/// `listed` with what is new in `now`. Listed entries stay as they are.
fn with_new_entries(listed: &Stable, now: &Stable) -> Stable {
    fn add<T: Clone>(old: &BTreeMap<String, T>, new: &BTreeMap<String, T>) -> BTreeMap<String, T> {
        let mut all = new.clone();
        all.extend(old.clone());
        all
    }
    let mut types = add(&listed.types, &now.types);
    for (name, values) in &mut types {
        values.extend(now.types.get(name).into_iter().flatten().cloned());
    }
    // A listed function may have grown optional arguments or more return values.
    let mut functions = add(&listed.functions, &now.functions);
    if broken_promises(listed, now).is_empty() {
        functions.clone_from(&now.functions);
    }
    Stable {
        schema: SCHEMA.to_owned(),
        functions,
        callbacks: add(&listed.callbacks, &now.callbacks),
        fields: add(&listed.fields, &now.fields),
        types,
    }
}

fn list_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../sdk-types/stable_lua_api.json")
}

#[test]
fn stable_lua_api_keeps_every_listed_entry() {
    let now = stable_part(&lua_api());
    let raw = std::fs::read_to_string(list_path()).expect("read sdk-types/stable_lua_api.json");
    let listed: Stable = serde_json::from_str(&raw).expect("valid stable_lua_api.json");
    assert_eq!(listed.schema, SCHEMA);

    let broken = broken_promises(&listed, &now);
    assert!(
        broken.is_empty(),
        "this change breaks mods that use the stable Lua API:\n  {}\nKeep the old form working and deprecate it: https://fablex.dev/reference/stability/#deprecation",
        broken.join("\n  ")
    );

    let wanted = with_new_entries(&listed, &now);
    if std::env::var_os("FABLEX_UPDATE_STABLE_API").as_deref() == Some("1".as_ref()) {
        let mut text = serde_json::to_string_pretty(&wanted).unwrap();
        text.push('\n');
        std::fs::write(list_path(), text).unwrap();
    } else {
        assert!(
            wanted == listed,
            "the stable Lua API grew. List the new entries: \
             FABLEX_UPDATE_STABLE_API=1 cargo test -p fablex-script --test stable_api"
        );
    }
}

#[test]
fn removals_and_changes_are_caught_and_additions_are_not() {
    let base = stable_part(&lua_api());
    assert!(base.functions.contains_key("fablex.log.info"));
    assert!(base.callbacks.contains_key("on_init"));
    let breaks = |edit: &dyn Fn(&mut Stable)| {
        let mut now = base.clone();
        edit(&mut now);
        broken_promises(&base, &now)
    };
    let get = "fablex.config.get";
    let param = |optional| Value {
        ty: "string".to_owned(),
        optional,
    };

    assert_eq!(breaks(&|_| {}), Vec::<String>::new());
    let gone = breaks(&|s| {
        s.functions.remove(get);
    });
    assert_eq!(gone, ["fablex.config.get is gone, or is no longer stable"]);
    assert_eq!(
        breaks(&|s| s.functions.get_mut(get).unwrap().params[0].ty = "number".to_owned()).len(),
        1
    );
    assert_eq!(
        breaks(&|s| s.functions.get_mut(get).unwrap().returns.clear()).len(),
        1
    );
    assert_eq!(
        breaks(&|s| s.functions.get_mut(get).unwrap().params.push(param(false))).len(),
        1
    );
    assert_eq!(
        breaks(&|s| {
            s.callbacks.remove("on_init");
        })
        .len(),
        1
    );
    let (field, _) = base.fields.first_key_value().expect("a listed field");
    assert_eq!(
        breaks(&|s| {
            s.fields.remove(field);
        })
        .len(),
        1
    );

    // An optional argument, a new function and a new allowed value break nobody.
    let mut grown = base.clone();
    grown
        .functions
        .get_mut(get)
        .unwrap()
        .params
        .push(param(true));
    let extra = grown.functions[get].clone();
    grown
        .functions
        .insert("fablex.config.new".to_owned(), extra);
    assert!(broken_promises(&base, &grown).is_empty());
    assert_eq!(with_new_entries(&base, &grown), grown);
}
