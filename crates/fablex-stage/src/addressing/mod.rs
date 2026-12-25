//! Host-side address library and hook registry.
//!
//! Loads the ID table (the newer of `FableExtMods/_bin/fablex-ids.json` and the
//! bundled `fablex-ids.bundled.json`, see [`fablex_addrlib::installed`]), resolves every ID for
//! the running build, and owns every hook mods install, so plugins never ship their
//! own scanner or hook library.
//!
//! Native plugins own their target exclusively; a second request is refused with a
//! conflict naming the owner. Script (Lua) hooks use a dynamic W^X stub pool and a
//! register- and stack-preserving Windows x64 trampoline (`#269`, `#270`) that carries
//! up to eight arguments (`ptr`, `int`, `f32`, `f64`, `bool`) and typed returns, allows
//! unlimited distinct targets, and chains multiple Lua mods on the same target in load order.

use std::collections::BTreeMap;
#[cfg(all(windows, target_arch = "x86_64"))]
use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;

use arc_swap::ArcSwap;
use fablex_addrlib::{
    resolve_with_policy, select_installed_table, Addressing, CodeState, FieldRef, FieldSpec,
    FunctionPrototype, HookArgValue, HookError, IdKind, IdTable, PathArg, PeImage, RawCallFrame,
    Resolution, ResolveFailure, ResolveOptions, ResolvePolicy, ScriptHookInstall, ScriptedHookFn,
    SuccessReturn, BUNDLED_ID_TABLE_FILE, ID_TABLE_FILE, MAX_SCRIPT_HOOK_ARGS,
};

/// Maximum scoped worker threads used by startup signature scans inside the game's first
/// call (`#289` / `sledgehammer#140`). Kept low so game initialization is not starved.
pub const DEFAULT_RESOLVE_MAX_THREADS: usize = 4;
use fablex_bridge_api::{GameBuildInfo, MemoryAccess, ModSide};
use fablex_scene::required_ids::{apply_required_ids, RequiredIdsOutcome};
use fablex_scene::safety_config::{read_config_text, SafetySwitches};
use fablex_scene::ResolvedMod;

/// Path of the standalone ID table relative to `FableExtMods/`.
pub const ID_TABLE_RELATIVE_PATH: &str = "_bin/fablex-ids.json";

/// Platform hook engine.
///
/// Detours are never freed while the game runs: removing a hook only disables it,
/// so a game thread that is still inside a hook (or its trampoline) when a mod is
/// unloaded keeps running valid code. Re-hooking the same target re-enables the
/// existing detour.
pub trait HookBackend: Send + Sync {
    /// Creates a (disabled) detour from `target` to `detour`; returns the
    /// trampoline that runs the original code.
    fn create(&self, target: usize, detour: usize) -> Result<usize, String>;
    /// Enables a detour created with [`Self::create`].
    fn enable(&self, target: usize) -> Result<(), String>;
    /// Disables the detour on `target`, restoring the original bytes.
    fn disable(&self, target: usize) -> Result<(), String>;
}

/// Backend for platforms without a hook engine: every install is refused.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnsupportedBackend;

impl HookBackend for UnsupportedBackend {
    fn create(&self, _target: usize, _detour: usize) -> Result<usize, String> {
        Err("function hooks are only available on Windows x64".to_owned())
    }
    fn enable(&self, _target: usize) -> Result<(), String> {
        Err("function hooks are only available on Windows x64".to_owned())
    }
    fn disable(&self, _target: usize) -> Result<(), String> {
        Ok(())
    }
}

/// Refuses every hook because the player set `[safety] block_game_hooks` (`#122`). Mods that need
/// a hook get the message; everything else works as usual.
#[derive(Debug, Default, Clone, Copy)]
pub struct BlockedBackend;

impl BlockedBackend {
    const MESSAGE: &'static str =
        "hooks in the game's code are switched off (`[safety] block_game_hooks` in fablex.toml)";
}

impl HookBackend for BlockedBackend {
    fn create(&self, _target: usize, _detour: usize) -> Result<usize, String> {
        Err(Self::MESSAGE.to_owned())
    }
    fn enable(&self, _target: usize) -> Result<(), String> {
        Err(Self::MESSAGE.to_owned())
    }
    fn disable(&self, _target: usize) -> Result<(), String> {
        Ok(())
    }
}

/// MinHook-based backend used in the game process.
#[cfg(windows)]
#[derive(Debug, Default, Clone, Copy)]
pub struct MinHookBackend;

#[cfg(windows)]
impl HookBackend for MinHookBackend {
    #[allow(unsafe_code)]
    fn create(&self, target: usize, detour: usize) -> Result<usize, String> {
        use minhook::MinHook;
        // SAFETY: `target` is an executable address validated by the registry and
        // `detour` an `extern "C"` function supplied by the host or a plugin.
        let trampoline = unsafe {
            MinHook::create_hook(
                target as *mut core::ffi::c_void,
                detour as *mut core::ffi::c_void,
            )
        }
        .map_err(|e| format!("MH_CreateHook failed: {e:?}"))?;
        Ok(trampoline as usize)
    }

    #[allow(unsafe_code)]
    fn enable(&self, target: usize) -> Result<(), String> {
        use minhook::MinHook;
        // SAFETY: Enabling a hook created by `create`; MinHook suspends other threads
        // while patching.
        unsafe { MinHook::enable_hook(target as *mut core::ffi::c_void) }
            .map_err(|e| format!("MH_EnableHook failed: {e:?}"))
    }

    #[allow(unsafe_code)]
    fn disable(&self, target: usize) -> Result<(), String> {
        use minhook::MinHook;
        // SAFETY: Disabling a hook this backend created; the trampoline stays allocated.
        unsafe { MinHook::disable_hook(target as *mut core::ffi::c_void) }
            .map_err(|e| format!("MH_DisableHook failed: {e:?}"))
    }
}

/// Returns the hook backend for this platform.
#[must_use]
pub fn platform_backend() -> Box<dyn HookBackend> {
    #[cfg(windows)]
    {
        Box::new(MinHookBackend)
    }
    #[cfg(not(windows))]
    {
        Box::new(UnsupportedBackend)
    }
}

/// [`HookBackend`] on Sledgehammer's hook engine (`sledgehammer-hook`), used when
/// `[core] runtime = "sledgehammer"`.
///
/// On Windows x64 that engine is MinHook too, sharing its process-wide state with
/// `MinHookBackend`, and it also logs when a target already starts with another
/// tool's jump. Its errors become the same strings the registry logs today.
pub struct SledgehammerHooks(Box<dyn sledgehammer_hook::HookBackend>);

impl SledgehammerHooks {
    /// Sledgehammer's hook engine for this platform.
    #[must_use]
    pub fn platform() -> Self {
        Self(sledgehammer_hook::platform_backend())
    }

    /// Wraps a given Sledgehammer backend (tests use a recording one).
    #[must_use]
    pub fn new(backend: Box<dyn sledgehammer_hook::HookBackend>) -> Self {
        Self(backend)
    }
}

impl std::fmt::Debug for SledgehammerHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SledgehammerHooks")
    }
}

impl HookBackend for SledgehammerHooks {
    fn create(&self, target: usize, detour: usize) -> Result<usize, String> {
        self.0
            .create(target, detour)
            .map_err(|e| e.message().to_owned())
    }
    fn enable(&self, target: usize) -> Result<(), String> {
        self.0.enable(target).map_err(|e| e.message().to_owned())
    }
    fn disable(&self, target: usize) -> Result<(), String> {
        self.0.disable(target).map_err(|e| e.message().to_owned())
    }
}

