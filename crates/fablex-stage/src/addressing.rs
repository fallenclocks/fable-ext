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
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use arc_swap::ArcSwap;
use fablex_addrlib::{
    resolve_with_policy, select_installed_table, Addressing, FieldRef, FieldSpec,
    FunctionPrototype, HookArgValue, HookError, IdKind, IdTable, PathArg, PeImage, RawCallFrame,
    Resolution, ResolveOptions, ResolvePolicy, ScriptHookInstall, ScriptedHookFn, SuccessReturn,
    BUNDLED_ID_TABLE_FILE, ID_TABLE_FILE, MAX_SCRIPT_HOOK_ARGS,
};

/// Maximum scoped worker threads used by startup signature scans inside the game's first
/// call (`#289` / `sledgehammer#140`). Kept low so game initialization is not starved.
pub const DEFAULT_RESOLVE_MAX_THREADS: usize = 4;
use fablex_bridge_api::{GameBuildInfo, MemoryAccess};
use fablex_scene::required_ids::{apply_required_ids, RequiredIdsOutcome};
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
                    code_ranges = image
                        .sections()
                        .iter()
                        .filter(|s| s.is_executable())
                        .map(|s| {
                            let start = base + u64::from(s.virtual_address);
                            (start, start + u64::from(s.virtual_size.max(s.raw_size)))
                        })
                        .collect();
                    if let Some(table) = &table {
                        let sha = input.build.exe_sha256.clone().unwrap_or_default();
                        let opts = ResolveOptions {
                            runtime_dir: Some(input.mods_dir.join("_runtime")),
                            ignore_cache: false,
                        };
                        let started = std::time::Instant::now();
                        let (res, stats) = resolve_with_policy(
                            table,
                            &sha,
                            &image,
                            &opts,
                            ResolvePolicy::VerifiedOnce,
                            DEFAULT_RESOLVE_MAX_THREADS,
                        );
                        let elapsed_ms = started.elapsed().as_millis();
                        let boot_failed = res
                            .failed
                            .keys()
                            .filter(|id| {
                                table.ids.get(*id).and_then(|e| e.tier)
                                    == Some(fablex_addrlib::IdTier::Boot)
                            })
                            .count();
                        log.push(format!(
                            "address library: {}: {} resolved, {} failed (boot_tier_failed={}) in {} ms (full_passes={}, table={}, cache={}, scanned={})",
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
                            let tier_tag = table
                                .ids
                                .get(id)
                                .and_then(|e| e.tier)
                                .map(|t| format!(" [tier={}]", t.as_str()))
                                .unwrap_or_default();
                            log.push(format!(
                                "FX-E302: ID '{id}'{tier_tag} unresolved: {}",
                                failure.summary()
                            ));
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
                "{target:#X} is not inside the game executable's code"
            )));
        }
        Ok(())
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
        if let Some(addr) = res.address(id, self.load_base) {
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

    fn unhook_all(&self, mod_id: &str) {
        let mut guard = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
        let state = &mut *guard;
        let handles: Vec<u64> = state
            .by_handle
            .iter()
            .filter(|(_, r)| r.mod_id == mod_id)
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
    if res.known_build {
        return None;
    }
    let build = steam_build_id.map_or_else(
        || {
            let short = res.exe_sha256.get(..12).unwrap_or(&res.exe_sha256);
            format!("game build {short}")
        },
        |id| format!("Steam build {id}"),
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
         Other mods keep working. Get the new ID table when it is out: {GAME_UPDATES_URL}",
        res.resolved.len()
    ))
}

