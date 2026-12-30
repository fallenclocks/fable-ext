//! Reads the local variables of a script at the moment it fails, for the error report.
//!
//! They are gone once the error reaches the host, so the host calls scripts through [`call`],
//! whose message handler runs while the failing function is still on the stack.

use std::sync::Arc;

use mlua::{
    Error as LuaError, FromLuaMulti, Function, IntoLuaMulti, Lua, MultiValue, Result as LuaResult,
    Table, Value,
};

use crate::describe::{describe, describe_variable};
use crate::sandbox::QuotaState;

/// First line of the block in an error report. One line for each call follows.
pub const LOCALS_HEADER: &str = "local variables:";

/// Calls written out, innermost first.
const MAX_CALLS: usize = 3;
/// Stack levels looked at.
const MAX_LEVELS: usize = 32;
/// Variables written out per call.
const MAX_VARIABLES: usize = 12;

/// Start of a traceback in an error message.
const TRACEBACK: &str = "\nstack traceback:";

/// What Lua says when it runs out of memory. The message handler does not run then.
pub(crate) const OUT_OF_MEMORY: &[u8] = b"not enough memory";

/// An error or a panic from Rust is a userdata, and it stays as it is. Passing a panic to a Rust
/// function would set it off right there. No tail calls: the traceback counts these levels.
const HANDLER: &str = "\
local type, xpcall, error, note, render = ...
local function on_error(e)
  if type(e) == 'userdata' then note() return e end
  local text = render(e)
  return text
end
local function finish(ok, ...)
  if ok then return ... end
  error((...), 0)
end
local function coroutine_body(f)
  return function(...) return finish(xpcall(f, on_error, ...)) end
end
return on_error, coroutine_body";
/// Name of that chunk.
const HANDLER_CHUNK: &str = "fablex.on_error";

/// Per-VM state, kept in the VM's app data.
struct CrashLocals {
    xpcall: Function,
    handler: Function,
    coroutine_body: Function,
    quota: Arc<QuotaState>,
}

/// The variables of the latest error.
#[derive(Debug, Default)]
pub(crate) struct CapturedLocals {
    /// Text of the error they belong to.
    error: String,
    /// One line per call.
    calls: Vec<String>,
    /// Read, and waiting for [`Self::name`].
    new_calls: Option<Vec<String>>,
}

/// Must run before the sandbox replaces `xpcall`.
pub(crate) fn install(lua: &Lua, quota: &Arc<QuotaState>) -> LuaResult<()> {
    let debug = fablex_lua_debug::open_debug_library(lua)?;
    let reader = Reader {
        getinfo: debug.raw_get("getinfo")?,
        getlocal: debug.raw_get("getlocal")?,
        getupvalue: debug.raw_get("getupvalue")?,
    };
    let read = |render: bool| {
        let (reader, quota) = (reader.clone(), Arc::clone(quota));
        // An error in here would replace the script's own.
        lua.create_function(move |lua, error: Value| {
            quota.note_locals(|| reader.calls());
            if !render {
                return Ok(Value::Nil);
            }
            let message = error
                .to_string()
                .unwrap_or_else(|_| error.type_name().to_owned());
            let text = lua.create_string(with_traceback(lua, message));
            Ok(text.map_or(error, Value::String))
        })
    };
    let globals = lua.globals();
    let xpcall: Function = globals.raw_get("xpcall")?;
    let (handler, coroutine_body) = lua
        .load(HANDLER)
        .set_name(format!("={HANDLER_CHUNK}"))
        .call((
            globals.raw_get::<Function>("type")?,
            &xpcall,
            globals.raw_get::<Function>("error")?,
            read(false)?,
            read(true)?,
        ))?;
    lua.set_app_data(Arc::new(CrashLocals {
        xpcall,
        handler,
        coroutine_body,
        quota: Arc::clone(quota),
    }));
    Ok(())
}

