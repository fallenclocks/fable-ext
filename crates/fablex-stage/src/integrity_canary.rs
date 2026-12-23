//! Self-test cases `integrity.inline_hook` and `integrity.vtable_hook`: does the game read its
//! own code (`#122`)?
//!
//! Anti-tamper code hashes the program's machine code and reacts when a hook changed it. The
//! first case patches a function of the EXE with a hook that only calls the original, then
//! watches the patched bytes for a fixed number of frames. The second replaces one vtable
//! entry instead, leaves all code alone, and watches the function behind that entry.
//!
//! Watching uses a hardware breakpoint on data access in every thread, so running the function
//! does not count, only reading its bytes. It cannot see reads from the kernel or from another
//! process. A thread that already uses the first breakpoint register is left alone and counted.
//!
//! Finding a reader is a fact about the game, not a fault of FableExt, so the case passes either
//! way and the detail names the reader. If the game closes, the self-test script reports the
//! case that was running.

/// Case that patches code.
pub const CASE_INLINE: &str = "integrity.inline_hook";
/// Case that replaces a vtable entry.
pub const CASE_VTABLE: &str = "integrity.vtable_hook";

/// One self-test tick for both cases, one after the other.
pub fn selftest_step(frame: u64) {
    #[cfg(all(windows, target_arch = "x86_64"))]
    windows_x64::step(frame);
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    for case in [CASE_INLINE, CASE_VTABLE] {
        crate::selftest::runtime_result(
            case,
            crate::selftest::Status::Skip,
            "only on Windows",
            frame,
        );
    }
}

/// The case detail. `readers` are places in code, for example `Game.exe+0x1234`.
#[cfg_attr(not(all(windows, target_arch = "x86_64")), allow(dead_code))]
fn describe(readers: &[String], reads: u64, frames: u64, watched: usize, busy: usize) -> String {
    let mut out = if readers.is_empty() {
        format!("no reads seen in {frames} frames")
    } else {
        format!("reads seen from {} ({reads} reads)", readers.join(", "))
    };
    out.push_str(&format!("; {watched} threads watched"));
    if busy > 0 {
        out.push_str(&format!(
            ", {busy} not watched because they use the breakpoint register themselves"
        ));
    }
    out
}

// DR6 bits: breakpoint 0 hit, and every other cause (breakpoints 1 to 3, a register access, a
// single step).
const DR6_SLOT0: u64 = 1;
const DR6_OTHER_CAUSES: u64 = 0b1110 | 1 << 13 | 1 << 14;

