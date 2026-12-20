//! `fablex.ui`: overlay windows for Lua mods, drawn by core from a retained widget list.
//!
//! A mod describes its window once (`fablex.ui.create_window{...}`) and replaces its widget
//! list whenever it likes (`win:set_widgets{...}`). Core keeps the list and draws it every
//! frame through [`WidgetUi`] on the render thread, so no Lua runs while drawing. Clicks and
//! value changes are queued and delivered to the mod's callbacks on its next tick, inside
//! the normal frame budget.
//!
//! Only labels, buttons, checkboxes, sliders, combos and separators exist. The native window
//! ABI, CJK glyphs and modal dialogs are post-launch.

use std::sync::{Arc, Mutex, Weak};

use fablex_bridge_api::widgets::validate_window_id;
use fablex_bridge_api::{
    InputCaptureState, KeyChord, OverlayUiRegistry, UiWindowHandle, WidgetUi, WindowDrawCallback,
    WindowSpec,
};
use mlua::{Error as LuaError, Lua, Result as LuaResult, Table, Value};

use crate::runtime::{HostShared, ModVmHandle};

/// Most windows one mod may create.
pub const MAX_WINDOWS_PER_MOD: usize = 16;
/// Most widgets in one window.
pub const MAX_WIDGETS_PER_WINDOW: usize = 256;
/// Most items in one combo.
pub const MAX_COMBO_ITEMS: usize = 256;
/// Longest label or text, in bytes.
pub const MAX_TEXT_LEN: usize = 1024;
/// Events kept per window while the mod has not ticked; older ones are dropped.
const MAX_PENDING_EVENTS: usize = 256;

fn fail(func: &str, detail: impl std::fmt::Display) -> LuaError {
    LuaError::RuntimeError(format!("{func}: {detail}"))
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, Clone, PartialEq)]
enum WidgetKind {
    Label {
        text: String,
    },
    Button,
    Checkbox {
        value: bool,
    },
    Slider {
        value: f64,
        min: f64,
        max: f64,
        integer: bool,
    },
    Combo {
        items: Vec<String>,
        index: usize,
    },
    Separator,
}

impl WidgetKind {
    fn type_name(&self) -> &'static str {
        match self {
            Self::Label { .. } => "label",
            Self::Button => "button",
            Self::Checkbox { .. } => "checkbox",
            Self::Slider { .. } => "slider",
            Self::Combo { .. } => "combo",
            Self::Separator => "separator",
        }
    }
}

#[derive(Debug, Clone)]
struct Widget {
    id: Option<String>,
    label: String,
    tooltip: Option<String>,
    disabled: bool,
    kind: WidgetKind,
    /// `on_click` / `on_change` callback token in the mod's VM.
    callback: Option<u64>,
}

/// What a callback receives.
#[derive(Debug, Clone, PartialEq)]
enum EventValue {
    Click,
    Bool(bool),
    Number(f64),
    Combo(usize, String),
}

#[derive(Debug, Clone)]
struct PendingEvent {
    token: u64,
    value: EventValue,
}

#[derive(Debug, Default)]
struct WindowState {
    widgets: Vec<Widget>,
    events: std::collections::VecDeque<PendingEvent>,
    dropped_events: u64,
}

impl WindowState {
    fn push_event(&mut self, ev: PendingEvent) {
        if self.events.len() >= MAX_PENDING_EVENTS {
            self.events.pop_front();
            self.dropped_events += 1;
        }
        self.events.push_back(ev);
    }

    /// Draws every widget once. Runs on the render thread with the state locked; no Lua.
    fn draw(&mut self, ui: &mut dyn WidgetUi) {
        let mut fired: Vec<PendingEvent> = Vec::new();
        for (i, w) in self.widgets.iter_mut().enumerate() {
            let scope = w.id.clone().unwrap_or_else(|| format!("#{i}"));
            let mut changed: Option<EventValue> = None;
            ui.with_id(&scope, &mut |ui: &mut dyn WidgetUi| {
                if w.disabled {
                    ui.disabled(true, &mut |ui: &mut dyn WidgetUi| {
                        changed = draw_widget(ui, w);
                    });
                } else {
                    changed = draw_widget(ui, w);
                }
                if let Some(tip) = &w.tooltip {
                    ui.tooltip(tip);
                }
            });
            if let (Some(value), Some(token)) = (changed, w.callback) {
                fired.push(PendingEvent { token, value });
            }
        }
        for ev in fired {
            self.push_event(ev);
        }
    }
}

