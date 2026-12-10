//! Safe Rust wrappers for all six `0.x-experimental` COM-style RPG domain vtables.
//!
//! Every trait and client wrapper in this module is explicitly **`0.x-experimental`**
//! and may evolve between pre-1.0 releases. All traits are 100% object-safe (`dyn`-compatible).

use core::ffi::c_void;
use std::fmt;
use std::sync::Mutex;

use fablex_abi::{
    FablexCallbackHandle, FablexCharacterSlot, FablexCharacterV0, FablexCombatV0,
    FablexDamageEvent, FablexDemonDoorEvent, FablexEconomyV0, FablexEncounterSpawnEvent,
    FablexEntityHandle, FablexFinisherEvent, FablexJobRewardEvent, FablexMenuEvent,
    FablexNpcRelationshipEvent, FablexNpcRoutineEvent, FablexNpcSocialV0, FablexPriceCalcEvent,
    FablexPropertyRentEvent, FablexQuestStageEvent, FablexRegionStreamEvent,
    FablexShopPopulateEvent, FablexSpellUpgradeEvent, FablexStr, FablexUiDrawContext,
    FablexUiPanelHandle, FablexUiV0, FablexWorldV0,
};

use crate::config::validate_mod_id;
use crate::error::SdkError;
use crate::ffi::{
    catch_void_ffi_panic, check_host_status, retain_callback, validate_domain_version,
    validate_v0_min_version, validate_vtable_ptr, OwnedCallback,
};

// ============================================================================
// DomainQueries<'a>
// ============================================================================

/// Snapshot of optional `0.x-experimental` RPG domain clients obtained from [`crate::HostApi::domains`].
///
/// Unavailable or degraded domains cleanly yield `None`.
#[derive(Debug)]
pub struct DomainQueries<'a> {
    pub(crate) character: Option<CharacterDomainClient<'a>>,
    pub(crate) ui: Option<UiDomainClient<'a>>,
    pub(crate) economy: Option<EconomyDomainClient<'a>>,
    pub(crate) npc_social: Option<NpcSocialDomainClient<'a>>,
    pub(crate) combat: Option<CombatDomainClient<'a>>,
    pub(crate) world: Option<WorldDomainClient<'a>>,
}

impl DomainQueries<'_> {
    /// Returns the `0.x-experimental` Character domain, if available on this build.
    #[must_use]
    pub fn character(&self) -> Option<&dyn CharacterDomain> {
        self.character.as_ref().map(|c| c as &dyn CharacterDomain)
    }

    /// Returns the `0.x-experimental` UI domain, if available on this build.
    #[must_use]
    pub fn ui(&self) -> Option<&dyn UiDomain> {
        self.ui.as_ref().map(|c| c as &dyn UiDomain)
    }

    /// Returns the `0.x-experimental` Economy domain, if available on this build.
    #[must_use]
    pub fn economy(&self) -> Option<&dyn EconomyDomain> {
        self.economy.as_ref().map(|c| c as &dyn EconomyDomain)
    }

    /// Returns the `0.x-experimental` NPC Social domain, if available on this build.
    #[must_use]
    pub fn npc_social(&self) -> Option<&dyn NpcSocialDomain> {
        self.npc_social.as_ref().map(|c| c as &dyn NpcSocialDomain)
    }

    /// Returns the `0.x-experimental` Combat domain, if available on this build.
    #[must_use]
    pub fn combat(&self) -> Option<&dyn CombatDomain> {
        self.combat.as_ref().map(|c| c as &dyn CombatDomain)
    }

    /// Returns the `0.x-experimental` World domain, if available on this build.
    #[must_use]
    pub fn world(&self) -> Option<&dyn WorldDomain> {
        self.world.as_ref().map(|c| c as &dyn WorldDomain)
    }
}

// ============================================================================
// Helper trampolines for const and mut event callbacks
// ============================================================================

struct ConstEventCallbackBox<E> {
    handler: Box<dyn Fn(&E) + Send + Sync>,
}

#[allow(unsafe_code)]
unsafe extern "C" fn const_event_trampoline<E>(user_data: *mut c_void, event: *const E) {
    if user_data.is_null() || event.is_null() {
        return;
    }
    if !(user_data as usize).is_multiple_of(core::mem::align_of::<ConstEventCallbackBox<E>>())
        || !(event as usize).is_multiple_of(core::mem::align_of::<E>())
    {
        return;
    }
    catch_void_ffi_panic(|| {
        // SAFETY: `user_data` was boxed from `ConstEventCallbackBox<E>` and remains alive
        // while registered; `event` is non-null, aligned, and valid for this callback call.
        let cb = unsafe { &*user_data.cast::<ConstEventCallbackBox<E>>() };
        // SAFETY: Host guarantees `*event` is initialized and readable for the call duration.
        let ev = unsafe { &*event };
        (cb.handler)(ev);
    });
}

struct MutEventCallbackBox<E> {
    handler: Box<dyn Fn(&mut E) + Send + Sync>,
}

#[allow(unsafe_code)]
unsafe extern "C" fn mut_event_trampoline<E>(user_data: *mut c_void, event: *mut E) {
    if user_data.is_null() || event.is_null() {
        return;
    }
    if !(user_data as usize).is_multiple_of(core::mem::align_of::<MutEventCallbackBox<E>>())
        || !(event as usize).is_multiple_of(core::mem::align_of::<E>())
    {
        return;
    }
    catch_void_ffi_panic(|| {
        // SAFETY: `user_data` was boxed from `MutEventCallbackBox<E>` and remains alive
        // while registered; `event` is non-null, aligned, and exclusively accessible for this call.
        let cb = unsafe { &*user_data.cast::<MutEventCallbackBox<E>>() };
        // SAFETY: Host guarantees `*event` is initialized and exclusively writable for the call.
        let ev = unsafe { &mut *event };
        (cb.handler)(ev);
    });
}

