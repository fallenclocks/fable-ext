//! Game lifecycle hooks: turn three address-library IDs into the runtime's real
//! world-ready, save and load events.
//!
//! Until these IDs exist for a game build, world-ready comes from the
//! `dev.world_ready_after_frames` stand-in and co-saves only move when a tool calls
//! `fablex_notify_game_saved` / `fablex_notify_game_loaded`. On release day the IDs
//! are found with `fablex addrlib find` and added to the ID table; from then on
//! FableExt hooks the functions itself:
//!
//! | ID | Hooked function | Event after it returns |
//! | :-- | :-- | :-- |
//! | [`ID_WORLD_LOADED`] | finishes loading a world (new game or save) | `on_world_ready` |
//! | [`ID_SAVE_GAME`] | writes a save file | co-save written, `on_save` |
//! | [`ID_LOAD_GAME`] | reads a save file | co-save loaded, `on_load` |
//!
//! The detours run on whatever thread the game uses, so they only queue an event;
//! the next frame tick applies it inside the runtime lock (see
//! `runtime::apply_lifecycle_events_locked`). That keeps mod callbacks on the frame
//! thread and avoids re-entering the runtime from inside game code.
//!
//! Save and load need the save file's path. The ID table can say which register
//! argument holds it (`path_arg` on the ID). A function that takes a slot number or an
//! object has no such argument. Then the table's `save_folder` (or `[lifecycle] save_dir`)
//! helps: a save is the newest file in that folder, and a load is the one save file the
//! game reads between the call and the world being ready. If it reads none or several, the
//! load detaches the previous store and pauses new co-save writes until a load identifies
//! the file (`FX-W060`).
//!
//! On Windows x86_64, the detours capture and forward eight integer/pointer arguments (four
//! registers and four stack slots), `xmm0..xmm3` floating-point arguments, and both `rax` and
//! `xmm0` return values through a `RawCallFrame` thunk — so `game.update(World*, float dt)` and
//! float-returning lifecycle targets never lose floating-point registers.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Instant, SystemTime};

use fablex_addrlib::{Addressing as _, PathArg, PathEncoding, SuccessReturn};
use fablex_bridge_api::save_name_matches;

use crate::addressing::AddressingHost;

/// ID of the function that finishes loading a world.
pub const ID_WORLD_LOADED: &str = "game.world_loaded";
/// ID of the function that writes a save file.
pub const ID_SAVE_GAME: &str = "game.save_game";
/// ID of the function that reads a save file.
pub const ID_LOAD_GAME: &str = "game.load_game";
/// Optional ID of the game's simulation update function (`[boot] tick_source = "game_update"`, `#271`).
pub const ID_GAME_UPDATE: &str = "game.update";
/// Owner name the lifecycle hooks are registered under (shown in hook conflicts).
pub const LIFECYCLE_OWNER: &str = "fablex.lifecycle";

/// Longest path read from game memory, in code units.
const MAX_PATH_UNITS: usize = 1024;
/// Events kept when no frame drains the queue (a stalled game should not grow it).
const MAX_QUEUED: usize = 64;

/// Which lifecycle event a hook reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleKind {
    /// A world finished loading.
    WorldLoaded,
    /// The game wrote a save.
    Saved,
    /// The game read a save.
    Loaded,
}

impl LifecycleKind {
    /// The ID this kind is bound to.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::WorldLoaded => ID_WORLD_LOADED,
            Self::Saved => ID_SAVE_GAME,
            Self::Loaded => ID_LOAD_GAME,
        }
    }

    const ALL: [Self; 3] = [Self::WorldLoaded, Self::Saved, Self::Loaded];

    const fn index(self) -> usize {
        match self {
            Self::WorldLoaded => 0,
            Self::Saved => 1,
            Self::Loaded => 2,
        }
    }
}

/// One queued event, applied on the next frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleEvent {
    /// What happened.
    pub kind: LifecycleKind,
    /// Save path read from the hooked call's arguments, when `path_arg` is set.
    pub path: Option<PathBuf>,
}

/// Notice queued when `game.save_game` returns failure according to its `success_return`
/// rule (`#273`). Drained on the frame thread to log one warning without running `on_save`
/// or touching any co-save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedSaveNotice {
    /// Save path read from `path_arg`, when available.
    pub path: Option<PathBuf>,
    /// Raw return value produced by the game's save function.
    pub raw_return: u64,
}

