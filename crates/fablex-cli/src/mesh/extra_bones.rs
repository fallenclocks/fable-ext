//! Extra bones: bones a mesh is rigged to that the target skeleton does not have (#76).
//!
//! A mod declares them in `character/extra_bones.json` as `<mod_id>:<bone>` with a parent and a
//! rest transform, and the core merges every mod's declarations into the runtime skeleton. The
//! author never writes this file: `fablex mesh build --mod` plans the declarations from the glTF
//! armature and the target skeleton, renames the bones in the built mesh to their declared ids,
//! and merges the entries into the file. A skinned bone that cannot be declared is `FX-E234`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::model::{MeshModel, Transform};

/// Mod-relative path of the declarations file.
pub const FILE: &str = "character/extra_bones.json";

/// Current schema version of [`FILE`].
pub const SCHEMA_VERSION: u32 = 1;

/// Placeholder shown for the mod id when none is known (a loose glTF checked on its own).
pub const UNKNOWN_MOD: &str = "<mod_id>";

/// One declared bone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtraBone {
    /// `<mod_id>:<bone>`.
    pub id: String,
    /// Parent: a bone of the target skeleton, or another declared id.
    pub parent: String,
    /// Rest transform relative to the parent.
    pub rest: Transform,
    /// Mod-relative asset paths of the built meshes that use it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub used_by: Vec<String>,
}

/// Contents of [`FILE`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtraBonesFile {
    /// Optional JSON Schema URI for editor IntelliSense.
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema_uri: Option<String>,
    /// Schema version (currently `1`).
    pub schema: u32,
    /// Declarations, sorted by id.
    pub bones: Vec<ExtraBone>,
}

impl Default for ExtraBonesFile {
    fn default() -> Self {
        Self {
            schema_uri: None,
            schema: SCHEMA_VERSION,
            bones: Vec::new(),
        }
    }
}

/// Why an extra bone cannot be declared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// Bone name as in the armature.
    pub bone: String,
    /// `true` when a mesh has weights on it (then it is an error, otherwise a warning).
    pub skinned: bool,
    /// What is wrong.
    pub what: String,
    /// How to fix it.
    pub how: String,
}

/// What a build would declare.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Plan {
    /// New or updated declarations for this mod.
    pub declare: Vec<ExtraBone>,
    /// Armature bone name to declared id, for bones this mod declares.
    pub renames: BTreeMap<String, String>,
    /// Bones that cannot be declared.
    pub problems: Vec<Problem>,
}

/// `true` for a valid bare bone name: ASCII letters, digits, `_`, `.`, `-`, 1 to 64 chars.
#[must_use]
pub fn valid_bone_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// Plans declarations for the bones of `model` that `target` lacks.
///
/// `mod_id` is the mod that ships the mesh ([`UNKNOWN_MOD`] when unknown). `declared_elsewhere`
/// holds ids other mods already declare, which this mesh may use but not declare.
#[must_use]
pub fn plan(
    model: &MeshModel,
    target: &[String],
    mod_id: &str,
    declared_elsewhere: &BTreeSet<String>,
) -> Plan {
    let mut out = Plan::default();
    let Some(skeleton) = &model.skeleton else {
        return out;
    };
    let target_set: BTreeSet<&str> = target.iter().map(String::as_str).collect();
    let target_lower: BTreeMap<String, &str> = target
        .iter()
        .map(|t| (t.to_ascii_lowercase(), t.as_str()))
        .collect();
    let mut skinned = vec![false; skeleton.bones.len()];
    for part in &model.meshes {
        for v in part.skin.iter().flatten() {
            for inf in v.iter().filter(|i| i.weight != 0.0) {
                if let Some(s) = skinned.get_mut(usize::from(inf.bone)) {
                    *s = true;
                }
            }
        }
    }
    let own_prefix = format!("{mod_id}:");

    // Resolve the id each bone will have, in index order (parents first).
    let mut ids: Vec<Option<String>> = vec![None; skeleton.bones.len()];
    for (i, bone) in skeleton.bones.iter().enumerate() {
        let name = bone.name.as_str();
        let mut problem = |what: String, how: &str| {
            out.problems.push(Problem {
                bone: name.to_owned(),
                skinned: skinned[i],
                what,
                how: how.to_owned(),
            });
        };
        if target_set.contains(name) {
            ids[i] = Some(name.to_owned());
            continue;
        }
        if declared_elsewhere.contains(name) {
            ids[i] = Some(name.to_owned());
            continue;
        }
        if let Some(real) = target_lower.get(&name.to_ascii_lowercase()) {
            problem(
                format!("bone '{name}' differs from the skeleton's '{real}' only by letter case"),
                "Rename the bone to match the target skeleton exactly.",
            );
            continue;
        }
        let bare = match name.split_once(':') {
            Some((prefix, rest)) if format!("{prefix}:") == own_prefix => rest,
            Some((prefix, _)) => {
                problem(
                    format!("bone '{name}' belongs to mod '{prefix}', which does not declare it"),
                    "Install that mod and rebuild, or rename the bone so this mod declares it.",
                );
                continue;
            }
            None => name,
        };
        if !valid_bone_name(bare) {
            problem(
                format!("bone '{name}' has characters a bone id cannot have"),
                "Use only letters, digits, '_', '.' and '-' (up to 64) in extra bone names.",
            );
            continue;
        }
        let parent_id = match bone.parent {
            Some(p) => match ids.get(usize::from(p)).cloned().flatten() {
                Some(pid) => pid,
                None => {
                    problem(
                        format!("bone '{name}' hangs off a bone that cannot be declared"),
                        "Fix the parent bone first.",
                    );
                    continue;
                }
            },
            None => {
                problem(
                    format!("extra bone '{name}' has no parent in the character's skeleton"),
                    "Parent the bone to a bone of the target skeleton (in Edit Mode, Ctrl+P).",
                );
                continue;
            }
        };
        let id = format!("{own_prefix}{bare}");
        ids[i] = Some(id.clone());
        out.renames.insert(name.to_owned(), id.clone());
        out.declare.push(ExtraBone {
            id,
            parent: parent_id,
            rest: bone.rest,
            used_by: Vec::new(),
        });
    }
    out
}

