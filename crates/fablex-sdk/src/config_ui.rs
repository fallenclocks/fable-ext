//! Declarative per-mod settings description (`<mod_dir>/config.ui.toml`) for a future in-game
//! settings menu, plus the shared value validator/clamper.
//!
//! The file is TOML (like `config.defaults.toml`, so authors can comment it) and is validated
//! structurally by `schemas/config_ui.schema.json`. Each setting maps a dotted key onto a value
//! in `config.defaults.toml`. This module intentionally contains no rendering code: the menu and
//! `fablex.config.set` are expected to share [`ConfigUiDocument::coerce_user_value`].
//!
//! Values are exchanged as [`serde_json::Value`], the same type the Lua bindings use.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};

use crate::config::{read_toml_value_file, ConfigError, MAX_CONFIG_FILE_BYTES};
use crate::fs_util::{read_file_bounded, ReadBoundedError};
use crate::keybind::Modifiers;

/// File name of the settings description inside a mod directory.
pub const CONFIG_UI_FILE_NAME: &str = "config.ui.toml";

/// Supported `schema_version` of the settings description.
pub const CONFIG_UI_SCHEMA_VERSION: u32 = 1;

/// Default `max_length` for string settings.
pub const DEFAULT_STRING_MAX_LENGTH: usize = 256;

/// Errors loading a settings description file.
#[derive(Debug, thiserror::Error)]
pub enum ConfigUiError {
    /// Filesystem error reading the file.
    #[error("config UI I/O error at '{path}': {source}")]
    Io {
        /// Path involved.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: io::Error,
    },
    /// File exceeded [`MAX_CONFIG_FILE_BYTES`].
    #[error("config UI file '{path}' exceeds maximum allowed size ({actual} > {max} bytes)")]
    FileTooLarge {
        /// Path of the file.
        path: PathBuf,
        /// Observed size.
        actual: u64,
        /// Maximum size.
        max: usize,
    },
    /// TOML syntax or shape error.
    #[error("failed to parse config UI TOML: {0}")]
    Parse(#[from] Box<toml::de::Error>),
    /// `config.defaults.toml` could not be read.
    #[error(transparent)]
    Defaults(#[from] ConfigError),
}

/// Why a user-supplied or default value is not acceptable for a setting.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ConfigValueError {
    /// No setting is declared for the key.
    #[error("no setting declared for key '{0}'")]
    UnknownKey(String),
    /// JSON/TOML type differs from the setting type.
    #[error("expected {expected}, found {found}")]
    TypeMismatch {
        /// Expected type name.
        expected: &'static str,
        /// Observed type name.
        found: &'static str,
    },
    /// Numeric value outside `[min, max]`.
    #[error("value {value} is outside the allowed range [{min}, {max}]")]
    OutOfRange {
        /// Offending value.
        value: String,
        /// Lower bound.
        min: String,
        /// Upper bound.
        max: String,
    },
    /// Enum value is not one of the declared options.
    #[error("'{0}' is not one of the declared options")]
    NotAnOption(String),
    /// String longer than `max_length`.
    #[error("string has {len} characters, exceeding max_length {max}")]
    TooLong {
        /// Observed length in characters.
        len: usize,
        /// Maximum length.
        max: usize,
    },
    /// Keybind table malformed.
    #[error("invalid keybind value: {0}")]
    InvalidKeybind(String),
    /// Color string or RGBA array malformed.
    #[error("invalid color value: {0}")]
    InvalidColor(String),
    /// The setting's own `min`/`max` are inverted or not finite, so no value can be
    /// validated. `fablex check` reports this as FX-E113.
    #[error("setting has invalid bounds [{min}, {max}]")]
    InvalidBounds {
        /// Declared lower bound.
        min: String,
        /// Declared upper bound.
        max: String,
    },
}

/// Conditional visibility predicate evaluated against a mod's effective config values.
///
/// When both `equals` and `not_equals` are omitted, the guard checks whether the referenced
/// key is truthy (non-false, non-zero, non-empty string, non-null).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VisibleWhen {
    /// Dotted config key to inspect.
    pub key: String,
    /// Show when the key equals this scalar value.
    #[serde(default)]
    pub equals: Option<Value>,
    /// Show when the key does not equal this scalar value.
    #[serde(default)]
    pub not_equals: Option<Value>,
}

impl VisibleWhen {
    /// Evaluates whether this visibility condition is satisfied against `values`.
    #[must_use]
    pub fn is_satisfied(&self, values: &serde_json::Map<String, Value>) -> bool {
        let current = crate::config_path::get_dotted(values, &self.key);
        if let Some(ref eq) = self.equals {
            return current.is_some_and(|v| scalar_json_eq(v, eq));
        }
        if let Some(ref neq) = self.not_equals {
            return current.is_none_or(|v| !scalar_json_eq(v, neq));
        }
        match current {
            Some(Value::Bool(b)) => *b,
            Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
            Some(Value::String(s)) => !s.is_empty(),
            Some(Value::Array(a)) => !a.is_empty(),
            Some(Value::Object(m)) => !m.is_empty(),
            Some(Value::Null) | None => false,
        }
    }
}

fn scalar_json_eq(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) if a.is_number() && b.is_number() => x == y,
        _ => a == b,
    }
}

/// A problem found while validating a [`ConfigUiDocument`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigUiIssue {
    /// Where the problem is (`page/section/key`, or the document for global problems).
    pub location: String,
    /// Human-readable explanation.
    pub message: String,
}

impl ConfigUiIssue {
    fn new(location: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            location: location.into(),
            message: message.into(),
        }
    }
}

