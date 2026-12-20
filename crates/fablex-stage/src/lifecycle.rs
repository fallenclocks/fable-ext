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
//! argument holds it (`path_arg` on the ID). Only a save can fall back to the newest
//! file in `[lifecycle] save_dir`. An unidentified load detaches the previous store
//! and pauses new co-save writes until a load identifies the file (`FX-W060`).
//!
//! The detours forward eight integer/pointer arguments (four registers and four stack
//! slots) and an integer return. A lifecycle ID must therefore name a function that
//! takes no floating-point arguments and returns nothing or an integer/pointer: the
//! same rule as script hooks, documented with the IDs.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Instant;

use fablex_addrlib::{Addressing as _, PathArg, PathEncoding, SuccessReturn};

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

type Fn8 = extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64) -> u64;

#[allow(clippy::too_many_arguments)]
fn forward(kind: LifecycleKind, args: [u64; 8]) -> u64 {
    // Read the path before the call: the caller owns the string, but the callee may
    // reuse the buffer it was given.
    let path_arg = PATH_ARGS.lock().unwrap_or_else(|e| e.into_inner())[kind.index()];
    let path = path_arg.and_then(|p| read_path(args[usize::from(p.index)], p.encoding));

    let call_original = || {
        let original = ORIGINALS[kind.index()].load(Ordering::Acquire);
        if original == 0 {
            0
        } else {
            #[allow(unsafe_code)]
            // SAFETY: `original` is the trampoline the hook backend returned for this
            // target; lifecycle IDs are documented to take integer/pointer arguments only.
            let f: Fn8 = unsafe { core::mem::transmute::<usize, Fn8>(original) };
            f(
                args[0], args[1], args[2], args[3], args[4], args[5], args[6], args[7],
            )
        }
    };

    if kind != LifecycleKind::Saved {
        let result = call_original();
        push_event(LifecycleEvent { kind, path });
        return result;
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
        let result = call_original();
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
        return result;
    }

    let result = call_original();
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
    result
}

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
    let original = GAME_UPDATE_ORIGINAL.load(Ordering::Acquire);
    let result = if original == 0 {
        0
    } else {
        #[allow(unsafe_code)]
        // SAFETY: `original` is the backend trampoline for `game.update`.
        let func: Fn8 = unsafe { core::mem::transmute::<usize, Fn8>(original) };
        func(a, b, c, d, e, f, g, h)
    };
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
    result
}

/// Hooks `game.update` as the frame tick source when `[boot] tick_source = "game_update"` (`#271`).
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
        .hook_native(
            LIFECYCLE_OWNER,
            target,
            detour_game_update as *const () as usize,
        )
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

#[allow(clippy::too_many_arguments)]
extern "C" fn detour_world(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, g: u64, h: u64) -> u64 {
    forward(LifecycleKind::WorldLoaded, [a, b, c, d, e, f, g, h])
}
#[allow(clippy::too_many_arguments)]
extern "C" fn detour_save(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, g: u64, h: u64) -> u64 {
    forward(LifecycleKind::Saved, [a, b, c, d, e, f, g, h])
}
#[allow(clippy::too_many_arguments)]
extern "C" fn detour_load(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, g: u64, h: u64) -> u64 {
    forward(LifecycleKind::Loaded, [a, b, c, d, e, f, g, h])
}

const fn detour_for(kind: LifecycleKind) -> Fn8 {
    match kind {
        LifecycleKind::WorldLoaded => detour_world,
        LifecycleKind::Saved => detour_save,
        LifecycleKind::Loaded => detour_load,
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
        match host.hook_native(LIFECYCLE_OWNER, target, detour_for(kind) as usize) {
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

/// Exclude sidecars (including quarantine and recovery copies) and temporary writes.
pub(crate) fn is_game_save_name(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        let name = name.to_string_lossy().to_ascii_lowercase();
        ![
            ".fablex",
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

/// The newest regular file in `dir` that is not a FableExt co-save, for games whose
/// save function does not take a path.
#[must_use]
pub fn newest_save_in(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .filter(|e| is_game_save_name(Path::new(&e.file_name())))
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            meta.is_file()
                .then(|| Some((meta.modified().ok()?, e.path())))
                .flatten()
        })
        .max_by_key(|(t, _)| *t)
        .map(|(_, p)| p)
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
        assert_eq!(newest_save_in(dir.path()), Some(dir.path().join("new.sav")));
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
        let ret = detour_save(0, 0, 0, 0, 0, 0, 0, 0);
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
        assert_eq!(detour_save(0, 0, 0, 0, 0, 0, 0, 0), 0);
        assert!(
            drain_events().is_empty(),
            "failed save must not queue a Saved event"
        );
        assert_eq!(drain_failed_saves().len(), 1);

        ORIGINALS[LifecycleKind::Saved.index()]
            .store(save_returns_one as *const () as usize, Ordering::Release);
        assert_eq!(detour_save(0, 0, 0, 0, 0, 0, 0, 0), 1);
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
}
