//! Loading and checking every mod's character data, and the merged [`CharacterData`] the
//! runtime and `fablex check` share.
//!
//! Loading never fails as a whole: a broken file is reported (`FX-E601`) and skipped, a broken
//! reference is reported (`FX-E602`) and the thing that refers to it is left out. What remains
//! works.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fablex_bridge_api::{ActorFacts, EquippedItem};
use fablex_scene::{Diagnostic, ErrorCode, Severity};
use serde_json::Value;

use crate::bodies::{
    package_vpath, resolve_body, BodiesFile, BodyActor, BodyRegistry, ExplicitBody,
    ResolvedPackage, VariantPool, BODIES_FILE,
};
use crate::condition::{referenced_tags, Condition, CustomConditions, EvalCtx};
use crate::exclusions::{ExclusionList, EXCLUSIONS_FILE};
use crate::ids::{is_own, namespace, split_namespaced, CORE_NAMESPACE};
use crate::morphs::{MorphRegistry, MorphsFile, MORPHS_FILE};
use crate::rules::{Decision, Rule};
use crate::tags::{
    builtin_tags, is_builtin, TagIndex, TagInterner, TagSet, TagTarget, TagsFile, TAGS_FILE,
};

/// One mod's input to [`CharacterData::load`], in load order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharacterModInput {
    /// Mod ID.
    pub mod_id: String,
    /// Mod folder.
    pub mod_dir: PathBuf,
}

/// Reads bone names from a mesh file, for the `FX-E603` check. Off until the mesh format's
/// skeleton data is mapped (see [`NoMeshBones`]).
pub trait MeshBoneSource {
    /// Bone names the mesh is skinned to, or `None` when they cannot be read.
    fn bones(&self, mesh: &Path) -> Option<Vec<String>>;
}

/// A [`MeshBoneSource`] that never knows: the bone check is skipped.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoMeshBones;

impl MeshBoneSource for NoMeshBones {
    fn bones(&self, _mesh: &Path) -> Option<Vec<String>> {
        None
    }
}

/// Everything the registries know about one loaded actor, computed once when it loads.
#[derive(Debug, Clone)]
pub struct ActorContext {
    /// Facts.
    pub facts: ActorFacts,
    /// Equipment.
    pub equipment: Vec<EquippedItem>,
    /// Equipped item IDs.
    pub equipped_items: Vec<String>,
    /// Every tag name (built-ins and attached), sorted.
    pub tag_names: Vec<String>,
    /// Interned actor tags.
    pub tags: TagSet,
    /// Interned tags of equipped items.
    pub worn: TagSet,
    /// Why the user's exclusion list excludes the actor, if it does.
    pub excluded_by: Option<String>,
}

/// Defined tag: declaring mod and description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefinedTag {
    /// Declaring mod.
    pub mod_id: String,
    /// Description.
    pub description: String,
}

/// Merged character data of every loaded mod.
#[derive(Debug, Clone, Default)]
pub struct CharacterData {
    interner: TagInterner,
    defined: BTreeMap<String, DefinedTag>,
    index: TagIndex,
    bodies: BodyRegistry,
    morphs: MorphRegistry,
    exclusions: ExclusionList,
    custom: CustomConditions,
    load_order: Vec<String>,
    files_loaded: usize,
}

fn diag(
    code: ErrorCode,
    severity: Severity,
    what: impl Into<String>,
    mods: &[&str],
    why: impl Into<String>,
    fix: impl Into<String>,
    loc: &Path,
) -> Diagnostic {
    Diagnostic::new(
        code,
        severity,
        what,
        mods.iter().map(|m| (*m).to_owned()),
        why,
        fix,
    )
    .with_location(loc.display().to_string())
}