/// Returns the hook backend for `runtime`: Sledgehammer's ([`SledgehammerHooks`]) when
/// `runtime` runs the hooks part on Sledgehammer, otherwise FableExt's own
/// ([`platform_backend`]).
#[must_use]
pub fn platform_backend_for(runtime: crate::CoreRuntime) -> Box<dyn HookBackend> {
    if runtime.runs_on_sledgehammer(crate::SledgehammerPart::Hooks) {
        Box::new(SledgehammerHooks::platform())
    } else {
        platform_backend()
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[allow(unsafe_code)]
pub(crate) unsafe fn call_original_with_frame(
    original: usize,
    frame: *mut fablex_addrlib::RawCallFrame,
) {
    // SAFETY: Caller passes a valid original trampoline and mutable `RawCallFrame`.
    unsafe { x64_thunk::fablex_call_original_with_frame(original, frame) }
}

/// Runs the game function at `target` with `frame`, naming `caller` if it crashes.
#[cfg(all(windows, target_arch = "x86_64"))]
#[allow(unsafe_code)]
fn call_game_function(caller: &str, target: usize, frame: &mut RawCallFrame) -> Result<(), String> {
    let caller = std::ffi::CString::new(caller).map_err(|e| e.to_string())?;
    let status =
        crate::native_loader::call_closure_seh_guarded(&caller, c"game_function_call", || {
            // SAFETY: `target` is inside the game's code (`validate_target`), `frame` lives
            // for the call and was filled from the ID's prototype. That the prototype
            // matches the real function is the table's promise; nothing here can check it.
            unsafe { x64_thunk::fablex_call_original_with_frame(target, frame) };
            0
        });
    if status == 0 {
        Ok(())
    } else {
        Err("the call did not finish".to_owned())
    }
}

/// There is no game code to run on other platforms.
#[cfg(not(all(windows, target_arch = "x86_64")))]
fn call_game_function(
    _caller: &str,
    _target: usize,
    _frame: &mut RawCallFrame,
) -> Result<(), String> {
    Err("this platform has no game code".to_owned())
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[allow(unsafe_code)]
mod x64_thunk {
    use core::arch::global_asm;
    use fablex_addrlib::RawCallFrame;

    // Compile-time layout guards matching the offsets in the assembly below.
    const _: () = assert!(core::mem::size_of::<RawCallFrame>() == 0x70);
    const _: () = assert!(core::mem::offset_of!(RawCallFrame, ints) == 0x00);
    const _: () = assert!(core::mem::offset_of!(RawCallFrame, floats) == 0x40);
    const _: () = assert!(core::mem::offset_of!(RawCallFrame, ret_int) == 0x60);
    const _: () = assert!(core::mem::offset_of!(RawCallFrame, ret_float) == 0x68);

    extern "C" {
        pub(super) fn fablex_script_hook_entry();
        pub(super) fn fablex_call_original_with_frame(original: usize, frame: *mut RawCallFrame);
    }

    global_asm!(
        ".globl fablex_script_hook_entry",
        ".seh_proc fablex_script_hook_entry",
        "fablex_script_hook_entry:",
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
        ".globl fablex_call_original_with_frame",
        ".seh_proc fablex_call_original_with_frame",
        "fablex_call_original_with_frame:",
        "    push rbx",
        "    .seh_pushreg rbx",
        "    sub rsp, 0x40",
        "    .seh_stackalloc 0x40",
        "    .seh_endprologue",
        "    mov r10, rcx",
        "    mov rbx, rdx",
        "    mov rax, qword ptr [rbx + 0x20]",
        "    mov qword ptr [rsp + 0x20], rax",
        "    mov rax, qword ptr [rbx + 0x28]",
        "    mov qword ptr [rsp + 0x28], rax",
        "    mov rax, qword ptr [rbx + 0x30]",
        "    mov qword ptr [rsp + 0x30], rax",
        "    mov rax, qword ptr [rbx + 0x38]",
        "    mov qword ptr [rsp + 0x38], rax",
        "    mov rcx, qword ptr [rbx + 0x00]",
        "    mov rdx, qword ptr [rbx + 0x08]",
        "    mov r8,  qword ptr [rbx + 0x10]",
        "    mov r9,  qword ptr [rbx + 0x18]",
        "    movq xmm0, qword ptr [rbx + 0x40]",
        "    movq xmm1, qword ptr [rbx + 0x48]",
        "    movq xmm2, qword ptr [rbx + 0x50]",
        "    movq xmm3, qword ptr [rbx + 0x58]",
        "    call r10",
        "    mov qword ptr [rbx + 0x60], rax",
        "    movq qword ptr [rbx + 0x68], xmm0",
        "    add rsp, 0x40",
        "    pop rbx",
        "    ret",
        ".seh_endproc",
        dispatch = sym super::fablex_script_hook_dispatch,
    );

    /// Allocates one 4 KiB W^X page containing 128 x64 stubs (`movabs r10, slot_id; movabs r11, entry; jmp r11`).
    pub(super) fn allocate_stub_page(first_slot_id: usize) -> Result<Vec<(usize, usize)>, String> {
        use windows::Win32::System::Diagnostics::Debug::FlushInstructionCache;
        use windows::Win32::System::Memory::{
            VirtualAlloc, VirtualProtect, MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READ,
            PAGE_PROTECTION_FLAGS, PAGE_READWRITE,
        };
        use windows::Win32::System::Threading::GetCurrentProcess;

        const PAGE_SIZE: usize = 4096;
        const STUB_STRIDE: usize = 32;
        const STUBS_PER_PAGE: usize = PAGE_SIZE / STUB_STRIDE; // 128

        // SAFETY: Allocates one private 4 KiB RW page for stub generation before flipping to RX.
        let base =
            unsafe { VirtualAlloc(None, PAGE_SIZE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) };
        if base.is_null() {
            return Err("VirtualAlloc failed for script hook stub pool".to_owned());
        }
        let entry_addr = (fablex_script_hook_entry as *const () as usize) as u64;
        let mut stubs = Vec::with_capacity(STUBS_PER_PAGE);
        for i in 0..STUBS_PER_PAGE {
            let slot_id = first_slot_id + i;
            let offset = i * STUB_STRIDE;
            let mut code = [0xCCu8; STUB_STRIDE];
            // movabs r10, slot_id
            code[0] = 0x49;
            code[1] = 0xBA;
            code[2..10].copy_from_slice(&(slot_id as u64).to_le_bytes());
            // movabs r11, entry_addr
            code[10] = 0x49;
            code[11] = 0xBB;
            code[12..20].copy_from_slice(&entry_addr.to_le_bytes());
            // jmp r11
            code[20] = 0x41;
            code[21] = 0xFF;
            code[22] = 0xE3;
            // SAFETY: `offset + STUB_STRIDE <= PAGE_SIZE` inside freshly allocated `base`.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    code.as_ptr(),
                    (base as *mut u8).add(offset),
                    STUB_STRIDE,
                );
            }
            stubs.push((slot_id, base as usize + offset));
        }
        let mut old_protect = PAGE_PROTECTION_FLAGS(0);
        // SAFETY: Flipping the freshly populated page from RW to RX (W^X).
        unsafe { VirtualProtect(base, PAGE_SIZE, PAGE_EXECUTE_READ, &mut old_protect) }
            .map_err(|e| format!("VirtualProtect(PAGE_EXECUTE_READ) failed: {e}"))?;
        // SAFETY: Flush instruction cache for the newly executable stub page.
        let _ = unsafe { FlushInstructionCache(GetCurrentProcess(), Some(base), PAGE_SIZE) };
        Ok(stubs)
    }
}

/// One script callback in a target's load-ordered hook chain (`#270`).
#[derive(Clone)]
#[cfg_attr(not(all(windows, target_arch = "x86_64")), allow(dead_code))]
struct ScriptChainEntry {
    handle: u64,
    mod_id: String,
    load_order_index: usize,
    callback: ScriptedHookFn,
}

impl std::fmt::Debug for ScriptChainEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptChainEntry")
            .field("handle", &self.handle)
            .field("mod_id", &self.mod_id)
            .field("load_order_index", &self.load_order_index)
            .finish_non_exhaustive()
    }
}

/// Lock-free snapshot read on every hooked call (`#270`).
#[derive(Clone)]
#[cfg_attr(not(all(windows, target_arch = "x86_64")), allow(dead_code))]
struct SlotSnapshot {
    prototype: FunctionPrototype,
    entries: Vec<ScriptChainEntry>,
}

/// One dynamic script hook slot permanently associated with a hooked target so in-flight
/// game threads always see a valid trampoline even after unhooking.
#[cfg_attr(not(all(windows, target_arch = "x86_64")), allow(dead_code))]
struct SlotState {
    original: usize,
    snapshot: ArcSwap<SlotSnapshot>,
}

#[derive(Default)]
struct SlotPool {
    slots: Vec<Arc<SlotState>>,
    by_target: BTreeMap<u64, usize>,
    #[cfg(all(windows, target_arch = "x86_64"))]
    free_stubs: VecDeque<(usize, usize)>,
    #[cfg(all(windows, target_arch = "x86_64"))]
    next_stub_slot_id: usize,
}

impl SlotPool {
    fn pop_stub(&mut self) -> Result<(usize, usize), HookError> {
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            if self.free_stubs.is_empty() {
                let page = x64_thunk::allocate_stub_page(self.next_stub_slot_id)
                    .map_err(HookError::Backend)?;
                self.next_stub_slot_id += page.len();
                self.free_stubs.extend(page);
            }
            Ok(self.free_stubs.pop_front().expect("stub page non-empty"))
        }
        #[cfg(not(all(windows, target_arch = "x86_64")))]
        {
            let slot_id = self.slots.len();
            Ok((slot_id, 0xF000_0000usize.wrapping_add(slot_id)))
        }
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    fn return_unused_stub(&mut self, stub: (usize, usize)) {
        self.free_stubs.push_front(stub);
    }

    #[cfg(not(all(windows, target_arch = "x86_64")))]
    fn return_unused_stub(&mut self, _stub: (usize, usize)) {}
}

