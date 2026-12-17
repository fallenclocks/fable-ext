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
//! argument holds it (`path_arg` on the ID); otherwise `[lifecycle] save_dir` in
//! `fablex.toml` names the save folder and the newest file there is used. Without
//! either, the event is logged and the co-save is skipped (`FX-W060`).
//!
//! The detours forward eight integer/pointer arguments (four registers and four stack
//! slots) and an integer return. A lifecycle ID must therefore name a function that
//! takes no floating-point arguments and returns nothing or an integer/pointer: the
//! same rule as script hooks, documented with the IDs.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use fablex_addrlib::{Addressing as _, PathArg, PathEncoding};

use crate::addressing::AddressingHost;

/// ID of the function that finishes loading a world.
pub const ID_WORLD_LOADED: &str = "game.world_loaded";
/// ID of the function that writes a save file.
pub const ID_SAVE_GAME: &str = "game.save_game";
/// ID of the function that reads a save file.
pub const ID_LOAD_GAME: &str = "game.load_game";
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

static QUEUE: Mutex<VecDeque<LifecycleEvent>> = Mutex::new(VecDeque::new());
/// Trampolines (the original functions), by [`LifecycleKind::index`]. 0 = unbound.
static ORIGINALS: [AtomicUsize; 3] = [const { AtomicUsize::new(0) }; 3];
/// `path_arg` per kind, captured at bind time.
static PATH_ARGS: Mutex<[Option<PathArg>; 3]> = Mutex::new([None, None, None]);

/// Queues `event`, dropping the oldest one when the queue is full.
pub fn push_event(event: LifecycleEvent) {
    let mut q = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if q.len() >= MAX_QUEUED {
        q.pop_front();
    }
    q.push_back(event);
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

type Fn8 = extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64) -> u64;

#[allow(clippy::too_many_arguments)]
fn forward(kind: LifecycleKind, args: [u64; 8]) -> u64 {
    // Read the path before the call: the caller owns the string, but the callee may
    // reuse the buffer it was given.
    let path_arg = PATH_ARGS.lock().unwrap_or_else(|e| e.into_inner())[kind.index()];
    let path = path_arg.and_then(|p| read_path(args[usize::from(p.index)], p.encoding));
    let save_guard = if kind == LifecycleKind::Saved {
        fablex_bridge_api::save_boundary()
            .enter_save(fablex_bridge_api::SaveKind::Unknown, path.clone())
    } else {
        None
    };
    let original = ORIGINALS[kind.index()].load(Ordering::Acquire);
    let result = if original == 0 {
        0
    } else {
        #[allow(unsafe_code)]
        // SAFETY: `original` is the trampoline the hook backend returned for this
        // target; lifecycle IDs are documented to take integer/pointer arguments only.
        let f: Fn8 = unsafe { core::mem::transmute::<usize, Fn8>(original) };
        f(
            args[0], args[1], args[2], args[3], args[4], args[5], args[6], args[7],
        )
    };
    if let Some(guard) = save_guard {
        guard.finish(true);
    }
    push_event(LifecycleEvent { kind, path });
    result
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

/// The newest regular file in `dir` that is not a FableExt co-save, for games whose
/// save function does not take a path.
#[must_use]
pub fn newest_save_in(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .filter(|e| {
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            !name.contains(".fablex")
        })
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
        std::fs::write(dir.path().join("new.fablex"), b"c").unwrap();
        assert_eq!(newest_save_in(dir.path()), Some(dir.path().join("new.sav")));
    }

    #[test]
    fn queue_is_bounded_and_ordered() {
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
}
