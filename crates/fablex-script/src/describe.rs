//! Lua values as short, readable text for logs, error messages and failed tests.

use mlua::{MultiValue, Table, Value};

/// Deepest table level written out; deeper tables become `{...}`.
const MAX_DEPTH: usize = 4;
/// Entries written out per table.
const MAX_ITEMS: usize = 32;
/// Entries looked at per table, so a huge one costs little.
const MAX_VISITED: usize = 1024;
/// Characters written out per string inside a table.
const MAX_STRING: usize = 200;
/// Characters written out per variable in an error report.
const MAX_VARIABLE: usize = 160;
/// A value stops growing here.
const MAX_TEXT: usize = 4096;

/// One value. A string is itself; inside a table it gets quotes.
pub(crate) fn describe(value: &Value) -> String {
    match value {
        Value::String(s) => s.to_string_lossy(),
        other => describe_quoted(other),
    }
}

/// One value, with quotes around a string: `"5"` and `5` look different.
pub(crate) fn describe_quoted(value: &Value) -> String {
    let mut out = String::new();
    write_value(value, &mut Vec::new(), &mut out);
    out
}

/// A variable for an error report: short, on one line, and without running any code of the mod
/// (a table's `__tostring`).
pub(crate) fn describe_variable(value: &Value) -> String {
    let mut out = String::new();
    write_value_with(value, &mut Vec::new(), &mut out, false);
    let mut text: String = out.chars().take(MAX_VARIABLE).collect();
    if text.len() < out.len() {
        text.push_str("...");
    }
    text.replace(['\n', '\r'], " ")
}

/// Every argument, separated by a space.
pub(crate) fn describe_args(args: &MultiValue) -> String {
    args.iter().map(describe).collect::<Vec<_>>().join(" ")
}

fn write_value(value: &Value, parents: &mut Vec<usize>, out: &mut String) {
    write_value_with(value, parents, out, true);
}

fn write_value_with(value: &Value, parents: &mut Vec<usize>, out: &mut String, use_tostring: bool) {
    match value {
        Value::Nil => out.push_str("nil"),
        Value::Boolean(b) => out.push_str(&b.to_string()),
        Value::Integer(i) => out.push_str(&i.to_string()),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(s) => {
            let s = s.to_string_lossy();
            let mut text: String = s.chars().take(MAX_STRING).collect();
            if text.len() < s.len() {
                text.push_str("...");
            }
            out.push_str(&format!("{text:?}"));
        }
        Value::Table(t) => write_table(t, parents, out, use_tostring),
        // A type with `__tostring`, else its type and address.
        other => match other.to_string() {
            Ok(text) => out.push_str(&text),
            Err(_) => out.push_str(other.type_name()),
        },
    }
}

fn write_table(table: &Table, parents: &mut Vec<usize>, out: &mut String, use_tostring: bool) {
    let has_tostring = table
        .metatable()
        .and_then(|m| m.raw_get::<Value>("__tostring").ok())
        .is_some_and(|v| !v.is_nil());
    if use_tostring && has_tostring {
        if let Ok(text) = Value::Table(table.clone()).to_string() {
            out.push_str(&text);
            return;
        }
    }
    let ptr = table.to_pointer() as usize;
    if parents.contains(&ptr) {
        out.push_str("{<itself>}");
        return;
    }
    let mut list: Vec<(i64, Value)> = Vec::new();
    let mut named: Vec<(String, Value)> = Vec::new();
    let mut visited = 0;
    for pair in table.pairs::<Value, Value>() {
        let Ok((key, value)) = pair else { break };
        visited += 1;
        if visited > MAX_VISITED {
            break;
        }
        match key {
            Value::Integer(i) => list.push((i, value)),
            Value::String(s) => {
                let s = s.to_string_lossy();
                let plain = !s.is_empty()
                    && !s.starts_with(|c: char| c.is_ascii_digit())
                    && s.chars().all(|c| c == '_' || c.is_ascii_alphanumeric());
                named.push((if plain { s } else { format!("[{s:?}]") }, value));
            }
            other => named.push((format!("[{}]", describe_quoted_flat(&other)), value)),
        }
    }
    if list.is_empty() && named.is_empty() {
        out.push_str("{}");
        return;
    }
    if parents.len() >= MAX_DEPTH {
        out.push_str("{...}");
        return;
    }
    list.sort_by_key(|(i, _)| *i);
    named.sort_by(|a, b| a.0.cmp(&b.0));
    let total = list.len() + named.len();
    let mut entries: Vec<(Option<String>, Value)> = Vec::with_capacity(total);
    for (at, (i, value)) in list.into_iter().enumerate() {
        let in_order = usize::try_from(i).is_ok_and(|i| i == at + 1);
        entries.push(((!in_order).then(|| format!("[{i}]")), value));
    }
    entries.extend(named.into_iter().map(|(k, v)| (Some(k), v)));

    parents.push(ptr);
    out.push_str("{ ");
    for (n, (key, value)) in entries.iter().enumerate() {
        if n > 0 {
            out.push_str(", ");
        }
        if n == MAX_ITEMS || out.len() > MAX_TEXT {
            let more = if visited > MAX_VISITED { "+" } else { "" };
            out.push_str(&format!("... {}{more} more", total - n));
            break;
        }
        if let Some(key) = key {
            out.push_str(key);
            out.push_str(" = ");
        }
        write_value_with(value, parents, out, use_tostring);
    }
    out.push_str(" }");
    parents.pop();
}