/// Lock-free slot table read by `fablex_script_hook_dispatch` on the hot path.
static SLOT_TABLE: OnceLock<ArcSwap<Vec<Arc<SlotState>>>> = OnceLock::new();
/// Serializes dynamic slot allocation and `SLOT_TABLE` publication.
static SLOT_POOL: OnceLock<Mutex<SlotPool>> = OnceLock::new();

fn slot_table() -> &'static ArcSwap<Vec<Arc<SlotState>>> {
    SLOT_TABLE.get_or_init(|| ArcSwap::from_pointee(Vec::new()))
}

fn slot_pool() -> &'static Mutex<SlotPool> {
    SLOT_POOL.get_or_init(|| Mutex::new(SlotPool::default()))
}

fn slot_state(slot: usize) -> Option<Arc<SlotState>> {
    slot_table().load().get(slot).cloned()
}

fn slot_pool_has_target(target: u64) -> bool {
    slot_pool()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .by_target
        .contains_key(&target)
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[allow(unsafe_code)]
extern "C" fn fablex_script_hook_dispatch(slot: usize, frame: *mut RawCallFrame) {
    if frame.is_null() {
        return;
    }
    // SAFETY: `fablex_script_hook_entry` passes a valid stack-allocated `RawCallFrame`.
    let frame_ref = unsafe { &mut *frame };
    dispatch_slot_with_frame(slot, frame_ref, &|original, call_frame| {
        // SAFETY: `original` is the backend's trampoline and `call_frame` is valid for the call.
        unsafe { x64_thunk::fablex_call_original_with_frame(original, call_frame) };
    });
}

#[cfg_attr(not(all(windows, target_arch = "x86_64")), allow(dead_code))]
fn dispatch_slot_with_frame(
    slot: usize,
    frame: &mut RawCallFrame,
    call_original: &dyn Fn(usize, &mut RawCallFrame),
) {
    let Some(state) = slot_state(slot) else {
        return;
    };
    let snap = state.snapshot.load_full();
    if snap.entries.is_empty() {
        call_original(state.original, frame);
        return;
    }
    let proto = &snap.prototype;
    let initial_args = frame.decode_args(proto);
    let base_frame = *frame;
    let final_ret = run_script_chain(
        0,
        &initial_args,
        &snap.entries,
        proto,
        &base_frame,
        state.original,
        call_original,
    );
    frame.encode_return(proto, final_ret);
}

#[cfg_attr(not(all(windows, target_arch = "x86_64")), allow(dead_code))]
fn run_script_chain(
    idx: usize,
    args: &[HookArgValue],
    entries: &[ScriptChainEntry],
    proto: &FunctionPrototype,
    base_frame: &RawCallFrame,
    original: usize,
    call_original: &dyn Fn(usize, &mut RawCallFrame),
) -> HookArgValue {
    if idx >= entries.len() {
        let mut call_frame = *base_frame;
        call_frame.encode_args(proto, args);
        call_original(original, &mut call_frame);
        return call_frame.decode_return(proto);
    }
    // Remember the downstream result so a callback that panics after calling `original`
    // does not run downstream mods or the game function (and its side effects) a second time.
    let step_result = std::cell::Cell::new(None::<HookArgValue>);
    let next = |next_args: &[HookArgValue]| {
        let val = run_script_chain(
            idx + 1,
            next_args,
            entries,
            proto,
            base_frame,
            original,
            call_original,
        );
        step_result.set(Some(val));
        val
    };
    match catch_unwind(AssertUnwindSafe(|| (entries[idx].callback)(args, &next))) {
        Ok(val) => val,
        Err(_) => step_result.get().unwrap_or_else(|| next(args)),
    }
}

/// Finds the dynamic slot already bound to `target`, or allocates a new W^X stub and binds it.
fn bind_slot(
    target: u64,
    prototype: &FunctionPrototype,
    backend: &dyn HookBackend,
) -> Result<(usize, Arc<SlotState>), HookError> {
    let mut pool = slot_pool().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&idx) = pool.by_target.get(&target) {
        return Ok((idx, Arc::clone(&pool.slots[idx])));
    }
    let (slot_id, stub_addr) = pool.pop_stub()?;
    debug_assert_eq!(slot_id, pool.slots.len());
    let original = match backend.create(target as usize, stub_addr) {
        Ok(orig) => orig,
        Err(err) => {
            pool.return_unused_stub((slot_id, stub_addr));
            return Err(HookError::Backend(err));
        }
    };
    let state = Arc::new(SlotState {
        original,
        snapshot: ArcSwap::from_pointee(SlotSnapshot {
            prototype: prototype.clone(),
            entries: Vec::new(),
        }),
    });
    pool.slots.push(Arc::clone(&state));
    pool.by_target.insert(target, slot_id);
    slot_table().store(Arc::new(pool.slots.clone()));
    Ok((slot_id, state))
}

#[derive(Debug, Clone)]
enum HookKind {
    Native,
    Script { slot: usize },
}

impl HookKind {
    fn side(&self) -> ModSide {
        match self {
            Self::Native => ModSide::Native,
            Self::Script { .. } => ModSide::Lua,
        }
    }
}

#[derive(Debug, Clone)]
struct HookRecord {
    mod_id: String,
    target: u64,
    kind: HookKind,
}

#[derive(Debug)]
struct ScriptTargetState {
    slot: usize,
    prototype: FunctionPrototype,
    entries: Vec<ScriptChainEntry>,
}

#[derive(Debug, Default)]
struct HookState {
    next_handle: u64,
    by_handle: BTreeMap<u64, HookRecord>,
    native_by_target: BTreeMap<u64, u64>,
    script_by_target: BTreeMap<u64, ScriptTargetState>,
    /// Targets reserved by core for value pipeline seams (`target -> seam_id`).
    reserved_seams: BTreeMap<u64, String>,
}

/// Native detours ever created in this process: target -> (detour, trampoline).
/// Process-wide because the hook engine's state outlives a runtime reboot.
static NATIVE_CREATED: Mutex<BTreeMap<u64, (usize, usize)>> = Mutex::new(BTreeMap::new());

/// Resolved address library plus hook registry for the running game.
pub struct AddressingHost {
    resolution: Option<Resolution>,
    load_base: u64,
    code_ranges: Vec<(u64, u64)>,
    /// The game's DLLs that hold IDs, by file name ([`Self::resolve_libraries`]).
    libraries: BTreeMap<String, LoadedLibrary>,
    build: GameBuildInfo,
    table_path: PathBuf,
    backend: Box<dyn HookBackend>,
    hooks: Mutex<HookState>,
    /// IDs the table defines, with their `path_arg`.
    id_meta: BTreeMap<String, Option<PathArg>>,
    /// Function prototypes declared on IDs (`#269`).
    prototypes: BTreeMap<String, FunctionPrototype>,
    /// Optional return-value success checks declared on lifecycle IDs (`#273`).
    success_returns: BTreeMap<String, SuccessReturn>,
    /// `field_offset` IDs the table defines.
    field_meta: BTreeMap<String, FieldSpec>,
    /// The loaded ID table (for the explorer).
    table: Option<Arc<IdTable>>,
    /// Checked game memory for field accessors.
    memory: Option<Arc<dyn MemoryAccess>>,
}

impl std::fmt::Debug for AddressingHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AddressingHost")
            .field("load_base", &format_args!("{:#X}", self.load_base))
            .field("table_path", &self.table_path)
            .field(
                "resolved",
                &self.resolution.as_ref().map_or(0, |r| r.resolved.len()),
            )
            .finish_non_exhaustive()
    }
}

/// Where one of the game's DLLs is loaded.
#[derive(Debug)]
struct LoadedLibrary {
    base: u64,
    size: u64,
    sha256: String,
}

/// A copy of a DLL that the game has loaded, for [`AddressingHost::resolve_libraries`].
#[derive(Debug)]
pub struct LibraryImage {
    /// The loaded image.
    pub image: Vec<u8>,
    /// Its load address.
    pub base: u64,
    /// Lower-case hex SHA-256 of the file, or empty when it could not be read.
    pub sha256: String,
}

/// Inputs for [`AddressingHost::boot`].
#[derive(Debug)]
pub struct AddressingBoot<'a> {
    /// `FableExtMods/` directory.
    pub mods_dir: &'a Path,
    /// Running build identity (from the engine bridge).
    pub build: GameBuildInfo,
    /// Loader-mapped copy of the game image and its load base, when available.
    pub image: Option<(&'a [u8], u64)>,
}

