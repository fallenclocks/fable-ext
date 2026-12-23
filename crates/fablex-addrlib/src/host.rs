//! Engine-agnostic interface the runtime exposes to scripts and plugins for
//! resolving IDs and installing host-owned hooks.
//!
//! `fablex-stage` implements it on top of the resolver and MinHook; `fablex-script`
//! consumes it for the `fablex.addr` Lua table; tests use in-memory doubles.

use std::sync::Arc;

use fablex_bridge_api::{MemoryAccess, ModSide, ValueType};

use crate::table::{FunctionPrototype, ParamType, ReturnType, MAX_SCRIPT_HOOK_ARGS};

/// Typed argument or return value crossing a script function hook (`#269`, `#270`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HookArgValue {
    /// Void return (no value).
    Void,
    /// 64-bit pointer value.
    Ptr(u64),
    /// 64-bit signed integer value.
    Int(i64),
    /// 32-bit floating-point value.
    F32(f32),
    /// 64-bit floating-point value.
    F64(f64),
    /// Boolean value.
    Bool(bool),
}

impl HookArgValue {
    /// Coerces this value to a raw 64-bit integer representation (used for backwards-compatible
    /// integer helpers).
    #[must_use]
    pub const fn as_raw_u64(self) -> u64 {
        match self {
            Self::Void => 0,
            Self::Ptr(p) => p,
            Self::Int(i) => i as u64,
            Self::F32(f) => f.to_bits() as u64,
            Self::F64(f) => f.to_bits(),
            Self::Bool(b) => b as u64,
        }
    }

    /// `true` when this value can be passed as `ty` without converting it.
    #[must_use]
    pub const fn is_a(self, ty: ParamType) -> bool {
        matches!(
            (self, ty),
            (Self::Ptr(_), ParamType::Ptr)
                | (Self::Int(_), ParamType::Int)
                | (Self::F32(_), ParamType::F32)
                | (Self::F64(_), ParamType::F64)
                | (Self::Bool(_), ParamType::Bool)
        )
    }
}

/// Checks `args` against `proto` before a call into the game: the same count, at most
/// [`MAX_SCRIPT_HOOK_ARGS`], and exactly the declared types.
pub fn check_call_args(
    id: &str,
    proto: &FunctionPrototype,
    args: &[HookArgValue],
) -> Result<(), String> {
    if proto.args.len() > MAX_SCRIPT_HOOK_ARGS {
        return Err(format!(
            "'{id}' takes {} arguments; at most {MAX_SCRIPT_HOOK_ARGS} can be passed (use a Tier 3 native plugin)",
            proto.args.len()
        ));
    }
    if proto.args.len() != args.len() {
        return Err(format!(
            "'{id}' takes {} argument(s), got {}",
            proto.args.len(),
            args.len()
        ));
    }
    match args
        .iter()
        .zip(&proto.args)
        .position(|(a, ty)| !a.is_a(*ty))
    {
        None => Ok(()),
        Some(i) => Err(format!(
            "argument {} of '{id}' must be {:?}, got {:?}",
            i + 1,
            proto.args[i],
            args[i]
        )),
    }
}

/// How deep calls into the game may nest: a hook that calls the function it hooks would
/// otherwise run until the game's stack is gone.
pub const MAX_NESTED_CALLS: u32 = 16;

