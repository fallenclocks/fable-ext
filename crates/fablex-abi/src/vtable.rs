//! Stable host API and Tier 3 plugin lifecycle vtables (`#[repr(C)]`).

use core::ffi::c_void;

use crate::constants::{FABLEX_ABI_MAJOR, FABLEX_ABI_MINOR};
use crate::types::{FablexBytes, FablexCallbackHandle, FablexLogLevel, FablexStatus, FablexStr};

/// Callback signature invoked when an inter-mod event is delivered to a subscriber.
///
/// Wrapped in `Option` so C callers may pass `NULL` without triggering Rust UB.
pub type FablexEventCallbackFn =
    Option<unsafe extern "C" fn(user_data: *mut c_void, topic: FablexStr, json_payload: FablexStr)>;

/// Native interface handler registered with `provide_interface`.
///
/// Runs `method` with UTF-8 JSON `args_json` and writes the UTF-8 JSON result into `out_buf`
/// using the two-call buffer convention of `cosave_get`: if `buf_cap` is too small, write the
/// required length to `*out_len` and return `FablexStatus::ErrBufferTooSmall`; the host then
/// calls again with a larger buffer. The handler may therefore run twice for one call, so keep
/// results deterministic or cache the serialized result between the two calls. Return
/// `FablexStatus::ErrNotFound` for an unknown method.
pub type FablexInterfaceInvokeFn = Option<
    unsafe extern "C" fn(
        invoke_ctx: *mut c_void,
        method: FablexStr,
        args_json: FablexStr,
        out_buf: *mut u8,
        buf_cap: usize,
        out_len: *mut usize,
    ) -> FablexStatus,
>;

/// Called when a native plugin's lease ends involuntarily while the plugin lives on:
/// preempted by a higher priority, a save loaded, the actor despawned, or the core took over.
/// The core has already removed the lease (and undone its effect), so the callback may acquire
/// again. Not called for `lease_release`, or when the plugin itself is unloaded.
///
/// `event_json` is UTF-8 JSON: `token`, `kind`, `actor` (when set), `key` (when set),
/// `holder`, `tag`, `priority`, `reason` (`preempted`, `save_load`, `despawn`, `takeover`),
/// plus `by`/`by_tag` for `preempted` and `detail` for `takeover`. Valid only for the call.
pub type FablexLeaseReleasedFn =
    Option<unsafe extern "C" fn(user_data: *mut c_void, token: u64, event_json: FablexStr)>;

/// Output filled by a native [`FablexPipelineCallbackFn`] for one seam evaluation (ABI 0.3).
///
/// Leave `contributed` as `false` to contribute nothing for this evaluation.
/// - `Validate` (`0`): set `veto = true` to refuse the action (and optionally `veto_reason`).
/// - `BaseOverride` (`1`), `Additive` (`2`), `Multiplicative` (`3`): set `contributed = true`
///   and `value`.
/// - `Clamp` (`4`): set `contributed = true`, `clamp_mask` (`FABLEX_PIPELINE_CLAMP_HAS_MIN` /
///   `FABLEX_PIPELINE_CLAMP_HAS_MAX`), and `clamp_min` / `clamp_max`.
/// - `PostCommit` (`5`): output fields are ignored; `final_value` holds the committed result.
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct FablexPipelineOutput {
    /// Set `true` when this handler produced an operand for this evaluation.
    pub contributed: bool,
    /// For `Validate`: set `true` to veto the action (ignored on other phases).
    pub veto: bool,
    /// For `Clamp`: bitmask of `FABLEX_PIPELINE_CLAMP_HAS_MIN` and `FABLEX_PIPELINE_CLAMP_HAS_MAX`.
    pub clamp_mask: u32,
    /// Operand value for `BaseOverride`, `Additive`, or `Multiplicative`.
    pub value: f64,
    /// Lower clamp bound when `clamp_mask & FABLEX_PIPELINE_CLAMP_HAS_MIN != 0`.
    pub clamp_min: f64,
    /// Upper clamp bound when `clamp_mask & FABLEX_PIPELINE_CLAMP_HAS_MAX != 0`.
    pub clamp_max: f64,
    /// Optional UTF-8 veto reason string copied by the host immediately after the callback returns.
    ///
    /// MUST reference storage that remains alive past `return` (for example a static literal,
    /// plugin-owned field, or thread-local buffer — NEVER a callback-local stack temporary).
    pub veto_reason: FablexStr,
}

impl FablexPipelineOutput {
    /// Zeroed output representing "no contribution / no veto".
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            contributed: false,
            veto: false,
            clamp_mask: 0,
            value: 0.0,
            clamp_min: 0.0,
            clamp_max: 0.0,
            veto_reason: FablexStr::empty(),
        }
    }
}

impl Default for FablexPipelineOutput {
    fn default() -> Self {
        Self::empty()
    }
}