impl AddressingHost {
    /// Loads the ID table and resolves every ID. Never fails: problems are returned
    /// as log messages and leave IDs unresolved, so mods fail narrowly (`FX-E304`).
    #[must_use]
    pub fn boot(input: AddressingBoot<'_>, backend: Box<dyn HookBackend>) -> (Self, Vec<String>) {
        let mut log = Vec::new();
        let selection = select_installed_table(&input.mods_dir.join("_bin"));
        log.extend(selection.log_lines());
        let (table, table_path) = match selection.table() {
            Some((t, _, path)) => (Some(t.clone()), path.to_path_buf()),
            None => {
                let path = input.mods_dir.join(ID_TABLE_RELATIVE_PATH);
                if selection.candidates.is_empty() {
                    log.push(format!(
                        "no address library table in {} ({} or {}); all IDs unresolved",
                        input.mods_dir.join("_bin").display(),
                        ID_TABLE_FILE,
                        BUNDLED_ID_TABLE_FILE
                    ));
                }
                (None, path)
            }
        };

        let mut code_ranges = Vec::new();
        let mut load_base = 0;
        let mut resolution = None;
        match input.image {
            Some((bytes, base)) => match PeImage::from_mapped(bytes, base) {
                Ok(image) => {
                    load_base = base;
                    code_ranges = code_ranges_of(&image, base);
                    if let Some(table) = &table {
                        let sha = input.build.exe_sha256.clone().unwrap_or_default();
                        let mut res =
                            resolve_file(table, None, &sha, &image, input.mods_dir, &mut log);
                        for (id, entry) in &table.ids {
                            if let Some(module) = &entry.module {
                                let attempts = vec![format!("{module} was not looked at yet")];
                                res.failed.insert(id.clone(), ResolveFailure { attempts });
                            }
                        }
                        resolution = Some(res);
                    }
                }
                Err(e) => log.push(format!("game image unreadable: {e}")),
            },
            None => {
                log.push("game image unavailable on this platform; all IDs unresolved".to_owned())
            }
        }

        let id_meta = table
            .as_ref()
            .map(|t| t.ids.iter().map(|(k, v)| (k.clone(), v.path_arg)).collect())
            .unwrap_or_default();
        let prototypes = table
            .as_ref()
            .map(|t| {
                t.ids
                    .iter()
                    .filter_map(|(k, v)| Some((k.clone(), v.prototype.clone()?)))
                    .collect()
            })
            .unwrap_or_default();
        let success_returns = table
            .as_ref()
            .map(|t| {
                t.ids
                    .iter()
                    .filter_map(|(k, v)| Some((k.clone(), v.success_return?)))
                    .collect()
            })
            .unwrap_or_default();
        let field_meta = table.as_ref().map(field_meta_of).unwrap_or_default();
        (
            Self {
                resolution,
                load_base,
                code_ranges,
                libraries: BTreeMap::new(),
                build: input.build,
                table_path,
                backend,
                hooks: Mutex::new(HookState {
                    next_handle: 1,
                    ..HookState::default()
                }),
                id_meta,
                prototypes,
                success_returns,
                field_meta,
                table: table.map(Arc::new),
                memory: None,
            },
            log,
        )
    }

    /// Resolves the IDs that the table has in DLLs of the game. `find` copies a loaded DLL by
    /// its file name in lower case; without one, the IDs in it stay unresolved.
    ///
    /// Call it after [`Self::boot`]. Returns log messages.
    pub fn resolve_libraries(
        &mut self,
        mods_dir: &Path,
        find: &mut dyn FnMut(&str) -> Option<LibraryImage>,
    ) -> Vec<String> {
        let mut log = Vec::new();
        let (Some(table), Some(all)) = (self.table.clone(), self.resolution.as_mut()) else {
            return log;
        };
        for module in table.modules() {
            let part = table.part(module);
            if part.ids.is_empty() {
                continue;
            }
            let library = find(module);
            let image = match &library {
                None => Err(format!("the game has not loaded {module} at start-up")),
                Some(lib) => PeImage::from_mapped(&lib.image, lib.base)
                    .map(|image| (lib, image))
                    .map_err(|e| format!("{module} is unreadable: {e}")),
            };
            let (lib, image) = match image {
                Ok(found) => found,
                Err(why) => {
                    log.push(format!(
                        "FX-E302: {why}. Its {} IDs are unresolved",
                        part.ids.len()
                    ));
                    for id in part.ids.into_keys() {
                        let attempts = vec![why.clone()];
                        all.failed.insert(id, ResolveFailure { attempts });
                    }
                    continue;
                }
            };
            let res = resolve_file(&part, Some(module), &lib.sha256, &image, mods_dir, &mut log);
            all.known_build &= res.known_build;
            for id in part.ids.keys() {
                all.failed.remove(id);
            }
            all.resolved.extend(res.resolved);
            all.failed.extend(res.failed);
            self.code_ranges.extend(code_ranges_of(&image, lib.base));
            self.libraries.insert(
                module.to_owned(),
                LoadedLibrary {
                    base: lib.base,
                    size: lib.image.len() as u64,
                    sha256: lib.sha256.clone(),
                },
            );
        }
        log
    }

    /// Load address of the game's DLL `module`, when it holds IDs and was found.
    #[must_use]
    pub fn library_base(&self, module: &str) -> Option<u64> {
        self.libraries.get(module).map(|lib| lib.base)
    }

    /// `true` when the table holds `id` back on the running build of the file it is in.
    #[must_use]
    pub fn is_held(&self, id: &str) -> bool {
        let Some(table) = &self.table else {
            return false;
        };
        let build = match table.ids.get(id).and_then(|e| e.module.as_deref()) {
            None => self
                .build
                .exe_sha256
                .as_ref()
                .and_then(|sha| table.builds.get(sha)),
            Some(module) => table
                .module_builds
                .get(module)
                .zip(self.libraries.get(module))
                .and_then(|(builds, lib)| builds.get(&lib.sha256)),
        };
        build.is_some_and(|b| b.held.contains(id))
    }

    /// Load address of the file that `id` is in.
    fn base_of(&self, id: &str) -> Option<u64> {
        let entry = self.table.as_ref().and_then(|t| t.ids.get(id));
        match entry.and_then(|e| e.module.as_deref()) {
            None => Some(self.load_base),
            Some(module) => self.library_base(module),
        }
    }

    /// Creates a host from an already computed resolution (tests and tools).
    #[must_use]
    pub fn from_parts(
        resolution: Option<Resolution>,
        load_base: u64,
        build: GameBuildInfo,
        backend: Box<dyn HookBackend>,
    ) -> Self {
        Self {
            resolution,
            load_base,
            code_ranges: Vec::new(),
            libraries: BTreeMap::new(),
            build,
            table_path: PathBuf::new(),
            backend,
            hooks: Mutex::new(HookState {
                next_handle: 1,
                ..HookState::default()
            }),
            id_meta: BTreeMap::new(),
            prototypes: BTreeMap::new(),
            success_returns: BTreeMap::new(),
            field_meta: BTreeMap::new(),
            table: None,
            memory: None,
        }
    }

    /// Records the ID table for hosts built with [`Self::from_parts`] (tests, the mock).
    #[must_use]
    pub fn with_table(mut self, table: IdTable) -> Self {
        self.id_meta = table
            .ids
            .iter()
            .map(|(k, v)| (k.clone(), v.path_arg))
            .collect();
        self.prototypes = table
            .ids
            .iter()
            .filter_map(|(k, v)| Some((k.clone(), v.prototype.clone()?)))
            .collect();
        self.success_returns = table
            .ids
            .iter()
            .filter_map(|(k, v)| Some((k.clone(), v.success_return?)))
            .collect();
        self.field_meta = field_meta_of(&table);
        self.table = Some(Arc::new(table));
        self
    }

    /// Gives field accessors checked access to game memory.
    #[must_use]
    pub fn with_memory(mut self, memory: Arc<dyn MemoryAccess>) -> Self {
        self.memory = Some(memory);
        self
    }

    /// The loaded ID table, if any.
    #[must_use]
    pub fn table(&self) -> Option<Arc<IdTable>> {
        self.table.clone()
    }

    /// File the ID table was read from (where one would be, if none is installed).
    #[must_use]
    pub fn table_path(&self) -> &Path {
        &self.table_path
    }

    /// Load base of the game image.
    #[must_use]
    pub const fn load_base(&self) -> u64 {
        self.load_base
    }

    /// Records ID definitions for hosts built with [`Self::from_parts`] (tests).
    #[must_use]
    pub fn with_id_meta(mut self, meta: BTreeMap<String, Option<PathArg>>) -> Self {
        self.id_meta = meta;
        self
    }

    /// `true` when the ID table defines `id` (resolved or not).
    #[must_use]
    pub fn id_defined(&self, id: &str) -> bool {
        self.id_meta.contains_key(id)
    }

    /// The `path_arg` of `id`, if the table gives one.
    #[must_use]
    pub fn path_arg(&self, id: &str) -> Option<PathArg> {
        self.id_meta.get(id).copied().flatten()
    }

