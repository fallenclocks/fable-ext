//! Localized built-in UI strings for FableExt's settings menu (`#285`).
//!
//! Built-in menu chrome uses the exact same language tag and fallback chain as per-mod
//! `config.ui.<lang>.toml` sidecars (`fablex_sdk::language_fallback_chain`), defaulting to
//! English for any unmapped language or missing key.

/// Localized strings for FableExt's built-in settings menu chrome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MenuStrings {
    /// Window and pause-menu entry title.
    pub window_title: &'static str,
    /// Hint prefix when a hotkey is bound (`"<prefix> <key>"`).
    pub hint_press_prefix: &'static str,
    /// Hint when no hotkey is configured.
    pub hint_no_hotkey: &'static str,
    /// Empty-state text when no mod ships `config.ui.toml`.
    pub no_mods_with_settings: &'static str,
    /// Search box placeholder.
    pub search_hint: &'static str,
    /// Shown when the search filter hides all mods.
    pub nothing_matches: &'static str,
    /// Banner shown after changing a setting with `requires_restart = true`.
    pub restart_banner: &'static str,
    /// Page reset button label.
    pub reset_page_button: &'static str,
    /// Per-setting reset button label.
    pub reset_button: &'static str,
    /// Inline badge for settings with `requires_restart = true`.
    pub restart_badge: &'static str,
    /// Keybind capture button prompt.
    pub press_a_key: &'static str,
    /// Keybind capture cancel button.
    pub cancel: &'static str,
    /// Displayed for an unbound keybind.
    pub not_set: &'static str,
    /// Keybind conflict prefix (`"<prefix> <others>"`).
    pub also_used_by_prefix: &'static str,
}

/// Base English strings (always the fallback).
pub const EN: MenuStrings = MenuStrings {
    window_title: "Mod Settings",
    hint_press_prefix: "Mod Settings: press",
    hint_no_hotkey: "Mod Settings: no hotkey set ([settings_menu] hotkey in fablex.toml)",
    no_mods_with_settings:
        "No installed mod has settings yet. A mod gets a page here by shipping a config.ui.toml file.",
    search_hint: "Search mods and settings",
    nothing_matches: "Nothing matches.",
    restart_banner: "Some changes take effect after you restart the game.",
    reset_page_button: "Reset page to defaults",
    reset_button: "Reset",
    restart_badge: "(restart)",
    press_a_key: "Press a key...",
    cancel: "Cancel",
    not_set: "(not set)",
    also_used_by_prefix: "Also used by",
};

/// Built-in German (`de`) strings for FableExt's settings menu chrome.
pub const DE: MenuStrings = MenuStrings {
    window_title: "Mod-Einstellungen",
    hint_press_prefix: "Mod-Einstellungen: drücke",
    hint_no_hotkey:
        "Mod-Einstellungen: keine Taste festgelegt ([settings_menu] hotkey in fablex.toml)",
    no_mods_with_settings:
        "Noch keine installierte Mod hat Einstellungen. Eine Mod erhält hier eine Seite mit einer config.ui.toml-Datei.",
    search_hint: "Mods und Einstellungen durchsuchen",
    nothing_matches: "Keine Treffer.",
    restart_banner: "Einige Änderungen werden erst nach einem Neustart des Spiels wirksam.",
    reset_page_button: "Seite auf Standard zurücksetzen",
    reset_button: "Zurücksetzen",
    restart_badge: "(Neustart)",
    press_a_key: "Taste drücken...",
    cancel: "Abbrechen",
    not_set: "(nicht belegt)",
    also_used_by_prefix: "Auch verwendet von",
};

impl MenuStrings {
    /// Resolves built-in menu strings for `lang` using the same BCP-47 fallback chain as
    /// per-mod `config.ui.<lang>.toml` sidecars (`"de-AT"` -> `"de"` -> `"en"`).
    #[must_use]
    pub fn for_language(lang: Option<&str>) -> Self {
        let Some(tag) = lang else {
            return EN;
        };
        for candidate in fablex_sdk::language_fallback_chain(tag) {
            match candidate.as_str() {
                "de" => return DE,
                "en" => return EN,
                _ => {}
            }
        }
        EN
    }
}
