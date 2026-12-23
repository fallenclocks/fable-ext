//! Host functions for keyboard and mouse (`input_state`, `input_events`, `input_capture`),
//! appended to [`FablexHostApi`](fablex_abi::FablexHostApi). The rules live in
//! [`PluginInput`](fablex_bridge_api::PluginInput), inside the overlay registry that also knows
//! which windows are open.

#![allow(unsafe_code)]

use std::ffi::c_void;

use fablex_abi::{
    FablexInputEvent, FablexInputState, FablexStatus, FablexStr, FABLEX_INPUT_KEYBOARD,
    FABLEX_INPUT_MOUSE,
};
use fablex_bridge_api::CaptureError;

use crate::native_loader::{catch_host_status, NativeHostContext};

/// Checks the thread and the mod ID, then runs `f`.
///
/// # Safety
/// `host_ctx` must be null or the pointer from the host table; `mod_id` must be readable.
unsafe fn with_mod(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    f: impl FnOnce(&NativeHostContext, &str) -> FablexStatus,
) -> FablexStatus {
    catch_host_status(|| {
        if host_ctx.is_null() {
            return FablexStatus::ErrInvalidArg;
        }
        // SAFETY: `host_ctx` points to the boxed `NativeHostContext` owned by the plugin manager.
        let ctx = unsafe { &*host_ctx.cast::<NativeHostContext>() };
        if let Err(st) = ctx.interop_state.check_frame_thread() {
            return st;
        }
        // SAFETY: the caller passes a readable string.
        match unsafe { mod_id.as_str() } {
            Ok(id) if !id.is_empty() => f(ctx, id),
            _ => FablexStatus::ErrInvalidArg,
        }
    })
}

pub(crate) unsafe extern "C" fn host_input_state(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    out_state: *mut FablexInputState,
) -> FablexStatus {
    // SAFETY: arguments come from the plugin under the ABI's rules.
    unsafe {
        with_mod(host_ctx, mod_id, |ctx, id| {
            if out_state.is_null() || !out_state.is_aligned() {
                return FablexStatus::ErrInvalidArg;
            }
            let own = core::mem::size_of::<FablexInputState>();
            // Only the size is read before it is known how much the plugin has room for.
            let room = core::ptr::addr_of!((*out_state).struct_size).read() as usize;
            if room < own {
                return FablexStatus::ErrInvalidArg;
            }
            let Some(mut state) = ctx.overlay.plugin_input().state(id) else {
                return FablexStatus::ErrDomainUnavailable;
            };
            let captured = ctx.overlay.effective_capture();
            state.struct_size = own as u32;
            state.captured = if captured.keyboard {
                FABLEX_INPUT_KEYBOARD
            } else {
                0
            } | if captured.mouse {
                FABLEX_INPUT_MOUSE
            } else {
                0
            };
            out_state.write(state);
            FablexStatus::Ok
        })
    }
}

pub(crate) unsafe extern "C" fn host_input_events(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    out_events: *mut FablexInputEvent,
    cap: usize,
    out_count: *mut usize,
) -> FablexStatus {
    // SAFETY: arguments come from the plugin under the ABI's rules.
    unsafe {
        with_mod(host_ctx, mod_id, |ctx, id| {
            if out_count.is_null() || (out_events.is_null() && cap > 0) {
                return FablexStatus::ErrInvalidArg;
            }
            ctx.overlay
                .plugin_input()
                .with_events(id, |events| {
                    out_count.write(events.len());
                    if events.len() > cap {
                        return FablexStatus::ErrBufferTooSmall;
                    }
                    if !events.is_empty() {
                        core::ptr::copy_nonoverlapping(events.as_ptr(), out_events, events.len());
                    }
                    FablexStatus::Ok
                })
                .unwrap_or(FablexStatus::ErrDomainUnavailable)
        })
    }
}

