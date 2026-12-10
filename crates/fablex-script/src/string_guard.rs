//! Budgeted replacements for `string.find`, `string.match`, `string.gmatch` and
//! `string.gsub` (issue: instruction quota does not fire inside C functions).
//!
//! Each replacement runs the [`crate::lua_pattern`] port and charges every matcher step
//! to the mod's per-call instruction quota, so a pathological pattern ends in the same
//! non-recoverable `FX-E402` error as a runaway Lua loop instead of freezing the game
//! thread. `gsub` output is also capped by the mod's remaining Lua memory, since it is
//! built in a Rust buffer that the Lua allocator limit cannot see.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use mlua::{Error as LuaError, Function, Lua, MultiValue, Result as LuaResult, Table, Value};

use crate::lua_pattern::{
    find_plain, no_specials, posrelat_i, Capture, Matcher, PatternError, StepBudget,
};
use crate::sandbox::{QuotaState, QUOTA_SENTINEL};

/// Charges matcher steps to the mod's instruction quota.
struct QuotaBudget<'a> {
    quota: &'a QuotaState,
    /// Used when no budgeted call is active (e.g. a top-level chunk): a fresh per-call cap.
    local: u64,
}

impl<'a> QuotaBudget<'a> {
    fn new(quota: &'a QuotaState) -> Self {
        Self { quota, local: 0 }
    }
}

impl StepBudget for QuotaBudget<'_> {
    fn charge(&mut self, steps: u64) -> bool {
        let q = self.quota;
        let total = if q.active_calls.load(Ordering::Acquire) > 0 {
            q.instructions
                .fetch_add(steps, Ordering::AcqRel)
                .saturating_add(steps)
        } else {
            self.local = self.local.saturating_add(steps);
            self.local
        };
        if total > q.max_instructions {
            q.trip_instructions();
            return false;
        }
        true
    }
}

fn map_err(quota: &QuotaState, fname: &str, err: PatternError) -> LuaError {
    match err {
        PatternError::Budget => LuaError::RuntimeError(format!(
            "{QUOTA_SENTINEL}: instruction budget ({}) exceeded inside string.{fname} (pattern too expensive)",
            quota.max_instructions
        )),
        PatternError::Pattern(msg) => LuaError::RuntimeError(msg),
    }
}

fn arg(args: &[Value], i: usize) -> Value {
    args.get(i).cloned().unwrap_or(Value::Nil)
}

fn check_bytes(lua: &Lua, args: &[Value], i: usize, fname: &str) -> LuaResult<Vec<u8>> {
    let v = arg(args, i);
    let tname = v.type_name();
    match lua.coerce_string(v)? {
        Some(s) => Ok(s.as_bytes().to_vec()),
        None => Err(LuaError::RuntimeError(format!(
            "bad argument #{} to '{fname}' (string expected, got {})",
            i + 1,
            if args.len() <= i { "no value" } else { tname }
        ))),
    }
}

fn opt_int(lua: &Lua, args: &[Value], i: usize, fname: &str, default: i64) -> LuaResult<i64> {
    let v = arg(args, i);
    if v.is_nil() {
        return Ok(default);
    }
    let tname = v.type_name();
    match lua.coerce_integer(v)? {
        Some(n) => Ok(n),
        None => Err(LuaError::RuntimeError(format!(
            "bad argument #{} to '{fname}' (number expected, got {tname})",
            i + 1
        ))),
    }
}

fn capture_value(lua: &Lua, src: &[u8], cap: Capture) -> LuaResult<Value> {
    Ok(match cap {
        Capture::Str(a, b) => Value::String(lua.create_string(&src[a..b])?),
        Capture::Pos(p) => Value::Integer(p as i64),
    })
}

fn push_captures<B: StepBudget>(
    lua: &Lua,
    m: &Matcher<'_, B>,
    src: &[u8],
    whole: Option<(usize, usize)>,
    quota: &QuotaState,
    fname: &str,
    out: &mut Vec<Value>,
) -> LuaResult<()> {
    for cap in m.captures(whole).map_err(|e| map_err(quota, fname, e))? {
        out.push(capture_value(lua, src, cap)?);
    }
    Ok(())
}

