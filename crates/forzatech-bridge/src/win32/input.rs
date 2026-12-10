//! WndProc subclassing, RawInput filtering, and dynamically resolved XInput gating.
//!
//! `XInputGetState` is NEVER statically linked; it is resolved exclusively at runtime
//! via `GetModuleHandleW` + `GetProcAddress` across `xinput1_4.dll`, `xinput1_3.dll`,
//! and `xinput9_1_0.dll`.

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering};

use fablex_bridge_api::InputCaptureState;
use minhook::MinHook;
use windows::core::{s, w, PCWSTR};
use windows::Win32::Foundation::{HMODULE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::Input::XboxController::XINPUT_STATE;
use windows::Win32::UI::Input::{GetRawInputData, HRAWINPUT, RAWINPUT, RAWINPUTHEADER, RID_INPUT};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, SetWindowLongPtrW, GWLP_WNDPROC, WM_CHAR, WM_INPUT, WM_KEYDOWN, WM_KEYUP,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WNDPROC,
};

static CAPTURE_KEYBOARD: AtomicBool = AtomicBool::new(false);
static CAPTURE_MOUSE: AtomicBool = AtomicBool::new(false);
static CAPTURE_GAMEPAD: AtomicBool = AtomicBool::new(false);

static SUBCLASSED_HWND: AtomicIsize = AtomicIsize::new(0);
static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);
static ORIG_XINPUT_GET_STATE: AtomicUsize = AtomicUsize::new(0);

type XInputGetStateFn = unsafe extern "system" fn(u32, *mut XINPUT_STATE) -> u32;

/// Updates input-gating flags shared across `WndProc`, RawInput (`WM_INPUT`), and `XInput`.
pub(crate) fn set_capture_state(capture: InputCaptureState) {
    CAPTURE_KEYBOARD.store(capture.keyboard, Ordering::Release);
    CAPTURE_MOUSE.store(capture.mouse, Ordering::Release);
    CAPTURE_GAMEPAD.store(capture.gamepad, Ordering::Release);
}

/// Returns the active input capture state.
#[must_use]
#[allow(dead_code)]
pub(crate) fn get_capture_state() -> InputCaptureState {
    InputCaptureState {
        keyboard: CAPTURE_KEYBOARD.load(Ordering::Acquire),
        mouse: CAPTURE_MOUSE.load(Ordering::Acquire),
        gamepad: CAPTURE_GAMEPAD.load(Ordering::Acquire),
    }
}

/// Subclasses `hwnd` via `GWLP_WNDPROC` once so ImGui receives events and gated input is blocked cleanly.
pub(crate) fn attach_hwnd(hwnd: HWND) {
    if hwnd.0.is_null() {
        return;
    }
    let raw_hwnd = hwnd.0 as isize;
    if SUBCLASSED_HWND
        .compare_exchange(0, raw_hwnd, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        // SAFETY: `hwnd` is a valid swapchain target window; store original WndProc before redirecting.
        let prev = unsafe {
            SetWindowLongPtrW(hwnd, GWLP_WNDPROC, overlay_wnd_proc as *const () as isize)
        };
        if prev != 0 {
            ORIG_WNDPROC.store(prev, Ordering::Release);
        } else {
            SUBCLASSED_HWND.store(0, Ordering::Release);
        }
    }
}

/// Detaches any installed `WndProc` subclass on shutdown.
pub(crate) fn detach_hwnd() {
    let raw_hwnd = SUBCLASSED_HWND.swap(0, Ordering::AcqRel);
    let orig = ORIG_WNDPROC.swap(0, Ordering::AcqRel);
    if raw_hwnd != 0 && orig != 0 {
        let hwnd = HWND(raw_hwnd as *mut c_void);
        // SAFETY: Restoring original WndProc when shutting down cleanly.
        let _ = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, orig) };
    }
}