thread_local! {
    static CALL_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// One running [`Addressing::call_function`] on this thread. Dropping it ends the call.
#[derive(Debug)]
pub struct NestedCall {
    /// Counts for the thread that made it, so it has to stay there.
    _not_send: std::marker::PhantomData<*const ()>,
}

impl NestedCall {
    /// Starts a call, or refuses the one that would exceed [`MAX_NESTED_CALLS`].
    pub fn enter(id: &str) -> Result<Self, String> {
        CALL_DEPTH.with(|depth| {
            if depth.get() >= MAX_NESTED_CALLS {
                return Err(format!(
                    "cannot call '{id}': {MAX_NESTED_CALLS} calls are already running inside each other (does a hook call the function it hooks?)"
                ));
            }
            depth.set(depth.get() + 1);
            Ok(Self {
                _not_send: std::marker::PhantomData,
            })
        })
    }
}

impl Drop for NestedCall {
    fn drop(&mut self) {
        CALL_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

/// Register- and stack-preserving call frame exchanged with the Windows x64 script hook thunk
/// (`#270`).
///
/// Field layout is fixed (`#[repr(C)]`) and matched by `fablex_script_hook_entry` and
/// `fablex_call_original_with_frame`:
/// - `ints`: offsets `0x00..0x40` (`rcx`, `rdx`, `r8`, `r9`, stack args 4..7)
/// - `floats`: offsets `0x40..0x60` (`xmm0`..`xmm3` lower 64 bits)
/// - `ret_int`: offset `0x60` (`rax`)
/// - `ret_float`: offset `0x68` (`xmm0` lower 64 bits)
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RawCallFrame {
    /// Integer register slots (`0..4`) and caller stack argument slots (`4..8`).
    pub ints: [u64; MAX_SCRIPT_HOOK_ARGS],
    /// Floating-point register slots (`xmm0`..`xmm3`, lower 64 bits).
    pub floats: [u64; 4],
    /// Integer / pointer / bool return register (`rax`).
    pub ret_int: u64,
    /// Floating-point return register (`xmm0`, lower 64 bits).
    pub ret_float: u64,
}

impl RawCallFrame {
    /// Decodes typed arguments from this raw call frame using `proto`.
    #[must_use]
    pub fn decode_args(&self, proto: &FunctionPrototype) -> Vec<HookArgValue> {
        let mut out = Vec::with_capacity(proto.args.len().min(MAX_SCRIPT_HOOK_ARGS));
        for (i, ty) in proto.args.iter().take(MAX_SCRIPT_HOOK_ARGS).enumerate() {
            let val = match ty {
                ParamType::Ptr => HookArgValue::Ptr(self.ints[i]),
                ParamType::Int => HookArgValue::Int(self.ints[i] as i64),
                ParamType::Bool => HookArgValue::Bool((self.ints[i] & 0xFF) != 0),
                ParamType::F32 => {
                    let bits = if i < 4 { self.floats[i] } else { self.ints[i] } as u32;
                    HookArgValue::F32(f32::from_bits(bits))
                }
                ParamType::F64 => {
                    let bits = if i < 4 { self.floats[i] } else { self.ints[i] };
                    HookArgValue::F64(f64::from_bits(bits))
                }
            };
            out.push(val);
        }
        out
    }

    /// Encodes typed arguments into this raw call frame according to `proto` (leaving untouched
    /// slots preserved from the original call frame).
    pub fn encode_args(&mut self, proto: &FunctionPrototype, values: &[HookArgValue]) {
        for (i, (ty, val)) in proto
            .args
            .iter()
            .take(MAX_SCRIPT_HOOK_ARGS)
            .zip(values.iter())
            .enumerate()
        {
            match (ty, *val) {
                (ParamType::Ptr, HookArgValue::Ptr(p)) => self.ints[i] = p,
                (ParamType::Ptr, HookArgValue::Int(v)) => self.ints[i] = v as u64,
                (ParamType::Int, HookArgValue::Int(v)) => self.ints[i] = v as u64,
                (ParamType::Int, HookArgValue::Ptr(p)) => self.ints[i] = p,
                (ParamType::Int, HookArgValue::F64(f)) => self.ints[i] = (f as i64) as u64,
                (ParamType::Bool, HookArgValue::Bool(b)) => self.ints[i] = u64::from(b),
                (ParamType::Bool, HookArgValue::Int(v)) => self.ints[i] = u64::from(v != 0),
                (ParamType::F32, HookArgValue::F32(f)) => {
                    let bits = u64::from(f.to_bits());
                    if i < 4 {
                        self.floats[i] = bits;
                    } else {
                        self.ints[i] = bits;
                    }
                }
                (ParamType::F32, HookArgValue::F64(f)) => {
                    let bits = u64::from((f as f32).to_bits());
                    if i < 4 {
                        self.floats[i] = bits;
                    } else {
                        self.ints[i] = bits;
                    }
                }
                (ParamType::F32, HookArgValue::Int(v)) => {
                    let bits = u64::from((v as f32).to_bits());
                    if i < 4 {
                        self.floats[i] = bits;
                    } else {
                        self.ints[i] = bits;
                    }
                }
                (ParamType::F64, HookArgValue::F64(f)) => {
                    let bits = f.to_bits();
                    if i < 4 {
                        self.floats[i] = bits;
                    } else {
                        self.ints[i] = bits;
                    }
                }
                (ParamType::F64, HookArgValue::F32(f)) => {
                    let bits = f64::from(f).to_bits();
                    if i < 4 {
                        self.floats[i] = bits;
                    } else {
                        self.ints[i] = bits;
                    }
                }
                (ParamType::F64, HookArgValue::Int(v)) => {
                    let bits = (v as f64).to_bits();
                    if i < 4 {
                        self.floats[i] = bits;
                    } else {
                        self.ints[i] = bits;
                    }
                }
                _ => {}
            }
        }
    }

    /// Decodes the return value of `proto` from this raw call frame.
    #[must_use]
    pub fn decode_return(&self, proto: &FunctionPrototype) -> HookArgValue {
        match proto.ret {
            ReturnType::Void => HookArgValue::Void,
            ReturnType::Ptr => HookArgValue::Ptr(self.ret_int),
            ReturnType::Int => HookArgValue::Int(self.ret_int as i64),
            ReturnType::Bool => HookArgValue::Bool((self.ret_int & 0xFF) != 0),
            ReturnType::F32 => HookArgValue::F32(f32::from_bits(self.ret_float as u32)),
            ReturnType::F64 => HookArgValue::F64(f64::from_bits(self.ret_float)),
        }
    }

    /// Encodes a typed return value into this raw call frame according to `proto`.
    pub fn encode_return(&mut self, proto: &FunctionPrototype, value: HookArgValue) {
        match (proto.ret, value) {
            (ReturnType::Void, _) => {}
            (ReturnType::Ptr, HookArgValue::Ptr(p)) => self.ret_int = p,
            (ReturnType::Ptr, HookArgValue::Int(i)) => self.ret_int = i as u64,
            (ReturnType::Int, HookArgValue::Int(i)) => self.ret_int = i as u64,
            (ReturnType::Int, HookArgValue::Ptr(p)) => self.ret_int = p,
            (ReturnType::Int, HookArgValue::F64(f)) => self.ret_int = (f as i64) as u64,
            (ReturnType::Bool, HookArgValue::Bool(b)) => self.ret_int = u64::from(b),
            (ReturnType::Bool, HookArgValue::Int(i)) => self.ret_int = u64::from(i != 0),
            (ReturnType::F32, HookArgValue::F32(f)) => self.ret_float = u64::from(f.to_bits()),
            (ReturnType::F32, HookArgValue::F64(f)) => {
                self.ret_float = u64::from((f as f32).to_bits());
            }
            (ReturnType::F32, HookArgValue::Int(i)) => {
                self.ret_float = u64::from((i as f32).to_bits());
            }
            (ReturnType::F64, HookArgValue::F64(f)) => self.ret_float = f.to_bits(),
            (ReturnType::F64, HookArgValue::F32(f)) => self.ret_float = f64::from(f).to_bits(),
            (ReturnType::F64, HookArgValue::Int(i)) => self.ret_float = (i as f64).to_bits(),
            _ => {}
        }
    }
}

/// Callback for a script-owned hook (`#270`).
///
/// Receives typed arguments decoded by the function's [`FunctionPrototype`] and a closure that
/// runs the next mod in load order (or the original game function when last), returning the
/// typed result.
pub type ScriptedHookFn = Arc<
    dyn Fn(&[HookArgValue], &dyn Fn(&[HookArgValue]) -> HookArgValue) -> HookArgValue + Send + Sync,
>;

/// Result of installing a chained script hook (`#270`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptHookInstall {
    /// Hook handle owned by the installing mod.
    pub handle: u64,
    /// Other mods already hooking this same target (non-empty when hooks overlap).
    pub existing_owners: Vec<String>,
}

/// Why a hook could not be installed or removed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HookError {
    /// Another mod already owns an exclusive native hook (or pipeline seam) on this target.
    #[error("target {target:#X} is already hooked by mod '{owner}'")]
    Conflict {
        /// Absolute target address.
        target: u64,
        /// `mod_id` of the current owner.
        owner: String,
    },
    /// The handle does not exist or belongs to another mod.
    #[error("unknown hook handle {0}")]
    UnknownHandle(u64),
    /// The target or detour is not usable.
    #[error("invalid hook target: {0}")]
    InvalidTarget(String),
    /// The function's prototype is missing or cannot be carried by a Lua hook (`#269`).
    #[error("unsupported script hook prototype: {0}")]
    UnsupportedPrototype(String),
    /// All script hook slots are in use.
    #[error("no free script hook slots (maximum {0})")]
    NoCapacity(usize),
    /// The ID did not resolve, or the mod did not declare it.
    #[error("{0}")]
    Unresolved(String),
    /// The platform hook engine failed.
    #[error("hook engine error: {0}")]
    Backend(String),
}

/// A resolved `field_offset` ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldRef {
    /// Byte offset inside the object on the running build.
    pub offset: u32,
    /// Scalar type of the field.
    pub value_type: ValueType,
}