/// One selectable option of an enum setting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnumOption {
    /// Value stored in the config file.
    pub value: String,
    /// Label shown in the dropdown.
    pub label: String,
}

/// Type-specific part of a [`Setting`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SettingKind {
    /// Toggle.
    Bool,
    /// Integer slider.
    Int {
        /// Inclusive lower bound.
        min: i64,
        /// Inclusive upper bound.
        max: i64,
        /// Slider increment (defaults to 1).
        #[serde(default = "default_int_step")]
        step: i64,
    },
    /// Floating-point slider.
    Float {
        /// Inclusive lower bound.
        min: f64,
        /// Inclusive upper bound.
        max: f64,
        /// Slider increment; `None` means continuous.
        #[serde(default)]
        step: Option<f64>,
    },
    /// Dropdown over string options.
    Enum {
        /// Declared options.
        options: Vec<EnumOption>,
    },
    /// Single-line text.
    String {
        /// Maximum length in Unicode characters.
        #[serde(default = "default_string_max_length")]
        max_length: usize,
    },
    /// Key chord; value is `{ key = "F8", modifiers = ["ctrl"] }`.
    Keybind,
    /// RGBA color picker; value is `"#RRGGBB"`, `"#RRGGBBAA"`, or `[r, g, b, a]` in `0.0..=1.0`.
    Color {
        /// Whether the alpha channel is editable (defaults to `true`).
        #[serde(default = "default_true")]
        alpha: bool,
    },
}

const fn default_int_step() -> i64 {
    1
}

const fn default_string_max_length() -> usize {
    DEFAULT_STRING_MAX_LENGTH
}

const fn default_true() -> bool {
    true
}

/// A single typed setting bound to a key in `config.defaults.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Setting {
    /// Dotted path into the config tables.
    pub key: String,
    /// Label shown in the menu.
    pub label: String,
    /// Optional hover text.
    #[serde(default)]
    pub tooltip: Option<String>,
    /// Whether a change only applies after restarting the game.
    #[serde(default)]
    pub requires_restart: bool,
    /// Optional conditional visibility predicate.
    #[serde(default)]
    pub visible_when: Option<VisibleWhen>,
    /// Type and bounds.
    #[serde(flatten)]
    pub kind: SettingKind,
}

/// A titled group of settings within a page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Section {
    /// Identifier unique within the page.
    pub id: String,
    /// Section heading.
    pub label: String,
    /// Optional description.
    #[serde(default)]
    pub description: Option<String>,
    /// Optional conditional visibility predicate for the whole section.
    #[serde(default)]
    pub visible_when: Option<VisibleWhen>,
    /// Settings in display order.
    pub settings: Vec<Setting>,
}

/// A menu page (tab).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Page {
    /// Identifier unique within the document.
    pub id: String,
    /// Tab label.
    pub label: String,
    /// Optional description.
    #[serde(default)]
    pub description: Option<String>,
    /// Sections in display order.
    pub sections: Vec<Section>,
}

/// Parsed `config.ui.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigUiDocument {
    /// Must equal [`CONFIG_UI_SCHEMA_VERSION`].
    pub schema_version: u32,
    /// Optional menu title.
    #[serde(default)]
    pub title: Option<String>,
    /// Optional BCP-47 base locale for strings written directly in `config.ui.toml` (e.g. `"en"`).
    #[serde(default)]
    pub default_locale: Option<String>,
    /// Pages in display order.
    pub pages: Vec<Page>,
}

/// Optional localized text overrides loaded from `<mod_dir>/locales/<lang>.toml` (`#285`).
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ConfigUiLocale {
    /// Localized document title.
    pub title: Option<String>,
    /// Localized page headings/descriptions keyed by `page.id`.
    pub pages: std::collections::BTreeMap<String, LocalizedGroupText>,
    /// Localized section headings/descriptions keyed by `"<page_id>.<section_id>"` or `"<section_id>"`.
    pub sections: std::collections::BTreeMap<String, LocalizedGroupText>,
    /// Localized setting labels, tooltips, and enum option labels keyed by setting `key`.
    pub settings: std::collections::BTreeMap<String, LocalizedSettingText>,
}

/// Localized label and description for a page or section.
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct LocalizedGroupText {
    /// Override heading label.
    pub label: Option<String>,
    /// Override description text.
    pub description: Option<String>,
}

/// Localized label, tooltip, and enum option labels for a setting.
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct LocalizedSettingText {
    /// Override setting label.
    pub label: Option<String>,
    /// Override hover tooltip.
    pub tooltip: Option<String>,
    /// Override enum option labels keyed by option `value`.
    pub options: std::collections::BTreeMap<String, String>,
}

/// Sanitizes a BCP-47 locale tag (`"fr-FR"`, `"de"`, `"zh_CN"`) and returns candidate file stems
/// in fallback order (exact tag first, then primary language subtag). Rejects path separators.
#[must_use]
pub fn locale_candidates(locale: &str) -> Vec<String> {
    let trimmed = locale.trim();
    if trimmed.is_empty()
        || trimmed.len() > 32
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Vec::new();
    }
    let normalized = trimmed.replace('_', "-");
    let mut out = vec![normalized.clone()];
    let lower = normalized.to_ascii_lowercase();
    if lower != normalized {
        out.push(lower.clone());
    }
    if let Some((lang, _)) = lower.split_once('-') {
        if !lang.is_empty() && !out.iter().any(|s| s == lang) {
            out.push(lang.to_owned());
        }
    }
    out
}

impl ConfigUiDocument {
    /// Parses a settings description from TOML text without semantic validation.
    pub fn from_toml_str(text: &str) -> Result<Self, ConfigUiError> {
        toml::from_str(text).map_err(|e| ConfigUiError::Parse(Box::new(e)))
    }

