//! Tier 3 native test plugin for the in-game self-test (`fablex_selftest_native`).
//!
//! Reports on the `fablex.selftest.result` event topic, like the Lua test mod:
//!
//! * `native.handshake`: the host API passed ABI and size checks.
//! * `native.build_info`: `get_build_info` returns JSON.
//! * `native.resolve_unknown`: an ID no table defines is refused with `ErrNotFound`.
//! * `native.resolve_id`: the local stand-in ID resolves.
//! * `native.hook_roundtrip`: `hook_install` patches real game code and `hook_remove`
//!   restores the original bytes. The stand-in ID is the EXE's entry point, which
//!   never runs again once the game is up, so the detour is never called.
//! * `native.hook_outside_exe_refused`: hooking an address outside the game EXE fails.
//! * `native.tick`: `on_tick` fires.
//! * `native.input`: the plugin reads input, keeps the keyboard from the game for a moment
//!   and gives it back (skipped with the overlay off).
//! * `native.own_lua`: reported by the mod's Lua script, which calls [`INTERFACE`] here.
//! * `canary.native`: always FAIL.
//!
//! With `fault_on_tick = true` in `_config/fablex_selftest_native.toml` it raises an
//! access violation on its 30th tick instead, for the crash-dump launch. With
//! `watch_right_button = true` F7 takes the mouse from the game and gives it back, and each
//! change of the right button is logged, for a question of the overlay check.

#![allow(unsafe_code)]

use core::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;

use fablex_abi::{
    FablexHostApi, FablexInputState, FablexLogLevel, FablexPluginVTable, FablexStatus, FablexStr,
    FABLEX_ABI_MAJOR, FABLEX_ABI_MINOR, FABLEX_INPUT_KEYBOARD, FABLEX_INPUT_MOUSE,
    FABLEX_MOUSE_RIGHT,
};

/// Mod ID of this plugin (matches its folder and manifest).
pub const MOD_ID: &str = "fablex_selftest_native";
/// Topic results are reported on.
pub const RESULT_TOPIC: &str = "fablex.selftest.result";
/// Stand-in ID written by the orchestrator into the local ID table.
pub const STANDIN_ID: &str = "selftest.entry_by_offset";
/// Tick on which the crash launch faults.
pub const FAULT_TICK: u32 = 30;

struct HostCopy(FablexHostApi);
// SAFETY: The host API is a table of thread-safe host functions plus an opaque context
// pointer the host keeps alive while the plugin is loaded.
unsafe impl Send for HostCopy {}

static HOST: Mutex<Option<HostCopy>> = Mutex::new(None);
static TICKS: AtomicU32 = AtomicU32::new(0);
static FAULT_ON_TICK: AtomicBool = AtomicBool::new(false);
static WATCH_RIGHT_BUTTON: AtomicBool = AtomicBool::new(false);

/// Interface that the mod's own Lua script calls, as `fablex_selftest_native/math`.
pub const INTERFACE: &str = "math";

/// `twice(n)`: the only method of [`INTERFACE`].
unsafe extern "C" fn interface_call(
    _ctx: *mut c_void,
    method: FablexStr,
    args_json: FablexStr,
    out_buf: *mut u8,
    buf_cap: usize,
    out_len: *mut usize,
) -> FablexStatus {
    // SAFETY: The host passes strings that live for the call.
    let (method, args) = unsafe { (method.as_str(), args_json.as_str()) };
    if method != Ok("twice") {
        return FablexStatus::ErrNotFound;
    }
    let Some(n) = args.ok().and_then(|a| a.trim().parse::<i32>().ok()) else {
        return FablexStatus::ErrInvalidArg;
    };
    let answer = (i64::from(n) * 2).to_string();
    if out_len.is_null() {
        return FablexStatus::ErrInvalidArg;
    }
    // SAFETY: `out_len` is writable, and `out_buf` holds `buf_cap` bytes.
    unsafe {
        *out_len = answer.len();
        if out_buf.is_null() || buf_cap < answer.len() {
            return FablexStatus::ErrBufferTooSmall;
        }
        core::ptr::copy_nonoverlapping(answer.as_ptr(), out_buf, answer.len());
    }
    FablexStatus::Ok
}

fn host() -> Option<FablexHostApi> {
    HOST.lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|h| h.0)
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

