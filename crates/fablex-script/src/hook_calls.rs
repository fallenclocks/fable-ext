//! Runs `fablex.addr.hook` callbacks on the thread that called the hooked function.
//!
//! The callback runs as a coroutine. When it calls `original()`, it pauses, the
//! gate (`lua_gate.rs`) opens, and the game's function runs with no Lua lock held. So a slow
//! game function never keeps other mods waiting, and one that waits for another thread cannot
//! deadlock with that thread's hooks.

use std::cell::Cell;
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Weak;
use std::thread::ThreadId;
use std::time::Duration;

use fablex_addrlib::{FunctionPrototype, HookArgValue};
use mlua::thread::ThreadStatus;
use mlua::{Error as LuaError, Function, Lua, MultiValue, Result as LuaResult, Table, Value};

use crate::bindings::{hook_arg_to_lua, lua_to_hook_param, lua_to_hook_return};
use crate::crash_locals;
use crate::runtime::{HostShared, ModVmHandle};
use crate::sandbox::{in_frame_mode, install_thread_quota_hook_on_thread};

/// Threads counted by name for each hook. More than this is shown as "16 or more".
pub const MAX_COUNTED_THREADS: usize = 16;

/// `original()` pauses the callback's coroutine. Where Lua can't pause (inside `pcall`, a
/// `table.sort` comparator or a coroutine of the mod's own), it calls the game directly.
const DRIVER_SOURCE: &str = r#"
local mark, direct = ...
local running, isyieldable, yield = coroutine.running, coroutine.isyieldable, coroutine.yield
return function(callback, args, id)
  local me = running()
  return callback(args, function(...)
    if running() == me and isyieldable() then
      return yield(mark, ...)
    end
    local call = direct[id]
    if not call then
      error("original() only works while its hook callback is running", 2)
    end
    return call(...)
  end)
end
"#;

/// What hook calls need in one VM.
pub(crate) struct HookDriver {
    /// The body of each callback's coroutine.
    body: Function,
    /// `original()` pauses with this as the first value.
    mark: Table,
    /// Functions that call the game directly, by call ID.
    direct: Table,
}

impl HookDriver {
    /// Runs before any mod code, so a mod that replaces `coroutine` cannot break it.
    pub fn new(lua: &Lua) -> LuaResult<Self> {
        let mark = lua.create_table()?;
        let direct = lua.create_table()?;
        let body = lua
            .load(DRIVER_SOURCE)
            .set_name("=fablex.addr.hook")
            .call((&mark, &direct))?;
        let body = crash_locals::coroutine_body(lua, body)?;
        Ok(Self { body, mark, direct })
    }
}

/// Which threads called one hooked function, for one mod.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HookCallStats {
    /// The mod that hooked the function.
    pub mod_id: String,
    /// The address library ID of the function.
    pub id: String,
    /// All calls since the mod hooked it.
    pub calls: u64,
    /// Calls from a thread other than the frame thread.
    pub other_thread_calls: u64,
    /// Different threads seen, up to [`MAX_COUNTED_THREADS`].
    pub threads: usize,
    /// Calls that ran without the mod's change, because other Lua code was running.
    pub skipped: u64,
}

#[derive(Debug, Default)]
struct Seen {
    calls: u64,
    other_thread_calls: u64,
    threads: HashSet<ThreadId>,
    skipped: u64,
}

/// Call counts per `(mod ID, address ID)`.
#[derive(Debug, Default)]
pub(crate) struct HookCallLog(std::sync::Mutex<BTreeMap<String, BTreeMap<String, Seen>>>);

impl HookCallLog {
    fn with<R>(&self, mod_id: &str, id: &str, f: impl FnOnce(&mut Seen) -> R) -> R {
        let mut mods = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if !mods.get(mod_id).is_some_and(|ids| ids.contains_key(id)) {
            mods.entry(mod_id.to_owned())
                .or_default()
                .insert(id.to_owned(), Seen::default());
        }
        let seen = mods
            .get_mut(mod_id)
            .and_then(|ids| ids.get_mut(id))
            .expect("inserted above");
        f(seen)
    }

    /// Counts a call. Returns `true` for the first one from another thread than the frame thread.
    fn count(&self, mod_id: &str, id: &str, on_frame_thread: bool) -> bool {
        self.with(mod_id, id, |seen| {
            seen.calls += 1;
            if seen.threads.len() < MAX_COUNTED_THREADS {
                seen.threads.insert(std::thread::current().id());
            }
            if on_frame_thread {
                return false;
            }
            seen.other_thread_calls += 1;
            seen.other_thread_calls == 1
        })
    }