fn read_json<T: serde::de::DeserializeOwned>(
    path: &Path,
    mod_id: &str,
    diags: &mut Vec<Diagnostic>,
) -> Option<T> {
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            diags.push(diag(
                ErrorCode::FxE601,
                Severity::Error,
                format!("Cannot read {} in mod '{mod_id}'", file_label(path)),
                &[mod_id],
                e.to_string(),
                "Make sure the file is readable UTF-8 JSON.",
                path,
            ));
            return None;
        }
    };
    match serde_json::from_str::<T>(&raw) {
        Ok(v) => Some(v),
        Err(e) => {
            diags.push(diag(
                ErrorCode::FxE601,
                Severity::Error,
                format!("Invalid {} in mod '{mod_id}'", file_label(path)),
                &[mod_id],
                e.to_string(),
                format!(
                    "Fix the file to match schemas/{}; the whole file is ignored until then.",
                    schema_for(path)
                ),
                path,
            ));
            None
        }
    }
}

fn file_label(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .map_or_else(|| path.display().to_string(), |n| format!("character/{n}"))
}

fn schema_for(path: &Path) -> &'static str {
    match path.file_name().and_then(|n| n.to_str()) {
        Some("tags.json") => "character_tags.schema.json",
        Some("bodies.json") => "character_bodies.schema.json",
        Some("morphs.json") => "character_morphs.schema.json",
        _ => "character_exclusions.schema.json",
    }
}

/// Resolves a path relative to a mod folder, refusing anything that leaves it.
fn mod_file(mod_dir: &Path, rel: &str) -> Option<PathBuf> {
    let rel_path = Path::new(rel);
    if rel.is_empty()
        || rel_path.is_absolute()
        || rel.contains('\\')
        || rel_path
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return None;
    }
    Some(mod_dir.join(rel_path))
}

impl CharacterData {
    /// No data at all.
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Reads the user's exclusion list from `<mods_dir>/_user/character_exclusions.json`.
    #[must_use]
    pub fn load_exclusions(mods_dir: &Path) -> (ExclusionList, Vec<Diagnostic>) {
        let path = mods_dir.join(EXCLUSIONS_FILE);
        let mut diags = Vec::new();
        let list = read_json::<ExclusionList>(&path, "_user", &mut diags).unwrap_or_default();
        for d in &mut diags {
            d.mods.clear();
            d.how_to_fix = "Fix FableExtMods/_user/character_exclusions.json (schemas/character_exclusions.schema.json); nothing is excluded until then.".to_owned();
        }
        (list, diags)
    }