fn report(h: &FablexHostApi, id: &str, status: &str, detail: &str) {
    let payload = format!(
        r#"{{"id":"{}","status":"{}","detail":"{}"}}"#,
        json_escape(id),
        status,
        json_escape(detail)
    );
    if let Some(emit) = h.emit_event {
        // SAFETY: Strings outlive the call; host_ctx comes from the host.
        let _ = unsafe {
            emit(
                h.host_ctx,
                FablexStr::from_str(MOD_ID),
                FablexStr::from_str(RESULT_TOPIC),
                FablexStr::from_str(&payload),
            )
        };
    }
}

fn log(h: &FablexHostApi, msg: &str) {
    if let Some(log_fn) = h.log {
        // SAFETY: Strings outlive the call.
        let _ = unsafe {
            log_fn(
                h.host_ctx,
                FablexStr::from_str(MOD_ID),
                FablexLogLevel::Info,
                FablexStr::from_str(msg),
            )
        };
    }
}

/// Reads a host buffer with the two-call sizing protocol.
fn read_buf(call: impl Fn(*mut u8, usize, *mut usize) -> FablexStatus) -> Option<String> {
    let mut len = 0usize;
    let mut buf = vec![0u8; 512];
    let mut status = call(buf.as_mut_ptr(), buf.len(), &mut len);
    if status == FablexStatus::ErrBufferTooSmall {
        buf = vec![0u8; len];
        status = call(buf.as_mut_ptr(), buf.len(), &mut len);
    }
    (status == FablexStatus::Ok)
        .then(|| String::from_utf8_lossy(&buf[..len.min(buf.len())]).into_owned())
}

fn resolve(h: &FablexHostApi, id: &str) -> Result<u64, FablexStatus> {
    let Some(f) = h.resolve_id else {
        return Err(FablexStatus::ErrNotFound);
    };
    let mut addr = 0u64;
    // SAFETY: `addr` is a valid out pointer; strings outlive the call.
    let st = unsafe {
        f(
            h.host_ctx,
            FablexStr::from_str(MOD_ID),
            FablexStr::from_str(id),
            &mut addr,
        )
    };
    if st == FablexStatus::Ok {
        Ok(addr)
    } else {
        Err(st)
    }
}

/// Tick on which the input check starts, and the one on which it gives up.
const INPUT_TICKS: (u32, u32) = (15, 600);
/// Where the input check is: `0` to start, `1` waiting for the capture, `2` waiting for the
/// input to be given back, `3` done.
static INPUT_STEP: AtomicU32 = AtomicU32::new(0);

/// One step of the input check, once per tick.
fn input_check(h: &FablexHostApi, tick: u32) {
    const ID: &str = "native.input";
    let step = INPUT_STEP.load(Ordering::Relaxed);
    if tick < INPUT_TICKS.0 || step == 3 {
        return;
    }
    let finish = |status: &str, detail: &str| {
        INPUT_STEP.store(3, Ordering::Relaxed);
        report(h, ID, status, detail);
    };
    let (Some(state), Some(capture)) = (h.input_state, h.input_capture) else {
        return finish("FAIL", "host has no input functions");
    };
    let me = FablexStr::from_str(MOD_ID);
    let mut now = FablexInputState::empty();
    // SAFETY: `now` is writable and says its own size.
    match unsafe { state(h.host_ctx, me, &mut now) } {
        FablexStatus::Ok => {}
        FablexStatus::ErrDomainUnavailable => return finish("SKIP", "the overlay is off"),
        st => return finish("FAIL", &format!("input_state returned {st:?}")),
    }
    let held = now.captured & FABLEX_INPUT_KEYBOARD != 0;
    // SAFETY: The string lives for the call.
    let set = |devices| unsafe { capture(h.host_ctx, me, devices) };
    match step {
        // The console check may have a window open: wait until nothing holds the keyboard.
        0 if !held => match set(FABLEX_INPUT_KEYBOARD) {
            FablexStatus::Ok => INPUT_STEP.store(1, Ordering::Relaxed),
            st => finish("FAIL", &format!("input_capture returned {st:?}")),
        },
        1 if held => {
            let _ = set(0);
            INPUT_STEP.store(2, Ordering::Relaxed);
        }
        2 if !held => finish("PASS", "keyboard captured and given back"),
        _ if tick > INPUT_TICKS.1 => {
            let _ = set(0);
            finish("FAIL", &format!("stuck at step {step}, captured={held}"));
        }
        _ => {}
    }
}

/// Whether F7 and the right button were down on the last tick.
static WATCHED: (AtomicBool, AtomicBool) = (AtomicBool::new(false), AtomicBool::new(false));

