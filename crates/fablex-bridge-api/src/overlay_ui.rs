//! Host-owned overlay UI registry: panels, keybinds and menu listeners.
//!
//! FableExt draws its own ImGui overlay, so this registry does not touch game memory and is
//! used as-is by the live bridge. It used to live in `mock.rs` as `MockUiBridge`.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::RwLock;
use std::time::Instant;

use fablex_sdk::{validate_mod_id, KeybindDescriptor};

use crate::domains::{
    FableUiBridge, InputCaptureState, MenuEvent, MenuEventCallback, UiDrawCallback, UiDrawContext,
};
use crate::error::{BridgeError, BridgeResult};
use crate::plugin_input::{PluginInput, WindowInputUse};
use crate::types::{CallbackHandle, UiPanelHandle};
use crate::widgets::{
    validate_window_id, vk, KeyChord, UiWindowHandle, WindowDrawCallback, WindowSpec,
};

fn read_lock<T>(lock: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(|e| e.into_inner())
}

fn write_lock<T>(lock: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(|e| e.into_inner())
}

fn next_id(counter: &AtomicU64) -> u64 {
    counter.fetch_add(1, Ordering::Relaxed)
}

fn validate_non_empty(param: &'static str, value: &str) -> BridgeResult<()> {
    if value.is_empty() {
        return Err(BridgeError::InvalidArgument {
            param,
            reason: format!("{param} must not be empty"),
        });
    }
    Ok(())
}

struct OverlayWindow {
    mod_id: String,
    spec: WindowSpec,
    draw_cb: WindowDrawCallback,
}

/// An open interactive window, as handed to the renderer for one frame.
#[derive(Clone)]
pub struct OpenWindow {
    /// Registration handle.
    pub handle: UiWindowHandle,
    /// Owning mod (`fablex` for built-in windows).
    pub mod_id: String,
    /// Window description.
    pub spec: WindowSpec,
    /// Draw callback.
    pub draw_cb: WindowDrawCallback,
}

impl fmt::Debug for OpenWindow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenWindow")
            .field("handle", &self.handle)
            .field("mod_id", &self.mod_id)
            .field("spec", &self.spec)
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
struct WindowTable {
    windows: BTreeMap<UiWindowHandle, OverlayWindow>,
    /// Open windows, least recently opened first.
    open_order: Vec<UiWindowHandle>,
    /// Bumped on every open/close, so the input layer can react to changes.
    generation: u64,
}

impl WindowTable {
    fn find(&self, id: &str) -> Option<UiWindowHandle> {
        self.windows
            .iter()
            .find(|(_, w)| w.spec.id == id)
            .map(|(h, _)| *h)
    }
    fn set_open(&mut self, handle: UiWindowHandle, open: bool) {
        let was_open = self.open_order.contains(&handle);
        if open == was_open {
            return;
        }
        if open {
            self.open_order.push(handle);
        } else {
            self.open_order.retain(|h| *h != handle);
        }
        self.generation += 1;
    }
}

struct OverlayPanel {
    handle: UiPanelHandle,
    mod_id: String,
    title: String,
    draw_cb: UiDrawCallback,
}

/// Thread-safe overlay panel, keybind and menu-listener registry implementing [`FableUiBridge`].
///
/// This is host-owned state (FableExt draws the overlay itself), so it is real in release
/// builds and does not depend on any engine signature.
pub struct OverlayUiRegistry {
    overlay_enabled: AtomicBool,
    escape_suppressed: AtomicBool,
    next_panel_id: AtomicU64,
    next_listener_id: AtomicU64,
    panels: RwLock<BTreeMap<UiPanelHandle, OverlayPanel>>,
    input_capture: RwLock<InputCaptureState>,
    menu_listeners: RwLock<BTreeMap<CallbackHandle, MenuEventCallback>>,
    keybinds: RwLock<BTreeMap<(String, String), KeybindDescriptor>>,
    next_window_id: AtomicU64,
    windows: RwLock<WindowTable>,
    pending_key_presses:
        std::sync::Mutex<std::collections::VecDeque<(u16, u16, fablex_sdk::Modifiers)>>,
    plugin_input: PluginInput,
    /// `(typing into a window, mouse on a window)` as of the last drawn frame.
    window_focus: [AtomicBool; 2],
}