#[allow(unsafe_code)]
fn register_const_hook<E: 'static, F>(
    operation: &'static str,
    cleanup_sink: Option<&Mutex<Vec<OwnedCallback>>>,
    handler: Box<dyn Fn(&E) + Send + Sync>,
    invoke: F,
) -> Result<FablexCallbackHandle, SdkError>
where
    F: FnOnce(
        Option<unsafe extern "C" fn(*mut c_void, *const E)>,
        *mut c_void,
        *mut FablexCallbackHandle,
    ) -> fablex_abi::FablexStatus,
{
    let raw_box = Box::into_raw(Box::new(ConstEventCallbackBox { handler }));
    let mut handle = FablexCallbackHandle::INVALID;
    let status = invoke(
        Some(const_event_trampoline::<E>),
        raw_box.cast::<c_void>(),
        &mut handle,
    );
    if status.is_ok() {
        // SAFETY: `raw_box` originated from `Box::into_raw` above and is transferred to `OwnedCallback`.
        let owned = unsafe { OwnedCallback::from_raw_box(raw_box) };
        retain_callback(cleanup_sink, owned);
        Ok(handle)
    } else {
        // SAFETY: Registration failed, so host will not invoke `raw_box`; reclaim immediately.
        let _ = unsafe { Box::from_raw(raw_box) };
        Err(SdkError::HostStatus {
            operation,
            status,
            code: status.as_i32(),
        })
    }
}

#[allow(unsafe_code)]
fn register_mut_hook<E: 'static, F>(
    operation: &'static str,
    cleanup_sink: Option<&Mutex<Vec<OwnedCallback>>>,
    handler: Box<dyn Fn(&mut E) + Send + Sync>,
    invoke: F,
) -> Result<FablexCallbackHandle, SdkError>
where
    F: FnOnce(
        Option<unsafe extern "C" fn(*mut c_void, *mut E)>,
        *mut c_void,
        *mut FablexCallbackHandle,
    ) -> fablex_abi::FablexStatus,
{
    let raw_box = Box::into_raw(Box::new(MutEventCallbackBox { handler }));
    let mut handle = FablexCallbackHandle::INVALID;
    let status = invoke(
        Some(mut_event_trampoline::<E>),
        raw_box.cast::<c_void>(),
        &mut handle,
    );
    if status.is_ok() {
        // SAFETY: `raw_box` originated from `Box::into_raw` above and is transferred to `OwnedCallback`.
        let owned = unsafe { OwnedCallback::from_raw_box(raw_box) };
        retain_callback(cleanup_sink, owned);
        Ok(handle)
    } else {
        // SAFETY: Registration failed, so host will not invoke `raw_box`; reclaim immediately.
        let _ = unsafe { Box::from_raw(raw_box) };
        Err(SdkError::HostStatus {
            operation,
            status,
            code: status.as_i32(),
        })
    }
}

// ============================================================================
// 1. Character Domain (0.x-experimental)
// ============================================================================

/// Safe object-safe Rust trait for the **`0.x-experimental`** Character domain.
pub trait CharacterDomain: fmt::Debug {
    /// Returns the packed vtable version (`(major << 16) | minor`).
    fn version(&self) -> u32;

    /// Overrides the mesh virtual path for an equipment/appearance slot.
    fn set_slot_mesh_override(
        &self,
        slot: FablexCharacterSlot,
        vpath: &str,
    ) -> Result<(), SdkError>;

    /// Reads the current morph weight for `morph_id` on `entity`.
    fn get_morph_weight(&self, entity: FablexEntityHandle, morph_id: &str)
        -> Result<f32, SdkError>;

    /// Sets the morph weight for `morph_id` on `entity`.
    fn set_morph_weight(
        &self,
        entity: FablexEntityHandle,
        morph_id: &str,
        weight: f32,
    ) -> Result<(), SdkError>;

    /// Registers a custom wardrobe item with model and material virtual paths.
    fn register_wardrobe_item(
        &self,
        namespaced_id: &str,
        model_vpath: &str,
        material_vpath: &str,
    ) -> Result<(), SdkError>;
}

/// Safe client wrapping a validated `0.x-experimental` [`FablexCharacterV0`] vtable.
pub struct CharacterDomainClient<'a> {
    raw: &'a FablexCharacterV0,
}

impl fmt::Debug for CharacterDomainClient<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CharacterDomainClient")
            .field("struct_size", &self.raw.struct_size)
            .field("version", &self.raw.version)
            .finish()
    }
}

impl<'a> CharacterDomainClient<'a> {
    #[allow(unsafe_code)]
    pub(crate) unsafe fn from_raw(
        ptr: *const c_void,
        min_version: u32,
    ) -> Result<Option<Self>, SdkError> {
        let effective_min = validate_v0_min_version("character", min_version)?;
        if ptr.is_null() {
            return Ok(None);
        }
        // SAFETY: `validate_vtable_ptr` checks alignment and offset-0 `struct_size` first.
        let vtable =
            unsafe { validate_vtable_ptr(ptr.cast::<FablexCharacterV0>(), "FablexCharacterV0")? };
        validate_domain_version("character", vtable.version, effective_min)?;
        if vtable.set_slot_mesh_override.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexCharacterV0",
                field: "set_slot_mesh_override",
            });
        }
        if vtable.get_morph_weight.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexCharacterV0",
                field: "get_morph_weight",
            });
        }
        if vtable.set_morph_weight.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexCharacterV0",
                field: "set_morph_weight",
            });
        }
        if vtable.register_wardrobe_item.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexCharacterV0",
                field: "register_wardrobe_item",
            });
        }
        Ok(Some(Self { raw: vtable }))
    }
}