/// Draws one widget; returns the event to queue, if any.
fn draw_widget(ui: &mut dyn WidgetUi, w: &mut Widget) -> Option<EventValue> {
    match &mut w.kind {
        WidgetKind::Label { text } => {
            ui.text_wrapped(text);
            None
        }
        WidgetKind::Separator => {
            ui.separator();
            None
        }
        WidgetKind::Button => ui.button(&w.label).then_some(EventValue::Click),
        WidgetKind::Checkbox { value } => ui
            .checkbox(&w.label, value)
            .then_some(EventValue::Bool(*value)),
        WidgetKind::Slider {
            value,
            min,
            max,
            integer,
        } => {
            if *integer {
                let mut v = value.round() as i64;
                if ui.slider_int(&w.label, &mut v, min.round() as i64, max.round() as i64) {
                    *value = v as f64;
                }
            } else {
                ui.slider_float(&w.label, value, *min, *max);
            }
            // The value updates live; the mod hears about it once, when the drag ends.
            ui.is_item_deactivated_after_edit()
                .then_some(EventValue::Number(*value))
        }
        WidgetKind::Combo { items, index } => {
            let refs: Vec<&str> = items.iter().map(String::as_str).collect();
            if ui.combo(&w.label, index, &refs) {
                Some(EventValue::Combo(*index, items[*index].clone()))
            } else {
                None
            }
        }
    }
}

/// One Lua-created window. Shared by the draw callback (render thread) and the mod's VM.
pub(crate) struct LuaWindow {
    /// Short id the mod chose (`cheats`).
    local_id: String,
    /// Global overlay id (`<mod_id>.<local_id>`).
    full_id: String,
    title: String,
    hotkey: Option<KeyChord>,
    registry: Weak<OverlayUiRegistry>,
    handle: Mutex<Option<UiWindowHandle>>,
    state: Arc<Mutex<WindowState>>,
}

impl std::fmt::Debug for LuaWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LuaWindow")
            .field("full_id", &self.full_id)
            .field("hotkey", &self.hotkey)
            .finish_non_exhaustive()
    }
}

impl LuaWindow {
    /// `true` when clicks or changes are waiting for the mod's next tick.
    pub(crate) fn has_events(&self) -> bool {
        !lock(&self.state).events.is_empty()
    }

    /// Removes the window from the overlay (mod unloaded, quarantined or `win:destroy()`).
    pub(crate) fn unregister(&self) {
        if let Some(h) = lock(&self.handle).take() {
            if let Some(reg) = self.registry.upgrade() {
                let _ = reg.unregister_window(h);
            }
        }
    }

    fn registry_live(&self) -> Option<Arc<OverlayUiRegistry>> {
        lock(&self.handle).as_ref()?;
        self.registry.upgrade()
    }

    fn set_open(&self, open: bool) {
        if let Some(reg) = self.registry_live() {
            let _ = reg.set_window_open(&self.full_id, open);
        }
    }

    fn is_open(&self) -> bool {
        self.registry_live()
            .is_some_and(|reg| reg.is_window_open(&self.full_id))
    }

    fn callback_tokens(&self) -> Vec<u64> {
        lock(&self.state)
            .widgets
            .iter()
            .filter_map(|w| w.callback)
            .collect()
    }
}

/// Delivers queued window events to the mod's callbacks. Called from the mod's tick.
pub(crate) fn deliver_window_events(v: &ModVmHandle) -> LuaResult<()> {
    let windows: Vec<Arc<LuaWindow>> = lock(&v.ui_windows).clone();
    for win in windows {
        let (events, dropped) = {
            let mut st = lock(&win.state);
            (st.events.len(), std::mem::take(&mut st.dropped_events))
        };
        if dropped > 0 {
            tracing::warn!(
                mod_id = %v.mod_id,
                window = %win.full_id,
                dropped,
                "Lua window events dropped while the mod was not ticking"
            );
        }
        // A quota error aborts only the attempted callback. Leave the rest in
        // their bounded queue, and never hold its mutex while running Lua.
        for _ in 0..events {
            v.quota.begin_scheduled_call()?;
            let Some(ev) = lock(&win.state).events.pop_front() else {
                break;
            };
            let Some(f) = v.lookup_lua_callback(ev.token) else {
                continue;
            };
            match ev.value {
                EventValue::Click => f.call::<()>(())?,
                EventValue::Bool(b) => f.call::<()>(b)?,
                EventValue::Number(n) => f.call::<()>(n)?,
                EventValue::Combo(i, item) => f.call::<()>((i as i64 + 1, item))?,
            }
        }
    }
    Ok(())
}

