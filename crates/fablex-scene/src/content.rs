//! New game content declared by mods: content records (`content/*.json`), additive files
//! (`new_assets/`), and the checks that keep them from colliding.
//!
//! Every record has a full ID `<mod_id>:<name>`. A mod can only declare IDs in its own
//! namespace, so two mods can never declare the same ID. New files live under
//! `fablex_content/<mod_id>/`, so two mods can never ship the same new file either. What *can*
//! conflict is reported through the normal [`Diagnostic`] list, which `fablex check --json`
//! hands to MO2 and Vortex:
//!
//! - `FX-E240`: a content file cannot be read or does not match the schema.
//! - `FX-E241`: an ID or file outside the mod's own namespace, or a duplicate ID.
//! - `FX-E242`: a reference (template, asset, extended record) that does not resolve.
//! - `FX-W243`: two mods set the same `ext` key on the same record; the later one wins.
//! - `FX-W244`: an `assets/` file replaces another mod's new file; the later one wins.
//!
//! Core stores `ext` keys and never interprets them. They are where a gameplay framework mod
//! (stats, loot, shops, crafting) keeps its data about a record.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use fablex_bridge_api::gameplay::{validate_gameplay_id, BASE_GAME_NAMESPACE};
use fablex_bridge_api::VPath;
use serde::{Deserialize, Serialize};

use crate::diagnostics::{Diagnostic, ErrorCode, Severity};
use crate::solver::ResolvedMod;

/// Mod folder whose files are new (additive) rather than replacements.
pub const NEW_ASSETS_DIR: &str = "new_assets";
/// Mod folder holding content record files (`*.json`).
pub const CONTENT_DIR: &str = "content";
/// Virtual folder every mod's new files mount under: `fablex_content/<mod_id>/<path>`.
pub const ADDITIVE_ROOT: &str = "fablex_content";
/// Highest content file schema version this build reads.
pub const CONTENT_SCHEMA_VERSION: u32 = 1;
/// Most records one mod may declare.
pub const MAX_RECORDS_PER_MOD: usize = 4096;
/// Most asset roles one record may name.
pub const MAX_ASSETS_PER_RECORD: usize = 32;
/// Most `ext` keys on one record, summed over every mod that sets them.
pub const MAX_EXT_KEYS_PER_RECORD: usize = 64;
/// Largest serialized `ext` value, in bytes.
pub const MAX_EXT_VALUE_BYTES: usize = 16 * 1024;
/// Longest display name, in characters.
pub const MAX_NAME_CHARS: usize = 128;

/// What kind of thing a record adds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentKind {
    /// An inventory item (weapon, armour, outfit, consumable, ...).
    Item,
}

impl ContentKind {
    /// Lowercase name used in files, Lua and logs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Item => "item",
        }
    }
}

/// One resolved content record.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ContentRecord {
    /// Full ID, `<mod_id>:<name>`.
    pub id: String,
    /// What the record adds.
    pub kind: ContentKind,
    /// Mod that declared it.
    pub mod_id: String,
    /// Full ID of the existing item the engine copies to create this one.
    pub template: String,
    /// Display name, if the record sets one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Asset role (such as `mesh` or `icon`) to the virtual path it resolves to.
    pub assets: BTreeMap<String, VPath>,
    /// Framework data: namespaced key to value. Core never reads these.
    pub ext: BTreeMap<String, serde_json::Value>,
    /// Which mod last set each `ext` key.
    pub ext_set_by: BTreeMap<String, String>,
    /// File the record came from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// Every record that passed its checks, in registration order (a template always comes
/// before the records that copy it).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ContentRegistry {
    records: BTreeMap<String, ContentRecord>,
    order: Vec<String>,
    created: BTreeSet<String>,
}

impl ContentRegistry {
    /// Inserts or replaces a resolved content record in registration order.
    pub fn insert_record(&mut self, record: ContentRecord) {
        if !self.records.contains_key(&record.id) {
            self.order.push(record.id.clone());
        }
        self.records.insert(record.id.clone(), record);
    }