    /// Loads `<mod_dir>/config.ui.toml`; `Ok(None)` when the mod ships none.
    pub fn load(mod_dir: &Path) -> Result<Option<Self>, ConfigUiError> {
        Self::load_source(mod_dir)?
            .as_deref()
            .map(Self::from_toml_str)
            .transpose()
    }

    /// Loads `<mod_dir>/config.ui.toml` and overlays `<mod_dir>/locales/<lang>.toml` when `locale`
    /// is specified and a matching locale file exists.
    pub fn load_localized(
        mod_dir: &Path,
        locale: Option<&str>,
    ) -> Result<Option<Self>, ConfigUiError> {
        let Some(mut doc) = Self::load(mod_dir)? else {
            return Ok(None);
        };
        if let Some(lang) = locale.map(str::trim).filter(|s| !s.is_empty()) {
            let _ = doc.apply_locale_dir(mod_dir, lang);
        }
        Ok(Some(doc))
    }

    /// Applies an already-parsed [`ConfigUiLocale`] overlay in place.
    pub fn apply_locale(&mut self, locale: &ConfigUiLocale) {
        if let Some(ref title) = locale.title {
            if !title.trim().is_empty() {
                self.title = Some(title.clone());
            }
        }
        for page in &mut self.pages {
            if let Some(lp) = locale.pages.get(&page.id) {
                if let Some(ref label) = lp.label {
                    if !label.trim().is_empty() {
                        page.label = label.clone();
                    }
                }
                if let Some(ref desc) = lp.description {
                    if !desc.trim().is_empty() {
                        page.description = Some(desc.clone());
                    }
                }
            }
            for section in &mut page.sections {
                let qualified = format!("{}.{}", page.id, section.id);
                if let Some(ls) = locale
                    .sections
                    .get(&qualified)
                    .or_else(|| locale.sections.get(&section.id))
                {
                    if let Some(ref label) = ls.label {
                        if !label.trim().is_empty() {
                            section.label = label.clone();
                        }
                    }
                    if let Some(ref desc) = ls.description {
                        if !desc.trim().is_empty() {
                            section.description = Some(desc.clone());
                        }
                    }
                }
                for setting in &mut section.settings {
                    if let Some(lset) = locale.settings.get(&setting.key) {
                        if let Some(ref label) = lset.label {
                            if !label.trim().is_empty() {
                                setting.label = label.clone();
                            }
                        }
                        if let Some(ref tip) = lset.tooltip {
                            if !tip.trim().is_empty() {
                                setting.tooltip = Some(tip.clone());
                            }
                        }
                        if let SettingKind::Enum { ref mut options } = setting.kind {
                            for opt in options {
                                if let Some(lbl) = lset.options.get(&opt.value) {
                                    if !lbl.trim().is_empty() {
                                        opt.label = lbl.clone();
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    /// Searches `<mod_dir>/locales/` for a translation file matching `locale` (e.g. `fr-FR.toml`
    /// then `fr.toml`) and applies it in place. Returns `true` when a translation file was applied.
    pub fn apply_locale_dir(&mut self, mod_dir: &Path, locale: &str) -> bool {
        let locales_dir = mod_dir.join("locales");
        if !locales_dir.is_dir() {
            return false;
        }
        for stem in locale_candidates(locale) {
            let candidate = locales_dir.join(format!("{stem}.toml"));
            let Ok(bytes) = read_file_bounded(&candidate, MAX_CONFIG_FILE_BYTES) else {
                continue;
            };
            let Ok(text) = String::from_utf8(bytes) else {
                continue;
            };
            if let Ok(parsed) = toml::from_str::<ConfigUiLocale>(&text) {
                self.apply_locale(&parsed);
                return true;
            }
        }
        false
    }

    /// Reads the original UI source under the runtime size limit for schema validation.
    pub fn load_source(mod_dir: &Path) -> Result<Option<String>, ConfigUiError> {
        let path = mod_dir.join(CONFIG_UI_FILE_NAME);
        match read_file_bounded(&path, MAX_CONFIG_FILE_BYTES) {
            Ok(bytes) => {
                let text = String::from_utf8(bytes).map_err(|e| ConfigUiError::Io {
                    path: path.clone(),
                    source: io::Error::new(io::ErrorKind::InvalidData, e),
                })?;
                Ok(Some(text))
            }
            Err(ReadBoundedError::Io(source)) if source.kind() == io::ErrorKind::NotFound => {
                Ok(None)
            }
            Err(ReadBoundedError::Io(source)) => Err(ConfigUiError::Io { path, source }),
            Err(ReadBoundedError::FileTooLarge { actual, max }) => {
                Err(ConfigUiError::FileTooLarge { path, actual, max })
            }
        }
    }

    /// Loads `<mod_dir>/config.defaults.toml` as a JSON value for
    /// [`validate_against_defaults`](Self::validate_against_defaults).
    pub fn load_defaults(mod_dir: &Path) -> Result<Value, ConfigUiError> {
        let toml_val = read_toml_value_file(&mod_dir.join("config.defaults.toml"))?;
        // toml::Value always converts to JSON (datetimes become strings).
        Ok(serde_json::to_value(toml_val).unwrap_or(Value::Null))
    }

    /// Iterates all settings in display order.
    pub fn settings(&self) -> impl Iterator<Item = &Setting> {
        self.pages
            .iter()
            .flat_map(|p| p.sections.iter())
            .flat_map(|s| s.settings.iter())
    }

    /// Finds the setting bound to `key`.
    #[must_use]
    pub fn setting(&self, key: &str) -> Option<&Setting> {
        self.settings().find(|s| s.key == key)
    }

    /// Validates `value` for `key` and clamps numerics to bounds (and snaps them to `step`).
    ///
    /// Shared entry point for the future menu and `fablex.config.set`. Type mismatches,
    /// unknown enum values, overlong strings and malformed keybinds are rejected rather than
    /// repaired. Unknown keys yield [`ConfigValueError::UnknownKey`] so callers can decide
    /// whether to pass undeclared keys through.
    pub fn coerce_user_value(&self, key: &str, value: &Value) -> Result<Value, ConfigValueError> {
        let setting = self
            .setting(key)
            .ok_or_else(|| ConfigValueError::UnknownKey(key.to_owned()))?;
        setting.kind.coerce(value)
    }

    /// Checks document-internal invariants (ids, uniqueness, bounds, options).
    #[must_use]
    pub fn validate_structure(&self) -> Vec<ConfigUiIssue> {
        let mut out = Vec::new();
        if self.schema_version != CONFIG_UI_SCHEMA_VERSION {
            out.push(ConfigUiIssue::new(
                "document",
                format!(
                    "schema_version must be {CONFIG_UI_SCHEMA_VERSION}, found {}",
                    self.schema_version
                ),
            ));
        }
        if self.pages.is_empty() {
            out.push(ConfigUiIssue::new(
                "document",
                "at least one page is required",
            ));
        }
        let mut page_ids = BTreeSet::new();
        let mut keys = BTreeSet::new();
        for page in &self.pages {
            if !is_id(&page.id) {
                out.push(ConfigUiIssue::new(&page.id, "invalid page id"));
            }
            if !page_ids.insert(page.id.as_str()) {
                out.push(ConfigUiIssue::new(&page.id, "duplicate page id"));
            }
            let mut section_ids = BTreeSet::new();
            for section in &page.sections {
                let sloc = format!("{}/{}", page.id, section.id);
                if !is_id(&section.id) {
                    out.push(ConfigUiIssue::new(&sloc, "invalid section id"));
                }
                if !section_ids.insert(section.id.as_str()) {
                    out.push(ConfigUiIssue::new(
                        &sloc,
                        "duplicate section id within page",
                    ));
                }
                if let Some(ref vw) = section.visible_when {
                    validate_visible_when(&sloc, vw, &mut out);
                }
                for setting in &section.settings {
                    let loc = format!("{sloc}/{}", setting.key);
                    if !is_config_key(&setting.key) {
                        out.push(ConfigUiIssue::new(&loc, "invalid config key path"));
                    }
                    if !keys.insert(setting.key.as_str()) {
                        out.push(ConfigUiIssue::new(
                            &loc,
                            "key is bound by more than one setting",
                        ));
                    }
                    if setting.label.trim().is_empty() {
                        out.push(ConfigUiIssue::new(&loc, "label must not be empty"));
                    }
                    if let Some(ref vw) = setting.visible_when {
                        validate_visible_when(&loc, vw, &mut out);
                    }
                    setting.kind.validate_structure(&loc, &mut out);
                }
            }
        }
        out
    }

    /// Checks every setting against `config.defaults.toml` (as JSON): the key must exist, have
    /// the matching type, and sit within bounds / declared options.
    #[must_use]
    pub fn validate_against_defaults(&self, defaults: &Value) -> Vec<ConfigUiIssue> {
        let mut out = Vec::new();
        for page in &self.pages {
            for section in &page.sections {
                let sloc = format!("{}/{}", page.id, section.id);
                if let Some(ref vw) = section.visible_when {
                    if lookup_dotted(defaults, &vw.key).is_none() {
                        out.push(ConfigUiIssue::new(
                            &sloc,
                            format!(
                                "visible_when key '{}' does not exist in config.defaults.toml",
                                vw.key
                            ),
                        ));
                    }
                }
                for setting in &section.settings {
                    let loc = format!("{}/{}/{}", page.id, section.id, setting.key);
                    if let Some(ref vw) = setting.visible_when {
                        if lookup_dotted(defaults, &vw.key).is_none() {
                            out.push(ConfigUiIssue::new(
                                &loc,
                                format!(
                                    "visible_when key '{}' does not exist in config.defaults.toml",
                                    vw.key
                                ),
                            ));
                        }
                    }
                    match lookup_dotted(defaults, &setting.key) {
                        None => out.push(ConfigUiIssue::new(
                            &loc,
                            format!(
                                "key '{}' does not exist in config.defaults.toml",
                                setting.key
                            ),
                        )),
                        Some(v) => {
                            if let Err(e) = setting.kind.check(v) {
                                out.push(ConfigUiIssue::new(
                                    &loc,
                                    format!("default value is not valid: {e}"),
                                ));
                            }
                        }
                    }
                }
            }
        }
        out
    }
}

fn validate_visible_when(loc: &str, vw: &VisibleWhen, out: &mut Vec<ConfigUiIssue>) {
    if !is_config_key(&vw.key) {
        out.push(ConfigUiIssue::new(
            loc,
            format!("visible_when key '{}' is not a valid config key", vw.key),
        ));
    }
    if vw.equals.is_some() && vw.not_equals.is_some() {
        out.push(ConfigUiIssue::new(
            loc,
            "visible_when cannot specify both 'equals' and 'not_equals'",
        ));
    }
    for (field, val) in [("equals", &vw.equals), ("not_equals", &vw.not_equals)] {
        if let Some(v) = val {
            if !matches!(v, Value::Bool(_) | Value::Number(_) | Value::String(_)) {
                out.push(ConfigUiIssue::new(
                    loc,
                    format!("visible_when.{field} must be a bool, number, or string"),
                ));
            }
        }
    }
}

impl SettingKind {
    fn validate_structure(&self, loc: &str, out: &mut Vec<ConfigUiIssue>) {
        match self {
            Self::Bool | Self::Keybind | Self::Color { .. } => {}
            Self::Int { min, max, step } => {
                if min > max {
                    out.push(ConfigUiIssue::new(
                        loc,
                        format!("min {min} exceeds max {max}"),
                    ));
                }
                if *step < 1 {
                    out.push(ConfigUiIssue::new(loc, "step must be >= 1"));
                }
            }
            Self::Float { min, max, step } => {
                if !min.is_finite() || !max.is_finite() || min > max {
                    out.push(ConfigUiIssue::new(
                        loc,
                        format!("min {min} and max {max} must be finite with min <= max"),
                    ));
                }
                if let Some(s) = step {
                    if !s.is_finite() || *s <= 0.0 {
                        out.push(ConfigUiIssue::new(
                            loc,
                            "step must be a positive finite number",
                        ));
                    }
                }
            }
            Self::Enum { options } => {
                if options.is_empty() {
                    out.push(ConfigUiIssue::new(loc, "enum needs at least one option"));
                }
                let mut seen = BTreeSet::new();
                for o in options {
                    if o.value.is_empty() || !seen.insert(o.value.as_str()) {
                        out.push(ConfigUiIssue::new(
                            loc,
                            format!("enum option value '{}' is empty or duplicated", o.value),
                        ));
                    }
                }
            }
            Self::String { max_length } => {
                if !(1..=4096).contains(max_length) {
                    out.push(ConfigUiIssue::new(
                        loc,
                        "max_length must be within 1..=4096",
                    ));
                }
            }
        }
    }

    /// Strict check: the value must already be valid (used for defaults).
    pub fn check(&self, value: &Value) -> Result<(), ConfigValueError> {
        match self {
            Self::Int { min, max, .. } => {
                // Defaults must be real integers: `5.0` is a wrongly typed default
                // (FX-E114). Integral floats are tolerated only in `coerce`, for Lua.
                let v = value.as_i64().ok_or_else(|| mismatch("integer", value))?;
                if v < *min || v > *max {
                    return Err(out_of_range(v, min, max));
                }
                Ok(())
            }
            Self::Float { min, max, .. } => {
                let v = as_float(value)?;
                if v < *min || v > *max {
                    return Err(out_of_range(v, min, max));
                }
                Ok(())
            }
            _ => self.coerce(value).map(|_| ()),
        }
    }

    /// Validates `value`, clamping and snapping numerics; see
    /// [`ConfigUiDocument::coerce_user_value`].
    pub fn coerce(&self, value: &Value) -> Result<Value, ConfigValueError> {
        match self {
            Self::Bool => value
                .as_bool()
                .map(Value::Bool)
                .ok_or_else(|| mismatch("bool", value)),
            Self::Int { min, max, step } => {
                if min > max {
                    return Err(invalid_bounds(min, max));
                }
                let v = as_int(value)?;
                let snapped = if *step > 1 && *max >= *min {
                    let steps = (i128::from(v) - i128::from(*min) + i128::from(*step) / 2)
                        .div_euclid(i128::from(*step));
                    let s = i128::from(*min) + steps * i128::from(*step);
                    i64::try_from(s).unwrap_or(v)
                } else {
                    v
                };
                Ok(Value::from(snapped.clamp(*min, *max)))
            }
            Self::Float { min, max, step } => {
                if !min.is_finite() || !max.is_finite() || min > max {
                    return Err(invalid_bounds(min, max));
                }
                let v = as_float(value)?;
                let snapped = match step {
                    Some(s) if *s > 0.0 => min + ((v - min) / s).round() * s,
                    _ => v,
                };
                let c = snapped.clamp(*min, *max);
                Number::from_f64(c)
                    .map(Value::Number)
                    .ok_or_else(|| mismatch("finite float", value))
            }
            Self::Enum { options } => {
                let s = value.as_str().ok_or_else(|| mismatch("string", value))?;
                if options.iter().any(|o| o.value == s) {
                    Ok(value.clone())
                } else {
                    Err(ConfigValueError::NotAnOption(s.to_owned()))
                }
            }
            Self::String { max_length } => {
                let s = value.as_str().ok_or_else(|| mismatch("string", value))?;
                let len = s.chars().count();
                if len > *max_length {
                    return Err(ConfigValueError::TooLong {
                        len,
                        max: *max_length,
                    });
                }
                Ok(value.clone())
            }
            Self::Keybind => coerce_keybind(value),
            Self::Color { alpha } => coerce_color(value, *alpha),
        }
    }
}

/// Parses a color config value (`"#RRGGBB"`, `"#RRGGBBAA"`, or `[r, g, b]` / `[r, g, b, a]`
/// floats in `0.0..=1.0`) into normalized `[r, g, b, a]` channels.
pub fn parse_color_rgba(value: &Value) -> Result<[f32; 4], ConfigValueError> {
    let bad = |m: &str| ConfigValueError::InvalidColor(m.to_owned());
    match value {
        Value::String(raw) => {
            let trimmed = raw.trim();
            let hex = trimmed
                .strip_prefix('#')
                .ok_or_else(|| bad("color string must start with '#' (#RRGGBB or #RRGGBBAA)"))?;
            if hex.len() != 6 && hex.len() != 8 {
                return Err(bad("color hex string must be #RRGGBB or #RRGGBBAA"));
            }
            let byte = |offset: usize| -> Result<f32, ConfigValueError> {
                let v = u8::from_str_radix(&hex[offset..offset + 2], 16)
                    .map_err(|_| bad("color hex string contains non-hexadecimal characters"))?;
                Ok(f32::from(v) / 255.0)
            };
            let r = byte(0)?;
            let g = byte(2)?;
            let b = byte(4)?;
            let a = if hex.len() == 8 { byte(6)? } else { 1.0 };
            Ok([r, g, b, a])
        }
        Value::Array(items) => {
            if items.len() != 3 && items.len() != 4 {
                return Err(bad(
                    "color array must have 3 ([r,g,b]) or 4 ([r,g,b,a]) channels",
                ));
            }
            let mut out = [0.0f32, 0.0, 0.0, 1.0];
            for (idx, item) in items.iter().enumerate() {
                let c = as_float(item)
                    .map_err(|_| bad("color array channels must be finite numbers in 0..=1"))?;
                if !(0.0..=1.0).contains(&c) {
                    return Err(bad("color array channels must be within 0.0..=1.0"));
                }
                out[idx] = c as f32;
            }
            Ok(out)
        }
        other => Err(mismatch("color string or RGBA array", other)),
    }
}

/// Formats normalized `[r, g, b, a]` channels into uppercase `#RRGGBB` or `#RRGGBBAA`.
#[must_use]
pub fn format_color_hex(rgba: [f32; 4], include_alpha: bool) -> String {
    let to_u8 = |c: f32| -> u8 { (c.clamp(0.0, 1.0) * 255.0).round() as u8 };
    let r = to_u8(rgba[0]);
    let g = to_u8(rgba[1]);
    let b = to_u8(rgba[2]);
    if include_alpha {
        let a = to_u8(rgba[3]);
        format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
    } else {
        format!("#{r:02X}{g:02X}{b:02X}")
    }
}

fn coerce_color(value: &Value, alpha: bool) -> Result<Value, ConfigValueError> {
    let mut rgba = parse_color_rgba(value)?;
    if !alpha {
        rgba[3] = 1.0;
    }
    match value {
        Value::String(_) => Ok(Value::String(format_color_hex(rgba, alpha))),
        Value::Array(_) => {
            let channels: Vec<f32> = if alpha {
                rgba.to_vec()
            } else {
                rgba[..3].to_vec()
            };
            let arr = channels
                .into_iter()
                .map(|c| {
                    let rounded = (f64::from(c) * 10_000.0).round() / 10_000.0;
                    Number::from_f64(rounded)
                        .map(Value::Number)
                        .unwrap_or_else(|| Value::from(0.0))
                })
                .collect();
            Ok(Value::Array(arr))
        }
        _ => unreachable!("parse_color_rgba only accepts string or array"),
    }
}

fn coerce_keybind(value: &Value) -> Result<Value, ConfigValueError> {
    let bad = |m: &str| ConfigValueError::InvalidKeybind(m.to_owned());
    let obj = value
        .as_object()
        .ok_or_else(|| mismatch("keybind table", value))?;
    if let Some(extra) = obj.keys().find(|k| *k != "key" && *k != "modifiers") {
        return Err(bad(&format!("unknown field '{extra}'")));
    }
    let key = obj
        .get("key")
        .and_then(Value::as_str)
        .ok_or_else(|| bad("'key' must be a string"))?;
    let key_len = key.chars().count();
    if key_len == 0 || key_len > 32 {
        return Err(bad("'key' must be 1..=32 characters"));
    }
    let mods_val = obj
        .get("modifiers")
        .cloned()
        .unwrap_or_else(|| Value::Array(Vec::new()));
    let mods: Modifiers = serde_json::from_value(mods_val).map_err(|e| bad(&e.to_string()))?;
    let mods_json = serde_json::to_value(mods).map_err(|e| bad(&e.to_string()))?;
    let mut out = serde_json::Map::new();
    out.insert("key".to_owned(), Value::String(key.to_owned()));
    out.insert("modifiers".to_owned(), mods_json);
    Ok(Value::Object(out))
}

fn as_int(value: &Value) -> Result<i64, ConfigValueError> {
    if let Some(i) = value.as_i64() {
        return Ok(i);
    }
    // Lua numbers may arrive as integral floats.
    match value.as_f64() {
        Some(f) if f.fract() == 0.0 && f.abs() < 9.0e15 => Ok(f as i64),
        _ => Err(mismatch("integer", value)),
    }
}

fn as_float(value: &Value) -> Result<f64, ConfigValueError> {
    value
        .as_f64()
        .filter(|f| f.is_finite())
        .ok_or_else(|| mismatch("number", value))
}

fn invalid_bounds(min: impl ToString, max: impl ToString) -> ConfigValueError {
    ConfigValueError::InvalidBounds {
        min: min.to_string(),
        max: max.to_string(),
    }
}

fn out_of_range(v: impl ToString, min: impl ToString, max: impl ToString) -> ConfigValueError {
    ConfigValueError::OutOfRange {
        value: v.to_string(),
        min: min.to_string(),
        max: max.to_string(),
    }
}

fn mismatch(expected: &'static str, value: &Value) -> ConfigValueError {
    let found = match value {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "integer",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "table",
    };
    ConfigValueError::TypeMismatch { expected, found }
}

fn lookup_dotted<'a>(root: &'a Value, key: &str) -> Option<&'a Value> {
    key.split('.')
        .try_fold(root, |cur, seg| cur.as_object()?.get(seg))
}

fn is_id(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && matches!(b[0], b'a'..=b'z' | b'0'..=b'9')
        && b[1..]
            .iter()
            .all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

fn is_config_key(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.split('.').all(|seg| {
            !seg.is_empty()
                && seg
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
        })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const SAMPLE: &str = r#"
schema_version = 1
[[pages]]
id = "main"
label = "Main"
[[pages.sections]]
id = "general"
label = "General"
[[pages.sections.settings]]
type = "bool"
key = "general.enabled"
label = "Enabled"
requires_restart = true
[[pages.sections.settings]]
type = "int"
key = "economy.cap"
label = "Cap"
min = 0
max = 100
step = 10
[[pages.sections.settings]]
type = "float"
key = "economy.mult"
label = "Multiplier"
min = 0.5
max = 2.0
step = 0.25
[[pages.sections.settings]]
type = "enum"
key = "ui.mode"
label = "Mode"
options = [{ value = "a", label = "A" }, { value = "b", label = "B" }]
[[pages.sections.settings]]
type = "string"
key = "ui.name"
label = "Name"
max_length = 5
[[pages.sections.settings]]
type = "keybind"
key = "keys.toggle"
label = "Toggle"
"#;

    fn doc() -> ConfigUiDocument {
        ConfigUiDocument::from_toml_str(SAMPLE).expect("parse")
    }

    fn defaults() -> Value {
        json!({
            "general": {"enabled": true},
            "economy": {"cap": 50, "mult": 1.0},
            "ui": {"mode": "a", "name": "abc"},
            "keys": {"toggle": {"key": "F8", "modifiers": ["ctrl"]}}
        })
    }

    #[test]
    fn inverted_or_non_finite_bounds_error_instead_of_panicking() {
        let int = SettingKind::Int {
            min: 10,
            max: 1,
            step: 1,
        };
        assert!(matches!(
            int.coerce(&json!(5)),
            Err(ConfigValueError::InvalidBounds { .. })
        ));
        for (min, max) in [(5.0, 1.0), (f64::NAN, 1.0), (0.0, f64::INFINITY)] {
            let float = SettingKind::Float {
                min,
                max,
                step: None,
            };
            assert!(matches!(
                float.coerce(&json!(0.5)),
                Err(ConfigValueError::InvalidBounds { .. })
            ));
        }
        let text = SAMPLE.replacen("min = 0", "min = 1000", 1);
        if let Ok(d) = ConfigUiDocument::from_toml_str(&text) {
            for s in d.settings() {
                let _ = d.coerce_user_value(&s.key, &json!(1));
            }
        }
    }

    #[test]
    fn integral_float_default_is_rejected_for_int_but_coerced_from_lua() {
        let int = SettingKind::Int {
            min: 0,
            max: 10,
            step: 1,
        };
        assert!(int.check(&json!(5.0)).is_err());
        assert!(int.check(&json!(5)).is_ok());
        assert_eq!(int.coerce(&json!(5.0)).expect("coerce"), json!(5));
    }

    #[test]
    fn parses_all_kinds_and_defaults() {
        let d = doc();
        assert_eq!(d.settings().count(), 6);
        assert!(d.setting("general.enabled").expect("s").requires_restart);
        assert!(matches!(
            d.setting("economy.cap").expect("s").kind,
            SettingKind::Int { step: 10, .. }
        ));
        assert!(d.validate_structure().is_empty());
        assert!(d.validate_against_defaults(&defaults()).is_empty());
    }

    #[test]
    fn defaults_mismatches_are_reported() {
        let d = doc();
        let bad = json!({
            "general": {"enabled": "yes"},
            "economy": {"cap": 500},
            "ui": {"mode": "z", "name": "toolongname"},
            "keys": {"toggle": "F8"}
        });
        let issues = d.validate_against_defaults(&bad);
        // enabled type, cap bound, mult missing, mode option, name length, keybind shape
        assert_eq!(issues.len(), 6, "{issues:?}");
        assert!(issues.iter().any(|i| i.message.contains("does not exist")));
    }

    #[test]
    fn structure_checks() {
        let mut d = doc();
        d.pages[0].sections[0].settings[1].kind = SettingKind::Int {
            min: 5,
            max: 1,
            step: 0,
        };
        d.pages[0].sections[0].settings[5].key = "general.enabled".to_owned();
        let issues = d.validate_structure();
        assert!(issues.iter().any(|i| i.message.contains("exceeds max")));
        assert!(issues.iter().any(|i| i.message.contains("step")));
        assert!(issues.iter().any(|i| i.message.contains("more than one")));
    }

    #[test]
    fn coerce_clamps_and_snaps() {
        let d = doc();
        assert_eq!(
            d.coerce_user_value("economy.cap", &json!(500)).expect("v"),
            json!(100)
        );
        assert_eq!(
            d.coerce_user_value("economy.cap", &json!(-9)).expect("v"),
            json!(0)
        );
        assert_eq!(
            d.coerce_user_value("economy.cap", &json!(34)).expect("v"),
            json!(30)
        );
        assert_eq!(
            d.coerce_user_value("economy.cap", &json!(35.0)).expect("v"),
            json!(40)
        );
        assert_eq!(
            d.coerce_user_value("economy.mult", &json!(9)).expect("v"),
            json!(2.0)
        );
        assert_eq!(
            d.coerce_user_value("economy.mult", &json!(1.1)).expect("v"),
            json!(1.0)
        );
    }

    #[test]
    fn coerce_rejects_bad_values() {
        let d = doc();
        assert!(matches!(
            d.coerce_user_value("general.enabled", &json!(1)),
            Err(ConfigValueError::TypeMismatch { .. })
        ));
        assert!(matches!(
            d.coerce_user_value("economy.cap", &json!(1.5)),
            Err(ConfigValueError::TypeMismatch { .. })
        ));
        assert!(matches!(
            d.coerce_user_value("ui.mode", &json!("zzz")),
            Err(ConfigValueError::NotAnOption(_))
        ));
        assert!(matches!(
            d.coerce_user_value("ui.name", &json!("abcdef")),
            Err(ConfigValueError::TooLong { len: 6, max: 5 })
        ));
        assert!(matches!(
            d.coerce_user_value("nope", &json!(1)),
            Err(ConfigValueError::UnknownKey(_))
        ));
    }

    #[test]
    fn keybind_normalizes_and_rejects() {
        let d = doc();
        let v = d
            .coerce_user_value("keys.toggle", &json!({"key": "K"}))
            .expect("v");
        assert_eq!(v, json!({"key": "K", "modifiers": []}));
        for bad in [
            json!({"key": ""}),
            json!({"key": "K", "modifiers": ["ctrl", "ctrl"]}),
            json!({"key": "K", "modifiers": ["hyper"]}),
            json!({"key": "K", "extra": 1}),
        ] {
            assert!(matches!(
                d.coerce_user_value("keys.toggle", &bad),
                Err(ConfigValueError::InvalidKeybind(_))
            ));
        }
    }

    #[test]
    fn load_returns_none_when_absent_and_reads_files() {
        let tmp = tempfile::tempdir().expect("tmp");
        assert!(ConfigUiDocument::load(tmp.path()).expect("ok").is_none());
        std::fs::write(tmp.path().join(CONFIG_UI_FILE_NAME), SAMPLE).expect("w");
        assert!(ConfigUiDocument::load(tmp.path()).expect("ok").is_some());
        std::fs::write(tmp.path().join(CONFIG_UI_FILE_NAME), "pages = 3").expect("w");
        assert!(matches!(
            ConfigUiDocument::load(tmp.path()),
            Err(ConfigUiError::Parse(_))
        ));
    }

    #[test]
    fn i18n_locale_overlay_applies_and_rejects_traversal() {
        assert!(locale_candidates("../etc").is_empty());
        assert!(locale_candidates("en/fr").is_empty());
        assert_eq!(locale_candidates("fr_FR"), vec!["fr-FR", "fr-fr", "fr"]);

        let tmp = tempfile::tempdir().expect("tmp");
        std::fs::write(tmp.path().join(CONFIG_UI_FILE_NAME), SAMPLE).expect("ui");
        std::fs::create_dir_all(tmp.path().join("locales")).expect("locales");
        std::fs::write(
            tmp.path().join("locales/fr.toml"),
            r#"
title = "Parametres Economie"
[pages.main]
label = "Principal (FR)"
[sections."main.general"]
label = "General (FR)"
[settings."ui.mode"]
label = "Mode (FR)"
tooltip = "Choisissez un mode"
[settings."ui.mode".options]
a = "Option A (FR)"
"#,
        )
        .expect("fr");

        let localized = ConfigUiDocument::load_localized(tmp.path(), Some("fr-CA"))
            .expect("ok")
            .expect("doc");
        assert_eq!(localized.title.as_deref(), Some("Parametres Economie"));
        assert_eq!(localized.pages[0].label, "Principal (FR)");
        assert_eq!(localized.pages[0].sections[0].label, "General (FR)");
        let mode_setting = localized.setting("ui.mode").expect("ui.mode");
        assert_eq!(mode_setting.label, "Mode (FR)");
        assert_eq!(mode_setting.tooltip.as_deref(), Some("Choisissez un mode"));
        if let SettingKind::Enum { options } = &mode_setting.kind {
            assert_eq!(options[0].label, "Option A (FR)");
            assert_eq!(options[1].label, "B");
        } else {
            panic!("expected enum");
        }
    }

    #[test]
    fn color_and_visible_when_parse_validate_and_evaluate() {
        let toml_src = r##"
schema_version = 1

[[pages]]
id = "visual"
label = "Visual"

[[pages.sections]]
id = "tint"
label = "Tint"

[[pages.sections.settings]]
type = "bool"
key = "visual.enabled"
label = "Enable Tint"

[[pages.sections.settings]]
type = "color"
key = "visual.hex_color"
label = "Hex Color"
alpha = true
visible_when = { key = "visual.enabled", equals = true }

[[pages.sections.settings]]
type = "color"
key = "visual.rgb_array"
label = "RGB Array"
alpha = false
visible_when = { key = "visual.enabled" }
"##;
        let doc = ConfigUiDocument::from_toml_str(toml_src).expect("parse color + visible_when");
        assert!(
            doc.validate_structure().is_empty(),
            "{:?}",
            doc.validate_structure()
        );
        let defaults = json!({
            "visual": {
                "enabled": true,
                "hex_color": "#336699cc",
                "rgb_array": [0.2, 0.4, 0.6]
            }
        });
        assert!(
            doc.validate_against_defaults(&defaults).is_empty(),
            "{:?}",
            doc.validate_against_defaults(&defaults)
        );
        assert_eq!(
            doc.coerce_user_value("visual.hex_color", &json!("#aabbccdd"))
                .unwrap(),
            json!("#AABBCCDD")
        );
        assert_eq!(
            doc.coerce_user_value("visual.rgb_array", &json!([0.5, 0.25, 0.75, 0.1]))
                .unwrap(),
            json!([0.5, 0.25, 0.75])
        );
        assert!(matches!(
            doc.coerce_user_value("visual.hex_color", &json!("not-hex")),
            Err(ConfigValueError::InvalidColor(_))
        ));

        let s = doc.setting("visual.hex_color").unwrap();
        let vw = s.visible_when.as_ref().unwrap();
        let enabled_map = defaults.as_object().unwrap();
        assert!(vw.is_satisfied(enabled_map));
        let disabled = json!({ "visual": { "enabled": false } });
        assert!(!vw.is_satisfied(disabled.as_object().unwrap()));
    }
}