/// `true` when any of the mod's windows has events waiting.
pub(crate) fn has_pending_window_events(v: &ModVmHandle) -> bool {
    lock(&v.ui_windows).iter().any(|w| w.has_events())
}

/// Unregisters every window of `vm` and drops its callbacks (unload, reload, quarantine).
pub(crate) fn detach_windows(vm: &ModVmHandle) {
    let windows = std::mem::take(&mut *lock(&vm.ui_windows));
    for w in windows {
        w.unregister();
    }
}

// ----------------------------------------------------------------------------
// Parsing
// ----------------------------------------------------------------------------

fn check_text(func: &str, field: &str, s: String) -> LuaResult<String> {
    if s.len() > MAX_TEXT_LEN {
        return Err(fail(
            func,
            format!("'{field}' is longer than {MAX_TEXT_LEN} bytes"),
        ));
    }
    if s.contains('\0') {
        return Err(fail(func, format!("'{field}' must not contain NUL bytes")));
    }
    Ok(s)
}

fn opt_string(func: &str, t: &Table, field: &str) -> LuaResult<Option<String>> {
    match t.raw_get::<Value>(field)? {
        Value::Nil => Ok(None),
        Value::String(s) => Ok(Some(check_text(func, field, s.to_str()?.to_owned())?)),
        Value::Integer(i) => Ok(Some(i.to_string())),
        Value::Number(n) => Ok(Some(n.to_string())),
        other => Err(fail(
            func,
            format!("'{field}' must be a string (got {})", other.type_name()),
        )),
    }
}

fn opt_bool(func: &str, t: &Table, field: &str) -> LuaResult<Option<bool>> {
    match t.raw_get::<Value>(field)? {
        Value::Nil => Ok(None),
        Value::Boolean(b) => Ok(Some(b)),
        other => Err(fail(
            func,
            format!("'{field}' must be a boolean (got {})", other.type_name()),
        )),
    }
}

fn opt_number(func: &str, t: &Table, field: &str) -> LuaResult<Option<f64>> {
    match t.raw_get::<Value>(field)? {
        Value::Nil => Ok(None),
        Value::Integer(i) => Ok(Some(i as f64)),
        Value::Number(n) if n.is_finite() => Ok(Some(n)),
        Value::Number(n) => Err(fail(func, format!("'{field}' must be finite (got {n})"))),
        other => Err(fail(
            func,
            format!("'{field}' must be a number (got {})", other.type_name()),
        )),
    }
}

/// Validates a mod-chosen id (`[a-z0-9_-]`, 1 to 32 bytes).
fn check_local_id(func: &str, what: &str, id: &str) -> LuaResult<()> {
    let ok = !id.is_empty()
        && id.len() <= 32
        && id
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'));
    if ok {
        Ok(())
    } else {
        Err(fail(
            func,
            format!("{what} '{id}' must be 1 to 32 characters of a-z, 0-9, '_' or '-'"),
        ))
    }
}