impl Default for OverlayUiRegistry {
    fn default() -> Self {
        Self {
            overlay_enabled: AtomicBool::new(true),
            escape_suppressed: AtomicBool::new(false),
            next_panel_id: AtomicU64::new(1),
            next_listener_id: AtomicU64::new(1),
            panels: RwLock::new(BTreeMap::new()),
            input_capture: RwLock::new(InputCaptureState::default()),
            menu_listeners: RwLock::new(BTreeMap::new()),
            keybinds: RwLock::new(BTreeMap::new()),
            next_window_id: AtomicU64::new(1),
            windows: RwLock::new(WindowTable::default()),
            pending_key_presses: std::sync::Mutex::new(std::collections::VecDeque::new()),
            plugin_input: PluginInput::default(),
            window_focus: [AtomicBool::new(false), AtomicBool::new(false)],
        }
    }
}

impl fmt::Debug for OverlayUiRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OverlayUiRegistry")
            .field(
                "overlay_enabled",
                &self.overlay_enabled.load(Ordering::Acquire),
            )
            .field("panels", &read_lock(&self.panels).len())
            .field("menu_listeners", &read_lock(&self.menu_listeners).len())
            .field("keybinds", &read_lock(&self.keybinds).len())
            .field("windows", &read_lock(&self.windows).windows.len())
            .finish()
    }
}

impl OverlayUiRegistry {
    /// Enables or disables the DX12 overlay (when `false`, triggers `FX-E310`).
    pub fn set_overlay_enabled(&self, enabled: bool) {
        self.overlay_enabled.store(enabled, Ordering::Release);
    }

    /// Returns the count of currently registered overlay panels.
    #[must_use]
    pub fn panel_count(&self) -> usize {
        read_lock(&self.panels).len()
    }

    /// Returns the count of currently subscribed native menu event listeners.
    #[must_use]
    pub fn menu_listener_count(&self) -> usize {
        read_lock(&self.menu_listeners).len()
    }

    /// Returns registered panel titles in deterministic handle order.
    #[must_use]
    pub fn panel_titles(&self) -> Vec<String> {
        read_lock(&self.panels)
            .values()
            .map(|p| p.title.clone())
            .collect()
    }

    /// Returns `(handle, mod_id, title)` tuples for all registered panels in handle order.
    #[must_use]
    pub fn registered_panels(&self) -> Vec<(UiPanelHandle, String, String)> {
        read_lock(&self.panels)
            .values()
            .map(|p| (p.handle, p.mod_id.clone(), p.title.clone()))
            .collect()
    }

    /// Renders one overlay frame by invoking all registered panels outside the lock.
    ///
    /// Does nothing when the overlay is disabled (`FX-E310` safe mode).
    pub fn render_frame(&self, ctx: &mut UiDrawContext) {
        let _ = self.render_frame_active_titles(ctx);
    }

    /// Renders one overlay frame and returns the titles of only those panels that emitted at
    /// least one draw command during this frame.
    ///
    /// Panels such as `FableExt Notices` stay registered with zero active lines; omitting
    /// silent panels prevents drawing an empty corner window and allows the DX12 overlay to
    /// skip GPU submission when nothing is visible.
    pub fn render_frame_active_titles(&self, ctx: &mut UiDrawContext) -> Vec<String> {
        if !self.is_overlay_enabled() {
            return Vec::new();
        }
        let panels: Vec<(String, UiDrawCallback)> = read_lock(&self.panels)
            .values()
            .map(|p| (p.title.clone(), p.draw_cb.clone()))
            .collect();
        let mut active_titles = Vec::new();
        for (title, cb) in panels {
            let before = ctx.commands.len();
            cb(ctx);
            if ctx.commands.len() > before {
                active_titles.push(title);
            }
        }
        active_titles
    }

    /// Dispatches a native menu event to all registered listeners outside the lock.
    pub fn emit_menu_event(&self, event: &MenuEvent) {
        let listeners: Vec<MenuEventCallback> =
            read_lock(&self.menu_listeners).values().cloned().collect();
        for listener in listeners {
            listener(event);
        }
    }

    /// Returns a deterministic snapshot of all registered `(mod_id, keybind_id) -> KeybindDescriptor`.
    #[must_use]
    pub fn registered_keybinds(&self) -> BTreeMap<(String, String), KeybindDescriptor> {
        read_lock(&self.keybinds).clone()
    }