    /// The `success_return` rule of `id`, if the table gives one (`#273`).
    #[must_use]
    pub fn success_return(&self, id: &str) -> Option<SuccessReturn> {
        self.success_returns.get(id).copied()
    }

    /// Records `success_return` rules for hosts built with [`Self::from_parts`] (tests).
    #[must_use]
    pub fn with_success_returns(mut self, rules: BTreeMap<String, SuccessReturn>) -> Self {
        self.success_returns = rules;
        self
    }

    /// The resolution, if a table and image were available.
    #[must_use]
    pub fn resolution(&self) -> Option<&Resolution> {
        self.resolution.as_ref()
    }

    /// Applies `requires_ids` narrow failure to `mods` (see `FX-E304`).
    #[must_use]
    pub fn filter_required_ids(&self, mods: Vec<ResolvedMod>) -> RequiredIdsOutcome {
        let label = self.resolution.as_ref().map_or_else(
            || "no address library loaded".to_owned(),
            Resolution::build_label,
        );
        apply_required_ids(mods, |id| self.is_resolved(id), &label)
    }

    /// How `id` resolved on this build: `table`, `cache` or `scan`, or why it failed.
    /// Used by the in-game self-test.
    pub fn resolved_source(&self, id: &str) -> Result<String, String> {
        let Some(res) = &self.resolution else {
            return Err("address library not loaded".to_owned());
        };
        if let Some(r) = res.resolved.get(id) {
            return Ok(match r.source {
                fablex_addrlib::ResolvedSource::Table => "table".to_owned(),
                fablex_addrlib::ResolvedSource::Cache => "cache".to_owned(),
                fablex_addrlib::ResolvedSource::Scan { .. } => "scan".to_owned(),
            });
        }
        Err(res.failed.get(id).map_or_else(
            || format!("ID '{id}' is not defined in the ID table"),
            fablex_addrlib::ResolveFailure::summary,
        ))
    }

    /// `true` when an ID table loaded (whether or not it knows this build).
    #[must_use]
    pub fn table_loaded(&self) -> bool {
        self.resolution.is_some()
    }

    fn validate_target(&self, target: u64) -> Result<(), HookError> {
        if target == 0 {
            return Err(HookError::InvalidTarget("null target".to_owned()));
        }
        if !self.code_ranges.is_empty()
            && !self
                .code_ranges
                .iter()
                .any(|(s, e)| target >= *s && target < *e)
        {
            return Err(HookError::InvalidTarget(format!(
                "{target:#X} is not inside the code of the game's EXE, or of a DLL that the ID table names"
            )));
        }
        Ok(())
    }

    /// Logs a new hook with its kind, so a log shows what FableExt changed in the game
    /// (`#122`). Every hook on a game function patches the start of that function.
    fn log_hook(&self, mod_id: &str, target: u64, callback: &str) {
        tracing::info!(
            target: "fablex-hooks",
            mod_id,
            kind = "inline",
            callback,
            "Hooked the game function at {}",
            self.place(target)
        );
    }

    /// `+0x1234` in the EXE, `game.dll+0x1234` in a DLL.
    fn place(&self, target: u64) -> String {
        let (name, base) = self
            .libraries
            .iter()
            .find(|(_, lib)| target >= lib.base && target - lib.base < lib.size)
            .map_or(("", self.load_base), |(name, lib)| {
                (name.as_str(), lib.base)
            });
        format!("{name}+{:#X}", target.wrapping_sub(base))
    }

    fn remove_locked(&self, state: &mut HookState, handle: u64) -> Result<(), HookError> {
        let Some(record) = state.by_handle.get(&handle).cloned() else {
            return Err(HookError::UnknownHandle(handle));
        };
        match record.kind {
            HookKind::Native => {
                self.backend
                    .disable(record.target as usize)
                    .map_err(HookError::Backend)?;
                state.by_handle.remove(&handle);
                state.native_by_target.remove(&record.target);
            }
            HookKind::Script { slot } => {
                let mut emptied = false;
                if let Some(chain) = state.script_by_target.get_mut(&record.target) {
                    chain.entries.retain(|e| e.handle != handle);
                    let snap = SlotSnapshot {
                        prototype: chain.prototype.clone(),
                        entries: chain.entries.clone(),
                    };
                    if let Some(st) = slot_state(slot) {
                        st.snapshot.store(Arc::new(snap));
                    }
                    emptied = chain.entries.is_empty();
                }
                if emptied {
                    self.backend
                        .disable(record.target as usize)
                        .map_err(HookError::Backend)?;
                    state.script_by_target.remove(&record.target);
                }
                state.by_handle.remove(&handle);
            }
        }
        Ok(())
    }

    /// Number of targets currently carrying at least one active script hook.
    #[must_use]
    pub fn active_script_targets(&self) -> usize {
        self.hooks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .script_by_target
            .len()
    }

    /// Lists `(mod_id, target)` for every active hook.
    #[must_use]
    pub fn active_hooks(&self) -> Vec<(String, u64)> {
        let state = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
        state
            .by_handle
            .values()
            .map(|r| (r.mod_id.clone(), r.target))
            .collect()
    }

    /// Reserves the resolved address of `id` for a core-managed value pipeline `seam`
    /// (`F-06`), refusing mod hooks on that target with [`HookError::Conflict`].
    pub fn reserve_seam_id(&self, id: &str, seam: &str) -> Result<u64, String> {
        let target = self.resolve_id(id)?;
        self.reserve_seam_target(target, seam);
        Ok(target)
    }
}

fn field_meta_of(table: &IdTable) -> BTreeMap<String, FieldSpec> {
    table
        .ids
        .iter()
        .filter(|(_, e)| e.kind == IdKind::FieldOffset)
        .filter_map(|(k, e)| Some((k.clone(), e.field.clone()?)))
        .collect()
}

impl Addressing for AddressingHost {
    fn resolve_id(&self, id: &str) -> Result<u64, String> {
        let Some(res) = &self.resolution else {
            return Err("address library not loaded".to_owned());
        };
        if self.field_meta.contains_key(id) {
            return Err(format!(
                "'{id}' is a field offset, not an address: read it with read_field/write_field"
            ));
        }
        if let Some(addr) = self.base_of(id).and_then(|base| res.address(id, base)) {
            return Ok(addr);
        }
        Err(res.failed.get(id).map_or_else(
            || format!("ID '{id}' is not defined in the ID table"),
            |f| f.summary(),
        ))
    }

    fn field(&self, id: &str) -> Result<FieldRef, String> {
        let Some(spec) = self.field_meta.get(id) else {
            return Err(if self.id_meta.contains_key(id) {
                format!("'{id}' is not a field_offset ID")
            } else {
                format!("ID '{id}' is not defined in the ID table")
            });
        };
        let Some(res) = &self.resolution else {
            return Err("address library not loaded".to_owned());
        };
        match res.rva(id) {
            Some(offset) => Ok(FieldRef {
                offset: offset.0,
                value_type: spec.value_type,
            }),
            None => Err(res.failed.get(id).map_or_else(
                || format!("field ID '{id}' did not resolve"),
                fablex_addrlib::ResolveFailure::summary,
            )),
        }
    }

    fn memory(&self) -> Option<Arc<dyn MemoryAccess>> {
        self.memory.clone()
    }

    fn build_info(&self) -> serde_json::Value {
        let mut info = serde_json::to_value(&self.build).unwrap_or_default();
        if let Some(obj) = info.as_object_mut() {
            if let Some(res) = &self.resolution {
                obj.insert("table_version".into(), res.table_version.into());
                obj.insert("known_build".into(), res.known_build.into());
                obj.insert("ids_resolved".into(), res.resolved.len().into());
                obj.insert("ids_failed".into(), res.failed.len().into());
            } else {
                obj.insert("table_version".into(), serde_json::Value::Null);
            }
        }
        info
    }

    fn prototype(&self, id: &str) -> Option<FunctionPrototype> {
        self.prototypes.get(id).cloned()
    }

    fn call_function(
        &self,
        caller: &str,
        id: &str,
        args: &[HookArgValue],
    ) -> Result<HookArgValue, String> {
        let target = self.resolve_id(id)?;
        let proto = self.prototypes.get(id).ok_or_else(|| {
            format!("cannot call '{id}': the ID has no `prototype` in the address table")
        })?;
        fablex_addrlib::check_call_args(id, proto, args)?;
        self.validate_target(target).map_err(|e| e.to_string())?;
        // FableExt's own lifecycle hooks sit on these (save, load, world loaded, tick), and
        // running one from a mod would fake a game event.
        let lifecycle = {
            let state = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
            state
                .native_by_target
                .get(&target)
                .and_then(|h| state.by_handle.get(h))
                .is_some_and(|r| r.mod_id == crate::lifecycle::LIFECYCLE_OWNER)
        };
        if lifecycle {
            return Err(format!(
                "cannot call '{id}': FableExt uses this function for its own events"
            ));
        }
        // No lock is held from here on: the function may be hooked, and a hook may call
        // back into this host.
        let _nested = fablex_addrlib::NestedCall::enter(id)?;
        let mut frame = RawCallFrame::default();
        frame.encode_args(proto, args);
        call_game_function(caller, target as usize, &mut frame)
            .map_err(|why| format!("cannot call '{id}': {why}"))?;
        Ok(frame.decode_return(proto))
    }

