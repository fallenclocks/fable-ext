//! Core ABI version constants, domain identifiers, and compatibility helpers.

/// Major version of the FableExt Tier 3 C ABI.
///
/// `0` means unstable: the ABI stays `0.x` until the day-one runbook is done and the first game
/// patch has been handled (expected about a month after launch), and may still change incompatibly. It becomes `1` once frozen.
pub const FABLEX_ABI_MAJOR: u32 = 0;

/// Minor version of the FableExt Tier 3 C ABI.
///
/// Purely additive host functions are appended at the end of `FablexHostApi` and detected
/// via `struct_size`. The host accepts native plugins within the inclusive supported range
/// [`FABLEX_ABI_MIN_MAJOR`].[`FABLEX_ABI_MIN_MINOR`]..=[`FABLEX_ABI_MAJOR`].[`FABLEX_ABI_MINOR`].
pub const FABLEX_ABI_MINOR: u32 = 3;

/// Oldest Tier 3 C ABI major version this host still accepts.
///
/// Keeping a declared minimum allows `1.0` to continue accepting plugins built for the last
/// `0.x` ABI without forcing rebuilds.
pub const FABLEX_ABI_MIN_MAJOR: u32 = 0;

/// Oldest Tier 3 C ABI minor version this host still accepts (paired with [`FABLEX_ABI_MIN_MAJOR`]).
pub const FABLEX_ABI_MIN_MINOR: u32 = 3;

/// Packed `0.1` version (`(0 << 16) | 1`) for `0.x-experimental` RPG domain vtables.
///
/// Written as an explicit integer literal so `cbindgen` emits `#define` reliably.
pub const FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1: u32 = 0x0000_0001;

/// Domain identifier for the `0.x-experimental` Character domain (`FablexCharacterV0`).
pub const FABLEX_DOMAIN_CHARACTER: u32 = 1;

/// Domain identifier for the `0.x-experimental` UI domain (`FablexUiV0`).
pub const FABLEX_DOMAIN_UI: u32 = 2;

/// Domain identifier for the `0.x-experimental` Economy domain (`FablexEconomyV0`).
pub const FABLEX_DOMAIN_ECONOMY: u32 = 3;

/// Domain identifier for the `0.x-experimental` NPC Social domain (`FablexNpcSocialV0`).
pub const FABLEX_DOMAIN_NPC_SOCIAL: u32 = 4;

/// Domain identifier for the `0.x-experimental` Combat domain (`FablexCombatV0`).
pub const FABLEX_DOMAIN_COMBAT: u32 = 5;

/// Domain identifier for the `0.x-experimental` World domain (`FablexWorldV0`).
pub const FABLEX_DOMAIN_WORLD: u32 = 6;

/// `resolve_field` value type: signed 8-bit integer.
pub const FABLEX_VALUE_I8: u32 = 1;

/// `resolve_field` value type: unsigned 8-bit integer.
pub const FABLEX_VALUE_U8: u32 = 2;

/// `resolve_field` value type: signed 16-bit integer.
pub const FABLEX_VALUE_I16: u32 = 3;

/// `resolve_field` value type: unsigned 16-bit integer.
pub const FABLEX_VALUE_U16: u32 = 4;

/// `resolve_field` value type: signed 32-bit integer.
pub const FABLEX_VALUE_I32: u32 = 5;

/// `resolve_field` value type: unsigned 32-bit integer.
pub const FABLEX_VALUE_U32: u32 = 6;

/// `resolve_field` value type: signed 64-bit integer.
pub const FABLEX_VALUE_I64: u32 = 7;

/// `resolve_field` value type: unsigned 64-bit integer.
pub const FABLEX_VALUE_U64: u32 = 8;

/// `resolve_field` value type: 32-bit float.
pub const FABLEX_VALUE_F32: u32 = 9;

/// `resolve_field` value type: 64-bit float.
pub const FABLEX_VALUE_F64: u32 = 10;

/// `resolve_field` value type: one-byte boolean.
pub const FABLEX_VALUE_BOOL: u32 = 11;

/// `resolve_field` value type: 64-bit pointer.
pub const FABLEX_VALUE_PTR: u32 = 12;

/// `morph_set` flag: move along a straight line instead of easing in and out.
pub const FABLEX_MORPH_LINEAR: u32 = 1;

/// `morph_set` flag: keep the value for this session only (not in the per-actor co-save).
pub const FABLEX_MORPH_NO_SAVE: u32 = 2;

/// `morph_set` result: the actor is loaded and the engine applies it from the next frame.
pub const FABLEX_MORPH_APPLIED: u32 = 0;

/// `morph_set` result: the actor is not loaded; the value is applied when its model is ready.
pub const FABLEX_MORPH_PENDING: u32 = 1;