/// F7 takes the mouse from the game, so the cursor can leave its window, and gives it back.
/// The self-test script looks for the lines about the right button.
fn watch_right_button(h: &FablexHostApi) {
    const F7: usize = 0x76;
    let (Some(state), Some(capture)) = (h.input_state, h.input_capture) else {
        return;
    };
    let me = FablexStr::from_str(MOD_ID);
    let mut now = FablexInputState::empty();
    // SAFETY: `now` is writable and says its own size.
    if unsafe { state(h.host_ctx, me, &mut now) } != FablexStatus::Ok {
        return;
    }
    let key = now.keys_down[F7 / 64] >> (F7 % 64) & 1 != 0;
    if key && !WATCHED.0.swap(key, Ordering::Relaxed) {
        let take = now.captured & FABLEX_INPUT_MOUSE == 0;
        // SAFETY: The string lives for the call.
        let st = unsafe { capture(h.host_ctx, me, if take { FABLEX_INPUT_MOUSE } else { 0 }) };
        log(h, &format!("self-test mouse taken={take} ({st:?})"));
    }
    WATCHED.0.store(key, Ordering::Relaxed);
    let right = now.buttons_down >> FABLEX_MOUSE_RIGHT & 1 != 0;
    if right != WATCHED.1.swap(right, Ordering::Relaxed) {
        let how = if right { "down" } else { "up" };
        log(h, &format!("self-test right button {how}"));
    }
}

/// Detour for the hook round trip. Never runs: the hooked entry point is not called again.
unsafe extern "C" fn entry_detour() -> i32 {
    0
}

/// A function inside this plugin, used as a target that must be refused.
#[inline(never)]
extern "C" fn plugin_local_target(x: i32) -> i32 {
    x.wrapping_mul(3).wrapping_add(1)
}

fn read_bytes(addr: u64) -> [u8; 8] {
    let mut out = [0u8; 8];
    // SAFETY: `addr` is the start of a function in a loaded executable image (readable).
    unsafe {
        core::ptr::copy_nonoverlapping(addr as *const u8, out.as_mut_ptr(), out.len());
    }
    out
}

fn hook_roundtrip(h: &FablexHostApi, target: u64) -> Result<String, String> {
    let (Some(install), Some(remove)) = (h.hook_install, h.hook_remove) else {
        return Err("host has no hook API".to_owned());
    };
    let before = read_bytes(target);
    let mut original: *const c_void = core::ptr::null();
    let mut handle = 0u64;
    // SAFETY: Out pointers are valid; the detour has the "no args, returns int" shape
    // and is never called.
    let st = unsafe {
        install(
            h.host_ctx,
            FablexStr::from_str(MOD_ID),
            target,
            entry_detour as *const c_void,
            &mut original,
            &mut handle,
        )
    };
    if st != FablexStatus::Ok {
        return Err(format!("hook_install returned {st:?}"));
    }
    let during = read_bytes(target);
    // SAFETY: `handle` came from `hook_install` for this mod.
    let st = unsafe { remove(h.host_ctx, FablexStr::from_str(MOD_ID), handle) };
    let after = read_bytes(target);
    if st != FablexStatus::Ok {
        return Err(format!("hook_remove returned {st:?}"));
    }
    if original.is_null() {
        return Err("no trampoline returned".to_owned());
    }
    if during == before {
        return Err("code bytes unchanged while hooked".to_owned());
    }
    if after != before {
        return Err("original bytes not restored after hook_remove".to_owned());
    }
    Ok("patched while hooked, restored after removal".to_owned())
}