    fn hook_native(
        &self,
        mod_id: &str,
        target: u64,
        detour: usize,
    ) -> Result<(u64, usize), HookError> {
        if detour == 0 {
            return Err(HookError::InvalidTarget("null detour".to_owned()));
        }
        self.validate_target(target)?;
        let mut guard = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
        let state = &mut *guard;
        if let Some(seam) = state.reserved_seams.get(&target) {
            return Err(HookError::Conflict {
                target,
                owner: format!(
                    "fablex core (pipeline seam '{seam}'; use fablex.pipeline(\"{seam}\"))"
                ),
            });
        }
        if let Some(handle) = state.native_by_target.get(&target) {
            let owner = state.by_handle[handle].mod_id.clone();
            return Err(HookError::Conflict { target, owner });
        }
        if let Some(chain) = state.script_by_target.get(&target) {
            let owner = chain
                .entries
                .first()
                .map_or_else(|| "script".to_owned(), |e| e.mod_id.clone());
            return Err(HookError::Conflict { target, owner });
        }
        if slot_pool_has_target(target) {
            return Err(HookError::Backend(format!(
                "{target:#X} was hooked by a script earlier in this session; restart the game to hook it natively"
            )));
        }
        let original = {
            let mut created = NATIVE_CREATED.lock().unwrap_or_else(|e| e.into_inner());
            match created.get(&target) {
                Some(&(prev_detour, trampoline)) if prev_detour == detour => trampoline,
                Some(_) => {
                    return Err(HookError::Backend(format!(
                        "{target:#X} was hooked with a different detour earlier in this session; restart the game to change it"
                    )));
                }
                None => {
                    let trampoline = self
                        .backend
                        .create(target as usize, detour)
                        .map_err(HookError::Backend)?;
                    created.insert(target, (detour, trampoline));
                    trampoline
                }
            }
        };
        self.backend
            .enable(target as usize)
            .map_err(HookError::Backend)?;
        let handle = state.next_handle;
        state.next_handle += 1;
        state.by_handle.insert(
            handle,
            HookRecord {
                mod_id: mod_id.to_owned(),
                target,
                kind: HookKind::Native,
            },
        );
        state.native_by_target.insert(target, handle);
        self.log_hook(mod_id, target, "native");
        Ok((handle, original))
    }

    fn hook_scripted(
        &self,
        mod_id: &str,
        target: u64,
        load_order_index: usize,
        prototype: FunctionPrototype,
        callback: ScriptedHookFn,
    ) -> Result<ScriptHookInstall, HookError> {
        if prototype.args.len() > MAX_SCRIPT_HOOK_ARGS {
            return Err(HookError::UnsupportedPrototype(format!(
                "function takes {} arguments; Lua hooks support at most {MAX_SCRIPT_HOOK_ARGS} (use a Tier 3 native plugin)",
                prototype.args.len()
            )));
        }
        self.validate_target(target)?;
        let mut guard = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
        let state = &mut *guard;
        // No mod can have this name: a mod ID has no dot.
        let feeds_seams = mod_id == fablex_addrlib::VALUE_FEED_OWNER;
        if let Some(seam) = state.reserved_seams.get(&target).filter(|_| !feeds_seams) {
            return Err(HookError::Conflict {
                target,
                owner: format!(
                    "fablex core (pipeline seam '{seam}'; use fablex.pipeline(\"{seam}\"))"
                ),
            });
        }
        if let Some(handle) = state.native_by_target.get(&target) {
            let owner = state.by_handle[handle].mod_id.clone();
            return Err(HookError::Conflict { target, owner });
        }
        if NATIVE_CREATED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&target)
        {
            return Err(HookError::Backend(format!(
                "{target:#X} was hooked natively earlier in this session; restart the game to hook it from a script"
            )));
        }

        if let Some(chain) = state.script_by_target.get_mut(&target) {
            if chain.prototype != prototype {
                return Err(HookError::UnsupportedPrototype(format!(
                    "target {target:#X} is already hooked with prototype {:?}, cannot re-hook with {:?}",
                    chain.prototype, prototype
                )));
            }
            let mut existing_owners: Vec<String> = Vec::new();
            for entry in &chain.entries {
                if !existing_owners.contains(&entry.mod_id) {
                    existing_owners.push(entry.mod_id.clone());
                }
            }
            let handle = state.next_handle;
            state.next_handle += 1;
            let slot = chain.slot;
            chain.entries.push(ScriptChainEntry {
                handle,
                mod_id: mod_id.to_owned(),
                load_order_index,
                callback,
            });
            chain
                .entries
                .sort_by_key(|e| (e.load_order_index, e.handle));
            let snap = SlotSnapshot {
                prototype: chain.prototype.clone(),
                entries: chain.entries.clone(),
            };
            if let Some(st) = slot_state(slot) {
                st.snapshot.store(Arc::new(snap));
            }
            state.by_handle.insert(
                handle,
                HookRecord {
                    mod_id: mod_id.to_owned(),
                    target,
                    kind: HookKind::Script { slot },
                },
            );
            return Ok(ScriptHookInstall {
                handle,
                existing_owners,
            });
        }

        let (slot, st) = bind_slot(target, &prototype, self.backend.as_ref())?;
        let handle = state.next_handle;
        state.next_handle += 1;
        let entry = ScriptChainEntry {
            handle,
            mod_id: mod_id.to_owned(),
            load_order_index,
            callback,
        };
        // Publish the chain before enabling, so the first redirected call finds it.
        st.snapshot.store(Arc::new(SlotSnapshot {
            prototype: prototype.clone(),
            entries: vec![entry.clone()],
        }));
        if let Err(e) = self.backend.enable(target as usize) {
            st.snapshot.store(Arc::new(SlotSnapshot {
                prototype,
                entries: Vec::new(),
            }));
            return Err(HookError::Backend(e));
        }
        state.script_by_target.insert(
            target,
            ScriptTargetState {
                slot,
                prototype,
                entries: vec![entry],
            },
        );
        state.by_handle.insert(
            handle,
            HookRecord {
                mod_id: mod_id.to_owned(),
                target,
                kind: HookKind::Script { slot },
            },
        );
        self.log_hook(mod_id, target, "Lua");
        Ok(ScriptHookInstall {
            handle,
            existing_owners: Vec::new(),
        })
    }

    fn unhook(&self, mod_id: &str, handle: u64) -> Result<(), HookError> {
        let mut guard = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
        let state = &mut *guard;
        match state.by_handle.get(&handle) {
            Some(r) if r.mod_id == mod_id => self.remove_locked(state, handle),
            _ => Err(HookError::UnknownHandle(handle)),
        }
    }

    fn unhook_all(&self, mod_id: &str, side: ModSide) {
        let mut guard = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
        let state = &mut *guard;
        let handles: Vec<u64> = state
            .by_handle
            .iter()
            .filter(|(_, r)| r.mod_id == mod_id && r.kind.side() == side)
            .map(|(h, _)| *h)
            .collect();
        for h in handles {
            let _ = self.remove_locked(state, h);
        }
    }

    fn reserve_seam_target(&self, target: u64, seam: &str) {
        let mut guard = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
        let state = &mut *guard;
        state.reserved_seams.insert(target, seam.to_owned());
    }

    fn unreserve_seam_target(&self, target: u64) {
        let mut guard = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
        let state = &mut *guard;
        state.reserved_seams.remove(&target);
    }

    fn reserved_seam(&self, target: u64) -> Option<String> {
        let state = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
        state.reserved_seams.get(&target).cloned()
    }
}

impl AddressingHost {
    /// Removes every hook of every mod (shutdown, failed bootstrap).
    pub fn remove_all_hooks(&self) {
        let mut guard = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
        let state = &mut *guard;
        let handles: Vec<u64> = state.by_handle.keys().copied().collect();
        for h in handles {
            let _ = self.remove_locked(state, h);
        }
    }
}

impl Drop for AddressingHost {
    fn drop(&mut self) {
        self.remove_all_hooks();
    }
}

/// Docs page players are sent to after a game update.
pub const GAME_UPDATES_URL: &str = "https://fablex.dev/getting-started/game-updates/";