/// Parses one widget table. `previous` supplies values for widgets that keep their id and
/// type but leave `value` out, so a mod can rebuild its list without resetting the UI.
fn parse_widget(
    func: &str,
    index: usize,
    t: &Table,
    previous: &[Widget],
) -> LuaResult<(Widget, Option<mlua::Function>)> {
    let at = format!("{func}: widget {index}");
    let ty = match t.raw_get::<Value>("type")? {
        Value::String(s) => s.to_str()?.to_owned(),
        other => {
            return Err(LuaError::RuntimeError(format!(
                "{at}: 'type' must be one of label, button, checkbox, slider, combo, separator (got {})",
                other.type_name()
            )))
        }
    };
    let id = opt_string(&at, t, "id")?;
    if let Some(id) = &id {
        check_local_id(&at, "id", id)?;
    }
    let label = opt_string(&at, t, "label")?;
    let tooltip = opt_string(&at, t, "tooltip")?;
    let disabled = opt_bool(&at, t, "disabled")?.unwrap_or(false);
    let prev = id.as_ref().and_then(|id| {
        previous
            .iter()
            .find(|w| w.id.as_deref() == Some(id.as_str()))
            .map(|w| &w.kind)
    });
    let callback_field = |name: &str| -> LuaResult<Option<mlua::Function>> {
        match t.raw_get::<Value>(name)? {
            Value::Nil => Ok(None),
            Value::Function(f) => Ok(Some(f)),
            other => Err(LuaError::RuntimeError(format!(
                "{at}: '{name}' must be a function (got {})",
                other.type_name()
            ))),
        }
    };
    let need_label = |label: Option<String>| -> LuaResult<String> {
        label
            .filter(|l| !l.is_empty())
            .ok_or_else(|| LuaError::RuntimeError(format!("{at}: a {ty} needs a 'label'")))
    };

    let (kind, label, callback) = match ty.as_str() {
        "label" => {
            let text = match opt_string(&at, t, "text")?.or(label) {
                Some(text) => text,
                None => return Err(LuaError::RuntimeError(format!("{at}: a label needs 'text'"))),
            };
            (WidgetKind::Label { text }, String::new(), None)
        }
        "separator" => (WidgetKind::Separator, String::new(), None),
        "button" => (WidgetKind::Button, need_label(label)?, callback_field("on_click")?),
        "checkbox" => {
            let value = match (opt_bool(&at, t, "value")?, prev) {
                (Some(v), _) => v,
                (None, Some(WidgetKind::Checkbox { value })) => *value,
                (None, _) => false,
            };
            (
                WidgetKind::Checkbox { value },
                need_label(label)?,
                callback_field("on_change")?,
            )
        }
        "slider" => {
            let (Some(min), Some(max)) = (opt_number(&at, t, "min")?, opt_number(&at, t, "max")?)
            else {
                return Err(LuaError::RuntimeError(format!(
                    "{at}: a slider needs numbers 'min' and 'max'"
                )));
            };
            if min >= max {
                return Err(LuaError::RuntimeError(format!(
                    "{at}: slider 'min' ({min}) must be below 'max' ({max})"
                )));
            }
            let integer = opt_bool(&at, t, "integer")?.unwrap_or(false);
            let value = match (opt_number(&at, t, "value")?, prev) {
                (Some(v), _) => v,
                (None, Some(WidgetKind::Slider { value, .. })) => *value,
                (None, _) => min,
            };
            let mut value = value.clamp(min, max);
            if integer {
                value = value.round();
            }
            (
                WidgetKind::Slider {
                    value,
                    min,
                    max,
                    integer,
                },
                need_label(label)?,
                callback_field("on_change")?,
            )
        }
        "combo" => {
            let Value::Table(list) = t.raw_get::<Value>("items")? else {
                return Err(LuaError::RuntimeError(format!(
                    "{at}: a combo needs 'items', a list of strings"
                )));
            };
            let mut items = Vec::new();
            for item in list.sequence_values::<Value>() {
                let item = match item? {
                    Value::String(s) => s.to_str()?.to_owned(),
                    Value::Integer(i) => i.to_string(),
                    Value::Number(n) => n.to_string(),
                    other => {
                        return Err(LuaError::RuntimeError(format!(
                            "{at}: combo items must be strings (got {})",
                            other.type_name()
                        )))
                    }
                };
                items.push(check_text(&at, "items", item)?);
                if items.len() > MAX_COMBO_ITEMS {
                    return Err(LuaError::RuntimeError(format!(
                        "{at}: a combo may have at most {MAX_COMBO_ITEMS} items"
                    )));
                }
            }
            if items.is_empty() {
                return Err(LuaError::RuntimeError(format!(
                    "{at}: a combo needs at least one item"
                )));
            }
            let index = match (opt_number(&at, t, "value")?, prev) {
                (Some(v), _) => {
                    if v.fract() != 0.0 || v < 1.0 || v > items.len() as f64 {
                        return Err(LuaError::RuntimeError(format!(
                            "{at}: combo 'value' must be an item number from 1 to {} (got {v})",
                            items.len()
                        )));
                    }
                    v as usize - 1
                }
                (None, Some(WidgetKind::Combo { index, .. })) => (*index).min(items.len() - 1),
                (None, _) => 0,
            };
            (
                WidgetKind::Combo { items, index },
                need_label(label)?,
                callback_field("on_change")?,
            )
        }
        other => {
            return Err(LuaError::RuntimeError(format!(
                "{at}: unknown type '{other}' (use label, button, checkbox, slider, combo or separator)"
            )))
        }
    };
    Ok((
        Widget {
            id,
            label,
            tooltip,
            disabled,
            kind,
            callback: None,
        },
        callback,
    ))
}

fn widget_value(lua: &Lua, w: &Widget) -> LuaResult<Value> {
    Ok(match &w.kind {
        WidgetKind::Label { text } => Value::String(lua.create_string(text)?),
        WidgetKind::Checkbox { value } => Value::Boolean(*value),
        WidgetKind::Slider { value, .. } => Value::Number(*value),
        WidgetKind::Combo { index, .. } => Value::Integer(*index as i64 + 1),
        WidgetKind::Button | WidgetKind::Separator => Value::Nil,
    })
}

