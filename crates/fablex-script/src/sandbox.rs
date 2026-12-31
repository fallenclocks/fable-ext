//! Per-mod sandboxed Lua 5.4 VM setup, resource quotas (`FX-E402`), error
//! attribution (`FX-E401`), `pcall`/coroutine isolation, and value serialization.

use crate::crash_locals::CapturedLocals;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use fablex_scene::{Diagnostic, ErrorCode, LuaLimits, Severity};
use mlua::{
    chunk::ChunkMode, Error as LuaError, Function, HookTriggers, Lua, LuaOptions, MultiValue,
    Result as LuaResult, StdLib, Table, Thread, Value, Variadic, VmState,
};
use serde_json::{Map as JsonMap, Number as JsonNumber, Value as JsonValue};

/// Internal sentinel string embedded in non-recoverable quota errors so `pcall` /
/// `xpcall` cannot catch and survive resource exhaustion (`FX-E402`).
pub(crate) const QUOTA_SENTINEL: &str = "__FABLEX_FX_E402_QUOTA__";

thread_local! {
    /// Zero outside frame delivery. Nested dispatch inherits the current frame.
    static FRAME_MODE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static FRAME_OVERRUN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Give every owner's callbacks in this frame a shared allowance.
pub(crate) fn with_frame_mode<R>(f: impl FnOnce() -> R) -> R {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    if in_frame_mode() {
        return f();
    }
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            FRAME_MODE.set(0);
            FRAME_OVERRUN.set(false);
        }
    }
    let _reset = Reset;
    FRAME_MODE.set(NEXT.fetch_add(1, Ordering::Relaxed));
    f()
}

/// True while [`with_frame_mode`] is active on this thread.
pub(crate) fn in_frame_mode() -> bool {
    FRAME_MODE.get() != 0
}

/// Avoid consulting the list of blocked owners on ordinary actor notifications.
pub(crate) fn frame_has_overrun() -> bool {
    FRAME_OVERRUN.get()
}

static MONOTONIC_EPOCH: OnceLock<Instant> = OnceLock::new();

#[inline]
fn monotonic_now_ns() -> u64 {
    MONOTONIC_EPOCH
        .get_or_init(Instant::now)
        .elapsed()
        .as_nanos() as u64
}

/// Shared resource-limit state for one isolated mod Lua 5.4 VM.
#[derive(Debug)]
pub(crate) struct QuotaState {
    pub max_memory_bytes: usize,
    pub effective_memory_bytes: AtomicUsize,
    pub max_instructions: u64,
    /// Limit for per-frame work (`max_instructions_per_tick`, clamped to `max_instructions`).
    pub max_instructions_per_tick: u64,
    /// Hard wall-clock time limit per run in milliseconds (`0` = disabled; `F-45`).
    pub max_run_ms: u64,
    /// Charge only the outermost call. Nested callbacks already contribute to its counter.
    frame_epoch: AtomicU64,
    frame_spent: AtomicU64,
    blocked_epoch: AtomicU64,
    pub step: u32,
    pub active_calls: AtomicUsize,
    pub instructions: AtomicU64,
    /// Monotonic timestamp (nanoseconds since [`MONOTONIC_EPOCH`]) when the active call began.
    pub call_start_ns: AtomicU64,
    pub tripped_instructions: AtomicBool,
    pub tripped_memory: AtomicBool,
    /// Per-frame work went over the per-tick limit: the call is stopped, but the mod is not
    /// quarantined for it unless it keeps happening.
    pub tripped_tick: AtomicBool,
    /// Active call exceeded `max_run_ms` (`Fault::SlowRun`).
    pub tripped_slow_run: AtomicBool,
    /// A host binding already reported `Fault::InvalidCall` during the current callback so
    /// `invoke_mod_callback` drops the call without double-striking as `Fault::ScriptError`.
    pub invalid_call_reported: AtomicBool,
    /// Address of the `fablex.task` coroutine being resumed, `0` outside one.
    task_thread: AtomicUsize,
    /// The running task reached the per-tick limit and pauses as soon as Lua can.
    task_at_limit: AtomicBool,
    /// The last table a script passed to `error`: its address text and its contents.
    last_error_table: std::sync::Mutex<Option<(String, String)>>,
    /// The local variables at the last error.
    last_locals: std::sync::Mutex<CapturedLocals>,
}

impl QuotaState {
    pub fn new(limits: &LuaLimits) -> Self {
        let max_instructions = limits.max_instructions_per_call.max(1);
        let max_instructions_per_tick = limits.max_instructions_per_tick.clamp(1, max_instructions);
        // The hook fires every `step` instructions, so a step must stay well under the
        // smallest limit it enforces.
        let step = (max_instructions_per_tick / 10).clamp(1, 500) as u32;
        Self {
            max_memory_bytes: limits.max_memory_bytes,
            effective_memory_bytes: AtomicUsize::new(limits.max_memory_bytes),
            max_instructions,
            max_instructions_per_tick,
            max_run_ms: u64::from(
                limits
                    .max_run_ms
                    .unwrap_or(fablex_scene::DEFAULT_LUA_MAX_RUN_MS),
            ),
            frame_epoch: AtomicU64::new(0),
            frame_spent: AtomicU64::new(0),
            blocked_epoch: AtomicU64::new(0),
            step,
            active_calls: AtomicUsize::new(0),
            instructions: AtomicU64::new(0),
            call_start_ns: AtomicU64::new(0),
            tripped_instructions: AtomicBool::new(false),
            tripped_memory: AtomicBool::new(false),
            tripped_tick: AtomicBool::new(false),
            tripped_slow_run: AtomicBool::new(false),
            invalid_call_reported: AtomicBool::new(false),
            task_thread: AtomicUsize::new(0),
            task_at_limit: AtomicBool::new(false),
            last_error_table: std::sync::Mutex::new(None),
            last_locals: std::sync::Mutex::default(),
        }
    }

    pub fn from_optional(limits: Option<&LuaLimits>) -> Self {
        let effective = limits.cloned().unwrap_or_default();
        Self::new(&effective)
    }

    #[inline]
    pub fn memory_limit(&self) -> usize {
        self.effective_memory_bytes.load(Ordering::Acquire)
    }

    #[inline]
    pub fn is_tripped(&self) -> bool {
        self.tripped_instructions.load(Ordering::Acquire)
            || self.tripped_memory.load(Ordering::Acquire)
            || self.tripped_tick.load(Ordering::Acquire)
    }

    #[inline]
    pub fn trip_instructions(&self) {
        self.tripped_instructions.store(true, Ordering::Release);
    }

    #[inline]
    pub fn trip_memory(&self) {
        self.tripped_memory.store(true, Ordering::Release);
    }

    /// Lua's allocator refuses memory over the limit without telling the quota. A call that
    /// ended that way is over its memory limit like any other.
    pub fn note_out_of_memory<R>(&self, result: &LuaResult<R>) {
        if result.as_ref().is_err_and(is_out_of_memory) {
            self.trip_memory();
        }
    }

    /// A soft trip stops further delivery until the next frame, even after
    /// the callback guard has consumed the error.
    pub fn frame_blocked(&self) -> bool {
        let epoch = FRAME_MODE.get();
        epoch != 0 && self.blocked_epoch.load(Ordering::Acquire) == epoch
    }

    /// The scheduler shares one wall-clock guard for its batch, but each
    /// top-level scheduled callback has a separate hard instruction limit.
    /// Never reset a caller's counter from a nested Lua call.
    pub fn begin_scheduled_call(&self) -> LuaResult<()> {
        if self.is_tripped() {
            return Err(self.instruction_error(""));
        }
        if self.active_calls.load(Ordering::Acquire) == 1 {
            self.commit_instructions();
        }
        Ok(())
    }