    /// Record with full ID `id`.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&ContentRecord> {
        self.records.get(id)
    }

    /// Records in registration order.
    pub fn iter(&self) -> impl Iterator<Item = &ContentRecord> {
        self.order.iter().filter_map(|id| self.records.get(id))
    }

    /// Whether the engine created the record ([`register_content`]). Always `false` while the
    /// game's item table is not mapped.
    #[must_use]
    pub fn is_created(&self, id: &str) -> bool {
        self.created.contains(id)
    }

    /// Number of records.
    #[must_use]
    pub fn len(&self) -> usize {
        self.order.len()
    }

    /// Whether there are no records.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    /// A copy without the records of `mods` (mods disabled after boot). Records of other mods
    /// stay, even when they copy a dropped one: the engine already created them.
    #[must_use]
    pub fn without_mods(&self, mods: &BTreeSet<String>) -> Self {
        let mut out = self.clone();
        out.records.retain(|_, r| !mods.contains(&r.mod_id));
        out.order.retain(|id| out.records.contains_key(id));
        out.created.retain(|id| out.records.contains_key(id));
        out
    }

    /// Drops a record and every record that copies it, directly or through others. Returns
    /// the IDs removed. Used when the engine refuses to register a record.
    pub fn remove_with_dependents(&mut self, id: &str) -> Vec<String> {
        let mut gone: BTreeSet<String> = BTreeSet::new();
        gone.insert(id.to_owned());
        // Registration order puts templates first, so one forward pass finds every dependent.
        for rid in &self.order {
            if let Some(rec) = self.records.get(rid) {
                if gone.contains(&rec.template) {
                    gone.insert(rid.clone());
                }
            }
        }
        self.order.retain(|rid| !gone.contains(rid));
        let mut removed = Vec::new();
        for rid in gone {
            if self.records.remove(&rid).is_some() {
                removed.push(rid);
            }
        }
        removed
    }
}

/// New files found in every mod's `new_assets/`: virtual path to owning mod.
pub type NewFileIndex = BTreeMap<VPath, String>;

/// Virtual path a mod's new file mounts at.
pub fn additive_vpath(mod_id: &str, rel: &VPath) -> Result<VPath, String> {
    VPath::new(format!("{ADDITIVE_ROOT}/{mod_id}/{}", rel.as_str())).map_err(|e| e.to_string())
}

/// If `vpath` lies under the additive root, the mod ID whose namespace it is in.
#[must_use]
pub fn additive_owner(vpath: &VPath) -> Option<&str> {
    let rest = under_additive_root(vpath)?;
    let (owner, _) = rest.split_once('/')?;
    Some(owner)
}

/// The part of `vpath` below `fablex_content/` (any letter case), if it is there.
fn under_additive_root(vpath: &VPath) -> Option<&str> {
    let s = vpath.as_str();
    let head = s.get(..=ADDITIVE_ROOT.len())?;
    if head.eq_ignore_ascii_case(&format!("{ADDITIVE_ROOT}/")) {
        s.get(ADDITIVE_ROOT.len() + 1..)
    } else {
        None
    }
}