fn set_widget_value(func: &str, w: &mut Widget, value: Value) -> LuaResult<()> {
    let wid = w.id.clone().unwrap_or_default();
    let wtype = w.kind.type_name();
    let bad = |want: &str, got: &Value| {
        fail(
            func,
            format!(
                "'{wid}' is a {wtype} and takes a {want} (got {})",
                got.type_name()
            ),
        )
    };
    match (&mut w.kind, &value) {
        (WidgetKind::Label { text }, Value::String(s)) => {
            *text = check_text(func, "text", s.to_str()?.to_owned())?;
        }
        (WidgetKind::Checkbox { value: v }, Value::Boolean(b)) => *v = *b,
        (
            WidgetKind::Slider {
                value: v,
                min,
                max,
                integer,
            },
            Value::Integer(_) | Value::Number(_),
        ) => {
            let n = match value {
                Value::Integer(i) => i as f64,
                Value::Number(n) if n.is_finite() => n,
                _ => return Err(fail(func, "slider value must be finite")),
            };
            *v = n.clamp(*min, *max);
            if *integer {
                *v = v.round();
            }
        }
        (WidgetKind::Combo { items, index }, Value::Integer(_) | Value::Number(_)) => {
            let n = match value {
                Value::Integer(i) => i as f64,
                Value::Number(n) => n,
                _ => unreachable!(),
            };
            if n.fract() != 0.0 || n < 1.0 || n > items.len() as f64 {
                return Err(fail(
                    func,
                    format!("combo value must be from 1 to {} (got {n})", items.len()),
                ));
            }
            *index = n as usize - 1;
        }
        (WidgetKind::Label { .. }, v) => return Err(bad("string", v)),
        (WidgetKind::Checkbox { .. }, v) => return Err(bad("boolean", v)),
        (WidgetKind::Slider { .. } | WidgetKind::Combo { .. }, v) => return Err(bad("number", v)),
        (WidgetKind::Button | WidgetKind::Separator, _) => {
            return Err(fail(func, format!("a {wtype} has no value")))
        }
    }
    Ok(())
}

// ----------------------------------------------------------------------------
// Lua bindings
// ----------------------------------------------------------------------------

fn upgrade(weak: &Weak<ModVmHandle>) -> LuaResult<Arc<ModVmHandle>> {
    weak.upgrade()
        .ok_or_else(|| LuaError::RuntimeError("mod VM unloaded".to_owned()))
}