static QUEUE: Mutex<VecDeque<LifecycleEvent>> = Mutex::new(VecDeque::new());
static FAILED_SAVES: Mutex<VecDeque<FailedSaveNotice>> = Mutex::new(VecDeque::new());
/// Trampolines (the original functions), by [`LifecycleKind::index`]. 0 = unbound.
static ORIGINALS: [AtomicUsize; 3] = [const { AtomicUsize::new(0) }; 3];
/// `path_arg` per kind, captured at bind time.
static PATH_ARGS: Mutex<[Option<PathArg>; 3]> = Mutex::new([None, None, None]);
/// Optional return-value success check for `game.save_game`, captured at bind time (`#273`).
static SAVE_SUCCESS_RETURN: Mutex<Option<SuccessReturn>> = Mutex::new(None);
/// Registers FableExt's `sledgehammer_io::save::on_after_native_save` subscriber once.
static SH_AFTER_SAVE_ONCE: OnceLock<()> = OnceLock::new();

type GameUpdateCallback = Arc<dyn Fn(f32) + Send + Sync>;
static GAME_UPDATE_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static GAME_UPDATE_CALLBACK: RwLock<Option<GameUpdateCallback>> = RwLock::new(None);
static GAME_UPDATE_LAST: Mutex<Option<Instant>> = Mutex::new(None);

thread_local! {
    /// Save context carried from `forward(Saved)` into FableExt's `on_after_native_save`
    /// subscriber on the same game save thread (`#273`).
    static PENDING_SH_SAVE: RefCell<Option<(Option<PathBuf>, u64)>> = const { RefCell::new(None) };
}

/// Queues `event`, dropping the oldest one when the queue is full.
pub fn push_event(event: LifecycleEvent) {
    let mut q = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if q.len() >= MAX_QUEUED {
        q.pop_front();
    }
    q.push_back(event);
}

/// A before-save notification must not run Lua to catch up with a queued load.
pub(crate) fn has_queued_load() -> bool {
    QUEUE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|ev| ev.kind == LifecycleKind::Loaded)
}

/// Takes every queued event, oldest first.
#[must_use]
pub fn drain_events() -> Vec<LifecycleEvent> {
    QUEUE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drain(..)
        .collect()
}

#[cfg(test)]
pub(crate) fn queue_failed_save_for_test(path: PathBuf) {
    push_failed_save(FailedSaveNotice {
        path: Some(path),
        raw_return: 0,
    });
}

fn push_failed_save(notice: FailedSaveNotice) {
    tracing::warn!(
        target: "fablex_lifecycle",
        raw_return = notice.raw_return,
        path = ?notice.path,
        "Game save function reported failure; skipping on_save and co-save write"
    );
    let mut q = FAILED_SAVES.lock().unwrap_or_else(|e| e.into_inner());
    if q.len() >= MAX_QUEUED {
        q.pop_front();
    }
    q.push_back(notice);
}

/// Takes every failed-save notice queued since the previous frame (`#273`).
#[must_use]
pub fn drain_failed_saves() -> Vec<FailedSaveNotice> {
    FAILED_SAVES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drain(..)
        .collect()
}

fn ensure_sledgehammer_after_save_subscriber() {
    SH_AFTER_SAVE_ONCE.get_or_init(|| {
        let _ = sledgehammer_io::save::on_after_native_save(
            0,
            Arc::new(|ctx| {
                let pending = PENDING_SH_SAVE.with(|cell| cell.borrow_mut().take());
                let Some((path, raw_return)) = pending else {
                    return;
                };
                if ctx.succeeded {
                    push_event(LifecycleEvent {
                        kind: LifecycleKind::Saved,
                        path,
                    });
                } else {
                    push_failed_save(FailedSaveNotice { path, raw_return });
                }
            }),
        );
    });
}

#[cfg(any(test, not(all(windows, target_arch = "x86_64"))))]
type Fn8 = extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64) -> u64;

fn call_original_frame(original: usize, frame: &mut fablex_addrlib::RawCallFrame) {
    if original == 0 {
        frame.ret_int = 0;
        frame.ret_float = 0;
        return;
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        #[allow(unsafe_code)]
        // SAFETY: `original` is the backend trampoline for the hooked function and `frame`
        // holds the captured integer, stack, and XMM0..XMM3 registers for this call.
        unsafe {
            crate::addressing::call_original_with_frame(original, frame as *mut _);
        }
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        #[allow(unsafe_code)]
        // SAFETY: `original` is the backend trampoline; non-Win64 targets only run synthetic tests.
        let f: Fn8 = unsafe { core::mem::transmute::<*const (), Fn8>(original as *const ()) };
        frame.ret_int = f(
            frame.ints[0],
            frame.ints[1],
            frame.ints[2],
            frame.ints[3],
            frame.ints[4],
            frame.ints[5],
            frame.ints[6],
            frame.ints[7],
        );
    }
}