/// Callback invoked when a value pipeline seam evaluates a registered native handler (ABI 0.3).
///
/// `context_json` is a read-only UTF-8 JSON object of `HookContext::data`.
/// `base_value` is the seam's base value; for `PostCommit`, `final_value` is the committed result.
pub type FablexPipelineCallbackFn = Option<
    unsafe extern "C" fn(
        user_data: *mut c_void,
        seam: FablexStr,
        base_value: f64,
        final_value: f64,
        context_json: FablexStr,
        out: *mut FablexPipelineOutput,
    ),
>;

/// Keyboard and mouse as one mod sees them this frame, filled by `input_state`.
///
/// Set `struct_size` before the call. Values change only between frames.
#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct FablexInputState {
    /// In: `sizeof(FablexInputState)` of the plugin. Out: how many bytes the host filled.
    pub struct_size: u32,
    /// Devices (`FABLEX_INPUT_KEYBOARD`, `FABLEX_INPUT_MOUSE`) kept from the game now, whoever
    /// asked for it: this mod, another mod or an open window.
    pub captured: u32,
    /// Devices a FableExt window is using. This mod sees no keys, buttons, wheel or movement
    /// of them meanwhile.
    pub blocked: u32,
    /// Mouse buttons held: bit `1 << FABLEX_MOUSE_*`.
    pub buttons_down: u32,
    /// Keys held, one bit for each virtual-key code: `keys_down[vk / 64] >> (vk % 64) & 1`.
    pub keys_down: [u64; 4],
    /// Cursor position in pixels from the left of the game window's client area.
    pub mouse_x: f32,
    /// Cursor position in pixels from the top of the game window's client area.
    pub mouse_y: f32,
    /// Sideways mouse movement this frame. It goes on when the cursor is at the screen's edge
    /// if the game reads raw input (then in mouse counts, else in pixels).
    pub mouse_dx: f32,
    /// Downward mouse movement this frame, in the unit of `mouse_dx`.
    pub mouse_dy: f32,
    /// Sideways wheel movement this frame, in notches.
    pub wheel_x: f32,
    /// Wheel movement this frame, in notches; up is positive.
    pub wheel_y: f32,
    /// Width of the game window's client area in pixels (`0` until the first frame is drawn).
    pub client_width: u32,
    /// Height of the game window's client area in pixels.
    pub client_height: u32,
}

impl FablexInputState {
    /// Nothing held and nothing moved, with `struct_size` set for `input_state`.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            struct_size: core::mem::size_of::<Self>() as u32,
            captured: 0,
            blocked: 0,
            buttons_down: 0,
            keys_down: [0; 4],
            mouse_x: 0.0,
            mouse_y: 0.0,
            mouse_dx: 0.0,
            mouse_dy: 0.0,
            wheel_x: 0.0,
            wheel_y: 0.0,
            client_width: 0,
            client_height: 0,
        }
    }
}

impl Default for FablexInputState {
    fn default() -> Self {
        Self::empty()
    }
}

/// One key, button or wheel change, returned in order by `input_events`.
#[repr(C)]
#[derive(Debug, Copy, Clone, Default, PartialEq)]
pub struct FablexInputEvent {
    /// `FABLEX_INPUT_EVENT_*`.
    pub kind: u32,
    /// Virtual-key code, or `FABLEX_MOUSE_*` for a button. `0` for the wheel.
    pub code: u32,
    /// `FABLEX_MODIFIER_*` bits held when it happened.
    pub modifiers: u32,
    /// Buttons: cursor position. Wheel: sideways notches. Keys: `0`.
    pub x: f32,
    /// Buttons: cursor position. Wheel: notches, up is positive. Keys: `0`.
    pub y: f32,
}

/// Callback scheduled via `run_on_frame_thread` to execute once on FableExt's active
/// frame thread during the next tick.
///
/// Wrapped in `Option` so C callers may pass `NULL` without triggering Rust UB.
pub type FablexFrameTaskFn = Option<unsafe extern "C" fn(user_data: *mut c_void)>;

