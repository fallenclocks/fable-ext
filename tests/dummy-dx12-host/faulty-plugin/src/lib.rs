//! Deliberate Tier 3 SEH fault plugin fixture (`ci_faulty_native`) for crash attribution verification.

#![allow(unsafe_code)]

use core::ffi::c_void;

use fablex_abi::{
    FablexHostApi, FablexLogLevel, FablexPluginVTable, FablexStatus, FablexStr, FABLEX_ABI_MAJOR,
    FABLEX_ABI_MINOR,
};

/// Crate identifier constant.
pub const CRATE_NAME: &str = "faulty-test-plugin";

/// Workspace dependencies exposed by `faulty-test-plugin`.
pub const WORKSPACE_DEPS: &[&str] = &["fablex-abi"];

static MOD_ID_STR: &str = "ci_faulty_native";

/// Tier 3 C ABI entrypoint exported by `faulty_test_plugin.dll`.
///
/// # Safety
///
/// `out_vtable` must be a valid writable pointer to a `FablexPluginVTable`.
#[no_mangle]
pub unsafe extern "C" fn fablex_plugin_entry(
    host: *const FablexHostApi,
    out_vtable: *mut FablexPluginVTable,
) -> FablexStatus {
    if out_vtable.is_null() {
        return FablexStatus::ErrInvalidArg;
    }

    if !host.is_null() {
        // SAFETY: Validating caller-provided `FablexHostApi` header before reading callbacks.
        let h = unsafe { &*host };
        if (h.struct_size as usize) >= core::mem::size_of::<FablexHostApi>() {
            if let Some(log_fn) = h.log {
                // SAFETY: `MOD_ID_STR` and message string are static valid UTF-8.
                let _ = unsafe {
                    log_fn(
                        h.host_ctx,
                        FablexStr::from_str(MOD_ID_STR),
                        FablexLogLevel::Info,
                        FablexStr::from_str("ci_faulty_native plugin registered"),
                    )
                };
            }
        }
    }

    // SAFETY: Caller guarantees `out_vtable` is valid writable storage.
    unsafe {
        *out_vtable = FablexPluginVTable {
            struct_size: core::mem::size_of::<FablexPluginVTable>() as u32,
            abi_major: FABLEX_ABI_MAJOR,
            abi_minor: FABLEX_ABI_MINOR,
            plugin_ctx: core::ptr::null_mut(),
            mod_id: FablexStr::from_str(MOD_ID_STR),
            on_register: Some(on_register),
            on_world_pre_init: None,
            on_world_ready: None,
            on_tick: Some(on_tick),
            on_unload: Some(on_unload),
        };
    }

    FablexStatus::Ok
}

unsafe extern "C" fn on_register(
    _plugin_ctx: *mut c_void,
    _host: *const FablexHostApi,
) -> FablexStatus {
    FablexStatus::Ok
}

unsafe extern "C" fn on_tick(_plugin_ctx: *mut c_void, _dt_seconds: f32) -> FablexStatus {
    #[cfg(all(windows, target_arch = "x86_64"))]
    unsafe {
        // Trigger a genuine hardware STATUS_ACCESS_VIOLATION (0xC0000005) via inline asm
        // against unmapped bottom-64KB guard address 0x10 so Rust debug-mode null-pointer
        // precondition checks do not abort before the CPU raises the SEH fault.
        core::arch::asm!(
            "mov byte ptr [rax], 0xAA",
            in("rax") 0x10usize,
            options(nostack, preserves_flags),
        );
    }
    FablexStatus::Ok
}

unsafe extern "C" fn on_unload(_plugin_ctx: *mut c_void) -> FablexStatus {
    FablexStatus::Ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_entry_populates_ci_faulty_native_vtable() {
        let mut vt = FablexPluginVTable::empty();
        let status = unsafe { fablex_plugin_entry(core::ptr::null(), &mut vt) };
        assert_eq!(status, FablexStatus::Ok);
        assert_eq!(vt.abi_major, FABLEX_ABI_MAJOR);
        assert_eq!(vt.abi_minor, FABLEX_ABI_MINOR);
        assert_eq!(unsafe { vt.mod_id.as_str() }.unwrap(), "ci_faulty_native");
        assert!(vt.on_tick.is_some());
    }
}
