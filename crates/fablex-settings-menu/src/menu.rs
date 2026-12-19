//! The settings window: a pinned **Mod Status** view and mod list on the left,
//! and the selected mod's pages (or live Mod Status dashboard) on the right.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use fablex_bridge_api::widgets::key_name;
use fablex_bridge_api::{reserved_key_uses, KeyChord, KeyUse, WidgetUi};
use fablex_script::ModSettings;
use fablex_sdk::config_ui::{Page, Setting, SettingKind};
use fablex_sdk::{get_dotted, Modifiers};
use serde_json::{Number, Value};

use crate::backend::{ModStatusEntry, ModStatusKind, SettingsBackend};
use crate::strings::MenuStrings;

/// Synthetic sidebar selection ID representing the pinned **Mod Status** page.
pub const MOD_STATUS_ITEM_ID: &str = "__fablex_mod_status__";

const YELLOW: [f32; 4] = [1.0, 0.85, 0.3, 1.0];
const RED: [f32; 4] = [1.0, 0.45, 0.4, 1.0];
const GREEN: [f32; 4] = [0.55, 0.9, 0.55, 1.0];
/// Space kept right of each control for the "Reset" button and the restart marker.
const ROW_TAIL: f32 = -140.0;

/// An edit in progress (slider being dragged, text being typed): shown instead of the
/// stored value until the player lets go, then applied once.
#[derive(Debug, Clone, PartialEq)]
enum Draft {
    Int(i64),
    Float(f64),
    Text(String),
}

#[derive(Debug, Clone, PartialEq)]
struct Status {
    text: String,
    error: bool,
}

type SettingId = (String, String);

#[derive(Debug, Default)]
struct MenuState {
    selected: Option<String>,
    search: String,
    drafts: BTreeMap<SettingId, Draft>,
    capturing: Option<SettingId>,
    status: Option<Status>,
    restart_needed: BTreeSet<String>,
    /// Every key binding in use this frame (each mod's current `keybind` values plus
    /// FableExt's own keys), for conflict warnings.
    key_uses: Vec<KeyUse>,
    /// Shown after a successful rebind that collides with another binding.
    conflict_note: Option<String>,
}

/// The in-game mod settings menu. Draw it with [`SettingsMenu::draw`] from an overlay
/// window callback; it reads every mod's settings from its [`SettingsBackend`] each frame
/// it is drawn, so values changed by scripts show up immediately.
pub struct SettingsMenu {
    backend: Arc<dyn SettingsBackend>,
    strings: MenuStrings,
    state: Mutex<MenuState>,
}

impl std::fmt::Debug for SettingsMenu {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SettingsMenu").finish_non_exhaustive()
    }
}

impl SettingsMenu {
    /// Creates a menu over `backend` using base English built-in UI strings.
    #[must_use]
    pub fn new(backend: Arc<dyn SettingsBackend>) -> Self {
        Self::with_language(backend, None)
    }

    /// Creates a menu over `backend` using localized built-in UI strings for `lang` (`#285`).
    #[must_use]
    pub fn with_language(backend: Arc<dyn SettingsBackend>, lang: Option<&str>) -> Self {
        Self {
            backend,
            strings: MenuStrings::for_language(lang),
            state: Mutex::new(MenuState::default()),
        }
    }

    /// Selects the mod shown on the right (for deep links such as "open my mod's page",
    /// or [`MOD_STATUS_ITEM_ID`] for the pinned Mod Status view).
    pub fn select_mod(&self, mod_id: &str) {
        self.lock().selected = Some(mod_id.to_owned());
    }

