//! Optional in-game mod settings menu (MCM-style) for FableExt.
//!
//! Every mod that ships a `config.ui.toml` gets a page: toggles, sliders, drop-downs, text
//! fields and key bindings, grouped into the pages and sections the file declares. Changes
//! are validated against the file, saved to the player's override in
//! `FableExtMods/_config/<mod_id>.toml`, and announced to the mod through
//! `fablex.config.on_change` so it can react without a restart.
//!
//! The menu is an overlay window (hotkey F10 by default) drawn through
//! [`fablex_bridge_api::WidgetUi`]. Nothing in the core runtime depends on this crate: the
//! runtime installs it only when the overlay is on and `[settings_menu] enabled` is not
//! `false`, and it uses only public host APIs, so it can later move into its own plugin.
//!
//! Native pause-menu integration is behind [`PauseMenuAdapter`]; see [`pause_menu`].

#![deny(missing_docs)]

pub mod backend;
pub mod menu;
pub mod pause_menu;
pub mod strings;

use std::sync::{Arc, Weak};

use fablex_bridge_api::{
    BridgeResult, CallbackHandle, FableUiBridge, InputCaptureState, KeyChord, MenuEventKind,
    OverlayUiRegistry, UiWindowHandle, WidgetUi, WindowSpec,
};

pub use backend::{ModStatusEntry, ModStatusKind, SettingsBackend};
pub use menu::{SettingsMenu, MOD_STATUS_ITEM_ID};
pub use pause_menu::{
    choose_attachment, PauseMenuAdapter, PauseMenuAttachment, PauseMenuEntry, PauseMenuError,
    PauseMenuMode, PauseMenuSelect,
};
pub use strings::MenuStrings;

/// Overlay window id of the settings menu.
pub const WINDOW_ID: &str = "fablex.settings";
/// Overlay window id of the "Mod Settings: F10" line shown over the pause menu.
pub const HINT_WINDOW_ID: &str = "fablex.settings.hint";
/// Mod id the windows are registered under.
pub const OWNER_ID: &str = "fablex";
/// Default hotkey.
pub const DEFAULT_HOTKEY: &str = "F10";

/// `[settings_menu]` options from `FableExtMods/_config/fablex.toml`.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MenuOptions {
    /// Install the menu at all (default `true`; it also needs `[ui] overlay_enabled`).
    pub enabled: bool,
    /// Key chord that opens and closes the menu (`"F10"`, `"Ctrl+M"`); empty = no hotkey.
    pub hotkey: String,
    /// How to attach to the game's pause screen.
    pub pause_menu: PauseMenuMode,
    /// Native menu ids that count as the pause screen, for the overlay hint. A native
    /// adapter adds its own; this is for testing on other games and for overriding.
    pub pause_menu_ids: Vec<String>,
    /// Close the settings window when the pause menu closes (default `true`).
    pub close_with_pause_menu: bool,
    /// Active UI language tag from `[ui] language` in `fablex.toml` (defaults to system UI language, `#285`).
    #[serde(skip)]
    pub language: Option<String>,
}

impl Default for MenuOptions {
    fn default() -> Self {
        Self {
            enabled: true,
            hotkey: DEFAULT_HOTKEY.to_owned(),
            pause_menu: PauseMenuMode::Auto,
            pause_menu_ids: Vec::new(),
            close_with_pause_menu: true,
            language: None,
        }
    }
}

impl MenuOptions {
    /// Reads the `[settings_menu]` table (and `[ui] language`, `#285`) of a parsed `fablex.toml`.
    /// A malformed table is reported and replaced by the defaults, so a typo never removes the menu silently.
    pub fn from_fablex_toml(root: Option<&toml::Value>) -> (Self, Option<String>) {
        let ui_lang = root
            .and_then(|r| r.get("ui"))
            .and_then(|u| u.get("language"))
            .and_then(toml::Value::as_str)
            .and_then(fablex_sdk::normalize_language_tag);
        let Some(table) = root.and_then(|r| r.get("settings_menu")) else {
            let d = Self {
                language: ui_lang,
                ..Self::default()
            };
            return (d, None);
        };
        match table.clone().try_into::<Self>() {
            Ok(mut o) => {
                o.language = ui_lang;
                (o, None)
            }
            Err(e) => {
                let d = Self {
                    language: ui_lang,
                    ..Self::default()
                };
                (
                    d,
                    Some(format!("[settings_menu] in fablex.toml ignored: {e}")),
                )
            }
        }
    }