    fn commit_instructions(&self) {
        let spent = self.instructions.swap(0, Ordering::AcqRel);
        if spent > 0 && in_frame_mode() {
            self.frame_spent.fetch_add(spent, Ordering::AcqRel);
        }
    }

    // Lua hook counters are independent for every coroutine. Reserve the
    // unobserved tail per resume. Scale the interval down for tight budgets
    // (already capped by the hard limit), reserving at most 63 instructions.
    fn coroutine_step(&self) -> u32 {
        (self.max_instructions_per_tick / 512).clamp(1, 64) as u32
    }

    pub fn before_resume(&self) -> LuaResult<()> {
        if self.is_tripped() || !self.charge(u64::from(self.coroutine_step() - 1)) {
            return Err(self.instruction_error(" before resuming coroutine"));
        }
        Ok(())
    }

    /// The VM hook and host-side string matcher draw from the same counters.
    /// Hard per-call exhaustion wins if one charge crosses both limits.
    pub fn charge(&self, steps: u64) -> bool {
        let total = self
            .instructions
            .fetch_add(steps, Ordering::AcqRel)
            .saturating_add(steps);
        if self.task_thread.load(Ordering::Acquire) != 0 {
            let spent = self
                .frame_spent
                .load(Ordering::Acquire)
                .saturating_add(total);
            if spent > self.max_instructions_per_tick {
                self.task_at_limit.store(true, Ordering::Release);
                // Lua may be inside a call it cannot pause (a `table.sort` comparator, an
                // event handler). It gets a little extra to return from it.
                let extra =
                    (self.max_instructions_per_tick / 10).max(u64::from(self.coroutine_step()) * 2);
                if spent <= self.max_instructions_per_tick.saturating_add(extra) {
                    return true;
                }
            }
        }
        if total > self.max_instructions {
            self.trip_instructions();
            return false;
        }
        let epoch = FRAME_MODE.get();
        if epoch != 0
            && self
                .frame_spent
                .load(Ordering::Acquire)
                .saturating_add(total)
                > self.max_instructions_per_tick
        {
            self.blocked_epoch.store(epoch, Ordering::Release);
            FRAME_OVERRUN.set(true);
            self.tripped_tick.store(true, Ordering::Release);
            return false;
        }
        true
    }

    /// Error raised when the current call is over its instruction limit.
    pub fn instruction_error(&self, context: &str) -> LuaError {
        if self.tripped_tick.load(Ordering::Acquire)
            && !self.tripped_instructions.load(Ordering::Acquire)
        {
            LuaError::RuntimeError(format!(
                "{QUOTA_SENTINEL}: per-frame instruction budget ({}) exceeded{context}",
                self.max_instructions_per_tick
            ))
        } else {
            LuaError::RuntimeError(format!(
                "{QUOTA_SENTINEL}: instruction budget ({}) exceeded{context}",
                self.max_instructions
            ))
        }
    }

    /// If the last call only went over the per-tick limit, clears that trip so the mod
    /// keeps running and returns `true`. Returns `false` for hard trips or no trip.
    pub fn take_soft_trip(&self) -> bool {
        if self.tripped_instructions.load(Ordering::Acquire)
            || self.tripped_memory.load(Ordering::Acquire)
        {
            return false;
        }
        // A nested handler must propagate the trip without clearing it under
        // its caller (including Lua pcall). Only the outer guard consumes it.
        if self.active_calls.load(Ordering::Acquire) > 0 {
            return self.tripped_tick.load(Ordering::Acquire);
        }
        self.tripped_tick.swap(false, Ordering::AcqRel)
    }

    /// Clears every limit that the last call reached, and says whether there was one.
    pub fn forgive_trips(&self) -> bool {
        let mut any = false;
        for flag in [
            &self.tripped_instructions,
            &self.tripped_memory,
            &self.tripped_tick,
            &self.tripped_slow_run,
        ] {
            any |= flag.swap(false, Ordering::AcqRel);
        }
        self.invalid_call_reported.store(false, Ordering::Release);
        any
    }

    /// Consumes a `max_run_ms` wall-clock trip (`Fault::SlowRun`).
    pub fn take_slow_run_trip(&self) -> bool {
        self.tripped_slow_run.swap(false, Ordering::AcqRel)
    }

    /// Records that a host binding already reported `Fault::InvalidCall` during this call.
    pub fn mark_invalid_call_reported(&self) {
        self.invalid_call_reported.store(true, Ordering::Release);
    }

    /// Consumes the `invalid_call_reported` flag for the current callback.
    pub fn take_invalid_call_reported(&self) -> bool {
        self.invalid_call_reported.swap(false, Ordering::AcqRel)
    }

    /// Error raised when a call exceeds `lua_limits.max_run_ms`.
    pub fn slow_run_error(&self) -> LuaError {
        LuaError::RuntimeError(format!(
            "{QUOTA_SENTINEL}: run time limit ({} ms) exceeded",
            self.max_run_ms
        ))
    }

    /// Whether the frame has instructions left to resume a task with.
    pub fn has_room_for_task(&self) -> bool {
        self.frame_spent
            .load(Ordering::Acquire)
            .saturating_add(self.instructions.load(Ordering::Acquire))
            .saturating_add(u64::from(self.coroutine_step()))
            <= self.max_instructions_per_tick
    }

    /// Instructions the mod used this frame, up to now.
    pub fn frame_spent(&self) -> u64 {
        self.commit_instructions();
        self.frame_spent.load(Ordering::Acquire)
    }

    /// Takes instructions off the frame's count again, back to an earlier [`Self::frame_spent`].
    pub fn rewind_frame_spent(&self, spent: u64) {
        self.instructions.store(0, Ordering::Release);
        self.frame_spent.store(spent, Ordering::Release);
    }

    /// While the guard lives, `thread` pauses at the per-tick limit instead of failing.
    pub fn enter_task(&self, thread: &Thread) -> QuotaTaskGuard<'_> {
        self.task_at_limit.store(false, Ordering::Release);
        self.task_thread
            .store(thread.to_pointer() as usize, Ordering::Release);
        QuotaTaskGuard { quota: self }
    }

    /// The latest task reached the per-tick limit.
    pub fn task_reached_limit(&self) -> bool {
        self.task_at_limit.load(Ordering::Acquire)
    }

    /// Keeps local variables of an error; [`Self::name_locals`] follows with its text. A script
    /// over its limit gets no more work done for it, so then `read` does not run.
    pub fn note_locals(&self, read: impl FnOnce() -> Vec<String>) {
        if !self.is_tripped() {
            let calls = read();
            self.locals().note(calls);
        }
    }

    pub fn name_locals(&self, error: String) {
        self.locals().name(error);
    }

    fn locals(&self) -> std::sync::MutexGuard<'_, CapturedLocals> {
        self.last_locals.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The local variables of `error` as lines for its report, else nothing.
    pub fn locals_block(&self, error: &str) -> String {
        self.locals().block_for(error).unwrap_or_default()
    }

    pub fn enter_call(&self) -> QuotaCallGuard<'_> {
        let prev_depth = self.active_calls.fetch_add(1, Ordering::AcqRel);
        if prev_depth == 0 {
            let epoch = FRAME_MODE.get();
            if epoch != 0 && self.frame_epoch.load(Ordering::Acquire) != epoch {
                self.frame_epoch.store(epoch, Ordering::Release);
                self.frame_spent.store(0, Ordering::Release);
            }
            self.instructions.store(0, Ordering::Release);
            self.call_start_ns
                .store(monotonic_now_ns(), Ordering::Release);
            self.tripped_slow_run.store(false, Ordering::Release);
            self.invalid_call_reported.store(false, Ordering::Release);
            self.locals().forget();
        }
        QuotaCallGuard { quota: self }
    }
}