/// Boots the address library for the running game: build identity from the engine
/// bridge, image from the live process (Windows), and the hook backend of the active
/// runtime ([`crate::core_runtime::active`]).
#[must_use]
pub fn boot_for_runtime(
    mods_dir: &Path,
    bridge: &dyn fablex_bridge_api::EngineBridge,
) -> (Arc<AddressingHost>, Vec<String>) {
    let image = forzatech_bridge::copy_main_module_image();
    let mut build = bridge.build_info();
    let mut hash_log = None;
    // The EXE hash selects stored offsets and the scan cache. Fill it in here when
    // the bridge does not report one, so neither is skipped in the real game.
    if image.is_some() && build.exe_sha256.is_none() {
        match std::env::current_exe().and_then(|exe| file_sha256(&exe)) {
            Ok(sha) => build.exe_sha256 = Some(sha),
            Err(e) => hash_log = Some(format!("could not hash the game EXE: {e}")),
        }
    }
    let (host, mut log) = AddressingHost::boot(
        AddressingBoot {
            mods_dir,
            build,
            image: image
                .as_ref()
                .map(|(bytes, base)| (bytes.as_slice(), *base)),
        },
        platform_backend_for(crate::core_runtime::active()),
    );
    log.extend(hash_log);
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

/// Removes every hook owned by `mod_id` on the active host (before its DLL unloads).
pub fn unhook_mod(mod_id: &str) {
    if let Some(host) = active() {
        host.unhook_all(mod_id);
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
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use fablex_addrlib::testing::{sample_game, sample_table_json, DEFAULT_IMAGE_BASE};

    use super::*;

    fn resolution(known: bool, failed: &[&str]) -> Resolution {
        Resolution {
            exe_sha256: "0123456789abcdef".into(),
            known_build: known,
            table_version: 3,
            resolved: BTreeMap::new(),
            failed: failed
                .iter()
                .map(|id| {
                    (
                        (*id).to_owned(),
                        fablex_addrlib::resolver::ResolveFailure {
                            attempts: vec!["no match".into()],
                        },
                    )
                })
                .collect(),
        }
    }

    #[test]
    fn game_update_notice_only_on_unknown_builds() {
        assert_eq!(game_update_notice(&resolution(true, &[]), Some(1), 0), None);
        let msg = game_update_notice(&resolution(false, &["a", "b"]), Some(987), 2).unwrap();
        assert!(msg.contains("Steam build 987"), "{msg}");
        assert!(msg.contains("found 0 of 2"), "{msg}");
        assert!(msg.contains("2 mods that need the rest"), "{msg}");
        assert!(msg.contains(GAME_UPDATES_URL), "{msg}");
        let msg = game_update_notice(&resolution(false, &[]), None, 0).unwrap();
        assert!(msg.contains("game build 0123456789ab"), "{msg}");
        assert!(msg.contains("No mods had to be switched off"), "{msg}");
    }

    /// Records detours instead of patching code; the "trampoline" is the target
    /// itself, so calling a recorded detour exercises the full dispatch path.
    #[derive(Default)]
    struct RecordingBackend {
        detours: Mutex<BTreeMap<usize, (usize, bool)>>,
    }

    impl HookBackend for Arc<RecordingBackend> {
        fn create(&self, target: usize, detour: usize) -> Result<usize, String> {
            self.detours.lock().unwrap().insert(target, (detour, false));
            Ok(target)
        }
        fn enable(&self, target: usize) -> Result<(), String> {
            self.detours.lock().unwrap().get_mut(&target).unwrap().1 = true;
            Ok(())
        }
        fn disable(&self, target: usize) -> Result<(), String> {
            self.detours.lock().unwrap().get_mut(&target).unwrap().1 = false;
            Ok(())
        }
    }

    impl RecordingBackend {
        fn enabled(&self, target: usize) -> bool {
            self.detours
                .lock()
                .unwrap()
                .get(&target)
                .is_some_and(|d| d.1)
        }

        #[cfg(all(windows, target_arch = "x86_64"))]
        fn raw_detour(&self, target: usize) -> Option<usize> {
            self.detours.lock().unwrap().get(&target).map(|(d, _)| *d)
        }

        fn call_four_ints(&self, target: usize, a: u64, b: u64, c: u64, d: u64) -> u64 {
            #[cfg(all(windows, target_arch = "x86_64"))]
            {
                type Fn4 = extern "C" fn(u64, u64, u64, u64) -> u64;
                let detour = self.raw_detour(target).expect("detour recorded");
                // SAFETY: `detour` is a live W^X x64 stub pointing to `fablex_script_hook_entry`.
                let f: Fn4 = unsafe { core::mem::transmute::<usize, Fn4>(detour) };
                f(a, b, c, d)
            }
            #[cfg(not(all(windows, target_arch = "x86_64")))]
            {
                type Fn4 = extern "C" fn(u64, u64, u64, u64) -> u64;
                let (detour, _) = *self.detours.lock().unwrap().get(&target).expect("detour");
                let slot = detour.wrapping_sub(0xF000_0000);
                let mut frame = RawCallFrame::default();
                frame.ints[0] = a;
                frame.ints[1] = b;
                frame.ints[2] = c;
                frame.ints[3] = d;
                dispatch_slot_with_frame(slot, &mut frame, &|orig, cf| {
                    // SAFETY: Test targets have the `Fn4` signature.
                    let f: Fn4 = unsafe { core::mem::transmute::<usize, Fn4>(orig) };
                    cf.ret_int = f(cf.ints[0], cf.ints[1], cf.ints[2], cf.ints[3]);
                });
                frame.ret_int
            }
        }
    }

    fn four_ints() -> FunctionPrototype {
        FunctionPrototype::four_ints()
    }

    fn int_arg(args: &[HookArgValue], idx: usize) -> i64 {
        match args.get(idx).copied() {
            Some(HookArgValue::Int(i)) => i,
            Some(HookArgValue::Ptr(p)) => p as i64,
            _ => 0,
        }
    }

    extern "C" fn game_add(a: u64, b: u64, _c: u64, _d: u64) -> u64 {
        a + b
    }

    extern "C" fn game_mul(a: u64, b: u64, _c: u64, _d: u64) -> u64 {
        a * b
    }

    fn host_with(backend: Arc<RecordingBackend>) -> AddressingHost {
        AddressingHost::from_parts(None, 0, GameBuildInfo::default(), Box::new(backend))
    }

    static GAME_CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    extern "C" fn game_counted(a: u64, _b: u64, _c: u64, _d: u64) -> u64 {
        GAME_CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        a + 1
    }

    extern "C" fn game_sub(a: u64, b: u64, _c: u64, _d: u64) -> u64 {
        a - b
    }

    #[test]
    fn panicking_callback_after_original_does_not_rerun_it() {
        let backend = Arc::new(RecordingBackend::default());
        let host = host_with(Arc::clone(&backend));
        let target = game_counted as *const () as usize as u64;
        host.hook_scripted(
            "panicky",
            target,
            0,
            four_ints(),
            Arc::new(|args, original| {
                let _ = original(args);
                panic!("callback fault after the original ran");
            }),
        )
        .unwrap();
        let before = GAME_CALLS.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(backend.call_four_ints(target as usize, 41, 0, 0, 0), 42);
        assert_eq!(
            GAME_CALLS.load(std::sync::atomic::Ordering::SeqCst) - before,
            1,
            "the original must run exactly once"
        );
        host.unhook_all("panicky");
    }

    #[test]
    fn remove_all_hooks_unpatches_while_host_is_still_referenced() {
        let backend = Arc::new(RecordingBackend::default());
        let host = Arc::new(host_with(Arc::clone(&backend)));
        let target = game_sub as *const () as usize as u64;
        host.hook_scripted(
            "lua_mod",
            target,
            0,
            four_ints(),
            Arc::new(|a, o| HookArgValue::Int(o(a).as_raw_u64() as i64 + 5)),
        )
        .unwrap();
        // Something else (a script host, a stray callback) still holds the host, so
        // Drop would not run: shutdown must unpatch explicitly.
        let _still_held = Arc::clone(&host);
        assert!(backend.enabled(target as usize));
        host.remove_all_hooks();
        assert!(!backend.enabled(target as usize));
        assert!(host.active_hooks().is_empty());
    }

    /// Sledgehammer's side of [`RecordingBackend`]: the same recording, behind
    /// `sledgehammer_hook::HookBackend`.
    struct ShRecording(Arc<RecordingBackend>);

    impl sledgehammer_hook::HookBackend for ShRecording {
        fn create(
            &self,
            target: usize,
            detour: usize,
        ) -> Result<usize, sledgehammer_hook::HookError> {
            HookBackend::create(&self.0, target, detour).map_err(|m| {
                sledgehammer_hook::HookError::new(sledgehammer_hook::HookErrorKind::Other, m)
            })
        }
        fn enable(&self, target: usize) -> Result<(), sledgehammer_hook::HookError> {
            HookBackend::enable(&self.0, target).map_err(|m| {
                sledgehammer_hook::HookError::new(sledgehammer_hook::HookErrorKind::Other, m)
            })
        }
        fn disable(&self, target: usize) -> Result<(), sledgehammer_hook::HookError> {
            HookBackend::disable(&self.0, target).map_err(|m| {
                sledgehammer_hook::HookError::new(sledgehammer_hook::HookErrorKind::Other, m)
            })
        }
    }

    extern "C" fn game_xor(a: u64, b: u64, _c: u64, _d: u64) -> u64 {
        a ^ b
    }

    #[test]
    fn scripted_hook_runs_on_sledgehammer_backend() {
        let recording = Arc::new(RecordingBackend::default());
        let backend = SledgehammerHooks::new(Box::new(ShRecording(Arc::clone(&recording))));
        let host = AddressingHost::from_parts(None, 0, GameBuildInfo::default(), Box::new(backend));
        let target = game_xor as *const () as usize as u64;
        host.hook_scripted(
            "sh_mod",
            target,
            0,
            four_ints(),
            Arc::new(|a, o| HookArgValue::Int(o(a).as_raw_u64() as i64 + 1)),
        )
        .unwrap();
        assert!(recording.enabled(target as usize));
        assert_eq!(
            recording.call_four_ints(target as usize, 0b1100, 0b1010, 0, 0),
            0b0110 + 1
        );
        host.unhook_all("sh_mod");
        assert!(!recording.enabled(target as usize));
    }

    #[test]
    fn sledgehammer_errors_keep_their_message() {
        let backend = SledgehammerHooks::new(Box::new(sledgehammer_hook::UnsupportedBackend));
        let err = HookBackend::create(&backend, 0x1000, 0x2000).unwrap_err();
        assert_eq!(err, "function hooks are only available on Windows x64");
        assert!(HookBackend::disable(&backend, 0x1000).is_ok());
    }

    #[cfg(not(windows))]
    #[test]
    fn both_runtimes_refuse_hooks_off_windows() {
        for runtime in [crate::CoreRuntime::Fablex, crate::CoreRuntime::Sledgehammer] {
            assert!(platform_backend_for(runtime).create(1, 2).is_err());
        }
    }

    #[test]
    fn file_sha256_matches_known_digest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("game.exe");
        std::fs::write(&path, b"abc").unwrap();
        assert_eq!(
            file_sha256(&path).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn scripted_hook_chains_in_load_order_and_unhooks_cleanly() {
        let backend = Arc::new(RecordingBackend::default());
        let host = host_with(Arc::clone(&backend));
        let target = game_add as *const () as usize as u64;

        // Higher load_order_index installs first, lower installs second: lower must still run first.
        let second = host
            .hook_scripted(
                "second_mod",
                target,
                5,
                four_ints(),
                Arc::new(|args, original| {
                    let a = int_arg(args, 0) + 10;
                    let mut next = args.to_vec();
                    next[0] = HookArgValue::Int(a);
                    HookArgValue::Int(original(&next).as_raw_u64() as i64 + 100)
                }),
            )
            .unwrap();
        assert!(second.existing_owners.is_empty());

        let first = host
            .hook_scripted(
                "first_mod",
                target,
                1,
                four_ints(),
                Arc::new(|args, original| {
                    // Runs before second_mod: doubles arg 0, then adds 1000 to return.
                    let a = int_arg(args, 0) * 2;
                    let mut next = args.to_vec();
                    next[0] = HookArgValue::Int(a);
                    HookArgValue::Int(original(&next).as_raw_u64() as i64 + 1000)
                }),
            )
            .unwrap();
        assert_eq!(first.existing_owners, vec!["second_mod".to_owned()]);

        // Call flow: a=3 -> first_mod doubles to 6 -> second_mod adds 10 to 16
        // -> game_add(16, 4) = 20 -> second_mod +100 = 120 -> first_mod +1000 = 1120.
        assert_eq!(backend.call_four_ints(target as usize, 3, 4, 0, 0), 1120);

        // Wrong mod cannot unhook another mod's handle.
        assert_eq!(
            host.unhook("other_mod", first.handle),
            Err(HookError::UnknownHandle(first.handle))
        );

        // Unhooking first_mod leaves second_mod active and working!
        host.unhook("first_mod", first.handle).unwrap();
        assert!(backend.enabled(target as usize));
        // a=3 -> second_mod adds 10 -> 13 + 4 = 17 -> +100 = 117.
        assert_eq!(backend.call_four_ints(target as usize, 3, 4, 0, 0), 117);

        // Unhooking the last script mod disables the detour.
        host.unhook("second_mod", second.handle).unwrap();
        assert!(!backend.enabled(target as usize));
        assert!(host.active_hooks().is_empty());
        assert_eq!(host.active_script_targets(), 0);
        // A thread still holding the detour runs the original unchanged.
        assert_eq!(backend.call_four_ints(target as usize, 3, 4, 0, 0), 7);

        // Re-hooking (e.g. after hot reload) reuses the same thunk and detour.
        host.hook_scripted(
            "other_mod",
            target,
            0,
            four_ints(),
            Arc::new(|a, o| HookArgValue::Int(o(a).as_raw_u64() as i64 + 1)),
        )
        .unwrap();
        assert!(backend.enabled(target as usize));
        assert_eq!(backend.call_four_ints(target as usize, 3, 4, 0, 0), 8);
        // Natively hooking a target that a script owns is refused with Conflict.
        assert!(matches!(
            host.hook_native("plugin", target, 0x1234),
            Err(HookError::Conflict { .. })
        ));
        host.unhook_all("other_mod");
        // Natively hooking a target that a script used earlier is still refused.
        assert!(matches!(
            host.hook_native("plugin", target, 0x1234),
            Err(HookError::Backend(_))
        ));
    }

    #[test]
    fn panicking_callback_falls_back_to_original() {
        let backend = Arc::new(RecordingBackend::default());
        let host = host_with(Arc::clone(&backend));
        let target = game_mul as *const () as usize as u64;
        host.hook_scripted(
            "buggy",
            target,
            0,
            four_ints(),
            Arc::new(|_, _| panic!("script bug")),
        )
        .unwrap();
        assert_eq!(backend.call_four_ints(target as usize, 6, 7, 0, 0), 42);
        host.unhook_all("buggy");
        assert!(host.active_hooks().is_empty());
    }

    #[test]
    fn more_than_32_script_hooks_and_repeated_cycles_exhaust_nothing() {
        let backend = Arc::new(RecordingBackend::default());
        let host = host_with(Arc::clone(&backend));
        // Install 150 concurrent hooks (exceeding both the old 32-slot limit and a 128-stub page).
        let mut handles = Vec::new();
        for i in 0..150u64 {
            let target = 0x2_0000_0000 + i * 0x10;
            let inst = host
                .hook_scripted(
                    "many_mod",
                    target,
                    0,
                    four_ints(),
                    Arc::new(|args, orig| orig(args)),
                )
                .expect("installing > 32 hooks must succeed");
            handles.push(inst.handle);
        }
        assert_eq!(host.active_script_targets(), 150);
        for h in handles {
            host.unhook("many_mod", h).unwrap();
        }
        assert_eq!(host.active_script_targets(), 0);
        assert!(host.active_hooks().is_empty());

        // 100 install/remove cycles on overlapping targets exhaust nothing and reuse slots.
        for cycle in 0..100u64 {
            let target = 0x2_0000_0000 + (cycle % 40) * 0x10;
            let inst = host
                .hook_scripted(
                    "cycle_mod",
                    target,
                    0,
                    four_ints(),
                    Arc::new(|args, orig| orig(args)),
                )
                .expect("repeated hook/unhook cycles must succeed");
            host.unhook("cycle_mod", inst.handle).unwrap();
        }
        assert_eq!(host.active_script_targets(), 0);
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    fn x64_register_preserving_thunk_handles_floats_six_args_and_f64_return() {
        use fablex_addrlib::{ParamType, ReturnType};

        extern "C" fn damage_ptr_f32(actor: u64, amount: f32) -> f32 {
            // Mix both actor low bits and amount so corruption of either register is detected.
            amount + (actor & 0xFF) as f32
        }
        extern "C" fn sum_six_ints(a: i64, b: i64, c: i64, d: i64, e: i64, f: i64) -> i64 {
            a + b * 10 + c * 100 + d * 1_000 + e * 10_000 + f * 100_000
        }
        extern "C" fn scale_f64(actor: u64, mult: f64) -> f64 {
            (actor as f64) * mult
        }

        let backend = Arc::new(RecordingBackend::default());
        let host = host_with(Arc::clone(&backend));

        // 1. (ptr, f32) -> f32: pass-through AND script modification.
        let t_dmg = damage_ptr_f32 as *const () as usize as u64;
        let p_dmg = FunctionPrototype {
            args: vec![ParamType::Ptr, ParamType::F32],
            ret: ReturnType::F32,
        };
        let h_pass = host
            .hook_scripted(
                "pass_mod",
                t_dmg,
                0,
                p_dmg.clone(),
                Arc::new(|args, orig| orig(args)),
            )
            .unwrap()
            .handle;
        let dmg_fn: extern "C" fn(u64, f32) -> f32 =
            unsafe { core::mem::transmute(backend.raw_detour(t_dmg as usize).unwrap()) };
        assert!((dmg_fn(0x1234_0005, 42.5) - 47.5).abs() < 1e-5);
        host.unhook("pass_mod", h_pass).unwrap();

        let h_half = host
            .hook_scripted(
                "half_dmg",
                t_dmg,
                0,
                p_dmg,
                Arc::new(|args, orig| {
                    let HookArgValue::F32(amt) = args[1] else {
                        panic!("expected f32 arg[1], got {:?}", args[1]);
                    };
                    orig(&[args[0], HookArgValue::F32(amt * 0.5)])
                }),
            )
            .unwrap()
            .handle;
        let dmg_fn: extern "C" fn(u64, f32) -> f32 =
            unsafe { core::mem::transmute(backend.raw_detour(t_dmg as usize).unwrap()) };
        // 50.0 * 0.5 + 5.0 = 30.0
        assert!((dmg_fn(0xABCD_0005, 50.0) - 30.0).abs() < 1e-5);
        host.unhook("half_dmg", h_half).unwrap();

        // 2. Six integer arguments (4 registers + 2 stack arguments).
        let t_six = sum_six_ints as *const () as usize as u64;
        let p_six = FunctionPrototype {
            args: vec![ParamType::Int; 6],
            ret: ReturnType::Int,
        };
        let h_six = host
            .hook_scripted(
                "six_mod",
                t_six,
                0,
                p_six,
                Arc::new(|args, orig| {
                    // Add 1 to the 5th arg and 2 to the 6th arg (both on the stack!).
                    let mut next = args.to_vec();
                    let HookArgValue::Int(e) = next[4] else {
                        panic!("expected int arg[4]");
                    };
                    let HookArgValue::Int(f) = next[5] else {
                        panic!("expected int arg[5]");
                    };
                    next[4] = HookArgValue::Int(e + 1);
                    next[5] = HookArgValue::Int(f + 2);
                    orig(&next)
                }),
            )
            .unwrap()
            .handle;
        let six_fn: extern "C" fn(i64, i64, i64, i64, i64, i64) -> i64 =
            unsafe { core::mem::transmute(backend.raw_detour(t_six as usize).unwrap()) };
        // (1, 2, 3, 4, 5+1, 6+2) -> 864321
        assert_eq!(six_fn(1, 2, 3, 4, 5, 6), 864_321);
        host.unhook("six_mod", h_six).unwrap();

        // 3. (ptr, f64) -> f64 return (pass-through + modified return).
        let t_f64 = scale_f64 as *const () as usize as u64;
        let p_f64 = FunctionPrototype {
            args: vec![ParamType::Ptr, ParamType::F64],
            ret: ReturnType::F64,
        };
        let h_f64 = host
            .hook_scripted(
                "f64_mod",
                t_f64,
                0,
                p_f64,
                Arc::new(|args, orig| {
                    let HookArgValue::F64(val) = orig(args) else {
                        panic!("expected f64 return");
                    };
                    HookArgValue::F64(val + 0.75)
                }),
            )
            .unwrap()
            .handle;
        let f64_fn: extern "C" fn(u64, f64) -> f64 =
            unsafe { core::mem::transmute(backend.raw_detour(t_f64 as usize).unwrap()) };
        // 10 * 2.5 + 0.75 = 25.75
        assert!((f64_fn(10, 2.5) - 25.75).abs() < 1e-9);
        host.unhook("f64_mod", h_f64).unwrap();
    }

    #[test]
    fn native_hook_returns_trampoline_and_validates_input() {
        let backend = Arc::new(RecordingBackend::default());
        let host = host_with(Arc::clone(&backend));
        let target = 0x1_4000_1000u64;
        let (handle, original) = host.hook_native("plugin", target, 0xDEAD).unwrap();
        assert_eq!(original, target as usize);
        assert!(matches!(
            host.hook_native("plugin2", target, 0xBEEF),
            Err(HookError::Conflict { .. })
        ));
        assert!(matches!(
            host.hook_native("plugin", 0, 0xBEEF),
            Err(HookError::InvalidTarget(_))
        ));
        assert!(matches!(
            host.hook_native("plugin", 0x1_4000_2000, 0),
            Err(HookError::InvalidTarget(_))
        ));
        host.unhook("plugin", handle).unwrap();
        // Same detour may be re-installed; a different one needs a restart.
        let (_, again) = host.hook_native("plugin", target, 0xDEAD).unwrap();
        assert_eq!(again, target as usize);
        host.unhook_all("plugin");
        assert!(matches!(
            host.hook_native("plugin", target, 0xBEEF),
            Err(HookError::Backend(_))
        ));
    }

    #[test]
    fn unsupported_backend_refuses_cleanly() {
        let host = AddressingHost::from_parts(
            None,
            0,
            GameBuildInfo::default(),
            Box::new(UnsupportedBackend),
        );
        assert!(matches!(
            host.hook_native("m", 0x1000, 0x2000),
            Err(HookError::Backend(_))
        ));
        assert!(host.resolve_id("player.apply_damage").is_err());
        assert_eq!(host.build_info()["table_version"], serde_json::Value::Null);
    }

    #[test]
    fn boot_resolves_from_table_and_filters_required_ids() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("_bin")).unwrap();
        std::fs::write(dir.path().join(ID_TABLE_RELATIVE_PATH), sample_table_json()).unwrap();
        let game = sample_game(0, false, true); // world.spawn_item ambiguous
        let mapped = game.builder.build_mapped();
        let build = GameBuildInfo {
            exe_sha256: Some("ab".repeat(32)),
            ..GameBuildInfo::default()
        };
        let (host, log) = AddressingHost::boot(
            AddressingBoot {
                mods_dir: dir.path(),
                build,
                image: Some((&mapped, DEFAULT_IMAGE_BASE)),
            },
            Box::new(UnsupportedBackend),
        );
        assert!(
            log.iter().any(|l| l.contains("4 resolved, 1 failed")),
            "{log:?}"
        );
        assert_eq!(
            host.resolve_id("player.apply_damage").unwrap(),
            DEFAULT_IMAGE_BASE + u64::from(game.expected[0].1)
        );
        assert!(host
            .resolve_id("world.spawn_item")
            .unwrap_err()
            .contains("FX-E303"));
        assert!(dir
            .path()
            .join("_runtime/addrlib")
            .join(format!("{}.json", "ab".repeat(32)))
            .exists());

        let info = host.build_info();
        assert_eq!(info["ids_resolved"], 4);
        assert_eq!(info["known_build"], false);

        // Hooks outside the image's code are refused.
        assert!(matches!(
            host.hook_native("m", 0x10, 0x20),
            Err(HookError::InvalidTarget(_))
        ));
    }

    #[test]
    fn boot_uses_bundled_table_and_a_newer_standalone_overrides_it() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("_bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join(BUNDLED_ID_TABLE_FILE), sample_table_json()).unwrap();
        let game = sample_game(0, false, true);
        let mapped = game.builder.build_mapped();
        let boot = |dir: &Path| {
            AddressingHost::boot(
                AddressingBoot {
                    mods_dir: dir,
                    build: GameBuildInfo::default(),
                    image: Some((&mapped, DEFAULT_IMAGE_BASE)),
                },
                Box::new(UnsupportedBackend),
            )
        };

        // Fresh install: only the table from the runtime zip.
        let (host, log) = boot(dir.path());
        assert!(
            log.iter().any(|l| l.contains("bundled with FableExt")),
            "{log:?}"
        );
        assert!(host.resolve_id("player.apply_damage").is_ok());
        let bundled_version = host.build_info()["table_version"].as_u64().unwrap();

        // A separately downloaded, newer table wins.
        let mut newer = IdTable::from_json(sample_table_json()).unwrap();
        newer.table_version = u32::try_from(bundled_version).unwrap() + 1;
        std::fs::write(bin.join(ID_TABLE_FILE), newer.to_json().unwrap()).unwrap();
        let (host, log) = boot(dir.path());
        assert!(
            log.iter().any(|l| l.contains("separately installed")),
            "{log:?}"
        );
        assert_eq!(
            host.build_info()["table_version"].as_u64(),
            Some(bundled_version + 1)
        );
    }

    fn field_mod(id: &str, requires: &[&str]) -> ResolvedMod {
        let manifest = serde_json::json!({
            "schema_version": 1,
            "mod_id": id,
            "name": id,
            "version": "1.0.0",
            "abi_version": format!("{}.{}", fablex_abi::FABLEX_ABI_MAJOR, fablex_abi::FABLEX_ABI_MINOR),
            "requires_ids": requires,
        });
        ResolvedMod {
            mod_id: id.to_owned(),
            priority: 0,
            manifest: fablex_scene::ModManifest::from_json_value(manifest, Some(id), None).unwrap(),
            mod_dir: None,
            real_path: None,
            source_mod_name: None,
        }
    }

    fn boot_mock(world: &fablex_addrlib::MockWorld, table: &IdTable) -> AddressingHost {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("_bin")).unwrap();
        std::fs::write(
            dir.path().join(ID_TABLE_RELATIVE_PATH),
            table.to_json().unwrap(),
        )
        .unwrap();
        let mapped = world.image_mapped();
        AddressingHost::boot(
            AddressingBoot {
                mods_dir: dir.path(),
                build: GameBuildInfo::default(),
                image: Some((&mapped, world.load_base())),
            },
            Box::new(UnsupportedBackend),
        )
        .0
    }

    #[test]
    fn field_ids_follow_the_build_and_gate_required_ids() {
        use fablex_addrlib::MockWorld;
        for shift in [0, 0x30] {
            let world = MockWorld::new(0, shift);
            let host = boot_mock(&world, &MockWorld::table());
            let f = host.field("character.health").unwrap();
            assert_eq!(f.offset, 0x130 + shift);
            assert_eq!(f.value_type, fablex_bridge_api::ValueType::F32);
            assert!(host
                .resolve_id("character.health")
                .unwrap_err()
                .contains("field offset"));
            assert!(host
                .field("character.apply_damage")
                .unwrap_err()
                .contains("not a field"));
            assert!(host.field("nope.nope").unwrap_err().contains("not defined"));
            let kept = host.filter_required_ids(vec![field_mod("cheats", &["character.health"])]);
            assert!(kept.disabled.is_empty(), "{:?}", kept.diagnostics);
        }

        // A build where the health signature no longer matches disables only the mod that needs it.
        let mut table = MockWorld::table();
        let sig =
            r#"{ "kind": "field_disp", "pattern": "11 22 33 44 55 66", "disp_at": 2, "size": 4 }"#;
        table.ids.get_mut("character.health").unwrap().signatures =
            vec![serde_json::from_str(sig).unwrap()];
        let host = boot_mock(&MockWorld::new(0, 0), &table);
        let out = host.filter_required_ids(vec![
            field_mod("cheats", &["character.health"]),
            field_mod("gold", &["player.gold"]),
        ]);
        assert_eq!(out.disabled, ["cheats"]);
        assert_eq!(out.kept.len(), 1);
        assert!(
            out.diagnostics[0].to_string().contains("FX-E304"),
            "{}",
            out.diagnostics[0]
        );
    }

    /// Serializes tests that swap the process-wide active host (`set_active`).
    static ACTIVE_HOST_LOCK: Mutex<()> = Mutex::new(());

    /// What a native plugin does at load, through the C ABI only: resolve a function ID
    /// and a field ID. The same compiled code runs against every build below.
    fn plugin_on_load() -> Result<(u64, u32), fablex_abi::FablexStatus> {
        use fablex_abi::{FablexStatus, FablexStr};
        let mut address = 0u64;
        let (mut offset, mut ty) = (0u32, 0u32);
        // SAFETY: valid strings and out-pointers for the duration of each call.
        let st = unsafe {
            ffi::host_resolve_id(
                core::ptr::null_mut(),
                FablexStr::from_str("era_plugin"),
                FablexStr::from_str("character.apply_damage"),
                &mut address,
            )
        };
        if st != FablexStatus::Ok {
            return Err(st);
        }
        // SAFETY: as above.
        let st = unsafe {
            ffi::host_resolve_field(
                core::ptr::null_mut(),
                FablexStr::from_str("era_plugin"),
                FablexStr::from_str("character.health"),
                &mut offset,
                &mut ty,
            )
        };
        if st != FablexStatus::Ok {
            return Err(st);
        }
        Ok((address, offset))
    }

    /// One native build across ID tables (issue #107): a plugin that only uses IDs keeps
    /// working on a later game build with a newer table, with no rebuild. The code moved
    /// and a struct grew between the two builds; the plugin's code is the same.
    #[test]
    fn one_plugin_build_works_across_builds_and_id_tables() {
        use fablex_addrlib::MockWorld;
        let _lock = ACTIVE_HOST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        let old_world = MockWorld::new(0, 0);
        let new_world = MockWorld::new(0x20, 0x30);
        let old_table = MockWorld::table();
        let mut new_table = MockWorld::table();
        new_table.table_version += 1;

        let mut seen = Vec::new();
        for (world, table) in [(&old_world, &old_table), (&new_world, &new_table)] {
            set_active(Some(Arc::new(boot_mock(world, table))));
            let got = plugin_on_load();
            set_active(None);
            let (address, offset) = got.expect("plugin resolves its IDs");
            // The address points at the real function on this build ...
            let rva = usize::try_from(address - world.load_base()).unwrap();
            assert_eq!(
                &world.image_mapped()[rva..rva + 5],
                &[0x48, 0x89, 0x6C, 0x24, 0x10],
                "apply_damage prologue"
            );
            // ... and the field offset is this build's.
            assert_eq!(offset, world.offsets.health);
            seen.push((address, offset));
        }
        assert_eq!(seen[1].0 - seen[0].0, 0x20, "function moved with the code");
        assert_eq!(seen[1].1 - seen[0].1, 0x30, "field moved with the struct");
    }

    /// An ID the new table no longer has fails only for the mods that require it; other
    /// mods, and plugins that do not use it, load as before.
    #[test]
    fn id_dropped_from_new_table_disables_only_its_mods() {
        use fablex_addrlib::MockWorld;
        let _lock = ACTIVE_HOST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        let world = MockWorld::new(0x20, 0x30);
        let mut table = MockWorld::table();
        table.table_version += 1;
        assert!(table.ids.remove("character.health").is_some());
        let host = Arc::new(boot_mock(&world, &table));

        let out = host.filter_required_ids(vec![
            field_mod("needs_health", &["character.health"]),
            field_mod("needs_gold", &["player.gold"]),
            field_mod("needs_nothing", &[]),
        ]);
        assert_eq!(out.disabled, ["needs_health"]);
        let kept: Vec<_> = out.kept.iter().map(|m| m.mod_id.as_str()).collect();
        assert_eq!(kept, ["needs_gold", "needs_nothing"]);
        assert!(out.diagnostics[0].to_string().contains("FX-E304"));
        assert!(out.diagnostics[0].to_string().contains("character.health"));

        // A plugin that calls resolve for the dropped ID gets a clean "not found", no crash.
        set_active(Some(Arc::clone(&host)));
        let got = plugin_on_load();
        set_active(None);
        assert_eq!(got, Err(fablex_abi::FablexStatus::ErrNotFound));
    }

    #[test]
    fn native_resolve_field_reports_offset_and_type() {
        let _lock = ACTIVE_HOST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use fablex_abi::{FablexStatus, FablexStr};
        let world = fablex_addrlib::MockWorld::new(0, 0x10);
        let host = Arc::new(boot_mock(&world, &fablex_addrlib::MockWorld::table()));
        set_active(Some(Arc::clone(&host)));
        let (mut off, mut ty) = (0u32, 0u32);
        let st = unsafe {
            ffi::host_resolve_field(
                core::ptr::null_mut(),
                FablexStr::from_str("m"),
                FablexStr::from_str("player.gold"),
                &mut off,
                &mut ty,
            )
        };
        let miss = unsafe {
            ffi::host_resolve_field(
                core::ptr::null_mut(),
                FablexStr::from_str("m"),
                FablexStr::from_str("character.apply_damage"),
                &mut off,
                core::ptr::null_mut(),
            )
        };
        set_active(None);
        assert_eq!(st, FablexStatus::Ok);
        assert_eq!(off, 0x1B0);
        assert_eq!(ty, fablex_abi::FABLEX_VALUE_I32);
        assert_eq!(miss, FablexStatus::ErrNotFound);
    }

    #[test]
    fn boot_without_table_or_image_leaves_everything_unresolved() {
        let dir = tempfile::tempdir().unwrap();
        let (host, log) = AddressingHost::boot(
            AddressingBoot {
                mods_dir: dir.path(),
                build: GameBuildInfo::default(),
                image: None,
            },
            Box::new(UnsupportedBackend),
        );
        assert_eq!(log.len(), 2, "{log:?}");
        assert!(host.resolution().is_none());
    }

    #[test]
    fn reserved_seam_target_refuses_native_and_script_hooks_with_conflict() {
        let _lock = ACTIVE_HOST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use fablex_abi::{FablexStatus, FablexStr};

        let world = fablex_addrlib::MockWorld::new(0, 0);
        let host = Arc::new(boot_mock(&world, &fablex_addrlib::MockWorld::table()));
        let target = host
            .reserve_seam_id("character.apply_damage", "combat.damage")
            .expect("character.apply_damage resolves in MockWorld");
        assert_eq!(host.reserved_seam(target).as_deref(), Some("combat.damage"));

        // Direct native hook returns HookError::Conflict naming the seam.
        let err = host
            .hook_native("bad_mod", target, 0xDEAD_BEEF)
            .expect_err("reserved seam target must refuse native hook");
        match &err {
            HookError::Conflict { target: t, owner } => {
                assert_eq!(*t, target);
                assert!(
                    owner.contains("combat.damage"),
                    "expected seam name in owner, got '{owner}'"
                );
            }
            other => panic!("expected HookError::Conflict, got {other:?}"),
        }

        // Scripted hook also returns HookError::Conflict naming the seam.
        let serr = host
            .hook_scripted(
                "bad_lua",
                target,
                0,
                four_ints(),
                Arc::new(|args, orig| orig(args)),
            )
            .expect_err("reserved seam target must refuse scripted hook");
        assert!(matches!(serr, HookError::Conflict { .. }), "{serr:?}");
        assert!(serr.to_string().contains("combat.damage"), "{serr}");

        // FFI `host_hook_install` returns ErrConflict.
        set_active(Some(Arc::clone(&host)));
        let mut orig: *const core::ffi::c_void = core::ptr::null();
        let mut handle = 0u64;
        let status = unsafe {
            ffi::host_hook_install(
                core::ptr::null_mut(),
                FablexStr::from_str("bad_native"),
                target,
                0xDEAD_BEEF as *const core::ffi::c_void,
                &mut orig,
                &mut handle,
            )
        };
        set_active(None);
        assert_eq!(status, FablexStatus::ErrConflict);

        // Unreserving clears the reservation cleanly.
        host.unreserve_seam_target(target);
        assert!(host.reserved_seam(target).is_none());
    }
}
