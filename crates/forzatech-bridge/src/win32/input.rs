//! Game-window input for the overlay: toggle keys, ImGui input forwarding, and keeping
//! input away from the game while an overlay window has it.
//!
//! * `WndProc` subclass: toggle keys go to [`OverlayUiRegistry::handle_key`]; while a
//!   window captures input, keyboard and mouse messages feed ImGui (through
//!   [`crate::overlay_imgui::push_input`]) instead of the game.
//! * Raw input: games that read `WM_INPUT` / `GetRawInputBuffer` get neutral packets while
//!   captured (movement zeroed, presses turned into releases), so nothing leaks and no key
//!   is left held. Raw-only keyboards (`RIDEV_NOLEGACY`) are switched back to legacy
//!   messages while captured so typing works, then restored.
//! * Cursor: `ClipCursor`, `SetCursorPos` and `GetCursorPos` are held while the mouse is
//!   captured, so the camera does not spin and the cursor can leave the screen centre.
//! * Native plugins: everything is also handed to
//!   [`PluginInput`](fablex_bridge_api::PluginInput), captured or not, except keys that a
//!   window's toggle key used. Plugins can capture the keyboard and the mouse on their own.
//! * Key and button releases always reach the game, so opening a window while holding a
//!   key never leaves it stuck.
//! * Safety: capture is only ever active while the overlay is enabled and actually
//!   drawing an open window; if frames stop arriving for 3 seconds the windows are
//!   closed and the game gets its input back.
//!
//! `XInputGetState` is NEVER statically linked; it is resolved exclusively at runtime
//! via `GetModuleHandleW` + `GetProcAddress` across `xinput1_4.dll`, `xinput1_3.dll`,
//! and `xinput9_1_0.dll`.

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicIsize, AtomicU16, AtomicU64, AtomicUsize, Ordering,
};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Instant;

use fablex_bridge_api::Modifiers;
use fablex_bridge_api::{InputCaptureState, InputSignal, OverlayUiRegistry};
use minhook::MinHook;
use windows::core::{s, w, BOOL, PCSTR, PCWSTR};
use windows::Win32::Foundation::{HMODULE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetKeyState};
use windows::Win32::UI::Input::XboxController::XINPUT_STATE;
use windows::Win32::UI::Input::{
    GetRegisteredRawInputDevices, RegisterRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE,
    RAWINPUTDEVICE_FLAGS, RAWINPUTHEADER, RID_INPUT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, GetClientRect, GetForegroundWindow, GetSystemMetrics, PostMessageW,
    SetWindowLongPtrW, GWLP_WNDPROC, SM_SWAPBUTTON, WM_ACTIVATEAPP, WM_CHAR, WM_DEADCHAR, WM_INPUT,
    WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDBLCLK, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_NULL, WM_RBUTTONDBLCLK, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSCHAR, WM_SYSDEADCHAR,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WM_XBUTTONDBLCLK, WM_XBUTTONDOWN, WM_XBUTTONUP, WNDPROC,
};

use crate::overlay_imgui::{clear_input, push_input, InputEvent};

/// Capture flags the detours read (kept in step with the registry by [`sync_capture`]).
static CAPTURE_KEYBOARD: AtomicBool = AtomicBool::new(false);
static CAPTURE_MOUSE: AtomicBool = AtomicBool::new(false);
static CAPTURE_GAMEPAD: AtomicBool = AtomicBool::new(false);

static SUBCLASSED_HWND: AtomicIsize = AtomicIsize::new(0);
static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);
static ORIG_XINPUT_GET_STATE: AtomicUsize = AtomicUsize::new(0);
static ORIG_GET_RAW_INPUT_DATA: AtomicUsize = AtomicUsize::new(0);
static ORIG_GET_RAW_INPUT_BUFFER: AtomicUsize = AtomicUsize::new(0);
static ORIG_GET_ASYNC_KEY_STATE: AtomicUsize = AtomicUsize::new(0);
static ORIG_CLIP_CURSOR: AtomicUsize = AtomicUsize::new(0);
static ORIG_SET_CURSOR_POS: AtomicUsize = AtomicUsize::new(0);
static ORIG_GET_CURSOR_POS: AtomicUsize = AtomicUsize::new(0);

/// The registry whose windows and toggle keys the input layer serves.
static UI_REGISTRY: OnceLock<Mutex<Weak<OverlayUiRegistry>>> = OnceLock::new();

/// Swallow the `WM_CHAR` that follows a toggle key (the `` ` `` of the console key).
static SWALLOW_NEXT_CHAR: AtomicBool = AtomicBool::new(false);
/// Pending UTF-16 high surrogate from `WM_CHAR`.
static PENDING_HIGH_SURROGATE: AtomicU16 = AtomicU16::new(0);
/// Legacy `WM_KEYDOWN` messages have been seen (the game does not use `RIDEV_NOLEGACY`).
static LEGACY_KEYS_SEEN: AtomicBool = AtomicBool::new(false);
/// Key toggled from a raw-input packet, and when (for dedup with the legacy message).
static RAW_TOGGLED_VK: AtomicU16 = AtomicU16::new(0);
static RAW_TOGGLED_AT_MS: AtomicU64 = AtomicU64::new(0);

/// Capture state last applied on the window thread (raw-input registration, cursor).
static APPLIED_KEYBOARD: AtomicBool = AtomicBool::new(false);
static APPLIED_MOUSE: AtomicBool = AtomicBool::new(false);
static FROZEN_CURSOR_X: AtomicI32 = AtomicI32::new(0);
static FROZEN_CURSOR_Y: AtomicI32 = AtomicI32::new(0);
/// Where a native plugin keeps the cursor, while it does.
static CURSOR_HOLD: Mutex<Option<CursorHold>> = Mutex::new(None);
/// [`publish_capture`] last asked for a held cursor.
static HOLD_WANTED: AtomicBool = AtomicBool::new(false);
/// Raw-input registrations changed while captured, restored afterwards.
static SAVED_RAW_DEVICES: Mutex<Vec<RawDeviceReg>> = Mutex::new(Vec::new());
/// Last `ClipCursor` rectangle the game asked for while captured (re-applied on release).
static PENDING_CLIP: Mutex<Option<(i32, i32, i32, i32)>> = Mutex::new(None);

/// Watchdog: last time an open window was actually drawn, and last open/close change.
static LAST_WINDOW_FRAME_MS: AtomicU64 = AtomicU64::new(0);
static LAST_WINDOW_GEN: AtomicU64 = AtomicU64::new(0);
static LAST_WINDOW_GEN_MS: AtomicU64 = AtomicU64::new(0);
static WINDOW_FRAMES_DRAWN: AtomicU64 = AtomicU64::new(0);
/// Key presses and mouse input that the game could see, in messages or raw packets.
static KEYS_TO_GAME: AtomicU64 = AtomicU64::new(0);
static MOUSE_TO_GAME: AtomicU64 = AtomicU64::new(0);
/// Close every window when none has been drawn for this long.
const WATCHDOG_MS: u64 = 3000;

#[derive(Clone, Copy)]
struct RawDeviceReg {
    usage_page: u16,
    usage: u16,
    flags: u32,
    target: isize,
}

/// The cursor stands at `at` as far as mods see. The system's cursor stands at `base`, and goes
/// back there after each movement.
#[derive(Clone, Copy)]
struct CursorHold {
    at: POINT,
    base: POINT,
}

const RIDEV_NOLEGACY: u32 = 0x0000_0030;
const RIDEV_CAPTUREMOUSE: u32 = 0x0000_0200;
const RI_KEY_BREAK: u16 = 0x0001;
const RI_KEY_E0: u16 = 0x0002;
const RIM_TYPEMOUSE: u32 = 0;
const RIM_TYPEKEYBOARD: u32 = 1;
/// `RI_MOUSE_*_BUTTON_UP` flags (left, right, middle, 4, 5).
const RI_MOUSE_BUTTON_UPS: u16 = 0x0002 | 0x0008 | 0x0020 | 0x0080 | 0x0200;
const MOUSE_MOVE_ABSOLUTE: u16 = 0x0001;
const RI_MOUSE_WHEEL: u16 = 0x0400;
const RI_MOUSE_HWHEEL: u16 = 0x0800;

type XInputGetStateFn = unsafe extern "system" fn(u32, *mut XINPUT_STATE) -> u32;
type GetRawInputDataFn =
    unsafe extern "system" fn(HRAWINPUT, u32, *mut c_void, *mut u32, u32) -> u32;
type GetRawInputBufferFn = unsafe extern "system" fn(*mut RAWINPUT, *mut u32, u32) -> u32;
type GetAsyncKeyStateFn = unsafe extern "system" fn(i32) -> i16;
type ClipCursorFn = unsafe extern "system" fn(*const RECT) -> BOOL;
type SetCursorPosFn = unsafe extern "system" fn(i32, i32) -> BOOL;
type GetCursorPosFn = unsafe extern "system" fn(*mut POINT) -> BOOL;

fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// Points the input layer at the registry that owns windows and toggle keys.
pub(crate) fn set_ui_registry(registry: &Arc<OverlayUiRegistry>) {
    let slot = UI_REGISTRY.get_or_init(|| Mutex::new(Weak::new()));
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(registry);
}