    /// Forgets edits in progress and any pending key capture (call when the window closes).
    pub fn reset_transient_state(&self) {
        let mut st = self.lock();
        st.drafts.clear();
        st.capturing = None;
        st.status = None;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, MenuState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Draws one frame of the menu.
    pub fn draw(&self, ui: &mut dyn WidgetUi) {
        let mods = self.backend.mods();
        let has_status_page = self.backend.has_status_page();
        let statuses = if has_status_page {
            self.backend.mod_statuses()
        } else {
            Vec::new()
        };
        let backend = &*self.backend;
        let mut guard = self.lock();
        let st = &mut *guard;
        st.key_uses = current_key_uses(&mods);

        if !has_status_page && mods.is_empty() {
            ui.text_wrapped(self.strings.no_mods_with_settings);
            return;
        }

        let filter = st.search.trim().to_lowercase();
        let visible: Vec<&ModSettings> = mods
            .iter()
            .filter(|m| filter.is_empty() || mod_matches(m, &filter))
            .collect();

        let status_selected = has_status_page
            && st
                .selected
                .as_deref()
                .is_some_and(|id| id == MOD_STATUS_ITEM_ID);
        let selected_visible = status_selected
            || st
                .selected
                .as_ref()
                .is_some_and(|id| visible.iter().any(|m| &m.mod_id == id));
        if !selected_visible {
            st.selected = if has_status_page {
                Some(MOD_STATUS_ITEM_ID.to_owned())
            } else {
                visible.first().map(|m| m.mod_id.clone())
            };
        }

        let avail = ui.content_region_avail();
        let list_w = (avail[0] * 0.28).clamp(160.0, 320.0);
        ui.child("mods", [list_w, 0.0], true, &mut |ui| {
            ui.set_next_item_width(-1.0);
            ui.input_text(
                "##search",
                &mut st.search,
                fablex_bridge_api::InputTextOptions {
                    hint: Some(self.strings.search_hint),
                    ..Default::default()
                },
            );
            ui.separator();
            if has_status_page {
                let is_sel = st.selected.as_deref() == Some(MOD_STATUS_ITEM_ID);
                if ui.selectable(&format!("Mod Status##{MOD_STATUS_ITEM_ID}"), is_sel) && !is_sel {
                    st.selected = Some(MOD_STATUS_ITEM_ID.to_owned());
                    st.drafts.clear();
                    st.capturing = None;
                    st.status = None;
                }
                if !mods.is_empty() {
                    ui.separator();
                }
            }
            if visible.is_empty() && !has_status_page {
                ui.text_disabled(self.strings.nothing_matches);
            }
            for m in &visible {
                let is_sel = st.selected.as_deref() == Some(m.mod_id.as_str());
                if ui.selectable(&format!("{}##{}", m.name, m.mod_id), is_sel) && !is_sel {
                    st.selected = Some(m.mod_id.clone());
                    st.drafts.clear();
                    st.capturing = None;
                    st.status = None;
                }
            }
        });
        ui.same_line();
        ui.child("page", [0.0, 0.0], false, &mut |ui| {
            if has_status_page && st.selected.as_deref() == Some(MOD_STATUS_ITEM_ID) {
                draw_status_page(ui, &statuses, mods.is_empty(), &filter, st, backend);
                return;
            }
            let Some(m) = visible
                .iter()
                .find(|m| st.selected.as_deref() == Some(m.mod_id.as_str()))
            else {
                return;
            };
            draw_mod(ui, m, &filter, st, backend, self.strings);
        });
    }
}

fn contains(hay: &str, needle: &str) -> bool {
    hay.to_lowercase().contains(needle)
}

fn status_matches(entry: &ModStatusEntry, filter: &str) -> bool {
    contains(&entry.name, filter)
        || contains(&entry.mod_id, filter)
        || contains(entry.status.label(), filter)
        || entry.reason.as_deref().is_some_and(|r| contains(r, filter))
        || entry.codes.iter().any(|c| contains(c, filter))
}

fn draw_status_page(
    ui: &mut dyn WidgetUi,
    statuses: &[ModStatusEntry],
    no_settings_pages: bool,
    filter: &str,
    st: &mut MenuState,
    backend: &dyn SettingsBackend,
) {
    let mut active = 0usize;
    let mut disabled = 0usize;
    let mut suspended = 0usize;
    let mut quarantined = 0usize;
    for s in statuses {
        match s.status {
            ModStatusKind::Active => active += 1,
            ModStatusKind::Disabled => disabled += 1,
            ModStatusKind::Suspended => suspended += 1,
            ModStatusKind::Quarantined => quarantined += 1,
        }
    }

    ui.text("Mod Status");
    ui.same_line();
    ui.text_disabled(&format!(
        "{active} active, {disabled} disabled, {suspended} suspended, {quarantined} quarantined"
    ));
    ui.same_line();
    if ui.small_button("Save Support Summary##export_support_summary") {
        match backend.export_support_summary() {
            Ok(path) => {
                st.status = Some(Status {
                    text: format!("Saved support summary to {path}"),
                    error: false,
                });
            }
            Err(err) => {
                st.status = Some(Status {
                    text: format!("Could not save support summary: {err}"),
                    error: true,
                });
            }
        }
    }

    if let Some(status) = &st.status {
        ui.text_colored(if status.error { RED } else { GREEN }, &status.text);
    }
    if no_settings_pages {
        ui.text_disabled("Mods add custom settings pages here by shipping a config.ui.toml file.");
    }
    ui.separator();

    if statuses.is_empty() {
        ui.text_wrapped("No mods were found in FableExtMods/.");
        return;
    }

    let matching: Vec<&ModStatusEntry> = statuses
        .iter()
        .filter(|e| filter.is_empty() || status_matches(e, filter))
        .collect();
    if matching.is_empty() {
        ui.text_disabled("No mods match the current search filter.");
        return;
    }

    for entry in matching {
        ui.with_id(&entry.mod_id, &mut |ui| {
            let color = match entry.status {
                ModStatusKind::Active => GREEN,
                ModStatusKind::Disabled | ModStatusKind::Suspended => YELLOW,
                ModStatusKind::Quarantined => RED,
            };
            ui.text_colored(color, &format!("[{}]", entry.status.label()));
            ui.same_line();
            ui.text(&entry.name);
            ui.same_line();
            ui.text_disabled(&format!("{} v{}", entry.mod_id, entry.version));

            if entry.has_lua && entry.status != ModStatusKind::Disabled {
                ui.same_line();
                if ui.small_button(&format!("Reload Lua##reload_{}", entry.mod_id)) {
                    match backend.reload_lua_mod(&entry.mod_id) {
                        Ok(()) => {
                            st.status = Some(Status {
                                text: format!("Reloaded Lua scripts for '{}'.", entry.mod_id),
                                error: false,
                            });
                        }
                        Err(err) => {
                            st.status = Some(Status {
                                text: format!("Lua reload failed for '{}': {err}", entry.mod_id),
                                error: true,
                            });
                        }
                    }
                }
            }

            ui.same_line();
            let toggle_label = if entry.disabled_next_boot {
                format!("Enable Next Boot##toggle_{}", entry.mod_id)
            } else {
                format!("Disable Next Boot##toggle_{}", entry.mod_id)
            };
            if ui.small_button(&toggle_label) {
                let target = !entry.disabled_next_boot;
                match backend.set_mod_disabled_next_boot(&entry.mod_id, target) {
                    Ok(()) => {
                        st.restart_needed.insert(entry.mod_id.clone());
                        st.status = Some(Status {
                            text: if target {
                                format!(
                                    "'{}' will stay disabled on the next game launch.",
                                    entry.mod_id
                                )
                            } else {
                                format!(
                                    "'{}' will be enabled on the next game launch.",
                                    entry.mod_id
                                )
                            },
                            error: false,
                        });
                    }
                    Err(err) => {
                        st.status = Some(Status {
                            text: format!("Could not update '{}': {err}", entry.mod_id),
                            error: true,
                        });
                    }
                }
            }

            if let Some(reason) = entry.reason.as_deref().filter(|r| !r.is_empty()) {
                let detail = if entry.codes.is_empty() {
                    reason.to_owned()
                } else {
                    format!("{reason} ({})", entry.codes.join(", "))
                };
                ui.text_wrapped(&detail);
            } else if !entry.codes.is_empty() {
                ui.text_disabled(&format!("({})", entry.codes.join(", ")));
            }

            if entry.disabled_next_boot && entry.status != ModStatusKind::Disabled {
                ui.text_colored(YELLOW, "Marked to disable on the next game launch.");
            } else if !entry.disabled_next_boot
                && entry.status == ModStatusKind::Disabled
                && entry.reason.as_deref() == Some("Disabled by player in Mod Settings")
            {
                ui.text_colored(GREEN, "Marked to re-enable on the next game launch.");
            }
            ui.spacing();
        });
    }
}

fn setting_matches(s: &Setting, filter: &str) -> bool {
    contains(&s.label, filter)
        || contains(&s.key, filter)
        || s.tooltip.as_deref().is_some_and(|t| contains(t, filter))
}

fn mod_matches(m: &ModSettings, filter: &str) -> bool {
    contains(&m.name, filter)
        || contains(&m.mod_id, filter)
        || m.ui.settings().any(|s| setting_matches(s, filter))
}

fn draw_mod(
    ui: &mut dyn WidgetUi,
    m: &ModSettings,
    filter: &str,
    st: &mut MenuState,
    backend: &dyn SettingsBackend,
    strings: MenuStrings,
) {
    let title = m.ui.title.as_deref().unwrap_or(&m.name);
    ui.text(title);
    ui.same_line();
    ui.text_disabled(&m.mod_id);
    if st.restart_needed.contains(&m.mod_id) {
        ui.text_colored(YELLOW, strings.restart_banner);
    }
    if let Some(status) = &st.status {
        ui.text_colored(if status.error { RED } else { GREEN }, &status.text);
    }
    ui.separator();

    // With a search that matches the mod itself, show everything; otherwise only the
    // settings that match.
    let setting_filter =
        if filter.is_empty() || contains(&m.name, filter) || contains(&m.mod_id, filter) {
            ""
        } else {
            filter
        };
    let pages: Vec<&Page> =
        m.ui.pages
            .iter()
            .filter(|p| {
                setting_filter.is_empty()
                    || p.sections
                        .iter()
                        .flat_map(|s| &s.settings)
                        .any(|s| setting_matches(s, setting_filter))
            })
            .collect();
    if pages.len() == 1 {
        draw_page(ui, m, pages[0], setting_filter, st, backend, strings);
    } else {
        ui.tab_bar("pages", &mut |ui| {
            for page in &pages {
                ui.tab_item(&format!("{}##{}", page.label, page.id), &mut |ui| {
                    draw_page(ui, m, page, setting_filter, st, backend, strings);
                });
            }
        });
    }
}

fn draw_page(
    ui: &mut dyn WidgetUi,
    m: &ModSettings,
    page: &Page,
    filter: &str,
    st: &mut MenuState,
    backend: &dyn SettingsBackend,
    strings: MenuStrings,
) {
    if let Some(d) = &page.description {
        ui.text_wrapped(d);
    }
    for section in &page.sections {
        let settings: Vec<&Setting> = section
            .settings
            .iter()
            .filter(|s| filter.is_empty() || setting_matches(s, filter))
            .collect();
        if settings.is_empty() {
            continue;
        }
        let header = format!("{}##{}.{}", section.label, page.id, section.id);
        if !ui.collapsing_header(&header, true) {
            continue;
        }
        if let Some(d) = &section.description {
            ui.text_wrapped(d);
        }
        for s in settings {
            ui.with_id(&s.key, &mut |ui| {
                draw_setting(ui, m, s, st, backend, strings)
            });
        }
        ui.spacing();
    }
    ui.separator();
    let changed: Vec<&Setting> = page
        .sections
        .iter()
        .flat_map(|s| &s.settings)
        .filter(|s| !is_default(m, &s.key))
        .collect();
    ui.disabled(changed.is_empty(), &mut |ui| {
        if ui.button(&format!("{}##{}", strings.reset_page_button, page.id)) {
            let mut failed = 0usize;
            let mut restart = false;
            for s in &changed {
                match backend.set(&m.mod_id, &s.key, Value::Null) {
                    Ok(_) => restart |= s.requires_restart,
                    Err(_) => failed += 1,
                }
            }
            st.drafts.retain(|(id, _), _| id != &m.mod_id);
            if restart {
                st.restart_needed.insert(m.mod_id.clone());
            }
            st.status = Some(if failed == 0 {
                Status {
                    text: format!("Reset {} setting(s) on \"{}\".", changed.len(), page.label),
                    error: false,
                }
            } else {
                Status {
                    text: format!("{failed} setting(s) could not be reset."),
                    error: true,
                }
            });
        }
    });
}

fn is_default(m: &ModSettings, key: &str) -> bool {
    match (get_dotted(&m.values, key), get_dotted(&m.defaults, key)) {
        (Some(v), Some(d)) => json_eq(v, d),
        (None, None) => true,
        _ => false,
    }
}

fn json_eq(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) if a.is_number() && b.is_number() => x == y,
        _ => a == b,
    }
}