/// Shared body of `string.find` / `string.match` (`str_find_aux`).
fn find_aux(lua: &Lua, quota: &QuotaState, args: MultiValue, find: bool) -> LuaResult<MultiValue> {
    let fname = if find { "find" } else { "match" };
    let args = args.into_vec();
    let src = check_bytes(lua, &args, 0, fname)?;
    let pat = check_bytes(lua, &args, 1, fname)?;
    let init = posrelat_i(opt_int(lua, &args, 2, fname, 1)?, src.len()) - 1;
    if init > src.len() {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    }
    let plain = find
        && arg(&args, 3)
            .as_boolean()
            .unwrap_or(!arg(&args, 3).is_nil());

    if find && (plain || no_specials(&pat)) {
        let mut budget = QuotaBudget::new(quota);
        if !budget.charge((src.len() - init) as u64 / 16 + 1) {
            return Err(map_err(quota, fname, PatternError::Budget));
        }
        return Ok(MultiValue::from_vec(match find_plain(&src[init..], &pat) {
            Some(i) => vec![
                Value::Integer((init + i + 1) as i64),
                Value::Integer((init + i + pat.len()) as i64),
            ],
            None => vec![Value::Nil],
        }));
    }

    let (anchor, pat_body) = match pat.first() {
        Some(b'^') => (true, &pat[1..]),
        _ => (false, &pat[..]),
    };
    let mut budget = QuotaBudget::new(quota);
    let mut m = Matcher::new(&src, pat_body, &mut budget);
    let mut s1 = init;
    loop {
        m.reset();
        let res = m.do_match(s1, 0).map_err(|e| map_err(quota, fname, e))?;
        if let Some(e) = res {
            m.flush().map_err(|e| map_err(quota, fname, e))?;
            let mut out = Vec::new();
            if find {
                out.push(Value::Integer((s1 + 1) as i64));
                out.push(Value::Integer(e as i64));
                push_captures(lua, &m, &src, None, quota, fname, &mut out)?;
            } else {
                push_captures(lua, &m, &src, Some((s1, e)), quota, fname, &mut out)?;
            }
            return Ok(MultiValue::from_vec(out));
        }
        s1 += 1;
        if anchor || s1 > src.len() {
            break;
        }
    }
    m.flush().map_err(|e| map_err(quota, fname, e))?;
    Ok(MultiValue::from_vec(vec![Value::Nil]))
}

fn gmatch(lua: &Lua, quota: &Arc<QuotaState>, args: MultiValue) -> LuaResult<Function> {
    let args = args.into_vec();
    let src = check_bytes(lua, &args, 0, "gmatch")?;
    let pat = check_bytes(lua, &args, 1, "gmatch")?;
    let mut init = posrelat_i(opt_int(lua, &args, 2, "gmatch", 1)?, src.len()) - 1;
    if init > src.len() {
        init = src.len() + 1;
    }
    let q = Arc::clone(quota);
    let mut pos = init;
    let mut last_match: Option<usize> = None;
    lua.create_function_mut(move |lua, ()| {
        let mut budget = QuotaBudget::new(&q);
        let mut m = Matcher::new(&src, &pat, &mut budget);
        while pos <= src.len() {
            m.reset();
            let res = m.do_match(pos, 0).map_err(|e| map_err(&q, "gmatch", e))?;
            if let Some(e) = res {
                if Some(e) != last_match {
                    let start = pos;
                    pos = e;
                    last_match = Some(e);
                    m.flush().map_err(|e| map_err(&q, "gmatch", e))?;
                    let mut out = Vec::new();
                    push_captures(lua, &m, &src, Some((start, e)), &q, "gmatch", &mut out)?;
                    return Ok(MultiValue::from_vec(out));
                }
            }
            pos += 1;
        }
        m.flush().map_err(|e| map_err(&q, "gmatch", e))?;
        Ok(MultiValue::new())
    })
}

enum Repl {
    Template(Vec<u8>),
    Table(Table),
    Function(Function),
}