/// Address resolution and hook installation as seen by mods.
pub trait Addressing: Send + Sync {
    /// Resolves `id` to an absolute address in the running game.
    fn resolve_id(&self, id: &str) -> Result<u64, String>;

    /// Running game build as a JSON object.
    fn build_info(&self) -> serde_json::Value;

    /// Returns the declared [`FunctionPrototype`] for `id`, if the ID table defines one (`#269`).
    fn prototype(&self, _id: &str) -> Option<FunctionPrototype> {
        None
    }

    /// Calls the function behind `id` with `args`, which must match its prototype exactly
    /// ([`check_call_args`]). `caller` is the mod (or part of FableExt) named if the game
    /// function crashes. Hooks on the function run, as for any other call. Call this on
    /// the frame thread only.
    fn call_function(
        &self,
        _caller: &str,
        id: &str,
        _args: &[HookArgValue],
    ) -> Result<HookArgValue, String> {
        Err(format!("cannot call '{id}': this runtime has no game code"))
    }

    /// Installs a native detour on `target` for `mod_id`. Returns
    /// `(handle, original)` where `original` is the trampoline address.
    fn hook_native(
        &self,
        mod_id: &str,
        target: u64,
        detour: usize,
    ) -> Result<(u64, usize), HookError>;

    /// Installs a script hook on `target` for `mod_id` using `prototype` and `load_order_index`
    /// (`#269`, `#270`). Multiple script mods may hook the same target and chain in load order.
    fn hook_scripted(
        &self,
        mod_id: &str,
        target: u64,
        load_order_index: usize,
        prototype: FunctionPrototype,
        callback: ScriptedHookFn,
    ) -> Result<ScriptHookInstall, HookError>;