pub(crate) struct QuotaTaskGuard<'a> {
    quota: &'a QuotaState,
}

impl Drop for QuotaTaskGuard<'_> {
    fn drop(&mut self) {
        self.quota.task_thread.store(0, Ordering::Release);
    }
}

pub(crate) struct QuotaCallGuard<'a> {
    quota: &'a QuotaState,
}

#[test]
fn coroutine_sampling_scales_with_the_smaller_instruction_limit() {
    for (tick, hard, expected) in [
        (1, 1, 1),
        (5000, 100_000, 9),
        (100_000, 5000, 9),
        (u64::MAX, u64::MAX, 64),
    ] {
        let quota = QuotaState::new(&LuaLimits {
            max_instructions_per_tick: tick,
            max_instructions_per_call: hard,
            ..Default::default()
        });
        assert_eq!(quota.coroutine_step(), expected);
        assert!(quota.coroutine_step() <= quota.step);
        let _guard = quota.enter_call();
        quota.before_resume().unwrap();
        assert_eq!(
            quota.instructions.load(Ordering::Acquire),
            u64::from(expected - 1)
        );
    }
    assert_eq!(QuotaState::new(&LuaLimits::default()).coroutine_step(), 64);
}

#[test]
fn equal_limits_distinguish_nested_call_from_cumulative_frame_work() {
    let limits = LuaLimits {
        max_instructions_per_call: 5000,
        max_instructions_per_tick: 5000,
        ..Default::default()
    };
    let quota = QuotaState::new(&limits);
    with_frame_mode(|| {
        {
            let _outer = quota.enter_call();
            assert!(quota.charge(2000));
            let _nested = quota.enter_call();
            assert!(quota.charge(1000));
        }
        {
            let _next = quota.enter_call();
            assert!(quota.charge(2000));
            assert!(!quota.charge(1));
        }
        assert!(quota.take_soft_trip());
        assert!(quota.frame_blocked());
    });
    assert!(!quota.frame_blocked());
    with_frame_mode(|| {
        assert!(!frame_has_overrun());
        {
            let _call = quota.enter_call();
            assert!(quota.charge(5000));
            assert!(!quota.charge(1));
        }
        assert!(!quota.take_soft_trip());
        assert!(quota.is_tripped());
    });
}

impl Drop for QuotaCallGuard<'_> {
    fn drop(&mut self) {
        let prev = self.quota.active_calls.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            self.quota.commit_instructions();
        }
    }
}

/// Builds the instruction & memory hook closure attached to both the main Lua
/// thread and any Lua coroutine created via `coroutine.create` / `coroutine.wrap`.
pub(crate) fn install_thread_quota_hook_on_lua(
    lua: &Lua,
    quota: &Arc<QuotaState>,
) -> LuaResult<()> {
    let triggers = HookTriggers::new().every_nth_instruction(quota.step);
    let q = Arc::clone(quota);
    lua.set_hook(triggers, move |lua_ref, _debug| {
        quota_hook_tick(lua_ref, &q, q.step)
    })
}

pub(crate) fn install_thread_quota_hook_on_thread(
    thread: &Thread,
    quota: &Arc<QuotaState>,
) -> LuaResult<()> {
    let triggers = HookTriggers::new().every_nth_instruction(quota.coroutine_step());
    let q = Arc::clone(quota);
    thread.set_hook(triggers, move |lua_ref, _debug| {
        quota_hook_tick(lua_ref, &q, q.coroutine_step())
    })
}

fn quota_hook_tick(lua_ref: &Lua, q: &QuotaState, step: u32) -> LuaResult<VmState> {
    let mem_cap = q.memory_limit();
    if q.tripped_memory.load(Ordering::Acquire) {
        return Err(LuaError::MemoryError(format!(
            "{QUOTA_SENTINEL}: memory limit ({mem_cap} bytes) exceeded"
        )));
    }
    if q.tripped_slow_run.load(Ordering::Acquire) {
        return Err(q.slow_run_error());
    }
    if q.tripped_instructions.load(Ordering::Acquire) || q.tripped_tick.load(Ordering::Acquire) {
        return Err(q.instruction_error(""));
    }

    if lua_ref.used_memory() > mem_cap {
        q.trip_memory();
        return Err(LuaError::MemoryError(format!(
            "{QUOTA_SENTINEL}: memory limit ({mem_cap} bytes) exceeded"
        )));
    }

    if q.active_calls.load(Ordering::Acquire) > 0 {
        if q.max_run_ms > 0 {
            let elapsed_ns =
                monotonic_now_ns().saturating_sub(q.call_start_ns.load(Ordering::Acquire));
            if elapsed_ns >= q.max_run_ms.saturating_mul(1_000_000) {
                q.tripped_slow_run.store(true, Ordering::Release);
                return Err(q.slow_run_error());
            }
        }
        if !q.charge(u64::from(step)) {
            return Err(q.instruction_error(""));
        }
        // Only the task itself may pause. Yielding from a coroutine the mod made inside it
        // would hand that coroutine's caller an empty result. Where Lua cannot yield, mlua
        // ignores the request and the next hook asks again.
        let task = q.task_thread.load(Ordering::Acquire);
        if task != 0
            && q.task_at_limit.load(Ordering::Acquire)
            && lua_ref.current_thread().to_pointer() as usize == task
        {
            return Ok(VmState::Yield);
        }
    }

    Ok(VmState::Continue)
}

/// Default deterministic session seed when a caller does not supply an explicit seed (`F-77`).
pub const DEFAULT_SESSION_SEED: u64 = 0x5EED_FAB1_E000_0001;

/// Pure-Rust deterministic `xoshiro256**` PRNG backing Lua `math.random` / `math.randomseed`
/// so flight replays produce identical draws across OSes (`F-77`).
#[derive(Debug, Clone)]
struct DeterministicRng {
    s: [u64; 4],
}

impl DeterministicRng {
    fn from_seed(seed: u64) -> Self {
        let mut z = seed;
        let mut splitmix64 = || {
            z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut x = z;
            x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            x ^ (x >> 31)
        };
        let mut s = [splitmix64(), splitmix64(), splitmix64(), splitmix64()];
        if s == [0; 4] {
            s[0] = 1;
        }
        Self { s }
    }

    fn from_session_and_mod(session_seed: u64, mod_id: &str) -> Self {
        // FNV-1a mix of session seed + mod_id for independent per-mod streams.
        let mut h = 0xCBF2_9CE4_8422_2325u64 ^ session_seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        for &b in mod_id.as_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01B3);
        }
        Self::from_seed(h)
    }

    fn next_u64(&mut self) -> u64 {
        let result = (self.s[1].wrapping_mul(5)).rotate_left(7).wrapping_mul(9);
        let t = self.s[1] << 17;
        self.s[2] ^= self.s[0];
        self.s[3] ^= self.s[1];
        self.s[1] ^= self.s[2];
        self.s[0] ^= self.s[3];
        self.s[2] ^= t;
        self.s[3] = self.s[3].rotate_left(45);
        result
    }

    fn next_f64_unit(&mut self) -> f64 {
        const SCALE: f64 = 1.0 / ((1u64 << 53) as f64);
        ((self.next_u64() >> 11) as f64) * SCALE
    }

    /// Unbiased integer in `[low, high]` (inclusive) using Lemire/rejection sampling.
    fn next_range_i64(&mut self, low: i64, high: i64) -> i64 {
        let span = high.wrapping_sub(low) as u64;
        if span == u64::MAX {
            return self.next_u64() as i64;
        }
        let range = span + 1;
        let threshold = range.wrapping_neg() % range;
        loop {
            let r = self.next_u64();
            if r >= threshold {
                return low.wrapping_add((r % range) as i64);
            }
        }
    }
}