fn gsub(lua: &Lua, quota: &QuotaState, args: MultiValue) -> LuaResult<MultiValue> {
    let args = args.into_vec();
    let src_val = arg(&args, 0);
    let src = check_bytes(lua, &args, 0, "gsub")?;
    let pat = check_bytes(lua, &args, 1, "gsub")?;
    let repl = match arg(&args, 2) {
        Value::Table(t) => Repl::Table(t),
        Value::Function(f) => Repl::Function(f),
        v @ (Value::String(_) | Value::Integer(_) | Value::Number(_)) => Repl::Template(
            lua.coerce_string(v)?
                .map(|s| s.as_bytes().to_vec())
                .unwrap_or_default(),
        ),
        other => {
            return Err(LuaError::RuntimeError(format!(
                "bad argument #3 to 'gsub' (string/function/table expected, got {})",
                if args.len() < 3 {
                    "no value"
                } else {
                    other.type_name()
                }
            )))
        }
    };
    let max_s = opt_int(lua, &args, 3, "gsub", src.len() as i64 + 1)?;
    let (anchor, pat_body) = match pat.first() {
        Some(b'^') => (true, &pat[1..]),
        _ => (false, &pat[..]),
    };

    // Rust-side buffer: cap it by the mod's remaining Lua memory.
    let mem_room = quota.memory_limit().saturating_sub(lua.used_memory());
    let mut out: Vec<u8> = Vec::new();
    let mut changed = false;
    let mut n: i64 = 0;
    let mut s = 0usize;
    let mut last_match: Option<usize> = None;
    let mut budget = QuotaBudget::new(quota);
    let mut m = Matcher::new(&src, pat_body, &mut budget);

    while n < max_s {
        m.reset();
        let res = m.do_match(s, 0).map_err(|e| map_err(quota, "gsub", e))?;
        match res {
            Some(e) if Some(e) != last_match => {
                n += 1;
                m.flush().map_err(|e| map_err(quota, "gsub", e))?;
                changed |= add_value(lua, quota, &m, &src, s, e, &repl, &mut out)?;
                s = e;
                last_match = Some(e);
            }
            _ if s < src.len() => {
                out.push(src[s]);
                s += 1;
            }
            _ => break,
        }
        if out.len() > mem_room {
            quota.trip_memory();
            return Err(LuaError::MemoryError(format!(
                "{QUOTA_SENTINEL}: memory limit ({} bytes) exceeded inside string.gsub",
                quota.memory_limit()
            )));
        }
        if anchor {
            break;
        }
    }
    m.flush().map_err(|e| map_err(quota, "gsub", e))?;

    let result = if changed {
        if s < src.len() {
            out.extend_from_slice(&src[s..]);
        }
        Value::String(lua.create_string(&out)?)
    } else {
        // Stock gsub returns its (string-coerced) first argument untouched.
        match src_val {
            Value::String(_) => src_val,
            _ => Value::String(lua.create_string(&src)?),
        }
    };
    Ok(MultiValue::from_vec(vec![result, Value::Integer(n)]))
}

#[allow(clippy::too_many_arguments)]
fn add_value<B: StepBudget>(
    lua: &Lua,
    quota: &QuotaState,
    m: &Matcher<'_, B>,
    src: &[u8],
    s: usize,
    e: usize,
    repl: &Repl,
    out: &mut Vec<u8>,
) -> LuaResult<bool> {
    let result = match repl {
        Repl::Template(t) => {
            add_template(quota, m, src, s, e, t, out)?;
            return Ok(true);
        }
        Repl::Function(f) => {
            let mut caps = Vec::new();
            push_captures(lua, m, src, Some((s, e)), quota, "gsub", &mut caps)?;
            f.call::<MultiValue>(MultiValue::from_vec(caps))?
                .into_iter()
                .next()
                .unwrap_or(Value::Nil)
        }
        Repl::Table(t) => {
            let key = m
                .get_capture(0, s, e)
                .map_err(|err| map_err(quota, "gsub", err))?;
            t.get::<Value>(capture_value(lua, src, key)?)?
        }
    };
    match result {
        Value::Nil | Value::Boolean(false) => {
            out.extend_from_slice(&src[s..e]);
            Ok(false)
        }
        v @ (Value::String(_) | Value::Integer(_) | Value::Number(_)) => {
            if let Some(str) = lua.coerce_string(v)? {
                out.extend_from_slice(&str.as_bytes());
            }
            Ok(true)
        }
        other => Err(LuaError::RuntimeError(format!(
            "invalid replacement value (a {})",
            other.type_name()
        ))),
    }
}