fn registry() -> Option<Arc<OverlayUiRegistry>> {
    UI_REGISTRY
        .get()?
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .upgrade()
}

/// Hands one piece of input to native plugins.
fn feed_plugins(signal: InputSignal) {
    if let Some(reg) = registry() {
        reg.plugin_input().push(signal);
    }
}

/// Tells native plugins whether there is input to read. It needs the overlay to be on, because
/// that is what keeps a capture from outliving the frames.
pub(crate) fn set_plugins_can_read(overlay_on: bool) {
    if let Some(reg) = registry() {
        reg.plugin_input()
            .set_available(overlay_on && SUBCLASSED_HWND.load(Ordering::Acquire) != 0);
    }
}

/// `true` once a mod reads input, so raw packets are worth looking at.
fn plugins_read_input() -> bool {
    registry().is_some_and(|reg| reg.plugin_input().has_readers())
}

/// Capture as the render thread sees it. A native plugin can start or stop a capture between
/// two window messages, so remember the cursor before the game's cursor calls are held, and
/// wake the window thread to do its part ([`sync_capture`]) now.
pub(crate) fn publish_capture(capture: InputCaptureState) {
    let before = get_capture_state();
    if capture.mouse && !before.mouse {
        freeze_cursor();
    }
    set_capture_state(capture);
    let hold = registry().is_some_and(|reg| reg.holds_cursor());
    let hold_changed = HOLD_WANTED.swap(hold, Ordering::AcqRel) != hold;
    if hold_changed || (capture.keyboard, capture.mouse) != (before.keyboard, before.mouse) {
        let raw_hwnd = SUBCLASSED_HWND.load(Ordering::Acquire);
        if raw_hwnd != 0 {
            // SAFETY: An empty message to the subclassed game window.
            let _ = unsafe {
                PostMessageW(
                    Some(HWND(raw_hwnd as *mut c_void)),
                    WM_NULL,
                    WPARAM(0),
                    LPARAM(0),
                )
            };
        }
    }
}

/// Stores the position the game's `GetCursorPos` answers while the mouse is captured.
fn freeze_cursor() -> Option<POINT> {
    let mut p = POINT::default();
    if !original_get_cursor_pos(&mut p) {
        return None;
    }
    FROZEN_CURSOR_X.store(p.x, Ordering::Release);
    FROZEN_CURSOR_Y.store(p.y, Ordering::Release);
    Some(p)
}

/// `screen` in client pixels of the game window.
fn to_client(mut screen: POINT) -> Option<[f32; 2]> {
    let raw_hwnd = SUBCLASSED_HWND.load(Ordering::Acquire);
    // SAFETY: Converting a screen point for the subclassed game window.
    (raw_hwnd != 0
        && unsafe { ScreenToClient(HWND(raw_hwnd as *mut c_void), &mut screen) }.as_bool())
    .then_some([screen.x as f32, screen.y as f32])
}

/// Updates input-gating flags shared across `WndProc`, RawInput (`WM_INPUT`), and `XInput`.
pub(crate) fn set_capture_state(capture: InputCaptureState) {
    CAPTURE_KEYBOARD.store(capture.keyboard, Ordering::Release);
    CAPTURE_MOUSE.store(capture.mouse, Ordering::Release);
    CAPTURE_GAMEPAD.store(capture.gamepad, Ordering::Release);
}

/// Returns the active input capture state.
#[must_use]
pub(crate) fn get_capture_state() -> InputCaptureState {
    InputCaptureState {
        keyboard: CAPTURE_KEYBOARD.load(Ordering::Acquire),
        mouse: CAPTURE_MOUSE.load(Ordering::Acquire),
        gamepad: CAPTURE_GAMEPAD.load(Ordering::Acquire),
    }
}

/// The renderer drew at least one open window this frame (feeds the watchdog).
pub(crate) fn note_windows_drawn() {
    LAST_WINDOW_FRAME_MS.store(now_ms(), Ordering::Release);
    WINDOW_FRAMES_DRAWN.fetch_add(1, Ordering::AcqRel);
}

/// Releases capture at once (overlay turned off or gave up): closes windows, clears flags.
pub(crate) fn release_capture_now() {
    if let Some(reg) = registry() {
        reg.close_all_windows();
        reg.plugin_input().set_available(false);
    }
    publish_capture(InputCaptureState::default());
    clear_input();
}

/// Recomputes capture from the registry (plus the watchdog) and stores the flags.
fn current_capture() -> InputCaptureState {
    let Some(reg) = registry() else {
        return InputCaptureState::default();
    };
    if !super::dx12_overlay::is_overlay_enabled() {
        return InputCaptureState::default();
    }
    let now = now_ms();
    let gen = reg.window_generation();
    if LAST_WINDOW_GEN.swap(gen, Ordering::AcqRel) != gen {
        LAST_WINDOW_GEN_MS.store(now, Ordering::Release);
    }
    if reg.any_window_open() {
        let last_draw = LAST_WINDOW_FRAME_MS.load(Ordering::Acquire);
        let last_change = LAST_WINDOW_GEN_MS.load(Ordering::Acquire);
        if now.saturating_sub(last_draw.max(last_change)) > WATCHDOG_MS {
            // Open but not drawn for 3 s: never keep the game's input behind an invisible window.
            reg.close_all_windows();
        }
    }
    reg.effective_capture()
}

/// Window-thread side of capture changes: raw-input legacy messages, cursor, ImGui reset.
fn sync_capture() -> InputCaptureState {
    let cap = current_capture();
    set_capture_state(cap);
    // Windows take both devices together, but a native plugin may hold only one of them.
    let had_keyboard = APPLIED_KEYBOARD.swap(cap.keyboard, Ordering::AcqRel);
    let had_mouse = APPLIED_MOUSE.swap(cap.mouse, Ordering::AcqRel);
    let want = cap.keyboard || cap.mouse;
    let had = had_keyboard || had_mouse;
    if want && !had {
        clear_input();
        enable_legacy_messages();
    }
    if cap.mouse && !had_mouse {
        on_mouse_capture_begin();
    }
    sync_cursor_hold(cap.mouse && registry().is_some_and(|reg| reg.holds_cursor()));
    if (had_keyboard && !cap.keyboard) || (had_mouse && !cap.mouse) {
        push_input(InputEvent::ReleaseAll);
        PENDING_HIGH_SURROGATE.store(0, Ordering::Release);
    }
    if had_mouse && !cap.mouse {
        on_mouse_capture_end();
    }
    if !want && had {
        restore_raw_devices();
    }
    cap
}

fn on_mouse_capture_begin() {
    // Seed the cursor where the OS cursor is, so it shows before the mouse moves.
    if let Some(at) = freeze_cursor().and_then(to_client) {
        push_input(InputEvent::MousePos(at));
        feed_plugins(InputSignal::CursorAt(at));
    }
    clip_cursor(None);
}

fn on_mouse_capture_end() {
    let pending = PENDING_CLIP
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some((left, top, right, bottom)) = pending {
        clip_cursor(Some(&RECT {
            left,
            top,
            right,
            bottom,
        }));
    }
}

fn cursor_hold() -> Option<CursorHold> {
    *CURSOR_HOLD.lock().unwrap_or_else(|e| e.into_inner())
}

/// Starts or ends holding the cursor. Only while the game has the focus: the cursor is the
/// player's again as soon as they switch to another program.
fn sync_cursor_hold(want: bool) {
    let raw_hwnd = SUBCLASSED_HWND.load(Ordering::Acquire);
    // SAFETY: Reads which window has the focus.
    let focused = raw_hwnd != 0 && unsafe { GetForegroundWindow() }.0 as isize == raw_hwnd;
    match (want && focused, cursor_hold()) {
        (true, None) => begin_cursor_hold(),
        (false, Some(_)) => end_cursor_hold(focused),
        _ => {}
    }
}

fn begin_cursor_hold() {
    let mut p = POINT::default();
    let Some(area) = client_area().filter(|_| original_get_cursor_pos(&mut p)) else {
        return;
    };
    let at = POINT {
        x: p.x.clamp(area.left, area.right - 1),
        y: p.y.clamp(area.top, area.bottom - 1),
    };
    let raw = registry().is_some_and(|reg| reg.plugin_input().has_raw_motion());
    let (base, clip) = if raw {
        // Movement comes as raw input, so the cursor can be nailed down.
        let pixel = RECT {
            left: at.x,
            top: at.y,
            right: at.x + 1,
            bottom: at.y + 1,
        };
        (at, pixel)
    } else {
        // Movement is how far the cursor gets, so give it the most room.
        let middle = POINT {
            x: (area.left + area.right) / 2,
            y: (area.top + area.bottom) / 2,
        };
        (middle, area)
    };
    *CURSOR_HOLD.lock().unwrap_or_else(|e| e.into_inner()) = Some(CursorHold { at, base });
    if let Some(at) = to_client(at) {
        push_input(InputEvent::MousePos(at));
        feed_plugins(InputSignal::CursorAt(at));
    }
    clip_cursor(Some(&clip));
    original_set_cursor_pos(base);
}