    /// Counts a skipped call and returns the new total.
    fn skip(&self, mod_id: &str, id: &str) -> u64 {
        self.with(mod_id, id, |seen| {
            seen.skipped += 1;
            seen.skipped
        })
    }

    pub fn forget(&self, mod_id: &str) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(mod_id);
    }

    pub fn all(&self) -> Vec<HookCallStats> {
        let mods = self.0.lock().unwrap_or_else(|e| e.into_inner());
        mods.iter()
            .flat_map(|(mod_id, ids)| {
                ids.iter().map(|(id, seen)| HookCallStats {
                    mod_id: mod_id.clone(),
                    id: id.clone(),
                    calls: seen.calls,
                    other_thread_calls: seen.other_thread_calls,
                    threads: seen.threads.len(),
                    skipped: seen.skipped,
                })
            })
            .collect()
    }
}

/// One hooked function of one mod.
pub(crate) struct LuaHook {
    pub vm: Weak<ModVmHandle>,
    pub mod_id: String,
    pub id: String,
    /// The callback in the VM's callback registry.
    pub token: u64,
    pub prototype: FunctionPrototype,
}

thread_local! {
    static ON_OTHER_THREAD: Cell<bool> = const { Cell::new(false) };
}

/// Returns `true` while this thread runs a hook callback and is not the frame thread.
pub(crate) fn in_hook_on_other_thread() -> bool {
    ON_OTHER_THREAD.get()
}

/// Marks this thread for [`in_hook_on_other_thread`] until it is dropped.
pub(crate) struct OtherThreadMark(bool);

impl OtherThreadMark {
    pub(crate) fn set(on_other_thread: bool) -> Self {
        Self(ON_OTHER_THREAD.replace(on_other_thread))
    }
}

impl Drop for OtherThreadMark {
    fn drop(&mut self) {
        ON_OTHER_THREAD.set(self.0);
    }
}

/// Where the coroutine stopped.
enum Step {
    /// The callback returned. `None` keeps the original's result.
    Done(Option<HookArgValue>),
    /// It called `original()` with these arguments.
    Original(mlua::Thread, Vec<HookArgValue>),
}

enum Next {
    Start,
    Resume(mlua::Thread, HookArgValue),
}

impl HostShared {
    /// Runs one hooked call: the mod's callback with `args`, on the current thread.
    ///
    /// If other Lua code keeps running for too long ([`crate::lua_gate`]), the call goes on without the callback, or
    /// without the rest of it. The original runs at least once unless the callback decides
    /// otherwise.
    pub fn run_hook(
        &self,
        hook: &LuaHook,
        args: &[HookArgValue],
        original: &dyn Fn(&[HookArgValue]) -> HookArgValue,
    ) -> HookArgValue {
        static NEXT_CALL: AtomicU64 = AtomicU64::new(1);
        let call_id = NEXT_CALL.fetch_add(1, Ordering::Relaxed);
        let on_frame_thread = self.is_on_frame_thread();
        if self
            .hook_calls
            .count(&hook.mod_id, &hook.id, on_frame_thread)
        {
            self.record_log(
                &hook.mod_id,
                "info",
                format!(
                    "FX-I414: the game calls '{}' from another thread too. The hook runs there as well; use only its arguments and fablex.addr in it, and fablex.after(0, fn) for the rest.",
                    hook.id
                ),
            );
        }

        let last = Cell::new(None);
        let call_original = |a: &[HookArgValue]| {
            let value = original(a);
            last.set(Some(value));
            value
        };
        let finish = || last.get().unwrap_or_else(|| original(args));

        let mut entered = false;
        let mut lua_time = Duration::ZERO;
        let mut spent = 0;
        let mut next = Next::Start;
        let result = loop {
            let Some(gate) = self.lua_gate.enter_for_hook() else {
                self.report_skipped_hook(hook);
                if let (Next::Resume(thread, _), Some(vm)) = (next, hook.vm.upgrade()) {
                    vm.drop_later(thread);
                }
                break None;
            };
            let mark = OtherThreadMark::set(!on_frame_thread);
            let start = std::time::Instant::now();
            let step = self.invoke_mod_callback_inner(&hook.vm, false, |vm| {
                run_step(
                    vm,
                    hook,
                    args,
                    call_id,
                    next,
                    &call_original,
                    &mut entered,
                    &mut spent,
                )
            });
            lua_time += start.elapsed();
            drop(mark);
            drop(gate);
            match step {
                Some(Step::Original(thread, call_args)) => {
                    let value = call_original(&call_args);
                    next = Next::Resume(thread, value);
                }
                Some(Step::Done(value)) => break value,
                None => break None,
            }
        };
        if entered {
            self.record_hook_cost(hook, lua_time);
        }
        result.unwrap_or_else(finish)
    }

