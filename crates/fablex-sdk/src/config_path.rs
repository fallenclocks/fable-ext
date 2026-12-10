//! Dotted-key access into a mod's effective configuration (`"cheats.damage_scale"`), and the
//! minimal user override that differs from `config.defaults.toml`.
//!
//! Config values are exchanged as JSON (the type the Lua bindings and the settings menu use).
//! A key is a dot-separated path of table names ending in a value, the same form
//! `config.ui.toml` uses for `key`.

use serde_json::{Map as JsonMap, Value};

/// Why a dotted key could not be written.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigPathError {
    /// The key is empty or has an empty segment (`"a..b"`, `".a"`).
    #[error("config key '{0}' is empty or has an empty segment")]
    InvalidKey(String),
    /// A segment before the last one names a value that is not a table.
    #[error("config key '{key}' cannot be set: '{blocked_at}' is not a table")]
    NotATable {
        /// Full key requested.
        key: String,
        /// Prefix that holds a non-table value.
        blocked_at: String,
    },
}

fn segments(key: &str) -> Result<Vec<&str>, ConfigPathError> {
    let segs: Vec<&str> = key.split('.').collect();
    if key.trim().is_empty() || segs.iter().any(|s| s.is_empty()) {
        return Err(ConfigPathError::InvalidKey(key.to_owned()));
    }
    Ok(segs)
}

/// Looks up `key` in `root`.
///
/// A top-level entry whose name is exactly `key` wins (so quoted TOML keys such as
/// `"a.b" = 1` keep working); otherwise `key` is followed through nested tables.
#[must_use]
pub fn get_dotted<'a>(root: &'a JsonMap<String, Value>, key: &str) -> Option<&'a Value> {
    if let Some(v) = root.get(key) {
        return Some(v);
    }
    let mut segs = key.split('.');
    let first = root.get(segs.next()?)?;
    segs.try_fold(first, |cur, seg| cur.as_object()?.get(seg))
}

/// Sets `key` to `value` in `root`, creating missing intermediate tables, and returns the
/// previous value. A JSON `null` removes the key instead.
///
/// A top-level entry named exactly `key` is replaced in place (quoted TOML keys).
pub fn set_dotted(
    root: &mut JsonMap<String, Value>,
    key: &str,
    value: Value,
) -> Result<Option<Value>, ConfigPathError> {
    if root.contains_key(key) {
        return Ok(if value.is_null() {
            root.remove(key)
        } else {
            root.insert(key.to_owned(), value)
        });
    }
    let segs = segments(key)?;
    let (last, parents) = segs.split_last().expect("segments is non-empty");
    let mut cur = root;
    for (i, seg) in parents.iter().enumerate() {
        if value.is_null() && !cur.contains_key(*seg) {
            return Ok(None);
        }
        let entry = cur
            .entry((*seg).to_owned())
            .or_insert_with(|| Value::Object(JsonMap::new()));
        cur = entry
            .as_object_mut()
            .ok_or_else(|| ConfigPathError::NotATable {
                key: key.to_owned(),
                blocked_at: segs[..=i].join("."),
            })?;
    }
    Ok(if value.is_null() {
        cur.remove(*last)
    } else {
        cur.insert((*last).to_owned(), value)
    })
}