/// Renames the bones this plan declares to their `<mod_id>:<bone>` ids.
pub fn apply_renames(model: &mut MeshModel, plan: &Plan) {
    if let Some(sk) = &mut model.skeleton {
        for b in &mut sk.bones {
            if let Some(id) = plan.renames.get(&b.name) {
                b.name.clone_from(id);
            }
        }
    }
}

/// Path of the declarations file in a mod folder.
#[must_use]
pub fn file_path(mod_dir: &Path) -> PathBuf {
    mod_dir.join(FILE)
}

/// Reads a mod's declarations (empty when the file does not exist).
///
/// # Errors
/// Returns a one-line reason when the file exists but is invalid.
pub fn load(mod_dir: &Path) -> Result<ExtraBonesFile, String> {
    let path = file_path(mod_dir);
    if !path.is_file() {
        return Ok(ExtraBonesFile::default());
    }
    let text = fs::read_to_string(&path)
        .map_err(|e| format!("failed to read '{}': {e}", path.display()))?;
    let file: ExtraBonesFile = serde_json::from_str(&text)
        .map_err(|e| format!("'{}' is not a valid extra bones file: {e}", path.display()))?;
    if file.schema != SCHEMA_VERSION {
        return Err(format!(
            "'{}' has schema {}, this fablex reads {SCHEMA_VERSION}",
            path.display(),
            file.schema
        ));
    }
    Ok(file)
}

/// Result of [`merge`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MergeReport {
    /// Ids added.
    pub added: Vec<String>,
    /// Ids whose parent or rest pose changed.
    pub changed: Vec<String>,
    /// Ids no longer used by `used_by` and used by no other mesh, so removed.
    pub removed: Vec<String>,
}

/// Merges `plan` for the mesh at `asset` (mod-relative) into `file`.
///
/// Declarations the mesh no longer uses lose it from `used_by`, and are removed when nothing
/// else uses them. Output stays sorted by id, so the file diffs cleanly.
pub fn merge(file: &mut ExtraBonesFile, plan: &Plan, asset: &str) -> MergeReport {
    let mut report = MergeReport::default();
    let wanted: BTreeSet<&str> = plan.declare.iter().map(|d| d.id.as_str()).collect();
    for existing in &mut file.bones {
        if !wanted.contains(existing.id.as_str()) {
            existing.used_by.retain(|u| u != asset);
        }
    }
    file.bones.retain(|b| {
        let keep = !b.used_by.is_empty() || wanted.contains(b.id.as_str());
        if !keep {
            report.removed.push(b.id.clone());
        }
        keep
    });
    for decl in &plan.declare {
        match file.bones.iter_mut().find(|b| b.id == decl.id) {
            Some(b) => {
                if b.parent != decl.parent || b.rest != decl.rest {
                    b.parent.clone_from(&decl.parent);
                    b.rest = decl.rest;
                    report.changed.push(decl.id.clone());
                }
                if !b.used_by.iter().any(|u| u == asset) {
                    b.used_by.push(asset.to_owned());
                    b.used_by.sort();
                }
            }
            None => {
                let mut d = decl.clone();
                d.used_by = vec![asset.to_owned()];
                file.bones.push(d);
                report.added.push(decl.id.clone());
            }
        }
    }
    file.bones.sort_by(|a, b| a.id.cmp(&b.id));
    report
}