    /// Removes a hook owned by `mod_id`.
    fn unhook(&self, mod_id: &str, handle: u64) -> Result<(), HookError>;

    /// Removes every hook that one part of `mod_id` installed (on its unload or hot reload):
    /// [`Self::hook_scripted`] hooks for its Lua side, [`Self::hook_native`] ones for its plugins.
    fn unhook_all(&self, mod_id: &str, side: ModSide);

    /// Resolves a `field_offset` ID to its offset and type on the running build.
    fn field(&self, id: &str) -> Result<FieldRef, String> {
        Err(format!("field ID '{id}' is not available in this runtime"))
    }

    /// Checked access to game memory for field reads and writes, when available.
    fn memory(&self) -> Option<Arc<dyn MemoryAccess>> {
        None
    }

    /// `true` when `id` resolved on this build, whatever its kind (used for `requires_ids`).
    fn is_resolved(&self, id: &str) -> Result<(), String> {
        self.resolve_id(id)
            .map(|_| ())
            .or_else(|why| self.field(id).map(|_| ()).map_err(|_| why))
    }

    /// Reserves `target` for a core-managed value pipeline `seam` so raw detours
    /// (`fablex.addr.hook` and native `hook_install`) are refused with [`HookError::Conflict`].
    fn reserve_seam_target(&self, _target: u64, _seam: &str) {}

    /// Releases a seam reservation previously recorded with [`Self::reserve_seam_target`].
    fn unreserve_seam_target(&self, _target: u64) {}

    /// Returns the pipeline seam name reserving `target`, if any.
    fn reserved_seam(&self, _target: u64) -> Option<String> {
        None
    }
}

/// Reads field `id` of the object at `object` through `addressing`.
pub fn read_field(
    addressing: &dyn Addressing,
    object: u64,
    id: &str,
) -> Result<fablex_bridge_api::FieldValue, String> {
    let field = addressing.field(id)?;
    let memory = addressing
        .memory()
        .ok_or("game memory is not accessible in this runtime")?;
    if object == 0 {
        return Err(format!("cannot read '{id}' of a null object"));
    }
    let mut buf = vec![0u8; field.value_type.size()];
    memory.read(object.wrapping_add(u64::from(field.offset)), &mut buf)?;
    field
        .value_type
        .decode(&buf)
        .ok_or_else(|| format!("cannot decode '{id}'"))
}

/// Writes field `id` of the object at `object` through `addressing`.
pub fn write_field(
    addressing: &dyn Addressing,
    object: u64,
    id: &str,
    value: fablex_bridge_api::FieldValue,
) -> Result<(), String> {
    let field = addressing.field(id)?;
    let memory = addressing
        .memory()
        .ok_or("game memory is not accessible in this runtime")?;
    if object == 0 {
        return Err(format!("cannot write '{id}' of a null object"));
    }
    let bytes = field
        .value_type
        .encode(value)
        .map_err(|e| format!("'{id}': {e}"))?;
    memory.write(object.wrapping_add(u64::from(field.offset)), &bytes)
}