/// `morph_set` result: the engine side is not live on this build (`morphs.apply` absent); the
/// value is kept and saved.
pub const FABLEX_MORPH_NOT_APPLIED_YET: u32 = 2;

/// Value pipeline phase 0: `Validate` (may veto on vetoable seams; cannot change the value).
pub const FABLEX_PIPELINE_PHASE_VALIDATE: u32 = 0;

/// Value pipeline phase 1: `BaseOverride` (replaces base value; at most one takes effect).
pub const FABLEX_PIPELINE_PHASE_BASE_OVERRIDE: u32 = 1;

/// Value pipeline phase 2: `Additive` (flat delta summed before multiplication).
pub const FABLEX_PIPELINE_PHASE_ADDITIVE: u32 = 2;

/// Value pipeline phase 3: `Multiplicative` (factor multiplied after additive sum).
pub const FABLEX_PIPELINE_PHASE_MULTIPLICATIVE: u32 = 3;

/// Value pipeline phase 4: `Clamp` (intersects min/max bounds).
pub const FABLEX_PIPELINE_PHASE_CLAMP: u32 = 4;

/// Value pipeline phase 5: `PostCommit` (observes final committed value; side effects permitted).
pub const FABLEX_PIPELINE_PHASE_POST_COMMIT: u32 = 5;

/// `pipeline_register` / `pipeline_constant` flag for `BaseOverride`: weak override (`set_if_default`).
pub const FABLEX_PIPELINE_FLAG_WEAK: u32 = 1;

/// `FablexPipelineOutput::clamp_mask` / `pipeline_constant` flag: lower bound is present.
pub const FABLEX_PIPELINE_CLAMP_HAS_MIN: u32 = 1;

/// `FablexPipelineOutput::clamp_mask` / `pipeline_constant` flag: upper bound is present.
pub const FABLEX_PIPELINE_CLAMP_HAS_MAX: u32 = 2;

/// Input device bit: keyboard (`input_capture`, `FablexInputState::captured` / `blocked`).
pub const FABLEX_INPUT_KEYBOARD: u32 = 1;
/// Input device bit: mouse position, buttons and wheel.
pub const FABLEX_INPUT_MOUSE: u32 = 2;
/// `input_capture` flag: while this mod holds the mouse, do not draw FableExt's cursor (the mod
/// draws its own, or uses only the relative movement). An open window still shows it.
pub const FABLEX_INPUT_HIDE_CURSOR: u32 = 0x100;
/// `input_capture` flag: while this mod holds the mouse, keep the cursor where it is.
/// `mouse_dx` / `mouse_dy` go on, so the mouse can turn a camera. An open window that uses the
/// mouse frees the cursor. FableExt from before this flag refuses it as an unknown bit.
pub const FABLEX_INPUT_HOLD_CURSOR: u32 = 0x200;

/// `FablexInputEvent::kind`: a key went down. `code` is its Win32 virtual-key code.
pub const FABLEX_INPUT_EVENT_KEY_DOWN: u32 = 1;
/// `FablexInputEvent::kind`: a key came up. `code` is its Win32 virtual-key code.
pub const FABLEX_INPUT_EVENT_KEY_UP: u32 = 2;
/// `FablexInputEvent::kind`: a mouse button went down. `code` is the button, `x`/`y` the position.
pub const FABLEX_INPUT_EVENT_BUTTON_DOWN: u32 = 3;
/// `FablexInputEvent::kind`: a mouse button came up. `code` is the button, `x`/`y` the position.
pub const FABLEX_INPUT_EVENT_BUTTON_UP: u32 = 4;
/// `FablexInputEvent::kind`: the wheel moved by `x` (sideways) and `y` (up is positive) notches.
pub const FABLEX_INPUT_EVENT_WHEEL: u32 = 5;

/// Mouse button number: left.
pub const FABLEX_MOUSE_LEFT: u32 = 0;
/// Mouse button number: right.
pub const FABLEX_MOUSE_RIGHT: u32 = 1;
/// Mouse button number: middle.
pub const FABLEX_MOUSE_MIDDLE: u32 = 2;
/// Mouse button number: first side button.
pub const FABLEX_MOUSE_X1: u32 = 3;
/// Mouse button number: second side button.
pub const FABLEX_MOUSE_X2: u32 = 4;

/// `FablexInputEvent::modifiers` bit: Ctrl.
pub const FABLEX_MODIFIER_CTRL: u32 = 1;
/// `FablexInputEvent::modifiers` bit: Shift.
pub const FABLEX_MODIFIER_SHIFT: u32 = 2;
/// `FablexInputEvent::modifiers` bit: Alt.
pub const FABLEX_MODIFIER_ALT: u32 = 4;
/// `FablexInputEvent::modifiers` bit: Windows key.
pub const FABLEX_MODIFIER_SUPER: u32 = 8;