/// Pre-1.0 (`0.x`) C ABI host vtable supplied by `fablex-stage` to Tier 3 native plugins.
///
/// Consumers MUST validate offset-0 `struct_size` before forming references or reading fields
/// (`struct_size >= sizeof(FablexHostApi)` while `abi_major == 0` with exact `abi_minor` match;
/// prefix `struct_size` check once `abi_major >= 1`) and verify ABI compatibility.
///
/// The host keeps this table and `host_ctx` valid and unchanged from `fablex_plugin_entry`
/// until the plugin's `on_unload` returns, so a plugin may store the pointer and call host
/// functions from any later callback.
///
/// # Threading contract
///
/// All plugin lifecycle callbacks (`fablex_plugin_entry`, `on_register`, `on_world_pre_init`,
/// `on_world_ready`, `on_tick`, `on_unload`), event subscribers, lease callbacks, frame tasks,
/// timers, and save/load events run on FableExt's **frame thread**
/// (one callback at a time). Do not rely on which OS thread the frame thread is: it is the
/// game's update thread when the ID table has `game.update`, else the one that calls DX12
/// `Present`.
///
/// Native function hook detours installed via `hook_install` run on **whichever game thread calls
/// the hooked function**, which may be a worker or simulation thread concurrently with the frame
/// thread. Pipeline callbacks do too, when the game works the value out: one pipeline callback
/// at a time, but possibly while another callback of the plugin runs on the frame thread. The game
/// waits for the answer.
///
/// **Calling host functions off the frame thread:** `log`, `resolve_id`, `resolve_field`,
/// `get_build_info`, `get_config_toml`, `has_capability`, `query_interface`, `query_domain`,
/// `run_on_frame_thread`, `content_get`, `content_list`, and `contract_list` are thread-safe and
/// may be called from any thread. All other `FablexHostApi` functions MUST be called on the active
/// frame/callback thread; off-thread calls are rejected with [`FablexStatus::ErrConflict`]. Use
/// `run_on_frame_thread` to marshal work from detour or worker threads onto the frame thread.
///
/// # Pipeline handlers
///
/// A pipeline handler in any phase but `PostCommit` only works out a value. Inside one,
/// `emit_event`, co-save writes, `morph_set`, `morph_clear` and `lease_acquire` return
/// [`FablexStatus::ErrPermissionDenied`], and `actuate` answers `refused`.
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct FablexHostApi {
    /// Size of this struct in bytes for forward-compatible ABI validation.
    pub struct_size: u32,
    /// Host C ABI major version (`FABLEX_ABI_MAJOR`).
    pub abi_major: u32,
    /// Host C ABI minor version (`FABLEX_ABI_MINOR`).
    pub abi_minor: u32,
    /// Opaque host context pointer passed as the first argument to every host method.
    pub host_ctx: *mut c_void,
    /// Emits a structured log line attributed to `mod_id`.
    pub log: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            level: FablexLogLevel,
            msg: FablexStr,
        ) -> FablexStatus,
    >,
    /// Publishes a JSON-serialized event onto the inter-mod event bus.
    ///
    /// The payload must be JSON text, or empty for `null`; anything else is `ErrInvalidArg`.
    /// Topics that only the game and FableExt send return `ErrPermissionDenied`: `actor.*`,
    /// `config.changed`, `world.time_skipped` and `fablex.*` other than `fablex.quest.event`.
    pub emit_event: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            topic: FablexStr,
            json_payload: FablexStr,
        ) -> FablexStatus,
    >,
    /// Subscribes a native callback to an inter-mod event bus topic.
    pub subscribe_event: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            topic: FablexStr,
            cb: FablexEventCallbackFn,
            user_data: *mut c_void,
            out_handle: *mut FablexCallbackHandle,
        ) -> FablexStatus,
    >,
    /// Reads a mod-namespaced value from the active co-save.
    ///
    /// The player's save is loaded after `on_register`, so read in `on_world_ready` or later.
    ///
    /// Uses two-call buffer sizing: if `buf_cap` is insufficient, writes the required
    /// byte length to `*out_len` and returns `FablexStatus::ErrBufferTooSmall`.
    pub cosave_get: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            key: FablexStr,
            out_buf: *mut u8,
            buf_cap: usize,
            out_len: *mut usize,
        ) -> FablexStatus,
    >,
    /// Writes a mod-namespaced value into the active co-save.
    pub cosave_set: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            key: FablexStr,
            value: FablexBytes,
        ) -> FablexStatus,
    >,
    /// Deletes a mod-namespaced key from the active co-save.
    pub cosave_delete: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            key: FablexStr,
        ) -> FablexStatus,
    >,
    /// Reads the merged effective TOML configuration for `mod_id` into `out_buf`.
    ///
    /// Uses two-call buffer sizing with `FablexStatus::ErrBufferTooSmall` and `*out_len`.
    pub get_config_toml: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            out_buf: *mut u8,
            buf_cap: usize,
            out_len: *mut usize,
        ) -> FablexStatus,
    >,
    /// COM-style query for an optional `0.x-experimental` RPG domain vtable.
    ///
    /// Returns `NULL` if `domain_id` is unavailable, degraded, or does not satisfy
    /// `min_version`.
    pub query_domain: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            domain_id: u32,
            min_version: u32,
        ) -> *const c_void,
    >,
    /// Resolves a stable address-library ID (for example `player.apply_damage`) to an
    /// absolute address in the running game.
    ///
    /// Returns `FablexStatus::ErrNotFound` if the ID is unknown or did not resolve on
    /// this game build. Appended after `query_domain`: check `struct_size` before use.
    pub resolve_id: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            id: FablexStr,
            out_address: *mut u64,
        ) -> FablexStatus,
    >,
    /// Writes the running game build as UTF-8 JSON (`steam_app_id`, `steam_build_id`,
    /// `exe_version`, `exe_sha256`, `table_version`, `known_build`).
    ///
    /// Uses two-call buffer sizing with `FablexStatus::ErrBufferTooSmall` and `*out_len`.
    pub get_build_info: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            out_buf: *mut u8,
            buf_cap: usize,
            out_len: *mut usize,
        ) -> FablexStatus,
    >,
    /// Installs a host-owned detour on `target` (an address from `resolve_id`).
    ///
    /// On success `*out_original` receives the trampoline to call the original
    /// function and `*out_handle` a handle for `hook_remove`. One mod may own a given
    /// target at a time; a second hook returns `FablexStatus::ErrConflict` and the
    /// conflict is logged with both mod IDs.
    pub hook_install: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            target: u64,
            detour: *const c_void,
            out_original: *mut *const c_void,
            out_handle: *mut u64,
        ) -> FablexStatus,
    >,
    /// Removes a detour installed by the same mod with `hook_install`.
    pub hook_remove: Option<
        unsafe extern "C" fn(host_ctx: *mut c_void, mod_id: FablexStr, handle: u64) -> FablexStatus,
    >,
    /// Publishes interface `<mod_id>/<name>` at SemVer `version` (ABI 0.2).
    ///
    /// Lua and native callers reach it through `invoke_fn` with JSON arguments and results.
    /// `raw_vtable` (may be `NULL`) is returned as-is to native callers of `query_interface`,
    /// for native-to-native calls without JSON. Allowed only while the plugin loads
    /// (`fablex_plugin_entry` or `on_register`); `FablexStatus::ErrConflict` if the name is
    /// taken, `FablexStatus::ErrPermissionDenied` after loading.
    pub provide_interface: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            name: FablexStr,
            version: FablexStr,
            invoke_fn: FablexInterfaceInvokeFn,
            invoke_ctx: *mut c_void,
            raw_vtable: *const c_void,
        ) -> FablexStatus,
    >,
    /// Returns the raw vtable a native provider registered for `name` (`<mod_id>/<name>`)
    /// when its version satisfies `version_req` (a SemVer requirement such as `">=1.2"`;
    /// empty means any), or `NULL` (ABI 0.2).
    pub query_interface: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            name: FablexStr,
            version_req: FablexStr,
        ) -> *const c_void,
    >,
    /// Calls `method` on interface `name` with UTF-8 JSON `args_json` on behalf of `mod_id`
    /// and writes the JSON result into `out_buf` (two-call buffer sizing; the provider runs
    /// once and a retry with a larger buffer returns the kept result) (ABI 0.2).
    ///
    /// `FablexStatus::ErrNotFound`: interface or method missing or provider quarantined.
    /// `FablexStatus::ErrAbiMismatch`: version does not satisfy `version_req`.
    /// `FablexStatus::ErrConflict`: the call would re-enter a mod already handling a call. A
    /// plugin may call an interface of its own mod's scripts, unless they are handling one.
    /// `FablexStatus::ErrInternal`: the provider's handler failed.
    pub call_interface: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            name: FablexStr,
            version_req: FablexStr,
            method: FablexStr,
            args_json: FablexStr,
            out_buf: *mut u8,
            buf_cap: usize,
            out_len: *mut usize,
        ) -> FablexStatus,
    >,
    /// Returns `true` when capability flag `name` (for example `bodies.assign`) is live on
    /// this game build (ABI 0.2).
    pub has_capability:
        Option<unsafe extern "C" fn(host_ctx: *mut c_void, name: FablexStr) -> bool>,
    /// Reads per-actor co-save data for `mod_id`, actor `actor_id` (a persistent actor ID)
    /// and `key`. Two-call buffer sizing as `cosave_get` (ABI 0.2).
    pub cosave_actor_get: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            actor_id: u64,
            key: FablexStr,
            out_buf: *mut u8,
            buf_cap: usize,
            out_len: *mut usize,
        ) -> FablexStatus,
    >,
    /// Writes per-actor co-save data. `FablexStatus::ErrQuotaExceeded` when the per-actor or
    /// per-mod size limit would be exceeded (ABI 0.2).
    pub cosave_actor_set: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            actor_id: u64,
            key: FablexStr,
            value: FablexBytes,
        ) -> FablexStatus,
    >,
    /// Deletes one per-actor co-save entry; `FablexStatus::ErrNotFound` if absent (ABI 0.2).
    pub cosave_actor_delete: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            actor_id: u64,
            key: FablexStr,
        ) -> FablexStatus,
    >,
    /// Resolves a `field_offset` ID (for example `character.health`) to the field's byte
    /// offset inside the object on the running game build, and its value type
    /// (`FABLEX_VALUE_*`; `out_value_type` may be `NULL`). Read the field at
    /// `object + offset`; never hard-code offsets, they move between game patches.
    ///
    /// `FablexStatus::ErrNotFound` if the ID is unknown, not a field, or did not resolve.
    /// Appended after `cosave_actor_delete`: check `struct_size` before use.
    pub resolve_field: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            id: FablexStr,
            out_offset: *mut u32,
            out_value_type: *mut u32,
        ) -> FablexStatus,
    >,
    /// Takes an exclusive lease for `mod_id` on `(kind, actor_id, key)` and writes its token
    /// to `*out_token` (appended in 0.2; check `struct_size`).
    ///
    /// `kind`: built-in (`actor_control`, `camera`, `input`, `time_scale`, `ai_pause`,
    /// `equipment_hide`) or `<mod_id>:<name>` (your own prefix registers it). `actor_id` `0`
    /// means world-wide. `key` may be empty (no sub-key). `priority`: `0` low, `1` normal,
    /// `2` high; higher takes the lease from lower. `tag`: up to 64 bytes, shown to refused
    /// mods. `intent`: empty, or for `equipment_hide` `cosmetic`, `gameplay` or `scene`.
    /// `on_release` / `user_data` may be `NULL`; see [`FablexLeaseReleasedFn`].
    ///
    /// `FablexStatus::ErrConflict`: someone holds it (call `lease_check` for who).
    /// `FablexStatus::ErrDomainUnavailable`: the kind's effect is not live on this build.
    /// `FablexStatus::ErrNotFound`: another mod's kind that nobody registered.
    /// `FablexStatus::ErrInternal`: the engine failed to apply the effect.
    #[allow(clippy::type_complexity)]
    pub lease_acquire: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            kind: FablexStr,
            actor_id: u64,
            key: FablexStr,
            priority: u32,
            tag: FablexStr,
            intent: FablexStr,
            on_release: FablexLeaseReleasedFn,
            user_data: *mut c_void,
            out_token: *mut u64,
        ) -> FablexStatus,
    >,
    /// Releases lease `token` held by `mod_id` (appended in 0.2). `FablexStatus::ErrNotFound`
    /// when it is no longer held; `FablexStatus::ErrPermissionDenied` for another mod's token.
    pub lease_release: Option<
        unsafe extern "C" fn(host_ctx: *mut c_void, mod_id: FablexStr, token: u64) -> FablexStatus,
    >,
    /// Writes the holder of `(kind, actor_id, key)` as UTF-8 JSON (`token`, `kind`, `actor`,
    /// `key`, `holder`, `tag`, `priority`, `intent`) into `out_buf`, with two-call buffer sizing
    /// as `cosave_get` (appended in 0.2). `FablexStatus::ErrNotFound` when nobody holds it.
    /// `mod_id` is the caller.
    pub lease_check: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            kind: FablexStr,
            actor_id: u64,
            key: FablexStr,
            out_buf: *mut u8,
            buf_cap: usize,
            out_len: *mut usize,
        ) -> FablexStatus,
    >,
    /// Sets `mod_id`'s value on morph channel `channel` (`<mod_id>:<name>`, declared in some
    /// mod's `character/morphs.json`) of actor `actor_id` (a persistent actor ID). The core adds
    /// every mod's value, the channel default and the body's shape defaults, then clamps.
    ///
    /// `over_seconds`: time to reach `value` from the current value (`0` = at once, at most
    /// 3600). `flags`: `FABLEX_MORPH_LINEAR`, `FABLEX_MORPH_NO_SAVE`. `out_status` (may be
    /// `NULL`) receives `FABLEX_MORPH_APPLIED`, `FABLEX_MORPH_PENDING` or
    /// `FABLEX_MORPH_NOT_APPLIED_YET`. Appended in 0.2; check `struct_size`.
    ///
    /// `FablexStatus::ErrNotFound`: no installed mod declares the channel (`FX-E602`).
    /// `FablexStatus::ErrInvalidArg`: a number is out of range. `FablexStatus::ErrQuotaExceeded`:
    /// the per-actor co-save is full. `FablexStatus::ErrPermissionDenied`: the player excluded
    /// the actor from character mods (`FX-I613`).
    #[allow(clippy::type_complexity)]
    pub morph_set: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            actor_id: u64,
            channel: FablexStr,
            value: f32,
            over_seconds: f32,
            flags: u32,
            out_status: *mut u32,
        ) -> FablexStatus,
    >,
    /// Reads `mod_id`'s own target on `channel` (what it last set) into `*out_value`.
    /// `FablexStatus::ErrNotFound` when it has none or the channel is unknown (appended in 0.2).
    pub morph_get: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            actor_id: u64,
            channel: FablexStr,
            out_value: *mut f32,
        ) -> FablexStatus,
    >,
    /// Reads the composed value of `channel` now (every mod, the body, the default) into
    /// `*out_value`. `FablexStatus::ErrNotFound` for an unknown channel (appended in 0.2).
    pub morph_value: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            actor_id: u64,
            channel: FablexStr,
            out_value: *mut f32,
        ) -> FablexStatus,
    >,
    /// Removes `mod_id`'s value on `channel`, or on every channel when `channel` is empty,
    /// saved values included. `FablexStatus::ErrNotFound` when it had none (appended in 0.2).
    pub morph_clear: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            actor_id: u64,
            channel: FablexStr,
        ) -> FablexStatus,
    >,
    /// Registers a native callback on value pipeline `seam` for `phase` (`FABLEX_PIPELINE_PHASE_*`)
    /// and writes its handle to `*out_handle` (appended in 0.3; check `struct_size`).
    ///
    /// For `BaseOverride`, `priority` breaks ties among same-strength overrides and
    /// `FABLEX_PIPELINE_FLAG_WEAK` marks a weak override; strong overrides require `seam` in
    /// manifest `pipeline_overrides` (`FablexStatus::ErrPermissionDenied` if undeclared).
    #[allow(clippy::type_complexity)]
    pub pipeline_register: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            seam: FablexStr,
            phase: u32,
            priority: i32,
            flags: u32,
            cb: FablexPipelineCallbackFn,
            user_data: *mut c_void,
            out_handle: *mut u64,
        ) -> FablexStatus,
    >,
    /// Removes a pipeline handler or constant registered by `mod_id` with `pipeline_register`
    /// or `pipeline_constant` (appended in 0.3).
    pub pipeline_remove: Option<
        unsafe extern "C" fn(host_ctx: *mut c_void, mod_id: FablexStr, handle: u64) -> FablexStatus,
    >,
    /// Registers a standing numeric contribution (no callback) on `seam` for `phase`
    /// (`BaseOverride`, `Additive`, `Multiplicative`, or `Clamp`) and writes its handle to
    /// `*out_handle` (appended in 0.3; check `struct_size`).
    ///
    /// For `Clamp`, `flags` carries `FABLEX_PIPELINE_CLAMP_HAS_MIN` / `FABLEX_PIPELINE_CLAMP_HAS_MAX`
    /// with bounds in `value` (min) and `max_value` (max). For `BaseOverride`, `flags` may set
    /// `FABLEX_PIPELINE_FLAG_WEAK`.
    #[allow(clippy::type_complexity)]
    pub pipeline_constant: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            seam: FablexStr,
            phase: u32,
            priority: i32,
            flags: u32,
            value: f64,
            max_value: f64,
            out_handle: *mut u64,
        ) -> FablexStatus,
    >,
    /// Changes the game world through a named actuator, as `fablex.act` does in Lua:
    /// `AdjustGold`, `SpawnItem`, `ModifyStat`, `SetNpcAttitude`, `ShowToast`, `PlayStockEmote`,
    /// `SetWorldFlag` or `RegisterInteractPrompt`. The arguments are checked first.
    ///
    /// Writes the UTF-8 JSON `ActuatorOutcome` (`status`, `persistence`, optional `reason`,
    /// `detail`, `result`) into `out_buf` using the two-call buffer convention of `cosave_get`.
    /// The actuator runs once: repeating the call in the same frame with the same arguments and
    /// a large enough buffer reads the outcome that did not fit.
    /// Purely additive: check `struct_size` before calling.
    pub actuate: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            name: FablexStr,
            args_json: FablexStr,
            out_buf: *mut u8,
            buf_cap: usize,
            out_len: *mut usize,
        ) -> FablexStatus,
    >,
    /// Schedules `callback(user_data)` to run once on FableExt's active frame thread on the next
    /// tick (`#292`). Thread-safe: safe to call from detour or background worker threads.
    ///
    /// Purely additive: check `struct_size` before calling. Returns `FablexStatus::ErrQuotaExceeded`
    /// if the frame task queue is full, or `FablexStatus::ErrPermissionDenied` if `mod_id` has
    /// already been unloaded or quarantined.
    pub run_on_frame_thread: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            callback: FablexFrameTaskFn,
            user_data: *mut c_void,
        ) -> FablexStatus,
    >,
    /// Cancels an event bus subscription previously registered by `mod_id` via `subscribe_event`.
    ///
    /// Purely additive: check `struct_size` before calling. Returns `FablexStatus::Ok` when
    /// removed, or `FablexStatus::ErrNotFound` if `handle` does not match an active subscription
    /// owned by `mod_id`.
    pub unsubscribe_event: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            handle: FablexCallbackHandle,
        ) -> FablexStatus,
    >,
    /// Reads one content record declared in a mod's `content` JSON files as UTF-8 JSON (`id`,
    /// `kind`, `mod`, `template`, `name`, `created`, `assets`, `ext`) into `out_buf` using
    /// two-call buffer sizing (`#225`). Thread-safe read-only query.
    ///
    /// Purely additive: check `struct_size` before calling. Returns `FablexStatus::ErrNotFound`
    /// when no content record with `id` exists.
    pub content_get: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            id: FablexStr,
            out_buf: *mut u8,
            buf_cap: usize,
            out_len: *mut usize,
        ) -> FablexStatus,
    >,
    /// Lists content record IDs as a UTF-8 JSON string array into `out_buf` using two-call buffer
    /// sizing (`#225`). `filter_json` may be empty or a JSON object with optional string fields
    /// `kind`, `mod`, and `ext`. Thread-safe read-only query.
    ///
    /// Purely additive: check `struct_size` before calling.
    pub content_list: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            filter_json: FablexStr,
            out_buf: *mut u8,
            buf_cap: usize,
            out_len: *mut usize,
        ) -> FablexStatus,
    >,
    /// Queries a shared multi-provider contract (`fablex.contracts.ask` equivalent, `#225`) and
    /// writes the gathered UTF-8 JSON result into `out_buf` using two-call buffer sizing.
    ///
    /// `query_json` may be empty (treated as `null`). `default_gather` may be empty or one of
    /// `any`, `all`, `sum`, `min`, `max`, `list`, `first`. Must be called on the frame thread.
    /// As with `actuate`, the second of the two calls does not ask the providers again.
    /// Purely additive: check `struct_size` before calling.
    pub contract_ask: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            name: FablexStr,
            query_json: FablexStr,
            default_gather: FablexStr,
            out_buf: *mut u8,
            buf_cap: usize,
            out_len: *mut usize,
        ) -> FablexStatus,
    >,
    /// Lists active shared contracts as a UTF-8 JSON array (`[{"name","gather","providers"}]`)
    /// into `out_buf` using two-call buffer sizing (`#225`). Thread-safe read-only query.
    ///
    /// Purely additive: check `struct_size` before calling.
    pub contract_list: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            out_buf: *mut u8,
            buf_cap: usize,
            out_len: *mut usize,
        ) -> FablexStatus,
    >,
    /// Fills `*out_state` with the keyboard and mouse as this mod sees them this frame.
    /// Set `out_state->struct_size` first.
    ///
    /// Reading works whether or not the mod captures input. The Win32 calls
    /// (`GetAsyncKeyState`, `GetCursorPos`) answer "nothing pressed" while input is captured.
    ///
    /// `FablexStatus::ErrDomainUnavailable`: no input here (the overlay is off, or no frame has
    /// been drawn yet). `FablexStatus::ErrInvalidArg`: `struct_size` is too small. Frame thread
    /// only. Purely additive: check `struct_size` of this table before calling.
    pub input_state: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            out_state: *mut FablexInputState,
        ) -> FablexStatus,
    >,
    /// Copies this frame's key, button and wheel changes, oldest first, into `out_events`
    /// (room for `cap`) and writes how many there are to `*out_count`. The list stays the same
    /// for the whole frame, so calling twice is safe. Key repeat is left out.
    ///
    /// `FablexStatus::ErrBufferTooSmall`: `cap` is less than `*out_count`; nothing was copied.
    /// `FablexStatus::ErrDomainUnavailable` as for `input_state`. Frame thread only. Purely
    /// additive: check `struct_size` before calling.
    pub input_events: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            out_events: *mut FablexInputEvent,
            cap: usize,
            out_count: *mut usize,
        ) -> FablexStatus,
    >,
    /// Keeps `devices` (`FABLEX_INPUT_KEYBOARD`, `FABLEX_INPUT_MOUSE`, optionally with
    /// `FABLEX_INPUT_HIDE_CURSOR` and `FABLEX_INPUT_HOLD_CURSOR`) from the game until the mod
    /// calls this again. Each call replaces the mod's previous one; `0` gives everything back.
    ///
    /// Key and button releases still reach the game. FableExt's own keys (console, settings)
    /// keep working. The host gives the input back by itself when the plugin is suspended,
    /// quarantined, unloaded or off for the loaded save, and for as long as no frames arrive for
    /// 3 seconds. Several mods may capture at once and all of them see the input: take the
    /// `input` lease to agree on one.
    ///
    /// `FablexStatus::ErrDomainUnavailable` as for `input_state` (never for `0`).
    /// `FablexStatus::ErrInvalidArg`: an unknown bit. Frame thread only. Purely additive: check
    /// `struct_size` before calling.
    pub input_capture: Option<
        unsafe extern "C" fn(
            host_ctx: *mut c_void,
            mod_id: FablexStr,
            devices: u32,
        ) -> FablexStatus,
    >,
}