/// `put_back`: move the system's cursor to where mods saw it.
fn end_cursor_hold(put_back: bool) {
    let hold = CURSOR_HOLD.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(hold) = hold {
        clip_cursor(None);
        if put_back {
            original_set_cursor_pos(hold.at);
        }
    }
}

/// Client area of the game window in screen pixels.
fn client_area() -> Option<RECT> {
    let hwnd = HWND(SUBCLASSED_HWND.load(Ordering::Acquire) as *mut c_void);
    if hwnd.is_invalid() {
        return None;
    }
    let mut size = RECT::default();
    let mut origin = POINT::default();
    // SAFETY: Reads the position and size of the subclassed game window.
    let known = unsafe {
        GetClientRect(hwnd, &mut size).is_ok() && ClientToScreen(hwnd, &mut origin).as_bool()
    };
    (known && size.right > 0 && size.bottom > 0).then_some(RECT {
        left: origin.x,
        top: origin.y,
        right: origin.x + size.right,
        bottom: origin.y + size.bottom,
    })
}

/// Handles the cursor position of a mouse message. Returns the position for FableExt's windows,
/// or `None` while the cursor is held. `was_held`: it was when the message arrived, so the
/// position in it is out of date.
fn track_cursor(lparam: LPARAM, was_held: bool) -> Option<[f32; 2]> {
    let hold = cursor_hold();
    let mut at = lparam_point(lparam);
    if was_held || hold.is_some() {
        let mut p = POINT::default();
        if !original_get_cursor_pos(&mut p) {
            return None;
        }
        if let Some(CursorHold { base, .. }) = hold {
            if p != base {
                feed_plugins(InputSignal::CursorPushed([
                    (p.x - base.x) as f32,
                    (p.y - base.y) as f32,
                ]));
                original_set_cursor_pos(base);
            }
            return None;
        }
        at = to_client(p)?;
    }
    feed_plugins(InputSignal::CursorAt(at));
    Some(at)
}

/// Lets go of held mouse buttons that are not in `down` (bit `n`: button `n`).
fn release_buttons_except(down: u32) {
    let Some(reg) = registry() else {
        return;
    };
    let gone = reg.plugin_input().release_buttons_except(down);
    if gone != 0 && get_capture_state().mouse {
        for button in (0..5u8).filter(|b| gone >> b & 1 == 1) {
            push_input(InputEvent::MouseButton(button, false));
        }
    }
}

/// Windows sends the release of a mouse button to the window under the cursor. So while the
/// cursor is outside the game, ask the system whether a held button is still down. Called once
/// per frame. (Inside, messages tell; asking there could cost the game a click it polls for.)
pub(crate) fn release_buttons_let_go_outside() {
    if !registry().is_some_and(|reg| reg.plugin_input().any_button_held()) {
        return;
    }
    let mut p = POINT::default();
    let Some(area) = client_area().filter(|_| original_get_cursor_pos(&mut p)) else {
        return;
    };
    let inside = (area.left..area.right).contains(&p.x) && (area.top..area.bottom).contains(&p.y);
    if !inside {
        release_buttons_except(buttons_really_down());
    }
}

/// Mouse buttons that are down now, wherever the cursor is.
fn buttons_really_down() -> u32 {
    [0x01, 0x02, 0x04, 0x05, 0x06]
        .into_iter()
        .zip(0u8..)
        .filter(|(vk, _)| original_get_async_key_state(*vk) < 0)
        .fold(0, |bits, (_, button)| bits | 1 << logical_button(button))
}

/// The system's key state and raw input name the physical button; window messages name the one
/// that counts when the player has swapped left and right.
fn logical_button(physical: u8) -> u8 {
    // SAFETY: Reads one system setting.
    if physical < 2 && unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0 {
        1 - physical
    } else {
        physical
    }
}

/// Buttons that a mouse message's `wParam` says are down.
fn buttons_in_message(wparam: WPARAM) -> u32 {
    let w = wparam.0 as u32;
    // MK_LBUTTON, MK_RBUTTON, MK_MBUTTON, MK_XBUTTON1, MK_XBUTTON2.
    w & 0b11 | (w >> 4 & 1) << 2 | (w >> 5 & 0b11) << 3
}

/// Raw-only keyboards/mice (`RIDEV_NOLEGACY`) send no `WM_CHAR` or `WM_MOUSEMOVE`; turn
/// legacy messages back on for the time a window has input.
fn enable_legacy_messages() {
    let size = core::mem::size_of::<RAWINPUTDEVICE>() as u32;
    let list = registered_raw_devices();
    let mut saved = SAVED_RAW_DEVICES.lock().unwrap_or_else(|e| e.into_inner());
    for dev in &list {
        let is_kbd_or_mouse = dev.usUsagePage == 1 && (dev.usUsage == 2 || dev.usUsage == 6);
        if !is_kbd_or_mouse || dev.dwFlags.0 & RIDEV_NOLEGACY != RIDEV_NOLEGACY {
            continue;
        }
        let mut changed = *dev;
        let mut flags = dev.dwFlags.0 & !RIDEV_NOLEGACY;
        if dev.usUsage == 2 {
            flags &= !RIDEV_CAPTUREMOUSE; // only valid with NOLEGACY
        }
        changed.dwFlags = RAWINPUTDEVICE_FLAGS(flags);
        // SAFETY: Re-registering one device page with legacy messages on.
        if unsafe { RegisterRawInputDevices(&[changed], size) }.is_ok() {
            saved.push(RawDeviceReg {
                usage_page: dev.usUsagePage,
                usage: dev.usUsage,
                flags: dev.dwFlags.0,
                target: dev.hwndTarget.0 as isize,
            });
        }
    }
}

/// The game's raw input registrations.
fn registered_raw_devices() -> Vec<RAWINPUTDEVICE> {
    let mut count = 0u32;
    let size = core::mem::size_of::<RAWINPUTDEVICE>() as u32;
    // SAFETY: Size query for the registered raw input device list.
    let _ = unsafe { GetRegisteredRawInputDevices(None, &mut count, size) };
    if count == 0 || count > 64 {
        return Vec::new();
    }
    let mut list = vec![RAWINPUTDEVICE::default(); count as usize];
    // SAFETY: `list` holds `count` entries.
    let got = unsafe { GetRegisteredRawInputDevices(Some(list.as_mut_ptr()), &mut count, size) };
    list.truncate(if got == u32::MAX { 0 } else { got as usize });
    list
}

/// The mouse sends no window messages now, only raw packets.
fn mouse_is_raw_only() -> bool {
    registered_raw_devices().iter().any(|d| {
        d.usUsagePage == 1 && d.usUsage == 2 && d.dwFlags.0 & RIDEV_NOLEGACY == RIDEV_NOLEGACY
    })
}

/// A raw-only keyboard sends legacy messages for now because of [`enable_legacy_messages`].
fn legacy_keyboard_forced() -> bool {
    SAVED_RAW_DEVICES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|d| d.usage == 6)
}

/// Key presses reach us only as raw packets.
fn keys_are_raw_only() -> bool {
    !LEGACY_KEYS_SEEN.load(Ordering::Acquire) && !legacy_keyboard_forced()
}

fn restore_raw_devices() {
    let size = core::mem::size_of::<RAWINPUTDEVICE>() as u32;
    let saved: Vec<RawDeviceReg> =
        std::mem::take(&mut *SAVED_RAW_DEVICES.lock().unwrap_or_else(|e| e.into_inner()));
    for reg in saved {
        let dev = RAWINPUTDEVICE {
            usUsagePage: reg.usage_page,
            usUsage: reg.usage,
            dwFlags: RAWINPUTDEVICE_FLAGS(reg.flags),
            hwndTarget: HWND(reg.target as *mut c_void),
        };
        // SAFETY: Restoring the game's own registration.
        let _ = unsafe { RegisterRawInputDevices(&[dev], size) };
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
            let mut p = POINT::default();
            if let Some(at) = original_get_cursor_pos(&mut p)
                .then(|| to_client(p))
                .flatten()
            {
                feed_plugins(InputSignal::CursorAt(at));
            }
        } else {
            SUBCLASSED_HWND.store(0, Ordering::Release);
        }
    }
}

/// Detaches any installed `WndProc` subclass on shutdown.
pub(crate) fn detach_hwnd() {
    let raw_hwnd = SUBCLASSED_HWND.swap(0, Ordering::AcqRel);
    let orig = ORIG_WNDPROC.swap(0, Ordering::AcqRel);
    end_cursor_hold(false);
    if let Some(reg) = registry() {
        reg.plugin_input().set_available(false);
    }
    if raw_hwnd != 0 && orig != 0 {
        let hwnd = HWND(raw_hwnd as *mut c_void);
        // SAFETY: Restoring original WndProc when shutting down cleanly.
        let _ = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, orig) };
    }
}