fn run_register_checks(h: &FablexHostApi) {
    let size_ok = h.struct_size as usize >= core::mem::size_of::<FablexHostApi>();
    let abi_ok = h.abi_major == FABLEX_ABI_MAJOR && h.abi_minor == FABLEX_ABI_MINOR;
    report(
        h,
        "native.handshake",
        if size_ok && abi_ok { "PASS" } else { "FAIL" },
        &format!(
            "host ABI {}.{}, struct_size {}",
            h.abi_major, h.abi_minor, h.struct_size
        ),
    );

    match h.get_build_info {
        Some(f) => {
            // SAFETY: Buffers are sized by `read_buf`.
            let got = read_buf(|buf, cap, len| unsafe { f(h.host_ctx, buf, cap, len) });
            match got {
                Some(json) if json.trim_start().starts_with('{') => report(
                    h,
                    "native.build_info",
                    "PASS",
                    &format!("{} bytes of JSON", json.len()),
                ),
                Some(_) => report(h, "native.build_info", "FAIL", "not JSON"),
                None => report(h, "native.build_info", "FAIL", "call failed"),
            }
        }
        None => report(h, "native.build_info", "FAIL", "get_build_info missing"),
    }

    match resolve(h, "selftest.id_that_does_not_exist") {
        Err(FablexStatus::ErrNotFound) => {
            report(h, "native.resolve_unknown", "PASS", "ErrNotFound");
        }
        Err(st) => report(h, "native.resolve_unknown", "FAIL", &format!("{st:?}")),
        Ok(_) => report(h, "native.resolve_unknown", "FAIL", "unknown ID resolved"),
    }

    match resolve(h, STANDIN_ID) {
        Ok(addr) => {
            report(h, "native.resolve_id", "PASS", "stand-in ID resolved");
            match hook_roundtrip(h, addr) {
                Ok(d) => report(h, "native.hook_roundtrip", "PASS", &d),
                Err(e) => report(h, "native.hook_roundtrip", "FAIL", &e),
            }
        }
        Err(st) => {
            let why = format!("stand-in ID did not resolve ({st:?}); no local ID table?");
            report(h, "native.resolve_id", "SKIP", &why);
            report(h, "native.hook_roundtrip", "SKIP", &why);
        }
    }

    match h.hook_install {
        Some(install) => {
            let mut original: *const c_void = core::ptr::null();
            let mut handle = 0u64;
            let target = plugin_local_target as *const () as u64;
            // SAFETY: Out pointers valid; the host must refuse this target.
            let st = unsafe {
                install(
                    h.host_ctx,
                    FablexStr::from_str(MOD_ID),
                    target,
                    entry_detour as *const c_void,
                    &mut original,
                    &mut handle,
                )
            };
            if st == FablexStatus::Ok {
                if let Some(remove) = h.hook_remove {
                    // SAFETY: Undo the unexpected hook.
                    let _ = unsafe { remove(h.host_ctx, FablexStr::from_str(MOD_ID), handle) };
                }
                report(
                    h,
                    "native.hook_outside_exe_refused",
                    "FAIL",
                    "host hooked a plugin address",
                );
            } else {
                report(
                    h,
                    "native.hook_outside_exe_refused",
                    "PASS",
                    &format!("refused with {st:?}"),
                );
            }
        }
        None => report(
            h,
            "native.hook_outside_exe_refused",
            "FAIL",
            "hook_install missing",
        ),
    }

    report(h, "canary.native", "FAIL", "deliberate canary failure");
}

/// Tier 3 C ABI entry point.
///
/// # Safety
///
/// `out_vtable` must be a valid writable pointer to a `FablexPluginVTable`.
#[no_mangle]
pub unsafe extern "C" fn fablex_plugin_entry(
    _host: *const FablexHostApi,
    out_vtable: *mut FablexPluginVTable,
) -> FablexStatus {
    if out_vtable.is_null() {
        return FablexStatus::ErrInvalidArg;
    }
    // SAFETY: Caller guarantees `out_vtable` is valid writable storage.
    unsafe {
        *out_vtable = FablexPluginVTable {
            struct_size: core::mem::size_of::<FablexPluginVTable>() as u32,
            abi_major: FABLEX_ABI_MAJOR,
            abi_minor: FABLEX_ABI_MINOR,
            plugin_ctx: core::ptr::null_mut(),
            mod_id: FablexStr::from_str(MOD_ID),
            on_register: Some(on_register),
            on_world_pre_init: None,
            on_world_ready: None,
            on_tick: Some(on_tick),
            on_unload: Some(on_unload),
        };
    }
    FablexStatus::Ok
}