/// A table used as a key: only that it is one.
fn describe_quoted_flat(key: &Value) -> String {
    match key {
        Value::Table(_) => "table".to_owned(),
        other => describe_quoted(other),
    }
}

/// Where `actual` first differs from `expected`, as `pos.y: expected 3, got 2`.
/// `None` when the two are not both tables, since the whole values say it better.
pub(crate) fn first_difference(actual: &Value, expected: &Value) -> Option<String> {
    let (Value::Table(a), Value::Table(e)) = (actual, expected) else {
        return None;
    };
    difference_in(a, e, "", 0)
}

fn difference_in(actual: &Table, expected: &Table, path: &str, depth: usize) -> Option<String> {
    if depth > 32 {
        return None;
    }
    let mut keys: Vec<(String, Value)> = Vec::new();
    for table in [expected, actual] {
        for (key, _) in table.pairs::<Value, Value>().flatten() {
            let label = match &key {
                Value::String(s) if path.is_empty() => s.to_string_lossy(),
                Value::String(s) => format!("{path}.{}", s.to_string_lossy()),
                other => format!("{path}[{}]", describe_quoted_flat(other)),
            };
            keys.push((label, key));
        }
    }
    keys.sort_by(|a, b| a.0.cmp(&b.0));
    for (label, key) in keys {
        let a: Value = actual.raw_get(key.clone()).ok()?;
        let e: Value = expected.raw_get(key).ok()?;
        if let (Value::Table(at), Value::Table(et)) = (&a, &e) {
            if at.to_pointer() != et.to_pointer() {
                if let Some(found) = difference_in(at, et, &label, depth + 1) {
                    return Some(found);
                }
            }
        } else if a != e {
            return Some(format!(
                "{label}: expected {}, got {}",
                describe_quoted(&e),
                describe_quoted(&a)
            ));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use mlua::Lua;

    fn show(code: &str) -> String {
        let lua = Lua::new();
        describe(&lua.load(code).eval::<Value>().unwrap())
    }

    #[test]
    fn tables_read_like_lua_and_stay_bounded() {
        assert_eq!(show(r#"return "plain""#), "plain");
        assert_eq!(
            show(
                r#"return { "a", "b", hp = 5, pos = { x = 1.5 }, [42] = true, ["two words"] = "5" }"#
            ),
            r#"{ "a", "b", [42] = true, ["two words"] = "5", hp = 5, pos = { x = 1.5 } }"#
        );
        assert_eq!(show("return {}"), "{}");
        assert_eq!(
            show("local t = { n = 1 } t.me = t return t"),
            "{ me = {<itself>}, n = 1 }"
        );
        assert_eq!(
            show("return {{{{{1}}}}}"),
            "{ { { { {...} } } } }",
            "too deep"
        );
        let many = show("local t = {} for i = 1, 100 do t[i] = i end return t");
        assert!(many.ends_with("32, ... 68 more }"), "{many}");
        let huge = show("local t = {} for i = 1, 5000 do t[i] = i end return t");
        assert!(huge.contains("+ more"), "{huge}");
        let long = show(r#"return { ("x"):rep(100000) }"#);
        assert!(long.len() < 300, "{}", long.len());
        assert_eq!(
            show("return setmetatable({}, { __tostring = function() return 'Sword' end })"),
            "Sword"
        );
    }

    #[test]
    fn the_first_difference_names_the_field() {
        let lua = Lua::new();
        let diff = |a: &str, b: &str| {
            first_difference(
                &lua.load(a).eval::<Value>().unwrap(),
                &lua.load(b).eval::<Value>().unwrap(),
            )
        };
        assert_eq!(
            diff("return {hp=5,pos={x=1,y=2}}", "return {hp=5,pos={x=1,y=3}}").unwrap(),
            "pos.y: expected 3, got 2"
        );
        assert_eq!(
            diff("return {1,2}", "return {1,2,'c'}").unwrap(),
            "[3]: expected \"c\", got nil"
        );
        assert_eq!(diff("return {1}", "return {1}"), None);
        assert_eq!(diff("return 1", "return 2"), None);
    }
}