/// Input layer status for diagnostics and the self-test.
#[must_use]
pub(crate) fn status() -> crate::bridge::OverlayInputStatus {
    crate::bridge::OverlayInputStatus {
        window_attached: SUBCLASSED_HWND.load(Ordering::Acquire) != 0,
        capture: get_capture_state(),
        raw_input_hooked: ORIG_GET_RAW_INPUT_DATA.load(Ordering::Acquire) != 0
            && ORIG_GET_RAW_INPUT_BUFFER.load(Ordering::Acquire) != 0,
        cursor_hooked: ORIG_CLIP_CURSOR.load(Ordering::Acquire) != 0
            && ORIG_SET_CURSOR_POS.load(Ordering::Acquire) != 0
            && ORIG_GET_CURSOR_POS.load(Ordering::Acquire) != 0,
        legacy_messages_forced: SAVED_RAW_DEVICES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len(),
        window_frames_drawn: WINDOW_FRAMES_DRAWN.load(Ordering::Acquire),
        keys_to_game: KEYS_TO_GAME.load(Ordering::Acquire),
        mouse_to_game: MOUSE_TO_GAME.load(Ordering::Acquire),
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

/// Creates (not enables) detours on the user32 input functions games read directly.
/// The caller enables all queued hooks afterwards.
pub(crate) fn install_user32_input_hooks() {
    // SAFETY: user32 is loaded in every windowed process.
    let Ok(user32) = (unsafe { GetModuleHandleW(w!("user32.dll")) }) else {
        return;
    };
    let hooks: [(PCSTR, *mut c_void, &AtomicUsize); 6] = [
        (
            s!("GetRawInputData"),
            get_raw_input_data_detour as *mut c_void,
            &ORIG_GET_RAW_INPUT_DATA,
        ),
        (
            s!("GetRawInputBuffer"),
            get_raw_input_buffer_detour as *mut c_void,
            &ORIG_GET_RAW_INPUT_BUFFER,
        ),
        (
            s!("GetAsyncKeyState"),
            get_async_key_state_detour as *mut c_void,
            &ORIG_GET_ASYNC_KEY_STATE,
        ),
        (
            s!("ClipCursor"),
            clip_cursor_detour as *mut c_void,
            &ORIG_CLIP_CURSOR,
        ),
        (
            s!("SetCursorPos"),
            set_cursor_pos_detour as *mut c_void,
            &ORIG_SET_CURSOR_POS,
        ),
        (
            s!("GetCursorPos"),
            get_cursor_pos_detour as *mut c_void,
            &ORIG_GET_CURSOR_POS,
        ),
    ];
    for (name, detour, slot) in hooks {
        if slot.load(Ordering::Acquire) != 0 {
            continue;
        }
        // SAFETY: Resolving a user32 export by name.
        let Some(target) = (unsafe { GetProcAddress(user32, name) }) else {
            continue;
        };
        // SAFETY: Creating a MinHook detour on a distinct user32 export.
        if let Ok(orig) = unsafe { MinHook::create_hook(target as *mut c_void, detour) } {
            slot.store(orig as usize, Ordering::Release);
        }
    }
}

fn held_modifiers() -> Modifiers {
    // SAFETY: GetKeyState reads this thread's key state; not hooked.
    let down = |vk: u16| unsafe { GetKeyState(i32::from(vk)) } < 0;
    let mut m = Modifiers::empty();
    if down(0x11) {
        m |= Modifiers::CTRL;
    }
    if down(0x10) {
        m |= Modifiers::SHIFT;
    }
    if down(0x12) {
        m |= Modifiers::ALT;
    }
    if down(0x5B) || down(0x5C) {
        m |= Modifiers::SUPER;
    }
    m
}

/// Offers a key press to the toggle keys. Returns `true` when it was used.
fn try_toggle(vk_code: u16, scan: u16) -> bool {
    let Some(reg) = registry() else {
        return false;
    };
    if !super::dx12_overlay::is_overlay_enabled() {
        return false;
    }
    reg.handle_key(vk_code, scan, held_modifiers())
}

fn lparam_scan(lparam: LPARAM) -> (u16, bool, bool) {
    let l = lparam.0 as u32;
    let scan = ((l >> 16) & 0xFF) as u16;
    let extended = (l >> 24) & 1 == 1;
    let repeat = (l >> 30) & 1 == 1;
    (scan, extended, repeat)
}

fn lparam_point(lparam: LPARAM) -> [f32; 2] {
    let x = (lparam.0 & 0xFFFF) as u16 as i16;
    let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16;
    [f32::from(x), f32::from(y)]
}

/// Reads one raw-input packet through the original `GetRawInputData`.
fn read_raw(lparam: LPARAM) -> Option<RAWINPUT> {
    let mut size = core::mem::size_of::<RAWINPUT>() as u32;
    let mut raw = RAWINPUT::default();
    let orig = ORIG_GET_RAW_INPUT_DATA.load(Ordering::Acquire);
    let header = core::mem::size_of::<RAWINPUTHEADER>() as u32;
    let read = if orig != 0 {
        // SAFETY: Trampoline to the original `GetRawInputData`; `raw` holds `size` bytes.
        let f = unsafe { core::mem::transmute::<usize, GetRawInputDataFn>(orig) };
        unsafe {
            f(
                HRAWINPUT(lparam.0 as *mut c_void),
                RID_INPUT.0,
                (&mut raw as *mut RAWINPUT).cast(),
                &mut size,
                header,
            )
        }
    } else {
        // SAFETY: Same call through the import (hook not installed).
        unsafe {
            windows::Win32::UI::Input::GetRawInputData(
                HRAWINPUT(lparam.0 as *mut c_void),
                RID_INPUT,
                Some((&mut raw as *mut RAWINPUT).cast()),
                &mut size,
                header,
            )
        }
    };
    (read != u32::MAX).then_some(raw)
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(r) = handle_message(msg, wparam, lparam) {
        return r;
    }
    count_message_to_game(msg);
    let orig = ORIG_WNDPROC.load(Ordering::Acquire);
    if orig != 0 {
        // SAFETY: Transmuting saved original `WNDPROC` back for pass-through forwarding.
        let orig_proc = unsafe { core::mem::transmute::<isize, WNDPROC>(orig) };
        return unsafe { CallWindowProcW(orig_proc, hwnd, msg, wparam, lparam) };
    }
    LRESULT(0)
}

/// Counts a window message that goes on to the game. Releases always do, so they don't count.
fn count_message_to_game(msg: u32) {
    match msg {
        WM_KEYDOWN | WM_SYSKEYDOWN => &KEYS_TO_GAME,
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
        | WM_MOUSEWHEEL | WM_MOUSEHWHEEL => &MOUSE_TO_GAME,
        _ => return,
    }
    .fetch_add(1, Ordering::Relaxed);
}

/// Counts a raw packet the game reads, after [`neuter_packet`].
///
/// # Safety
/// `raw` must point to a complete `RAWINPUT` packet of at least its header's `dwSize`.
unsafe fn count_packet_to_game(raw: *const RAWINPUT) {
    // SAFETY: Caller guarantees a full packet; only the part its type names is read.
    let says_something = match unsafe { (*raw).header.dwType } {
        RIM_TYPEMOUSE => {
            // SAFETY: Mouse packet per `dwType`; the button flags overlay `ulButtons`.
            let m = unsafe { (*raw).data.mouse };
            let buttons = unsafe { m.Anonymous.Anonymous }.usButtonFlags;
            m.lLastX != 0 || m.lLastY != 0 || buttons & !RI_MOUSE_BUTTON_UPS != 0
        }
        RIM_TYPEKEYBOARD => {
            // SAFETY: Keyboard packet per `dwType`.
            unsafe { (*raw).data.keyboard }.Flags & RI_KEY_BREAK == 0
        }
        _ => false,
    };
    if says_something {
        let mouse = unsafe { (*raw).header.dwType } == RIM_TYPEMOUSE;
        let counter = if mouse { &MOUSE_TO_GAME } else { &KEYS_TO_GAME };
        counter.fetch_add(1, Ordering::Relaxed);
    }
}

/// Returns `Some` to consume the message, `None` to pass it to the game.
fn handle_message(msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    let was_held = cursor_hold().is_some();
    let cap = sync_capture();
    let consumed = Some(LRESULT(0));

    match msg {
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if !legacy_keyboard_forced() {
                // Messages we turned on ourselves say nothing about the game.
                LEGACY_KEYS_SEEN.store(true, Ordering::Release);
            }
            SWALLOW_NEXT_CHAR.store(false, Ordering::Release);
            let vk_code = wparam.0 as u16;
            let (scan, extended, repeat) = lparam_scan(lparam);
            // The raw-input path already toggled for this press.
            let raw_vk = RAW_TOGGLED_VK.load(Ordering::Acquire);
            if raw_vk != 0
                && raw_vk == vk_code
                && now_ms().saturating_sub(RAW_TOGGLED_AT_MS.load(Ordering::Acquire)) < 250
            {
                RAW_TOGGLED_VK.store(0, Ordering::Release);
                SWALLOW_NEXT_CHAR.store(true, Ordering::Release);
                return consumed;
            }
            if !repeat && try_toggle(vk_code, scan) {
                SWALLOW_NEXT_CHAR.store(true, Ordering::Release);
                sync_capture();
                return consumed;
            }
            feed_plugins(InputSignal::Key {
                vk: vk_code,
                down: true,
            });
            if cap.keyboard {
                push_input(InputEvent::Key {
                    vk: vk_code,
                    down: true,
                    extended,
                });
                return consumed;
            }
            None
        }
        WM_KEYUP | WM_SYSKEYUP => {
            feed_plugins(InputSignal::Key {
                vk: wparam.0 as u16,
                down: false,
            });
            if cap.keyboard {
                let (_, extended, _) = lparam_scan(lparam);
                push_input(InputEvent::Key {
                    vk: wparam.0 as u16,
                    down: false,
                    extended,
                });
            }
            // Releases always reach the game so nothing stays held.
            None
        }
        WM_CHAR | WM_SYSCHAR => {
            if SWALLOW_NEXT_CHAR.swap(false, Ordering::AcqRel) {
                return consumed;
            }
            if !cap.keyboard {
                return None;
            }
            if msg == WM_CHAR {
                push_utf16_unit(wparam.0 as u16);
            }
            consumed
        }
        WM_DEADCHAR | WM_SYSDEADCHAR => cap.keyboard.then_some(LRESULT(0)),
        WM_INPUT => {
            let raw_keys = keys_are_raw_only();
            if raw_keys || plugins_read_input() {
                if let Some(raw) = read_raw(lparam) {
                    if !(raw_keys && raw_toggle_check(&raw)) {
                        // SAFETY: `read_raw` returned one whole packet.
                        unsafe { feed_raw_packet(&raw, raw_keys) };
                    }
                }
            }
            let hooked = ORIG_GET_RAW_INPUT_DATA.load(Ordering::Acquire) != 0;
            if hooked || !(cap.keyboard || cap.mouse) {
                // The game reads neutral packets through the hook (and DefWindowProc
                // still cleans up the input handle).
                return None;
            }
            // No hook: drop the packets of captured devices here.
            let raw = read_raw(lparam)?;
            let rim = raw.header.dwType;
            if (rim == RIM_TYPEMOUSE && cap.mouse) || (rim == RIM_TYPEKEYBOARD && cap.keyboard) {
                return consumed;
            }
            None
        }
        WM_MOUSEMOVE => {
            release_buttons_except(buttons_in_message(wparam));
            let at = track_cursor(lparam, was_held);
            if !cap.mouse {
                return None;
            }
            if let Some(at) = at {
                push_input(InputEvent::MousePos(at));
            }
            consumed
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN | WM_RBUTTONDBLCLK | WM_MBUTTONDOWN
        | WM_MBUTTONDBLCLK | WM_XBUTTONDOWN | WM_XBUTTONDBLCLK => {
            let at = track_cursor(lparam, was_held);
            feed_plugins(InputSignal::Button {
                button: mouse_button(msg, wparam),
                down: true,
            });
            if !cap.mouse {
                return None;
            }
            if let Some(at) = at {
                push_input(InputEvent::MousePos(at));
            }
            push_input(InputEvent::MouseButton(mouse_button(msg, wparam), true));
            consumed
        }
        WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP => {
            track_cursor(lparam, was_held);
            feed_plugins(InputSignal::Button {
                button: mouse_button(msg, wparam),
                down: false,
            });
            if cap.mouse {
                push_input(InputEvent::MouseButton(mouse_button(msg, wparam), false));
            }
            None
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let delta = f32::from(((wparam.0 >> 16) & 0xFFFF) as u16 as i16) / 120.0;
            let notches = if msg == WM_MOUSEWHEEL {
                [0.0, delta]
            } else {
                [delta, 0.0]
            };
            feed_plugins(InputSignal::Wheel(notches));
            if !cap.mouse {
                return None;
            }
            push_input(InputEvent::Wheel(notches));
            consumed
        }
        WM_KILLFOCUS | WM_ACTIVATEAPP => {
            feed_plugins(InputSignal::ReleaseAll);
            if cap.keyboard || cap.mouse {
                push_input(InputEvent::ReleaseAll);
            }
            None
        }
        _ => None,
    }
}

fn mouse_button(msg: u32, wparam: WPARAM) -> u8 {
    match msg {
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_LBUTTONUP => 0,
        WM_RBUTTONDOWN | WM_RBUTTONDBLCLK | WM_RBUTTONUP => 1,
        WM_MBUTTONDOWN | WM_MBUTTONDBLCLK | WM_MBUTTONUP => 2,
        _ => {
            if (wparam.0 >> 16) & 0xFFFF == 1 {
                3
            } else {
                4
            }
        }
    }
}

fn push_utf16_unit(unit: u16) {
    if (0xD800..0xDC00).contains(&unit) {
        PENDING_HIGH_SURROGATE.store(unit, Ordering::Release);
        return;
    }
    let high = PENDING_HIGH_SURROGATE.swap(0, Ordering::AcqRel);
    let decoded = if (0xDC00..0xE000).contains(&unit) && high != 0 {
        char::decode_utf16([high, unit]).next().and_then(Result::ok)
    } else {
        char::from_u32(u32::from(unit))
    };
    if let Some(c) = decoded {
        push_input(InputEvent::Char(c));
    }
}

/// Button and wheel changes in a raw mouse packet's `usButtonFlags` / `usButtonData`.
fn raw_button_signals(flags: u16, data: u16) -> impl Iterator<Item = InputSignal> {
    // Two bits per button (down, up), in the order left, right, middle, 4, 5.
    let buttons = (0..5u8).flat_map(move |button| {
        [(0, true), (1, false)]
            .into_iter()
            .filter(move |(bit, _)| flags >> (u16::from(button) * 2 + bit) & 1 == 1)
            .map(move |(_, down)| InputSignal::Button {
                button: logical_button(button),
                down,
            })
    });
    let notches = f32::from(data as i16) / 120.0;
    let wheel = (flags & RI_MOUSE_WHEEL != 0).then_some(InputSignal::Wheel([0.0, notches]));
    let sideways = (flags & RI_MOUSE_HWHEEL != 0).then_some(InputSignal::Wheel([notches, 0.0]));
    buttons.chain(wheel).chain(sideways)
}

/// Hands one raw packet to native plugins: relative mouse movement always, and what comes in no
/// window message (`keys`: no `WM_KEYDOWN`; the mouse of a raw-only game).
///
/// # Safety
/// `raw` must point to a complete `RAWINPUT` packet of at least its header's `dwSize`.
unsafe fn feed_raw_packet(raw: *const RAWINPUT, keys: bool) {
    // SAFETY: Caller guarantees a full packet; only the part its type names is read.
    match unsafe { (*raw).header.dwType } {
        RIM_TYPEMOUSE => {
            // SAFETY: Mouse packet per `dwType`.
            let m = unsafe { (*raw).data.mouse };
            if m.usFlags.0 & MOUSE_MOVE_ABSOLUTE == 0 {
                feed_plugins(InputSignal::RawMotion([m.lLastX as f32, m.lLastY as f32]));
            }
            if mouse_is_raw_only() {
                let mut p = POINT::default();
                if let Some(at) = original_get_cursor_pos(&mut p)
                    .then(|| to_client(p))
                    .flatten()
                {
                    feed_plugins(InputSignal::CursorAt(at));
                }
                // SAFETY: Button flags overlay `ulButtons` in the same union.
                let b = unsafe { m.Anonymous.Anonymous };
                raw_button_signals(b.usButtonFlags, b.usButtonData).for_each(feed_plugins);
            }
        }
        RIM_TYPEKEYBOARD if keys => {
            // SAFETY: Keyboard packet per `dwType`.
            let k = unsafe { (*raw).data.keyboard };
            if k.VKey != 0 && k.VKey != 0xFF {
                feed_plugins(InputSignal::Key {
                    vk: k.VKey,
                    down: k.Flags & RI_KEY_BREAK == 0,
                });
            }
        }
        _ => {}
    }
}

/// Raw-only games never send `WM_KEYDOWN`: detect toggle keys from keyboard packets.
/// Returns `true` when the packet was one.
fn raw_toggle_check(raw: &RAWINPUT) -> bool {
    if raw.header.dwType != RIM_TYPEKEYBOARD {
        return false;
    }
    // SAFETY: `dwType` says the union holds keyboard data.
    let kb = unsafe { raw.data.keyboard };
    if kb.Flags & RI_KEY_BREAK != 0 || kb.VKey == 0 || kb.VKey == 0xFF {
        return false;
    }
    let scan = if kb.Flags & RI_KEY_E0 != 0 {
        0
    } else {
        kb.MakeCode
    };
    let toggled = try_toggle(kb.VKey, scan);
    if toggled {
        RAW_TOGGLED_VK.store(kb.VKey, Ordering::Release);
        RAW_TOGGLED_AT_MS.store(now_ms(), Ordering::Release);
        sync_capture();
    }
    toggled
}

/// Turns one raw packet into a harmless one while its device is captured.
///
/// # Safety
/// `raw` must point to a complete `RAWINPUT` packet of at least its header's `dwSize`.
unsafe fn neuter_packet(raw: *mut RAWINPUT, cap: InputCaptureState) {
    // SAFETY: Caller guarantees a full packet.
    let packet = unsafe { &mut *raw };
    match packet.header.dwType {
        RIM_TYPEMOUSE if cap.mouse => {
            // SAFETY: Mouse packet per `dwType`.
            let m = unsafe { &mut packet.data.mouse };
            m.lLastX = 0;
            m.lLastY = 0;
            m.ulRawButtons = 0;
            if m.usFlags.0 & MOUSE_MOVE_ABSOLUTE != 0 {
                m.usFlags.0 &= !MOUSE_MOVE_ABSOLUTE;
            }
            // SAFETY: Button flags overlay `ulButtons` in the same union.
            let b = unsafe { &mut m.Anonymous.Anonymous };
            b.usButtonFlags &= RI_MOUSE_BUTTON_UPS;
            b.usButtonData = 0;
        }
        RIM_TYPEKEYBOARD if cap.keyboard => {
            // SAFETY: Keyboard packet per `dwType`.
            let k = unsafe { &mut packet.data.keyboard };
            if k.Flags & RI_KEY_BREAK == 0 {
                k.Flags |= RI_KEY_BREAK;
                k.Message = if k.Message == WM_SYSKEYDOWN {
                    WM_SYSKEYUP
                } else {
                    WM_KEYUP
                };
            }
        }
        _ => {}
    }
}

unsafe extern "system" fn get_raw_input_data_detour(
    h: HRAWINPUT,
    command: u32,
    data: *mut c_void,
    size: *mut u32,
    header_size: u32,
) -> u32 {
    let orig = ORIG_GET_RAW_INPUT_DATA.load(Ordering::Acquire);
    // SAFETY: Trampoline to the original `GetRawInputData`.
    let f = unsafe { core::mem::transmute::<usize, GetRawInputDataFn>(orig) };
    let read = unsafe { f(h, command, data, size, header_size) };
    let cap = get_capture_state();
    if command == RID_INPUT.0
        && !data.is_null()
        && read != u32::MAX
        && read as usize >= core::mem::size_of::<RAWINPUTHEADER>()
    {
        // SAFETY: The original call wrote `read` bytes of one packet into `data`.
        let header = unsafe { &*(data as *const RAWINPUTHEADER) };
        let need = match header.dwType {
            RIM_TYPEMOUSE => {
                core::mem::size_of::<RAWINPUTHEADER>()
                    + core::mem::size_of::<windows::Win32::UI::Input::RAWMOUSE>()
            }
            RIM_TYPEKEYBOARD => {
                core::mem::size_of::<RAWINPUTHEADER>()
                    + core::mem::size_of::<windows::Win32::UI::Input::RAWKEYBOARD>()
            }
            _ => usize::MAX,
        };
        if read as usize >= need {
            // SAFETY: `need` bytes hold the header and the part its type names.
            unsafe {
                neuter_packet(data.cast(), cap);
                count_packet_to_game(data.cast());
            }
        }
    }
    read
}

unsafe extern "system" fn get_raw_input_buffer_detour(
    data: *mut RAWINPUT,
    size: *mut u32,
    header_size: u32,
) -> u32 {
    let orig = ORIG_GET_RAW_INPUT_BUFFER.load(Ordering::Acquire);
    // SAFETY: Trampoline to the original `GetRawInputBuffer`.
    let f = unsafe { core::mem::transmute::<usize, GetRawInputBufferFn>(orig) };
    let count = unsafe { f(data, size, header_size) };
    let cap = get_capture_state();
    // Packets read here never become `WM_INPUT`, so this is the only place to see them.
    let feed = plugins_read_input();
    let raw_keys = feed && keys_are_raw_only();
    if !data.is_null() && count != u32::MAX && count > 0 {
        let mut p = data.cast::<u8>();
        for _ in 0..count {
            // SAFETY: The original call wrote `count` packets, each `dwSize` bytes, 8-byte
            // aligned (NEXTRAWINPUTBLOCK on x64).
            let pkt = p.cast::<RAWINPUT>();
            let dw_size = unsafe { (*pkt).header.dwSize } as usize;
            if dw_size < core::mem::size_of::<RAWINPUTHEADER>() {
                break;
            }
            if feed {
                unsafe { feed_raw_packet(pkt, raw_keys) };
            }
            unsafe {
                neuter_packet(pkt, cap);
                count_packet_to_game(pkt);
            }
            let next = (p as usize + dw_size + 7) & !7;
            p = next as *mut u8;
        }
    }
    count
}

unsafe extern "system" fn get_async_key_state_detour(vkey: i32) -> i16 {
    let is_mouse_button = matches!(vkey, 0x01 | 0x02 | 0x04 | 0x05 | 0x06);
    let cap = get_capture_state();
    if (is_mouse_button && cap.mouse) || (!is_mouse_button && cap.keyboard) {
        return 0;
    }
    original_get_async_key_state(vkey)
}

fn original_get_async_key_state(vkey: i32) -> i16 {
    let orig = ORIG_GET_ASYNC_KEY_STATE.load(Ordering::Acquire);
    if orig != 0 {
        // SAFETY: Trampoline to the original `GetAsyncKeyState`.
        let f = unsafe { core::mem::transmute::<usize, GetAsyncKeyStateFn>(orig) };
        return unsafe { f(vkey) };
    }
    // SAFETY: Plain call through the import.
    unsafe { GetAsyncKeyState(vkey) }
}

/// Confines the cursor to `area`, or frees it, past our own hook.
fn clip_cursor(area: Option<&RECT>) {
    if let Some(clip) = original_clip_cursor_fn() {
        // SAFETY: `area` is null or a valid RECT.
        let _ = unsafe { clip(area.map_or(core::ptr::null(), |r| r)) };
    }
}

/// Moves the cursor, past our own hook.
fn original_set_cursor_pos(p: POINT) {
    let orig = ORIG_SET_CURSOR_POS.load(Ordering::Acquire);
    if orig != 0 {
        // SAFETY: Trampoline to the original `SetCursorPos`.
        let f = unsafe { core::mem::transmute::<usize, SetCursorPosFn>(orig) };
        let _ = unsafe { f(p.x, p.y) };
        return;
    }
    // SAFETY: Plain call through the import.
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::SetCursorPos(p.x, p.y) };
}

fn original_clip_cursor_fn() -> Option<ClipCursorFn> {
    let orig = ORIG_CLIP_CURSOR.load(Ordering::Acquire);
    if orig != 0 {
        // SAFETY: Trampoline to the original `ClipCursor`.
        return Some(unsafe { core::mem::transmute::<usize, ClipCursorFn>(orig) });
    }
    // SAFETY: Resolving the export when the hook is not installed.
    let user32 = unsafe { GetModuleHandleW(w!("user32.dll")) }.ok()?;
    let p = unsafe { GetProcAddress(user32, s!("ClipCursor")) }?;
    // SAFETY: `ClipCursor` has this signature.
    Some(unsafe { core::mem::transmute::<unsafe extern "system" fn() -> isize, ClipCursorFn>(p) })
}

fn original_get_cursor_pos(p: &mut POINT) -> bool {
    let orig = ORIG_GET_CURSOR_POS.load(Ordering::Acquire);
    if orig != 0 {
        // SAFETY: Trampoline to the original `GetCursorPos`.
        let f = unsafe { core::mem::transmute::<usize, GetCursorPosFn>(orig) };
        return unsafe { f(p) }.as_bool();
    }
    // SAFETY: Plain call through the import.
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(p) }.is_ok()
}