fn forward_frame(kind: LifecycleKind, frame: &mut fablex_addrlib::RawCallFrame) {
    // Read the path before the call: the caller owns the string, but the callee may
    // reuse the buffer it was given.
    let path_arg = PATH_ARGS.lock().unwrap_or_else(|e| e.into_inner())[kind.index()];
    let path = path_arg.and_then(|p| read_path(frame.ints[usize::from(p.index)], p.encoding));

    let original = ORIGINALS[kind.index()].load(Ordering::Acquire);

    if kind != LifecycleKind::Saved {
        if kind == LifecycleKind::Loaded {
            // The function may take a slot number: then the save is the file it reads.
            fablex_bridge_api::level0_save_observer().watch_load();
        }
        call_original_frame(original, frame);
        push_event(LifecycleEvent { kind, path });
        return;
    }

    let success_rule = *SAVE_SUCCESS_RETURN
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let fb_guard = fablex_bridge_api::save_boundary()
        .enter_save(fablex_bridge_api::SaveKind::Unknown, path.clone());
    let use_sledgehammer =
        crate::core_runtime::active_runs_on_sledgehammer(crate::core_runtime::SledgehammerPart::Io);

    if use_sledgehammer {
        ensure_sledgehammer_after_save_subscriber();
        let slot_str = path.as_ref().map(|p| p.to_string_lossy().into_owned());
        let sh_guard = sledgehammer_io::save::enter_native_save(
            sledgehammer_io::save::SaveKind::Unknown,
            slot_str.as_deref(),
        );
        call_original_frame(original, frame);
        let result = frame.ret_int;
        let succeeded = success_rule.is_none_or(|rule| rule.is_success(result));
        if let Some(guard) = sh_guard {
            PENDING_SH_SAVE.with(|cell| {
                *cell.borrow_mut() = Some((path.clone(), result));
            });
            guard.finish(succeeded);
            // Clear if anything prevented the subscriber from consuming it.
            PENDING_SH_SAVE.with(|cell| {
                let _ = cell.borrow_mut().take();
            });
        } else if succeeded {
            push_event(LifecycleEvent { kind, path });
        } else {
            push_failed_save(FailedSaveNotice {
                path,
                raw_return: result,
            });
        }
        if let Some(guard) = fb_guard {
            guard.finish(succeeded);
        }
        return;
    }

    call_original_frame(original, frame);
    let result = frame.ret_int;
    let succeeded = success_rule.is_none_or(|rule| rule.is_success(result));
    if let Some(guard) = fb_guard {
        guard.finish(succeeded);
    }
    if succeeded {
        push_event(LifecycleEvent { kind, path });
    } else {
        push_failed_save(FailedSaveNotice {
            path,
            raw_return: result,
        });
    }
}