/// Whether a single-step exception comes from the canary's breakpoint. `ours` are the addresses
/// it has watched. `just_changed` says that it set or removed a breakpoint a moment ago.
///
/// A thread can hit the breakpoint and be suspended before Windows has copied its registers. If
/// the breakpoint is set or removed then, the exception arrives with the new registers: without
/// a cause, and after a removal without the address. Nobody else handles it, so the game would
/// close.
#[cfg_attr(not(all(windows, target_arch = "x86_64")), allow(dead_code))]
fn is_our_breakpoint(dr0: u64, dr6: u64, ours: [u64; 2], just_changed: bool) -> bool {
    let known = dr0 != 0 && ours.contains(&dr0);
    if dr6 & DR6_SLOT0 != 0 && known {
        return true;
    }
    just_changed && dr6 & (DR6_SLOT0 | DR6_OTHER_CAUSES) == 0 && (known || dr0 == 0)
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[allow(unsafe_code)]
mod windows_x64 {
    use std::collections::BTreeSet;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, Once};
    use std::thread::JoinHandle;
    use std::time::Duration;

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{
        CloseHandle, EXCEPTION_SINGLE_STEP, HMODULE, INVALID_HANDLE_VALUE,
    };
    use windows::Win32::System::Diagnostics::Debug::{
        AddVectoredExceptionHandler, GetThreadContext, SetThreadContext, CONTEXT,
        CONTEXT_DEBUG_REGISTERS_AMD64, EXCEPTION_POINTERS,
    };
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows::Win32::System::LibraryLoader::{
        GetModuleFileNameW, GetModuleHandleExW, GetModuleHandleW,
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    };
    use windows::Win32::System::Memory::{VirtualProtect, PAGE_PROTECTION_FLAGS, PAGE_READWRITE};
    use windows::Win32::System::SystemInformation::GetTickCount64;
    use windows::Win32::System::Threading::{
        GetCurrentProcessId, GetCurrentThreadId, OpenThread, ResumeThread, SuspendThread,
        THREAD_GET_CONTEXT, THREAD_SET_CONTEXT, THREAD_SUSPEND_RESUME,
    };

    use super::{describe, is_our_breakpoint, CASE_INLINE, CASE_VTABLE, DR6_SLOT0};
    use crate::addressing::{platform_backend_for, HookBackend};
    use crate::selftest::{mark_started, runtime_result, waits_for, Status};

    /// Let start-up settle first: loaders and packers read code then.
    const START_FRAME: u64 = 120;
    /// Frames to watch per case.
    const WATCH_FRAMES: u64 = 300;
    /// How often to look for new threads.
    const THREAD_SCAN: Duration = Duration::from_millis(50);
    /// Functions to try when one cannot be hooked.
    const MAX_CANDIDATES: usize = 32;

    // ------------------------------------------------------------------------------------
    // Watching reads
    // ------------------------------------------------------------------------------------

    /// Watched address, kept after a watch ends so a late report is still recognised.
    static WATCHED: AtomicU64 = AtomicU64::new(0);
    /// The address watched before that one.
    static WATCHED_BEFORE: AtomicU64 = AtomicU64::new(0);
    /// `false` while breakpoints are being removed and after.
    static ACTIVE: AtomicBool = AtomicBool::new(false);
    /// When a breakpoint was last set or removed, in milliseconds since Windows started.
    static CHANGED_AT: AtomicU64 = AtomicU64::new(0);
    /// How long after such a change an exception may still arrive with changed registers.
    const LATE_MS: u64 = 1000;
    static READS: AtomicU64 = AtomicU64::new(0);
    /// Where the first different reads came from.
    static READERS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

    // DR7 for breakpoint 0: enabled for the thread, on data read or write, 8 bytes long.
    const DR7_SLOT0_ENABLED: u64 = 0b11;
    const DR7_SLOT0_MASK: u64 = 0xF_0003;
    const DR7_SLOT0_ON: u64 = 1 | (0b11 << 16) | (0b10 << 18);

    /// Starts to accept hits on `address`.
    fn activate(address: u64) {
        let before = WATCHED.load(Ordering::Acquire);
        if before != address {
            WATCHED_BEFORE.store(before, Ordering::Release);
            WATCHED.store(address, Ordering::Release);
        }
        ACTIVE.store(true, Ordering::Release);
    }

    /// Notes a hit of our breakpoint and continues; everything else goes to the next handler.
    /// Runs in the reading thread, so it only touches atomics.
    unsafe extern "system" fn on_exception(info: *mut EXCEPTION_POINTERS) -> i32 {
        const CONTINUE_SEARCH: i32 = 0;
        const CONTINUE_EXECUTION: i32 = -1;
        // SAFETY: Windows passes valid pointers for the duration of the call.
        let (record, context) = unsafe {
            let info = &*info;
            (&*info.ExceptionRecord, &mut *info.ContextRecord)
        };
        if record.ExceptionCode != EXCEPTION_SINGLE_STEP {
            return CONTINUE_SEARCH;
        }
        let watched = WATCHED.load(Ordering::Acquire);
        let ours = [watched, WATCHED_BEFORE.load(Ordering::Acquire)];
        let changed_at = CHANGED_AT.load(Ordering::Acquire);
        // SAFETY: plain call that only reads a counter.
        let just_changed =
            changed_at != 0 && unsafe { GetTickCount64() }.saturating_sub(changed_at) < LATE_MS;
        if !is_our_breakpoint(context.Dr0, context.Dr6, ours, just_changed) {
            return CONTINUE_SEARCH;
        }
        context.Dr6 &= !DR6_SLOT0;
        if context.Dr0 != watched || !ACTIVE.load(Ordering::Acquire) {
            // Continuing may restore the registers from `context`, which would bring a removed
            // breakpoint back.
            if context.Dr0 != 0 {
                context.Dr0 = 0;
                context.Dr7 &= !DR7_SLOT0_MASK;
            }
            return CONTINUE_EXECUTION;
        }
        READS.fetch_add(1, Ordering::Relaxed);
        for slot in &READERS {
            match slot.compare_exchange(0, context.Rip, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => break,
                Err(seen) if seen == context.Rip => break,
                Err(_) => {}
            }
        }
        CONTINUE_EXECUTION
    }

    /// `CONTEXT` must be 16-byte aligned, which its Rust definition does not say.
    #[repr(C, align(16))]
    struct AlignedContext(CONTEXT);

    enum Set {
        Done,
        /// The thread uses the register itself.
        Busy,
        /// The thread ended or cannot be opened.
        Gone,
    }

    /// Sets (`Some`) or clears (`None`) the breakpoint of one other thread.
    fn set_breakpoint(thread_id: u32, address: Option<u64>) -> Set {
        let access = THREAD_GET_CONTEXT | THREAD_SET_CONTEXT | THREAD_SUSPEND_RESUME;
        // SAFETY: plain call; the handle is closed below.
        let Ok(thread) = (unsafe { OpenThread(access, false, thread_id) }) else {
            return Set::Gone;
        };
        let ours = [
            WATCHED.load(Ordering::Acquire),
            WATCHED_BEFORE.load(Ordering::Acquire),
        ];
        let mut context = AlignedContext(CONTEXT {
            ContextFlags: CONTEXT_DEBUG_REGISTERS_AMD64,
            ..CONTEXT::default()
        });
        // Nothing between suspend and resume may allocate or lock: the thread may hold the lock.
        // SAFETY: `thread` is open with these rights and `context` is aligned and initialised.
        let result = unsafe {
            if SuspendThread(thread) == u32::MAX {
                Set::Gone
            } else {
                let result = if GetThreadContext(thread, &mut context.0).is_err() {
                    Set::Gone
                } else {
                    let c = &mut context.0;
                    let in_use = c.Dr7 & DR7_SLOT0_ENABLED != 0;
                    if in_use && !ours.contains(&c.Dr0) {
                        Set::Busy
                    } else {
                        c.Dr0 = address.unwrap_or(0);
                        c.Dr6 &= !DR6_SLOT0;
                        c.Dr7 &= !DR7_SLOT0_MASK;
                        if address.is_some() {
                            c.Dr7 |= DR7_SLOT0_ON;
                        }
                        CHANGED_AT.store(GetTickCount64(), Ordering::Release);
                        if SetThreadContext(thread, &context.0).is_ok() {
                            Set::Done
                        } else {
                            Set::Gone
                        }
                    }
                };
                ResumeThread(thread);
                result
            }
        };
        // SAFETY: the handle came from `OpenThread` above.
        let _ = unsafe { CloseHandle(thread) };
        result
    }

    /// Every other thread of this process.
    fn other_threads() -> Vec<u32> {
        let mut out = Vec::new();
        // SAFETY: the snapshot handle is checked and closed, and `entry.dwSize` is set as asked.
        unsafe {
            let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) else {
                return out;
            };
            if snapshot == INVALID_HANDLE_VALUE {
                return out;
            }
            let (process, own) = (GetCurrentProcessId(), GetCurrentThreadId());
            let mut entry = THREADENTRY32 {
                dwSize: size_of::<THREADENTRY32>() as u32,
                ..Default::default()
            };
            let mut more = Thread32First(snapshot, &mut entry).is_ok();
            while more {
                if entry.th32OwnerProcessID == process && entry.th32ThreadID != own {
                    out.push(entry.th32ThreadID);
                }
                more = Thread32Next(snapshot, &mut entry).is_ok();
            }
            let _ = CloseHandle(snapshot);
        }
        out
    }

    /// Watches 8 bytes for reads from the moment it is created until [`Self::stop`].
    struct Watch {
        stop: Arc<AtomicBool>,
        watched: Arc<AtomicUsize>,
        busy: Arc<AtomicUsize>,
        thread: JoinHandle<()>,
    }

    impl Watch {
        fn install_handler() {
            static HANDLER: Once = Once::new();
            HANDLER.call_once(|| {
                // SAFETY: the handler lives in this DLL, which stays loaded, and is never removed.
                unsafe { AddVectoredExceptionHandler(1, Some(on_exception)) };
            });
        }

        /// `address` is rounded down to 8 bytes, as the breakpoint needs it.
        fn start(address: u64) -> Result<Self, String> {
            Self::install_handler();
            let address = address & !7;
            READS.store(0, Ordering::Release);
            for slot in &READERS {
                slot.store(0, Ordering::Release);
            }
            activate(address);
            let stop = Arc::new(AtomicBool::new(false));
            let watched = Arc::new(AtomicUsize::new(0));
            let busy = Arc::new(AtomicUsize::new(0));
            let thread = {
                let (stop, watched, busy) =
                    (Arc::clone(&stop), Arc::clone(&watched), Arc::clone(&busy));
                std::thread::Builder::new()
                    .name("fablex-integrity-canary".to_owned())
                    .spawn(move || {
                        let mut seen = BTreeSet::new();
                        while !stop.load(Ordering::Acquire) {
                            for id in other_threads() {
                                if !seen.insert(id) {
                                    continue;
                                }
                                match set_breakpoint(id, Some(address)) {
                                    Set::Done => watched.fetch_add(1, Ordering::Relaxed),
                                    Set::Busy => busy.fetch_add(1, Ordering::Relaxed),
                                    Set::Gone => 0,
                                };
                            }
                            std::thread::sleep(THREAD_SCAN);
                        }
                        ACTIVE.store(false, Ordering::Release);
                        for id in other_threads() {
                            set_breakpoint(id, None);
                        }
                    })
                    .map_err(|e| format!("the watching thread did not start: {e}"))?
            };
            Ok(Self {
                stop,
                watched,
                busy,
                thread,
            })
        }

        fn stop(&self) {
            self.stop.store(true, Ordering::Release);
        }

        /// `true` once every breakpoint is gone again.
        fn is_finished(&self) -> bool {
            self.thread.is_finished()
        }

        fn detail(&self, frames: u64) -> Result<String, String> {
            let watched = self.watched.load(Ordering::Relaxed);
            if watched == 0 {
                return Err("no thread could be watched".to_owned());
            }
            // FableExt reading its own hook says nothing about the game.
            let own = module_of(on_exception as *const () as u64).map(|m| m.0);
            let readers: Vec<String> = READERS
                .iter()
                .map(|slot| slot.load(Ordering::Acquire))
                .filter(|&rip| rip != 0)
                .filter_map(|rip| match module_of(rip) {
                    Some((module, _)) if Some(module) == own => None,
                    Some((module, name)) => Some(format!("{name}+{:#X}", rip - module)),
                    None => Some("code outside any module".to_owned()),
                })
                .collect();
            let reads = READS.load(Ordering::Acquire);
            let busy = self.busy.load(Ordering::Relaxed);
            Ok(describe(&readers, reads, frames, watched, busy))
        }
    }

    /// Base address and file name of the module that contains `address`.
    fn module_of(address: u64) -> Option<(u64, String)> {
        let mut module = HMODULE::default();
        let flags =
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
        // SAFETY: with FROM_ADDRESS the "name" is only used as an address.
        unsafe { GetModuleHandleExW(flags, PCWSTR(address as *const u16), &mut module) }.ok()?;
        let mut path = [0u16; 512];
        // SAFETY: `path` is a valid buffer.
        let len = unsafe { GetModuleFileNameW(Some(module), &mut path) } as usize;
        let path = String::from_utf16_lossy(&path[..len.min(path.len())]);
        let name = path.rsplit(['\\', '/']).next().unwrap_or_default();
        Some((module.0 as u64, name.to_owned()))
    }

    // ------------------------------------------------------------------------------------
    // Harmless hooks
    // ------------------------------------------------------------------------------------

    // Each forwarder jumps on to the address in its static, with every register and the stack as
    // the caller left them, so it fits any function.
    static INLINE_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
    static VTABLE_ORIGINAL: AtomicUsize = AtomicUsize::new(0);

    core::arch::global_asm!(
        ".globl fablex_canary_inline_forward",
        "fablex_canary_inline_forward:",
        "    jmp qword ptr [rip + {inline}]",
        ".globl fablex_canary_vtable_forward",
        "fablex_canary_vtable_forward:",
        "    jmp qword ptr [rip + {vtable}]",
        inline = sym INLINE_ORIGINAL,
        vtable = sym VTABLE_ORIGINAL,
    );

    extern "C" {
        fn fablex_canary_inline_forward();
        fn fablex_canary_vtable_forward();
    }

    /// Functions of the EXE that are at least 32 bytes long, starting after its entry point:
    /// start-up code, which rarely runs again.
    fn hook_candidates() -> Result<Vec<u64>, String> {
        const ERR: &str = "the EXE has no readable function table";
        // SAFETY: NULL asks for the EXE, which stays loaded.
        let base = unsafe { GetModuleHandleW(PCWSTR::null()) }
            .map_err(|e| e.to_string())?
            .0 as usize;
        // SAFETY: the headers of a loaded module are mapped and readable.
        let read_u32 = |rva: usize| unsafe { ((base + rva) as *const u32).read_unaligned() };
        let pe = read_u32(0x3C) as usize;
        // The optional header starts 24 bytes after the PE signature.
        let optional = pe + 24;
        let entry = read_u32(optional + 16);
        let image_size = read_u32(optional + 56) as usize;
        // Data directory 3 lists every function that has unwind data.
        let table = read_u32(optional + 112 + 3 * 8) as usize;
        let count = read_u32(optional + 112 + 3 * 8 + 4) as usize / 12;
        if table == 0 || count == 0 || table + count * 12 > image_size {
            return Err(ERR.to_owned());
        }
        let row = |i: usize| (read_u32(table + i * 12), read_u32(table + i * 12 + 4));
        // The table is sorted by address.
        let (mut low, mut high) = (0, count);
        while low < high {
            let middle = (low + high) / 2;
            if row(middle).0 <= entry {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        let found: Vec<u64> = (low..count)
            .chain(0..low.saturating_sub(1))
            .take(4096)
            .map(row)
            // A function starts at a multiple of 16; the split-off parts of one often do not.
            .filter(|(begin, end)| begin % 16 == 0 && end.saturating_sub(*begin) >= 32)
            .take(MAX_CANDIDATES)
            .map(|(begin, _)| base as u64 + u64::from(begin))
            .collect();
        if found.is_empty() {
            Err(ERR.to_owned())
        } else {
            Ok(found)
        }
    }

    /// Patches the first function that takes a hook. Returns its address.
    fn hook_one(backend: &dyn HookBackend, candidates: &[u64]) -> Result<u64, String> {
        let mut last = String::new();
        for &target in candidates {
            let forward = fablex_canary_inline_forward as *const () as usize;
            match backend.create(target as usize, forward) {
                Ok(original) => {
                    INLINE_ORIGINAL.store(original, Ordering::SeqCst);
                    backend.enable(target as usize)?;
                    return Ok(target);
                }
                Err(e) => last = e,
            }
        }
        Err(format!("no function could be hooked: {last}"))
    }

    fn write_slot(slot: u64, value: usize) -> Result<(), String> {
        let address = slot as *const core::ffi::c_void;
        let mut old = PAGE_PROTECTION_FLAGS::default();
        // SAFETY: `slot` is an aligned, mapped vtable entry. The write is one atomic store, and
        // the page gets its old protection back.
        unsafe {
            VirtualProtect(address, 8, PAGE_READWRITE, &mut old).map_err(|e| e.to_string())?;
            (*(slot as *const AtomicUsize)).store(value, Ordering::SeqCst);
            let mut ignored = PAGE_PROTECTION_FLAGS::default();
            let _ = VirtualProtect(address, 8, old, &mut ignored);
        }
        Ok(())
    }

    /// Points one vtable entry at the forwarder. Returns the function behind it.
    fn hook_slot(slot: u64) -> Result<u64, String> {
        // SAFETY: `slot` is an aligned, mapped vtable entry.
        let original = unsafe { (*(slot as *const AtomicUsize)).load(Ordering::SeqCst) };
        VTABLE_ORIGINAL.store(original, Ordering::SeqCst);
        write_slot(slot, fablex_canary_vtable_forward as *const () as usize)?;
        Ok(original as u64)
    }

    /// First entry of a vtable the explorer found in the EXE. `Ok(None)` while it still looks.
    fn find_slot() -> Result<Option<u64>, String> {
        const NONE: &str = "no C++ class with virtual functions found in this EXE";
        let explorer = crate::explorer_window::current().ok_or(NONE)?;
        let types = explorer.types("");
        if explorer.indexing() {
            return Ok(None);
        }
        types
            .iter()
            .filter(|t| t.slot_count > 0)
            .find_map(|t| t.vtable.filter(|address| address % 8 == 0))
            .map(Some)
            .ok_or_else(|| NONE.to_owned())
    }

    // ------------------------------------------------------------------------------------
    // The cases
    // ------------------------------------------------------------------------------------

    #[derive(Clone, Copy)]
    enum Hook {
        Inline { target: u64 },
        Vtable { slot: u64, original: u64 },
    }

    impl Hook {
        const fn case(self) -> &'static str {
            match self {
                Self::Inline { .. } => CASE_INLINE,
                Self::Vtable { .. } => CASE_VTABLE,
            }
        }

        const fn watched(self) -> u64 {
            match self {
                Self::Inline { target } => target,
                Self::Vtable { original, .. } => original,
            }
        }

        fn remove(self) -> Result<(), String> {
            match self {
                Self::Inline { target } => backend().disable(target as usize),
                Self::Vtable { slot, original } => write_slot(slot, original as usize),
            }
        }
    }

    struct Run {
        hook: Hook,
        watch: Watch,
        since: u64,
    }

    static RUN: Mutex<Option<Run>> = Mutex::new(None);

    fn backend() -> Box<dyn HookBackend> {
        platform_backend_for(crate::core_runtime::active())
    }

    pub(super) fn step(frame: u64) {
        if frame < START_FRAME {
            return;
        }
        let mut run = RUN.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(current) = run.as_ref() {
            if frame.saturating_sub(current.since) < WATCH_FRAMES {
                return;
            }
            current.watch.stop();
            if !current.watch.is_finished() {
                return;
            }
            let case = current.hook.case();
            let result = current
                .hook
                .remove()
                .and(current.watch.detail(WATCH_FRAMES));
            *run = None;
            match result {
                Ok(detail) => runtime_result(case, Status::Pass, &detail, frame),
                Err(detail) => runtime_result(case, Status::Fail, &detail, frame),
            }
            return;
        }
        if waits_for(CASE_INLINE) {
            if crate::addressing::game_hooks_blocked() {
                let detail = "`[safety] block_game_hooks` is on";
                runtime_result(CASE_INLINE, Status::Skip, detail, frame);
                return;
            }
            mark_started(CASE_INLINE, frame);
            let hook = hook_candidates()
                .and_then(|candidates| hook_one(&*backend(), &candidates))
                .map(|target| Hook::Inline { target });
            *run = begin(CASE_INLINE, hook, frame);
        } else if waits_for(CASE_VTABLE) {
            let slot = match find_slot() {
                Ok(Some(slot)) => slot,
                Ok(None) => return,
                Err(detail) => {
                    runtime_result(CASE_VTABLE, Status::Skip, &detail, frame);
                    return;
                }
            };
            mark_started(CASE_VTABLE, frame);
            let hook = hook_slot(slot).map(|original| Hook::Vtable { slot, original });
            *run = begin(CASE_VTABLE, hook, frame);
        }
    }

    fn begin(case: &str, hook: Result<Hook, String>, frame: u64) -> Option<Run> {
        let result = hook.and_then(|hook| match Watch::start(hook.watched()) {
            Ok(watch) => Ok(Run {
                hook,
                watch,
                since: frame,
            }),
            Err(e) => hook.remove().and(Err(e)),
        });
        result
            .map_err(|detail| runtime_result(case, Status::Fail, &detail, frame))
            .ok()
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::hint::black_box;

        /// The tests share the breakpoint register and the forwarders.
        static SERIAL: Mutex<()> = Mutex::new(());

        #[inline(never)]
        extern "C" fn patched(a: u64, b: u64) -> u64 {
            black_box(black_box(a).wrapping_mul(31).wrapping_add(black_box(b)) ^ 0x5A5A)
        }

        #[inline(never)]
        extern "C" fn virtual_function(a: u64) -> u64 {
            black_box(black_box(a).wrapping_mul(7).wrapping_add(black_box(3)) ^ 0x1111)
        }

        /// Runs `body` over and over in another thread while a watch is on `address`.
        fn watch_while(address: u64, body: impl Fn() + Send + 'static) -> String {
            let stop = Arc::new(AtomicBool::new(false));
            let worker = {
                let stop = Arc::clone(&stop);
                std::thread::spawn(move || {
                    while !stop.load(Ordering::Acquire) {
                        body();
                        std::thread::sleep(Duration::from_millis(1));
                    }
                })
            };
            let watch = Watch::start(address).unwrap();
            std::thread::sleep(Duration::from_millis(400));
            watch.stop();
            while !watch.is_finished() {
                std::thread::sleep(Duration::from_millis(5));
            }
            stop.store(true, Ordering::Release);
            worker.join().unwrap();
            let watched = watch.watched.load(Ordering::Relaxed);
            assert!(watched > 0, "no thread was watched");
            // In a test, the reader and the watcher are the same module, so count directly.
            format!("reads={}", READS.load(Ordering::Acquire))
        }

        fn sum_bytes(address: u64) {
            let sum: u64 = (0..8)
                // SAFETY: the bytes are code of this test program.
                .map(|i| u64::from(unsafe { ((address + i) as *const u8).read_volatile() }))
                .sum();
            black_box(sum);
        }

        #[test]
        fn reading_a_patched_function_is_seen_and_running_it_is_not() {
            let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
            let target = patched as *const () as u64;
            let expected = patched(5, 6);
            let backend = crate::addressing::platform_backend();
            assert_eq!(hook_one(&*backend, &[target]).unwrap(), target);
            assert_eq!(patched(5, 6), expected, "the hook calls the original");
            let address = target & !7;
            let ran = watch_while(address, move || {
                assert_eq!(patched(5, 6), expected);
            });
            assert_eq!(ran, "reads=0");
            let read = watch_while(address, move || sum_bytes(address));
            assert_ne!(read, "reads=0");
            backend.disable(target as usize).unwrap();
            assert_eq!(patched(5, 6), expected);
        }

        /// Removing the breakpoint while a thread hits it must not crash that thread.
        #[test]
        fn removing_the_breakpoint_under_a_constant_reader_is_safe() {
            let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
            let address = virtual_function as *const () as u64 & !7;
            for _ in 0..200 {
                let stop = Arc::new(AtomicBool::new(false));
                let id = Arc::new(AtomicU64::new(0));
                let worker = {
                    let (stop, id) = (Arc::clone(&stop), Arc::clone(&id));
                    std::thread::spawn(move || {
                        // SAFETY: plain call.
                        id.store(
                            u64::from(unsafe { GetCurrentThreadId() }),
                            Ordering::Release,
                        );
                        while !stop.load(Ordering::Acquire) {
                            sum_bytes(address);
                        }
                    })
                };
                while id.load(Ordering::Acquire) == 0 {
                    std::thread::yield_now();
                }
                let thread = id.load(Ordering::Acquire) as u32;
                Watch::install_handler();
                for _ in 0..20 {
                    activate(address);
                    set_breakpoint(thread, Some(address));
                    std::thread::yield_now();
                    ACTIVE.store(false, Ordering::Release);
                    set_breakpoint(thread, None);
                }
                stop.store(true, Ordering::Release);
                worker.join().unwrap();
            }
        }

        #[test]
        fn a_vtable_entry_forwards_and_comes_back() {
            let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
            static VTABLE: AtomicUsize = AtomicUsize::new(0);
            let original = virtual_function as *const () as usize;
            VTABLE.store(original, Ordering::SeqCst);
            let call = || {
                // SAFETY: the entry holds `virtual_function` or the forwarder to it.
                let f: extern "C" fn(u64) -> u64 =
                    unsafe { std::mem::transmute(VTABLE.load(Ordering::SeqCst)) };
                f(black_box(9))
            };
            let slot = std::ptr::from_ref(&VTABLE) as u64;
            assert_eq!(hook_slot(slot).unwrap(), original as u64);
            assert_ne!(VTABLE.load(Ordering::SeqCst), original);
            assert_eq!(call(), virtual_function(9));
            write_slot(slot, original).unwrap();
            assert_eq!(VTABLE.load(Ordering::SeqCst), original);
        }

        #[test]
        fn the_exe_offers_functions_to_hook() {
            let found = hook_candidates().unwrap();
            assert!(!found.is_empty() && found.len() <= MAX_CANDIDATES);
            let exe = module_of(found[0]).unwrap();
            assert!(exe.1.to_ascii_lowercase().ends_with(".exe"), "{exe:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{describe, is_our_breakpoint};

    #[test]
    fn a_hit_is_ours_even_when_the_breakpoint_just_changed() {
        const OURS: [u64; 2] = [0x1000, 0x2000];
        const STEP: u64 = 1 << 14;
        // A normal hit, and one of the address watched before.
        assert!(is_our_breakpoint(0x1000, 1, OURS, false));
        assert!(is_our_breakpoint(0x2000, 1, OURS, false));
        // Removed or set again while the hit was on its way.
        assert!(is_our_breakpoint(0, 0, OURS, true));
        assert!(is_our_breakpoint(0x1000, 0, OURS, true));
        // The same registers long after are not ours, for example an `int1` of the game.
        assert!(!is_our_breakpoint(0, 0, OURS, false));
        assert!(!is_our_breakpoint(0x1000, 0, OURS, false));
        // Someone else's breakpoint or single step, also right after a change.
        assert!(!is_our_breakpoint(0x3000, 1, OURS, true));
        assert!(!is_our_breakpoint(0, 0b10, OURS, true));
        assert!(!is_our_breakpoint(0, STEP, OURS, true));
        // Nothing was watched yet.
        assert!(!is_our_breakpoint(0, 1, [0, 0], false));
    }

    #[test]
    fn the_detail_names_readers_and_gaps() {
        assert_eq!(
            describe(&[], 0, 300, 40, 0),
            "no reads seen in 300 frames; 40 threads watched"
        );
        let readers = ["Game.exe+0x1234".to_owned(), "guard.dll+0x10".to_owned()];
        assert_eq!(
            describe(&readers, 52, 300, 40, 2),
            "reads seen from Game.exe+0x1234, guard.dll+0x10 (52 reads); 40 threads watched, \
             2 not watched because they use the breakpoint register themselves"
        );
    }
}