/// Dynamically probes loaded XInput DLLs via `GetModuleHandleW` + `GetProcAddress` and
/// hooks `XInputGetState` if present in the host process (never statically imported).
pub(crate) fn install_dynamic_xinput_hook() {
    if ORIG_XINPUT_GET_STATE.load(Ordering::Acquire) != 0 {
        return;
    }

    let candidates: [PCWSTR; 3] = [
        w!("xinput1_4.dll"),
        w!("xinput1_3.dll"),
        w!("xinput9_1_0.dll"),
    ];
    for dll_name in candidates {
        // SAFETY: Querying already-loaded XInput DLLs without forcing extra DLL loads.
        let Ok(hmod): Result<HMODULE, _> = (unsafe { GetModuleHandleW(dll_name) }) else {
            continue;
        };
        if hmod.is_invalid() {
            continue;
        }
        // SAFETY: Dynamically resolving `XInputGetState` export by name via `GetProcAddress`.
        let proc_name = s!("XInputGetState");
        let Some(target) = (unsafe { GetProcAddress(hmod, proc_name) }) else {
            continue;
        };
        let target_ptr = target as *mut c_void;
        // SAFETY: Installing MinHook detour on dynamically resolved `XInputGetState`.
        if let Ok(orig) =
            unsafe { MinHook::create_hook(target_ptr, xinput_get_state_detour as *mut c_void) }
        {
            if unsafe { MinHook::enable_hook(target_ptr) }.is_ok() {
                ORIG_XINPUT_GET_STATE.store(orig as usize, Ordering::Release);
                break;
            }
        }
    }
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let cap_kbd = CAPTURE_KEYBOARD.load(Ordering::Acquire);
    let cap_mouse = CAPTURE_MOUSE.load(Ordering::Acquire);

    if msg == WM_INPUT && (cap_kbd || cap_mouse) {
        let mut size = core::mem::size_of::<RAWINPUT>() as u32;
        let mut raw = RAWINPUT::default();
        // SAFETY: Querying RAWINPUT type to suppress mouse/keyboard RawInput packets during capture.
        let read = unsafe {
            GetRawInputData(
                HRAWINPUT(lparam.0 as *mut c_void),
                RID_INPUT,
                Some((&mut raw as *mut RAWINPUT).cast()),
                &mut size,
                core::mem::size_of::<RAWINPUTHEADER>() as u32,
            )
        };
        if read != u32::MAX {
            let rim = raw.header.dwType;
            // RIM_TYPEMOUSE == 0, RIM_TYPEKEYBOARD == 1
            if (rim == 0 && cap_mouse) || (rim == 1 && cap_kbd) {
                return LRESULT(0);
            }
        }
    }

    if cap_kbd
        && matches!(
            msg,
            WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP | WM_CHAR
        )
    {
        return LRESULT(0);
    }

    if cap_mouse
        && matches!(
            msg,
            WM_MOUSEMOVE
                | WM_LBUTTONDOWN
                | WM_LBUTTONUP
                | WM_RBUTTONDOWN
                | WM_RBUTTONUP
                | WM_MBUTTONDOWN
                | WM_MBUTTONUP
                | WM_MOUSEWHEEL
        )
    {
        return LRESULT(0);
    }

    let orig = ORIG_WNDPROC.load(Ordering::Acquire);
    if orig != 0 {
        // SAFETY: Transmuting saved original `WNDPROC` back for pass-through forwarding.
        let orig_proc = unsafe { core::mem::transmute::<isize, WNDPROC>(orig) };
        return unsafe { CallWindowProcW(orig_proc, hwnd, msg, wparam, lparam) };
    }
    LRESULT(0)
}

unsafe extern "system" fn xinput_get_state_detour(
    user_index: u32,
    state: *mut XINPUT_STATE,
) -> u32 {
    if CAPTURE_GAMEPAD.load(Ordering::Acquire) {
        if !state.is_null() {
            // SAFETY: Zeroing caller-owned `XINPUT_STATE` buffer cleanly when gamepad is captured.
            unsafe { core::ptr::write_bytes(state, 0, 1) };
        }
        return 0; // ERROR_SUCCESS with neutral zeroed gamepad state
    }

    let orig = ORIG_XINPUT_GET_STATE.load(Ordering::Acquire);
    if orig != 0 {
        // SAFETY: Forwarding to the original dynamically resolved XInput implementation.
        let func = unsafe { core::mem::transmute::<usize, XInputGetStateFn>(orig) };
        return unsafe { func(user_index, state) };
    }
    0
}