fn install_seeded_math_random(lua: &Lua, session_seed: u64, mod_id: &str) -> LuaResult<()> {
    let globals = lua.globals();
    let Ok(math) = globals.get::<Table>("math") else {
        return Ok(());
    };
    let rng = Arc::new(std::sync::Mutex::new(
        DeterministicRng::from_session_and_mod(session_seed, mod_id),
    ));

    let rng_draw = Arc::clone(&rng);
    let random_fn = lua.create_function(move |_, args: Variadic<Value>| {
        let mut g = rng_draw.lock().unwrap_or_else(|e| e.into_inner());
        match args.len() {
            0 => Ok(Value::Number(g.next_f64_unit())),
            1 => {
                let u = match &args[0] {
                    Value::Integer(n) => *n,
                    Value::Number(f) if f.fract() == 0.0 => *f as i64,
                    other => {
                        return Err(LuaError::RuntimeError(format!(
                            "bad argument #1 to 'math.random' (integer expected, got {})",
                            other.type_name()
                        )));
                    }
                };
                if u == 0 {
                    Ok(Value::Integer(g.next_u64() as i64))
                } else if u < 0 {
                    Err(LuaError::RuntimeError(
                        "bad argument #1 to 'math.random' (interval is empty)".to_owned(),
                    ))
                } else {
                    Ok(Value::Integer(g.next_range_i64(1, u)))
                }
            }
            2 => {
                let parse_int = |idx: usize, v: &Value| -> LuaResult<i64> {
                    match v {
                        Value::Integer(n) => Ok(*n),
                        Value::Number(f) if f.fract() == 0.0 => Ok(*f as i64),
                        other => Err(LuaError::RuntimeError(format!(
                            "bad argument #{idx} to 'math.random' (integer expected, got {})",
                            other.type_name()
                        ))),
                    }
                };
                let low = parse_int(1, &args[0])?;
                let high = parse_int(2, &args[1])?;
                if low > high {
                    return Err(LuaError::RuntimeError(
                        "bad argument #2 to 'math.random' (interval is empty)".to_owned(),
                    ));
                }
                Ok(Value::Integer(g.next_range_i64(low, high)))
            }
            _ => Err(LuaError::RuntimeError(
                "wrong number of arguments to 'math.random'".to_owned(),
            )),
        }
    })?;

    let rng_seed = Arc::clone(&rng);
    let randomseed_fn = lua.create_function(move |_, (x, y): (Option<i64>, Option<i64>)| {
        let mut g = rng_seed.lock().unwrap_or_else(|e| e.into_inner());
        let (sx, sy) = match (x, y) {
            (Some(a), Some(b)) => (a as u64, b as u64),
            (Some(a), None) => (a as u64, 0u64),
            (None, _) => {
                // Deterministic reseed derived from current stream so replays stay reproducible.
                let a = g.next_u64();
                let b = g.next_u64();
                (a, b)
            }
        };
        let combined = sx ^ sy.rotate_left(31).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        *g = DeterministicRng::from_seed(combined);
        Ok((sx as i64, sy as i64))
    })?;

    math.raw_set("random", random_fn)?;
    math.raw_set("randomseed", randomseed_fn)?;
    Ok(())
}