    // ------------------------------------------------------------------------
    // Interactive windows
    // ------------------------------------------------------------------------

    /// Registers an interactive window drawn through [`crate::WidgetUi`] (`0.x-experimental`).
    ///
    /// Window ids are global: a second window with the same id is refused. A toggle key
    /// already used by another window is refused too, so two mods cannot fight over a key.
    pub fn register_window(
        &self,
        mod_id: &str,
        spec: WindowSpec,
        draw_cb: WindowDrawCallback,
    ) -> BridgeResult<UiWindowHandle> {
        if !self.is_overlay_enabled() {
            return Err(BridgeError::OverlayDisabled {
                reason: "overlay disabled via safe mode".to_owned(),
            });
        }
        validate_mod_id(mod_id).map_err(|e| BridgeError::InvalidArgument {
            param: "mod_id",
            reason: e.to_string(),
        })?;
        validate_window_id(&spec.id).map_err(|reason| BridgeError::InvalidArgument {
            param: "spec.id",
            reason,
        })?;
        validate_non_empty("spec.title", &spec.title)?;
        if spec
            .toggle_key
            .is_some_and(|k| k == KeyChord::key(vk::ESCAPE))
        {
            return Err(BridgeError::InvalidArgument {
                param: "spec.toggle_key",
                reason: "Escape is reserved for closing windows".to_owned(),
            });
        }
        let mut table = write_lock(&self.windows);
        if table.find(&spec.id).is_some() {
            return Err(BridgeError::InvalidArgument {
                param: "spec.id",
                reason: format!("a window with id '{}' is already registered", spec.id),
            });
        }
        if let Some(key) = spec.toggle_key {
            if let Some(other) = table
                .windows
                .values()
                .find(|w| w.spec.toggle_key == Some(key))
            {
                return Err(BridgeError::InvalidArgument {
                    param: "spec.toggle_key",
                    reason: format!("{key} already toggles window '{}'", other.spec.id),
                });
            }
        }
        let handle = UiWindowHandle(next_id(&self.next_window_id));
        let open = spec.initially_open;
        table.windows.insert(
            handle,
            OverlayWindow {
                mod_id: mod_id.to_owned(),
                spec,
                draw_cb,
            },
        );
        if open {
            table.set_open(handle, true);
        }
        Ok(handle)
    }

    /// Removes a window registered with [`Self::register_window`].
    pub fn unregister_window(&self, handle: UiWindowHandle) -> BridgeResult<()> {
        let mut table = write_lock(&self.windows);
        if table.windows.remove(&handle).is_none() {
            return Err(BridgeError::UnknownHandle {
                kind: "ui_window",
                handle: handle.raw(),
            });
        }
        table.set_open(handle, false);
        Ok(())
    }

    /// Opens or closes a window by id.
    pub fn set_window_open(&self, id: &str, open: bool) -> BridgeResult<()> {
        let mut table = write_lock(&self.windows);
        let handle = table.find(id).ok_or_else(|| unknown_window(id))?;
        table.set_open(handle, open);
        Ok(())
    }

    /// Toggles a window by id; returns whether it is now open.
    pub fn toggle_window(&self, id: &str) -> BridgeResult<bool> {
        let mut table = write_lock(&self.windows);
        let handle = table.find(id).ok_or_else(|| unknown_window(id))?;
        let open = !table.open_order.contains(&handle);
        table.set_open(handle, open);
        Ok(open)
    }

    /// `true` when the window with this id is registered and open.
    #[must_use]
    pub fn is_window_open(&self, id: &str) -> bool {
        let table = read_lock(&self.windows);
        table
            .find(id)
            .is_some_and(|h| table.open_order.contains(&h))
    }

    /// `true` when any interactive window is open.
    #[must_use]
    pub fn any_window_open(&self) -> bool {
        !read_lock(&self.windows).open_order.is_empty()
    }

    /// Closes every window (used when the overlay stops drawing, so input is never left
    /// captured behind an invisible window).
    pub fn close_all_windows(&self) {
        let mut table = write_lock(&self.windows);
        if !table.open_order.is_empty() {
            table.open_order.clear();
            table.generation += 1;
        }
    }

    /// Counter bumped on every window open/close.
    #[must_use]
    pub fn window_generation(&self) -> u64 {
        read_lock(&self.windows).generation
    }