unsafe extern "system" fn clip_cursor_detour(rect: *const RECT) -> BOOL {
    if get_capture_state().mouse {
        // Remember what the game wanted; re-applied when the window closes.
        let want = if rect.is_null() {
            None
        } else {
            // SAFETY: Caller passed a valid RECT.
            let r = unsafe { *rect };
            Some((r.left, r.top, r.right, r.bottom))
        };
        *PENDING_CLIP.lock().unwrap_or_else(|e| e.into_inner()) = want;
        return BOOL(1);
    }
    let orig = ORIG_CLIP_CURSOR.load(Ordering::Acquire);
    // SAFETY: Trampoline to the original `ClipCursor`.
    let f = unsafe { core::mem::transmute::<usize, ClipCursorFn>(orig) };
    unsafe { f(rect) }
}

unsafe extern "system" fn set_cursor_pos_detour(x: i32, y: i32) -> BOOL {
    if get_capture_state().mouse {
        return BOOL(1);
    }
    let orig = ORIG_SET_CURSOR_POS.load(Ordering::Acquire);
    // SAFETY: Trampoline to the original `SetCursorPos`.
    let f = unsafe { core::mem::transmute::<usize, SetCursorPosFn>(orig) };
    unsafe { f(x, y) }
}

unsafe extern "system" fn get_cursor_pos_detour(p: *mut POINT) -> BOOL {
    if get_capture_state().mouse && !p.is_null() {
        // The game sees the cursor where it was when the window opened, so camera code
        // that measures cursor movement sees none.
        // SAFETY: Caller passed a writable POINT.
        unsafe {
            *p = POINT {
                x: FROZEN_CURSOR_X.load(Ordering::Acquire),
                y: FROZEN_CURSOR_Y.load(Ordering::Acquire),
            };
        }
        return BOOL(1);
    }
    let orig = ORIG_GET_CURSOR_POS.load(Ordering::Acquire);
    // SAFETY: Trampoline to the original `GetCursorPos`.
    let f = unsafe { core::mem::transmute::<usize, GetCursorPosFn>(orig) };
    unsafe { f(p) }
}