/// `None` in a VM that is not a mod's sandbox.
fn state_of(lua: &Lua) -> Option<Arc<CrashLocals>> {
    lua.app_data_ref::<Arc<CrashLocals>>()
        .map(|state| Arc::clone(&state))
}

/// Calls a script function like [`Function::call`], and on an error keeps its local variables.
pub(crate) fn call<R: FromLuaMulti>(
    lua: &Lua,
    function: &Function,
    args: impl IntoLuaMulti,
) -> LuaResult<R> {
    let Some(state) = state_of(lua) else {
        return function.call(args);
    };
    let mut input = args.into_lua_multi(lua)?;
    input.push_front(Value::Function(state.handler.clone()));
    input.push_front(Value::Function(function.clone()));
    let mut output: MultiValue = state.xpcall.call(input)?;
    if let Some(Value::Boolean(true)) = output.pop_front() {
        return R::from_lua_multi(output, lua);
    }
    let error = match output.pop_front() {
        Some(Value::Error(e)) => *e,
        Some(Value::String(s)) if s.as_bytes() == OUT_OF_MEMORY => {
            LuaError::MemoryError(s.to_string_lossy())
        }
        Some(Value::String(s)) => LuaError::RuntimeError(s.to_string_lossy()),
        other => LuaError::RuntimeError(other.map_or_else(String::new, |e| describe(&e))),
    };
    state.quota.name_locals(error.to_string());
    Err(error)
}

/// `function` for a new coroutine that the host resumes, so that an error in it keeps its local
/// variables. Pass that error through [`coroutine_error`].
pub(crate) fn coroutine_body(lua: &Lua, function: Function) -> LuaResult<Function> {
    match state_of(lua) {
        Some(state) => state.coroutine_body.call(function),
        None => Ok(function),
    }
}

/// The error of a coroutine made with [`coroutine_body`], as [`call`] would return it.
pub(crate) fn coroutine_error(lua: &Lua, error: LuaError) -> LuaError {
    let error = match error {
        // `mlua` added a traceback of `finish` in `HANDLER` after the real one.
        LuaError::RuntimeError(text) => {
            let text = match text.rfind(TRACEBACK) {
                Some(at) => text[..at].to_owned(),
                None => text,
            };
            if text.as_bytes() == OUT_OF_MEMORY {
                LuaError::MemoryError(text)
            } else {
                LuaError::RuntimeError(text)
            }
        }
        other => other,
    };
    if let Some(state) = state_of(lua) {
        state.quota.name_locals(error.to_string());
    }
    error
}

impl CapturedLocals {
    /// A new call from the host starts. The same error may come again, with other values.
    pub(crate) fn forget(&mut self) {
        *self = Self::default();
    }

    /// Keeps the variables of an error whose text is not known yet.
    pub(crate) fn note(&mut self, calls: Vec<String>) {
        self.new_calls = Some(calls);
    }

    /// Ties the variables read last to the text of their error. When it is the error of an inner
    /// call on its way out, that call's variables come first.
    pub(crate) fn name(&mut self, error: String) {
        let Some(outer) = self.new_calls.take() else {
            return;
        };
        if !error.contains(&self.error) {
            self.calls.clear();
        }
        for line in outer {
            if self.calls.len() < MAX_CALLS && !self.calls.contains(&line) {
                self.calls.push(line);
            }
        }
        self.error = error;
    }

    /// The block for an error report, when these belong to `error`.
    pub(crate) fn block_for(&self, error: &str) -> Option<String> {
        (!self.calls.is_empty() && error.contains(&self.error))
            .then(|| format!("{LOCALS_HEADER}\n\t{}\n", self.calls.join("\n\t")))
    }
}