impl CharacterDomain for CharacterDomainClient<'_> {
    fn version(&self) -> u32 {
        self.raw.version
    }

    #[allow(unsafe_code)]
    fn set_slot_mesh_override(
        &self,
        slot: FablexCharacterSlot,
        vpath: &str,
    ) -> Result<(), SdkError> {
        let Some(f) = self.raw.set_slot_mesh_override else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexCharacterV0",
                field: "set_slot_mesh_override",
            });
        };
        // SAFETY: VTable was validated on construction; borrowed `FablexStr` lives for the call.
        let status = unsafe {
            f(
                self.raw.domain_ctx,
                slot.as_u32(),
                FablexStr::from_str(vpath),
            )
        };
        check_host_status("character.set_slot_mesh_override", status)
    }

    #[allow(unsafe_code)]
    fn get_morph_weight(
        &self,
        entity: FablexEntityHandle,
        morph_id: &str,
    ) -> Result<f32, SdkError> {
        let Some(f) = self.raw.get_morph_weight else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexCharacterV0",
                field: "get_morph_weight",
            });
        };
        let mut out_weight = 0.0f32;
        // SAFETY: VTable was validated; `out_weight` points to valid initialized stack storage.
        let status = unsafe {
            f(
                self.raw.domain_ctx,
                entity,
                FablexStr::from_str(morph_id),
                &mut out_weight,
            )
        };
        check_host_status("character.get_morph_weight", status)?;
        Ok(out_weight)
    }

    #[allow(unsafe_code)]
    fn set_morph_weight(
        &self,
        entity: FablexEntityHandle,
        morph_id: &str,
        weight: f32,
    ) -> Result<(), SdkError> {
        if !weight.is_finite() {
            return Err(SdkError::InvalidArgument {
                context: "character.set_morph_weight",
                detail: "morph weight must be finite".to_owned(),
            });
        }
        let Some(f) = self.raw.set_morph_weight else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexCharacterV0",
                field: "set_morph_weight",
            });
        };
        // SAFETY: VTable was validated on construction; `morph_id` lives for this call.
        let status = unsafe {
            f(
                self.raw.domain_ctx,
                entity,
                FablexStr::from_str(morph_id),
                weight,
            )
        };
        check_host_status("character.set_morph_weight", status)
    }

    #[allow(unsafe_code)]
    fn register_wardrobe_item(
        &self,
        namespaced_id: &str,
        model_vpath: &str,
        material_vpath: &str,
    ) -> Result<(), SdkError> {
        let Some(f) = self.raw.register_wardrobe_item else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexCharacterV0",
                field: "register_wardrobe_item",
            });
        };
        // SAFETY: VTable was validated; all borrowed `FablexStr` slices live for this call.
        let status = unsafe {
            f(
                self.raw.domain_ctx,
                FablexStr::from_str(namespaced_id),
                FablexStr::from_str(model_vpath),
                FablexStr::from_str(material_vpath),
            )
        };
        check_host_status("character.register_wardrobe_item", status)
    }
}

// ============================================================================
// 2. UI Domain (0.x-experimental)
// ============================================================================

/// Safe object-safe Rust trait for the **`0.x-experimental`** UI domain.
pub trait UiDomain: fmt::Debug {
    /// Returns the packed vtable version (`(major << 16) | minor`).
    fn version(&self) -> u32;

    /// Returns `true` when the DX12 overlay is enabled (false in safe-mode `FX-E310`).
    fn is_overlay_enabled(&self) -> bool;

    /// Registers an overlay panel with a per-frame draw callback.
    fn register_panel(
        &self,
        mod_id: &str,
        title: &str,
        draw_cb: Box<dyn Fn(&FablexUiDrawContext) + Send + Sync>,
    ) -> Result<FablexUiPanelHandle, SdkError>;

    /// Unregisters an overlay panel previously returned by [`Self::register_panel`].
    fn unregister_panel(&self, handle: FablexUiPanelHandle) -> Result<(), SdkError>;

    /// Sets keyboard, mouse, and gamepad input capture gating flags.
    fn set_input_capture(
        &self,
        capture_keyboard: bool,
        capture_mouse: bool,
        capture_gamepad: bool,
    ) -> Result<(), SdkError>;

    /// Subscribes to native menu open/close lifecycle events.
    fn subscribe_menu_event(
        &self,
        cb: Box<dyn Fn(&FablexMenuEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError>;
}

/// Safe client wrapping a validated `0.x-experimental` [`FablexUiV0`] vtable.
pub struct UiDomainClient<'a> {
    raw: &'a FablexUiV0,
    cleanup_sink: Option<&'a Mutex<Vec<OwnedCallback>>>,
}

impl fmt::Debug for UiDomainClient<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UiDomainClient")
            .field("struct_size", &self.raw.struct_size)
            .field("version", &self.raw.version)
            .finish()
    }
}

impl<'a> UiDomainClient<'a> {
    #[allow(unsafe_code)]
    pub(crate) unsafe fn from_raw(
        ptr: *const c_void,
        min_version: u32,
        cleanup_sink: Option<&'a Mutex<Vec<OwnedCallback>>>,
    ) -> Result<Option<Self>, SdkError> {
        let effective_min = validate_v0_min_version("ui", min_version)?;
        if ptr.is_null() {
            return Ok(None);
        }
        // SAFETY: `validate_vtable_ptr` checks alignment and offset-0 `struct_size` first.
        let vtable = unsafe { validate_vtable_ptr(ptr.cast::<FablexUiV0>(), "FablexUiV0")? };
        validate_domain_version("ui", vtable.version, effective_min)?;
        if vtable.is_overlay_enabled.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexUiV0",
                field: "is_overlay_enabled",
            });
        }
        if vtable.register_panel.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexUiV0",
                field: "register_panel",
            });
        }
        if vtable.unregister_panel.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexUiV0",
                field: "unregister_panel",
            });
        }
        if vtable.set_input_capture.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexUiV0",
                field: "set_input_capture",
            });
        }
        if vtable.subscribe_menu_event.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexUiV0",
                field: "subscribe_menu_event",
            });
        }
        Ok(Some(Self {
            raw: vtable,
            cleanup_sink,
        }))
    }
}