unsafe extern "system" fn xinput_get_state_detour(
    user_index: u32,
    state: *mut XINPUT_STATE,
) -> u32 {
    const ERROR_DEVICE_NOT_CONNECTED: u32 = 1167;
    let orig = ORIG_XINPUT_GET_STATE.load(Ordering::Acquire);
    if orig == 0 {
        return ERROR_DEVICE_NOT_CONNECTED;
    }
    // Always ask the real XInput first: while the overlay holds the gamepad we must still
    // report the true connection state. Answering "connected" for every slot made games
    // count up to four phantom pads and then show "controller disconnected" when the
    // overlay closed and those slots went back to not connected.
    // SAFETY: Forwarding to the original dynamically resolved XInput implementation.
    let func = unsafe { core::mem::transmute::<usize, XInputGetStateFn>(orig) };
    let ret = unsafe { func(user_index, state) };
    if ret == 0 && !state.is_null() && CAPTURE_GAMEPAD.load(Ordering::Acquire) {
        // Connected pad while captured: keep its packet number, neutralise buttons and sticks.
        // SAFETY: `state` is the caller's buffer that XInput just filled.
        unsafe { core::ptr::write_bytes(core::ptr::addr_of_mut!((*state).Gamepad), 0, 1) };
    }
    ret
}