fn draw_setting(
    ui: &mut dyn WidgetUi,
    m: &ModSettings,
    s: &Setting,
    st: &mut MenuState,
    backend: &dyn SettingsBackend,
    strings: MenuStrings,
) {
    let id: SettingId = (m.mod_id.clone(), s.key.clone());
    let current = get_dotted(&m.values, &s.key)
        .cloned()
        .unwrap_or(Value::Null);
    let label = format!("{}##{}", s.label, s.key);
    let mut commit: Option<Value> = None;

    match &s.kind {
        SettingKind::Bool => {
            let mut v = current.as_bool().unwrap_or(false);
            if ui.checkbox(&label, &mut v) {
                commit = Some(Value::Bool(v));
            }
        }
        SettingKind::Int { min, max, .. } => {
            let mut v = match st.drafts.get(&id) {
                Some(Draft::Int(d)) => *d,
                _ => current.as_i64().unwrap_or(*min),
            };
            ui.set_next_item_width(ROW_TAIL);
            if ui.slider_int(&label, &mut v, *min, *max) {
                st.drafts.insert(id.clone(), Draft::Int(v));
            }
            if ui.is_item_deactivated_after_edit() {
                st.drafts.remove(&id);
                commit = Some(Value::from(v));
            }
        }
        SettingKind::Float { min, max, .. } => {
            let mut v = match st.drafts.get(&id) {
                Some(Draft::Float(d)) => *d,
                _ => current.as_f64().unwrap_or(*min),
            };
            ui.set_next_item_width(ROW_TAIL);
            if ui.slider_float(&label, &mut v, *min, *max) {
                st.drafts.insert(id.clone(), Draft::Float(v));
            }
            if ui.is_item_deactivated_after_edit() {
                st.drafts.remove(&id);
                commit = Number::from_f64(v).map(Value::Number);
            }
        }
        SettingKind::Enum { options } => {
            let mut idx = options
                .iter()
                .position(|o| current.as_str() == Some(o.value.as_str()))
                .unwrap_or(0);
            let labels: Vec<&str> = options.iter().map(|o| o.label.as_str()).collect();
            ui.set_next_item_width(ROW_TAIL);
            if ui.combo(&label, &mut idx, &labels) {
                if let Some(o) = options.get(idx) {
                    commit = Some(Value::String(o.value.clone()));
                }
            }
        }
        SettingKind::String { .. } => {
            let mut buf = match st.drafts.get(&id) {
                Some(Draft::Text(t)) => t.clone(),
                _ => current.as_str().unwrap_or_default().to_owned(),
            };
            ui.set_next_item_width(ROW_TAIL);
            let res = ui.input_text(
                &label,
                &mut buf,
                fablex_bridge_api::InputTextOptions {
                    enter_returns_true: true,
                    ..Default::default()
                },
            );
            let done = res.submitted || ui.is_item_deactivated_after_edit();
            if done {
                st.drafts.remove(&id);
                commit = Some(Value::String(buf));
            } else if res.changed {
                st.drafts.insert(id.clone(), Draft::Text(buf));
            }
        }
        SettingKind::Keybind => {
            ui.text(&s.label);
            ui.same_line();
            if st.capturing.as_ref() == Some(&id) {
                ui.button(&format!("{}##{}", strings.press_a_key, s.key));
                if let Some(chord) = ui.capture_key_chord() {
                    st.capturing = None;
                    commit = chord_to_value(chord);
                    let others = others_using(&st.key_uses, chord, &m.mod_id, &s.key);
                    if commit.is_some() && !others.is_empty() {
                        st.conflict_note = Some(format!(
                            "{chord} is also used by {}. Both will react to it.",
                            others.join(", ")
                        ));
                    }
                    if commit.is_none() {
                        st.status = Some(Status {
                            text: format!("{chord} cannot be used as a key binding."),
                            error: true,
                        });
                    }
                }
                ui.same_line();
                if ui.small_button(&format!("{}##{}", strings.cancel, s.key)) {
                    st.capturing = None;
                }
            } else if ui.button(&format!(
                "{}##{}",
                keybind_display_localized(&current, strings.not_set),
                s.key
            )) {
                st.capturing = Some(id.clone());
                st.status = None;
            }
            if let Some(others) = value_to_chord(&current)
                .map(|chord| others_using(&st.key_uses, chord, &m.mod_id, &s.key))
                .filter(|o| !o.is_empty())
            {
                ui.same_line();
                ui.text_colored(
                    YELLOW,
                    &format!("{} {}", strings.also_used_by_prefix, others.join(", ")),
                );
            }
        }
    }

    if let Some(t) = &s.tooltip {
        ui.tooltip(t);
    }
    if s.requires_restart {
        ui.same_line();
        ui.text_disabled(strings.restart_badge);
    }
    if get_dotted(&m.defaults, &s.key).is_some() && !is_default(m, &s.key) {
        ui.same_line();
        if ui.small_button(&format!("{}##{}", strings.reset_button, s.key)) {
            st.drafts.remove(&id);
            commit = Some(Value::Null);
        }
    }

    if let Some(value) = commit {
        apply(m, s, value, st, backend);
    }
}