impl UiDomain for UiDomainClient<'_> {
    fn version(&self) -> u32 {
        self.raw.version
    }

    #[allow(unsafe_code)]
    fn is_overlay_enabled(&self) -> bool {
        match self.raw.is_overlay_enabled {
            // SAFETY: Validated non-null function pointer and domain context.
            Some(f) => unsafe { f(self.raw.domain_ctx) },
            None => false,
        }
    }

    #[allow(unsafe_code)]
    fn register_panel(
        &self,
        mod_id: &str,
        title: &str,
        draw_cb: Box<dyn Fn(&FablexUiDrawContext) + Send + Sync>,
    ) -> Result<FablexUiPanelHandle, SdkError> {
        validate_mod_id(mod_id)?;
        if title.is_empty() {
            return Err(SdkError::InvalidArgument {
                context: "ui.register_panel",
                detail: "panel title must not be empty".to_owned(),
            });
        }
        let Some(f) = self.raw.register_panel else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexUiV0",
                field: "register_panel",
            });
        };

        let raw_box = Box::into_raw(Box::new(ConstEventCallbackBox { handler: draw_cb }));
        let mut handle = FablexUiPanelHandle::INVALID;
        // SAFETY: VTable was validated; `raw_box` is valid while registered, and `handle` is stack-allocated.
        let status = unsafe {
            f(
                self.raw.domain_ctx,
                FablexStr::from_str(mod_id),
                FablexStr::from_str(title),
                Some(const_event_trampoline::<FablexUiDrawContext>),
                raw_box.cast::<c_void>(),
                &mut handle,
            )
        };
        if status.is_ok() {
            // SAFETY: `raw_box` came from `Box::into_raw` and transfers ownership cleanly.
            let owned = unsafe { OwnedCallback::from_raw_box(raw_box) };
            retain_callback(self.cleanup_sink, owned);
            Ok(handle)
        } else {
            // SAFETY: Registration failed; host will not retain `raw_box`.
            let _ = unsafe { Box::from_raw(raw_box) };
            Err(SdkError::HostStatus {
                operation: "ui.register_panel",
                status,
                code: status.as_i32(),
            })
        }
    }

    #[allow(unsafe_code)]
    fn unregister_panel(&self, handle: FablexUiPanelHandle) -> Result<(), SdkError> {
        let Some(f) = self.raw.unregister_panel else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexUiV0",
                field: "unregister_panel",
            });
        };
        // SAFETY: Validated vtable function pointer.
        let status = unsafe { f(self.raw.domain_ctx, handle) };
        check_host_status("ui.unregister_panel", status)
    }

    #[allow(unsafe_code)]
    fn set_input_capture(
        &self,
        capture_keyboard: bool,
        capture_mouse: bool,
        capture_gamepad: bool,
    ) -> Result<(), SdkError> {
        let Some(f) = self.raw.set_input_capture else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexUiV0",
                field: "set_input_capture",
            });
        };
        // SAFETY: Validated vtable function pointer.
        let status = unsafe {
            f(
                self.raw.domain_ctx,
                capture_keyboard,
                capture_mouse,
                capture_gamepad,
            )
        };
        check_host_status("ui.set_input_capture", status)
    }

    #[allow(unsafe_code)]
    fn subscribe_menu_event(
        &self,
        cb: Box<dyn Fn(&FablexMenuEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError> {
        let Some(f) = self.raw.subscribe_menu_event else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexUiV0",
                field: "subscribe_menu_event",
            });
        };
        register_const_hook(
            "ui.subscribe_menu_event",
            self.cleanup_sink,
            cb,
            |tramp, ud, out| {
                // SAFETY: Validated vtable function pointer and stack output handle.
                unsafe { f(self.raw.domain_ctx, tramp, ud, out) }
            },
        )
    }
}

// ============================================================================
// 3. Economy Domain (0.x-experimental)
// ============================================================================

/// Safe object-safe Rust trait for the **`0.x-experimental`** Economy domain.
pub trait EconomyDomain: fmt::Debug {
    /// Returns the packed vtable version (`(major << 16) | minor`).
    fn version(&self) -> u32;

    /// Registers a priority-ordered hook on shop stock population.
    fn register_shop_populate_hook(
        &self,
        priority: i32,
        cb: Box<dyn Fn(&mut FablexShopPopulateEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError>;

    /// Registers a priority-ordered hook on item price calculation.
    fn register_price_calc_hook(
        &self,
        priority: i32,
        cb: Box<dyn Fn(&mut FablexPriceCalcEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError>;

    /// Registers a priority-ordered hook on property rent and wage payouts.
    fn register_property_rent_hook(
        &self,
        priority: i32,
        cb: Box<dyn Fn(&mut FablexPropertyRentEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError>;

    /// Registers a priority-ordered hook on job reward payouts.
    fn register_job_reward_hook(
        &self,
        priority: i32,
        cb: Box<dyn Fn(&mut FablexJobRewardEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError>;
}

/// Safe client wrapping a validated `0.x-experimental` [`FablexEconomyV0`] vtable.
pub struct EconomyDomainClient<'a> {
    raw: &'a FablexEconomyV0,
    cleanup_sink: Option<&'a Mutex<Vec<OwnedCallback>>>,
}

impl fmt::Debug for EconomyDomainClient<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EconomyDomainClient")
            .field("struct_size", &self.raw.struct_size)
            .field("version", &self.raw.version)
            .finish()
    }
}

impl<'a> EconomyDomainClient<'a> {
    #[allow(unsafe_code)]
    pub(crate) unsafe fn from_raw(
        ptr: *const c_void,
        min_version: u32,
        cleanup_sink: Option<&'a Mutex<Vec<OwnedCallback>>>,
    ) -> Result<Option<Self>, SdkError> {
        let effective_min = validate_v0_min_version("economy", min_version)?;
        if ptr.is_null() {
            return Ok(None);
        }
        // SAFETY: `validate_vtable_ptr` checks alignment and offset-0 `struct_size` first.
        let vtable =
            unsafe { validate_vtable_ptr(ptr.cast::<FablexEconomyV0>(), "FablexEconomyV0")? };
        validate_domain_version("economy", vtable.version, effective_min)?;
        if vtable.register_shop_populate_hook.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexEconomyV0",
                field: "register_shop_populate_hook",
            });
        }
        if vtable.register_price_calc_hook.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexEconomyV0",
                field: "register_price_calc_hook",
            });
        }
        if vtable.register_property_rent_hook.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexEconomyV0",
                field: "register_property_rent_hook",
            });
        }
        if vtable.register_job_reward_hook.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexEconomyV0",
                field: "register_job_reward_hook",
            });
        }
        Ok(Some(Self {
            raw: vtable,
            cleanup_sink,
        }))
    }
}