/// `message` with a traceback that starts at the call that failed.
fn with_traceback(lua: &Lua, message: String) -> String {
    // 0 is the function that calls this, 1 the message handler.
    let Ok(text) = lua.traceback(Some(&message), 2) else {
        return message;
    };
    let text = text.to_string_lossy();
    // The last lines are the `xpcall` and, in a coroutine, the function around it.
    let mut text = text.as_str();
    while let Some((rest, last)) = text.rsplit_once('\n') {
        let ours = last.trim_start().strip_prefix(HANDLER_CHUNK);
        if !last.starts_with("\t[C]: in ") && !ours.is_some_and(|l| l.starts_with(':')) {
            break;
        }
        text = rest;
    }
    text.to_owned()
}

/// The functions of the `debug` library that look and do not touch.
#[derive(Clone)]
struct Reader {
    getinfo: Function,
    getlocal: Function,
    getupvalue: Function,
}

impl Reader {
    /// One line for each of the innermost calls that has variables: `scripts/init.lua:4: hp = nil`.
    fn calls(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = 0;
        for level in 0..MAX_LEVELS {
            let Ok(Some(info)) = self.getinfo.call::<Option<Table>>((level, "Slf")) else {
                break;
            };
            // Files of the mod only: not C functions, not FableExt's own Lua.
            let source: String = info.raw_get("source").unwrap_or_default();
            let Some(file) = source.strip_prefix('@') else {
                continue;
            };
            let line: i64 = info.raw_get("currentline").unwrap_or(-1);
            let mut variables = self.locals(level);
            if seen == 0 {
                self.add_upvalues(&info, &mut variables);
            }
            seen += 1;
            if let Some(text) = list(&variables) {
                out.push(format!("{file}:{line}: {text}"));
            }
            if seen == MAX_CALLS {
                break;
            }
        }
        out
    }

    fn locals(&self, level: usize) -> Vec<(String, Value)> {
        let mut out: Vec<(String, Value)> = Vec::new();
        for i in 1.. {
            let found: LuaResult<(Option<String>, Value)> = self.getlocal.call((level, i));
            let Ok((Some(name), value)) = found else {
                break;
            };
            // `(temporary)`, `(for state)` and the like.
            if name.starts_with('(') {
                continue;
            }
            // A later variable hides an earlier one of the same name.
            out.retain(|(n, _)| *n != name);
            out.push((name, value));
        }
        out
    }

    /// Adds the variables from outside the function that it uses.
    fn add_upvalues(&self, info: &Table, out: &mut Vec<(String, Value)>) {
        let Ok(function) = info.raw_get::<Function>("func") else {
            return;
        };
        for i in 1.. {
            let found: LuaResult<(Option<String>, Value)> = self.getupvalue.call((&function, i));
            let Ok((Some(name), value)) = found else {
                break;
            };
            if name != "_ENV" && !name.starts_with('(') && out.iter().all(|(n, _)| *n != name) {
                out.push((name, value));
            }
        }
    }
}

fn list(variables: &[(String, Value)]) -> Option<String> {
    let mut shown: Vec<String> = variables
        .iter()
        .filter(|(_, value)| !is_code(value))
        .map(|(name, value)| format!("{name} = {}", describe_variable(value)))
        .collect();
    if shown.is_empty() {
        return None;
    }
    let more = shown.len().saturating_sub(MAX_VARIABLES);
    if more > 0 {
        shown.truncate(MAX_VARIABLES);
        shown.push(format!("... {more} more"));
    }
    Some(shown.join(", "))
}