/// Creates a strictly sandboxed Lua 5.4 VM (`StdLib` excluding `IO`, `OS`, `DEBUG`,
/// `FFI`, `JIT`), installs `package.searchers` restricted to `scripts_root`, enforces
/// text-only `load`, wraps `pcall`/`xpcall`/`coroutine` against quota bypass, installs a
/// deterministic per-mod seeded `math.random` (`F-77`), and attaches instruction quota hooks.
///
/// Call [`activate_memory_limit`] after host `fablex.*` bindings are registered.
pub(crate) fn create_sandboxed_lua(
    mod_id: &str,
    scripts_root: Option<&Path>,
    quota: &Arc<QuotaState>,
    session_seed: u64,
) -> LuaResult<Lua> {
    let libs = StdLib::COROUTINE
        | StdLib::TABLE
        | StdLib::STRING
        | StdLib::UTF8
        | StdLib::MATH
        | StdLib::PACKAGE;
    let lua = Lua::new_with(libs, LuaOptions::default())?;
    let globals = lua.globals();

    // Strip all unsafe globals defensively.
    for forbidden in ["io", "os", "debug", "dofile", "loadfile"] {
        globals.raw_set(forbidden, Value::Nil)?;
    }
    // Strip `string.dump`: binary bytecode is forbidden inside the sandbox.
    if let Ok(string_tbl) = globals.get::<Table>("string") {
        string_tbl.raw_set("dump", Value::Nil)?;
    }

    crate::crash_locals::install(&lua, quota)?;
    install_readable_error(&lua, quota)?;

    // Install deterministic per-mod seeded `math.random` / `math.randomseed` (`F-77`).
    install_seeded_math_random(&lua, session_seed, mod_id)?;

    // Sanitize `package` table and enforce mod-directory-scoped `require`.
    if let Ok(package) = globals.get::<Table>("package") {
        package.raw_set("loadlib", Value::Nil)?;
        package.raw_set("path", "")?;
        package.raw_set("cpath", "")?;
        // `searchpath` probes arbitrary filesystem paths from C; mods resolve modules
        // only through the scoped searchers below.
        package.raw_set("searchpath", Value::Nil)?;

        if let Ok(loaded) = package.get::<Table>("loaded") {
            for forbidden in ["io", "os", "debug"] {
                loaded.raw_set(forbidden, Value::Nil)?;
            }
        }

        let preload_searcher = lua.create_function(|lua_ref, name: String| {
            let pkg: Table = lua_ref.globals().get("package")?;
            let preload: Table = pkg.get("preload")?;
            let entry: Value = preload.get(name.as_str())?;
            if entry != Value::Nil {
                Ok(MultiValue::from_vec(vec![entry]))
            } else {
                Ok(MultiValue::from_vec(vec![Value::String(
                    lua_ref.create_string(format!("\n\tno field package.preload['{name}']"))?,
                )]))
            }
        })?;

        let canon_scripts_root: Option<PathBuf> =
            scripts_root.and_then(|p| std::fs::canonicalize(p).ok());
        let mod_owned = mod_id.to_owned();
        let file_searcher = lua.create_function(move |lua_ref, module_name: String| {
            use std::io::Read as _;
            /// Upper bound for a single required Lua module file (4 MiB).
            const MAX_LUA_MODULE_BYTES: u64 = 4 * 1024 * 1024;

            let Some(ref root) = canon_scripts_root else {
                return Ok(MultiValue::from_vec(vec![Value::String(
                    lua_ref.create_string(format!(
                        "\n\tmod '{mod_owned}' has no scripts/ directory for '{module_name}'"
                    ))?,
                )]));
            };

            let Some(rel_subpath) = sanitize_lua_module_name(&module_name) else {
                return Err(LuaError::RuntimeError(format!(
                    "module '{module_name}' rejected: path traversal or unsafe characters are forbidden in mod '{mod_owned}'"
                )));
            };

            let candidate = root.join(&rel_subpath);
            let Ok(canon_file) = std::fs::canonicalize(&candidate) else {
                return Ok(MultiValue::from_vec(vec![Value::String(
                    lua_ref.create_string(format!(
                        "\n\tno file 'scripts/{}' in mod '{mod_owned}'",
                        rel_subpath.to_string_lossy().replace('\\', "/")
                    ))?,
                )]));
            };
            if !canon_file.starts_with(root) {
                return Err(LuaError::RuntimeError(format!(
                    "module '{module_name}' escapes scripts/ root of mod '{mod_owned}'"
                )));
            }
            let file = std::fs::File::open(&canon_file).map_err(|e| {
                LuaError::RuntimeError(format!(
                    "failed reading module '{module_name}' in mod '{mod_owned}': {e}"
                ))
            })?;
            let mut raw = Vec::new();
            file.take(MAX_LUA_MODULE_BYTES + 1)
                .read_to_end(&mut raw)
                .map_err(|e| {
                    LuaError::RuntimeError(format!(
                        "failed reading module '{module_name}' in mod '{mod_owned}': {e}"
                    ))
                })?;
            if raw.len() as u64 > MAX_LUA_MODULE_BYTES {
                return Err(LuaError::RuntimeError(format!(
                    "module '{module_name}' in mod '{mod_owned}' exceeds maximum size of {MAX_LUA_MODULE_BYTES} bytes"
                )));
            }
            let src = String::from_utf8(raw).map_err(|e| {
                LuaError::RuntimeError(format!(
                    "module '{module_name}' in mod '{mod_owned}' is not valid UTF-8: {e}"
                ))
            })?;
            let chunk_name = format!(
                "@scripts/{}",
                rel_subpath.to_string_lossy().replace('\\', "/")
            );
            let func = lua_ref
                .load(&src)
                .set_name(&chunk_name)
                .set_mode(ChunkMode::Text)
                .into_function()?;
            Ok(MultiValue::from_vec(vec![
                Value::Function(func),
                Value::String(lua_ref.create_string(&chunk_name)?),
            ]))
        })?;

        let searchers = lua.create_table()?;
        searchers.raw_set(1, preload_searcher)?;
        searchers.raw_set(2, file_searcher)?;
        package.raw_set("searchers", searchers)?;
    }

    // Wrap `load` to strictly forbid precompiled binary Lua bytecode (`\x1bLua` / mode `'b'`).
    let orig_load: Function = globals.get("load")?;
    let safe_load = lua.create_function(
        move |_lua,
              (chunk, chunkname, mode, env): (
            Value,
            Option<String>,
            Option<String>,
            Option<Table>,
        )| {
            if let Some(ref m) = mode {
                if m.contains('b') {
                    return Err(LuaError::RuntimeError(
                        "binary Lua bytecode loading is forbidden inside fablex sandbox".to_owned(),
                    ));
                }
            }
            if let Value::String(ref s) = chunk {
                if s.as_bytes().starts_with(b"\x1bLua") {
                    return Err(LuaError::RuntimeError(
                        "binary Lua bytecode chunks are forbidden inside fablex sandbox".to_owned(),
                    ));
                }
            }
            let safe_mode = "t";
            let mut args = MultiValue::new();
            args.push_back(chunk);
            args.push_back(match chunkname {
                Some(n) => Value::String(_lua.create_string(&n)?),
                None => Value::Nil,
            });
            args.push_back(Value::String(_lua.create_string(safe_mode)?));
            if let Some(e) = env {
                args.push_back(Value::Table(e));
            }
            orig_load.call::<MultiValue>(args)
        },
    )?;
    globals.raw_set("load", safe_load)?;

    // Wrap `pcall` & `xpcall` so `FX-E402` quotas propagate through protected calls.
    let orig_pcall: Function = globals.get("pcall")?;
    let q_pcall = Arc::clone(quota);
    globals.raw_set(
        "pcall",
        lua.create_function(move |lua_ref, args: MultiValue| {
            let res = orig_pcall.call::<MultiValue>(args);
            check_quota_after_protected(lua_ref, &q_pcall)?;
            res
        })?,
    )?;

    let orig_xpcall: Function = globals.get("xpcall")?;
    let q_xpcall = Arc::clone(quota);
    let limit_handler = handler_limiter(&lua, quota)?;
    globals.raw_set(
        "xpcall",
        lua.create_function(move |lua_ref, mut args: MultiValue| {
            if let Some(handler @ Value::Function(_)) = args.get_mut(1) {
                *handler = limit_handler.call(&*handler)?;
            }
            let res = orig_xpcall.call::<MultiValue>(args);
            check_quota_after_protected(lua_ref, &q_xpcall)?;
            res
        })?,
    )?;

    // Wrap `coroutine.create` and `coroutine.wrap` so child coroutines inherit the quota hook.
    if let Ok(coroutine) = globals.get::<Table>("coroutine") {
        let orig_create: Function = coroutine.get("create")?;
        let orig_resume: Function = coroutine.get("resume")?;
        let q_create = Arc::clone(quota);
        let create_fn = lua.create_function(move |_lua, f: Function| {
            let thread: Thread = orig_create.call(f)?;
            install_thread_quota_hook_on_thread(&thread, &q_create)?;
            Ok(thread)
        })?;
        coroutine.raw_set("create", create_fn.clone())?;

        let q_resume = Arc::clone(quota);
        let resume_fn = lua.create_function(move |lua_ref, args: MultiValue| {
            q_resume.before_resume()?;
            let res = orig_resume.call::<MultiValue>(args);
            check_quota_after_protected(lua_ref, &q_resume)?;
            res
        })?;
        coroutine.raw_set("resume", resume_fn.clone())?;

        let wrap_fn = lua.create_function(move |lua_ref, f: Function| {
            let thread: Thread = create_fn.call(f)?;
            let resume_copy = resume_fn.clone();
            lua_ref.create_function(move |_l, args: Variadic<Value>| {
                let mut call_args = MultiValue::with_capacity(args.len() + 1);
                call_args.push_back(Value::Thread(thread.clone()));
                for v in args {
                    call_args.push_back(v);
                }
                let out: MultiValue = resume_copy.call(call_args)?;
                let mut it = out.into_iter();
                let ok = matches!(it.next(), Some(Value::Boolean(true)));
                if ok {
                    Ok(MultiValue::from_iter(it))
                } else {
                    let msg = match it.next() {
                        Some(Value::String(s))
                            if s.as_bytes() == crate::crash_locals::OUT_OF_MEMORY =>
                        {
                            return Err(LuaError::MemoryError(s.to_string_lossy()));
                        }
                        Some(Value::String(s)) => s.to_string_lossy(),
                        Some(other) => format!("{other:?}"),
                        None => "coroutine error".to_owned(),
                    };
                    Err(LuaError::RuntimeError(msg))
                }
            })
        })?;
        coroutine.raw_set("wrap", wrap_fn)?;
    }

    // The VM hook cannot interrupt C functions, so pattern matching runs on a budgeted
    // port that charges matcher steps to the same instruction quota.
    crate::string_guard::install_budgeted_string_functions(&lua, quota)?;
    crate::library_guard::install_budgeted_library_functions(&lua, quota)?;

    install_thread_quota_hook_on_lua(&lua, quota)?;
    Ok(lua)
}

/// Returns a Lua function that makes an `xpcall` handler safe to run. Lua calls the handler
/// from inside the hook that stopped the mod, where no hook can stop the handler itself, so
/// it must not run once a limit is hit.
fn handler_limiter(lua: &Lua, quota: &Arc<QuotaState>) -> LuaResult<Function> {
    let quota = Arc::clone(quota);
    let stopped = lua.create_function(move |_, ()| {
        Ok(quota.is_tripped() || quota.tripped_slow_run.load(Ordering::Acquire))
    })?;
    lua.load(
        "local stopped = ...
        return function(handler)
            return function(...)
                if stopped() then return ... end
                return handler(...)
            end
        end",
    )
    .set_name("=fablex")
    .call(stopped)
}