/// The one plain `FX-W070` message for a game build the ID table does not list, or `None`
/// on a known build. `disabled_mods` is how many mods were switched off for missing IDs.
#[must_use]
pub fn game_update_notice(
    res: &Resolution,
    steam_build_id: Option<u64>,
    disabled_mods: usize,
) -> Option<String> {
    // A table without any functions has nothing to catch up with, as in the previews from
    // before the game is out. Calling that a game update would only worry the player.
    if res.known_build || res.resolved.len() + res.failed.len() == 0 {
        return None;
    }
    let (build, table_hint) = steam_build_id.map_or_else(
        || {
            let short = res.exe_sha256.get(..12).unwrap_or(&res.exe_sha256);
            (
                format!("game build {short}"),
                "Get the new standalone ID table when it is out".to_owned(),
            )
        },
        |id| {
            (
                format!("Steam build {id}"),
                format!(
                    "Get the matching standalone ID table (fablex-ids-{id}.zip) when it is out"
                ),
            )
        },
    );
    let total = res.resolved.len() + res.failed.len();
    let mods = match disabled_mods {
        0 => "No mods had to be switched off.".to_owned(),
        1 => "1 mod that needs the rest is switched off until then.".to_owned(),
        n => format!("{n} mods that need the rest are switched off until then."),
    };
    Some(format!(
        "The game was updated to {build}, which this FableExt ID table does not list yet. \
         FableExt found {} of {total} game functions by searching for them. {mods} \
         Other mods keep working. {table_hint}: {GAME_UPDATES_URL}",
        res.resolved.len()
    ))
}

/// The address ranges of the executable sections of an image loaded at `base`.
fn code_ranges_of(image: &PeImage<'_>, base: u64) -> Vec<(u64, u64)> {
    image
        .sections()
        .iter()
        .filter(|s| s.is_executable())
        .map(|s| {
            let start = base + u64::from(s.virtual_address);
            (start, start + u64::from(s.virtual_size.max(s.raw_size)))
        })
        .collect()
}

/// Resolves the IDs of one file of the game: the EXE, or the DLL `module` with its part of the
/// table.
fn resolve_file(
    table: &IdTable,
    module: Option<&str>,
    sha256: &str,
    image: &PeImage<'_>,
    mods_dir: &Path,
    log: &mut Vec<String>,
) -> Resolution {
    if let CodeState::Unreadable { plausible, sampled } = image.code_state() {
        let what = module.map_or_else(
            || "the game's code".to_owned(),
            |m| format!("the code of {m}"),
        );
        log.push(format!(
            "FX-E302: {what} is still encrypted or not loaded ({plausible} of {sampled} \
             function starts look like code). No game function is used this time. \
             The next start tries again"
        ));
        return unreadable_resolution(table, &what, sha256);
    }
    let opts = ResolveOptions {
        runtime_dir: Some(mods_dir.join("_runtime")),
        ignore_cache: false,
    };
    let started = std::time::Instant::now();
    let (res, stats) = resolve_with_policy(
        table,
        sha256,
        image,
        &opts,
        ResolvePolicy::VerifiedOnce,
        DEFAULT_RESOLVE_MAX_THREADS,
    );
    let elapsed_ms = started.elapsed().as_millis();
    let tier_of = |id: &String| table.ids.get(id).and_then(|e| e.tier);
    let boot_failed = res
        .failed
        .keys()
        .filter(|id| tier_of(id) == Some(fablex_addrlib::IdTier::Boot))
        .count();
    log.push(format!(
        "address library{}: {}: {} resolved, {} failed (boot_tier_failed={}) in {} ms (full_passes={}, table={}, cache={}, scanned={})",
        module.map(|m| format!(" ({m})")).unwrap_or_default(),
        res.build_label(),
        res.resolved.len(),
        res.failed.len(),
        boot_failed,
        elapsed_ms,
        stats.total_full_passes(),
        stats.table_hits,
        stats.cache_hits,
        stats.scanned,
    ));
    for (id, failure) in &res.failed {
        let tier_tag = tier_of(id)
            .map(|t| format!(" [tier={}]", t.as_str()))
            .unwrap_or_default();
        log.push(format!(
            "FX-E302: ID '{id}'{tier_tag} unresolved: {}",
            failure.summary()
        ));
    }
    res
}

/// Every ID unresolved, for a start that cannot read the game's code. Stored offsets are not
/// used either: a hook written into code that is decrypted later is destroyed, or destroys it.
fn unreadable_resolution(table: &IdTable, what: &str, sha256: &str) -> Resolution {
    Resolution {
        known_build: table.builds.contains_key(sha256),
        exe_sha256: sha256.to_owned(),
        table_version: table.table_version,
        resolved: BTreeMap::new(),
        failed: table
            .ids
            .keys()
            .map(|id| {
                let attempts = vec![format!("{what} was not readable at start-up")];
                (id.clone(), ResolveFailure { attempts })
            })
            .collect(),
    }
}

/// How often, and how long apart, start-up looks again at code it cannot read. This runs in
/// one of the game's first calls, so the total stays at half a second.
const CODE_WAITS: u32 = 5;
const CODE_WAIT: Duration = Duration::from_millis(100);

/// Copies the game image, and copies it again after a short wait while its code still looks
/// encrypted. Returns the last copy, and a log line when it had to wait.
fn copy_readable_image(
    mut copy: impl FnMut() -> Option<(Vec<u8>, u64)>,
    mut wait: impl FnMut(Duration),
) -> (Option<(Vec<u8>, u64)>, Option<String>) {
    let unreadable = |image: &Option<(Vec<u8>, u64)>| {
        image.as_ref().is_some_and(|(bytes, base)| {
            PeImage::from_mapped(bytes, *base)
                .is_ok_and(|i| matches!(i.code_state(), CodeState::Unreadable { .. }))
        })
    };
    let mut image = copy();
    let mut waits = 0;
    while waits < CODE_WAITS && unreadable(&image) {
        wait(CODE_WAIT);
        waits += 1;
        image = copy();
    }
    let log = (waits > 0).then(|| {
        let state = if unreadable(&image) { "still not" } else { "now" };
        format!(
            "the game's code was not readable yet; looked again {waits} time(s), {} ms apart, and it is {state} readable",
            CODE_WAIT.as_millis()
        )
    });
    (image, log)
}

static GAME_HOOKS_BLOCKED: AtomicBool = AtomicBool::new(false);

/// `true` when `[safety] block_game_hooks` was on at the last boot.
#[must_use]
pub fn game_hooks_blocked() -> bool {
    GAME_HOOKS_BLOCKED.load(Ordering::Relaxed)
}

/// Boots the address library for the running game: build identity from the engine
/// bridge, image from the live process (Windows), and the hook backend of the active
/// runtime ([`crate::core_runtime::active`]).
#[must_use]
pub fn boot_for_runtime(
    mods_dir: &Path,
    bridge: &dyn fablex_bridge_api::EngineBridge,
) -> (Arc<AddressingHost>, Vec<String>) {
    let blocked = SafetySwitches::from_toml_str(&read_config_text(mods_dir)).block_game_hooks;
    GAME_HOOKS_BLOCKED.store(blocked, Ordering::Relaxed);
    let (image, wait_log) =
        copy_readable_image(forzatech_bridge::copy_main_module_image, std::thread::sleep);
    let mut build = bridge.build_info();
    let mut hash_log = None;
    // The EXE hash selects stored offsets and the scan cache. Fill it in here when
    // the bridge does not report one, so neither is skipped in the real game.
    if image.is_some() && build.exe_sha256.is_none() {
        match forzatech_bridge::build_id::current_exe_sha256() {
            Ok(sha) => build.exe_sha256 = Some(sha),
            Err(e) => hash_log = Some(format!("could not hash the game EXE: {e}")),
        }
    }
    let (mut host, mut log) = AddressingHost::boot(
        AddressingBoot {
            mods_dir,
            build,
            image: image
                .as_ref()
                .map(|(bytes, base)| (bytes.as_slice(), *base)),
        },
        if blocked {
            Box::new(BlockedBackend)
        } else {
            platform_backend_for(crate::core_runtime::active())
        },
    );
    drop(image);
    let exe = std::env::current_exe().ok();
    log.extend(host.resolve_libraries(mods_dir, &mut |name| {
        let exe_dir = exe.as_deref().and_then(Path::parent);
        let mut file = None;
        let (copy, _) = copy_readable_image(
            || {
                let (image, base, path) =
                    forzatech_bridge::copy_game_library(exe_dir, mods_dir, name)?;
                file = Some(path);
                Some((image, base))
            },
            std::thread::sleep,
        );
        let (image, base) = copy?;
        Some(LibraryImage {
            image,
            base,
            // Without the hash, the DLL counts as an unknown build and is searched.
            sha256: file
                .and_then(|path| file_sha256(&path).ok())
                .unwrap_or_default(),
        })
    }));
    if blocked {
        log.push(format!(
            "{}. Mods that need one will not work fully.",
            BlockedBackend::MESSAGE
        ));
    }
    log.extend(hash_log);
    log.extend(wait_log);
    let host = host.with_memory(Arc::new(crate::memory::ProcessMemory));
    (Arc::new(host), log)
}