/// Builds the window object handed back to Lua (`win:open()`, `win:set_widgets{...}`, ...).
fn window_object(lua: &Lua, vm: &Arc<ModVmHandle>, win: &Arc<LuaWindow>) -> LuaResult<Table> {
    let obj = lua.create_table()?;
    obj.raw_set("id", win.local_id.as_str())?;
    obj.raw_set("title", win.title.as_str())?;
    if let Some(k) = win.hotkey {
        obj.raw_set("hotkey", k.to_string())?;
    }

    let w = Arc::clone(win);
    let weak = Arc::downgrade(vm);
    obj.raw_set(
        "set_widgets",
        lua.create_function(move |_, (_this, list): (Value, Value)| {
            const F: &str = "win:set_widgets";
            let vm = upgrade(&weak)?;
            let Value::Table(list) = list else {
                return Err(fail(F, "expected a list of widget tables"));
            };
            let previous = lock(&w.state).widgets.clone();
            let mut parsed = Vec::new();
            let mut seen_ids = std::collections::BTreeSet::new();
            for (i, entry) in list.sequence_values::<Value>().enumerate() {
                let Value::Table(t) = entry? else {
                    return Err(fail(F, format!("widget {} must be a table", i + 1)));
                };
                let (widget, cb) = parse_widget(F, i + 1, &t, &previous)?;
                if let Some(id) = &widget.id {
                    if !seen_ids.insert(id.clone()) {
                        return Err(fail(F, format!("widget id '{id}' is used twice")));
                    }
                }
                parsed.push((widget, cb));
                if parsed.len() > MAX_WIDGETS_PER_WINDOW {
                    return Err(fail(
                        F,
                        format!("a window may have at most {MAX_WIDGETS_PER_WINDOW} widgets"),
                    ));
                }
            }
            // Everything parsed: register callbacks and swap the list in one step.
            let mut widgets = Vec::with_capacity(parsed.len());
            for (mut widget, cb) in parsed {
                if let Some(f) = cb {
                    widget.callback = Some(vm.register_lua_callback(f)?);
                }
                widgets.push(widget);
            }
            let old_tokens = w.callback_tokens();
            {
                let mut st = lock(&w.state);
                st.widgets = widgets;
            }
            for t in old_tokens {
                vm.release_lua_value(t);
            }
            Ok(())
        })?,
    )?;

    let w = Arc::clone(win);
    obj.raw_set(
        "get",
        lua.create_function(move |lua, (_this, id): (Value, String)| {
            let st = lock(&w.state);
            match st
                .widgets
                .iter()
                .find(|x| x.id.as_deref() == Some(id.as_str()))
            {
                Some(widget) => widget_value(lua, widget),
                None => Ok(Value::Nil),
            }
        })?,
    )?;

    let w = Arc::clone(win);
    obj.raw_set(
        "set",
        lua.create_function(move |_, (_this, id, value): (Value, String, Value)| {
            const F: &str = "win:set";
            let mut st = lock(&w.state);
            let Some(widget) = st
                .widgets
                .iter_mut()
                .find(|x| x.id.as_deref() == Some(id.as_str()))
            else {
                return Err(fail(F, format!("no widget with id '{id}'")));
            };
            set_widget_value(F, widget, value)
        })?,
    )?;

    let w = Arc::clone(win);
    obj.raw_set(
        "open",
        lua.create_function(move |_, _this: Value| {
            w.set_open(true);
            Ok(())
        })?,
    )?;
    let w = Arc::clone(win);
    obj.raw_set(
        "close",
        lua.create_function(move |_, _this: Value| {
            w.set_open(false);
            Ok(())
        })?,
    )?;
    let w = Arc::clone(win);
    obj.raw_set(
        "toggle",
        lua.create_function(move |_, _this: Value| {
            let open = !w.is_open();
            w.set_open(open);
            Ok(w.is_open())
        })?,
    )?;
    let w = Arc::clone(win);
    obj.raw_set(
        "is_open",
        lua.create_function(move |_, _this: Value| Ok(w.is_open()))?,
    )?;
    let w = Arc::clone(win);
    obj.raw_set(
        "is_shown",
        lua.create_function(move |_, _this: Value| Ok(w.registry_live().is_some()))?,
    )?;

    let w = Arc::clone(win);
    let weak = Arc::downgrade(vm);
    obj.raw_set(
        "destroy",
        lua.create_function(move |_, _this: Value| {
            let vm = upgrade(&weak)?;
            w.unregister();
            for t in w.callback_tokens() {
                vm.release_lua_value(t);
            }
            lock(&w.state).widgets.clear();
            lock(&vm.ui_windows).retain(|x| !Arc::ptr_eq(x, &w));
            Ok(())
        })?,
    )?;
    Ok(obj)
}

fn parse_key(func: &str, s: &str) -> LuaResult<KeyChord> {
    KeyChord::parse(s).map_err(|e| fail(func, format!("'hotkey': {e}")))
}

fn parse_fraction_pair(func: &str, t: &Table, field: &str) -> LuaResult<Option<[f32; 2]>> {
    match t.raw_get::<Value>(field)? {
        Value::Nil => Ok(None),
        Value::Table(p) => {
            let a: f64 = p.raw_get(1)?;
            let b: f64 = p.raw_get(2)?;
            if !(0.0..=1.0).contains(&a) || !(0.0..=1.0).contains(&b) {
                return Err(fail(
                    func,
                    format!("'{field}' values are fractions of the screen, 0 to 1"),
                ));
            }
            Ok(Some([a as f32, b as f32]))
        }
        other => Err(fail(
            func,
            format!("'{field}' must be {{x, y}} (got {})", other.type_name()),
        )),
    }
}