    /// Parsed hotkey; `Ok(None)` when it is empty.
    pub fn hotkey_chord(&self) -> Result<Option<KeyChord>, String> {
        if self.hotkey.trim().is_empty() {
            return Ok(None);
        }
        KeyChord::parse(&self.hotkey)
            .map(Some)
            .map_err(|e| e.to_string())
    }
}

/// A menu registered with the overlay. Dropping it removes the windows and hooks.
pub struct InstalledMenu {
    registry: Weak<OverlayUiRegistry>,
    menu: Arc<SettingsMenu>,
    window: UiWindowHandle,
    hint: Option<UiWindowHandle>,
    listener: Option<CallbackHandle>,
    adapter: Option<Arc<dyn PauseMenuAdapter>>,
    attachment: PauseMenuAttachment,
    hotkey: Option<KeyChord>,
}

impl std::fmt::Debug for InstalledMenu {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstalledMenu")
            .field("window", &self.window)
            .field("hint", &self.hint)
            .field("attachment", &self.attachment)
            .field("hotkey", &self.hotkey)
            .finish_non_exhaustive()
    }
}

impl InstalledMenu {
    /// How the menu attached to the pause screen.
    #[must_use]
    pub fn attachment(&self) -> &PauseMenuAttachment {
        &self.attachment
    }

    /// The menu itself (to preselect a mod, for example).
    #[must_use]
    pub fn menu(&self) -> &Arc<SettingsMenu> {
        &self.menu
    }

    /// The hotkey in effect, if any.
    #[must_use]
    pub fn hotkey(&self) -> Option<KeyChord> {
        self.hotkey
    }
}

impl Drop for InstalledMenu {
    fn drop(&mut self) {
        if let Some(a) = &self.adapter {
            a.uninstall();
        }
        if let Some(reg) = self.registry.upgrade() {
            if let Some(l) = self.listener {
                let _ = reg.unsubscribe_menu_event(l);
            }
            if let Some(h) = self.hint {
                let _ = reg.unregister_window(h);
            }
            let _ = reg.unregister_window(self.window);
        }
    }
}