fn apply(
    m: &ModSettings,
    s: &Setting,
    value: Value,
    st: &mut MenuState,
    backend: &dyn SettingsBackend,
) {
    match backend.set(&m.mod_id, &s.key, value) {
        Ok(_) => {
            if s.requires_restart {
                st.restart_needed.insert(m.mod_id.clone());
            }
            st.status = st
                .conflict_note
                .take()
                .map(|text| Status { text, error: true });
        }
        Err(msg) => {
            st.conflict_note = None;
            st.status = Some(Status {
                text: format!("{}: {msg}", s.label),
                error: true,
            });
        }
    }
}

/// `{ key = "F8", modifiers = ["ctrl"] }` for a captured chord (the `config.ui.toml`
/// keybind value). `None` for keys that have no name.
#[must_use]
pub fn chord_to_value(chord: KeyChord) -> Option<Value> {
    let key = key_name(chord.key)?;
    let mods = serde_json::to_value(chord.modifiers).ok()?;
    Some(serde_json::json!({ "key": key, "modifiers": mods }))
}

/// "Ctrl+Shift+F8" for a keybind value; "(not set)" when it has no key.
#[must_use]
pub fn keybind_display(value: &Value) -> String {
    keybind_display_localized(value, "(not set)")
}

fn keybind_display_localized(value: &Value, not_set: &str) -> String {
    let Some(key) = value.get("key").and_then(Value::as_str) else {
        return not_set.to_owned();
    };
    let mods: Modifiers = value
        .get("modifiers")
        .cloned()
        .and_then(|m| serde_json::from_value(m).ok())
        .unwrap_or_default();
    let mut out = String::new();
    for (flag, name) in [
        (Modifiers::CTRL, "Ctrl+"),
        (Modifiers::SHIFT, "Shift+"),
        (Modifiers::ALT, "Alt+"),
        (Modifiers::SUPER, "Super+"),
    ] {
        if mods.contains(flag) {
            out.push_str(name);
        }
    }
    out.push_str(key);
    out
}