static GAMEPAD_CHORD_DETECTOR: Mutex<crate::overlay_layout::GamepadChordDetector> =
    Mutex::new(crate::overlay_layout::GamepadChordDetector::new(
        crate::overlay_layout::DEFAULT_GAMEPAD_MENU_MASK,
    ));

/// Configures the controller button chord that opens/closes the F10 Mod Settings overlay.
pub(crate) fn set_gamepad_menu_chord(spec: &str) {
    let mask = match crate::overlay_layout::parse_gamepad_chord(spec) {
        Ok(m) => m,
        Err(err) => {
            tracing::warn!(error = %err, "invalid ui.gamepad_menu_chord; using default");
            crate::overlay_layout::DEFAULT_GAMEPAD_MENU_MASK
        }
    };
    GAMEPAD_CHORD_DETECTOR
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_mask(mask);
}

fn resolve_xinput_get_state() -> Option<XInputGetStateFn> {
    let orig = ORIG_XINPUT_GET_STATE.load(Ordering::Acquire);
    if orig != 0 {
        // SAFETY: Trampoline stored by `install_dynamic_xinput_hook`.
        return Some(unsafe { core::mem::transmute::<usize, XInputGetStateFn>(orig) });
    }
    let candidates: [PCWSTR; 3] = [
        w!("xinput1_4.dll"),
        w!("xinput1_3.dll"),
        w!("xinput9_1_0.dll"),
    ];
    for dll_name in candidates {
        // SAFETY: Query already-loaded XInput DLL without loading new modules.
        let Ok(hmod) = (unsafe { GetModuleHandleW(dll_name) }) else {
            continue;
        };
        if hmod.is_invalid() {
            continue;
        }
        let Some(target) = (unsafe { GetProcAddress(hmod, s!("XInputGetState")) }) else {
            continue;
        };
        // SAFETY: `XInputGetState` has signature `DWORD WINAPI XInputGetState(DWORD, XINPUT_STATE*)`.
        return Some(unsafe {
            core::mem::transmute::<unsafe extern "system" fn() -> isize, XInputGetStateFn>(target)
        });
    }
    None
}

fn normalize_stick(raw: i16) -> f32 {
    const DEADZONE: f32 = 7849.0;
    let f = f32::from(raw);
    if f.abs() < DEADZONE {
        0.0
    } else {
        let sign = f.signum();
        let norm = ((f.abs() - DEADZONE) / (32767.0 - DEADZONE)).clamp(0.0, 1.0);
        sign * norm
    }
}

fn normalize_trigger(raw: u8) -> f32 {
    const THRESHOLD: u8 = 30;
    if raw < THRESHOLD {
        0.0
    } else {
        (f32::from(raw - THRESHOLD) / f32::from(255 - THRESHOLD)).clamp(0.0, 1.0)
    }
}

