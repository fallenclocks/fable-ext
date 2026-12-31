//! The settings window: a pinned **Mod Status** view and mod list on the left,
//! and the selected mod's pages (or live Mod Status dashboard) on the right.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use fablex_bridge_api::widgets::{key_name, vk};
use fablex_bridge_api::{reserved_key_uses, KeyChord, KeyUse, WidgetUi};
use fablex_script::ModSettings;
use fablex_sdk::config_ui::{format_color_hex, parse_color_rgba, Page, Setting, SettingKind};
use fablex_sdk::{get_dotted, Modifiers};
use serde_json::{Number, Value};

use crate::backend::{
    CoreSettingsSnapshot, ModProfilerEntry, ModProfilerSnapshot, ModStatusEntry, ModStatusKind,
    SettingsBackend, FULL_ACCESS, PLUGIN_CRASHED_CODE, SWITCHED_OFF_BY_PLAYER,
};

/// Synthetic sidebar selection ID representing the pinned **Mod Status** page.
pub const MOD_STATUS_ITEM_ID: &str = "__fablex_mod_status__";

/// Synthetic sidebar selection ID representing the pinned live **Mod Profiler** page (AUD-08).
pub const MOD_PROFILER_ITEM_ID: &str = "__fablex_mod_profiler__";

/// Synthetic sidebar selection ID representing the pinned **FableExt Settings** page (`_config/fablex.toml`).
pub const FABLEX_SETTINGS_ITEM_ID: &str = "__fablex_core_settings__";

/// Sort column for the live **Mod Profiler** overlay view.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ProfilerSortBy {
    /// Sort by exponential moving average frame cost (ms).
    #[default]
    AvgMs,
    /// Sort by peak observed frame cost (ms).
    PeakMs,
    /// Sort by worst tick wait streak (`max_tick_wait_frames`) and deferred frames.
    WaitFrames,
    /// Sort by active supervisor strikes, suspensions, and fault status.
    Strikes,
    /// Sort alphabetically by `mod_id`.
    Name,
}

impl ProfilerSortBy {
    /// Short button label for the profiler sort bar.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::AvgMs => "Avg ms",
            Self::PeakMs => "Peak ms",
            Self::WaitFrames => "Wait frames",
            Self::Strikes => "Strikes",
            Self::Name => "Mod ID",
        }
    }
}

/// Sorts profiler entries deterministically by `sort_by` and direction (`descending`).
pub fn sort_profiler_entries(
    entries: &mut [ModProfilerEntry],
    sort_by: ProfilerSortBy,
    descending: bool,
) {
    entries.sort_by(|a, b| {
        let ord = match sort_by {
            ProfilerSortBy::AvgMs => a
                .avg_ms
                .partial_cmp(&b.avg_ms)
                .unwrap_or(std::cmp::Ordering::Equal),
            ProfilerSortBy::PeakMs => a
                .peak_ms
                .partial_cmp(&b.peak_ms)
                .unwrap_or(std::cmp::Ordering::Equal),
            ProfilerSortBy::WaitFrames => a
                .max_tick_wait_frames
                .cmp(&b.max_tick_wait_frames)
                .then_with(|| a.deferred.cmp(&b.deferred)),
            ProfilerSortBy::Strikes => status_severity(a.status)
                .cmp(&status_severity(b.status))
                .then_with(|| a.active_strikes.cmp(&b.active_strikes))
                .then_with(|| a.suspensions.cmp(&b.suspensions))
                .then_with(|| a.overruns.cmp(&b.overruns)),
            ProfilerSortBy::Name => a.mod_id.cmp(&b.mod_id),
        };
        let directed = if descending { ord.reverse() } else { ord };
        directed.then_with(|| a.mod_id.cmp(&b.mod_id))
    });
}

const fn status_severity(status: ModStatusKind) -> u8 {
    match status {
        ModStatusKind::Active => 0,
        ModStatusKind::Disabled => 1,
        ModStatusKind::Suspended => 2,
        ModStatusKind::Quarantined => 3,
    }
}

const YELLOW: [f32; 4] = [1.0, 0.85, 0.3, 1.0];
const RED: [f32; 4] = [1.0, 0.45, 0.4, 1.0];
const GREEN: [f32; 4] = [0.55, 0.9, 0.55, 1.0];
const CYAN: [f32; 4] = [0.55, 0.85, 1.0, 1.0];
/// Base space kept right of each control for the "Reset" button and the restart marker (scaled by `ui.ui_scale()`).
const ROW_TAIL: f32 = -140.0;

/// An edit in progress (slider being dragged, text being typed): shown instead of the
/// stored value until the player lets go, then applied once.
#[derive(Debug, Clone, PartialEq)]
enum Draft {
    Int(i64),
    Float(f64),
    Text(String),
    Color([f32; 4]),
}

