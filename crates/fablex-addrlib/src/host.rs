//! Engine-agnostic interface the runtime exposes to scripts and plugins for
//! resolving IDs and installing host-owned hooks.
//!
//! `fablex-stage` implements it on top of the resolver and MinHook; `fablex-script`
//! consumes it for the `fablex.addr` Lua table; tests use in-memory doubles.

use std::sync::Arc;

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
}