/// Polls connected XInput controllers once per overlay frame to edge-detect the configured
/// Mod Settings toggle chord and forward gamepad navigation to Dear ImGui while captured.
pub(crate) fn poll_gamepad_for_overlay() {
    if !super::dx12_overlay::is_overlay_enabled() {
        return;
    }
    let Some(get_state) = resolve_xinput_get_state() else {
        return;
    };
    let mut combined_buttons = 0u16;
    let mut active_gamepad: Option<windows::Win32::UI::Input::XboxController::XINPUT_GAMEPAD> =
        None;
    for user_index in 0..4u32 {
        let mut st = XINPUT_STATE::default();
        // SAFETY: Calling real/trampoline `XInputGetState` with stack buffer.
        if unsafe { get_state(user_index, &mut st) } == 0 {
            combined_buttons |= st.Gamepad.wButtons.0;
            if active_gamepad.is_none() || st.Gamepad.wButtons.0 != 0 {
                active_gamepad = Some(st.Gamepad);
            }
        }
    }
    let chord_triggered = GAMEPAD_CHORD_DETECTOR
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .update(combined_buttons);
    if chord_triggered {
        if let Some(reg) = registry() {
            let _ = reg.toggle_window("fablex.settings");
            let cap = reg.effective_capture();
            set_capture_state(cap);
        }
    }
    if CAPTURE_GAMEPAD.load(Ordering::Acquire) {
        if let Some(gp) = active_gamepad {
            push_input(InputEvent::Gamepad {
                buttons: gp.wButtons.0,
                left_x: normalize_stick(gp.sThumbLX),
                left_y: normalize_stick(gp.sThumbLY),
                left_trigger: normalize_trigger(gp.bLeftTrigger),
                right_trigger: normalize_trigger(gp.bRightTrigger),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fablex_abi::{
        FABLEX_INPUT_EVENT_BUTTON_DOWN, FABLEX_INPUT_EVENT_KEY_DOWN, FABLEX_INPUT_EVENT_KEY_UP,
        FABLEX_INPUT_EVENT_WHEEL, FABLEX_INPUT_KEYBOARD, FABLEX_INPUT_MOUSE,
    };
    use fablex_bridge_api::{KeyChord, WidgetUi, WindowSpec};

    /// `true` when the message was kept from the game.
    fn send(msg: u32, w: usize, l: isize) -> bool {
        handle_message(msg, WPARAM(w), LPARAM(l)).is_some()
    }

    fn at(x: i16, y: i16) -> isize {
        ((y as u16 as isize) << 16) | x as u16 as isize
    }

    // The input layer's state is process-global: one test, holding the lock the ImGui tests use.
    #[test]
    fn window_messages_reach_plugins_and_capture_keeps_them_from_the_game() {
        let _one = crate::IMGUI_CONTEXT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let was_enabled = super::super::dx12_overlay::is_overlay_enabled();
        super::super::dx12_overlay::set_overlay_enabled(true);
        let reg = Arc::new(OverlayUiRegistry::default());
        set_ui_registry(&reg);
        let input = reg.plugin_input();
        input.set_available(true);
        assert!(input.state("editor").is_some());
        reg.begin_input_frame();
        let kinds = || {
            input
                .with_events("editor", |e| {
                    e.iter().map(|e| (e.kind, e.code)).collect::<Vec<_>>()
                })
                .unwrap()
        };

        // Not captured: the game gets every message, and so does the plugin.
        assert!(!send(WM_KEYDOWN, 0x57, 0));
        assert!(!send(WM_MOUSEMOVE, 0, at(-5, 7)));
        assert!(!send(WM_LBUTTONDOWN, 0, at(30, 40)));
        assert!(!send(WM_MOUSEWHEEL, (120usize) << 16, at(500, 500)));
        reg.begin_input_frame();
        assert_eq!(
            kinds(),
            [
                (FABLEX_INPUT_EVENT_KEY_DOWN, 0x57),
                (FABLEX_INPUT_EVENT_BUTTON_DOWN, 0),
                (FABLEX_INPUT_EVENT_WHEEL, 0)
            ]
        );
        let s = input.state("editor").unwrap();
        assert_eq!((s.mouse_x, s.mouse_y, s.wheel_y), (30.0, 40.0, 1.0));

        // Mouse only: the mouse stops at the plugin, the keyboard does not.
        input.set_capture("editor", FABLEX_INPUT_MOUSE).unwrap();
        assert!(send(WM_MOUSEMOVE, 1, at(31, 41)));
        assert!(send(WM_RBUTTONDOWN, 0, at(31, 41)));
        assert!(!send(WM_KEYDOWN, 0x41, 0));
        assert!(!send(WM_LBUTTONUP, 0, at(31, 41)), "releases always pass");
        // Then the keyboard as well.
        input
            .set_capture("editor", FABLEX_INPUT_MOUSE | FABLEX_INPUT_KEYBOARD)
            .unwrap();
        assert!(send(WM_KEYDOWN, 0x42, 0));
        assert!(!send(WM_KEYUP, 0x57, 0));
        assert_eq!(
            (
                APPLIED_KEYBOARD.load(Ordering::Acquire),
                APPLIED_MOUSE.load(Ordering::Acquire)
            ),
            (true, true)
        );
        reg.begin_input_frame();
        assert!(kinds().contains(&(FABLEX_INPUT_EVENT_KEY_DOWN, 0x42)));
        assert!(kinds().contains(&(FABLEX_INPUT_EVENT_KEY_UP, 0x57)));

        // A window's toggle key still works, and is not the plugin's.
        let mut spec = WindowSpec::interactive("test.window", "Test");
        spec.toggle_key = Some(KeyChord::parse("F8").unwrap());
        reg.register_window("test", spec, Arc::new(|_: &mut dyn WidgetUi| {}))
            .unwrap();
        assert!(send(WM_KEYDOWN, 0x77, 0));
        assert!(reg.is_window_open("test.window"));
        reg.begin_input_frame();
        assert!(!kinds().contains(&(FABLEX_INPUT_EVENT_KEY_DOWN, 0x77)));
        reg.close_all_windows();

        // Given back: messages pass again.
        input.set_capture("editor", 0).unwrap();
        assert!(!send(WM_MOUSEMOVE, 0, at(1, 1)));
        assert!(!send(WM_KEYDOWN, 0x43, 0));

        // A raw-only keyboard and relative mouse movement.
        let mut raw = RAWINPUT::default();
        raw.header.dwType = RIM_TYPEKEYBOARD;
        // SAFETY: Writing the union member `dwType` names.
        unsafe {
            raw.data.keyboard.VKey = 0x44;
            feed_raw_packet(&raw, true);
        }
        let mut raw = RAWINPUT::default();
        raw.header.dwType = RIM_TYPEMOUSE;
        // SAFETY: As above.
        unsafe {
            raw.data.mouse.lLastX = -3;
            feed_raw_packet(&raw, true);
        }
        reg.begin_input_frame();
        assert!(kinds().contains(&(FABLEX_INPUT_EVENT_KEY_DOWN, 0x44)));
        assert_eq!(input.state("editor").unwrap().mouse_dx, -3.0);
        let button = |button, down| InputSignal::Button { button, down };
        assert_eq!(
            raw_button_signals(0x0001 | 0x0008 | 0x0100 | RI_MOUSE_WHEEL, (-120i16) as u16)
                .collect::<Vec<_>>(),
            [
                button(0, true),
                button(1, false),
                button(4, true),
                InputSignal::Wheel([0.0, -1.0])
            ]
        );

        // Losing focus lets go of everything.
        assert!(!send(WM_KILLFOCUS, 0, 0));
        reg.begin_input_frame();
        assert_eq!(input.state("editor").unwrap().keys_down, [0; 4]);

        clear_input();
        set_capture_state(InputCaptureState::default());
        super::super::dx12_overlay::set_overlay_enabled(was_enabled);
    }

    /// Moves the real mouse or presses its buttons (`MOUSEEVENTF_*`).
    fn mouse(flags: u32, dx: i32, dy: i32) {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEINPUT, MOUSE_EVENT_FLAGS,
        };
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    dwFlags: MOUSE_EVENT_FLAGS(flags),
                    ..Default::default()
                },
            },
        };
        // SAFETY: One complete input record.
        unsafe { SendInput(&[input], core::mem::size_of::<INPUT>() as i32) };
    }

    /// A frame of a game: its messages, then the overlay's part.
    fn game_frame(reg: &OverlayUiRegistry) {
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, PeekMessageW, MSG, PM_REMOVE,
        };
        for _ in 0..5 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            let mut msg = MSG::default();
            // SAFETY: Pumps this thread's own messages.
            while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                unsafe { DispatchMessageW(&msg) };
            }
        }
        release_buttons_let_go_outside();
        reg.begin_input_frame();
        publish_capture(reg.effective_capture());
    }

    /// With a real window and the real mouse. Does nothing where a program cannot take the
    /// focus or move the mouse, such as on a locked desktop.
    #[test]
    fn a_held_cursor_stays_and_a_button_let_go_outside_comes_up() {
        use fablex_abi::{FABLEX_INPUT_HIDE_CURSOR, FABLEX_INPUT_HOLD_CURSOR};
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, SetForegroundWindow, WINDOW_EX_STYLE, WINDOW_STYLE,
            WS_POPUP, WS_VISIBLE,
        };
        /// Without it a `STATIC` window lets the mouse through.
        const SS_NOTIFY: u32 = 0x0100;
        const MOVE: u32 = 0x0001;
        const RIGHT_DOWN: u32 = 0x0008;
        const RIGHT_UP: u32 = 0x0010;
        let _one = crate::IMGUI_CONTEXT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let was_enabled = super::super::dx12_overlay::is_overlay_enabled();
        super::super::dx12_overlay::set_overlay_enabled(true);
        let reg = Arc::new(OverlayUiRegistry::default());
        set_ui_registry(&reg);
        let input = reg.plugin_input();
        // SAFETY: A plain window of this thread.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("input test"),
                WS_POPUP | WS_VISIBLE | WINDOW_STYLE(SS_NOTIFY),
                100,
                100,
                300,
                200,
                None,
                None,
                None,
                None,
            )
        }
        .unwrap();
        attach_hwnd(hwnd);
        // SAFETY: Our own window.
        let _ = unsafe { SetForegroundWindow(hwnd) };
        input.set_available(true);
        let state = || input.state("editor").unwrap();
        let cursor = || {
            let mut p = POINT::default();
            assert!(original_get_cursor_pos(&mut p));
            (p.x, p.y)
        };
        state();
        original_set_cursor_pos(POINT { x: 150, y: 140 });
        game_frame(&reg);
        mouse(MOVE, 1, 0);
        game_frame(&reg);
        let start = cursor();
        // SAFETY: Reads which window has the focus.
        let usable = unsafe { GetForegroundWindow() } == hwnd && start.0 > 150;
        eprintln!("real mouse usable: {usable}");
        for raw in [false, true] {
            if !usable {
                break;
            }
            if raw {
                let device = RAWINPUTDEVICE {
                    usUsagePage: 1,
                    usUsage: 2,
                    hwndTarget: hwnd,
                    ..Default::default()
                };
                let size = core::mem::size_of::<RAWINPUTDEVICE>() as u32;
                // SAFETY: One registration for our own window.
                unsafe { RegisterRawInputDevices(&[device], size) }.unwrap();
                mouse(MOVE, 1, 0);
                mouse(MOVE, -1, 0);
                game_frame(&reg);
                assert!(input.has_raw_motion());
            }
            let start = cursor();
            let look = FABLEX_INPUT_MOUSE | FABLEX_INPUT_HIDE_CURSOR | FABLEX_INPUT_HOLD_CURSOR;
            input.set_capture("editor", look).unwrap();
            game_frame(&reg);
            game_frame(&reg);
            assert!(cursor_hold().is_some());
            let seen = (state().mouse_x, state().mouse_y);
            let mut turned = [0.0; 2];
            // Much further than the window or the screen is wide.
            for _ in 0..60 {
                mouse(MOVE, 40, -10);
                game_frame(&reg);
                turned[0] += state().mouse_dx;
                turned[1] += state().mouse_dy;
                assert_eq!((state().mouse_x, state().mouse_y), seen);
            }
            eprintln!("raw={raw}: turned {turned:?}");
            assert!(turned[0] > 1200.0 && turned[1] < -300.0, "{turned:?}");
            input.set_capture("editor", FABLEX_INPUT_MOUSE).unwrap();
            game_frame(&reg);
            game_frame(&reg);
            assert_eq!(cursor(), start, "raw={raw}: back where it was");
            assert_eq!((state().mouse_x, state().mouse_y), seen);

            // Press inside, let go outside. The window never hears of the release.
            mouse(RIGHT_DOWN, 0, 0);
            game_frame(&reg);
            assert_eq!(state().buttons_down, 2);
            original_set_cursor_pos(POINT { x: 600, y: 500 });
            game_frame(&reg);
            assert_eq!(state().buttons_down, 2, "still down outside");
            mouse(RIGHT_UP, 0, 0);
            game_frame(&reg);
            assert_eq!(state().buttons_down, 0, "let go outside");
            original_set_cursor_pos(POINT {
                x: start.0,
                y: start.1,
            });
            input.set_capture("editor", 0).unwrap();
            game_frame(&reg);
            game_frame(&reg);
        }

        // Back inside before a frame noticed: the next movement says no button is down.
        input.push(InputSignal::Button {
            button: 1,
            down: true,
        });
        send(WM_MOUSEMOVE, 0, at(5, 5));
        assert!(!input.any_button_held());
        assert_eq!(buttons_in_message(WPARAM(0x73)), 0b11111);

        detach_hwnd();
        // SAFETY: Our own window.
        let _ = unsafe { DestroyWindow(hwnd) };
        clear_input();
        set_capture_state(InputCaptureState::default());
        super::super::dx12_overlay::set_overlay_enabled(was_enabled);
    }
}