/// What [`collect_content`] produced.
#[derive(Debug, Clone, Default)]
pub struct ContentCollection {
    /// Records that passed their checks.
    pub registry: ContentRegistry,
    /// Problems found, in the order found.
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ContentFile {
    #[serde(rename = "$schema", default)]
    _schema: Option<String>,
    #[serde(default = "default_version")]
    schema_version: u32,
    #[serde(default)]
    items: Vec<RawRecord>,
    #[serde(default)]
    extend: Vec<RawExtend>,
}

fn default_version() -> u32 {
    1
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRecord {
    id: String,
    template: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    assets: BTreeMap<String, String>,
    #[serde(default)]
    ext: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawExtend {
    id: String,
    ext: BTreeMap<String, serde_json::Value>,
}

struct Pending {
    record: ContentRecord,
    location: String,
}

/// Scans every mod's `new_assets/` folder. Returns the index of new files with the absolute
/// path that serves each one, plus `FX-E201` diagnostics for unusable file names.
#[must_use]
pub fn scan_new_assets(
    mods: &[ResolvedMod],
) -> (NewFileIndex, Vec<(String, VPath, PathBuf)>, Vec<Diagnostic>) {
    let mut index = NewFileIndex::new();
    let mut files = Vec::new();
    let mut diagnostics = Vec::new();
    for m in mods {
        let Some(dir) = m.mod_dir.as_ref().map(|d| d.join(NEW_ASSETS_DIR)) else {
            continue;
        };
        if !dir.is_dir() {
            continue;
        }
        for abs in crate::check::collect_files_sorted(&dir) {
            let Ok(rel) = abs.strip_prefix(&dir) else {
                continue;
            };
            let vp = VPath::from_relative_path(rel)
                .map_err(|e| e.to_string())
                .and_then(|rel_vp| additive_vpath(&m.mod_id, &rel_vp));
            match vp {
                Ok(vp) => {
                    index.insert(vp.clone(), m.mod_id.clone());
                    files.push((m.mod_id.clone(), vp, abs));
                }
                Err(err) => diagnostics.push(
                    Diagnostic::new(
                        ErrorCode::FxE201,
                        Severity::Error,
                        format!(
                            "Invalid new file path '{}' in '{}'",
                            rel.display(),
                            m.mod_id
                        ),
                        vec![m.mod_id.clone()],
                        err,
                        "Use relative forward-slash paths without ':' inside new_assets/.",
                    )
                    .with_location(abs.display().to_string()),
                ),
            }
        }
    }
    (index, files, diagnostics)
}

/// Whether `vpath` is in the folder of files that mods add ([`ADDITIVE_ROOT`]).
#[must_use]
pub fn is_additive(vpath: &VPath) -> bool {
    under_additive_root(vpath).is_some()
}

/// Checks an `assets/` replacement that lands under the additive root. Returns `false` when
/// the file must not be mounted (`FX-E241`), and pushes `FX-W244` when it replaces another
/// mod's new file.
pub fn check_additive_override(
    mod_id: &str,
    vpath: &VPath,
    new_files: &NewFileIndex,
    load_rank: &BTreeMap<&str, usize>,
    diagnostics: &mut Vec<Diagnostic>,
) -> bool {
    if under_additive_root(vpath).is_none() && !vpath.as_str().eq_ignore_ascii_case(ADDITIVE_ROOT) {
        return true;
    }
    let Some(owner) = new_files.get(vpath) else {
        diagnostics.push(
            Diagnostic::new(
                ErrorCode::FxE241,
                Severity::Error,
                format!("'{mod_id}' puts a file at '{vpath}', which no mod ships as a new file"),
                vec![mod_id.to_owned()],
                format!(
                    "Files under {ADDITIVE_ROOT}/ belong to the mod named in the next folder. assets/ may only replace a new file that mod ships; it cannot add files to another mod's folder."
                ),
                format!(
                    "Move the file to '{mod_id}/{NEW_ASSETS_DIR}/' to add it as your own new file, or fix the path so it matches the other mod's file."
                ),
            )
            .with_location(vpath.as_str()),
        );
        return false;
    };
    let mods = vec![owner.clone(), mod_id.to_owned()];
    if owner == mod_id {
        diagnostics.push(
            Diagnostic::new(
                ErrorCode::FxW244,
                Severity::Warning,
                format!("'{mod_id}' replaces its own new file '{vpath}' from assets/"),
                mods,
                "The same mod ships this file in new_assets/ and again in assets/; the assets/ copy wins.",
                format!("Keep one copy, in '{mod_id}/{NEW_ASSETS_DIR}/'."),
            )
            .with_location(vpath.as_str()),
        );
        return true;
    }
    let owner_rank = load_rank.get(owner.as_str()).copied().unwrap_or(0);
    let mine = load_rank.get(mod_id).copied().unwrap_or(0);
    let (why, fix) = if mine > owner_rank {
        (
            format!("'{mod_id}' loads after '{owner}', so its copy of this new file is used."),
            format!("Nothing to do if this is intended. To use the original, disable '{mod_id}' or remove the file from its assets/."),
        )
    } else {
        (
            format!("'{mod_id}' loads before '{owner}', so '{owner}' wins and this replacement is not used."),
            format!("Add '{owner}' to the dependencies of '{mod_id}' so it loads first."),
        )
    };
    diagnostics.push(
        Diagnostic::new(
            ErrorCode::FxW244,
            Severity::Warning,
            format!("'{mod_id}' replaces '{owner}''s new file '{vpath}'"),
            mods,
            why,
            fix,
        )
        .with_location(vpath.as_str()),
    );
    true
}

/// Reads every mod's `content/*.json` and resolves records, templates, assets and `extend`
/// entries in load order.
///
/// `known_base_items` is the set of base-game item IDs when known (`fable:*`); `None` accepts
/// any well-formed `fable:` template, because the base table only exists once the game is mapped.
#[must_use]
pub fn collect_content(
    mods: &[ResolvedMod],
    new_files: &NewFileIndex,
    known_base_items: Option<&BTreeSet<String>>,
) -> ContentCollection {
    let mut diagnostics = Vec::new();
    let mut pending: BTreeMap<String, Pending> = BTreeMap::new();
    let mut extends: Vec<(String, RawExtend, String)> = Vec::new();
    let deps_of: BTreeMap<&str, BTreeSet<&str>> = mods
        .iter()
        .map(|m| {
            let mut d: BTreeSet<&str> =
                m.manifest.dependencies.keys().map(String::as_str).collect();
            d.extend(m.manifest.optional_dependencies.keys().map(String::as_str));
            (m.mod_id.as_str(), d)
        })
        .collect();
    let loaded: BTreeSet<&str> = mods.iter().map(|m| m.mod_id.as_str()).collect();

    for m in mods {
        let Some(dir) = m.mod_dir.as_ref().map(|d| d.join(CONTENT_DIR)) else {
            continue;
        };
        if !dir.is_dir() {
            continue;
        }
        let mut count = 0usize;
        for file in crate::check::collect_files_sorted(&dir) {
            if file.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let location = file.display().to_string();
            let parsed = std::fs::read_to_string(&file)
                .map_err(|e| e.to_string())
                .and_then(|text| {
                    serde_json::from_str::<ContentFile>(&text).map_err(|e| e.to_string())
                });
            let doc = match parsed {
                Ok(doc) => doc,
                Err(err) => {
                    diagnostics.push(e240(&m.mod_id, &location, &err));
                    continue;
                }
            };
            if doc.schema_version == 0 || doc.schema_version > CONTENT_SCHEMA_VERSION {
                diagnostics.push(e240(
                    &m.mod_id,
                    &location,
                    &format!(
                        "schema_version {} is not supported (this FableExt reads up to {CONTENT_SCHEMA_VERSION})",
                        doc.schema_version
                    ),
                ));
                continue;
            }
            for raw in doc.items {
                count += 1;
                if count > MAX_RECORDS_PER_MOD {
                    diagnostics.push(e240(
                        &m.mod_id,
                        &location,
                        &format!("the mod declares more than {MAX_RECORDS_PER_MOD} records"),
                    ));
                    break;
                }
                match resolve_record(m, raw, new_files, &location) {
                    Ok(record) => {
                        if let Some(prev) = pending.get(&record.id) {
                            diagnostics.push(
                                Diagnostic::new(
                                    ErrorCode::FxE241,
                                    Severity::Error,
                                    format!("'{}' is declared twice by '{}'", record.id, m.mod_id),
                                    vec![m.mod_id.clone()],
                                    format!("The first declaration is in {}.", prev.location),
                                    "Give each record its own name.",
                                )
                                .with_location(location.clone()),
                            );
                            continue;
                        }
                        pending.insert(
                            record.id.clone(),
                            Pending {
                                record,
                                location: location.clone(),
                            },
                        );
                    }
                    Err(diag) => diagnostics.push(diag),
                }
            }
            for ext in doc.extend {
                extends.push((m.mod_id.clone(), ext, location.clone()));
            }
        }
    }

    // Templates: base game, own records, or a dependency's records.
    let ids: Vec<String> = pending.keys().cloned().collect();
    let mut bad: BTreeSet<String> = BTreeSet::new();
    for id in &ids {
        let p = &pending[id];
        let rec = &p.record;
        let problem = template_problem(rec, &pending, &deps_of, &loaded, known_base_items);
        if let Some((why, fix)) = problem {
            diagnostics.push(
                Diagnostic::new(
                    ErrorCode::FxE242,
                    Severity::Error,
                    format!(
                        "'{}' copies '{}', which cannot be used",
                        rec.id, rec.template
                    ),
                    vec![rec.mod_id.clone()],
                    why,
                    fix,
                )
                .with_location(p.location.clone()),
            );
            bad.insert(id.clone());
        }
    }
    // Template chains: depth-first order, cycles and chains through bad records rejected.
    let mut order: Vec<String> = Vec::new();
    let mut state: BTreeMap<String, u8> = BTreeMap::new(); // 1 = visiting, 2 = done ok, 3 = done bad
    for id in &ids {
        visit(
            id,
            &pending,
            &mut bad,
            &mut state,
            &mut order,
            &mut diagnostics,
        );
    }

    let mut registry = ContentRegistry::default();
    for id in &order {
        if let Some(p) = pending.remove(id) {
            registry.records.insert(id.clone(), p.record);
            registry.order.push(id.clone());
        }
    }

    // extend: in load order (the order collected), later mods win per key.
    for (mod_id, ext, location) in extends {
        let Some(rec) = registry.records.get_mut(&ext.id) else {
            diagnostics.push(
                Diagnostic::new(
                    ErrorCode::FxE242,
                    Severity::Error,
                    format!("'{mod_id}' extends '{}', which is not loaded", ext.id),
                    vec![mod_id.clone()],
                    "extend only works on records that another loaded mod declares and that passed their own checks.",
                    format!("Check the ID, and install or enable the mod that declares '{}'.", ext.id),
                )
                .with_location(location),
            );
            continue;
        };
        if rec.mod_id != mod_id
            && !deps_of
                .get(mod_id.as_str())
                .is_some_and(|d| d.contains(rec.mod_id.as_str()))
        {
            diagnostics.push(
                Diagnostic::new(
                    ErrorCode::FxE242,
                    Severity::Error,
                    format!(
                        "'{mod_id}' extends '{}' without depending on '{}'",
                        rec.id, rec.mod_id
                    ),
                    vec![mod_id.clone(), rec.mod_id.clone()],
                    "A mod that changes another mod's record must load after it.",
                    format!(
                        "Add '{}' to the dependencies (or optional_dependencies) of '{mod_id}'.",
                        rec.mod_id
                    ),
                )
                .with_location(location),
            );
            continue;
        }
        for (key, value) in ext.ext {
            if let Err(why) = check_ext(&key, &value) {
                diagnostics.push(ext_diag(&mod_id, &rec.id, &key, &why, &location));
                continue;
            }
            if !rec.ext.contains_key(&key) && rec.ext.len() >= MAX_EXT_KEYS_PER_RECORD {
                diagnostics.push(ext_diag(
                    &mod_id,
                    &rec.id,
                    &key,
                    &format!("the record already has {MAX_EXT_KEYS_PER_RECORD} ext keys"),
                    &location,
                ));
                continue;
            }
            if let Some(prev) = rec.ext_set_by.get(&key) {
                if prev != &mod_id && rec.ext.get(&key) != Some(&value) {
                    diagnostics.push(
                        Diagnostic::new(
                            ErrorCode::FxW243,
                            Severity::Warning,
                            format!("'{prev}' and '{mod_id}' both set '{key}' on '{}'", rec.id),
                            vec![prev.clone(), mod_id.clone()],
                            format!("'{mod_id}' loads later, so its value is used."),
                            format!("If '{prev}' should win, move it after '{mod_id}' in the load order, or disable one of them."),
                        )
                        .with_location(location.clone()),
                    );
                }
            }
            rec.ext.insert(key.clone(), value);
            rec.ext_set_by.insert(key, mod_id.clone());
        }
    }

    ContentCollection {
        registry,
        diagnostics,
    }
}

fn visit(
    id: &str,
    pending: &BTreeMap<String, Pending>,
    bad: &mut BTreeSet<String>,
    state: &mut BTreeMap<String, u8>,
    order: &mut Vec<String>,
    diagnostics: &mut Vec<Diagnostic>,
) -> bool {
    match state.get(id) {
        Some(2) => return true,
        Some(3) => return false,
        Some(1) => {
            let p = &pending[id];
            diagnostics.push(
                Diagnostic::new(
                    ErrorCode::FxE242,
                    Severity::Error,
                    format!("'{id}' copies itself through a chain of templates"),
                    vec![p.record.mod_id.clone()],
                    "Every template chain must end at a base-game item.",
                    "Point one record in the chain at a base-game item (fable:...).",
                )
                .with_location(p.location.clone()),
            );
            bad.insert(id.to_owned());
            state.insert(id.to_owned(), 3);
            return false;
        }
        _ => {}
    }
    let Some(p) = pending.get(id) else {
        return true; // Base game or an ID checked elsewhere.
    };
    state.insert(id.to_owned(), 1);
    let mut ok = !bad.contains(id);
    if ok && pending.contains_key(&p.record.template) {
        ok = visit(&p.record.template, pending, bad, state, order, diagnostics);
        if !ok && !bad.contains(id) {
            diagnostics.push(
                Diagnostic::new(
                    ErrorCode::FxE242,
                    Severity::Error,
                    format!(
                        "'{id}' copies '{}', which was not loaded",
                        p.record.template
                    ),
                    vec![p.record.mod_id.clone()],
                    "Its template failed its own checks, so this record cannot be created either.",
                    "Fix the problem reported for the template first.",
                )
                .with_location(p.location.clone()),
            );
        }
    }
    if ok && state.get(id) == Some(&3) {
        ok = false; // A cycle that runs through this record was found while visiting.
    }
    state.insert(id.to_owned(), if ok { 2 } else { 3 });
    if ok {
        order.push(id.to_owned());
    } else {
        bad.insert(id.to_owned());
    }
    ok
}

fn template_problem(
    rec: &ContentRecord,
    pending: &BTreeMap<String, Pending>,
    deps_of: &BTreeMap<&str, BTreeSet<&str>>,
    loaded: &BTreeSet<&str>,
    known_base_items: Option<&BTreeSet<String>>,
) -> Option<(String, String)> {
    let Some((ns, _)) = rec.template.split_once(':') else {
        return Some((
            "A template is a full ID such as 'fable:iron_sword'.".to_owned(),
            "Write the template with its namespace.".to_owned(),
        ));
    };
    if ns == BASE_GAME_NAMESPACE {
        if let Some(known) = known_base_items {
            if !known.contains(&rec.template) {
                return Some((
                    format!("This game build has no item '{}'.", rec.template),
                    "Pick a template from `fablex.inventory.known_items()` or the ID table."
                        .to_owned(),
                ));
            }
        }
        return None;
    }
    if ns != rec.mod_id {
        if !loaded.contains(ns) {
            return Some((
                format!("Mod '{ns}' is not installed or not enabled."),
                format!("Install and enable '{ns}', or copy a base-game item instead."),
            ));
        }
        if !deps_of
            .get(rec.mod_id.as_str())
            .is_some_and(|d| d.contains(ns))
        {
            return Some((
                format!(
                    "'{}' uses a record from '{ns}' but does not depend on it.",
                    rec.mod_id
                ),
                format!("Add '{ns}' to the dependencies of '{}'.", rec.mod_id),
            ));
        }
    }
    if !pending.contains_key(&rec.template) {
        return Some((
            format!("No loaded mod declares '{}'.", rec.template),
            "Check the spelling of the template ID.".to_owned(),
        ));
    }
    None
}

#[allow(clippy::result_large_err)] // Built once per record; boxing buys nothing here.
fn resolve_record(
    m: &ResolvedMod,
    raw: RawRecord,
    new_files: &NewFileIndex,
    location: &str,
) -> Result<ContentRecord, Diagnostic> {
    let mod_id = &m.mod_id;
    let full = if raw.id.contains(':') {
        raw.id.clone()
    } else {
        format!("{mod_id}:{}", raw.id)
    };
    let ns_err = |why: String, fix: String| {
        Diagnostic::new(
            ErrorCode::FxE241,
            Severity::Error,
            format!("'{mod_id}' declares an unusable ID '{}'", raw.id),
            vec![mod_id.clone()],
            why,
            fix,
        )
        .with_location(location.to_owned())
    };
    if let Err(err) = validate_gameplay_id("id", &full) {
        return Err(ns_err(
            err.to_string(),
            "Use lowercase letters, digits, '_', '-', '.' or '/' in the name, and a mod_id in lowercase."
                .to_owned(),
        ));
    }
    let (ns, _) = full.split_once(':').unwrap_or_default();
    if ns != mod_id {
        return Err(ns_err(
            format!("'{full}' is in the '{ns}' namespace; a mod can only declare IDs that start with its own mod_id."),
            format!("Write just the name (it becomes '{mod_id}:<name>'), or use extend to add data to another mod's record."),
        ));
    }
    let bad = |what: String, why: String, fix: &str| {
        Diagnostic::new(
            ErrorCode::FxE240,
            Severity::Error,
            what,
            vec![mod_id.clone()],
            why,
            fix,
        )
        .with_location(location.to_owned())
    };
    let template = if raw.template.contains(':') {
        raw.template.clone()
    } else {
        format!("{mod_id}:{}", raw.template)
    };
    if let Err(err) = validate_gameplay_id("template", &template) {
        return Err(bad(
            format!("'{full}' has an unusable template '{}'", raw.template),
            err.to_string(),
            "Use a full ID such as 'fable:iron_sword'.",
        ));
    }
    if let Some(name) = &raw.name {
        if name.trim().is_empty()
            || name.chars().count() > MAX_NAME_CHARS
            || name.chars().any(char::is_control)
        {
            return Err(bad(
                format!("'{full}' has an unusable name"),
                format!("A name is 1 to {MAX_NAME_CHARS} characters with no control characters."),
                "Shorten or fix the name.",
            ));
        }
    }
    if raw.assets.len() > MAX_ASSETS_PER_RECORD {
        return Err(bad(
            format!("'{full}' names too many assets"),
            format!("A record may name at most {MAX_ASSETS_PER_RECORD} assets."),
            "Split the record or drop unused roles.",
        ));
    }
    let mut assets = BTreeMap::new();
    for (role, reference) in &raw.assets {
        if !is_role(role) {
            return Err(bad(
                format!("'{full}' has an unusable asset role '{role}'"),
                "Roles are lowercase letters, digits and '_', up to 32 characters (for example mesh, icon, texture_diffuse).".to_owned(),
                "Rename the role.",
            ));
        }
        let vp = resolve_asset_ref(mod_id, reference, new_files).map_err(|(why, fix)| {
            Diagnostic::new(
                ErrorCode::FxE242,
                Severity::Error,
                format!("'{full}' asset '{role}' points at '{reference}', which cannot be used"),
                vec![mod_id.clone()],
                why,
                fix,
            )
            .with_location(location.to_owned())
        })?;
        if let Some(owner) = additive_owner(&vp) {
            if owner != mod_id
                && !m.manifest.dependencies.contains_key(owner)
                && !m.manifest.optional_dependencies.contains_key(owner)
            {
                return Err(Diagnostic::new(
                    ErrorCode::FxE242,
                    Severity::Error,
                    format!("'{full}' uses a file from '{owner}' without depending on it"),
                    vec![mod_id.clone(), owner.to_owned()],
                    "Another mod's new files are only there when that mod is installed.",
                    format!("Add '{owner}' to the dependencies of '{mod_id}'."),
                )
                .with_location(location.to_owned()));
            }
        }
        assets.insert(role.clone(), vp);
    }
    let mut ext = BTreeMap::new();
    let mut ext_set_by = BTreeMap::new();
    if raw.ext.len() > MAX_EXT_KEYS_PER_RECORD {
        return Err(bad(
            format!("'{full}' has too many ext keys"),
            format!("A record may carry at most {MAX_EXT_KEYS_PER_RECORD} ext keys."),
            "Group related values under one key as an object.",
        ));
    }
    for (key, value) in raw.ext {
        if let Err(why) = check_ext(&key, &value) {
            return Err(ext_diag(mod_id, &full, &key, &why, location));
        }
        ext_set_by.insert(key.clone(), mod_id.clone());
        ext.insert(key, value);
    }
    Ok(ContentRecord {
        id: full,
        kind: ContentKind::Item,
        mod_id: mod_id.clone(),
        template,
        name: raw.name,
        assets,
        ext,
        ext_set_by,
        source: Some(location.to_owned()),
    })
}

/// Resolves an asset reference: `path` (own new file), `<mod_id>:path` (another mod's new
/// file) or `fable:path` (a shipped game file, not checked until the game is mapped).
pub fn resolve_asset_ref(
    mod_id: &str,
    reference: &str,
    new_files: &NewFileIndex,
) -> Result<VPath, (String, String)> {
    let (ns, path) = reference.split_once(':').unwrap_or((mod_id, reference));
    let rel = VPath::new(path).map_err(|e| {
        (
            e.to_string(),
            "Use a relative forward-slash path, such as meshes/flame_sword.modelbin.".to_owned(),
        )
    })?;
    if ns == BASE_GAME_NAMESPACE {
        return Ok(rel);
    }
    let vp =
        additive_vpath(ns, &rel).map_err(|e| (e, "Check the mod ID before ':'.".to_owned()))?;
    if new_files.contains_key(&vp) {
        Ok(vp)
    } else if ns == mod_id {
        Err((
            format!("There is no file '{mod_id}/{NEW_ASSETS_DIR}/{path}'."),
            format!("Put the file in '{mod_id}/{NEW_ASSETS_DIR}/', or write 'fable:{path}' for a file the game ships."),
        ))
    } else {
        Err((
            format!("Mod '{ns}' ships no new file '{path}' (or is not installed)."),
            format!("Check the path against '{ns}/{NEW_ASSETS_DIR}/'."),
        ))
    }
}

fn is_role(role: &str) -> bool {
    !role.is_empty()
        && role.len() <= 32
        && role.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && role
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Checks an `ext` key (`<namespace>/<key>`) and the size of its value.
pub fn check_ext(key: &str, value: &serde_json::Value) -> Result<(), String> {
    let ok_part = |s: &str| {
        !s.is_empty()
            && s.len() <= 64
            && s.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-' || b == b'.'
            })
    };
    match key.split_once('/') {
        Some((ns, k)) if ok_part(ns) && ok_part(k) => {}
        _ => {
            return Err(
                "ext keys are '<namespace>/<key>' in lowercase, such as 'loot/tier'; the namespace is the framework that reads the key".to_owned(),
            )
        }
    }
    let size = serde_json::to_vec(value).map_or(usize::MAX, |v| v.len());
    if size > MAX_EXT_VALUE_BYTES {
        return Err(format!(
            "the value is {size} bytes; the limit is {MAX_EXT_VALUE_BYTES}"
        ));
    }
    Ok(())
}

fn ext_diag(mod_id: &str, id: &str, key: &str, why: &str, location: &str) -> Diagnostic {
    Diagnostic::new(
        ErrorCode::FxE240,
        Severity::Error,
        format!("'{mod_id}' sets an unusable ext key '{key}' on '{id}'"),
        vec![mod_id.to_owned()],
        why.to_owned(),
        "Fix the key or shrink the value.",
    )
    .with_location(location.to_owned())
}

fn e240(mod_id: &str, location: &str, err: &str) -> Diagnostic {
    Diagnostic::new(
        ErrorCode::FxE240,
        Severity::Error,
        format!("Content file in '{mod_id}' cannot be read"),
        vec![mod_id.to_owned()],
        err.to_owned(),
        "Fix the file so it matches schemas/content.schema.json. `fablex check` shows the line.",
    )
    .with_location(location.to_owned())
}

/// One record the engine did not create.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContentFailure {
    /// Full ID.
    pub id: String,
    /// Mod that declared it.
    pub mod_id: String,
    /// Why, in one line.
    pub reason: String,
}

/// What [`register_content`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContentRegistration {
    /// `false` when the bridge has no content surface yet (the game's item table is not
    /// mapped); nothing was created and every record waits.
    pub engine_available: bool,
    /// Created records: full ID to engine number.
    pub created: BTreeMap<String, u32>,
    /// Records the engine refused, or that copy a refused record. They are removed from the
    /// registry.
    pub failed: Vec<ContentFailure>,
    /// Set when no number could be given out at all (for example a full range).
    pub ledger_error: Option<String>,
    /// Populated when the bridge's content ID range or scheme changed and the ledger
    /// reallocated existing rows (`FX-W248`).
    pub reallocated_scheme: Option<crate::content_ids::SchemeReallocation>,
}