#[allow(clippy::too_many_arguments)]
fn add_template<B: StepBudget>(
    quota: &QuotaState,
    m: &Matcher<'_, B>,
    src: &[u8],
    s: usize,
    e: usize,
    t: &[u8],
    out: &mut Vec<u8>,
) -> LuaResult<()> {
    let mut i = 0;
    while i < t.len() {
        let c = t[i];
        i += 1;
        if c != b'%' {
            out.push(c);
            continue;
        }
        let d = t.get(i).copied().unwrap_or(0);
        i += 1;
        if d == b'%' {
            out.push(b'%');
        } else if d == b'0' {
            out.extend_from_slice(&src[s..e]);
        } else if d.is_ascii_digit() {
            match m
                .get_capture((d - b'1') as usize, s, e)
                .map_err(|err| map_err(quota, "gsub", err))?
            {
                Capture::Str(a, b) => out.extend_from_slice(&src[a..b]),
                Capture::Pos(p) => out.extend_from_slice(p.to_string().as_bytes()),
            }
        } else {
            return Err(LuaError::RuntimeError(
                "invalid use of '%' in replacement string".into(),
            ));
        }
    }
    Ok(())
}

/// Replaces the pattern functions of the VM's `string` library (which is also the
/// string metatable's `__index`, so `s:find(...)` is covered) with budgeted versions.
pub(crate) fn install_budgeted_string_functions(
    lua: &Lua,
    quota: &Arc<QuotaState>,
) -> LuaResult<()> {
    let string: Table = lua.globals().get("string")?;

    let q = Arc::clone(quota);
    string.raw_set(
        "find",
        lua.create_function(move |lua, args: MultiValue| find_aux(lua, &q, args, true))?,
    )?;
    let q = Arc::clone(quota);
    string.raw_set(
        "match",
        lua.create_function(move |lua, args: MultiValue| find_aux(lua, &q, args, false))?,
    )?;
    let q = Arc::clone(quota);
    string.raw_set(
        "gmatch",
        lua.create_function(move |lua, args: MultiValue| gmatch(lua, &q, args))?,
    )?;
    let q = Arc::clone(quota);
    string.raw_set(
        "gsub",
        lua.create_function(move |lua, args: MultiValue| gsub(lua, &q, args))?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fablex_scene::LuaLimits;

    /// Runs every case through `string.<fn>` and serializes results (or "ERR").
    const HARNESS: &str = r#"
        local function ser(...)
            local n = select('#', ...)
            local parts = { tostring(n) }
            for i = 1, n do
                local v = select(i, ...)
                parts[#parts + 1] = type(v) .. ":" .. tostring(v)
            end
            return table.concat(parts, "|")
        end
        local out = {}
        for _, c in ipairs(CASES) do
            local fn, args = c[1], c[2]
            local r
            if fn == "gmatch" then
                local ok, it = pcall(string.gmatch, table.unpack(args, 1, args.n or #args))
                if not ok then r = "ERR" else
                    local acc = {}
                    for _ = 1, 50 do
                        local res = table.pack(pcall(it))
                        if not res[1] then acc[#acc + 1] = "ERR"; break end
                        if res.n == 1 or res[2] == nil then break end
                        acc[#acc + 1] = ser(table.unpack(res, 2, res.n))
                    end
                    r = table.concat(acc, " ; ")
                end
            else
                local res = table.pack(pcall(string[fn], table.unpack(args, 1, args.n or #args)))
                r = res[1] and ser(table.unpack(res, 2, res.n)) or "ERR"
            end
            out[#out + 1] = fn .. " " .. r
        end
        return table.concat(out, "\n")
    "#;

    const CASES: &str = r#"
        CASES = {}
        local function add(fn, ...) CASES[#CASES + 1] = { fn, table.pack(...) } end
        local subjects = {
            "", "hello world", "  padded  ", "key = value", "a,b,,c", "THE (quick) [brown] fox",
            "aaa", "abcabc", "x=1, y=22, z=333", "line1\nline2\r\n", "caf\195\169", "a.b.c",
            "%%", "[]]", "f(a(b)c)d", "\0nul\0", "   ", "12.5e3", "AbC123_xyz",
        }
        local patterns = {
            "", "o", "^h", "d$", "^$", "%s+", "%S+", "^%s*(.-)%s*$", "(%w+)%s*=%s*(%w+)", "[^,]*",
            "(a)(b)?", "a-b", "a*", "a+", "a?", ".-", "%b()", "%b[]", "%f[%w]%w+", "%f[%W]",
            "()a()", "(a*(.)%w(%s*))", "%d+%.?%d*", "[%a_][%w_]*", "[a-c]+", "[^%s]", "[%]]",
            "(.)%1", "((a)%2)", "%u%l+", "%x+", "%p", "%c", "%g+", "[a-]", "[-a]", "[]]", "[^]]",
            "(", ")", "%", "[a", "%b", "%f", "%1", "(()", "%z", "\0", "%.", ".", "$", "^", "a$b",
            "x*$", "%a-$", "()%1", "(a)()%2", "%0", "(a)%0", "(a%1)",
        }
        for _, s in ipairs(subjects) do
            for _, p in ipairs(patterns) do
                add("find", s, p)
                add("match", s, p)
                add("gmatch", s, p)
                add("gsub", s, p, "<%0>")
                add("gsub", s, p, "%1", 2)
            end
            add("find", s, "a", 2)
            add("find", s, "a", -3)
            add("find", s, "a", 100)
            add("find", s, ".", 1, true)
            add("find", s, "(", 1, true)
            add("match", s, "(.)", -1)
            add("match", s, "^(.)", 0)
            add("gmatch", s, ".", 3)
            add("gsub", s, "%w", { a = "A", b = false, c = 1, h = 2.5 })
            add("gsub", s, "(%w)(%w?)", function(a, b) if a == "l" then return nil end return b .. a end)
            add("gsub", s, "%w", "%%")
            add("gsub", s, "%w", "%2")
            add("gsub", s, "%w", "%")
            add("gsub", s, "%w", "%x")
            add("gsub", s, "", "-")
            add("gsub", s, "^", ">")
            add("gsub", s, "x*", "-")
            add("gsub", s, "()", "%1")
            add("gsub", s, "%w", {})
            add("gsub", s, "%w", function() return {} end)
        end
        add("find", 12345, 3)
        add("find", 12345, "3", 1.0)
        add("gsub", 12345, "x", "y")
        add("gsub", 12345, "3", 9)
        add("gsub", "abc", "b", true)
        add("find", nil, "a")
        add("find", "a", {})
        add("find", "abc", "b", "2")
        add("find", "abc", "b", 1.5)
        add("match", string.rep("(", 40) .. "a" .. string.rep(")", 40), string.rep("(", 40) .. "a" .. string.rep(")", 40))
        add("match", string.rep("a", 300), string.rep("a?", 300) .. string.rep("a", 300))
        add("match", "x", string.rep("(", 33) .. "x" .. string.rep(")", 33))
    "#;

    fn run(lua: &Lua) -> String {
        lua.load(CASES).exec().unwrap();
        let s: mlua::String = lua.load(HARNESS).eval().unwrap();
        String::from_utf8_lossy(&s.as_bytes()).into_owned()
    }

    #[test]
    fn matches_stock_lua_5_4_string_library() {
        let stock = Lua::new();
        let ours = Lua::new();
        let quota = Arc::new(QuotaState::new(&LuaLimits {
            max_memory_bytes: 64 * 1024 * 1024,
            max_instructions_per_call: u64::MAX / 2,
        }));
        install_budgeted_string_functions(&ours, &quota).unwrap();

        let a = run(&stock);
        let b = run(&ours);
        let (al, bl): (Vec<_>, Vec<_>) = (a.lines().collect(), b.lines().collect());
        assert_eq!(al.len(), bl.len());
        assert!(
            al.len() > 5_000,
            "expected a large case matrix, got {}",
            al.len()
        );
        let diffs: Vec<String> = al
            .iter()
            .zip(&bl)
            .enumerate()
            .filter(|(_, (x, y))| x != y)
            .map(|(i, (x, y))| format!("case {i}:\n  stock: {x}\n  ours:  {y}"))
            .take(20)
            .collect();
        assert!(diffs.is_empty(), "differences:\n{}", diffs.join("\n"));
    }

    #[test]
    fn method_call_syntax_uses_the_budgeted_functions() {
        let lua = Lua::new();
        let quota = Arc::new(QuotaState::new(&LuaLimits {
            max_memory_bytes: 64 * 1024 * 1024,
            max_instructions_per_call: 10_000,
        }));
        install_budgeted_string_functions(&lua, &quota).unwrap();
        let err = lua
            .load(r#"return (string.rep("a", 5000)):find(".-.-.-b")"#)
            .eval::<Value>()
            .unwrap_err();
        assert!(err.to_string().contains(QUOTA_SENTINEL), "{err}");
        assert!(quota.is_tripped());
    }
}