impl FablexHostApi {
    /// Creates an empty `FablexHostApi` with `struct_size` and ABI versions populated
    /// and all pointers/callbacks initialized to `NULL`/`None`.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            struct_size: core::mem::size_of::<Self>() as u32,
            abi_major: FABLEX_ABI_MAJOR,
            abi_minor: FABLEX_ABI_MINOR,
            host_ctx: core::ptr::null_mut(),
            log: None,
            emit_event: None,
            subscribe_event: None,
            cosave_get: None,
            cosave_set: None,
            cosave_delete: None,
            get_config_toml: None,
            query_domain: None,
            resolve_id: None,
            get_build_info: None,
            hook_install: None,
            hook_remove: None,
            provide_interface: None,
            query_interface: None,
            call_interface: None,
            has_capability: None,
            cosave_actor_get: None,
            cosave_actor_set: None,
            cosave_actor_delete: None,
            resolve_field: None,
            lease_acquire: None,
            lease_release: None,
            lease_check: None,
            morph_set: None,
            morph_get: None,
            morph_value: None,
            morph_clear: None,
            pipeline_register: None,
            pipeline_remove: None,
            pipeline_constant: None,
            actuate: None,
            run_on_frame_thread: None,
            unsubscribe_event: None,
            content_get: None,
            content_list: None,
            contract_ask: None,
            contract_list: None,
            input_state: None,
            input_events: None,
            input_capture: None,
        }
    }
}

