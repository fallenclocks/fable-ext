//! Host-owned overlay UI registry: panels, keybinds and menu listeners.
//!
//! FableExt draws its own ImGui overlay, so this registry does not touch game memory and is
//! used as-is by the live bridge. It used to live in `mock.rs` as `MockUiBridge`.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::RwLock;

use fablex_sdk::{validate_mod_id, KeybindDescriptor};

use crate::domains::{
    FableUiBridge, InputCaptureState, MenuEvent, MenuEventCallback, UiDrawCallback, UiDrawContext,
};
use crate::error::{BridgeError, BridgeResult};
use crate::types::{CallbackHandle, UiPanelHandle};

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
    next_panel_id: AtomicU64,
    next_listener_id: AtomicU64,
    panels: RwLock<BTreeMap<UiPanelHandle, OverlayPanel>>,
    input_capture: RwLock<InputCaptureState>,
    menu_listeners: RwLock<BTreeMap<CallbackHandle, MenuEventCallback>>,
    keybinds: RwLock<BTreeMap<(String, String), KeybindDescriptor>>,
}

impl Default for OverlayUiRegistry {
    fn default() -> Self {
        Self {
            overlay_enabled: AtomicBool::new(true),
            next_panel_id: AtomicU64::new(1),
            next_listener_id: AtomicU64::new(1),
            panels: RwLock::new(BTreeMap::new()),
            input_capture: RwLock::new(InputCaptureState::default()),
            menu_listeners: RwLock::new(BTreeMap::new()),
            keybinds: RwLock::new(BTreeMap::new()),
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
        if !self.is_overlay_enabled() {
            return;
        }
        let callbacks: Vec<UiDrawCallback> = read_lock(&self.panels)
            .values()
            .map(|p| p.draw_cb.clone())
            .collect();
        for cb in callbacks {
            cb(ctx);
        }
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