fn check_quota_after_protected(lua_ref: &Lua, quota: &QuotaState) -> LuaResult<()> {
    let mem_cap = quota.memory_limit();
    if quota.tripped_memory.load(Ordering::Acquire) {
        return Err(LuaError::MemoryError(format!(
            "{QUOTA_SENTINEL}: memory limit ({mem_cap} bytes) exceeded"
        )));
    }
    if quota.tripped_slow_run.load(Ordering::Acquire) {
        return Err(quota.slow_run_error());
    }
    if quota.tripped_instructions.load(Ordering::Acquire)
        || quota.tripped_tick.load(Ordering::Acquire)
    {
        return Err(quota.instruction_error(""));
    }
    if lua_ref.used_memory() > mem_cap {
        quota.trip_memory();
        return Err(LuaError::MemoryError(format!(
            "{QUOTA_SENTINEL}: memory limit ({mem_cap} bytes) exceeded"
        )));
    }
    Ok(())
}

/// Applies the configured `max_memory_bytes` limit after host bindings are installed.
pub(crate) fn activate_memory_limit(lua: &Lua, quota: &QuotaState) -> LuaResult<()> {
    let _ = lua.gc_collect();
    let baseline = lua.used_memory();
    let effective = quota.max_memory_bytes.max(baseline.saturating_add(4096));
    quota
        .effective_memory_bytes
        .store(effective, Ordering::Release);
    let _ = lua.set_memory_limit(effective)?;
    Ok(())
}

/// Sanitizes Lua `require("sub.mod")` module paths to relative `.lua` paths inside
/// `scripts/`, blocking `..`, leading `/`, backslashes, drive colons, empty parts,
/// and Windows reserved device names (`con`, `prn`, `aux`, `nul`, `com1-9`, `lpt1-9`).
fn sanitize_lua_module_name(name: &str) -> Option<PathBuf> {
    if name.is_empty()
        || name.contains('\0')
        || name.contains('\\')
        || name.contains(':')
        || name.starts_with('/')
        || name.starts_with('.')
        || name.ends_with('.')
    {
        return None;
    }
    let trimmed = name.strip_suffix(".lua").unwrap_or(name);
    let mut path = PathBuf::new();
    let mut parts = Vec::new();
    for seg in trimmed.split(['.', '/']) {
        if seg.is_empty() || seg == "." || seg == ".." {
            return None;
        }
        let stem = seg.split('.').next().unwrap_or(seg).to_ascii_lowercase();
        if matches!(
            stem.as_str(),
            "con"
                | "prn"
                | "aux"
                | "nul"
                | "com1"
                | "com2"
                | "com3"
                | "com4"
                | "com5"
                | "com6"
                | "com7"
                | "com8"
                | "com9"
                | "lpt1"
                | "lpt2"
                | "lpt3"
                | "lpt4"
                | "lpt5"
                | "lpt6"
                | "lpt7"
                | "lpt8"
                | "lpt9"
        ) {
            return None;
        }
        parts.push(seg);
    }
    if parts.is_empty() {
        return None;
    }
    for (i, part) in parts.iter().enumerate() {
        if i + 1 == parts.len() {
            path.push(format!("{part}.lua"));
        } else {
            path.push(part);
        }
    }
    Some(path)
}

/// Result classification for executing Lua code or callbacks inside a mod VM.
pub(crate) enum LuaExecOutcome {
    Quarantine { diagnostic: Diagnostic },
}

/// Lets an uncaught `error({ code = 3 })` show the table instead of its address, which is all
/// that Lua puts in the message. The script still gets its own table back from `pcall`.
fn install_readable_error(lua: &Lua, quota: &Arc<QuotaState>) -> LuaResult<()> {
    let quota = Arc::clone(quota);
    let note = lua.create_function(move |_, (address, value): (String, Value)| {
        let text = crate::describe::describe(&value);
        *quota
            .last_error_table
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some((address, text));
        Ok(())
    })?;
    let globals = lua.globals();
    let raw: Function = globals.raw_get("error")?;
    let tostring: Function = globals.raw_get("tostring")?;
    let readable: Function = lua
        .load(
            "local raw, note, tostring, type = ...\n\
             return function(message, level)\n\
               if type(message) == 'table' then note(tostring(message), message) end\n\
               if level == nil then level = 1 end\n\
               if type(level) == 'number' and level > 0 then level = level + 1 end\n\
               return raw(message, level)\n\
             end",
        )
        .set_name(ERROR_WRAPPER_CHUNK)
        .call((raw, note, tostring, globals.raw_get::<Function>("type")?))?;
    globals.raw_set("error", readable)
}

const ERROR_WRAPPER_CHUNK: &str = "=fablex.error";

/// `text` of a Lua error, with the contents of an error table in place of its address and
/// without the traceback lines of [`install_readable_error`].
pub(crate) fn readable_error(quota: &QuotaState, text: &str) -> String {
    let mut out = Vec::new();
    for line in text.split('\n') {
        if line.trim_start().starts_with("fablex.error:") {
            // The wrapper itself, right below the real `error` it called.
            out.pop();
            out.push("\t[C]: in function 'error'");
        } else {
            out.push(line);
        }
    }
    let text = out.join("\n");
    let noted = quota
        .last_error_table
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    match &*noted {
        Some((address, contents)) => text.replace(address.as_str(), contents),
        None => text,
    }
}

/// Whether Lua ran out of memory. Inside a host function `mlua` wraps that error in another.
fn is_out_of_memory(err: &LuaError) -> bool {
    match err {
        LuaError::MemoryError(_) => true,
        LuaError::CallbackError { cause, .. }
        | LuaError::BadArgument { cause, .. }
        | LuaError::WithContext { cause, .. } => is_out_of_memory(cause),
        _ => false,
    }
}

/// Converts any [`mlua::Error`] + active [`QuotaState`] into a quarantined structured
/// `FX-E401` (syntax/runtime error with traceback) or `FX-E402` (quota/OOM) diagnostic.
pub(crate) fn classify_lua_error(
    mod_id: &str,
    location: Option<&str>,
    quota: &QuotaState,
    err: &LuaError,
) -> LuaExecOutcome {
    let msg = readable_error(quota, &format!("{err}"));
    let out_of_memory = quota.tripped_memory.load(Ordering::Acquire) || is_out_of_memory(err);
    if quota.is_tripped() || msg.contains(QUOTA_SENTINEL) || out_of_memory {
        let (kind_label, detail, fix) = if out_of_memory {
            (
                "memory limit",
                format!(
                    "Mod '{mod_id}' exceeded its Lua 5.4 memory quota ({} bytes) and was quarantined.",
                    quota.max_memory_bytes
                ),
                format!(
                    "Reduce retained allocations or increase `lua_limits.max_memory_bytes` in '{mod_id}/manifest.json'."
                ),
            )
        } else if quota.tripped_slow_run.load(Ordering::Acquire) {
            (
                "time limit",
                format!(
                    "Mod '{mod_id}' ran for more than {} ms in one call and was quarantined.",
                    quota.max_run_ms
                ),
                format!(
                    "Move slow work out of the top-level script, or increase `lua_limits.max_run_ms` in '{mod_id}/manifest.json'."
                ),
            )
        } else {
            (
                "instruction budget",
                format!(
                    "Mod '{mod_id}' exceeded its Lua 5.4 per-call instruction quota ({} instructions) and was quarantined.",
                    quota.max_instructions
                ),
                format!(
                    "Eliminate runaway loops or spread work across `on_tick` frames (or increase `lua_limits.max_instructions_per_call` in '{mod_id}/manifest.json')."
                ),
            )
        };

        let mut diag = Diagnostic::new(
            ErrorCode::FxE402,
            Severity::Error,
            format!("Lua mod '{mod_id}' exceeded {kind_label} and was quarantined"),
            vec![mod_id.to_owned()],
            detail,
            fix,
        );
        if let Some(loc) = location {
            diag = diag.with_location(loc);
        }
        return LuaExecOutcome::Quarantine { diagnostic: diag };
    }

    let locals = readable_error(quota, &quota.locals_block(&err.to_string()));
    let (what, why) = match err {
        LuaError::CallbackError { traceback, cause } => (
            readable_error(
                quota,
                &format!("Lua runtime error in mod '{mod_id}': {cause}"),
            ),
            format!(
                "The call was stopped.\n{locals}{}",
                readable_error(quota, traceback)
            ),
        ),
        LuaError::SyntaxError { message, .. } => (
            format!("Lua syntax error in mod '{mod_id}'"),
            format!("Lua 5.4 syntax error in mod '{mod_id}': {message}"),
        ),
        // `mlua` puts the traceback at the end of the message.
        _ => match msg.split_once("\nstack traceback:") {
            Some((cause, trace)) => (
                format!("Lua runtime error in mod '{mod_id}': {cause}"),
                format!("The call was stopped.\n{locals}stack traceback:{trace}"),
            ),
            None => (
                format!("Lua runtime error in mod '{mod_id}': {msg}"),
                "The call was stopped.".to_owned(),
            ),
        },
    };

    let mut diag = Diagnostic::new(
        ErrorCode::FxE401,
        Severity::Error,
        what,
        vec![mod_id.to_owned()],
        why,
        format!("Inspect the Lua traceback in mod '{mod_id}' and fix the failing script."),
    );
    if let Some(loc) = location {
        diag = diag.with_location(loc);
    }
    LuaExecOutcome::Quarantine { diagnostic: diag }
}