impl Default for FablexHostApi {
    fn default() -> Self {
        Self::empty()
    }
}

/// Lifecycle callback table populated by a Tier 3 native plugin during
/// `fablex_plugin_entry`.
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct FablexPluginVTable {
    /// Size of this struct in bytes for forward-compatible ABI validation.
    pub struct_size: u32,
    /// Plugin target C ABI major version (`FABLEX_ABI_MAJOR`).
    pub abi_major: u32,
    /// Plugin target C ABI minor version (`FABLEX_ABI_MINOR`).
    pub abi_minor: u32,
    /// Opaque plugin context passed back to every lifecycle callback.
    pub plugin_ctx: *mut c_void,
    /// Non-owning UTF-8 `mod_id` identifying the plugin.
    ///
    /// Borrows plugin-owned storage valid until `on_unload` completes; hosts MUST
    /// copy `mod_id` before unloading and MUST NOT dereference it post-unload.
    pub mod_id: FablexStr,
    /// Invoked after entry registration so the plugin may query domains and bind hooks.
    pub on_register: Option<
        unsafe extern "C" fn(plugin_ctx: *mut c_void, host: *const FablexHostApi) -> FablexStatus,
    >,
    /// Invoked before world initialization completes.
    pub on_world_pre_init: Option<unsafe extern "C" fn(plugin_ctx: *mut c_void) -> FablexStatus>,
    /// Invoked when a game world is active and ready: once for each save the player loads. A
    /// plugin that is suspended at that moment gets it when it runs again.
    pub on_world_ready: Option<unsafe extern "C" fn(plugin_ctx: *mut c_void) -> FablexStatus>,
    /// Invoked once per frame tick with elapsed delta time in seconds.
    pub on_tick:
        Option<unsafe extern "C" fn(plugin_ctx: *mut c_void, dt_seconds: f32) -> FablexStatus>,
    /// Invoked before the host unloads the plugin. Not invoked when the player closes the game:
    /// subscribe to the `fablex.game.closing` event for that.
    pub on_unload: Option<unsafe extern "C" fn(plugin_ctx: *mut c_void) -> FablexStatus>,
}