/// Builds the top-level `fablex.ui` table.
pub(crate) fn build_ui_table(vm: &Arc<ModVmHandle>, host: &Arc<HostShared>) -> LuaResult<Table> {
    let lua = &vm.lua;
    let tbl = lua.create_table()?;

    let h = Arc::clone(host);
    tbl.raw_set(
        "is_available",
        lua.create_function(move |_, ()| {
            Ok(h.overlay_ui()
                .is_some_and(|r| fablex_bridge_api::FableUiBridge::is_overlay_enabled(&*r)))
        })?,
    )?;

    let weak = Arc::downgrade(vm);
    let h = Arc::clone(host);
    tbl.raw_set(
        "create_window",
        lua.create_function(move |lua, spec: Value| {
            const F: &str = "fablex.ui.create_window";
            let vm = upgrade(&weak)?;
            let Value::Table(t) = spec else {
                return Err(fail(
                    F,
                    "expected a table like { id = \"cheats\", title = \"Cheats\" }",
                ));
            };
            let local_id = opt_string(F, &t, "id")?
                .ok_or_else(|| fail(F, "'id' is required (a-z, 0-9, '_' or '-')"))?;
            check_local_id(F, "id", &local_id)?;
            let title = opt_string(F, &t, "title")?.unwrap_or_else(|| local_id.clone());
            if title.is_empty() {
                return Err(fail(F, "'title' must not be empty"));
            }
            let hotkey = opt_string(F, &t, "hotkey")?
                .filter(|s| !s.trim().is_empty())
                .map(|s| parse_key(F, &s))
                .transpose()?;
            let open = opt_bool(F, &t, "open")?.unwrap_or(false);
            let capture = opt_bool(F, &t, "capture_input")?.unwrap_or(true);
            let size = parse_fraction_pair(F, &t, "size")?;
            let pos = parse_fraction_pair(F, &t, "pos")?;

            let full_id = format!("{}.{}", vm.mod_id, local_id);
            validate_window_id(&full_id).map_err(|e| fail(F, e))?;
            {
                let wins = lock(&vm.ui_windows);
                if wins.iter().any(|w| w.local_id == local_id) {
                    return Err(fail(F, format!("this mod already has a window '{local_id}'")));
                }
                if wins.len() >= MAX_WINDOWS_PER_MOD {
                    return Err(fail(
                        F,
                        format!("a mod may create at most {MAX_WINDOWS_PER_MOD} windows"),
                    ));
                }
            }

            let state = Arc::new(Mutex::new(WindowState::default()));
            let mut ws = WindowSpec::interactive(&full_id, &title);
            ws.toggle_key = hotkey;
            ws.initially_open = open;
            if !capture {
                ws.captures_input = InputCaptureState::default();
            }
            ws.default_size = size.unwrap_or([0.3, 0.5]);
            ws.default_pos = pos.unwrap_or([0.05, 0.2]);

            let draw_state = Arc::clone(&state);
            let draw: WindowDrawCallback = Arc::new(move |ui: &mut dyn WidgetUi| {
                lock(&draw_state).draw(ui);
            });

            let registry = h.overlay_ui();
            let mut effective_hotkey = hotkey;
            let handle = match &registry {
                None => None,
                Some(reg) => match reg.register_window(&vm.mod_id, ws.clone(), Arc::clone(&draw)) {
                    Ok(handle) => Some(handle),
                    Err(e) if hotkey.is_some() => {
                        // Most likely the key belongs to another window: keep the window,
                        // drop the key, and tell the author.
                        h.record_log(
                            &vm.mod_id,
                            "warn",
                            format!(
                                "{F}: window '{local_id}' has no hotkey ({e}); open it with win:open()"
                            ),
                        );
                        ws.toggle_key = None;
                        effective_hotkey = None;
                        reg.register_window(&vm.mod_id, ws, draw).ok()
                    }
                    Err(e) => {
                        h.record_log(
                            &vm.mod_id,
                            "warn",
                            format!("{F}: window '{local_id}' is not shown: {e}"),
                        );
                        None
                    }
                },
            };

            let win = Arc::new(LuaWindow {
                local_id,
                full_id,
                title,
                hotkey: effective_hotkey,
                registry: registry
                    .as_ref()
                    .map_or_else(Weak::new, Arc::downgrade),
                handle: Mutex::new(handle),
                state,
            });
            lock(&vm.ui_windows).push(Arc::clone(&win));
            window_object(lua, &vm, &win)
        })?,
    )?;
    Ok(tbl)
}

/// LuaLS stubs for `fablex.ui`, appended to the generated `fablex_api.lua`.
pub(crate) const UI_LUALS_STUBS: &str = r#"
-- Overlay windows for Lua mods (0.x-experimental). Core keeps your widget list and draws it
-- every frame, so no Lua runs while drawing; clicks and changes reach your callbacks on
-- your next tick.

---@class FablexUi
local FablexUi = {}

---Whether the overlay is on, so windows will be shown. Windows created while it is off
---still work as objects but are never drawn.
---@return boolean
function FablexUi.is_available() end

---@class FablexWindowSpec
---@field id string Short id, unique within your mod (a-z, 0-9, '_', '-')
---@field title? string Title bar text (default: the id)
---@field hotkey? string Key that toggles the window, like "F7" or "Ctrl+K"
---@field open? boolean Open right away (default false)
---@field capture_input? boolean Keep keyboard, mouse and controller from the game while open (default true)
---@field size? number[] {width, height} as fractions of the screen (default {0.3, 0.5})
---@field pos? number[] {x, y} of the top-left corner as fractions of the screen