/// Converts a Lua [`Value`] into a strictly serializable [`JsonValue`], rejecting
/// functions, userdata, threads, NaN/Inf floats, and cyclic/too-deep tables.
pub(crate) fn lua_to_json(val: &Value) -> LuaResult<JsonValue> {
    JsonWalk::new(false).run(val)
}

/// [`lua_to_json`] for a value that Lua reads back with [`exact_json_to_lua`]: saves, events
/// and calls between mods. Number keys stay numbers and text keys stay text.
///
/// JSON has only text keys, so the number `42` is written as `"42"`. Text that would look like
/// a number gets a leading `'` instead, as in a spreadsheet: `"42"` is written as `"'42"`.
pub(crate) fn lua_to_exact_json(val: &Value) -> LuaResult<JsonValue> {
    JsonWalk::new(true).run(val)
}

/// The number that a key written by [`lua_to_exact_json`] stands for.
fn number_key(key: &str) -> Option<i64> {
    key.parse::<i64>().ok().filter(|i| i.to_string() == key)
}

/// Whether `key` is a number behind any count of `'`, so one more has to be added or removed.
fn looks_like_number_key(key: &str) -> bool {
    number_key(key.trim_start_matches('\'')).is_some()
}

/// Largest value that can leave a VM, by the approximate size of its JSON form in memory. A
/// table that refers to one other table many times is small in Lua but counts every time here.
const MAX_PAYLOAD_BYTES: usize = 64 * 1024 * 1024;
/// Approximate size of one value without its text.
const PAYLOAD_VALUE_BYTES: usize = 64;

struct JsonWalk {
    /// The tables around the current value, to notice cycles.
    active_ptrs: BTreeSet<usize>,
    room: usize,
    /// See [`lua_to_exact_json`].
    exact_keys: bool,
}

impl JsonWalk {
    fn new(exact_keys: bool) -> Self {
        Self {
            active_ptrs: BTreeSet::new(),
            room: MAX_PAYLOAD_BYTES,
            exact_keys,
        }
    }

    fn run(mut self, val: &Value) -> LuaResult<JsonValue> {
        lua_to_json_inner(val, 0, &mut self)
    }

    fn take(&mut self, bytes: usize) -> LuaResult<()> {
        self.room = self.room.checked_sub(bytes).ok_or_else(|| {
            LuaError::RuntimeError(format!(
                "Lua payload is larger than {} MiB. A table that is used in several places counts each time.",
                MAX_PAYLOAD_BYTES >> 20
            ))
        })?;
        Ok(())
    }
}

fn lua_to_json_inner(val: &Value, depth: usize, walk: &mut JsonWalk) -> LuaResult<JsonValue> {
    const MAX_VALUE_DEPTH: usize = 32;
    if depth > MAX_VALUE_DEPTH {
        return Err(LuaError::RuntimeError(
            "Lua payload nesting exceeded maximum depth (32)".to_owned(),
        ));
    }

    let text = match val {
        Value::String(s) => s.as_bytes().len(),
        _ => 0,
    };
    walk.take(PAYLOAD_VALUE_BYTES + text)?;

    match val {
        Value::Nil => Ok(JsonValue::Null),
        Value::Boolean(b) => Ok(JsonValue::Bool(*b)),
        Value::Integer(i) => Ok(JsonValue::Number(JsonNumber::from(*i))),
        Value::Number(n) => JsonNumber::from_f64(*n)
            .map(JsonValue::Number)
            .ok_or_else(|| {
                LuaError::RuntimeError("non-finite Lua float cannot be serialized".to_owned())
            }),
        Value::String(s) => Ok(JsonValue::String(s.to_string_lossy())),
        Value::Table(tbl) => {
            let ptr = tbl.to_pointer() as usize;
            if !walk.active_ptrs.insert(ptr) {
                return Err(LuaError::RuntimeError(
                    "cyclic Lua table reference cannot cross VM boundary".to_owned(),
                ));
            }
            let res = convert_lua_table(tbl, depth, walk);
            walk.active_ptrs.remove(&ptr);
            res
        }
        Value::Function(_) => Err(LuaError::RuntimeError(
            "Lua function closures cannot be serialized across VM or co-save boundaries".to_owned(),
        )),
        Value::Thread(_) => Err(LuaError::RuntimeError(
            "Lua coroutines/threads cannot be serialized across boundaries".to_owned(),
        )),
        Value::UserData(_) | Value::LightUserData(_) => Err(LuaError::RuntimeError(
            "Lua userdata cannot be serialized across boundaries".to_owned(),
        )),
        other => Err(LuaError::RuntimeError(format!(
            "unsupported Lua value type '{}' for serialization",
            other.type_name()
        ))),
    }
}

fn convert_lua_table(tbl: &Table, depth: usize, walk: &mut JsonWalk) -> LuaResult<JsonValue> {
    let mut raw_pairs: Vec<(Value, Value)> = Vec::new();
    for pair in tbl.clone().pairs::<Value, Value>() {
        raw_pairs.push(pair?);
    }

    if raw_pairs.is_empty() {
        return Ok(JsonValue::Object(JsonMap::new()));
    }

    // `len` different keys that all are integers in 1..=len make an array.
    let len = raw_pairs.len();
    let is_array = raw_pairs
        .iter()
        .all(|(k, _)| matches!(k, Value::Integer(i) if *i >= 1 && *i as usize <= len));
    if is_array {
        let mut items = vec![JsonValue::Null; len];
        for (k, v) in &raw_pairs {
            if let Value::Integer(i) = k {
                items[*i as usize - 1] = lua_to_json_inner(v, depth + 1, walk)?;
            }
        }
        return Ok(JsonValue::Array(items));
    }

    let mut obj = JsonMap::new();
    for (k, v) in raw_pairs {
        let key_str = match k {
            Value::String(s) => {
                let text = s.to_string_lossy();
                if walk.exact_keys && looks_like_number_key(&text) {
                    format!("'{text}")
                } else {
                    text
                }
            }
            Value::Integer(i) => i.to_string(),
            other => {
                return Err(LuaError::RuntimeError(format!(
                    "table key of type '{}' cannot be serialized to JSON",
                    other.type_name()
                )))
            }
        };
        let converted = lua_to_json_inner(&v, depth + 1, walk)?;
        obj.insert(key_str, converted);
    }
    Ok(JsonValue::Object(obj))
}

