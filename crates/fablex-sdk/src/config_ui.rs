//! Declarative per-mod settings description (`<mod_dir>/config.ui.toml`) for a future in-game
//! settings menu, plus the shared value validator/clamper.
//!
//! The file is TOML (like `config.defaults.toml`, so authors can comment it) and is validated
//! structurally by `schemas/config_ui.schema.json`. Each setting maps a dotted key onto a value
//! in `config.defaults.toml`. This module intentionally contains no rendering code: the menu and
//! `fablex.config.set` are expected to share [`ConfigUiDocument::coerce_user_value`].
//!
//! Values are exchanged as [`serde_json::Value`], the same type the Lua bindings use.

use std::collections::{BTreeMap, BTreeSet};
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
}

const fn default_int_step() -> i64 {
    1
}

const fn default_string_max_length() -> usize {
    DEFAULT_STRING_MAX_LENGTH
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

/// Prefix for optional per-language settings translation files (`config.ui.<lang>.toml`, `#285`).
pub const CONFIG_UI_TRANSLATION_PREFIX: &str = "config.ui.";

/// Optional translated title/description for a page or section in `config.ui.<lang>.toml` (`#285`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextTranslation {
    /// Translated heading label.
    pub label: Option<String>,
    /// Translated description text.
    pub description: Option<String>,
}

/// Optional translated strings for a single setting in `config.ui.<lang>.toml` (`#285`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SettingTranslation {
    /// Translated setting label.
    pub label: Option<String>,
    /// Translated hover tooltip.
    pub tooltip: Option<String>,
    /// Translated enum option display labels, keyed by each option's `value`.
    pub options: BTreeMap<String, String>,
}

/// Parsed optional sidecar `config.ui.<lang>.toml` (`#285`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConfigUiTranslation {
    /// Optional translated menu title.
    pub title: Option<String>,
    /// Page label/description overrides keyed by page `id`.
    pub pages: BTreeMap<String, TextTranslation>,
    /// Section label/description overrides keyed by `"<page_id>.<section_id>"` or `"<section_id>"`.
    pub sections: BTreeMap<String, TextTranslation>,
    /// Setting label/tooltip/option overrides keyed by the setting's dotted `key`.
    pub settings: BTreeMap<String, SettingTranslation>,
}

impl ConfigUiTranslation {
    /// Parses a settings translation file from TOML text.
    pub fn from_toml_str(text: &str) -> Result<Self, ConfigUiError> {
        toml::from_str(text).map_err(|e| ConfigUiError::Parse(Box::new(e)))
    }

    /// Loads a translation file from `path` with the standard config size ceiling.
    pub fn load_file(path: &Path) -> Result<Self, ConfigUiError> {
        match read_file_bounded(path, MAX_CONFIG_FILE_BYTES) {
            Ok(bytes) => {
                let text = String::from_utf8(bytes).map_err(|e| ConfigUiError::Io {
                    path: path.to_path_buf(),
                    source: io::Error::new(io::ErrorKind::InvalidData, e),
                })?;
                Self::from_toml_str(&text)
            }
            Err(ReadBoundedError::Io(source)) => Err(ConfigUiError::Io {
                path: path.to_path_buf(),
                source,
            }),
            Err(ReadBoundedError::FileTooLarge { actual, max }) => {
                Err(ConfigUiError::FileTooLarge {
                    path: path.to_path_buf(),
                    actual,
                    max,
                })
            }
        }
    }
}