    /// Ids of all registered windows with their toggle keys, in handle order.
    #[must_use]
    pub fn registered_windows(&self) -> Vec<(String, String, Option<KeyChord>)> {
        read_lock(&self.windows)
            .windows
            .values()
            .map(|w| (w.mod_id.clone(), w.spec.id.clone(), w.spec.toggle_key))
            .collect()
    }

    /// Open windows in draw order (least recently opened first, so the newest is on top).
    #[must_use]
    pub fn open_windows(&self) -> Vec<OpenWindow> {
        let table = read_lock(&self.windows);
        table
            .open_order
            .iter()
            .filter_map(|h| {
                table.windows.get(h).map(|w| OpenWindow {
                    handle: *h,
                    mod_id: w.mod_id.clone(),
                    spec: w.spec.clone(),
                    draw_cb: w.draw_cb.clone(),
                })
            })
            .collect()
    }

    /// Sets whether Escape should pass through to the active window instead of closing it
    /// (for example while a keybind widget is actively capturing a key).
    pub fn set_escape_suppressed(&self, suppressed: bool) {
        self.escape_suppressed.store(suppressed, Ordering::Release);
    }

    /// Returns whether Escape-to-close is temporarily suppressed by an active window widget.
    #[must_use]
    pub fn is_escape_suppressed(&self) -> bool {
        self.escape_suppressed.load(Ordering::Acquire)
    }

    /// Routes a key press from the input layer. Returns `true` when the key was used
    /// (a window toggled, or Escape closed the newest window) and must not reach the game.
    ///
    /// `vk_code` and `scan` come from the key message; `mods` are the modifiers held.
    pub fn handle_key(&self, vk_code: u16, scan: u16, mods: fablex_sdk::Modifiers) -> bool {
        if !self.is_overlay_enabled() {
            return false;
        }
        {
            let mut table = write_lock(&self.windows);
            if vk_code == vk::ESCAPE && mods.is_empty() {
                if self.is_escape_suppressed() {
                    return false;
                }
                let top = table.open_order.last().copied();
                if let Some(top) = top {
                    if table
                        .windows
                        .get(&top)
                        .is_some_and(|w| w.spec.close_on_escape)
                    {
                        table.set_open(top, false);
                        return true;
                    }
                }
                return false;
            }
            let hit = table
                .windows
                .iter()
                .find(|(_, w)| {
                    w.spec
                        .toggle_key
                        .is_some_and(|k| k.matches(vk_code, scan, mods))
                })
                .map(|(h, _)| *h);
            if let Some(h) = hit {
                let open = !table.open_order.contains(&h);
                table.set_open(h, open);
                return true;
            }
        }
        if !self.effective_capture().keyboard {
            const MAX_PENDING_KEYS: usize = 64;
            let mut q = self
                .pending_key_presses
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if q.len() >= MAX_PENDING_KEYS {
                q.pop_front();
            }
            q.push_back((vk_code, scan, mods));
        }
        false
    }

    /// Drains non-captured key presses observed since the previous frame for frame-thread
    /// mod keybind dispatch (`fablex.input.on_keybind`).
    #[must_use]
    pub fn drain_pending_key_presses(&self) -> Vec<(u16, u16, fablex_sdk::Modifiers)> {
        let mut q = self
            .pending_key_presses
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        q.drain(..).collect()
    }

    /// Keyboard and mouse as native plugins read and capture them.
    #[must_use]
    pub fn plugin_input(&self) -> &PluginInput {
        &self.plugin_input
    }

    /// Set by the renderer after each frame: whether the player is typing into a window, and
    /// whether the mouse is on one (or dragging something that began on one).
    pub fn set_window_focus(&self, typing: bool, mouse_on_window: bool) {
        self.window_focus[0].store(typing, Ordering::Release);
        self.window_focus[1].store(mouse_on_window, Ordering::Release);
    }