    /// Loads and checks every mod's `character/tags.json`, `character/bodies.json` and
    /// `character/morphs.json`, in load order. `bones` reads mesh skeletons for the `FX-E603` check ([`NoMeshBones`] skips it).
    #[must_use]
    pub fn load(
        mods: &[CharacterModInput],
        exclusions: ExclusionList,
        custom: CustomConditions,
        bones: &dyn MeshBoneSource,
    ) -> (Self, Vec<Diagnostic>) {
        let mut data = Self {
            exclusions,
            custom,
            load_order: mods.iter().map(|m| m.mod_id.clone()).collect(),
            ..Self::default()
        };
        let mut diags = Vec::new();
        let installed: BTreeSet<&str> = mods.iter().map(|m| m.mod_id.as_str()).collect();

        let tag_files: Vec<(usize, &CharacterModInput, PathBuf, TagsFile)> = mods
            .iter()
            .enumerate()
            .filter_map(|(i, m)| {
                let path = m.mod_dir.join(TAGS_FILE);
                read_json::<TagsFile>(&path, &m.mod_id, &mut diags).map(|f| (i, m, path, f))
            })
            .collect();
        let body_files: Vec<(usize, &CharacterModInput, PathBuf, BodiesFile)> = mods
            .iter()
            .enumerate()
            .filter_map(|(i, m)| {
                let path = m.mod_dir.join(BODIES_FILE);
                read_json::<BodiesFile>(&path, &m.mod_id, &mut diags).map(|f| (i, m, path, f))
            })
            .collect();
        let morph_files: Vec<(&CharacterModInput, PathBuf, MorphsFile)> = mods
            .iter()
            .filter_map(|m| {
                let path = m.mod_dir.join(MORPHS_FILE);
                read_json::<MorphsFile>(&path, &m.mod_id, &mut diags).map(|f| (m, path, f))
            })
            .collect();
        data.files_loaded = tag_files.len() + body_files.len() + morph_files.len();

        // 0. Morph channels.
        for (m, path, file) in &morph_files {
            for def in &file.channels {
                if let Err(why) = data.morphs.check_def(def, &m.mod_id) {
                    diags.push(diag(
                        ErrorCode::FxE601,
                        Severity::Error,
                        format!("Invalid morph channel in mod '{}'", m.mod_id),
                        &[&m.mod_id],
                        why,
                        format!(
                            "Declare channels as {}:<name> with min < max and the default inside the range; the channel is left out until then.",
                            m.mod_id
                        ),
                        path,
                    ));
                    continue;
                }
                data.morphs.insert(def.clone(), &m.mod_id);
            }
        }

        // 1. Tag definitions.
        for (_, m, path, file) in &tag_files {
            for def in &file.define {
                let bad = match split_namespaced(&def.tag) {
                    Err(e) => Some(e),
                    Ok((CORE_NAMESPACE, _)) => {
                        Some(format!("'{}': the core: namespace is reserved", def.tag))
                    }
                    Ok((ns, _)) if ns != m.mod_id => Some(format!(
                        "'{}' is in namespace '{ns}'; a mod may only define tags in its own namespace ('{}')",
                        def.tag, m.mod_id
                    )),
                    Ok(_) => None,
                };
                if let Some(why) = bad {
                    diags.push(diag(
                        ErrorCode::FxE601,
                        Severity::Error,
                        format!("Invalid tag definition in mod '{}'", m.mod_id),
                        &[&m.mod_id],
                        why,
                        format!("Define tags as {}:<name>.", m.mod_id),
                        path,
                    ));
                    continue;
                }
                if data.defined.contains_key(&def.tag) {
                    diags.push(diag(
                        ErrorCode::FxE601,
                        Severity::Error,
                        format!("Tag '{}' is defined twice", def.tag),
                        &[&m.mod_id],
                        "Each tag is defined once.",
                        "Remove the duplicate definition.",
                        path,
                    ));
                    continue;
                }
                data.interner.intern(&def.tag);
                data.defined.insert(
                    def.tag.clone(),
                    DefinedTag {
                        mod_id: m.mod_id.clone(),
                        description: def.description.clone(),
                    },
                );
            }
        }

        // 2. Families and packages.
        let mut family_mods: BTreeMap<String, String> = BTreeMap::new();
        for (_, m, path, file) in &body_files {
            for fam in &file.families {
                if let Some(why) = own_id_problem(&fam.id, &m.mod_id) {
                    diags.push(diag(
                        ErrorCode::FxE601,
                        Severity::Error,
                        format!("Invalid body family in mod '{}'", m.mod_id),
                        &[&m.mod_id],
                        why,
                        format!("Name families {}:<name>.", m.mod_id),
                        path,
                    ));
                    continue;
                }
                if data.bodies.families.contains_key(&fam.id) {
                    diags.push(diag(
                        ErrorCode::FxE601,
                        Severity::Error,
                        format!("Body family '{}' is declared twice", fam.id),
                        &[&m.mod_id],
                        "Each family is declared once.",
                        "Remove the duplicate.",
                        path,
                    ));
                    continue;
                }
                family_mods.insert(fam.id.clone(), m.mod_id.clone());
                data.bodies
                    .families
                    .insert(fam.id.clone(), (m.mod_id.clone(), fam.clone()));
            }
        }
        for (_, m, path, file) in &body_files {
            for pkg in &file.packages {
                if let Some(why) = own_id_problem(&pkg.id, &m.mod_id) {
                    diags.push(diag(
                        ErrorCode::FxE601,
                        Severity::Error,
                        format!("Invalid body package in mod '{}'", m.mod_id),
                        &[&m.mod_id],
                        why,
                        format!("Name packages {}:<name>.", m.mod_id),
                        path,
                    ));
                    continue;
                }
                if data.bodies.packages.contains_key(&pkg.id) {
                    diags.push(diag(
                        ErrorCode::FxE601,
                        Severity::Error,
                        format!("Body package '{}' is declared twice", pkg.id),
                        &[&m.mod_id],
                        "Each package is declared once.",
                        "Remove the duplicate.",
                        path,
                    ));
                    continue;
                }
                let Some((fam_mod, family)) = data.bodies.families.get(&pkg.family) else {
                    diags.push(diag(
                        ErrorCode::FxE602,
                        Severity::Error,
                        format!(
                            "Body package '{}' names unknown family '{}'",
                            pkg.id, pkg.family
                        ),
                        &[&m.mod_id],
                        "No installed mod declares that family, so the package is left out.",
                        "Install the mod that declares the family, or fix the family ID.",
                        path,
                    ));
                    continue;
                };
                let mut files = Vec::new();
                let mut missing = Vec::new();
                for rel in pkg.files() {
                    match (mod_file(&m.mod_dir, rel), package_vpath(&pkg.id, rel)) {
                        (Some(abs), Ok(vp)) if abs.is_file() => files.push((vp, abs)),
                        (Some(_), Ok(_)) => missing.push(rel.to_owned()),
                        _ => missing.push(format!("{rel} (not a plain relative path)")),
                    }
                }
                if !missing.is_empty() {
                    diags.push(diag(ErrorCode::FxE602, Severity::Error,
                        format!("Body package '{}' refers to files that do not exist", pkg.id),
                        &[&m.mod_id], format!("Missing: {}", missing.join(", ")),
                        "Ship the files, or fix the paths (relative to the mod folder, forward slashes).", path));
                    continue;
                }
                if let Some(mesh_bones) =
                    mod_file(&m.mod_dir, &pkg.mesh).and_then(|p| bones.bones(&p))
                {
                    let allowed: BTreeSet<&str> = family.bones.iter().map(String::as_str).collect();
                    let extra: Vec<&str> = mesh_bones
                        .iter()
                        .map(String::as_str)
                        .filter(|b| !allowed.contains(b))
                        .collect();
                    if !extra.is_empty() {
                        let mods: Vec<&str> = if fam_mod == &m.mod_id {
                            vec![&m.mod_id]
                        } else {
                            vec![&m.mod_id, fam_mod]
                        };
                        diags.push(diag(ErrorCode::FxE603, Severity::Error,
                            format!("Body package '{}' uses bones family '{}' does not declare", pkg.id, pkg.family),
                            &mods, format!("Bones not in the family: {}", extra.join(", ")),
                            "Skin the mesh only to the family's bones, or use a family that declares them.", path));
                        continue;
                    }
                }
                let mesh_vpath = files[0].0.clone();
                data.bodies.packages.insert(
                    pkg.id.clone(),
                    ResolvedPackage {
                        def: pkg.clone(),
                        mod_id: m.mod_id.clone(),
                        mesh_vpath,
                        files,
                    },
                );
            }
        }

        // 3. Tag attachments (now that packages are known).
        for (_, m, path, file) in &tag_files {
            for att in &file.attach {
                for tag in &att.tags {
                    if let Err(why) = split_namespaced(tag) {
                        diags.push(diag(
                            ErrorCode::FxE601,
                            Severity::Error,
                            format!("Invalid tag in mod '{}'", m.mod_id),
                            &[&m.mod_id],
                            why,
                            "Use <mod_id>:<name> tag names.",
                            path,
                        ));
                        continue;
                    }
                    if namespace(tag) == CORE_NAMESPACE {
                        diags.push(diag(
                            ErrorCode::FxE601,
                            Severity::Error,
                            format!("Mod '{}' attaches built-in tag '{tag}'", m.mod_id),
                            &[&m.mod_id],
                            "core: tags come from the game's facts and cannot be attached by mods.",
                            "Attach a tag in your own namespace instead.",
                            path,
                        ));
                        continue;
                    }
                    if !data.defined.contains_key(tag) {
                        diags.push(diag(ErrorCode::FxE602, Severity::Warning,
                            format!("Mod '{}' attaches tag '{tag}', which no installed mod defines", m.mod_id),
                            &[&m.mod_id], "The tag still works, but nothing documents it and a typo would go unnoticed.",
                            format!("Define it in {}'s character/tags.json, or install the mod that does.", namespace(tag)), path));
                    }
                    let id = data.interner.intern(tag);
                    for t in &att.templates {
                        data.index.attach(TagTarget::Template, t, id);
                    }
                    for t in &att.items {
                        data.index.attach(TagTarget::Item, t, id);
                    }
                    for t in &att.animations {
                        data.index.attach(TagTarget::Animation, t, id);
                    }
                    for p in &att.packages {
                        if data.bodies.packages.contains_key(p) {
                            data.index.attach(TagTarget::Package, p, id);
                        } else {
                            diags.push(diag(
                                ErrorCode::FxE602,
                                Severity::Warning,
                                format!("Mod '{}' tags unknown body package '{p}'", m.mod_id),
                                &[&m.mod_id],
                                "No installed mod registers that package.",
                                "Fix the package ID.",
                                path,
                            ));
                        }
                    }
                }
            }
        }

        // 4. Fits.
        for (_, m, path, file) in &body_files {
            for fit in &file.fits {
                let unknown: Vec<&String> = fit
                    .families
                    .iter()
                    .filter(|f| !data.bodies.families.contains_key(*f))
                    .collect();
                if !unknown.is_empty() {
                    diags.push(diag(
                        ErrorCode::FxE602,
                        Severity::Error,
                        format!("A fits entry in mod '{}' names unknown families", m.mod_id),
                        &[&m.mod_id],
                        format!(
                            "Unknown: {}",
                            unknown
                                .iter()
                                .map(|s| s.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                        "Install the mod that declares the family, or fix the ID.",
                        path,
                    ));
                }
                let missing: Vec<&String> = fit
                    .assets
                    .iter()
                    .filter(|a| mod_file(&m.mod_dir, a).is_none_or(|p| !p.is_file()))
                    .collect();
                if !missing.is_empty() {
                    diags.push(diag(
                        ErrorCode::FxE602,
                        Severity::Error,
                        format!(
                            "A fits entry in mod '{}' names files that do not exist",
                            m.mod_id
                        ),
                        &[&m.mod_id],
                        format!(
                            "Missing: {}",
                            missing
                                .iter()
                                .map(|s| s.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                        "Fix the paths (relative to the mod folder).",
                        path,
                    ));
                }
                for item in &fit.items {
                    data.bodies
                        .item_fits
                        .entry(item.clone())
                        .or_default()
                        .extend(
                            fit.families
                                .iter()
                                .filter(|f| data.bodies.families.contains_key(*f))
                                .cloned(),
                        );
                }
            }
        }

        // 5. Rules.
        for (load_index, m, path, file) in &body_files {
            let mut seen = BTreeSet::new();
            for (order, spec) in file.rules.iter().enumerate() {
                let local_ok = !spec.id.is_empty()
                    && spec
                        .id
                        .bytes()
                        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' | b'.'));
                if !local_ok || !seen.insert(spec.id.clone()) {
                    diags.push(diag(ErrorCode::FxE601, Severity::Error,
                        format!("Invalid or duplicate rule id '{}' in mod '{}'", spec.id, m.mod_id), &[&m.mod_id],
                        "Rule ids are unique within a mod and use lowercase letters, digits, '_', '-' and '.'.",
                        "Rename the rule.", path));
                    continue;
                }
                if spec.pick.is_empty() {
                    diags.push(diag(
                        ErrorCode::FxE601,
                        Severity::Error,
                        format!("Rule '{}:{}' picks nothing", m.mod_id, spec.id),
                        &[&m.mod_id],
                        "A rule needs at least one entry in 'pick'.",
                        "Add a package to 'pick'.",
                        path,
                    ));
                    continue;
                }
                let unknown: Vec<&str> = spec
                    .pick
                    .iter()
                    .map(|p| p.value.as_str())
                    .filter(|v| !data.bodies.packages.contains_key(*v))
                    .collect();
                if !unknown.is_empty() {
                    diags.push(diag(
                        ErrorCode::FxE602,
                        Severity::Error,
                        format!(
                            "Rule '{}:{}' picks unknown body packages",
                            m.mod_id, spec.id
                        ),
                        &[&m.mod_id],
                        format!(
                            "Not registered by any installed mod: {}. Those entries never win.",
                            unknown.join(", ")
                        ),
                        "Install the mod that registers them, or fix the IDs.",
                        path,
                    ));
                }
                let when = spec.when.clone().unwrap_or_else(Condition::match_all);
                let mut problems = Vec::new();
                when.for_each_leaf(&mut |leaf| {
                    if let Condition::Custom { ty, .. } = leaf {
                        if !installed.contains(namespace(ty)) && !data.custom.contains(ty) {
                            problems.push(format!(
                                "custom condition '{ty}': mod '{}' is not installed",
                                namespace(ty)
                            ));
                        }
                    }
                });
                for (tag, how) in referenced_tags(&when) {
                    let known = is_builtin(&tag)
                        || data.defined.contains_key(&tag)
                        || data.interner.get(&tag).is_some();
                    if !known {
                        problems.push(format!(
                            "{how} '{tag}' is never defined or attached, so it can never match"
                        ));
                    }
                }
                if !problems.is_empty() {
                    diags.push(diag(
                        ErrorCode::FxE602,
                        Severity::Warning,
                        format!(
                            "Rule '{}:{}' refers to things that do not exist",
                            m.mod_id, spec.id
                        ),
                        &[&m.mod_id],
                        problems.join("; "),
                        "Fix the names, or install the mod that provides them.",
                        path,
                    ));
                }
                data.bodies.rules.push(Rule::compile(
                    spec,
                    &m.mod_id,
                    *load_index,
                    order,
                    &mut data.interner,
                ));
            }
        }

        data.check_rule_overlaps(&mut diags, mods);
        data.check_rule_fits(&mut diags, mods);
        (data, diags)
    }

    fn mod_dir_of<'a>(&self, mods: &'a [CharacterModInput], mod_id: &str) -> Option<&'a Path> {
        mods.iter()
            .find(|m| m.mod_id == mod_id)
            .map(|m| m.mod_dir.as_path())
    }

    /// Static `FX-W610` / `FX-E611`: rules of two mods that name the same template or tag, or
    /// where one matches every actor.
    fn check_rule_overlaps(&self, diags: &mut Vec<Diagnostic>, mods: &[CharacterModInput]) {
        let rules = self.bodies.rules.rules();
        for (i, a) in rules.iter().enumerate() {
            for b in &rules[i + 1..] {
                if a.mod_id == b.mod_id {
                    continue;
                }
                let Some(shared) = overlap(&a.source, &b.source) else {
                    continue;
                };
                let (win, lose) = if Rule::winner_order(a, b).is_le() {
                    (a, b)
                } else {
                    (b, a)
                };
                let loc = self
                    .mod_dir_of(mods, &lose.mod_id)
                    .map(|d| d.join(BODIES_FILE))
                    .unwrap_or_default();
                if a.exclusive || b.exclusive {
                    diags.push(diag(ErrorCode::FxE611, Severity::Error,
                        format!("Exclusive body rule collides: {} and {}", a.full_id, b.full_id),
                        &[&a.mod_id, &b.mod_id],
                        format!("Both match {shared}, and {} claims those actors exclusively. {} wins ({}).",
                            if a.exclusive { &a.full_id } else { &b.full_id }, win.full_id, win.beats_because(lose)),
                        "Use only one of these mods, or exclude the shared actors from one of them.", &loc));
                } else {
                    diags.push(diag(ErrorCode::FxW610, Severity::Warning,
                        format!("Body rules of '{}' and '{}' match the same actors", a.mod_id, b.mod_id),
                        &[&win.mod_id, &lose.mod_id],
                        format!("{} and {} both match {shared}. {} wins: {}. Neither mod is disabled.",
                            a.full_id, b.full_id, win.full_id, win.beats_because(lose)),
                        "Nothing to do if that is what you want. Otherwise change the load order, or raise a rule's priority.", &loc));
                }
            }
        }
    }

    /// Static `FX-W604`: a rule that pairs an outfit (by `wearing_tag`) with a package whose
    /// family the outfit does not fit.
    fn check_rule_fits(&self, diags: &mut Vec<Diagnostic>, mods: &[CharacterModInput]) {
        for rule in self.bodies.rules.rules() {
            let mut worn = Vec::new();
            positive_wearing_tags(&rule.source, &mut worn);
            for tag in worn {
                let Some(tag_id) = self.interner.get(&tag) else {
                    continue;
                };
                for (item, fams) in &self.bodies.item_fits {
                    if !self
                        .index
                        .of(TagTarget::Item, item)
                        .is_some_and(|s| s.contains(tag_id))
                    {
                        continue;
                    }
                    for (pkg, _) in &rule.picks {
                        let Some(family) = self.bodies.family_of(pkg) else {
                            continue;
                        };
                        if !fams.contains(family) {
                            let loc = self
                                .mod_dir_of(mods, &rule.mod_id)
                                .map(|d| d.join(BODIES_FILE))
                                .unwrap_or_default();
                            diags.push(diag(ErrorCode::FxW604, Severity::Warning,
                                format!("Rule {} pairs outfit {item} with {pkg}, which it does not fit", rule.full_id),
                                &[&rule.mod_id],
                                format!("{item} fits {}, not {family}. Actors wearing it keep the game's body.",
                                    fams.iter().map(String::as_str).collect::<Vec<_>>().join(", ")),
                                "Pick a package of a family the outfit fits, or add a fits entry if it really fits.", &loc));
                        }
                    }
                }
            }
        }
    }

    /// The tag table.
    #[must_use]
    pub fn interner(&self) -> &TagInterner {
        &self.interner
    }

    /// Defined tags.
    #[must_use]
    pub fn defined_tags(&self) -> &BTreeMap<String, DefinedTag> {
        &self.defined
    }

    /// Declared morph channels.
    #[must_use]
    pub fn morphs(&self) -> &MorphRegistry {
        &self.morphs
    }

    /// The `shape_defaults` of a body package that name declared morph channels.
    #[must_use]
    pub fn package_morph_defaults(&self, package: &str) -> std::collections::BTreeMap<String, f32> {
        self.bodies
            .packages
            .get(package)
            .map(|p| {
                p.def
                    .shape_defaults
                    .iter()
                    .filter(|(k, _)| self.morphs.get(k).is_some())
                    .map(|(k, v)| (k.clone(), *v as f32))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Body packages, families and rules.
    #[must_use]
    pub fn bodies(&self) -> &BodyRegistry {
        &self.bodies
    }

    /// The user's exclusion list.
    #[must_use]
    pub fn exclusions(&self) -> &ExclusionList {
        &self.exclusions
    }

    /// Native conditions.
    #[must_use]
    pub fn custom_conditions(&self) -> &CustomConditions {
        &self.custom
    }

    /// Position of `mod_id` in the load order.
    #[must_use]
    pub fn mod_index(&self, mod_id: &str) -> Option<usize> {
        self.load_order.iter().position(|m| m == mod_id)
    }

    /// Number of character data files read.
    #[must_use]
    pub const fn files_loaded(&self) -> usize {
        self.files_loaded
    }

    /// Everything the registries need about one actor, computed once when it loads.
    #[must_use]
    pub fn actor_context(&self, facts: ActorFacts, equipment: Vec<EquippedItem>) -> ActorContext {
        let mut names = builtin_tags(&facts, &equipment);
        let mut tags = TagSet::new();
        if let Some(attached) = self.index.of(TagTarget::Template, &facts.template_id) {
            tags.extend(attached);
            names.extend(
                attached
                    .ids()
                    .iter()
                    .map(|&t| self.interner.name(t).to_owned()),
            );
        }
        for n in &names {
            if let Some(id) = self.interner.get(n) {
                tags.insert(id);
            }
        }
        names.sort();
        names.dedup();
        let mut worn = TagSet::new();
        for item in &equipment {
            if let Some(t) = self.index.of(TagTarget::Item, &item.item_id) {
                worn.extend(t);
            }
        }
        let excluded_by = self
            .exclusions
            .excludes(&facts, names.iter().map(String::as_str));
        ActorContext {
            equipped_items: equipment.iter().map(|e| e.item_id.clone()).collect(),
            facts,
            equipment,
            tag_names: names,
            tags,
            worn,
            excluded_by,
        }
    }

    /// `true` when the actor carries `tag`.
    #[must_use]
    pub fn actor_has_tag(&self, ctx: &ActorContext, tag: &str) -> bool {
        ctx.tag_names
            .binary_search_by(|n| n.as_str().cmp(tag))
            .is_ok()
    }

    /// Tag names attached to an item.
    #[must_use]
    pub fn item_tags(&self, item: &str) -> Vec<String> {
        self.index
            .of(TagTarget::Item, item)
            .map(|s| {
                s.ids()
                    .iter()
                    .map(|&t| self.interner.name(t).to_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Body rules matching the actor, winner first.
    #[must_use]
    pub fn matching_body_rules(&self, ctx: &ActorContext, seed: u64) -> Vec<&Arc<Rule>> {
        let eval = EvalCtx {
            facts: &ctx.facts,
            tags: &ctx.tags,
            worn: &ctx.worn,
            actor: ctx.facts.id.raw(),
            seed,
            custom: &self.custom,
        };
        self.bodies.rules.matching(&eval)
    }

    /// Chooses the actor's body package (see [`resolve_body`]).
    #[must_use]
    pub fn resolve_body(
        &self,
        ctx: &ActorContext,
        explicit: &[ExplicitBody],
        pool: Option<&VariantPool>,
        seed: u64,
    ) -> Decision {
        let rules = if ctx.excluded_by.is_some() && explicit.is_empty() {
            Vec::new()
        } else {
            self.matching_body_rules(ctx, seed)
        };
        resolve_body(
            &self.bodies,
            &BodyActor {
                actor: ctx.facts.id.raw(),
                area: &ctx.facts.area,
                equipped: &ctx.equipped_items,
                excluded_by: ctx.excluded_by.as_deref(),
            },
            &rules,
            explicit,
            pool,
            seed,
        )
    }

    /// What-if for a template with no game running (`fablex check --explain-template`):
    /// matching body rules, winner first, with each rule's packages and weights. With
    /// `actor_id` and `seed`, also the decision the runtime would make for that actor.
    #[must_use]
    pub fn explain_template(
        &self,
        facts: ActorFacts,
        equipment: Vec<EquippedItem>,
        seed: u64,
    ) -> Value {
        let ctx = self.actor_context(facts, equipment);
        let rules = self.matching_body_rules(&ctx, seed);
        let decision = self.resolve_body(&ctx, &[], None, seed);
        serde_json::json!({
            "template": ctx.facts.template_id,
            "actor_id": ctx.facts.id,
            "seed": seed,
            "tags": ctx.tag_names,
            "excluded_by": ctx.excluded_by,
            "body_rules": rules.iter().map(|r| serde_json::json!({
                "rule": r.full_id,
                "mod": r.mod_id,
                "priority": r.priority,
                "specificity": r.specificity().as_str(),
                "picks": r.picks.iter().map(|(v, w)| serde_json::json!({"package": v, "weight": w})).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "body": decision,
        })
    }
}

fn own_id_problem(id: &str, mod_id: &str) -> Option<String> {
    match split_namespaced(id) {
        Err(e) => Some(e),
        Ok(_) if !is_own(id, mod_id) => Some(format!(
            "'{id}' must be in the mod's own namespace ('{mod_id}:<name>')"
        )),
        Ok(_) => None,
    }
}

fn overlap(a: &Condition, b: &Condition) -> Option<String> {
    match (a.anchors(), b.anchors()) {
        (None, None) => Some("every actor".to_owned()),
        (None, Some(_)) | (Some(_), None) => Some("every actor one of them targets".to_owned()),
        (Some((ta, ga)), Some((tb, gb))) => {
            if let Some(t) = ta.intersection(&tb).next() {
                Some(format!("template {t}"))
            } else {
                ga.intersection(&gb).next().map(|g| format!("tag {g}"))
            }
        }
    }
}

fn positive_wearing_tags(c: &Condition, out: &mut Vec<String>) {
    match c {
        Condition::All(cs) | Condition::Any(cs) => {
            cs.iter().for_each(|c| positive_wearing_tags(c, out))
        }
        Condition::WearingTag(t) => out.push(t.clone()),
        _ => {}
    }
}
