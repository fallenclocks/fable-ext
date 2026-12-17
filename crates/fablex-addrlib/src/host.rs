//! Engine-agnostic interface the runtime exposes to scripts and plugins for
//! resolving IDs and installing host-owned hooks.
//!
//! `fablex-stage` implements it on top of the resolver and MinHook; `fablex-script`
//! consumes it for the `fablex.addr` Lua table; tests use in-memory doubles.

use std::sync::Arc;

use fablex_bridge_api::{MemoryAccess, ValueType};

/// Callback for a script-owned hook.
///
/// Receives the first four integer/pointer arguments of the hooked call and a
/// function that runs the original with (possibly modified) arguments, and returns
/// the value the hooked call should return.
pub type ScriptedHookFn = Arc<dyn Fn([u64; 4], &dyn Fn([u64; 4]) -> u64) -> u64 + Send + Sync>;

/// Why a hook could not be installed or removed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HookError {
    /// Another mod already owns a hook on this target.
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

    /// Installs a native detour on `target` for `mod_id`. Returns
    /// `(handle, original)` where `original` is the trampoline address.
    fn hook_native(
        &self,
        mod_id: &str,
        target: u64,
        detour: usize,
    ) -> Result<(u64, usize), HookError>;

    /// Installs a script hook on `target` for `mod_id` (integer/pointer arguments
    /// only). Returns the hook handle.
    fn hook_scripted(
        &self,
        mod_id: &str,
        target: u64,
        callback: ScriptedHookFn,
    ) -> Result<u64, HookError>;

    /// Removes a hook owned by `mod_id`.
    fn unhook(&self, mod_id: &str, handle: u64) -> Result<(), HookError>;

    /// Removes every hook owned by `mod_id` (on unload or hot reload).
    fn unhook_all(&self, mod_id: &str);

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