#[derive(Debug, Clone, PartialEq)]
struct Status {
    text: String,
    error: bool,
}

type SettingId = (String, String);

#[derive(Debug)]
struct MenuState {
    selected: Option<String>,
    search: String,
    drafts: BTreeMap<SettingId, Draft>,
    expanded_colors: BTreeSet<SettingId>,
    capturing: Option<SettingId>,
    status: Option<Status>,
    restart_needed: BTreeSet<String>,
    /// Every key binding in use this frame (each mod's current `keybind` values plus
    /// FableExt's own keys), for conflict warnings.
    key_uses: Vec<KeyUse>,
    /// Shown after a successful rebind that collides with another binding.
    conflict_note: Option<String>,
    /// Active sort column on the **Mod Profiler** page.
    profiler_sort: ProfilerSortBy,
    /// Whether the **Mod Profiler** page sorts highest-first (default `true`).
    profiler_descending: bool,
}

impl Default for MenuState {
    fn default() -> Self {
        Self {
            selected: None,
            search: String::new(),
            drafts: BTreeMap::new(),
            expanded_colors: BTreeSet::new(),
            capturing: None,
            status: None,
            restart_needed: BTreeSet::new(),
            key_uses: Vec::new(),
            conflict_note: None,
            profiler_sort: ProfilerSortBy::AvgMs,
            profiler_descending: true,
        }
    }
}

/// The in-game mod settings menu. Draw it with [`SettingsMenu::draw`] from an overlay
/// window callback; it reads every mod's settings from its [`SettingsBackend`] each frame
/// it is drawn, so values changed by scripts show up immediately.
pub struct SettingsMenu {
    backend: Arc<dyn SettingsBackend>,
    state: Mutex<MenuState>,
}

impl std::fmt::Debug for SettingsMenu {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SettingsMenu").finish_non_exhaustive()
    }
}

impl SettingsMenu {
    /// Creates a menu over `backend`.
    #[must_use]
    pub fn new(backend: Arc<dyn SettingsBackend>) -> Self {
        Self {
            backend,
            state: Mutex::new(MenuState::default()),
        }
    }

    /// Selects the mod shown on the right (for deep links such as "open my mod's page",
    /// [`MOD_STATUS_ITEM_ID`], [`MOD_PROFILER_ITEM_ID`], or [`FABLEX_SETTINGS_ITEM_ID`]).
    pub fn select_mod(&self, mod_id: &str) {
        self.lock().selected = Some(mod_id.to_owned());
    }