    /// Starts an input frame for native plugins. Call once per tick, before they run.
    pub fn begin_input_frame(&self) {
        let mut windows = WindowInputUse::default();
        {
            let table = read_lock(&self.windows);
            for w in table.open_order.iter().filter_map(|h| table.windows.get(h)) {
                if w.spec.captures_input.keyboard {
                    windows.keyboard_owners.push(w.mod_id.clone());
                }
                if w.spec.captures_input.mouse {
                    windows.mouse_owners.push(w.mod_id.clone());
                }
            }
            // With no window open, the last drawn frame's answer is out of date.
            if !table.open_order.is_empty() {
                windows.typing = self.window_focus[0].load(Ordering::Acquire);
                windows.mouse_on_window = self.window_focus[1].load(Ordering::Acquire);
            }
        }
        self.plugin_input.begin_frame(Instant::now(), &windows);
    }

    /// `true` when the overlay should draw a cursor while the mouse is captured: always for a
    /// window, and for a mod unless it asked to hide it.
    #[must_use]
    pub fn wants_cursor(&self) -> bool {
        let table = read_lock(&self.windows);
        read_lock(&self.input_capture).mouse
            || table
                .open_order
                .iter()
                .filter_map(|h| table.windows.get(h))
                .any(|w| w.spec.captures_input.mouse)
            || self.plugin_input.wants_cursor()
    }

    /// `true` while a native plugin keeps the cursor in place.
    #[must_use]
    pub fn holds_cursor(&self) -> bool {
        self.is_overlay_enabled() && self.plugin_input.holds_cursor_at(Instant::now())
    }

    /// Input the game must not see right now: what mods requested with
    /// [`FableUiBridge::set_input_capture`] plus what every open window and
    /// every native plugin ([`Self::plugin_input`]) captures.
    #[must_use]
    pub fn effective_capture(&self) -> InputCaptureState {
        if !self.is_overlay_enabled() {
            return InputCaptureState::default();
        }
        let mut cap = *read_lock(&self.input_capture);
        let table = read_lock(&self.windows);
        for h in &table.open_order {
            if let Some(w) = table.windows.get(h) {
                cap.keyboard |= w.spec.captures_input.keyboard;
                cap.mouse |= w.spec.captures_input.mouse;
                cap.gamepad |= w.spec.captures_input.gamepad;
            }
        }
        let mods = self.plugin_input.capture_at(Instant::now());
        cap.keyboard |= mods.keyboard;
        cap.mouse |= mods.mouse;
        cap
    }
}

fn unknown_window(id: &str) -> BridgeError {
    BridgeError::InvalidArgument {
        param: "id",
        reason: format!("no window with id '{id}' is registered"),
    }
}

impl FableUiBridge for OverlayUiRegistry {
    fn is_overlay_enabled(&self) -> bool {
        self.overlay_enabled.load(Ordering::Acquire)
    }

    fn register_panel(
        &self,
        mod_id: &str,
        title: &str,
        draw_cb: UiDrawCallback,
    ) -> BridgeResult<UiPanelHandle> {
        if !self.is_overlay_enabled() {
            return Err(BridgeError::OverlayDisabled {
                reason: "overlay disabled via safe mode".to_owned(),
            });
        }
        validate_mod_id(mod_id).map_err(|e| BridgeError::InvalidArgument {
            param: "mod_id",
            reason: e.to_string(),
        })?;
        validate_non_empty("title", title)?;

        let handle = UiPanelHandle(next_id(&self.next_panel_id));
        write_lock(&self.panels).insert(
            handle,
            OverlayPanel {
                handle,
                mod_id: mod_id.to_owned(),
                title: title.to_owned(),
                draw_cb,
            },
        );
        Ok(handle)
    }

    fn unregister_panel(&self, handle: UiPanelHandle) -> BridgeResult<()> {
        let removed = write_lock(&self.panels).remove(&handle);
        if removed.is_some() {
            Ok(())
        } else {
            Err(BridgeError::UnknownHandle {
                kind: "ui_panel",
                handle: handle.raw(),
            })
        }
    }

    fn set_input_capture(&self, capture: InputCaptureState) -> BridgeResult<()> {
        *write_lock(&self.input_capture) = capture;
        Ok(())
    }

    fn input_capture(&self) -> InputCaptureState {
        *read_lock(&self.input_capture)
    }

    fn subscribe_menu_event(&self, cb: MenuEventCallback) -> BridgeResult<CallbackHandle> {
        let handle = CallbackHandle(next_id(&self.next_listener_id));
        write_lock(&self.menu_listeners).insert(handle, cb);
        Ok(handle)
    }