/// Writes the declarations file, creating `character/` when needed.
///
/// # Errors
/// Returns a one-line reason on I/O failure.
pub fn save(mod_dir: &Path, file: &ExtraBonesFile) -> Result<PathBuf, String> {
    let path = file_path(mod_dir);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)
            .map_err(|e| format!("failed to create '{}': {e}", dir.display()))?;
    }
    let text = serde_json::to_string_pretty(file)
        .map_err(|e| format!("failed to serialize extra bones: {e}"))?;
    fs::write(&path, format!("{text}\n"))
        .map_err(|e| format!("failed to write '{}': {e}", path.display()))?;
    Ok(path)
}

/// Every id declared by the mods in `mods_dir` (each a folder with `manifest.json`), except
/// `skip_mod`.
#[must_use]
pub fn declared_in_mods(mods_dir: &Path, skip_mod: Option<&Path>) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Ok(entries) = fs::read_dir(mods_dir) else {
        return out;
    };
    for e in entries.flatten() {
        let p = e.path();
        if Some(p.as_path()) == skip_mod || !p.join("manifest.json").is_file() {
            continue;
        }
        if let Ok(f) = load(&p) {
            out.extend(f.bones.into_iter().map(|b| b.id));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::model::{Bone, Influence, MeshPart, Skeleton};

    fn model(bones: Vec<Bone>, skinned: &[u16]) -> MeshModel {
        MeshModel {
            meshes: vec![MeshPart {
                name: "body".into(),
                positions: vec![[0.0; 3]; skinned.len()],
                skin: Some(
                    skinned
                        .iter()
                        .map(|&b| {
                            vec![Influence {
                                bone: b,
                                weight: 1.0,
                            }]
                        })
                        .collect(),
                ),
                ..MeshPart::default()
            }],
            skeleton: Some(Skeleton { bones }),
            ..MeshModel::default()
        }
    }

    fn target() -> Vec<String> {
        vec!["root".into(), "spine".into()]
    }

    #[test]
    fn plans_extra_bone_under_target_bone() {
        let m = model(
            vec![
                Bone::new("root", None),
                Bone::new("spine", Some(0)),
                Bone::new("tail", Some(1)),
                Bone::new("tail_tip", Some(2)),
            ],
            &[0, 2, 3],
        );
        let p = plan(&m, &target(), "my_mod", &BTreeSet::new());
        assert!(p.problems.is_empty(), "{:?}", p.problems);
        let ids: Vec<_> = p
            .declare
            .iter()
            .map(|d| (d.id.as_str(), d.parent.as_str()))
            .collect();
        assert_eq!(
            ids,
            vec![("my_mod:tail", "spine"), ("my_mod:tail_tip", "my_mod:tail")]
        );
    }

    #[test]
    fn root_extra_and_case_clash_are_problems() {
        let m = model(
            vec![
                Bone::new("root", None),
                Bone::new("Spine", Some(0)),
                Bone::new("floating", None),
            ],
            &[1, 2],
        );
        let p = plan(&m, &target(), "my_mod", &BTreeSet::new());
        assert_eq!(p.problems.len(), 2);
        assert!(p.problems.iter().all(|x| x.skinned));
        assert!(p.declare.is_empty());
    }

    #[test]
    fn other_mods_bones_are_used_not_declared() {
        let m = model(
            vec![Bone::new("root", None), Bone::new("tails:tail", Some(0))],
            &[1],
        );
        let mut other = BTreeSet::new();
        assert_eq!(plan(&m, &target(), "my_mod", &other).problems.len(), 1);
        other.insert("tails:tail".to_owned());
        let p = plan(&m, &target(), "my_mod", &other);
        assert!(p.problems.is_empty() && p.declare.is_empty());
    }

    #[test]
    fn merge_tracks_users_and_removes_unused() {
        let m = model(
            vec![Bone::new("root", None), Bone::new("tail", Some(0))],
            &[1],
        );
        let p = plan(&m, &target(), "my_mod", &BTreeSet::new());
        let mut f = ExtraBonesFile::default();
        let r = merge(&mut f, &p, "a.modelbin");
        assert_eq!(r.added, vec!["my_mod:tail".to_owned()]);
        merge(&mut f, &p, "b.modelbin");
        assert_eq!(f.bones[0].used_by, vec!["a.modelbin", "b.modelbin"]);
        let empty = Plan::default();
        merge(&mut f, &empty, "a.modelbin");
        assert_eq!(f.bones.len(), 1);
        let r = merge(&mut f, &empty, "b.modelbin");
        assert_eq!(r.removed, vec!["my_mod:tail".to_owned()]);
        assert!(f.bones.is_empty());
    }
}