impl EconomyDomain for EconomyDomainClient<'_> {
    fn version(&self) -> u32 {
        self.raw.version
    }

    #[allow(unsafe_code)]
    fn register_shop_populate_hook(
        &self,
        priority: i32,
        cb: Box<dyn Fn(&mut FablexShopPopulateEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError> {
        let Some(f) = self.raw.register_shop_populate_hook else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexEconomyV0",
                field: "register_shop_populate_hook",
            });
        };
        register_mut_hook(
            "economy.register_shop_populate_hook",
            self.cleanup_sink,
            cb,
            |tramp, ud, out| {
                // SAFETY: Validated vtable function pointer and stack output handle.
                unsafe { f(self.raw.domain_ctx, priority, tramp, ud, out) }
            },
        )
    }

    #[allow(unsafe_code)]
    fn register_price_calc_hook(
        &self,
        priority: i32,
        cb: Box<dyn Fn(&mut FablexPriceCalcEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError> {
        let Some(f) = self.raw.register_price_calc_hook else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexEconomyV0",
                field: "register_price_calc_hook",
            });
        };
        register_mut_hook(
            "economy.register_price_calc_hook",
            self.cleanup_sink,
            cb,
            |tramp, ud, out| {
                // SAFETY: Validated vtable function pointer and stack output handle.
                unsafe { f(self.raw.domain_ctx, priority, tramp, ud, out) }
            },
        )
    }

    #[allow(unsafe_code)]
    fn register_property_rent_hook(
        &self,
        priority: i32,
        cb: Box<dyn Fn(&mut FablexPropertyRentEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError> {
        let Some(f) = self.raw.register_property_rent_hook else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexEconomyV0",
                field: "register_property_rent_hook",
            });
        };
        register_mut_hook(
            "economy.register_property_rent_hook",
            self.cleanup_sink,
            cb,
            |tramp, ud, out| {
                // SAFETY: Validated vtable function pointer and stack output handle.
                unsafe { f(self.raw.domain_ctx, priority, tramp, ud, out) }
            },
        )
    }

    #[allow(unsafe_code)]
    fn register_job_reward_hook(
        &self,
        priority: i32,
        cb: Box<dyn Fn(&mut FablexJobRewardEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError> {
        let Some(f) = self.raw.register_job_reward_hook else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexEconomyV0",
                field: "register_job_reward_hook",
            });
        };
        register_mut_hook(
            "economy.register_job_reward_hook",
            self.cleanup_sink,
            cb,
            |tramp, ud, out| {
                // SAFETY: Validated vtable function pointer and stack output handle.
                unsafe { f(self.raw.domain_ctx, priority, tramp, ud, out) }
            },
        )
    }
}

// ============================================================================
// 4. NPC Social Domain (0.x-experimental)
// ============================================================================

/// Safe object-safe Rust trait for the **`0.x-experimental`** NPC Social domain.
pub trait NpcSocialDomain: fmt::Debug {
    /// Returns the packed vtable version (`(major << 16) | minor`).
    fn version(&self) -> u32;

    /// Reads an integer villager memory flag.
    fn get_memory_flag(&self, npc_id: &str, flag: &str) -> Result<i64, SdkError>;

    /// Writes an integer villager memory flag.
    fn set_memory_flag(&self, npc_id: &str, flag: &str, value: i64) -> Result<(), SdkError>;

    /// Reads a settlement's reputation score.
    fn get_settlement_reputation(&self, settlement_id: &str) -> Result<f32, SdkError>;

    /// Sets a settlement's reputation score.
    fn set_settlement_reputation(
        &self,
        settlement_id: &str,
        reputation: f32,
    ) -> Result<(), SdkError>;

    /// Registers a priority-ordered hook on NPC daily routine transitions.
    fn register_routine_hook(
        &self,
        priority: i32,
        cb: Box<dyn Fn(&mut FablexNpcRoutineEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError>;

    /// Registers a priority-ordered hook on NPC affinity and relationship changes.
    fn register_relationship_hook(
        &self,
        priority: i32,
        cb: Box<dyn Fn(&mut FablexNpcRelationshipEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError>;
}

/// Safe client wrapping a validated `0.x-experimental` [`FablexNpcSocialV0`] vtable.
pub struct NpcSocialDomainClient<'a> {
    raw: &'a FablexNpcSocialV0,
    cleanup_sink: Option<&'a Mutex<Vec<OwnedCallback>>>,
}

impl fmt::Debug for NpcSocialDomainClient<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NpcSocialDomainClient")
            .field("struct_size", &self.raw.struct_size)
            .field("version", &self.raw.version)
            .finish()
    }
}

impl<'a> NpcSocialDomainClient<'a> {
    #[allow(unsafe_code)]
    pub(crate) unsafe fn from_raw(
        ptr: *const c_void,
        min_version: u32,
        cleanup_sink: Option<&'a Mutex<Vec<OwnedCallback>>>,
    ) -> Result<Option<Self>, SdkError> {
        let effective_min = validate_v0_min_version("npc_social", min_version)?;
        if ptr.is_null() {
            return Ok(None);
        }
        // SAFETY: `validate_vtable_ptr` checks alignment and offset-0 `struct_size` first.
        let vtable =
            unsafe { validate_vtable_ptr(ptr.cast::<FablexNpcSocialV0>(), "FablexNpcSocialV0")? };
        validate_domain_version("npc_social", vtable.version, effective_min)?;
        if vtable.get_memory_flag.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexNpcSocialV0",
                field: "get_memory_flag",
            });
        }
        if vtable.set_memory_flag.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexNpcSocialV0",
                field: "set_memory_flag",
            });
        }
        if vtable.get_settlement_reputation.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexNpcSocialV0",
                field: "get_settlement_reputation",
            });
        }
        if vtable.set_settlement_reputation.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexNpcSocialV0",
                field: "set_settlement_reputation",
            });
        }
        if vtable.register_routine_hook.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexNpcSocialV0",
                field: "register_routine_hook",
            });
        }
        if vtable.register_relationship_hook.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexNpcSocialV0",
                field: "register_relationship_hook",
            });
        }
        Ok(Some(Self {
            raw: vtable,
            cleanup_sink,
        }))
    }
}