fn dispatch_game_update_frame(frame: &mut fablex_addrlib::RawCallFrame) {
    let original = GAME_UPDATE_ORIGINAL.load(Ordering::Acquire);
    call_original_frame(original, frame);
    let dt = {
        let mut last = GAME_UPDATE_LAST.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let dt = last
            .map(|prev| now.saturating_duration_since(prev).as_secs_f32())
            .unwrap_or(1.0 / 60.0)
            .clamp(0.0, 0.25);
        *last = Some(now);
        dt
    };
    let cb = GAME_UPDATE_CALLBACK
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let Some(cb) = cb {
        cb(dt);
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[allow(unsafe_code)]
extern "C" fn fablex_lifecycle_dispatch(
    kind_index: usize,
    frame: *mut fablex_addrlib::RawCallFrame,
) {
    let Some(frame) = (unsafe { frame.as_mut() }) else {
        return;
    };
    match kind_index {
        0 => forward_frame(LifecycleKind::WorldLoaded, frame),
        1 => forward_frame(LifecycleKind::Saved, frame),
        2 => forward_frame(LifecycleKind::Loaded, frame),
        3 => dispatch_game_update_frame(frame),
        _ => {}
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[allow(unsafe_code)]
mod win64_detours {
    use core::arch::global_asm;
    use fablex_addrlib::RawCallFrame;

    const _: () = assert!(core::mem::size_of::<RawCallFrame>() == 0x70);
    const _: () = assert!(core::mem::offset_of!(RawCallFrame, ints) == 0x00);
    const _: () = assert!(core::mem::offset_of!(RawCallFrame, floats) == 0x40);
    const _: () = assert!(core::mem::offset_of!(RawCallFrame, ret_int) == 0x60);
    const _: () = assert!(core::mem::offset_of!(RawCallFrame, ret_float) == 0x68);

    extern "C" {
        pub(super) fn fablex_lifecycle_world_entry();
        pub(super) fn fablex_lifecycle_save_entry();
        pub(super) fn fablex_lifecycle_load_entry();
        pub(super) fn fablex_lifecycle_game_update_entry();
    }

    global_asm!(
        ".globl fablex_lifecycle_common_entry",
        ".seh_proc fablex_lifecycle_common_entry",
        "fablex_lifecycle_common_entry:",
        "    sub rsp, 0x98",
        "    .seh_stackalloc 0x98",
        "    .seh_endprologue",
        "    mov qword ptr [rsp + 0x20], rcx",
        "    mov qword ptr [rsp + 0x28], rdx",
        "    mov qword ptr [rsp + 0x30], r8",
        "    mov qword ptr [rsp + 0x38], r9",
        "    mov rax, qword ptr [rsp + 0xC0]",
        "    mov qword ptr [rsp + 0x40], rax",
        "    mov rax, qword ptr [rsp + 0xC8]",
        "    mov qword ptr [rsp + 0x48], rax",
        "    mov rax, qword ptr [rsp + 0xD0]",
        "    mov qword ptr [rsp + 0x50], rax",
        "    mov rax, qword ptr [rsp + 0xD8]",
        "    mov qword ptr [rsp + 0x58], rax",
        "    movq qword ptr [rsp + 0x60], xmm0",
        "    movq qword ptr [rsp + 0x68], xmm1",
        "    movq qword ptr [rsp + 0x70], xmm2",
        "    movq qword ptr [rsp + 0x78], xmm3",
        "    xor eax, eax",
        "    mov qword ptr [rsp + 0x80], rax",
        "    mov qword ptr [rsp + 0x88], rax",
        "    mov rcx, r10",
        "    lea rdx, [rsp + 0x20]",
        "    call {dispatch}",
        "    mov rax, qword ptr [rsp + 0x80]",
        "    movq xmm0, qword ptr [rsp + 0x88]",
        "    add rsp, 0x98",
        "    ret",
        ".seh_endproc",
        "",
        ".globl fablex_lifecycle_world_entry",
        "fablex_lifecycle_world_entry:",
        "    mov r10d, 0",
        "    jmp fablex_lifecycle_common_entry",
        "",
        ".globl fablex_lifecycle_save_entry",
        "fablex_lifecycle_save_entry:",
        "    mov r10d, 1",
        "    jmp fablex_lifecycle_common_entry",
        "",
        ".globl fablex_lifecycle_load_entry",
        "fablex_lifecycle_load_entry:",
        "    mov r10d, 2",
        "    jmp fablex_lifecycle_common_entry",
        "",
        ".globl fablex_lifecycle_game_update_entry",
        "fablex_lifecycle_game_update_entry:",
        "    mov r10d, 3",
        "    jmp fablex_lifecycle_common_entry",
        dispatch = sym super::fablex_lifecycle_dispatch,
    );
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
#[allow(clippy::too_many_arguments)]
extern "C" fn detour_game_update(
    a: u64,
    b: u64,
    c: u64,
    d: u64,
    e: u64,
    f: u64,
    g: u64,
    h: u64,
) -> u64 {
    let mut frame = fablex_addrlib::RawCallFrame {
        ints: [a, b, c, d, e, f, g, h],
        floats: [0; 4],
        ret_int: 0,
        ret_float: 0,
    };
    dispatch_game_update_frame(&mut frame);
    frame.ret_int
}

fn detour_game_update_addr() -> usize {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        win64_detours::fablex_lifecycle_game_update_entry as *const () as usize
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        detour_game_update as *const () as usize
    }
}

/// Hooks `game.update` as the frame tick source, unless `[boot] tick_source = "present"` (`#271`).
///
/// Returns `Ok(true)` if `game.update` was defined, resolved, and hooked; `Ok(false)` if
/// `game.update` is not defined in the ID table yet (caller falls back to `Present`).
pub fn bind_game_update(
    host: &AddressingHost,
    on_tick: GameUpdateCallback,
) -> Result<bool, String> {
    if !host.id_defined(ID_GAME_UPDATE) {
        return Ok(false);
    }
    let target = host.resolve_id(ID_GAME_UPDATE)?;
    let (_handle, original) = host
        .hook_native(LIFECYCLE_OWNER, target, detour_game_update_addr())
        .map_err(|e| e.to_string())?;
    GAME_UPDATE_ORIGINAL.store(original, Ordering::Release);
    *GAME_UPDATE_LAST.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *GAME_UPDATE_CALLBACK
        .write()
        .unwrap_or_else(|e| e.into_inner()) = Some(on_tick);
    Ok(true)
}

/// Clears the `game.update` tick callback on runtime shutdown.
pub fn clear_game_update() {
    *GAME_UPDATE_CALLBACK
        .write()
        .unwrap_or_else(|e| e.into_inner()) = None;
    *GAME_UPDATE_LAST.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
#[allow(clippy::too_many_arguments)]
extern "C" fn detour_world(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, g: u64, h: u64) -> u64 {
    let mut frame = fablex_addrlib::RawCallFrame {
        ints: [a, b, c, d, e, f, g, h],
        floats: [0; 4],
        ret_int: 0,
        ret_float: 0,
    };
    forward_frame(LifecycleKind::WorldLoaded, &mut frame);
    frame.ret_int
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
#[allow(clippy::too_many_arguments)]
extern "C" fn detour_save(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, g: u64, h: u64) -> u64 {
    let mut frame = fablex_addrlib::RawCallFrame {
        ints: [a, b, c, d, e, f, g, h],
        floats: [0; 4],
        ret_int: 0,
        ret_float: 0,
    };
    forward_frame(LifecycleKind::Saved, &mut frame);
    frame.ret_int
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
#[allow(clippy::too_many_arguments)]
extern "C" fn detour_load(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, g: u64, h: u64) -> u64 {
    let mut frame = fablex_addrlib::RawCallFrame {
        ints: [a, b, c, d, e, f, g, h],
        floats: [0; 4],
        ret_int: 0,
        ret_float: 0,
    };
    forward_frame(LifecycleKind::Loaded, &mut frame);
    frame.ret_int
}

fn detour_for(kind: LifecycleKind) -> usize {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        match kind {
            LifecycleKind::WorldLoaded => {
                win64_detours::fablex_lifecycle_world_entry as *const () as usize
            }
            LifecycleKind::Saved => {
                win64_detours::fablex_lifecycle_save_entry as *const () as usize
            }
            LifecycleKind::Loaded => {
                win64_detours::fablex_lifecycle_load_entry as *const () as usize
            }
        }
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        match kind {
            LifecycleKind::WorldLoaded => detour_world as *const () as usize,
            LifecycleKind::Saved => detour_save as *const () as usize,
            LifecycleKind::Loaded => detour_load as *const () as usize,
        }
    }
}

/// What [`bind`] did for each lifecycle ID.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BindReport {
    /// IDs hooked.
    pub bound: Vec<&'static str>,
    /// IDs not in the table (normal before release day).
    pub undefined: Vec<&'static str>,
    /// IDs in the table that could not be hooked, with the reason.
    pub failed: Vec<(&'static str, String)>,
}

impl BindReport {
    /// `true` when `game.world_loaded` is hooked.
    #[must_use]
    pub fn world_bound(&self) -> bool {
        self.bound.contains(&ID_WORLD_LOADED)
    }

    /// JSON log lines (`FX-I060` per bound ID, `FX-W060` per failure).
    #[must_use]
    pub fn log_lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        for id in &self.bound {
            out.push(
                serde_json::json!({
                    "code": "FX-I060",
                    "level": "info",
                    "component": "fablex-lifecycle",
                    "message": "Lifecycle hook bound",
                    "id": id,
                })
                .to_string(),
            );
        }
        for (id, why) in &self.failed {
            out.push(
                serde_json::json!({
                    "code": "FX-W060",
                    "level": "warn",
                    "component": "fablex-lifecycle",
                    "message": format!("Lifecycle hook not bound: {why}"),
                    "id": id,
                })
                .to_string(),
            );
        }
        out
    }
}

/// Hooks every lifecycle ID that resolved on this build.
///
/// IDs that are not defined are skipped quietly (the `dev.world_ready_after_frames`
/// stand-in keeps working). Each hook is owned by [`LIFECYCLE_OWNER`], so a mod that
/// tries to hook the same function gets a conflict naming it; mods use the events
/// instead.
#[must_use]
pub fn bind(host: &AddressingHost) -> BindReport {
    let mut report = BindReport::default();
    *SAVE_SUCCESS_RETURN
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = host.success_return(ID_SAVE_GAME);
    for kind in LifecycleKind::ALL {
        let id = kind.id();
        if !host.id_defined(id) {
            report.undefined.push(id);
            continue;
        }
        let target = match host.resolve_id(id) {
            Ok(t) => t,
            Err(e) => {
                report.failed.push((id, e));
                continue;
            }
        };
        PATH_ARGS.lock().unwrap_or_else(|e| e.into_inner())[kind.index()] = host.path_arg(id);
        match host.hook_native(LIFECYCLE_OWNER, target, detour_for(kind)) {
            Ok((_handle, original)) => {
                ORIGINALS[kind.index()].store(original, Ordering::Release);
                report.bound.push(id);
            }
            Err(e) => report.failed.push((id, e.to_string())),
        }
    }
    report
}

/// Reads a NUL-terminated path from game memory without faulting on a bad pointer.
#[must_use]
pub fn read_path(ptr: u64, encoding: PathEncoding) -> Option<PathBuf> {
    if ptr == 0 {
        return None;
    }
    let unit = match encoding {
        PathEncoding::Utf8 => 1,
        PathEncoding::Utf16 => 2,
    };
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 256];
    let mut at = ptr;
    while bytes.len() < MAX_PATH_UNITS * unit {
        if !read_memory(at, &mut chunk) {
            break;
        }
        bytes.extend_from_slice(&chunk);
        at = at.checked_add(chunk.len() as u64)?;
        if chunk.chunks_exact(unit).any(|c| c.iter().all(|b| *b == 0)) {
            break;
        }
    }
    decode_path(&bytes, encoding)
}

/// Decodes a NUL-terminated path from raw bytes.
#[must_use]
pub fn decode_path(bytes: &[u8], encoding: PathEncoding) -> Option<PathBuf> {
    let text = match encoding {
        PathEncoding::Utf8 => {
            let end = bytes.iter().position(|b| *b == 0)?;
            String::from_utf8(bytes[..end].to_vec()).ok()?
        }
        PathEncoding::Utf16 => {
            let units: Vec<u16> = (0..bytes.len() / 2)
                .map(|i| u16::from_le_bytes([bytes[2 * i], bytes[2 * i + 1]]))
                .take_while(|u| *u != 0)
                .collect();
            if units.len() * 2 >= bytes.len() {
                return None; // no terminator within the bytes read
            }
            String::from_utf16(&units).ok()?
        }
    };
    (!text.is_empty()).then(|| PathBuf::from(text))
}

#[cfg(windows)]
fn read_memory(addr: u64, out: &mut [u8]) -> bool {
    use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut read = 0usize;
    #[allow(unsafe_code)]
    // SAFETY: ReadProcessMemory on our own process copies into `out` and fails
    // (instead of faulting) when any byte of the source range is not readable.
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            addr as *const core::ffi::c_void,
            out.as_mut_ptr().cast(),
            out.len(),
            Some(&raw mut read),
        )
    }
    .is_ok();
    ok && read == out.len()
}

#[cfg(not(windows))]
fn read_memory(_addr: u64, _out: &mut [u8]) -> bool {
    false
}

/// Exclude sidecars (including quarantine, rolling `.fablex.bak.N`, and recovery copies) and temporary writes.
pub(crate) fn is_game_save_name(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        let name = name.to_string_lossy().to_ascii_lowercase();
        let trimmed_digits = name.trim_end_matches(|c: char| c.is_ascii_digit());
        if trimmed_digits.len() < name.len() && trimmed_digits.ends_with(".fablex.bak.") {
            return false;
        }
        ![
            ".fablex",
            ".fablex.bak",
            ".fablex.pending",
            ".fablex.unread",
            ".fablex.pending.unread",
            ".tmp",
            ".corrupt",
        ]
        .iter()
        .any(|&suffix| name.ends_with(suffix))
    })
}