/// Registers the settings menu with the overlay.
///
/// Errors when the overlay is disabled or the window cannot be registered (another window
/// owns the id). A hotkey another window already uses is dropped with a warning rather
/// than failing, so the pause-menu route still works.
pub fn install(
    registry: &Arc<OverlayUiRegistry>,
    backend: Arc<dyn SettingsBackend>,
    options: &MenuOptions,
    adapter: Option<Arc<dyn PauseMenuAdapter>>,
) -> BridgeResult<InstalledMenu> {
    let strings = MenuStrings::for_language(options.language.as_deref());
    let menu = Arc::new(SettingsMenu::with_language(
        backend,
        options.language.as_deref(),
    ));
    let hotkey = match options.hotkey_chord() {
        Ok(k) => k,
        Err(e) => {
            tracing::warn!(error = %e, "settings menu hotkey invalid; using {DEFAULT_HOTKEY}");
            KeyChord::parse(DEFAULT_HOTKEY).ok()
        }
    };

    let draw_menu = Arc::clone(&menu);
    let cb: fablex_bridge_api::WindowDrawCallback =
        Arc::new(move |ui: &mut dyn WidgetUi| draw_menu.draw(ui));
    let mut spec = WindowSpec::interactive(WINDOW_ID, strings.window_title);
    spec.default_size = [0.62, 0.7];
    spec.default_pos = [0.19, 0.15];
    spec.toggle_key = hotkey;
    let (window, hotkey) = match registry.register_window(OWNER_ID, spec.clone(), Arc::clone(&cb)) {
        Ok(h) => (h, hotkey),
        Err(e) if hotkey.is_some() => {
            tracing::warn!(error = %e, "settings menu hotkey unavailable; menu reachable from the pause screen only");
            spec.toggle_key = None;
            (registry.register_window(OWNER_ID, spec, cb)?, None)
        }
        Err(e) => return Err(e),
    };

    let attachment = choose_attachment(options.pause_menu, adapter.as_deref());
    let mut installed = InstalledMenu {
        registry: Arc::downgrade(registry),
        menu,
        window,
        hint: None,
        listener: None,
        adapter: None,
        attachment: attachment.clone(),
        hotkey,
    };

    let mut pause_ids = options.pause_menu_ids.clone();
    if let Some(a) = &adapter {
        pause_ids.extend(a.pause_menu_ids());
    }

    match attachment {
        PauseMenuAttachment::Native(_) => {
            let a = adapter.expect("native attachment implies an adapter");
            let weak = Arc::downgrade(registry);
            let entry = PauseMenuEntry {
                label: strings.window_title.to_owned(),
                hotkey_hint: hotkey.map(|k| k.to_string()),
            };
            let on_select: PauseMenuSelect = Arc::new(move || {
                if let Some(reg) = weak.upgrade() {
                    let _ = reg.set_window_open(WINDOW_ID, true);
                }
            });
            match a.install(&entry, on_select) {
                Ok(()) => installed.adapter = Some(a),
                Err(e) => {
                    tracing::warn!(adapter = a.name(), error = %e, "native pause menu entry failed; using the overlay hint");
                    a.uninstall();
                    installed.attachment = PauseMenuAttachment::OverlayHint;
                    installed.hint = Some(register_hint(registry, hotkey, strings)?);
                }
            }
        }
        PauseMenuAttachment::OverlayHint => {
            installed.hint = Some(register_hint(registry, hotkey, strings)?);
        }
        PauseMenuAttachment::HotkeyOnly => {}
    }

    if !pause_ids.is_empty() && installed.attachment != PauseMenuAttachment::HotkeyOnly {
        let weak = Arc::downgrade(registry);
        let show_hint = installed.hint.is_some();
        let close_with_pause = options.close_with_pause_menu;
        let menu_for_close = Arc::clone(&installed.menu);
        let listener = registry.subscribe_menu_event(Arc::new(move |ev| {
            if !pause_ids.iter().any(|id| id == &ev.menu_id) {
                return;
            }
            let Some(reg) = weak.upgrade() else { return };
            match ev.kind {
                MenuEventKind::Opened => {
                    if show_hint {
                        let _ = reg.set_window_open(HINT_WINDOW_ID, true);
                    }
                }
                MenuEventKind::Closed => {
                    if show_hint {
                        let _ = reg.set_window_open(HINT_WINDOW_ID, false);
                    }
                    if close_with_pause && reg.is_window_open(WINDOW_ID) {
                        let _ = reg.set_window_open(WINDOW_ID, false);
                        menu_for_close.reset_transient_state();
                    }
                }
            }
        }))?;
        installed.listener = Some(listener);
    }

    Ok(installed)
}

fn register_hint(
    registry: &Arc<OverlayUiRegistry>,
    hotkey: Option<KeyChord>,
    strings: MenuStrings,
) -> BridgeResult<UiWindowHandle> {
    let text = match hotkey {
        Some(k) => format!("{} {k}", strings.hint_press_prefix),
        None => strings.hint_no_hotkey.to_owned(),
    };
    let mut spec = WindowSpec::interactive(HINT_WINDOW_ID, "FableExt");
    spec.captures_input = InputCaptureState::default();
    spec.close_on_escape = false;
    spec.default_size = [0.2, 0.05];
    spec.default_pos = [0.02, 0.92];
    registry.register_window(
        OWNER_ID,
        spec,
        Arc::new(move |ui: &mut dyn WidgetUi| ui.text(&text)),
    )
}