    fn record_hook_cost(&self, hook: &LuaHook, took: Duration) {
        // A reload during the call starts the replacement with a clean record.
        if !hook
            .vm
            .upgrade()
            .is_some_and(|vm| vm.alive.load(Ordering::Acquire))
        {
            return;
        }
        let mut costs = self.hook_costs.lock().unwrap_or_else(|e| e.into_inner());
        let entry = costs
            .entry(hook.mod_id.clone())
            .or_insert((0, Duration::ZERO, Duration::ZERO));
        entry.0 += 1;
        entry.1 += took;
        if !in_frame_mode() {
            entry.2 += took;
        }
    }

    fn report_skipped_hook(&self, hook: &LuaHook) {
        let skipped = self.hook_calls.skip(&hook.mod_id, &hook.id);
        // The first one, then every tenfold, so a busy hook cannot flood the log.
        if skipped == 10u64.pow(skipped.ilog10()) {
            self.record_log(
                &hook.mod_id,
                "warn",
                format!(
                    "FX-W414: {skipped} call(s) of '{}' ran without this mod's hook, because other Lua code was running",
                    hook.id
                ),
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_step(
    vm: &ModVmHandle,
    hook: &LuaHook,
    args: &[HookArgValue],
    call_id: u64,
    next: Next,
    call_original: &dyn Fn(&[HookArgValue]) -> HookArgValue,
    entered: &mut bool,
    spent: &mut u64,
) -> LuaResult<Step> {
    let lua = &vm.lua;
    let driver = vm.hook_driver.get().ok_or_else(|| {
        LuaError::RuntimeError("this mod's scripts are not set up yet".to_owned())
    })?;
    let overrides = |values: &mut dyn Iterator<Item = Value>| {
        let mut call_args = args.to_vec();
        for ((slot, ty), value) in call_args.iter_mut().zip(&hook.prototype.args).zip(values) {
            if let Some(converted) = lua_to_hook_param(&value, *ty) {
                *slot = converted;
            }
        }
        call_args
    };
    let (thread, input) = match next {
        Next::Start => {
            let Some(callback) = vm.lookup_lua_callback(hook.token) else {
                return Ok(Step::Done(None));
            };
            let thread = lua.create_thread(driver.body.clone())?;
            install_thread_quota_hook_on_thread(&thread, &vm.quota)?;
            let args = lua.create_sequence_from(args.iter().copied().map(hook_arg_to_lua))?;
            let input = MultiValue::from_vec(vec![
                Value::Function(callback),
                Value::Table(args),
                Value::Integer(call_id as i64),
            ]);
            (thread, input)
        }
        Next::Resume(thread, value) => {
            // The instruction limit covers the whole callback, not each part of it.
            if vm.quota.active_calls.load(Ordering::Acquire) == 1 && !in_frame_mode() {
                vm.quota.instructions.store(*spent, Ordering::Release);
            }
            (thread, MultiValue::from_vec(vec![hook_arg_to_lua(value)]))
        }
    };

    vm.quota.before_resume()?;
    let output = lua.scope(|scope| {
        let call = scope.create_function(|_, values: MultiValue| {
            Ok(hook_arg_to_lua(call_original(&overrides(
                &mut values.into_iter(),
            ))))
        })?;
        driver.direct.raw_set(call_id, call)?;
        *entered = true;
        let output = thread
            .resume::<MultiValue>(input)
            .map_err(|e| crash_locals::coroutine_error(lua, e));
        driver.direct.raw_set(call_id, Value::Nil)?;
        output
    })?;
    *spent = vm.quota.instructions.load(Ordering::Acquire);

    let mut output = output.into_iter();
    let first = output.next().unwrap_or(Value::Nil);
    if thread.status() != ThreadStatus::Resumable {
        return Ok(Step::Done(lua_to_hook_return(&first, hook.prototype.ret)));
    }
    if !matches!(&first, Value::Table(t) if t.to_pointer() == driver.mark.to_pointer()) {
        return Err(LuaError::RuntimeError(
            "a hook callback cannot pause: fablex.wait, fablex.yield and coroutine.yield only work inside fablex.task"
                .to_owned(),
        ));
    }
    Ok(Step::Original(thread, overrides(&mut output)))
}