impl NpcSocialDomain for NpcSocialDomainClient<'_> {
    fn version(&self) -> u32 {
        self.raw.version
    }

    #[allow(unsafe_code)]
    fn get_memory_flag(&self, npc_id: &str, flag: &str) -> Result<i64, SdkError> {
        let Some(f) = self.raw.get_memory_flag else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexNpcSocialV0",
                field: "get_memory_flag",
            });
        };
        let mut out_val = 0i64;
        // SAFETY: Validated vtable function pointer and stack output storage.
        let status = unsafe {
            f(
                self.raw.domain_ctx,
                FablexStr::from_str(npc_id),
                FablexStr::from_str(flag),
                &mut out_val,
            )
        };
        check_host_status("npc_social.get_memory_flag", status)?;
        Ok(out_val)
    }

    #[allow(unsafe_code)]
    fn set_memory_flag(&self, npc_id: &str, flag: &str, value: i64) -> Result<(), SdkError> {
        let Some(f) = self.raw.set_memory_flag else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexNpcSocialV0",
                field: "set_memory_flag",
            });
        };
        // SAFETY: Validated vtable function pointer and borrowed string slices.
        let status = unsafe {
            f(
                self.raw.domain_ctx,
                FablexStr::from_str(npc_id),
                FablexStr::from_str(flag),
                value,
            )
        };
        check_host_status("npc_social.set_memory_flag", status)
    }

    #[allow(unsafe_code)]
    fn get_settlement_reputation(&self, settlement_id: &str) -> Result<f32, SdkError> {
        let Some(f) = self.raw.get_settlement_reputation else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexNpcSocialV0",
                field: "get_settlement_reputation",
            });
        };
        let mut out_rep = 0.0f32;
        // SAFETY: Validated vtable function pointer and stack output storage.
        let status = unsafe {
            f(
                self.raw.domain_ctx,
                FablexStr::from_str(settlement_id),
                &mut out_rep,
            )
        };
        check_host_status("npc_social.get_settlement_reputation", status)?;
        Ok(out_rep)
    }

    #[allow(unsafe_code)]
    fn set_settlement_reputation(
        &self,
        settlement_id: &str,
        reputation: f32,
    ) -> Result<(), SdkError> {
        if !reputation.is_finite() {
            return Err(SdkError::InvalidArgument {
                context: "npc_social.set_settlement_reputation",
                detail: "reputation must be finite".to_owned(),
            });
        }
        let Some(f) = self.raw.set_settlement_reputation else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexNpcSocialV0",
                field: "set_settlement_reputation",
            });
        };
        // SAFETY: Validated vtable function pointer and borrowed string slice.
        let status = unsafe {
            f(
                self.raw.domain_ctx,
                FablexStr::from_str(settlement_id),
                reputation,
            )
        };
        check_host_status("npc_social.set_settlement_reputation", status)
    }

    #[allow(unsafe_code)]
    fn register_routine_hook(
        &self,
        priority: i32,
        cb: Box<dyn Fn(&mut FablexNpcRoutineEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError> {
        let Some(f) = self.raw.register_routine_hook else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexNpcSocialV0",
                field: "register_routine_hook",
            });
        };
        register_mut_hook(
            "npc_social.register_routine_hook",
            self.cleanup_sink,
            cb,
            |tramp, ud, out| {
                // SAFETY: Validated vtable function pointer and stack output handle.
                unsafe { f(self.raw.domain_ctx, priority, tramp, ud, out) }
            },
        )
    }

    #[allow(unsafe_code)]
    fn register_relationship_hook(
        &self,
        priority: i32,
        cb: Box<dyn Fn(&mut FablexNpcRelationshipEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError> {
        let Some(f) = self.raw.register_relationship_hook else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexNpcSocialV0",
                field: "register_relationship_hook",
            });
        };
        register_mut_hook(
            "npc_social.register_relationship_hook",
            self.cleanup_sink,
            cb,
            |tramp, ud, out| {
                // SAFETY: Validated vtable function pointer and stack output handle.
                unsafe { f(self.raw.domain_ctx, priority, tramp, ud, out) }
            },
        )
    }
}

// ============================================================================
// 5. Combat Domain (0.x-experimental)
// ============================================================================

/// Safe object-safe Rust trait for the **`0.x-experimental`** Combat domain.
pub trait CombatDomain: fmt::Debug {
    /// Returns the packed vtable version (`(major << 16) | minor`).
    fn version(&self) -> u32;

    /// Registers a priority-ordered hook on combat damage calculation.
    fn register_damage_hook(
        &self,
        priority: i32,
        cb: Box<dyn Fn(&mut FablexDamageEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError>;

    /// Registers a priority-ordered hook on Will spell upgrades.
    fn register_spell_upgrade_hook(
        &self,
        priority: i32,
        cb: Box<dyn Fn(&mut FablexSpellUpgradeEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError>;

    /// Registers a priority-ordered hook on combat finishers.
    fn register_finisher_hook(
        &self,
        priority: i32,
        cb: Box<dyn Fn(&mut FablexFinisherEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError>;

    /// Overrides a named floating-point stat on a weapon identifier.
    fn override_weapon_stat(
        &self,
        weapon_id: &str,
        stat_name: &str,
        value: f32,
    ) -> Result<(), SdkError>;

    /// Registers a priority-ordered hook on encounter spawn waves.
    fn register_encounter_spawn_hook(
        &self,
        priority: i32,
        cb: Box<dyn Fn(&mut FablexEncounterSpawnEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError>;
}

/// Safe client wrapping a validated `0.x-experimental` [`FablexCombatV0`] vtable.
pub struct CombatDomainClient<'a> {
    raw: &'a FablexCombatV0,
    cleanup_sink: Option<&'a Mutex<Vec<OwnedCallback>>>,
}

impl fmt::Debug for CombatDomainClient<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CombatDomainClient")
            .field("struct_size", &self.raw.struct_size)
            .field("version", &self.raw.version)
            .finish()
    }
}

impl<'a> CombatDomainClient<'a> {
    #[allow(unsafe_code)]
    pub(crate) unsafe fn from_raw(
        ptr: *const c_void,
        min_version: u32,
        cleanup_sink: Option<&'a Mutex<Vec<OwnedCallback>>>,
    ) -> Result<Option<Self>, SdkError> {
        let effective_min = validate_v0_min_version("combat", min_version)?;
        if ptr.is_null() {
            return Ok(None);
        }
        // SAFETY: `validate_vtable_ptr` checks alignment and offset-0 `struct_size` first.
        let vtable =
            unsafe { validate_vtable_ptr(ptr.cast::<FablexCombatV0>(), "FablexCombatV0")? };
        validate_domain_version("combat", vtable.version, effective_min)?;
        if vtable.register_damage_hook.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexCombatV0",
                field: "register_damage_hook",
            });
        }
        if vtable.register_spell_upgrade_hook.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexCombatV0",
                field: "register_spell_upgrade_hook",
            });
        }
        if vtable.register_finisher_hook.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexCombatV0",
                field: "register_finisher_hook",
            });
        }
        if vtable.override_weapon_stat.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexCombatV0",
                field: "override_weapon_stat",
            });
        }
        if vtable.register_encounter_spawn_hook.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexCombatV0",
                field: "register_encounter_spawn_hook",
            });
        }
        Ok(Some(Self {
            raw: vtable,
            cleanup_sink,
        }))
    }
}