/// Converts a [`JsonValue`] into a fresh Lua [`Value`] owned solely by `lua`.
pub(crate) fn json_to_lua(lua: &Lua, val: &JsonValue) -> LuaResult<Value> {
    json_to_lua_inner(lua, val, false)
}

/// Reads back what [`lua_to_exact_json`] wrote.
pub(crate) fn exact_json_to_lua(lua: &Lua, val: &JsonValue) -> LuaResult<Value> {
    json_to_lua_inner(lua, val, true)
}

fn json_to_lua_inner(lua: &Lua, val: &JsonValue, exact_keys: bool) -> LuaResult<Value> {
    match val {
        JsonValue::Null => Ok(Value::Nil),
        JsonValue::Bool(b) => Ok(Value::Boolean(*b)),
        JsonValue::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(Value::Integer(i))
            } else if let Some(u) = n.as_u64() {
                if let Ok(i) = i64::try_from(u) {
                    Ok(Value::Integer(i))
                } else {
                    Ok(Value::Number(u as f64))
                }
            } else if let Some(f) = n.as_f64() {
                Ok(Value::Number(f))
            } else {
                Ok(Value::Nil)
            }
        }
        JsonValue::String(s) => Ok(Value::String(lua.create_string(s)?)),
        JsonValue::Array(arr) => {
            let tbl = lua.create_table_with_capacity(arr.len(), 0)?;
            for (i, item) in arr.iter().enumerate() {
                tbl.raw_set(i + 1, json_to_lua_inner(lua, item, exact_keys)?)?;
            }
            Ok(Value::Table(tbl))
        }
        JsonValue::Object(obj) => {
            let tbl = lua.create_table_with_capacity(0, obj.len())?;
            for (k, v) in obj {
                let value = json_to_lua_inner(lua, v, exact_keys)?;
                match number_key(k).filter(|_| exact_keys) {
                    Some(number) => tbl.raw_set(number, value)?,
                    None if exact_keys && looks_like_number_key(k) => {
                        tbl.raw_set(&k[1..], value)?
                    }
                    None => tbl.raw_set(k.as_str(), value)?,
                }
            }
            Ok(Value::Table(tbl))
        }
    }
}

/// Compare hook cadence using real Lua threads, including creation and resume.
/// Run with --release --lib measure_coroutine_quota_hooks -- --ignored --nocapture.
#[test]
#[ignore = "release timing experiment, not a correctness threshold"]
fn measure_coroutine_quota_hooks() {
    let lua = Lua::new();
    let work = lua
        .load("return function(n) local x=0 for i=1,n do x=x+i end return x end")
        .eval::<Function>()
        .unwrap();
    for (tasks, iterations) in [(1, 45_000), (64, 100)] {
        for step in [500, 64, 32, 16] {
            let quota = Arc::new(QuotaState::new(&LuaLimits::default()));
            let mut samples = Vec::new();
            for _ in 0..101 {
                let start = Instant::now();
                with_frame_mode(|| {
                    for _ in 0..tasks {
                        let _guard = quota.enter_call();
                        let thread = lua.create_thread(work.clone()).unwrap();
                        let q = Arc::clone(&quota);
                        thread
                            .set_hook(
                                HookTriggers::new().every_nth_instruction(step),
                                move |lua, _| quota_hook_tick(lua, &q, step),
                            )
                            .unwrap();
                        // Model the previous 500-step hook without a tail reservation.
                        if step != 500 {
                            assert!(quota.charge(u64::from(step - 1)));
                        }
                        assert_eq!(
                            thread.resume::<i64>(iterations).unwrap(),
                            iterations * (iterations + 1) / 2
                        );
                    }
                });
                samples.push(start.elapsed());
            }
            samples.sort_unstable();
            eprintln!("{tasks} task(s) x {iterations} additions, hook every {step}: median {:?}, p95 {:?}", samples[50], samples[95]);
        }
    }
}

#[cfg(test)]
mod hardening_tests {
    use super::*;

    #[test]
    fn string_dump_is_stripped_from_sandbox() {
        let quota = Arc::new(QuotaState::new(&LuaLimits::default()));
        let lua =
            create_sandboxed_lua("test_mod", None, &quota, DEFAULT_SESSION_SEED).expect("sandbox");
        let dump_val: Value = lua.load("return string.dump").eval().expect("eval");
        assert!(matches!(dump_val, Value::Nil), "string.dump must be nil");
    }

    #[test]
    fn sanitize_lua_module_name_rejects_windows_reserved_device_names() {
        assert!(sanitize_lua_module_name("helpers.math").is_some());
        for bad in [
            "con", "nul", "prn", "aux", "com1", "lpt9", "sub.nul", "CON.foo",
        ] {
            assert!(
                sanitize_lua_module_name(bad).is_none(),
                "expected '{bad}' to be rejected"
            );
        }
    }

    #[test]
    fn require_rejects_oversized_lua_module() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let scripts = tmp.path().join("scripts");
        std::fs::create_dir_all(&scripts).unwrap();
        let big = format!("return \"{}\"", "a".repeat(4 * 1024 * 1024 + 64));
        std::fs::write(scripts.join("huge.lua"), big).unwrap();

        let quota = Arc::new(QuotaState::new(&LuaLimits::default()));
        let lua = create_sandboxed_lua("test_mod", Some(&scripts), &quota, DEFAULT_SESSION_SEED)
            .expect("sandbox");
        let err = lua
            .load("return require('huge')")
            .eval::<Value>()
            .expect_err("oversized module must fail require");
        assert!(
            err.to_string().contains("exceeds maximum size"),
            "expected size limit error, got: {err}"
        );
    }

    #[test]
    fn pcall_does_not_swallow_tripped_slow_run_quota() {
        let quota = Arc::new(QuotaState::new(&LuaLimits::default()));
        let lua =
            create_sandboxed_lua("test_mod", None, &quota, DEFAULT_SESSION_SEED).expect("sandbox");
        quota.tripped_slow_run.store(true, Ordering::Release);
        let res = lua
            .load("return pcall(function() return 1 end)")
            .eval::<(bool, Value)>();
        let err = res.expect_err("pcall must re-raise tripped_slow_run");
        assert!(
            err.to_string().contains(QUOTA_SENTINEL) && err.to_string().contains("run time limit"),
            "expected slow-run quota error, got: {err}"
        );
    }
}

#[test]
fn exact_json_keeps_every_table_key() {
    let lua = Lua::new();
    let table: Value = lua
        .load(
            r#"return { [42] = 1, ["42"] = 2, ["'42"] = 3, ["''-7"] = 4, [-7] = 5, ["007"] = 6,
                        ["'"] = 7, ["'x"] = 8, [math.mininteger] = 9,
                        list = { "a", "b" }, gap = { [1] = "a", [3] = "c" } }"#,
        )
        .eval()
        .unwrap();
    let json = lua_to_exact_json(&table).unwrap();
    // What other programs read: only text that looks like a number is marked.
    assert_eq!(json["42"], 1);
    assert_eq!(json["'42"], 2);
    assert_eq!(json["007"], 6);
    assert_eq!(json["'x"], 8);
    let back = exact_json_to_lua(&lua, &json).unwrap();
    assert_eq!(crate::describe::first_difference(&back, &table), None);
    assert_eq!(
        lua_to_json(&lua.load("return {[42]=1}").eval().unwrap()).unwrap()["42"],
        1
    );
}