---@class FablexWidget
---@field type "label"|"button"|"checkbox"|"slider"|"combo"|"separator"
---@field id? string Needed for win:get and win:set, and to keep a value across set_widgets calls
---@field label? string Text next to the control (labels use `text`)
---@field text? string Text of a label
---@field tooltip? string Shown while the mouse is over the widget
---@field disabled? boolean Greyed out and not clickable
---@field value? boolean|number Checkbox state, slider value, or combo item number (from 1)
---@field min? number Slider minimum
---@field max? number Slider maximum
---@field integer? boolean Slider moves in whole numbers
---@field items? string[] Combo choices
---@field on_click? fun() Button callback
---@field on_change? fun(value: any, item?: string) Checkbox, slider (when released) or combo callback

---A window created with fablex.ui.create_window.
---@class FablexWindow
---@field id string
---@field title string
---@field hotkey? string The hotkey in effect (nil if none or if another window owns it)
local FablexWindow = {}

---Replaces the widget list. Widgets that keep their id and type but leave out `value`
---keep their current value.
---@param widgets FablexWidget[]
function FablexWindow:set_widgets(widgets) end

---Current value of the widget with this id (label text, checkbox state, slider value,
---combo item number), or nil.
---@param id string
---@return any
function FablexWindow:get(id) end

---Sets a widget's value without calling its on_change.
---@param id string
---@param value any
function FablexWindow:set(id, value) end

function FablexWindow:open() end

function FablexWindow:close() end

---@return boolean open
function FablexWindow:toggle() end

---@return boolean
function FablexWindow:is_open() end

---Whether the window is registered with the overlay (false when the overlay is off).
---@return boolean
function FablexWindow:is_shown() end

---Removes the window. The object does nothing afterwards.
function FablexWindow:destroy() end

---Creates a window drawn by core from the widget list you give it with set_widgets.
---@param spec FablexWindowSpec
---@return FablexWindow
function FablexUi.create_window(spec) end

---@class FablexApi
---@field ui FablexUi
fablex.ui = FablexUi
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use fablex_bridge_api::RecordingUi;

    fn w(id: &str, kind: WidgetKind, cb: Option<u64>) -> Widget {
        Widget {
            id: Some(id.into()),
            label: id.to_uppercase(),
            tooltip: None,
            disabled: false,
            kind,
            callback: cb,
        }
    }

    #[test]
    fn draw_queues_events_without_lua() {
        let mut st = WindowState {
            widgets: vec![
                w("heal", WidgetKind::Button, Some(1)),
                w("god", WidgetKind::Checkbox { value: false }, Some(2)),
                w(
                    "dmg",
                    WidgetKind::Slider {
                        value: 1.0,
                        min: 0.0,
                        max: 10.0,
                        integer: false,
                    },
                    Some(3),
                ),
                w(
                    "item",
                    WidgetKind::Combo {
                        items: vec!["a".into(), "b".into()],
                        index: 0,
                    },
                    Some(4),
                ),
            ],
            ..WindowState::default()
        };
        let mut ui = RecordingUi::new();
        st.draw(&mut ui);
        assert!(st.events.is_empty());
        assert!(ui.drew("button:HEAL"));

        let mut ui = RecordingUi::new();
        ui.click("HEAL");
        ui.toggle_checkbox("GOD");
        ui.set_slider("DMG", 4.5);
        ui.pick("ITEM", 1);
        st.draw(&mut ui);
        let got: Vec<(u64, EventValue)> = st
            .events
            .iter()
            .map(|e| (e.token, e.value.clone()))
            .collect();
        assert_eq!(
            got,
            vec![
                (1, EventValue::Click),
                (2, EventValue::Bool(true)),
                (3, EventValue::Number(4.5)),
                (4, EventValue::Combo(1, "b".into())),
            ]
        );
        assert_eq!(st.widgets[1].kind, WidgetKind::Checkbox { value: true });
    }

    #[test]
    fn disabled_widgets_do_not_fire_and_queue_is_bounded() {
        let mut b = w("b", WidgetKind::Button, Some(9));
        b.disabled = true;
        let mut st = WindowState {
            widgets: vec![b],
            ..WindowState::default()
        };
        let mut ui = RecordingUi::new();
        ui.click("B");
        st.draw(&mut ui);
        assert!(st.events.is_empty());

        st.widgets[0].disabled = false;
        for _ in 0..(MAX_PENDING_EVENTS + 5) {
            let mut ui = RecordingUi::new();
            ui.click("B");
            st.draw(&mut ui);
        }
        assert_eq!(st.events.len(), MAX_PENDING_EVENTS);
        assert_eq!(st.dropped_events, 5);
    }
}