/// Normalizes a locale / BCP-47 language tag (e.g. `"de_DE.UTF-8"` -> `"de-de"`).
#[must_use]
pub fn normalize_language_tag(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let without_enc = trimmed.split(['.', '@']).next().unwrap_or(trimmed).trim();
    if without_enc.is_empty()
        || without_enc.eq_ignore_ascii_case("c")
        || without_enc.eq_ignore_ascii_case("posix")
    {
        return None;
    }
    let normalized: String = without_enc
        .chars()
        .map(|c| {
            if c == '_' {
                '-'
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect();
    if normalized
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-')
        && !normalized.starts_with('-')
        && !normalized.ends_with('-')
    {
        Some(normalized)
    } else {
        None
    }
}

/// Produces the ordered sidecar lookup chain for a language tag (`"de-AT"` -> `["de-at", "de"]`).
#[must_use]
pub fn language_fallback_chain(raw: &str) -> Vec<String> {
    let Some(norm) = normalize_language_tag(raw) else {
        return Vec::new();
    };
    let mut chain = vec![norm.clone()];
    if let Some((primary, _)) = norm.split_once('-') {
        if !primary.is_empty() && !chain.iter().any(|c| c == primary) {
            chain.push(primary.to_owned());
        }
    }
    chain
}

/// Best-effort OS-independent UI language detection from standard environment variables
/// (`FABLEX_UI_LANG`, `LC_ALL`, `LC_MESSAGES`, `LANG`), falling back to `"en"`.
///
/// On Windows, the runtime also queries `GetUserDefaultLocaleName` when `[ui] language` is unset.
#[must_use]
pub fn detect_system_language() -> String {
    for var in ["FABLEX_UI_LANG", "LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = std::env::var(var) {
            if let Some(norm) = normalize_language_tag(&val) {
                return norm;
            }
        }
    }
    "en".to_owned()
}

/// Parsed `config.ui.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigUiDocument {
    /// Must equal [`CONFIG_UI_SCHEMA_VERSION`].
    pub schema_version: u32,
    /// Optional menu title.
    #[serde(default)]
    pub title: Option<String>,
    /// Pages in display order.
    pub pages: Vec<Page>,
}

impl ConfigUiDocument {
    /// Parses a settings description from TOML text without semantic validation.
    pub fn from_toml_str(text: &str) -> Result<Self, ConfigUiError> {
        toml::from_str(text).map_err(|e| ConfigUiError::Parse(Box::new(e)))
    }

    /// Loads `<mod_dir>/config.ui.toml`; `Ok(None)` when the mod ships none.
    pub fn load(mod_dir: &Path) -> Result<Option<Self>, ConfigUiError> {
        let path = mod_dir.join(CONFIG_UI_FILE_NAME);
        match read_file_bounded(&path, MAX_CONFIG_FILE_BYTES) {
            Ok(bytes) => {
                let text = String::from_utf8(bytes).map_err(|e| ConfigUiError::Io {
                    path: path.clone(),
                    source: io::Error::new(io::ErrorKind::InvalidData, e),
                })?;
                Self::from_toml_str(&text).map(Some)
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

    /// Loads `<mod_dir>/config.ui.toml` and, when `lang` is supplied, overlays the best-matching
    /// optional `config.ui.<lang>.toml` translation sidecar (`#285`).
    ///
    /// Missing or unreadable translation files silently fall back to the base text so a broken
    /// translation never stops a mod from loading (`fablex check` reports issues via `FX-W118`).
    pub fn load_localized(
        mod_dir: &Path,
        lang: Option<&str>,
    ) -> Result<Option<Self>, ConfigUiError> {
        let Some(mut doc) = Self::load(mod_dir)? else {
            return Ok(None);
        };
        if let Some(tag) = lang {
            for candidate in language_fallback_chain(tag) {
                let sidecar =
                    mod_dir.join(format!("{CONFIG_UI_TRANSLATION_PREFIX}{candidate}.toml"));
                if sidecar.is_file() {
                    if let Ok(tr) = ConfigUiTranslation::load_file(&sidecar) {
                        doc.apply_translation(&tr);
                        break;
                    }
                }
            }
        }
        Ok(Some(doc))
    }

    /// Overlays non-empty translated strings from `tr` onto this document (`#285`).
    /// Unknown keys in `tr` are silently ignored at runtime.
    pub fn apply_translation(&mut self, tr: &ConfigUiTranslation) {
        if let Some(title) = tr.title.as_deref().filter(|s| !s.trim().is_empty()) {
            self.title = Some(title.to_owned());
        }
        for page in &mut self.pages {
            if let Some(pt) = tr.pages.get(&page.id) {
                if let Some(lbl) = pt.label.as_deref().filter(|s| !s.trim().is_empty()) {
                    page.label = lbl.to_owned();
                }
                if let Some(desc) = pt.description.as_deref().filter(|s| !s.trim().is_empty()) {
                    page.description = Some(desc.to_owned());
                }
            }
            for section in &mut page.sections {
                let qualified = format!("{}.{}", page.id, section.id);
                let st = tr
                    .sections
                    .get(&qualified)
                    .or_else(|| tr.sections.get(&section.id));
                if let Some(st) = st {
                    if let Some(lbl) = st.label.as_deref().filter(|s| !s.trim().is_empty()) {
                        section.label = lbl.to_owned();
                    }
                    if let Some(desc) = st.description.as_deref().filter(|s| !s.trim().is_empty()) {
                        section.description = Some(desc.to_owned());
                    }
                }
                for setting in &mut section.settings {
                    if let Some(ov) = tr.settings.get(&setting.key) {
                        if let Some(lbl) = ov.label.as_deref().filter(|s| !s.trim().is_empty()) {
                            setting.label = lbl.to_owned();
                        }
                        if let Some(tip) = ov.tooltip.as_deref().filter(|s| !s.trim().is_empty()) {
                            setting.tooltip = Some(tip.to_owned());
                        }
                        if let SettingKind::Enum { options } = &mut setting.kind {
                            for opt in options {
                                if let Some(olbl) =
                                    ov.options.get(&opt.value).filter(|s| !s.trim().is_empty())
                                {
                                    opt.label = olbl.clone();
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    /// Returns every key/id referenced in `tr` that does not exist in this base `config.ui.toml`,
    /// for `fablex check` (`FX-W118`, `#285`).
    #[must_use]
    pub fn unknown_translation_keys(&self, tr: &ConfigUiTranslation) -> Vec<String> {
        let mut unknown = Vec::new();
        let page_ids: BTreeSet<&str> = self.pages.iter().map(|p| p.id.as_str()).collect();
        let mut section_ids: BTreeSet<String> = BTreeSet::new();
        let mut setting_options: BTreeMap<&str, Option<BTreeSet<&str>>> = BTreeMap::new();
        for p in &self.pages {
            for s in &p.sections {
                section_ids.insert(s.id.clone());
                section_ids.insert(format!("{}.{}", p.id, s.id));
                for st in &s.settings {
                    let opts = match &st.kind {
                        SettingKind::Enum { options } => {
                            Some(options.iter().map(|o| o.value.as_str()).collect())
                        }
                        _ => None,
                    };
                    setting_options.insert(st.key.as_str(), opts);
                }
            }
        }
        for page_id in tr.pages.keys() {
            if !page_ids.contains(page_id.as_str()) {
                unknown.push(format!("pages.{page_id}"));
            }
        }
        for sec_id in tr.sections.keys() {
            if !section_ids.contains(sec_id) {
                unknown.push(format!("sections.{sec_id}"));
            }
        }
        for (key, st) in &tr.settings {
            match setting_options.get(key.as_str()) {
                None => unknown.push(format!("settings.{key}")),
                Some(Some(valid_opts)) => {
                    for opt_val in st.options.keys() {
                        if !valid_opts.contains(opt_val.as_str()) {
                            unknown.push(format!("settings.{key}.options.{opt_val}"));
                        }
                    }
                }
                Some(None) => {
                    for opt_val in st.options.keys() {
                        unknown.push(format!("settings.{key}.options.{opt_val}"));
                    }
                }
            }
        }
        unknown
    }

    /// Discovers optional `config.ui.<lang>.toml` sidecars inside `mod_dir`, sorted by language tag.
    #[must_use]
    pub fn discover_translation_files(mod_dir: &Path) -> Vec<(String, PathBuf)> {
        let Ok(entries) = std::fs::read_dir(mod_dir) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name == CONFIG_UI_FILE_NAME {
                continue;
            }
            if let Some(rest) = name.strip_prefix(CONFIG_UI_TRANSLATION_PREFIX) {
                if let Some(lang) = rest.strip_suffix(".toml") {
                    if !lang.is_empty() {
                        out.push((lang.to_owned(), path));
                    }
                }
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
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
                for setting in &section.settings {
                    let loc = format!("{}/{}/{}", page.id, section.id, setting.key);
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

impl SettingKind {
    fn validate_structure(&self, loc: &str, out: &mut Vec<ConfigUiIssue>) {
        match self {
            Self::Bool | Self::Keybind => {}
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
        }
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
    fn issue285_german_translation_overrides_present_keys_falls_back_and_detects_unknowns() {
        let tmp = tempfile::tempdir().expect("tmp");
        std::fs::write(tmp.path().join(CONFIG_UI_FILE_NAME), SAMPLE).expect("write base");
        let de_toml = r#"
title = "Beispiel-Einstellungen"

[pages.main]
label = "Hauptseite"

[sections.general]
label = "Allgemein"

[settings."general.enabled"]
label = "Aktiviert"
tooltip = "Schaltet die Mod ein oder aus."

[settings."ui.mode"]
label = "Modus"
[settings."ui.mode".options]
a = "Kompakt"
ghost_opt = "Unbekannt"

[settings."does.not.exist"]
label = "Geister-Einstellung"
"#;
        std::fs::write(tmp.path().join("config.ui.de.toml"), de_toml).expect("write de");

        // `de-AT` falls back to `config.ui.de.toml`; unknown keys never cause a runtime error.
        let localized = ConfigUiDocument::load_localized(tmp.path(), Some("de-AT"))
            .expect("load_localized ok")
            .expect("doc present");
        assert_eq!(localized.title.as_deref(), Some("Beispiel-Einstellungen"));
        assert_eq!(localized.pages[0].label, "Hauptseite");
        assert_eq!(localized.pages[0].sections[0].label, "Allgemein");
        assert_eq!(
            localized.setting("general.enabled").unwrap().label,
            "Aktiviert"
        );
        assert_eq!(
            localized
                .setting("general.enabled")
                .unwrap()
                .tooltip
                .as_deref(),
            Some("Schaltet die Mod ein oder aus.")
        );
        // Unlisted setting falls back to base text.
        assert_eq!(localized.setting("economy.cap").unwrap().label, "Cap");
        // Enum option `a` translated, `b` falls back to base text.
        if let SettingKind::Enum { options } = &localized.setting("ui.mode").unwrap().kind {
            assert_eq!(options[0].label, "Kompakt");
            assert_eq!(options[1].label, "B");
        } else {
            panic!("expected enum");
        }

        // Unknown-key checker reports both unknown setting and unknown enum option.
        let base = ConfigUiDocument::load(tmp.path()).unwrap().unwrap();
        let discovered = ConfigUiDocument::discover_translation_files(tmp.path());
        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].0, "de");
        let tr = ConfigUiTranslation::load_file(&discovered[0].1).unwrap();
        let unknown = base.unknown_translation_keys(&tr);
        assert!(
            unknown.contains(&"settings.does.not.exist".to_owned()),
            "{unknown:?}"
        );
        assert!(
            unknown.contains(&"settings.ui.mode.options.ghost_opt".to_owned()),
            "{unknown:?}"
        );
    }
}