/// Gives every record an engine number from `ledger` and creates it through the bridge, in
/// template order (a record is sent only after its template was created). Refused records and
/// everything that copies them are dropped from `registry`.
pub fn register_content(
    registry: &mut ContentRegistry,
    bridge: &dyn fablex_bridge_api::EngineBridge,
    ledger: &mut crate::content_ids::ContentIdLedger,
) -> ContentRegistration {
    let mut out = ContentRegistration::default();
    let Some(content) = bridge.query_content() else {
        return out;
    };
    out.engine_available = true;
    if registry.is_empty() {
        return out;
    }
    let ids: Vec<String> = registry.order.clone();
    let scheme = content.id_scheme(crate::content_ids::KIND_ITEM);
    let reserved_u32 = content.reserved_item_ids();
    let reserved_u64: BTreeSet<u64> = reserved_u32.iter().map(|&r| u64::from(r)).collect();
    match ledger.reconcile_scheme(
        crate::content_ids::KIND_ITEM,
        &scheme,
        ids.iter().map(String::as_str),
        &reserved_u64,
    ) {
        Ok(realloc) => out.reallocated_scheme = realloc,
        Err(err) => {
            out.ledger_error = Some(err.to_string());
            for id in ids {
                if let Some(rec) = registry.records.remove(&id) {
                    out.failed.push(ContentFailure {
                        id,
                        mod_id: rec.mod_id,
                        reason: err.to_string(),
                    });
                }
            }
            registry.order.clear();
            return out;
        }
    }
    let numbers = match ledger.allocate(
        ids.iter().map(String::as_str),
        content.item_id_range(),
        &reserved_u32,
    ) {
        Ok(n) => n,
        Err(err) => {
            out.ledger_error = Some(err.to_string());
            for id in ids {
                if let Some(rec) = registry.records.remove(&id) {
                    out.failed.push(ContentFailure {
                        id,
                        mod_id: rec.mod_id,
                        reason: err.to_string(),
                    });
                }
            }
            registry.order.clear();
            return out;
        }
    };

    // Depth in the template chain: base templates are depth 0.
    let mut depth: BTreeMap<String, usize> = BTreeMap::new();
    for id in &registry.order {
        let rec = &registry.records[id];
        let d = depth.get(&rec.template).map_or(0, |d| d + 1);
        depth.insert(id.clone(), d);
    }
    let max_depth = depth.values().copied().max().unwrap_or(0);
    let mut refused: BTreeSet<String> = BTreeSet::new();
    for level in 0..=max_depth {
        let mut batch = Vec::new();
        for id in &registry.order {
            if depth.get(id) != Some(&level) {
                continue;
            }
            let rec = &registry.records[id];
            if refused.contains(&rec.template) {
                out.failed.push(ContentFailure {
                    id: id.clone(),
                    mod_id: rec.mod_id.clone(),
                    reason: format!("its template '{}' was not created", rec.template),
                });
                refused.insert(id.clone());
                continue;
            }
            let template_raw = out
                .created
                .get(&rec.template)
                .copied()
                .or_else(|| content.item_raw_id(&rec.template));
            let Some(template_raw) = template_raw else {
                out.failed.push(ContentFailure {
                    id: id.clone(),
                    mod_id: rec.mod_id.clone(),
                    reason: format!("this game build has no item '{}' to copy", rec.template),
                });
                refused.insert(id.clone());
                continue;
            };
            batch.push(fablex_bridge_api::ItemRegistration {
                id: id.clone(),
                raw: numbers[id],
                template_id: rec.template.clone(),
                template_raw,
                name: rec.name.clone(),
                assets: rec.assets.clone(),
            });
        }
        if batch.is_empty() {
            continue;
        }
        let results = content.register_items(&batch);
        for (i, item) in batch.iter().enumerate() {
            match results.get(i) {
                Some(Ok(())) => {
                    out.created.insert(item.id.clone(), item.raw);
                }
                other => {
                    let reason = match other {
                        Some(Err(e)) => e.to_string(),
                        _ => "the engine returned no result".to_owned(),
                    };
                    out.failed.push(ContentFailure {
                        id: item.id.clone(),
                        mod_id: registry.records[&item.id].mod_id.clone(),
                        reason,
                    });
                    refused.insert(item.id.clone());
                }
            }
        }
    }
    for id in &refused {
        registry.remove_with_dependents(id);
    }
    registry.created = out.created.keys().cloned().collect();
    out
}