impl CombatDomain for CombatDomainClient<'_> {
    fn version(&self) -> u32 {
        self.raw.version
    }

    #[allow(unsafe_code)]
    fn register_damage_hook(
        &self,
        priority: i32,
        cb: Box<dyn Fn(&mut FablexDamageEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError> {
        let Some(f) = self.raw.register_damage_hook else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexCombatV0",
                field: "register_damage_hook",
            });
        };
        register_mut_hook(
            "combat.register_damage_hook",
            self.cleanup_sink,
            cb,
            |tramp, ud, out| {
                // SAFETY: Validated vtable function pointer and stack output handle.
                unsafe { f(self.raw.domain_ctx, priority, tramp, ud, out) }
            },
        )
    }

    #[allow(unsafe_code)]
    fn register_spell_upgrade_hook(
        &self,
        priority: i32,
        cb: Box<dyn Fn(&mut FablexSpellUpgradeEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError> {
        let Some(f) = self.raw.register_spell_upgrade_hook else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexCombatV0",
                field: "register_spell_upgrade_hook",
            });
        };
        register_mut_hook(
            "combat.register_spell_upgrade_hook",
            self.cleanup_sink,
            cb,
            |tramp, ud, out| {
                // SAFETY: Validated vtable function pointer and stack output handle.
                unsafe { f(self.raw.domain_ctx, priority, tramp, ud, out) }
            },
        )
    }

    #[allow(unsafe_code)]
    fn register_finisher_hook(
        &self,
        priority: i32,
        cb: Box<dyn Fn(&mut FablexFinisherEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError> {
        let Some(f) = self.raw.register_finisher_hook else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexCombatV0",
                field: "register_finisher_hook",
            });
        };
        register_mut_hook(
            "combat.register_finisher_hook",
            self.cleanup_sink,
            cb,
            |tramp, ud, out| {
                // SAFETY: Validated vtable function pointer and stack output handle.
                unsafe { f(self.raw.domain_ctx, priority, tramp, ud, out) }
            },
        )
    }

    #[allow(unsafe_code)]
    fn override_weapon_stat(
        &self,
        weapon_id: &str,
        stat_name: &str,
        value: f32,
    ) -> Result<(), SdkError> {
        if !value.is_finite() {
            return Err(SdkError::InvalidArgument {
                context: "combat.override_weapon_stat",
                detail: "stat value must be finite".to_owned(),
            });
        }
        let Some(f) = self.raw.override_weapon_stat else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexCombatV0",
                field: "override_weapon_stat",
            });
        };
        // SAFETY: Validated vtable function pointer and borrowed string slices.
        let status = unsafe {
            f(
                self.raw.domain_ctx,
                FablexStr::from_str(weapon_id),
                FablexStr::from_str(stat_name),
                value,
            )
        };
        check_host_status("combat.override_weapon_stat", status)
    }

    #[allow(unsafe_code)]
    fn register_encounter_spawn_hook(
        &self,
        priority: i32,
        cb: Box<dyn Fn(&mut FablexEncounterSpawnEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError> {
        let Some(f) = self.raw.register_encounter_spawn_hook else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexCombatV0",
                field: "register_encounter_spawn_hook",
            });
        };
        register_mut_hook(
            "combat.register_encounter_spawn_hook",
            self.cleanup_sink,
            cb,
            |tramp, ud, out| {
                // SAFETY: Validated vtable function pointer and stack output handle.
                unsafe { f(self.raw.domain_ctx, priority, tramp, ud, out) }
            },
        )
    }
}

// ============================================================================
// 6. World Domain (0.x-experimental)
// ============================================================================

/// Safe object-safe Rust trait for the **`0.x-experimental`** World domain.
pub trait WorldDomain: fmt::Debug {
    /// Returns the packed vtable version (`(major << 16) | minor`).
    fn version(&self) -> u32;

    /// Reads the current numeric stage of `quest_id`.
    fn get_quest_stage(&self, quest_id: &str) -> Result<i32, SdkError>;

    /// Sets the numeric stage of `quest_id`.
    fn set_quest_stage(&self, quest_id: &str, stage: i32) -> Result<(), SdkError>;

    /// Registers a priority-ordered hook on quest stage transitions.
    fn register_quest_stage_hook(
        &self,
        priority: i32,
        cb: Box<dyn Fn(&FablexQuestStageEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError>;

    /// Registers a priority-ordered hook on Demon Door unlock evaluations.
    fn register_demon_door_hook(
        &self,
        priority: i32,
        cb: Box<dyn Fn(&mut FablexDemonDoorEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError>;

    /// Sets the in-game time of day in hours (`0.0..=24.0`).
    fn set_time_of_day(&self, hours_0_to_24: f32) -> Result<(), SdkError>;

    /// Overrides the active weather preset (pass `""` to clear).
    fn set_weather_override(&self, weather_id: &str) -> Result<(), SdkError>;

    /// Registers a priority-ordered hook on region streaming events.
    fn register_region_stream_hook(
        &self,
        priority: i32,
        cb: Box<dyn Fn(&FablexRegionStreamEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError>;

    /// Mounts a virtual audio override redirecting `cue_vpath` to `override_vpath`.
    fn mount_audio_override(&self, cue_vpath: &str, override_vpath: &str) -> Result<(), SdkError>;
}

/// Safe client wrapping a validated `0.x-experimental` [`FablexWorldV0`] vtable.
pub struct WorldDomainClient<'a> {
    raw: &'a FablexWorldV0,
    cleanup_sink: Option<&'a Mutex<Vec<OwnedCallback>>>,
}

impl fmt::Debug for WorldDomainClient<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorldDomainClient")
            .field("struct_size", &self.raw.struct_size)
            .field("version", &self.raw.version)
            .finish()
    }
}

impl<'a> WorldDomainClient<'a> {
    #[allow(unsafe_code)]
    pub(crate) unsafe fn from_raw(
        ptr: *const c_void,
        min_version: u32,
        cleanup_sink: Option<&'a Mutex<Vec<OwnedCallback>>>,
    ) -> Result<Option<Self>, SdkError> {
        let effective_min = validate_v0_min_version("world", min_version)?;
        if ptr.is_null() {
            return Ok(None);
        }
        // SAFETY: `validate_vtable_ptr` checks alignment and offset-0 `struct_size` first.
        let vtable = unsafe { validate_vtable_ptr(ptr.cast::<FablexWorldV0>(), "FablexWorldV0")? };
        validate_domain_version("world", vtable.version, effective_min)?;
        if vtable.get_quest_stage.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexWorldV0",
                field: "get_quest_stage",
            });
        }
        if vtable.set_quest_stage.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexWorldV0",
                field: "set_quest_stage",
            });
        }
        if vtable.register_quest_stage_hook.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexWorldV0",
                field: "register_quest_stage_hook",
            });
        }
        if vtable.register_demon_door_hook.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexWorldV0",
                field: "register_demon_door_hook",
            });
        }
        if vtable.set_time_of_day.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexWorldV0",
                field: "set_time_of_day",
            });
        }
        if vtable.set_weather_override.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexWorldV0",
                field: "set_weather_override",
            });
        }
        if vtable.register_region_stream_hook.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexWorldV0",
                field: "register_region_stream_hook",
            });
        }
        if vtable.mount_audio_override.is_none() {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexWorldV0",
                field: "mount_audio_override",
            });
        }
        Ok(Some(Self {
            raw: vtable,
            cleanup_sink,
        }))
    }
}