/// Lower-case hex SHA-256 of a file, read in chunks.
pub fn file_sha256(path: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

static ACTIVE: OnceLock<RwLock<Option<Arc<AddressingHost>>>> = OnceLock::new();

fn active_cell() -> &'static RwLock<Option<Arc<AddressingHost>>> {
    ACTIVE.get_or_init(|| RwLock::new(None))
}

/// Publishes the process-wide addressing host used by the native host API.
pub fn set_active(host: Option<Arc<AddressingHost>>) {
    *active_cell().write().unwrap_or_else(|e| e.into_inner()) = host;
}

/// Removes every hook on the active host, then clears it. Called on shutdown and when
/// bootstrap fails after the host was published, so no target stays patched for the
/// next boot in the same process (its signature would no longer match).
pub fn deactivate() {
    let host = active_cell()
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(host) = host {
        host.remove_all_hooks();
    }
}

/// Removes every hook that `mod_id`'s native plugins installed on the active host (before the
/// DLL unloads).
pub fn unhook_mod(mod_id: &str) {
    if let Some(host) = active() {
        host.unhook_all(mod_id, ModSide::Native);
    }
}

/// Returns the process-wide addressing host, if booted.
#[must_use]
pub fn active() -> Option<Arc<AddressingHost>> {
    active_cell()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// C ABI entry points wired into `FablexHostApi`.
#[allow(unsafe_code)]
pub(crate) mod ffi {
    use core::ffi::c_void;

    use fablex_abi::{FablexStatus, FablexStr};
    use fablex_addrlib::{Addressing, HookError};
    use tracing::{info, warn};

    use super::active;

    fn status_for(err: &HookError) -> FablexStatus {
        match err {
            HookError::Conflict { .. } => FablexStatus::ErrConflict,
            HookError::UnknownHandle(_) | HookError::Unresolved(_) => FablexStatus::ErrNotFound,
            HookError::InvalidTarget(_) | HookError::UnsupportedPrototype(_) => {
                FablexStatus::ErrInvalidArg
            }
            HookError::NoCapacity(_) => FablexStatus::ErrQuotaExceeded,
            HookError::Backend(_) => FablexStatus::ErrInternal,
        }
    }

    pub(crate) unsafe extern "C" fn host_resolve_id(
        _host_ctx: *mut c_void,
        mod_id: FablexStr,
        id: FablexStr,
        out_address: *mut u64,
    ) -> FablexStatus {
        crate::native_loader::catch_host_status(|| {
            let (Ok(mod_str), Ok(id_str)) = (unsafe { mod_id.as_str() }, unsafe { id.as_str() })
            else {
                return FablexStatus::ErrInvalidArg;
            };
            if out_address.is_null() {
                return FablexStatus::ErrInvalidArg;
            }
            let Some(host) = active() else {
                return FablexStatus::ErrNotFound;
            };
            match host.resolve_id(id_str) {
                Ok(addr) => {
                    // SAFETY: Checked non-null above; caller provides a writable u64.
                    unsafe { *out_address = addr };
                    FablexStatus::Ok
                }
                Err(why) => {
                    warn!(
                        mod_id = mod_str,
                        id = id_str,
                        "FX-E302: resolve_id failed: {why}"
                    );
                    FablexStatus::ErrNotFound
                }
            }
        })
    }

    /// `FABLEX_VALUE_*` code of a value type.
    pub(crate) const fn value_type_code(t: fablex_bridge_api::ValueType) -> u32 {
        use fablex_bridge_api::ValueType as V;
        match t {
            V::I8 => fablex_abi::FABLEX_VALUE_I8,
            V::U8 => fablex_abi::FABLEX_VALUE_U8,
            V::I16 => fablex_abi::FABLEX_VALUE_I16,
            V::U16 => fablex_abi::FABLEX_VALUE_U16,
            V::I32 => fablex_abi::FABLEX_VALUE_I32,
            V::U32 => fablex_abi::FABLEX_VALUE_U32,
            V::I64 => fablex_abi::FABLEX_VALUE_I64,
            V::U64 => fablex_abi::FABLEX_VALUE_U64,
            V::F32 => fablex_abi::FABLEX_VALUE_F32,
            V::F64 => fablex_abi::FABLEX_VALUE_F64,
            V::Bool => fablex_abi::FABLEX_VALUE_BOOL,
            V::Ptr => fablex_abi::FABLEX_VALUE_PTR,
        }
    }

    pub(crate) unsafe extern "C" fn host_resolve_field(
        _host_ctx: *mut c_void,
        mod_id: FablexStr,
        id: FablexStr,
        out_offset: *mut u32,
        out_value_type: *mut u32,
    ) -> FablexStatus {
        crate::native_loader::catch_host_status(|| {
            let (Ok(mod_str), Ok(id_str)) = (unsafe { mod_id.as_str() }, unsafe { id.as_str() })
            else {
                return FablexStatus::ErrInvalidArg;
            };
            if out_offset.is_null() {
                return FablexStatus::ErrInvalidArg;
            }
            let Some(host) = active() else {
                return FablexStatus::ErrNotFound;
            };
            match host.field(id_str) {
                Ok(field) => {
                    // SAFETY: Checked non-null above; `out_value_type` may be NULL.
                    unsafe {
                        *out_offset = field.offset;
                        if !out_value_type.is_null() {
                            *out_value_type = value_type_code(field.value_type);
                        }
                    }
                    FablexStatus::Ok
                }
                Err(why) => {
                    warn!(
                        mod_id = mod_str,
                        id = id_str,
                        "FX-E302: resolve_field failed: {why}"
                    );
                    FablexStatus::ErrNotFound
                }
            }
        })
    }

    pub(crate) unsafe extern "C" fn host_get_build_info(
        _host_ctx: *mut c_void,
        out_buf: *mut u8,
        buf_cap: usize,
        out_len: *mut usize,
    ) -> FablexStatus {
        crate::native_loader::catch_host_status(|| {
            let json = active().map_or_else(
                || serde_json::json!({ "table_version": null }).to_string(),
                |h| h.build_info().to_string(),
            );
            // SAFETY: Two-call sizing contract documented on `FablexHostApi::get_build_info`.
            unsafe {
                crate::native_loader::copy_bytes_two_call(
                    json.as_bytes(),
                    out_buf,
                    buf_cap,
                    out_len,
                )
            }
        })
    }

    pub(crate) unsafe extern "C" fn host_hook_install(
        host_ctx: *mut c_void,
        mod_id: FablexStr,
        target: u64,
        detour: *const c_void,
        out_original: *mut *const c_void,
        out_handle: *mut u64,
    ) -> FablexStatus {
        crate::native_loader::catch_host_status(|| {
            if let Err(st) = unsafe { crate::native_loader::check_frame_thread_if_ctx(host_ctx) } {
                return st;
            }
            let Ok(mod_str) = (unsafe { mod_id.as_str() }) else {
                return FablexStatus::ErrInvalidArg;
            };
            if detour.is_null() || out_original.is_null() || out_handle.is_null() {
                return FablexStatus::ErrInvalidArg;
            }
            let Some(host) = active() else {
                return FablexStatus::ErrDomainUnavailable;
            };
            match host.hook_native(mod_str, target, detour as usize) {
                Ok((handle, original)) => {
                    // SAFETY: Out-pointers checked non-null above.
                    unsafe {
                        *out_original = original as *const c_void;
                        *out_handle = handle;
                    }
                    info!(
                        mod_id = mod_str,
                        "hook installed on {target:#X} (handle {handle})"
                    );
                    FablexStatus::Ok
                }
                Err(err) => {
                    warn!(
                        mod_id = mod_str,
                        "hook_install on {target:#X} refused: {err}"
                    );
                    status_for(&err)
                }
            }
        })
    }

    pub(crate) unsafe extern "C" fn host_hook_remove(
        host_ctx: *mut c_void,
        mod_id: FablexStr,
        handle: u64,
    ) -> FablexStatus {
        crate::native_loader::catch_host_status(|| {
            if let Err(st) = unsafe { crate::native_loader::check_frame_thread_if_ctx(host_ctx) } {
                return st;
            }
            let Ok(mod_str) = (unsafe { mod_id.as_str() }) else {
                return FablexStatus::ErrInvalidArg;
            };
            let Some(host) = active() else {
                return FablexStatus::ErrNotFound;
            };
            match host.unhook(mod_str, handle) {
                Ok(()) => FablexStatus::Ok,
                Err(err) => status_for(&err),
            }
        })
    }
}

#[cfg(test)]
#[allow(unsafe_code)]
mod tests;