unsafe extern "C" fn on_register(_ctx: *mut c_void, host: *const FablexHostApi) -> FablexStatus {
    if host.is_null() {
        return FablexStatus::ErrInvalidArg;
    }
    // SAFETY: Host pointer is valid for this call; validate the size before copying.
    let h = unsafe { &*host };
    if (h.struct_size as usize) < core::mem::size_of::<FablexHostApi>() {
        return FablexStatus::ErrAbiMismatch;
    }
    let h = *h;
    *HOST.lock().unwrap_or_else(|e| e.into_inner()) = Some(HostCopy(h));

    if let Some(f) = h.get_config_toml {
        // SAFETY: Buffers are sized by `read_buf`.
        let cfg = read_buf(|buf, cap, len| unsafe {
            f(h.host_ctx, FablexStr::from_str(MOD_ID), buf, cap, len)
        });
        let is_on = |key: &str| {
            cfg.as_deref().is_some_and(|t| {
                t.lines()
                    .map(|l| l.split('#').next().unwrap_or("").replace(' ', ""))
                    .any(|l| l.strip_prefix(key) == Some("=true"))
            })
        };
        FAULT_ON_TICK.store(is_on("fault_on_tick"), Ordering::Relaxed);
        WATCH_RIGHT_BUTTON.store(is_on("watch_right_button"), Ordering::Relaxed);
    }
    if FAULT_ON_TICK.load(Ordering::Relaxed) {
        log(&h, "crash launch: will fault on purpose on tick 30");
    }
    if let Some(provide) = h.provide_interface {
        // SAFETY: Strings live for the call; the handler is a function of this DLL.
        let st = unsafe {
            provide(
                h.host_ctx,
                FablexStr::from_str(MOD_ID),
                FablexStr::from_str(INTERFACE),
                FablexStr::from_str("1.0.0"),
                Some(interface_call),
                core::ptr::null_mut(),
                core::ptr::null(),
            )
        };
        if st != FablexStatus::Ok {
            log(&h, &format!("provide_interface returned {st:?}"));
        }
    }
    run_register_checks(&h);
    FablexStatus::Ok
}

unsafe extern "C" fn on_tick(_ctx: *mut c_void, _dt: f32) -> FablexStatus {
    let n = TICKS.fetch_add(1, Ordering::Relaxed) + 1;
    if n == 10 {
        if let Some(h) = host() {
            report(&h, "native.tick", "PASS", "10 ticks");
        }
    }
    if !FAULT_ON_TICK.load(Ordering::Relaxed) {
        if let Some(h) = host() {
            input_check(&h, n);
            if WATCH_RIGHT_BUTTON.load(Ordering::Relaxed) {
                watch_right_button(&h);
            }
        }
    }
    if n == FAULT_TICK && FAULT_ON_TICK.load(Ordering::Relaxed) {
        fault_now();
    }
    FablexStatus::Ok
}

#[allow(clippy::missing_const_for_fn)]
fn fault_now() {
    #[cfg(all(windows, target_arch = "x86_64"))]
    // SAFETY: Deliberate access violation for the crash-dump launch (address 0x10 is
    // never mapped). Inline asm so debug-mode null checks cannot abort first.
    unsafe {
        core::arch::asm!(
            "mov byte ptr [rax], 0xAA",
            in("rax") 0x10usize,
            options(nostack, preserves_flags),
        );
    }
}

unsafe extern "C" fn on_unload(_ctx: *mut c_void) -> FablexStatus {
    *HOST.lock().unwrap_or_else(|e| e.into_inner()) = None;
    FablexStatus::Ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_populates_vtable() {
        let mut vt = FablexPluginVTable::empty();
        let st = unsafe { fablex_plugin_entry(core::ptr::null(), &mut vt) };
        assert_eq!(st, FablexStatus::Ok);
        assert_eq!(unsafe { vt.mod_id.as_str() }.unwrap(), MOD_ID);
        assert!(vt.on_register.is_some() && vt.on_tick.is_some());
    }

    #[test]
    fn the_interface_doubles_a_number_and_asks_for_room() {
        let call = |method: &str, args: &str, cap: usize| {
            let (mut buf, mut len) = ([0u8; 16], 0usize);
            let (m, a) = (FablexStr::from_str(method), FablexStr::from_str(args));
            let st = unsafe {
                interface_call(core::ptr::null_mut(), m, a, buf.as_mut_ptr(), cap, &mut len)
            };
            (st, String::from_utf8_lossy(&buf[..len]).into_owned())
        };
        assert_eq!(call("twice", "21", 16), (FablexStatus::Ok, "42".to_owned()));
        assert_eq!(call("twice", "21", 1).0, FablexStatus::ErrBufferTooSmall);
        assert_eq!(call("twice", "null", 16).0, FablexStatus::ErrInvalidArg);
        assert_eq!(call("other", "21", 16).0, FablexStatus::ErrNotFound);
    }

    #[test]
    fn json_escape_keeps_payload_valid() {
        assert_eq!(json_escape(r#"a"b\c"#), r#"a\"b\\c"#);
        assert_eq!(plugin_local_target(2), 7);
    }
}