    fn unsubscribe_menu_event(&self, handle: CallbackHandle) -> BridgeResult<()> {
        let removed = write_lock(&self.menu_listeners).remove(&handle);
        if removed.is_some() {
            Ok(())
        } else {
            Err(BridgeError::UnknownHandle {
                kind: "menu_listener",
                handle: handle.raw(),
            })
        }
    }

    fn register_keybind(&self, mod_id: &str, keybind: &KeybindDescriptor) -> BridgeResult<()> {
        validate_mod_id(mod_id).map_err(|e| BridgeError::InvalidArgument {
            param: "mod_id",
            reason: e.to_string(),
        })?;
        keybind
            .validate()
            .map_err(|e| BridgeError::InvalidArgument {
                param: "keybind",
                reason: e.to_string(),
            })?;
        write_lock(&self.keybinds).insert((mod_id.to_owned(), keybind.id.clone()), keybind.clone());
        Ok(())
    }
}

#[cfg(test)]
mod window_tests {
    use super::*;
    use crate::widgets::{RecordingUi, WidgetUi};
    use fablex_sdk::Modifiers;
    use std::sync::Arc;

    fn spec(id: &str, key: &str) -> WindowSpec {
        let mut s = WindowSpec::interactive(id, "Title");
        s.toggle_key = Some(KeyChord::parse(key).unwrap());
        s
    }

    fn noop() -> WindowDrawCallback {
        Arc::new(|ui: &mut dyn WidgetUi| ui.text("hi"))
    }

    #[test]
    fn hotkey_toggles_and_escape_closes_newest() {
        let reg = OverlayUiRegistry::default();
        reg.register_window("fablex", spec("fablex.console", "Grave"), noop())
            .unwrap();
        reg.register_window("mcm", spec("fablex.settings", "F10"), noop())
            .unwrap();
        assert_eq!(reg.effective_capture(), InputCaptureState::default());

        assert!(reg.handle_key(vk::OEM_3, 0x29, Modifiers::empty()));
        assert!(reg.is_window_open("fablex.console"));
        assert!(reg.effective_capture().keyboard);
        assert!(reg.handle_key(vk::F1 + 9, 0, Modifiers::empty()));
        let order: Vec<String> = reg.open_windows().into_iter().map(|w| w.spec.id).collect();
        assert_eq!(order, ["fablex.console", "fablex.settings"]);

        // Escape closes the newest first.
        assert!(reg.handle_key(vk::ESCAPE, 0x01, Modifiers::empty()));
        assert!(!reg.is_window_open("fablex.settings"));
        assert!(reg.is_window_open("fablex.console"));
        assert!(reg.handle_key(vk::ESCAPE, 0x01, Modifiers::empty()));
        assert!(!reg.any_window_open());
        // Nothing open: Escape goes to the game.
        assert!(!reg.handle_key(vk::ESCAPE, 0x01, Modifiers::empty()));
        // Modifiers must match exactly.
        assert!(!reg.handle_key(vk::OEM_3, 0x29, Modifiers::SHIFT));
        assert!(!reg.handle_key(u16::from(b'W'), 0x11, Modifiers::empty()));
    }

    #[test]
    fn refuses_duplicates_and_escape_binding() {
        let reg = OverlayUiRegistry::default();
        reg.register_window("fablex", spec("fablex.console", "F1"), noop())
            .unwrap();
        assert!(reg
            .register_window("other", spec("fablex.console", "F2"), noop())
            .is_err());
        assert!(reg
            .register_window("other", spec("other.window", "F1"), noop())
            .is_err());
        assert!(reg
            .register_window("other", spec("other.window", "Escape"), noop())
            .is_err());
        assert!(reg
            .register_window("other", spec("Bad Id", "F3"), noop())
            .is_err());
    }

    #[test]
    fn disabled_overlay_never_captures() {
        let reg = OverlayUiRegistry::default();
        let mut s = spec("fablex.console", "F1");
        s.initially_open = true;
        reg.register_window("fablex", s, noop()).unwrap();
        assert!(reg.effective_capture().mouse);
        reg.set_overlay_enabled(false);
        assert_eq!(reg.effective_capture(), InputCaptureState::default());
        assert!(!reg.handle_key(vk::F1, 0, Modifiers::empty()));
        reg.set_overlay_enabled(true);
        reg.close_all_windows();
        assert_eq!(reg.effective_capture(), InputCaptureState::default());
    }

