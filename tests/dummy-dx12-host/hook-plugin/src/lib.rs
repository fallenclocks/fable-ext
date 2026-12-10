//! Sample Tier 3 plugin (`ci_addr_native`): resolves `dummy.apply_damage` through the
//! host address library and halves all damage with a host-owned hook. Also the
//! reference for how a native mod uses `resolve_id` and `hook_install`.

#![allow(unsafe_code)]

use core::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};

use fablex_abi::{
    FablexHostApi, FablexLogLevel, FablexPluginVTable, FablexStatus, FablexStr, FABLEX_ABI_MAJOR,
    FABLEX_ABI_MINOR,
};
use fablex_sdk::HostApi;

/// Crate identifier constant.
pub const CRATE_NAME: &str = "addr-hook-test-plugin";

const MOD_ID: &str = "ci_addr_native";

type ApplyDamageFn = extern "C" fn(u64, u64, u64, u64) -> u64;

/// Trampoline to the game's original `dummy.apply_damage`.
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

extern "C" fn apply_damage_detour(target: u64, amount: u64, c: u64, d: u64) -> u64 {
    let original = ORIGINAL.load(Ordering::Acquire);
    if original == 0 {
        return amount;
    }
    // SAFETY: `original` is the trampoline the host returned for this exact signature.
    let original: ApplyDamageFn = unsafe { core::mem::transmute::<usize, ApplyDamageFn>(original) };
    original(target, amount / 2, c, d)
}

fn install(host: &HostApi<'_>) -> Result<(), String> {
    let target = host
        .resolve_id("dummy.apply_damage")
        .map_err(|e| format!("resolve_id failed: {e}"))?;
    let info = host.build_info_json().unwrap_or_default();
    // SAFETY: `apply_damage_detour` matches the target's signature and lives as long
    // as this DLL, which the host keeps loaded until it removes the hook.
    let (original, _handle) =
        unsafe { host.hook_install(target, apply_damage_detour as *const c_void) }
            .map_err(|e| format!("hook_install failed: {e}"))?;
    ORIGINAL.store(original as usize, Ordering::Release);
    let _ = host.log(
        FablexLogLevel::Info,
        &format!("ci_addr_native hooked dummy.apply_damage at {target:#X}; build {info}"),
    );
    Ok(())
}

unsafe extern "C" fn on_register(_ctx: *mut c_void, host: *const FablexHostApi) -> FablexStatus {
    // SAFETY: The host passes its validated, pinned `FablexHostApi`.
    let Ok(api) = (unsafe { HostApi::from_raw_for_mod(host, MOD_ID) }) else {
        return FablexStatus::ErrAbiMismatch;
    };
    match install(&api) {
        Ok(()) => FablexStatus::Ok,
        Err(why) => {
            let _ = api.log(FablexLogLevel::Error, &why);
            FablexStatus::ErrNotFound
        }
    }
}

unsafe extern "C" fn on_unload(_ctx: *mut c_void) -> FablexStatus {
    FablexStatus::Ok
}

/// Tier 3 C ABI entrypoint.
///
/// # Safety
///
/// `out_vtable` must be a valid writable pointer to a `FablexPluginVTable`.
#[no_mangle]
pub unsafe extern "C" fn fablex_plugin_entry(
    _host: *const FablexHostApi,
    out_vtable: *mut FablexPluginVTable,
) -> FablexStatus {
    if out_vtable.is_null() {
        return FablexStatus::ErrInvalidArg;
    }
    // SAFETY: Caller guarantees `out_vtable` is valid writable storage.
    unsafe {
        *out_vtable = FablexPluginVTable {
            struct_size: core::mem::size_of::<FablexPluginVTable>() as u32,
            abi_major: FABLEX_ABI_MAJOR,
            abi_minor: FABLEX_ABI_MINOR,
            plugin_ctx: core::ptr::null_mut(),
            mod_id: FablexStr::from_str(MOD_ID),
            on_register: Some(on_register),
            on_world_pre_init: None,
            on_world_ready: None,
            on_tick: None,
            on_unload: Some(on_unload),
        };
    }
    FablexStatus::Ok
}