/// Exported C symbol name required on Tier 3 native plugin dynamic libraries.
pub const FABLEX_PLUGIN_ENTRY_SYMBOL: &str = "fablex_plugin_entry";

/// Packs a `(major, minor)` domain vtable version into a single `u32`.
///
/// The upper 16 bits hold `major` and the lower 16 bits hold `minor`.
#[must_use]
pub const fn pack_domain_version(major: u16, minor: u16) -> u32 {
    ((major as u32) << 16) | (minor as u32)
}

/// Unpacks a packed `u32` domain vtable version into `(major, minor)`.
#[must_use]
pub const fn unpack_domain_version(packed: u32) -> (u16, u16) {
    ((packed >> 16) as u16, (packed & 0xFFFF) as u16)
}

/// Outcome of comparing a native plugin's target ABI against the host's supported range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbiCompatibility {
    /// Plugin ABI lies inside `(min_major, min_minor)..=(host_major, host_minor)`.
    Compatible,
    /// Plugin ABI is older than the host's minimum supported ABI ("update the mod").
    PluginTooOld,
    /// Plugin ABI is newer than the host's current ABI ("update FableExt").
    HostTooOld,
}

/// Compares a plugin targeting `(plugin_major, plugin_minor)` against an inclusive supported
/// range `(min_major, min_minor)..=(host_major, host_minor)`.
#[must_use]
pub const fn check_abi_range(
    plugin_major: u32,
    plugin_minor: u32,
    min_major: u32,
    min_minor: u32,
    host_major: u32,
    host_minor: u32,
) -> AbiCompatibility {
    if plugin_major < min_major || (plugin_major == min_major && plugin_minor < min_minor) {
        AbiCompatibility::PluginTooOld
    } else if plugin_major > host_major || (plugin_major == host_major && plugin_minor > host_minor)
    {
        AbiCompatibility::HostTooOld
    } else {
        AbiCompatibility::Compatible
    }
}

/// Checks a native plugin's ABI `(plugin_major, plugin_minor)` against this host's supported
/// range [`FABLEX_ABI_MIN_MAJOR`].[`FABLEX_ABI_MIN_MINOR`]..=[`FABLEX_ABI_MAJOR`].[`FABLEX_ABI_MINOR`].
#[must_use]
pub const fn check_abi_for_host(plugin_major: u32, plugin_minor: u32) -> AbiCompatibility {
    check_abi_range(
        plugin_major,
        plugin_minor,
        FABLEX_ABI_MIN_MAJOR,
        FABLEX_ABI_MIN_MINOR,
        FABLEX_ABI_MAJOR,
        FABLEX_ABI_MINOR,
    )
}

/// Returns `true` if a native plugin targeting `(plugin_major, plugin_minor)` is accepted
/// by this host's supported ABI range.
#[must_use]
pub const fn is_abi_compatible_for_host(plugin_major: u32, plugin_minor: u32) -> bool {
    matches!(
        check_abi_for_host(plugin_major, plugin_minor),
        AbiCompatibility::Compatible
    )
}

/// Returns `true` if a plugin targeting `(plugin_major, plugin_minor)` is compatible
/// with a host exposing `(host_major, host_minor)`.
///
/// Compatibility requires matching major versions. For `0.x` (unstable) the minor versions
/// must match exactly; from `1.x` on, the host minor must be at least the plugin's.
/// Prefer [`check_abi_for_host`] when checking against this host's declared supported range.
#[must_use]
pub const fn is_abi_compatible(
    plugin_major: u32,
    plugin_minor: u32,
    host_major: u32,
    host_minor: u32,
) -> bool {
    if plugin_major != host_major {
        return false;
    }
    if host_major == 0 {
        plugin_minor == host_minor
    } else {
        plugin_minor <= host_minor
    }
}

/// Returns `true` if a `struct_size` header field covers at least `min_required` bytes.
///
/// Safely returns `false` if `min_required` exceeds `u32::MAX`.
#[must_use]
pub const fn has_valid_struct_size(actual_size: u32, min_required: usize) -> bool {
    min_required <= u32::MAX as usize && actual_size >= min_required as u32
}

/// Returns `true` if a returned domain vtable `actual_version` is compatible with
/// the caller's requested `min_version`.
///
/// Both packed versions must share the exact same major version (preventing a
/// `0.x-experimental` consumer from interpreting a breaking `1.x` vtable layout)
/// and `actual_minor >= min_minor`.
#[must_use]
pub const fn is_domain_version_compatible(actual_version: u32, min_version: u32) -> bool {
    let (actual_major, actual_minor) = unpack_domain_version(actual_version);
    let (min_major, min_minor) = unpack_domain_version(min_version);
    actual_major == min_major && actual_minor >= min_minor
}

const _: () = assert!(FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1 == pack_domain_version(0, 1));