    #[test]
    fn unregister_closes_and_draws() {
        let reg = OverlayUiRegistry::default();
        let h = reg
            .register_window("fablex", spec("fablex.console", "F1"), noop())
            .unwrap();
        reg.set_window_open("fablex.console", true).unwrap();
        let mut ui = RecordingUi::new();
        for w in reg.open_windows() {
            (w.draw_cb)(&mut ui);
        }
        assert!(ui.drew("text:hi"));
        let gen = reg.window_generation();
        reg.unregister_window(h).unwrap();
        assert!(!reg.any_window_open());
        assert!(reg.window_generation() > gen);
        assert!(reg.set_window_open("fablex.console", true).is_err());
    }

    #[test]
    fn render_frame_active_titles_omits_silent_panels() {
        let reg = OverlayUiRegistry::default();
        reg.register_panel("fablex_notices", "FableExt Notices", Arc::new(|_ctx| {}))
            .unwrap();
        reg.register_panel(
            "active_mod",
            "Active HUD",
            Arc::new(|ctx| ctx.commands.push("FPS: 60".to_owned())),
        )
        .unwrap();

        let mut ctx = UiDrawContext {
            frame_index: 1,
            viewport_width: 1920,
            viewport_height: 1080,
            hdr_active: false,
            commands: Vec::new(),
        };
        let active = reg.render_frame_active_titles(&mut ctx);
        assert_eq!(active, vec!["Active HUD"]);
        assert_eq!(ctx.commands, vec!["FPS: 60"]);
        // Existing `panel_titles()` still lists all registered panels.
        assert_eq!(reg.panel_titles().len(), 2);
    }

    #[test]
    fn escape_suppression_keeps_window_open_for_keybind_capture() {
        let reg = OverlayUiRegistry::default();
        reg.register_window("fablex", spec("fablex.settings", "F10"), noop())
            .unwrap();
        reg.set_window_open("fablex.settings", true).unwrap();

        reg.set_escape_suppressed(true);
        assert!(!reg.handle_key(vk::ESCAPE, 0, Modifiers::empty()));
        assert!(reg.is_window_open("fablex.settings"));

        reg.set_escape_suppressed(false);
        assert!(reg.handle_key(vk::ESCAPE, 0, Modifiers::empty()));
        assert!(!reg.is_window_open("fablex.settings"));
    }

    #[test]
    fn plugin_capture_joins_window_capture_and_windows_come_first() {
        use crate::plugin_input::InputSignal;
        use fablex_abi::{FABLEX_INPUT_HIDE_CURSOR, FABLEX_INPUT_KEYBOARD, FABLEX_INPUT_MOUSE};
        let reg = OverlayUiRegistry::default();
        let input = reg.plugin_input();
        input.set_available(true);
        reg.begin_input_frame();
        input
            .set_capture("editor", FABLEX_INPUT_MOUSE | FABLEX_INPUT_HIDE_CURSOR)
            .unwrap();
        let cap = reg.effective_capture();
        assert!(cap.mouse && !cap.keyboard);
        assert!(!reg.wants_cursor());

        // The mod's own window: the mod keeps the mouse, except on the window.
        reg.register_window("editor", spec("editor.tools", "F7"), noop())
            .unwrap();
        reg.set_window_focus(true, true);
        reg.begin_input_frame();
        assert_eq!(input.state("editor").unwrap().blocked, 0, "closed");
        reg.set_window_open("editor.tools", true).unwrap();
        assert!(reg.wants_cursor() && reg.effective_capture().keyboard);
        reg.set_window_focus(false, true);
        reg.begin_input_frame();
        assert_eq!(input.state("editor").unwrap().blocked, FABLEX_INPUT_MOUSE);

        // Another window on top takes both.
        reg.register_window("fablex", spec("fablex.console", "Grave"), noop())
            .unwrap();
        reg.set_window_open("fablex.console", true).unwrap();
        reg.set_window_focus(false, false);
        input.push(InputSignal::Key {
            vk: 0x41,
            down: true,
        });
        reg.begin_input_frame();
        let s = input.state("editor").unwrap();
        assert_eq!(s.blocked, FABLEX_INPUT_KEYBOARD | FABLEX_INPUT_MOUSE);
        assert_eq!(s.keys_down, [0; 4]);
    }
}