/// The chord a `{ key, modifiers }` keybind value names, if it parses.
#[must_use]
pub fn value_to_chord(value: &Value) -> Option<KeyChord> {
    let key = value.get("key").and_then(Value::as_str)?;
    let mods: Modifiers = value
        .get("modifiers")
        .cloned()
        .and_then(|m| serde_json::from_value(m).ok())
        .unwrap_or_default();
    let chord = KeyChord::parse(key).ok()?;
    Some(KeyChord {
        key: chord.key,
        modifiers: chord.modifiers | mods,
    })
}

/// Every mod's current `keybind` setting values, plus FableExt's own keys.
fn current_key_uses(mods: &[ModSettings]) -> Vec<KeyUse> {
    let mut out = reserved_key_uses();
    for m in mods {
        for s in m.ui.settings() {
            if !matches!(s.kind, SettingKind::Keybind) {
                continue;
            }
            if let Some(chord) = get_dotted(&m.values, &s.key).and_then(value_to_chord) {
                out.push(KeyUse {
                    owner: m.mod_id.clone(),
                    action: s.key.clone(),
                    chord,
                });
            }
        }
    }
    out
}

/// Who else uses `chord`, as "mod (setting)" or "FableExt (console)", leaving out the
/// setting being edited.
fn others_using(uses: &[KeyUse], chord: KeyChord, mod_id: &str, key: &str) -> Vec<String> {
    uses.iter()
        .filter(|u| u.chord == chord && !(u.owner == mod_id && u.action == key))
        .map(|u| {
            if u.owner == "fablex" {
                format!("FableExt ({})", u.action)
            } else {
                format!("{} ({})", u.owner, u.action)
            }
        })
        .collect()
}