    /// Sets the sort column and direction for the live **Mod Profiler** view.
    pub fn set_profiler_sort(&self, sort_by: ProfilerSortBy, descending: bool) {
        let mut st = self.lock();
        st.profiler_sort = sort_by;
        st.profiler_descending = descending;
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
        let has_profiler_page = self.backend.has_profiler_page();
        let has_core_settings = self.backend.has_core_settings_page();
        let statuses = if has_status_page {
            self.backend.mod_statuses()
        } else {
            Vec::new()
        };
        let backend = &*self.backend;
        let mut guard = self.lock();
        let st = &mut *guard;
        st.key_uses = current_key_uses(&mods);

        if !has_status_page && !has_profiler_page && !has_core_settings && mods.is_empty() {
            ui.text_wrapped(
                "No installed mod has settings yet. A mod gets a page here by shipping a config.ui.toml file.",
            );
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
        let profiler_selected = has_profiler_page
            && st
                .selected
                .as_deref()
                .is_some_and(|id| id == MOD_PROFILER_ITEM_ID);
        let core_selected = has_core_settings
            && st
                .selected
                .as_deref()
                .is_some_and(|id| id == FABLEX_SETTINGS_ITEM_ID);
        let selected_visible = status_selected
            || profiler_selected
            || core_selected
            || st
                .selected
                .as_ref()
                .is_some_and(|id| visible.iter().any(|m| &m.mod_id == id));
        if !selected_visible {
            st.selected = if has_status_page {
                Some(MOD_STATUS_ITEM_ID.to_owned())
            } else if let Some(first) = visible.first() {
                Some(first.mod_id.clone())
            } else if has_profiler_page {
                Some(MOD_PROFILER_ITEM_ID.to_owned())
            } else if has_core_settings {
                Some(FABLEX_SETTINGS_ITEM_ID.to_owned())
            } else {
                None
            };
        }

        let scale = ui.ui_scale().max(0.5);
        let avail = ui.content_region_avail();
        let list_w = (avail[0] * 0.28).clamp(160.0 * scale, 320.0 * scale);
        ui.child("mods", [list_w, 0.0], true, &mut |ui| {
            ui.set_next_item_width(-1.0);
            ui.input_text(
                "##search",
                &mut st.search,
                fablex_bridge_api::InputTextOptions {
                    hint: Some("Search mods and settings"),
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
            }
            if has_profiler_page {
                let is_sel = st.selected.as_deref() == Some(MOD_PROFILER_ITEM_ID);
                if ui.selectable(&format!("Mod Profiler##{MOD_PROFILER_ITEM_ID}"), is_sel)
                    && !is_sel
                {
                    st.selected = Some(MOD_PROFILER_ITEM_ID.to_owned());
                    st.drafts.clear();
                    st.capturing = None;
                    st.status = None;
                }
            }
            if has_core_settings {
                let is_sel = st.selected.as_deref() == Some(FABLEX_SETTINGS_ITEM_ID);
                if ui.selectable(
                    &format!("FableExt Settings##{FABLEX_SETTINGS_ITEM_ID}"),
                    is_sel,
                ) && !is_sel
                {
                    st.selected = Some(FABLEX_SETTINGS_ITEM_ID.to_owned());
                    st.drafts.clear();
                    st.capturing = None;
                    st.status = None;
                }
            }
            if (has_status_page || has_profiler_page || has_core_settings) && !mods.is_empty() {
                ui.separator();
            }
            if visible.is_empty() && !has_status_page && !has_profiler_page && !has_core_settings {
                ui.text_disabled("Nothing matches.");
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
            if has_profiler_page && st.selected.as_deref() == Some(MOD_PROFILER_ITEM_ID) {
                let snapshot = backend.mod_profiler();
                draw_profiler_page(ui, snapshot.as_ref(), &filter, st);
                return;
            }
            if has_core_settings && st.selected.as_deref() == Some(FABLEX_SETTINGS_ITEM_ID) {
                if let Some(cfg) = backend.core_settings() {
                    draw_core_settings_page(ui, &cfg, st, backend);
                }
                return;
            }
            let Some(m) = visible
                .iter()
                .find(|m| st.selected.as_deref() == Some(m.mod_id.as_str()))
            else {
                return;
            };
            draw_mod(ui, m, &filter, st, backend);
        });
    }
}

fn contains(hay: &str, needle: &str) -> bool {
    hay.to_lowercase().contains(needle)
}

fn profiler_matches(entry: &ModProfilerEntry, filter: &str) -> bool {
    contains(&entry.mod_id, filter)
        || contains(entry.status.label(), filter)
        || contains(entry.kind.label(), filter)
}

fn draw_core_settings_page(
    ui: &mut dyn WidgetUi,
    cfg: &CoreSettingsSnapshot,
    st: &mut MenuState,
    backend: &dyn SettingsBackend,
) {
    let tail = ROW_TAIL * ui.ui_scale().max(0.5);
    ui.text("FableExt Settings");
    ui.same_line();
    ui.text_disabled("FableExtMods/_config/fablex.toml");
    if st.restart_needed.contains(FABLEX_SETTINGS_ITEM_ID) {
        ui.text_colored(
            YELLOW,
            "Some FableExt changes take effect after you restart the game.",
        );
    }
    if let Some(status) = &st.status {
        ui.text_colored(if status.error { RED } else { GREEN }, &status.text);
    }
    ui.separator();

    let mut save_core = |section: &str, key: &str, value: Value, restart: bool| match backend
        .update_core_setting(section, key, value)
    {
        Ok(()) => {
            if restart {
                st.restart_needed.insert(FABLEX_SETTINGS_ITEM_ID.to_owned());
            }
            st.status = Some(Status {
                text: format!("Saved [{section}] {key}."),
                error: false,
            });
        }
        Err(err) => {
            st.status = Some(Status {
                text: format!("Could not save [{section}] {key}: {err}"),
                error: true,
            });
        }
    };

    if ui.collapsing_header("Menu and controls##core_ui", true) {
        let scale_id: SettingId = (FABLEX_SETTINGS_ITEM_ID.to_owned(), "ui.ui_scale".to_owned());
        let mut ui_scale = match st.drafts.get(&scale_id) {
            Some(Draft::Float(v)) => *v,
            _ => cfg.ui_scale,
        };
        ui.set_next_item_width(tail);
        if ui.slider_float(
            "Text and window size (0 = automatic)##core_ui_scale",
            &mut ui_scale,
            0.0,
            3.0,
        ) {
            st.drafts.insert(scale_id.clone(), Draft::Float(ui_scale));
        }
        if ui.is_item_deactivated_after_edit() {
            st.drafts.remove(&scale_id);
            if let Some(n) = Number::from_f64((ui_scale * 100.0).round() / 100.0) {
                save_core("ui", "ui_scale", Value::Number(n), true);
            }
        }
        ui.same_line();
        ui.text_disabled("(restart)");

        let font_id: SettingId = (
            FABLEX_SETTINGS_ITEM_ID.to_owned(),
            "ui.font_size".to_owned(),
        );
        let mut font_size = match st.drafts.get(&font_id) {
            Some(Draft::Float(v)) => *v,
            _ => cfg.font_size,
        };
        ui.set_next_item_width(tail);
        if ui.slider_float("Font size##core_font_size", &mut font_size, 10.0, 32.0) {
            st.drafts.insert(font_id.clone(), Draft::Float(font_size));
        }
        if ui.is_item_deactivated_after_edit() {
            st.drafts.remove(&font_id);
            if let Some(n) = Number::from_f64((font_size * 10.0).round() / 10.0) {
                save_core("ui", "font_size", Value::Number(n), true);
            }
        }
        ui.same_line();
        ui.text_disabled("(restart)");

        let mut console_enabled = cfg.console_enabled;
        if ui.checkbox(
            "Console (for mod authors)##core_console",
            &mut console_enabled,
        ) {
            save_core("ui", "console_enabled", Value::Bool(console_enabled), true);
        }
        let mut explorer_enabled = cfg.explorer_enabled;
        if ui.checkbox(
            "Object explorer (for mod authors)##core_explorer",
            &mut explorer_enabled,
        ) {
            save_core(
                "ui",
                "explorer_enabled",
                Value::Bool(explorer_enabled),
                true,
            );
        }
        let mut persist_layout = cfg.persist_layout;
        if ui.checkbox(
            "Remember window positions##core_persist_layout",
            &mut persist_layout,
        ) {
            save_core("ui", "persist_layout", Value::Bool(persist_layout), true);
        }

        let chord_id: SettingId = (
            FABLEX_SETTINGS_ITEM_ID.to_owned(),
            "ui.gamepad_menu_chord".to_owned(),
        );
        let mut chord = match st.drafts.get(&chord_id) {
            Some(Draft::Text(t)) => t.clone(),
            _ => cfg.gamepad_menu_chord.clone(),
        };
        ui.set_next_item_width(tail);
        let chord_res = ui.input_text(
            "Controller buttons to open this menu##core_gamepad_chord",
            &mut chord,
            fablex_bridge_api::InputTextOptions {
                hint: Some("LB+RB+Back (empty = none)"),
                enter_returns_true: true,
                ..Default::default()
            },
        );
        if chord_res.submitted || ui.is_item_deactivated_after_edit() {
            st.drafts.remove(&chord_id);
            save_core("ui", "gamepad_menu_chord", Value::String(chord), true);
        } else if chord_res.changed {
            st.drafts.insert(chord_id, Draft::Text(chord));
        }

        let locale_id: SettingId = (FABLEX_SETTINGS_ITEM_ID.to_owned(), "ui.locale".to_owned());
        let mut locale = match st.drafts.get(&locale_id) {
            Some(Draft::Text(t)) => t.clone(),
            _ => cfg.locale.clone(),
        };
        ui.set_next_item_width(tail);
        let locale_res = ui.input_text(
            "Language##core_locale",
            &mut locale,
            fablex_bridge_api::InputTextOptions {
                hint: Some("auto (e.g. en, de, fr, ja)"),
                enter_returns_true: true,
                ..Default::default()
            },
        );
        if locale_res.submitted || ui.is_item_deactivated_after_edit() {
            st.drafts.remove(&locale_id);
            save_core("ui", "locale", Value::String(locale), true);
        } else if locale_res.changed {
            st.drafts.insert(locale_id, Draft::Text(locale));
        }
        ui.spacing();
    }

    if ui.collapsing_header("Start and troubleshooting##core_boot", true) {
        let safe_modes = ["off", "no_native", "no_mods"];
        let mut sm_idx = safe_modes
            .iter()
            .position(|&s| s == cfg.safe_mode)
            .unwrap_or(0);
        ui.set_next_item_width(tail);
        if ui.combo(
            "Safe mode##core_safe_mode",
            &mut sm_idx,
            &[
                "Off (start all mods)",
                "Start without native plugins",
                "Start without mods",
            ],
        ) {
            save_core(
                "boot",
                "safe_mode",
                Value::String(safe_modes[sm_idx].to_owned()),
                true,
            );
        }

        let tick_sources = ["auto", "present", "game_update"];
        let mut ts_idx = tick_sources
            .iter()
            .position(|&s| s == cfg.tick_source)
            .unwrap_or(0);
        ui.set_next_item_width(tail);
        if ui.combo(
            "Where mods get their updates##core_tick_source",
            &mut ts_idx,
            &["Automatic", "Each drawn frame", "Each game update"],
        ) {
            save_core(
                "boot",
                "tick_source",
                Value::String(tick_sources[ts_idx].to_owned()),
                true,
            );
        }

        let fb_id: SettingId = (
            FABLEX_SETTINGS_ITEM_ID.to_owned(),
            "boot.stage1_fallback_seconds".to_owned(),
        );
        let mut fallback = match st.drafts.get(&fb_id) {
            Some(Draft::Int(v)) => *v,
            _ => cfg.stage1_fallback_seconds,
        };
        ui.set_next_item_width(tail);
        if ui.slider_int(
            "Start mods after at most (seconds)##core_fallback_s",
            &mut fallback,
            0,
            120,
        ) {
            st.drafts.insert(fb_id.clone(), Draft::Int(fallback));
        }
        if ui.is_item_deactivated_after_edit() {
            st.drafts.remove(&fb_id);
            save_core(
                "boot",
                "stage1_fallback_seconds",
                Value::from(fallback),
                true,
            );
        }

        let mut recon = cfg.recon;
        if ui.checkbox(
            "Record details for FableExt developers##core_recon",
            &mut recon,
        ) {
            save_core("fablex", "recon", Value::Bool(recon), true);
        }
        let mut hot_reload = cfg.dev_hot_reload;
        if ui.checkbox(
            "Reload mods when their files change (for mod authors)##core_hot_reload",
            &mut hot_reload,
        ) {
            save_core("dev", "hot_reload", Value::Bool(hot_reload), true);
        }
        ui.spacing();
    }

    if ui.collapsing_header("Script speed##core_lua", true) {
        let budget_id: SettingId = (
            FABLEX_SETTINGS_ITEM_ID.to_owned(),
            "lua.frame_budget_ms".to_owned(),
        );
        let mut budget_ms = match st.drafts.get(&budget_id) {
            Some(Draft::Float(v)) => *v,
            _ => cfg.lua_frame_budget_ms,
        };
        ui.set_next_item_width(tail);
        if ui.slider_float(
            "Time for all scripts per frame (ms, 0 = no limit)##core_lua_budget",
            &mut budget_ms,
            0.0,
            20.0,
        ) {
            st.drafts.insert(budget_id.clone(), Draft::Float(budget_ms));
        }
        if ui.is_item_deactivated_after_edit() {
            st.drafts.remove(&budget_id);
            if let Some(n) = Number::from_f64((budget_ms * 10.0).round() / 10.0) {
                save_core("lua", "frame_budget_ms", Value::Number(n), false);
            }
        }

        let slow_id: SettingId = (
            FABLEX_SETTINGS_ITEM_ID.to_owned(),
            "lua.slow_mod_ms".to_owned(),
        );
        let mut slow_ms = match st.drafts.get(&slow_id) {
            Some(Draft::Float(v)) => *v,
            _ => cfg.lua_slow_mod_ms,
        };
        ui.set_next_item_width(tail);
        if ui.slider_float(
            "A mod is slow above (ms)##core_lua_slow",
            &mut slow_ms,
            0.1,
            20.0,
        ) {
            st.drafts.insert(slow_id.clone(), Draft::Float(slow_ms));
        }
        if ui.is_item_deactivated_after_edit() {
            st.drafts.remove(&slow_id);
            if let Some(n) = Number::from_f64((slow_ms * 10.0).round() / 10.0) {
                save_core("lua", "slow_mod_ms", Value::Number(n), false);
            }
        }

        let mut throttle = cfg.lua_throttle_slow_mods;
        if ui.checkbox("Run slow mods less often##core_lua_throttle", &mut throttle) {
            save_core("lua", "throttle_slow_mods", Value::Bool(throttle), false);
        }
    }
}

fn draw_profiler_page(
    ui: &mut dyn WidgetUi,
    snapshot: Option<&ModProfilerSnapshot>,
    filter: &str,
    st: &mut MenuState,
) {
    ui.text("Mod Profiler");
    let Some(snap) = snapshot else {
        ui.text_disabled("Live profiler data is not available.");
        return;
    };
    ui.same_line();
    ui.text_disabled(&format!(
        "budget {:.2} ms | slow >= {:.2} ms | throttling {}",
        snap.budget_ms,
        snap.slow_mod_ms,
        if snap.throttling_enabled { "on" } else { "off" }
    ));

    if !snap.startup_phases.is_empty()
        && ui.collapsing_header("Startup Timings##prof_startup", true)
    {
        for phase in &snap.startup_phases {
            ui.text_disabled(&format!("  {}: {:.1} ms", phase.name, phase.duration_ms));
        }
        ui.separator();
    }

    // Sort controls bar
    ui.text_disabled("Sort:");
    for col in [
        ProfilerSortBy::AvgMs,
        ProfilerSortBy::PeakMs,
        ProfilerSortBy::WaitFrames,
        ProfilerSortBy::Strikes,
        ProfilerSortBy::Name,
    ] {
        ui.same_line();
        let active = st.profiler_sort == col;
        let label = if active {
            format!("[{}]##prof_sort_{:?}", col.label(), col)
        } else {
            format!("{}##prof_sort_{:?}", col.label(), col)
        };
        if ui.small_button(&label) {
            if active {
                st.profiler_descending = !st.profiler_descending;
            } else {
                st.profiler_sort = col;
                st.profiler_descending = col != ProfilerSortBy::Name;
            }
        }
    }
    ui.same_line();
    let dir_label = if st.profiler_descending {
        "Desc##prof_dir"
    } else {
        "Asc##prof_dir"
    };
    if ui.small_button(dir_label) {
        st.profiler_descending = !st.profiler_descending;
    }
    ui.separator();

    if snap.entries.is_empty() {
        ui.text_wrapped("No Lua or native mod has executed per-frame work yet.");
        return;
    }

    let mut rows: Vec<ModProfilerEntry> = snap
        .entries
        .iter()
        .filter(|e| filter.is_empty() || profiler_matches(e, filter))
        .cloned()
        .collect();
    if rows.is_empty() {
        ui.text_disabled("No mods match the current search filter.");
        return;
    }

    sort_profiler_entries(&mut rows, st.profiler_sort, st.profiler_descending);

    let total_avg_ms: f64 = rows.iter().map(|r| r.avg_ms).sum();
    let max_wait = rows
        .iter()
        .map(|r| r.max_tick_wait_frames)
        .max()
        .unwrap_or(0);
    let summary_color = if total_avg_ms > snap.budget_ms || max_wait >= 10 {
        YELLOW
    } else {
        GREEN
    };
    ui.text_colored(
        summary_color,
        &format!(
            "Shown: {} mod(s) | sum avg {:.2} / {:.2} ms | worst wait {} frame(s)",
            rows.len(),
            total_avg_ms,
            snap.budget_ms,
            max_wait
        ),
    );
    ui.separator();

    for row in &rows {
        let color = match row.status {
            ModStatusKind::Quarantined => RED,
            ModStatusKind::Suspended => YELLOW,
            ModStatusKind::Disabled => YELLOW,
            ModStatusKind::Active => {
                if row.active_strikes > 0
                    || row.throttle_interval > 1
                    || row.avg_ms >= snap.slow_mod_ms
                {
                    YELLOW
                } else {
                    GREEN
                }
            }
        };
        let throttle_tag = if row.throttle_interval > 1 {
            format!(" 1/{}f", row.throttle_interval)
        } else {
            String::new()
        };
        ui.text_colored(color, &format!("[{}]", row.status.label()));
        ui.same_line();
        ui.text_colored(CYAN, &format!("[{}]", row.kind.label()));
        ui.same_line();
        ui.text(&format!(
            "{}  avg {:5.2} ms | peak {:5.2} ms | def {} | wait {}f | strikes {}/{}s{}",
            row.mod_id,
            row.avg_ms,
            row.peak_ms,
            row.deferred,
            row.max_tick_wait_frames,
            row.active_strikes,
            row.suspensions,
            throttle_tag
        ));
    }
}

fn status_matches(entry: &ModStatusEntry, filter: &str) -> bool {
    contains(&entry.name, filter)
        || contains(&entry.mod_id, filter)
        || contains(entry.status.label(), filter)
        || contains(&entry.tier_summary, filter)
        || contains(&entry.trust_level, filter)
        || entry.reason.as_deref().is_some_and(|r| contains(r, filter))
        || entry.codes.iter().any(|c| contains(c, filter))
        || entry.conflicts.iter().any(|c| contains(c, filter))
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
        "{active} on, {disabled} off, {suspended} paused, {quarantined} stopped after errors"
    ));
    // On its own line: beside the counts it does not fit in a small window.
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
        ui.text_wrapped("Mods add custom settings pages here by shipping a config.ui.toml file.");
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
            if let Some(order) = entry.load_order_index {
                ui.text_disabled(&format!("#{order}"));
                ui.same_line();
            }
            ui.text_colored(color, &format!("[{}]", entry.status.label()));
            ui.same_line();
            ui.text(&entry.name);

            if entry.has_lua && entry.status != ModStatusKind::Disabled {
                ui.same_line();
                if ui.small_button(&format!("Reload script##reload_{}", entry.mod_id)) {
                    match backend.reload_lua_mod(&entry.mod_id) {
                        Ok(()) => {
                            st.status = Some(Status {
                                text: format!("Reloaded the scripts of '{}'.", entry.mod_id),
                                error: false,
                            });
                        }
                        Err(err) => {
                            st.status = Some(Status {
                                text: format!(
                                    "Could not reload the scripts of '{}': {err}",
                                    entry.mod_id
                                ),
                                error: true,
                            });
                        }
                    }
                }
            }

            // A mod that an error keeps off cannot be switched on here, and it is off already.
            // Or because its plugin crashed the game, which the player may retry.
            let off_by_player = entry.reason.as_deref() == Some(SWITCHED_OFF_BY_PLAYER)
                || entry.codes.iter().any(|c| c == PLUGIN_CRASHED_CODE);
            let show_switch = entry.disabled_next_boot
                || entry.status != ModStatusKind::Disabled
                || off_by_player;
            let toggle_label = if entry.disabled_next_boot {
                format!("Switch on##toggle_{}", entry.mod_id)
            } else {
                format!("Switch off##toggle_{}", entry.mod_id)
            };
            if show_switch {
                ui.same_line();
            }
            if show_switch && ui.small_button(&toggle_label) {
                let target = !entry.disabled_next_boot;
                match backend.set_mod_disabled_next_boot(&entry.mod_id, target) {
                    Ok(()) => {
                        st.restart_needed.insert(entry.mod_id.clone());
                        st.status = Some(Status {
                            text: if target {
                                format!("'{}' will be off from the next game start.", entry.mod_id)
                            } else {
                                format!("'{}' will be on from the next game start.", entry.mod_id)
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

            // Not beside the name: with the buttons that row was too wide for a 1080p screen.
            ui.text_disabled(&format!("{} v{}", entry.mod_id, entry.version));
            if !entry.tier_summary.is_empty() || !entry.trust_level.is_empty() {
                ui.same_line();
                let mut meta = String::new();
                if !entry.tier_summary.is_empty() {
                    meta.push_str(&entry.tier_summary);
                }
                if !entry.trust_level.is_empty() {
                    if !meta.is_empty() {
                        meta.push_str(", ");
                    }
                    meta.push_str(&entry.trust_level);
                }
                if entry.trust_level == FULL_ACCESS {
                    ui.text_colored(YELLOW, &meta);
                } else {
                    ui.text_disabled(&meta);
                }
            }

            for conflict in &entry.conflicts {
                ui.text_colored(YELLOW, &format!("Conflict: {conflict}"));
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
                ui.text_colored(YELLOW, "Will be off from the next game start.");
            } else if !entry.disabled_next_boot
                && entry.status == ModStatusKind::Disabled
                && off_by_player
            {
                ui.text_colored(GREEN, "Will be on from the next game start.");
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
) {
    let title = m.ui.title.as_deref().unwrap_or(&m.name);
    ui.text(title);
    ui.same_line();
    ui.text_disabled(&m.mod_id);
    if st.restart_needed.contains(&m.mod_id) {
        ui.text_colored(
            YELLOW,
            "Some changes take effect after you restart the game.",
        );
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
        draw_page(ui, m, pages[0], setting_filter, st, backend);
    } else {
        ui.tab_bar("pages", &mut |ui| {
            for page in &pages {
                ui.tab_item(&format!("{}##{}", page.label, page.id), &mut |ui| {
                    draw_page(ui, m, page, setting_filter, st, backend);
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
) {
    if let Some(d) = &page.description {
        ui.text_wrapped(d);
    }
    for section in &page.sections {
        if let Some(ref vw) = section.visible_when {
            if !vw.is_satisfied(&m.values) {
                continue;
            }
        }
        let settings: Vec<&Setting> = section
            .settings
            .iter()
            .filter(|s| {
                s.visible_when
                    .as_ref()
                    .is_none_or(|vw| vw.is_satisfied(&m.values))
                    && (filter.is_empty() || setting_matches(s, filter))
            })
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
            ui.with_id(&s.key, &mut |ui| draw_setting(ui, m, s, st, backend));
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
        if ui.button(&format!("Reset page to defaults##{}", page.id)) {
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
) {
    let tail = ROW_TAIL * ui.ui_scale().max(0.5);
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
            ui.set_next_item_width(tail);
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
            ui.set_next_item_width(tail);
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
            ui.set_next_item_width(tail);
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
            ui.set_next_item_width(tail);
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
                ui.suppress_close_on_escape();
                ui.button(&format!("Press a key...##{}", s.key));
                ui.tooltip("Press a key combination, or Esc to cancel.");
                if let Some(chord) = ui.capture_key_chord() {
                    st.capturing = None;
                    if chord == KeyChord::key(vk::ESCAPE) {
                        st.status = None;
                    } else {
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
                }
                ui.same_line();
                if ui.small_button(&format!("Cancel##{}", s.key)) {
                    st.capturing = None;
                }
            } else {
                if ui.button(&format!("{}##{}", keybind_display(&current), s.key)) {
                    st.capturing = Some(id.clone());
                    st.status = None;
                }
                if value_to_chord(&current).is_some() {
                    ui.same_line();
                    if ui.small_button(&format!("Clear##{}", s.key)) {
                        commit = Some(serde_json::json!({ "key": "None", "modifiers": [] }));
                    }
                }
            }
            if let Some(others) = value_to_chord(&current)
                .map(|chord| others_using(&st.key_uses, chord, &m.mod_id, &s.key))
                .filter(|o| !o.is_empty())
            {
                ui.same_line();
                ui.text_colored(YELLOW, &format!("Also used by {}", others.join(", ")));
            }
        }
        SettingKind::Color { alpha } => {
            let stored_as_array =
                current.is_array() || get_dotted(&m.defaults, &s.key).is_some_and(Value::is_array);
            let mut rgba = match st.drafts.get(&id) {
                Some(Draft::Color(c)) => *c,
                _ => parse_color_rgba(&current).unwrap_or([1.0, 1.0, 1.0, 1.0]),
            };
            let mut hex_buf = match st.drafts.get(&id) {
                Some(Draft::Text(t)) => t.clone(),
                _ => format_color_hex(rgba, *alpha),
            };
            ui.text_colored(rgba, "[##]");
            ui.same_line();
            ui.set_next_item_width(tail);
            let res = ui.input_text(
                &label,
                &mut hex_buf,
                fablex_bridge_api::InputTextOptions {
                    hint: Some(if *alpha { "#RRGGBBAA" } else { "#RRGGBB" }),
                    enter_returns_true: true,
                    ..Default::default()
                },
            );
            let done = res.submitted || ui.is_item_deactivated_after_edit();
            if done {
                st.drafts.remove(&id);
                if stored_as_array {
                    if let Ok(parsed) = parse_color_rgba(&Value::String(hex_buf.clone())) {
                        commit = Some(color_array_value(parsed, *alpha));
                    } else {
                        commit = Some(Value::String(hex_buf));
                    }
                } else {
                    commit = Some(Value::String(hex_buf));
                }
            } else if res.changed {
                st.drafts.insert(id.clone(), Draft::Text(hex_buf));
            }
            ui.same_line();
            let expanded = st.expanded_colors.contains(&id);
            let toggle = if expanded {
                format!("Hide##color_sl_{}", s.key)
            } else {
                format!("RGB##color_sl_{}", s.key)
            };
            if ui.small_button(&toggle) {
                if expanded {
                    st.expanded_colors.remove(&id);
                } else {
                    st.expanded_colors.insert(id.clone());
                }
            }
            if st.expanded_colors.contains(&id) {
                let channels: &[(&str, usize)] = if *alpha {
                    &[("R", 0), ("G", 1), ("B", 2), ("A", 3)]
                } else {
                    &[("R", 0), ("G", 1), ("B", 2)]
                };
                for &(ch_label, idx) in channels {
                    let mut c = f64::from(rgba[idx]);
                    ui.set_next_item_width(tail);
                    if ui.slider_float(
                        &format!("{ch_label}##{}_{ch_label}", s.key),
                        &mut c,
                        0.0,
                        1.0,
                    ) {
                        rgba[idx] = c as f32;
                        st.drafts.insert(id.clone(), Draft::Color(rgba));
                    }
                    if ui.is_item_deactivated_after_edit() {
                        st.drafts.remove(&id);
                        commit = Some(if stored_as_array {
                            color_array_value(rgba, *alpha)
                        } else {
                            Value::String(format_color_hex(rgba, *alpha))
                        });
                    }
                }
            }
        }
    }

    if let Some(t) = &s.tooltip {
        ui.tooltip(t);
    }
    if s.requires_restart {
        ui.same_line();
        ui.text_disabled("(restart)");
    }
    if get_dotted(&m.defaults, &s.key).is_some() && !is_default(m, &s.key) {
        ui.same_line();
        if ui.small_button(&format!("Reset##{}", s.key)) {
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

/// "Ctrl+Shift+F8" for a keybind value; "(not set)" when it has no key or is `"None"`.
#[must_use]
pub fn keybind_display(value: &Value) -> String {
    let Some(key) = value
        .get("key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|k| !k.is_empty() && !k.eq_ignore_ascii_case("none"))
    else {
        return "(not set)".to_owned();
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
    let key = value
        .get("key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|k| !k.is_empty() && !k.eq_ignore_ascii_case("none"))?;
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

fn color_array_value(rgba: [f32; 4], include_alpha: bool) -> Value {
    let slice: &[f32] = if include_alpha { &rgba } else { &rgba[..3] };
    Value::Array(
        slice
            .iter()
            .map(|&c| {
                let rounded = (f64::from(c.clamp(0.0, 1.0)) * 10_000.0).round() / 10_000.0;
                Number::from_f64(rounded)
                    .map(Value::Number)
                    .unwrap_or_else(|| Value::from(0.0))
            })
            .collect(),
    )
}