impl FablexPluginVTable {
    /// Minimum prefix size in bytes required by the host through `on_unload`.
    pub const MIN_REQUIRED_SIZE: usize = core::mem::offset_of!(Self, on_unload)
        + core::mem::size_of::<Option<unsafe extern "C" fn(*mut c_void) -> FablexStatus>>();

    /// Creates an empty `FablexPluginVTable` with `struct_size` and ABI versions
    /// populated and all pointers/callbacks initialized to `NULL`/`None`.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            struct_size: core::mem::size_of::<Self>() as u32,
            abi_major: FABLEX_ABI_MAJOR,
            abi_minor: FABLEX_ABI_MINOR,
            plugin_ctx: core::ptr::null_mut(),
            mod_id: FablexStr::empty(),
            on_register: None,
            on_world_pre_init: None,
            on_world_ready: None,
            on_tick: None,
            on_unload: None,
        }
    }

    /// Creates a zero-header `FablexPluginVTable` (`struct_size = 0`, `abi_major = 0`,
    /// `abi_minor = 0`) for hosts passing `out_vtable` into `fablex_plugin_entry`, so a plugin
    /// that forgets to populate `out_vtable` is deterministically rejected.
    #[must_use]
    pub const fn uninitialized_header() -> Self {
        Self {
            struct_size: 0,
            abi_major: 0,
            abi_minor: 0,
            plugin_ctx: core::ptr::null_mut(),
            mod_id: FablexStr::empty(),
            on_register: None,
            on_world_pre_init: None,
            on_world_ready: None,
            on_tick: None,
            on_unload: None,
        }
    }
}

impl Default for FablexPluginVTable {
    fn default() -> Self {
        Self::empty()
    }
}

/// Function pointer signature for the required `fablex_plugin_entry` DLL export.
pub type FablexPluginEntryFn = unsafe extern "C" fn(
    host: *const FablexHostApi,
    out_vtable: *mut FablexPluginVTable,
) -> FablexStatus;