pub(crate) unsafe extern "C" fn host_input_capture(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    devices: u32,
) -> FablexStatus {
    // SAFETY: arguments come from the plugin under the ABI's rules.
    unsafe {
        with_mod(host_ctx, mod_id, |ctx, id| {
            match ctx.overlay.plugin_input().set_capture(id, devices) {
                Ok(()) => FablexStatus::Ok,
                Err(CaptureError::UnknownBits) => FablexStatus::ErrInvalidArg,
                Err(CaptureError::Unavailable) => FablexStatus::ErrDomainUnavailable,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use fablex_abi::{FablexHostApi, FablexPluginVTable};
    use fablex_bridge_api::{InputCaptureState, InputSignal, LeaseService, OverlayUiRegistry};
    use fablex_script::{EventBus, InteropRegistry, SupervisorPolicy};
    use fablex_sdk::{
        vk, CoSaveStore, HostApi, InputDevices, InputEvent, Modifiers, MouseButton, SdkError,
    };

    use super::*;
    use crate::native_loader::NativePluginManager;

    fn manager() -> (NativePluginManager, Arc<OverlayUiRegistry>) {
        let overlay = Arc::new(OverlayUiRegistry::default());
        let mgr = NativePluginManager::new(NativeHostContext {
            event_bus: Arc::new(EventBus::new()),
            cosave: Arc::new(Mutex::new(CoSaveStore::new())),
            merged_configs: Arc::new(Mutex::new(Default::default())),
            domain_available: [false; 6],
            interop: Arc::new(InteropRegistry::new()),
            leases: Arc::new(LeaseService::new()),
            morphs: crate::native_morphs::test_morph_host(),
            pipelines: Arc::new(fablex_scene::PipelineRegistry::new()),
            overlay: Arc::clone(&overlay),
            interop_state: crate::native_interop::NativeInteropState::default(),
            pipeline_state: crate::native_pipelines::NativePipelineState::default(),
            actuator: None,
        });
        (mgr, overlay)
    }

    fn host(mgr: &NativePluginManager) -> HostApi<'_> {
        // SAFETY: the manager owns the table for as long as it is borrowed here.
        unsafe { HostApi::from_raw_for_mod(mgr.host_api_for_tests(), "editor") }.unwrap()
    }

    #[test]
    fn a_plugin_reads_and_captures_input_through_the_sdk() {
        let (mgr, overlay) = manager();
        let host = host(&mgr);
        let input = overlay.plugin_input();
        assert_eq!(host.input().unwrap(), None, "no game window yet");
        assert!(!host.capture_input(InputDevices::MOUSE).unwrap());
        host.release_input().unwrap();

        input.set_available(true);
        input.set_client_size(1920, 1080);
        assert!(host.input().unwrap().unwrap().events().is_empty());
        assert!(host.capture_input(InputDevices::all()).unwrap());
        input.push(InputSignal::CursorAt([10.0, 20.0]));
        for (vk, down) in [
            (vk::CONTROL, true),
            (b'Z'.into(), true),
            (b'Z'.into(), false),
        ] {
            input.push(InputSignal::Key { vk, down });
        }
        input.push(InputSignal::Button {
            button: 1,
            down: true,
        });
        // More changes than the SDK's first buffer holds.
        for _ in 0..40 {
            input.push(InputSignal::Wheel([0.0, 1.0]));
        }
        overlay.begin_input_frame();

        let f = host.input().unwrap().unwrap();
        assert_eq!(f.events().len(), 44);
        assert!(f.key_pressed_with(b'Z'.into(), Modifiers::CTRL));
        assert!(f.key_released(b'Z'.into()) && !f.key_down(b'Z'.into()));
        assert!(f.key_down(vk::CONTROL) && !f.key_pressed(vk::ESCAPE));
        assert!(f.button_pressed(MouseButton::Right) && f.button_down(MouseButton::Right));
        assert_eq!(f.wheel(), [0.0, 40.0]);
        assert_eq!(f.mouse_position(), [10.0, 20.0]);
        assert_eq!(f.client_size(), [1920, 1080]);
        assert_eq!(f.captured(), InputDevices::KEYBOARD | InputDevices::MOUSE);
        assert!(f.blocked().is_empty());
        assert!(matches!(
            f.events()[3],
            InputEvent::Button {
                position: [10.0, 20.0],
                ..
            }
        ));
        assert_eq!(host.input().unwrap().unwrap(), f, "same all frame");

        // `all()` is the devices only; the cursor options must be named.
        assert!(overlay.wants_cursor() && !overlay.holds_cursor());
        let look = InputDevices::all() | InputDevices::HIDE_CURSOR | InputDevices::HOLD_CURSOR;
        assert!(host.capture_input(look).unwrap());
        assert!(!overlay.wants_cursor() && overlay.holds_cursor());

        host.release_input().unwrap();
        assert_eq!(overlay.effective_capture(), InputCaptureState::default());
    }

    #[test]
    fn bad_arguments_and_other_threads_are_refused() {
        let (mgr, overlay) = manager();
        overlay.plugin_input().set_available(true);
        let api: FablexHostApi = *mgr.host_api_for_tests();
        let id = FablexStr::from_str("editor");
        let (state, events, capture) = (
            api.input_state.unwrap(),
            api.input_events.unwrap(),
            api.input_capture.unwrap(),
        );
        let mut s = FablexInputState::empty();
        s.struct_size = 8;
        let mut n = 0usize;
        // SAFETY: pointers are null (which must be refused) or valid for the call.
        unsafe {
            let bad = FablexStatus::ErrInvalidArg;
            assert_eq!(state(api.host_ctx, id, &mut s), bad);
            assert_eq!(state(api.host_ctx, id, std::ptr::null_mut()), bad);
            assert_eq!(
                events(api.host_ctx, id, std::ptr::null_mut(), 4, &mut n),
                bad
            );
            assert_eq!(
                events(api.host_ctx, id, std::ptr::null_mut(), 0, &mut n),
                FablexStatus::Ok
            );
            assert_eq!(capture(api.host_ctx, id, 1 << 5), bad);
            assert_eq!(capture(api.host_ctx, FablexStr::empty(), 1), bad);
        }
        let kept = host(&mgr).keep().unwrap();
        std::thread::spawn(move || {
            assert!(matches!(
                kept.api().unwrap().capture_input(InputDevices::MOUSE),
                Err(SdkError::HostStatus {
                    status: FablexStatus::ErrConflict,
                    ..
                })
            ));
        })
        .join()
        .unwrap();
    }

    unsafe extern "C" fn failing_tick(_: *mut c_void, _: f32) -> FablexStatus {
        FablexStatus::ErrInternal
    }

    #[test]
    fn a_failing_or_unloaded_plugin_gives_the_input_back() {
        let (mut mgr, overlay) = manager();
        overlay.plugin_input().set_available(true);
        overlay.begin_input_frame();
        host(&mgr).capture_input(InputDevices::MOUSE).unwrap();
        assert!(overlay.effective_capture().mouse);
        mgr.release_leases_for_tests("editor");
        assert!(!overlay.effective_capture().mouse);

        host(&mgr).capture_input(InputDevices::KEYBOARD).unwrap();
        mgr.set_supervisor_policy(SupervisorPolicy {
            strikes_to_suspend: 1,
            ..SupervisorPolicy::default()
        });
        let mut vt = FablexPluginVTable::uninitialized_header();
        vt.on_tick = Some(failing_tick);
        mgr.register_in_memory_plugin_for_tests("editor", vt);
        mgr.tick_all_at_frame(1, 0.016);
        assert!(!overlay.effective_capture().keyboard, "suspended");
    }
}