/// How deep below the save folder a save may be (a folder per user, then one per slot).
const SAVE_FOLDER_DEPTH: usize = 4;

/// The newest game save in `dir` and its subfolders, for games whose save function does not
/// take a path. `files` is the file name pattern of the ID table's `save_folder`.
#[must_use]
pub fn newest_save_in(dir: &Path, files: Option<&str>) -> Option<PathBuf> {
    fn newest(dir: &Path, files: Option<&str>, depth: usize) -> Option<(SystemTime, PathBuf)> {
        let entries = std::fs::read_dir(dir).ok()?.filter_map(Result::ok);
        entries
            .filter_map(|entry| {
                let name = entry.file_name();
                let meta = entry.metadata().ok()?;
                if meta.is_dir() {
                    return newest(&entry.path(), files, depth.checked_sub(1)?);
                }
                let is_save = is_game_save_name(Path::new(&name))
                    && files.is_none_or(|p| save_name_matches(&name.to_string_lossy(), p));
                (meta.is_file() && is_save).then_some((meta.modified().ok()?, entry.path()))
            })
            .max_by_key(|(modified, _)| *modified)
    }
    newest(dir, files, SAVE_FOLDER_DEPTH).map(|(_, path)| path)
}

/// Expands `%VAR%` references (Windows style) in a configured path.
#[must_use]
pub fn expand_env(raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let name = &after[..end];
                match std::env::var(name) {
                    Ok(v) if !name.is_empty() => out.push_str(&v),
                    _ => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_paths() {
        let mut w: Vec<u8> = "C:\\Saves\\slot1.sav"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        w.extend_from_slice(&[0, 0, 9, 9]);
        assert_eq!(
            decode_path(&w, PathEncoding::Utf16),
            Some(PathBuf::from("C:\\Saves\\slot1.sav"))
        );
        assert_eq!(
            decode_path(b"saves/a.sav\0zz", PathEncoding::Utf8),
            Some(PathBuf::from("saves/a.sav"))
        );
        assert_eq!(decode_path(b"no terminator", PathEncoding::Utf8), None);
        assert_eq!(decode_path(&[0, 0], PathEncoding::Utf16), None);
    }

    #[test]
    fn expands_env_vars() {
        std::env::set_var("FABLEX_TEST_DIR", "X:\\Data");
        assert_eq!(expand_env("%FABLEX_TEST_DIR%\\Saves"), "X:\\Data\\Saves");
        assert_eq!(expand_env("%NOPE_NOT_SET_42%\\a"), "%NOPE_NOT_SET_42%\\a");
        assert_eq!(expand_env("100%"), "100%");
    }

    #[test]
    fn newest_save_skips_cosaves() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("old.sav"), b"a").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(dir.path().join("new.sav"), b"b").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        for suffix in [
            "fablex",
            "fablex.pending.unread",
            "recovery.FABLEX.unread",
            "tmp",
            "corrupt",
        ] {
            std::fs::write(dir.path().join(format!("new.{suffix}")), b"c").unwrap();
        }
        assert_eq!(
            newest_save_in(dir.path(), None),
            Some(dir.path().join("new.sav"))
        );
    }

    static SAVE_DETOUR_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn queue_is_bounded_and_ordered() {
        let _lock = SAVE_DETOUR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _ = drain_events();
        for _ in 0..(MAX_QUEUED + 5) {
            push_event(LifecycleEvent {
                kind: LifecycleKind::Saved,
                path: None,
            });
        }
        push_event(LifecycleEvent {
            kind: LifecycleKind::WorldLoaded,
            path: None,
        });
        let events = drain_events();
        assert_eq!(events.len(), MAX_QUEUED);
        assert_eq!(events.last().unwrap().kind, LifecycleKind::WorldLoaded);
        assert!(drain_events().is_empty());
    }

    #[allow(unsafe_code)]
    fn call_save_detour_for_test() -> u64 {
        let f: Fn8 = unsafe {
            core::mem::transmute::<*const (), Fn8>(detour_for(LifecycleKind::Saved) as *const ())
        };
        f(0, 0, 0, 0, 0, 0, 0, 0)
    }

    #[test]
    fn save_detour_fires_before_original_then_after_on_save_boundary() {
        use std::sync::{Arc, Mutex as StdMutex};

        let _lock = SAVE_DETOUR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        static TRACE: StdMutex<Vec<&'static str>> = StdMutex::new(Vec::new());

        extern "C" fn fake_save(
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            TRACE.lock().unwrap().push("original");
            42
        }

        TRACE.lock().unwrap().clear();
        let _ = drain_events();
        let bus = fablex_bridge_api::save_boundary();
        let h_before = bus.on_before_save(
            0,
            Arc::new(|_| {
                TRACE.lock().unwrap().push("before");
            }),
        );
        let h_after = bus.on_after_save(
            0,
            Arc::new(|ctx| {
                if ctx.succeeded {
                    TRACE.lock().unwrap().push("after:ok");
                } else {
                    TRACE.lock().unwrap().push("after:fail");
                }
            }),
        );

        let prev = ORIGINALS[LifecycleKind::Saved.index()]
            .swap(fake_save as *const () as usize, Ordering::AcqRel);
        let ret = call_save_detour_for_test();
        ORIGINALS[LifecycleKind::Saved.index()].store(prev, Ordering::Release);
        bus.unregister_before_save(h_before);
        bus.unregister_after_save(h_after);

        assert_eq!(ret, 42);
        assert_eq!(
            *TRACE.lock().unwrap(),
            vec!["before", "original", "after:ok"]
        );
        let events = drain_events();
        assert!(events.iter().any(|e| e.kind == LifecycleKind::Saved));
    }

    #[test]
    fn failed_save_skips_event_and_notifies_sledgehammer_after_save_subscriber() {
        use std::sync::{Arc, Mutex as StdMutex};

        let _lock = SAVE_DETOUR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        static SH_AFTER: StdMutex<Vec<bool>> = StdMutex::new(Vec::new());

        extern "C" fn save_returns_zero(
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            0
        }

        extern "C" fn save_returns_one(
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            1
        }

        SH_AFTER.lock().unwrap().clear();
        let _ = drain_events();
        let _ = drain_failed_saves();
        let prev_rt = crate::core_runtime::active();
        crate::core_runtime::set_active(crate::CoreRuntime::Sledgehammer);
        let prev_rule = *SAVE_SUCCESS_RETURN.lock().unwrap();
        *SAVE_SUCCESS_RETURN.lock().unwrap() = Some(SuccessReturn::NonZero);

        let handle = sledgehammer_io::save::on_after_native_save(
            10,
            Arc::new(|ctx| {
                SH_AFTER.lock().unwrap().push(ctx.succeeded);
            }),
        );

        let prev_orig = ORIGINALS[LifecycleKind::Saved.index()]
            .swap(save_returns_zero as *const () as usize, Ordering::AcqRel);
        assert_eq!(call_save_detour_for_test(), 0);
        assert!(
            drain_events().is_empty(),
            "failed save must not queue a Saved event"
        );
        assert_eq!(drain_failed_saves().len(), 1);

        ORIGINALS[LifecycleKind::Saved.index()]
            .store(save_returns_one as *const () as usize, Ordering::Release);
        assert_eq!(call_save_detour_for_test(), 1);
        let ok_events = drain_events();
        assert_eq!(ok_events.len(), 1);
        assert_eq!(ok_events[0].kind, LifecycleKind::Saved);
        assert!(drain_failed_saves().is_empty());

        sledgehammer_io::save::unregister_after_native_save(handle);
        ORIGINALS[LifecycleKind::Saved.index()].store(prev_orig, Ordering::Release);
        *SAVE_SUCCESS_RETURN.lock().unwrap() = prev_rule;
        crate::core_runtime::set_active(prev_rt);

        assert_eq!(*SH_AFTER.lock().unwrap(), vec![false, true]);
    }

    #[test]
    fn game_update_frame_forwards_original_and_fires_callback() {
        use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};

        let _lock = SAVE_DETOUR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        static TICK_SEEN: AtomicU32 = AtomicU32::new(0);

        extern "C" fn fake_update(
            a: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            a.wrapping_add(7)
        }

        TICK_SEEN.store(0, AtomicOrdering::Release);
        let prev_orig =
            GAME_UPDATE_ORIGINAL.swap(fake_update as *const () as usize, Ordering::AcqRel);
        *GAME_UPDATE_CALLBACK
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(|dt| {
            assert!(dt >= 0.0);
            TICK_SEEN.fetch_add(1, AtomicOrdering::AcqRel);
        }));

        let mut frame = fablex_addrlib::RawCallFrame {
            ints: [100, 0, 0, 0, 0, 0, 0, 0],
            floats: [f32::to_bits(0.016) as u64, 0, 0, 0],
            ret_int: 0,
            ret_float: 0,
        };
        dispatch_game_update_frame(&mut frame);

        clear_game_update();
        GAME_UPDATE_ORIGINAL.store(prev_orig, Ordering::Release);

        assert_eq!(frame.ret_int, 107);
        assert_eq!(TICK_SEEN.load(AtomicOrdering::Acquire), 1);
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    #[allow(unsafe_code)]
    fn win64_game_update_detour_preserves_xmm_args_and_float_return() {
        let _lock = SAVE_DETOUR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        extern "C" fn fake_float_update(world_ptr: usize, dt: f32, scale: f64) -> f64 {
            (world_ptr as f64) + f64::from(dt) * scale
        }

        let prev_orig =
            GAME_UPDATE_ORIGINAL.swap(fake_float_update as *const () as usize, Ordering::AcqRel);
        *GAME_UPDATE_CALLBACK
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(|_| {}));

        type FloatUpdateFn = extern "C" fn(usize, f32, f64) -> f64;
        let entry: FloatUpdateFn = unsafe {
            core::mem::transmute::<*const (), FloatUpdateFn>(detour_game_update_addr() as *const ())
        };
        let res = entry(10, 0.25_f32, 4.0_f64);

        clear_game_update();
        GAME_UPDATE_ORIGINAL.store(prev_orig, Ordering::Release);

        assert!(
            (res - 11.0).abs() < 1e-6,
            "XMM args/return clobbered: {res}"
        );
    }
}