/// Returns the entries of `effective` that differ from `defaults`, keeping table nesting.
///
/// This is what belongs in the user override file: values a player never changed keep
/// following the mod's defaults when the mod updates them.
#[must_use]
pub fn diff_against_defaults(
    effective: &JsonMap<String, Value>,
    defaults: &JsonMap<String, Value>,
) -> JsonMap<String, Value> {
    let mut out = JsonMap::new();
    for (k, v) in effective {
        match (v, defaults.get(k)) {
            (Value::Object(eff), Some(Value::Object(def))) => {
                let sub = diff_against_defaults(eff, def);
                if !sub.is_empty() {
                    out.insert(k.clone(), Value::Object(sub));
                }
            }
            (v, Some(d)) if json_equal(v, d) => {}
            _ => {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    out
}

/// Compares JSON values, treating `1` and `1.0` as equal (TOML floats round-trip as floats,
/// Lua may hand back an integer).
fn json_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => match (x.as_i64(), y.as_i64()) {
            (Some(i), Some(j)) => i == j,
            _ => x.as_f64() == y.as_f64(),
        },
        _ => a == b,
    }
}

/// Lists every leaf key (dotted) whose value differs between `before` and `after`, in
/// sorted order. Tables are walked; arrays and scalars are compared as values.
#[must_use]
pub fn changed_leaf_keys(
    before: &JsonMap<String, Value>,
    after: &JsonMap<String, Value>,
) -> Vec<String> {
    let mut out = Vec::new();
    walk_changes("", before, after, &mut out);
    out.sort();
    out
}

fn walk_changes(
    prefix: &str,
    before: &JsonMap<String, Value>,
    after: &JsonMap<String, Value>,
    out: &mut Vec<String>,
) {
    let join = |k: &str| {
        if prefix.is_empty() {
            k.to_owned()
        } else {
            format!("{prefix}.{k}")
        }
    };
    let empty = JsonMap::new();
    for (k, a) in after {
        match (before.get(k), a) {
            (Some(Value::Object(b)), Value::Object(a)) => walk_changes(&join(k), b, a, out),
            (None, Value::Object(a)) => walk_changes(&join(k), &empty, a, out),
            (Some(Value::Object(b)), _) => {
                walk_changes(&join(k), b, &empty, out);
                out.push(join(k));
            }
            (Some(b), a) if json_equal(a, b) => {}
            _ => out.push(join(k)),
        }
    }
    for (k, b) in before {
        if after.contains_key(k) {
            continue;
        }
        match b {
            Value::Object(b) => walk_changes(&join(k), b, &empty, out),
            _ => out.push(join(k)),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn obj(v: Value) -> JsonMap<String, Value> {
        match v {
            Value::Object(m) => m,
            _ => panic!("not an object"),
        }
    }

    #[test]
    fn get_follows_tables_and_prefers_literal_keys() {
        let m = obj(json!({"cheats": {"scale": 1.5}, "a.b": 7, "flat": true}));
        assert_eq!(get_dotted(&m, "cheats.scale"), Some(&json!(1.5)));
        assert_eq!(get_dotted(&m, "a.b"), Some(&json!(7)));
        assert_eq!(get_dotted(&m, "flat"), Some(&json!(true)));
        assert_eq!(get_dotted(&m, "cheats.nope"), None);
        assert_eq!(get_dotted(&m, "flat.x"), None);
    }

    #[test]
    fn set_creates_tables_returns_old_and_null_removes() {
        let mut m = obj(json!({"cheats": {"scale": 1.5}}));
        assert_eq!(
            set_dotted(&mut m, "cheats.scale", json!(2.0)).expect("set"),
            Some(json!(1.5))
        );
        assert_eq!(
            set_dotted(&mut m, "ui.mode.x", json!("a")).expect("set"),
            None
        );
        assert_eq!(m["ui"]["mode"]["x"], json!("a"));
        assert_eq!(
            set_dotted(&mut m, "cheats.scale", Value::Null).expect("rm"),
            Some(json!(2.0))
        );
        assert!(m["cheats"].as_object().expect("t").is_empty());
        assert_eq!(set_dotted(&mut m, "gone.x", Value::Null).expect("rm"), None);
        assert!(!m.contains_key("gone"));
    }

    #[test]
    fn set_rejects_bad_keys_and_scalar_parents() {
        let mut m = obj(json!({"flat": 1}));
        assert!(matches!(
            set_dotted(&mut m, "a..b", json!(1)),
            Err(ConfigPathError::InvalidKey(_))
        ));
        assert!(matches!(
            set_dotted(&mut m, "", json!(1)),
            Err(ConfigPathError::InvalidKey(_))
        ));
        assert_eq!(
            set_dotted(&mut m, "flat.x", json!(1)),
            Err(ConfigPathError::NotATable {
                key: "flat.x".into(),
                blocked_at: "flat".into()
            })
        );
    }

    #[test]
    fn diff_keeps_only_changed_values() {
        let defaults = obj(json!({"a": {"x": 1, "y": 2.0}, "b": true, "c": [1, 2]}));
        let eff = obj(json!({"a": {"x": 1, "y": 2}, "b": false, "c": [1, 2], "new": "v"}));
        assert_eq!(
            Value::Object(diff_against_defaults(&eff, &defaults)),
            json!({"b": false, "new": "v"})
        );
        assert!(diff_against_defaults(&defaults, &defaults).is_empty());
    }

    #[test]
    fn changed_leaf_keys_walks_tables() {
        let before = obj(json!({"a": {"x": 1, "y": 2}, "b": true, "gone": {"z": 1}}));
        let after = obj(json!({"a": {"x": 1, "y": 3}, "b": true, "n": {"q": 1}}));
        assert_eq!(
            changed_leaf_keys(&before, &after),
            vec!["a.y".to_owned(), "gone.z".to_owned(), "n.q".to_owned()]
        );
    }
}
