//! Per-mesh sidecar data file (`<mesh>.fablex.json`).
//!
//! glTF carries geometry, skinning, morphs and material names. Everything a game needs that glTF
//! has no place for lives in this small JSON file next to the glTF (schema:
//! `schemas/mesh_sidecar.schema.json`). Facts about a body family as a whole (its bones, UV
//! layout) live in the mod's `character/bodies.json` instead, so the compiler and the body
//! registry read them from one place.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Current sidecar schema version.
pub const SCHEMA_VERSION: u32 = 1;

/// Sidecar suffix appended to the glTF file stem.
pub const SUFFIX: &str = ".fablex.json";

/// Contents of a sidecar file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeshSidecar {
    /// Optional JSON Schema URI for editor IntelliSense.
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema_uri: Option<String>,
    /// Schema version (currently `1`).
    pub schema: u32,
    /// Path under the mod's `assets/` folder that the built `.modelbin` is written to, such as
    /// `characters/hero/body.modelbin`. Use the game's own spelling to replace a game file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// Body family this mesh is (for a body) or is made for (for an outfit).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family: Option<String>,
    /// Further body families an outfit or attachment also fits.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fits: Vec<String>,
    /// Named attachment slot (`<mod_id>:<slot>`) for skinned attachments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<String>,
    /// glTF material name to game material path.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub materials: BTreeMap<String, String>,
    /// glTF morph target (shape key) name to the morph channel (`<mod_id>:<name>`) that
    /// drives it. Targets already named like a channel need no entry.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub morphs: BTreeMap<String, String>,
    /// Target skeleton: a glTF written by `fablex mesh export --skeleton-only` on this machine.
    /// Relative to the sidecar. Never shipped in a mod.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skeleton: Option<String>,
    /// Body family reference data (JSON from the mapping run), relative to the sidecar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// Most bone influences per vertex the target allows, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_influences: Option<u8>,
}

/// Sidecar path for a glTF file: `body.glb` -> `body.fablex.json`.
#[must_use]
pub fn path_for(gltf: &Path) -> PathBuf {
    let stem = gltf
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    gltf.with_file_name(format!("{stem}{SUFFIX}"))
}

/// A loaded sidecar and the folder its relative paths resolve against.
#[derive(Debug, Clone, Default)]
pub struct LoadedSidecar {
    /// Parsed contents.
    pub data: MeshSidecar,
    /// Folder of the sidecar file.
    pub dir: PathBuf,
    /// Where it was read from, when it exists.
    pub path: Option<PathBuf>,
}

impl LoadedSidecar {
    /// Resolves a path stored in the sidecar.
    #[must_use]
    pub fn resolve(&self, rel: &str) -> PathBuf {
        self.dir.join(rel)
    }
}

/// Loads `explicit`, or the sidecar next to `gltf` when it exists, or an empty one.
///
/// # Errors
/// Returns a one-line reason when the file exists but is not a valid sidecar.
pub fn load(gltf: &Path, explicit: Option<&Path>) -> Result<LoadedSidecar, String> {
    let path = explicit.map_or_else(|| path_for(gltf), Path::to_path_buf);
    let dir = path.parent().map_or_else(PathBuf::new, Path::to_path_buf);
    if !path.is_file() {
        if explicit.is_some() {
            return Err(format!("sidecar '{}' does not exist", path.display()));
        }
        return Ok(LoadedSidecar {
            data: MeshSidecar {
                schema: SCHEMA_VERSION,
                ..MeshSidecar::default()
            },
            dir,
            path: None,
        });
    }
    let text = fs::read_to_string(&path)
        .map_err(|e| format!("failed to read '{}': {e}", path.display()))?;
    let data: MeshSidecar = serde_json::from_str(&text)
        .map_err(|e| format!("'{}' is not a valid mesh sidecar: {e}", path.display()))?;
    if data.schema != SCHEMA_VERSION {
        return Err(format!(
            "'{}' has sidecar schema {}, this fablex reads {SCHEMA_VERSION}",
            path.display(),
            data.schema
        ));
    }
    Ok(LoadedSidecar {
        data,
        dir,
        path: Some(path),
    })
}