/// A function, or a table of nothing but functions such as `local log = fablex.log`.
fn is_code(value: &Value) -> bool {
    match value {
        Value::Function(_) => true,
        Value::Table(t) => {
            !t.is_empty()
                && t.pairs::<Value, Value>()
                    .take(64)
                    .all(|pair| matches!(pair, Ok((_, Value::Function(_)))))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::{activate_memory_limit, create_sandboxed_lua, readable_error};
    use fablex_scene::manifest::LuaLimits;

    /// Runs `code` as a script and returns the error with the variables kept for it.
    fn fail_with(limits: &LuaLimits, code: &str) -> (LuaError, String) {
        let quota = Arc::new(QuotaState::new(limits));
        let lua = create_sandboxed_lua("m", None, &quota, 1).unwrap();
        activate_memory_limit(&lua, &quota).unwrap();
        let _call = quota.enter_call();
        let script = lua.load(code).set_name("@a.lua").into_function().unwrap();
        let error = call::<Value>(&lua, &script, ()).unwrap_err();
        let block = readable_error(&quota, &quota.locals_block(&error.to_string()));
        (error, block)
    }

    fn locals_of(code: &str) -> Vec<String> {
        let (error, block) = fail_with(&LuaLimits::default(), code);
        let mut lines = block.lines();
        assert_eq!(lines.next(), Some(LOCALS_HEADER), "{error}");
        lines.map(|l| l.trim().to_owned()).collect()
    }

    #[test]
    fn the_failing_calls_show_their_variables() {
        let calls = locals_of(
            "local config = { hp = 5 }\n\
             local log = { info = print }\n\
             local function heal(target, amount)\n\
               local before = target.hp\n\
               do local hidden = 1 end\n\
               return config.hp + before + amount\n\
             end\n\
             local name = 'Rose'\n\
             heal({ hp = 2 }, nil)",
        );
        assert_eq!(
            calls,
            [
                "a.lua:6: target = { hp = 2 }, amount = nil, before = 2, config = { hp = 5 }",
                "a.lua:9: config = { hp = 5 }, name = \"Rose\"",
            ]
        );
    }

    #[test]
    fn every_kind_of_error_has_them() {
        for raise in [
            "error('stop')",
            "error({ code = 3 })",
            "error()",
            "assert(false, 'stop')",
            "local y = x.a.b",
            "string.rep()",
            "require('missing')",
            "table.sort({ 3, 2, 1 }, function() error('in C') end)",
            "('abc'):gsub('b', function() error('in the host') end)",
        ] {
            let calls = locals_of(&format!("local x = {{ n = 1 }}\n{raise}\n"));
            assert!(
                calls.iter().any(|l| l == "a.lua:2: x = { n = 1 }"),
                "{raise}: {calls:?}"
            );
        }
    }

    #[test]
    fn long_lists_and_values_are_cut() {
        let many: String = (1..=30).map(|i| format!("local v{i} = {i}\n")).collect();
        let calls = locals_of(&format!("{many}error('x')"));
        assert!(calls[0].ends_with("... 18 more"), "{calls:?}");
        let calls = locals_of("local s = ('x\\n'):rep(100000)\nlocal t = { s, s }\nerror('x')");
        assert!(calls[0].len() < 500, "{}", calls[0].len());
        let calls = locals_of("local v = 1\nlocal v = 2\nerror('x')");
        assert_eq!(calls, ["a.lua:3: v = 2"]);
    }

    #[test]
    fn no_code_of_the_mod_runs_for_the_report() {
        let calls = locals_of(
            "local t = setmetatable({ n = 1 }, { __tostring = function() while true do end end,\n\
             __pairs = function() while true do end end, __index = function() while true do end end })\n\
             error('x')",
        );
        assert_eq!(calls, ["a.lua:3: t = { n = 1 }"]);
    }

    #[test]
    fn limits_and_stack_overflow_still_end_the_call() {
        let limits = LuaLimits {
            max_instructions_per_call: 10_000,
            ..LuaLimits::default()
        };
        let (_, block) = fail_with(&limits, "local n = 0 while true do n = n + 1 end");
        assert_eq!(block, "");

        let limits = LuaLimits {
            max_memory_bytes: 4 * 1024 * 1024,
            ..LuaLimits::default()
        };
        let (error, _) = fail_with(
            &limits,
            "local t = {} for i = 1, 1e9 do t[i] = ('x'):rep(1000) .. i end",
        );
        assert!(matches!(error, LuaError::MemoryError(_)), "{error:?}");

        let limits = LuaLimits {
            max_memory_bytes: 256 * 1024 * 1024,
            max_instructions_per_call: 100_000_000,
            ..LuaLimits::default()
        };
        let (error, _) = fail_with(&limits, "local function f(n) return 1 + f(n + 1) end f(1)");
        assert!(error.to_string().contains("stack overflow"), "{error}");
    }

    #[test]
    fn an_error_of_another_call_does_not_get_them() {
        let quota = Arc::new(QuotaState::new(&LuaLimits::default()));
        let lua = create_sandboxed_lua("m", None, &quota, 1).unwrap();
        let script = lua
            .load("local x = 1 error('a')")
            .set_name("@a.lua")
            .into_function()
            .unwrap();
        let error = call::<()>(&lua, &script, ()).unwrap_err().to_string();
        assert_ne!(quota.locals_block(&error), "");
        assert_eq!(quota.locals_block("runtime error: b"), "");
    }

    #[test]
    fn the_same_error_again_shows_its_own_variables() {
        let quota = Arc::new(QuotaState::new(&LuaLimits::default()));
        let lua = create_sandboxed_lua("m", None, &quota, 1).unwrap();
        let script = lua
            .load("n = (n or 0) + 1 local hp = n * 10 error('dead')")
            .set_name("@a.lua")
            .into_function()
            .unwrap();
        for hp in [10, 20, 30, 40, 50] {
            let error = {
                let _call = quota.enter_call();
                call::<()>(&lua, &script, ()).unwrap_err().to_string()
            };
            assert_eq!(
                quota.locals_block(&error),
                format!("local variables:\n\ta.lua:1: hp = {hp}\n")
            );
        }
    }

    #[test]
    fn a_failed_coroutine_shows_its_variables() {
        let quota = Arc::new(QuotaState::new(&LuaLimits::default()));
        let lua = create_sandboxed_lua("m", None, &quota, 1).unwrap();
        let script = lua
            .load("local step = 1 coroutine.yield() step = step + 1 step.x.y = 1")
            .set_name("@a.lua")
            .into_function()
            .unwrap();
        let body = coroutine_body(&lua, script).unwrap();
        let thread = lua.create_thread(body).unwrap();
        thread.resume::<()>(()).unwrap();
        let error = coroutine_error(&lua, thread.resume::<()>(()).unwrap_err()).to_string();
        assert_eq!(error.matches("traceback").count(), 1, "{error}");
        assert!(error.ends_with("a.lua:1: in main chunk"), "{error}");
        assert_eq!(
            quota.locals_block(&error),
            "local variables:\n\ta.lua:1: step = 2\n"
        );
    }

    #[test]
    fn a_script_cannot_reach_the_debug_library() {
        let quota = Arc::new(QuotaState::new(&LuaLimits::default()));
        let lua = create_sandboxed_lua("m", None, &quota, 1).unwrap();
        let script = lua
            .load("return debug == nil and package.loaded.debug == nil and not pcall(require, 'debug')")
            .into_function()
            .unwrap();
        assert!(call::<bool>(&lua, &script, ()).unwrap());
    }

    #[test]
    fn a_panic_in_a_host_function_stays_a_panic() {
        let quota = Arc::new(QuotaState::new(&LuaLimits::default()));
        let lua = create_sandboxed_lua("m", None, &quota, 1).unwrap();
        let host = lua
            .create_function(|_, ()| -> LuaResult<()> { panic!("host bug") })
            .unwrap();
        lua.globals().raw_set("host", host).unwrap();
        let script = lua.load("local x = 1 host()").into_function().unwrap();
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            call::<()>(&lua, &script, ())
        }));
        let payload = caught.expect_err("a panic");
        assert_eq!(payload.downcast_ref::<&str>(), Some(&"host bug"));
    }
}