impl WorldDomain for WorldDomainClient<'_> {
    fn version(&self) -> u32 {
        self.raw.version
    }

    #[allow(unsafe_code)]
    fn get_quest_stage(&self, quest_id: &str) -> Result<i32, SdkError> {
        let Some(f) = self.raw.get_quest_stage else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexWorldV0",
                field: "get_quest_stage",
            });
        };
        let mut stage = 0i32;
        // SAFETY: Validated vtable function pointer and stack output storage.
        let status = unsafe {
            f(
                self.raw.domain_ctx,
                FablexStr::from_str(quest_id),
                &mut stage,
            )
        };
        check_host_status("world.get_quest_stage", status)?;
        Ok(stage)
    }

    #[allow(unsafe_code)]
    fn set_quest_stage(&self, quest_id: &str, stage: i32) -> Result<(), SdkError> {
        let Some(f) = self.raw.set_quest_stage else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexWorldV0",
                field: "set_quest_stage",
            });
        };
        // SAFETY: Validated vtable function pointer and borrowed string slice.
        let status = unsafe { f(self.raw.domain_ctx, FablexStr::from_str(quest_id), stage) };
        check_host_status("world.set_quest_stage", status)
    }

    #[allow(unsafe_code)]
    fn register_quest_stage_hook(
        &self,
        priority: i32,
        cb: Box<dyn Fn(&FablexQuestStageEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError> {
        let Some(f) = self.raw.register_quest_stage_hook else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexWorldV0",
                field: "register_quest_stage_hook",
            });
        };
        register_const_hook(
            "world.register_quest_stage_hook",
            self.cleanup_sink,
            cb,
            |tramp, ud, out| {
                // SAFETY: Validated vtable function pointer and stack output handle.
                unsafe { f(self.raw.domain_ctx, priority, tramp, ud, out) }
            },
        )
    }

    #[allow(unsafe_code)]
    fn register_demon_door_hook(
        &self,
        priority: i32,
        cb: Box<dyn Fn(&mut FablexDemonDoorEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError> {
        let Some(f) = self.raw.register_demon_door_hook else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexWorldV0",
                field: "register_demon_door_hook",
            });
        };
        register_mut_hook(
            "world.register_demon_door_hook",
            self.cleanup_sink,
            cb,
            |tramp, ud, out| {
                // SAFETY: Validated vtable function pointer and stack output handle.
                unsafe { f(self.raw.domain_ctx, priority, tramp, ud, out) }
            },
        )
    }

    #[allow(unsafe_code)]
    fn set_time_of_day(&self, hours_0_to_24: f32) -> Result<(), SdkError> {
        if !hours_0_to_24.is_finite() || !(0.0..=24.0).contains(&hours_0_to_24) {
            return Err(SdkError::InvalidArgument {
                context: "world.set_time_of_day",
                detail: "hours_0_to_24 must be finite and within 0.0..=24.0".to_owned(),
            });
        }
        let Some(f) = self.raw.set_time_of_day else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexWorldV0",
                field: "set_time_of_day",
            });
        };
        // SAFETY: Validated vtable function pointer.
        let status = unsafe { f(self.raw.domain_ctx, hours_0_to_24) };
        check_host_status("world.set_time_of_day", status)
    }

    #[allow(unsafe_code)]
    fn set_weather_override(&self, weather_id: &str) -> Result<(), SdkError> {
        let Some(f) = self.raw.set_weather_override else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexWorldV0",
                field: "set_weather_override",
            });
        };
        // SAFETY: Validated vtable function pointer and borrowed string slice.
        let status = unsafe { f(self.raw.domain_ctx, FablexStr::from_str(weather_id)) };
        check_host_status("world.set_weather_override", status)
    }

    #[allow(unsafe_code)]
    fn register_region_stream_hook(
        &self,
        priority: i32,
        cb: Box<dyn Fn(&FablexRegionStreamEvent) + Send + Sync>,
    ) -> Result<FablexCallbackHandle, SdkError> {
        let Some(f) = self.raw.register_region_stream_hook else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexWorldV0",
                field: "register_region_stream_hook",
            });
        };
        register_const_hook(
            "world.register_region_stream_hook",
            self.cleanup_sink,
            cb,
            |tramp, ud, out| {
                // SAFETY: Validated vtable function pointer and stack output handle.
                unsafe { f(self.raw.domain_ctx, priority, tramp, ud, out) }
            },
        )
    }

    #[allow(unsafe_code)]
    fn mount_audio_override(&self, cue_vpath: &str, override_vpath: &str) -> Result<(), SdkError> {
        let Some(f) = self.raw.mount_audio_override else {
            return Err(SdkError::MissingFunctionPointer {
                context: "FablexWorldV0",
                field: "mount_audio_override",
            });
        };
        // SAFETY: Validated vtable function pointer and borrowed string slices.
        let status = unsafe {
            f(
                self.raw.domain_ctx,
                FablexStr::from_str(cue_vpath),
                FablexStr::from_str(override_vpath),
            )
        };
        check_host_status("world.mount_audio_override", status)
    }
}
