//! Draft 2020-12 JSON Schema validators embedded directly from `schemas/*.schema.json`.

use std::fmt;

use jsonschema::{Draft, Validator};
use serde_json::Value;

/// Raw source of `schemas/manifest.schema.json`.
pub const MANIFEST_SCHEMA_JSON: &str = include_str!("../../../schemas/manifest.schema.json");

/// Raw source of `schemas/patch.schema.json`.
pub const PATCH_SCHEMA_JSON: &str = include_str!("../../../schemas/patch.schema.json");

/// Raw source of `schemas/load_order.schema.json`.
pub const LOAD_ORDER_SCHEMA_JSON: &str = include_str!("../../../schemas/load_order.schema.json");

/// Raw source of `schemas/config_ui.schema.json`.
pub const CONFIG_UI_SCHEMA_JSON: &str = include_str!("../../../schemas/config_ui.schema.json");

/// Raw source of `schemas/mesh_info.schema.json`.
pub const MESH_INFO_SCHEMA_JSON: &str = include_str!("../../../schemas/mesh_info.schema.json");

/// Raw source of `schemas/mesh_survey.schema.json`.
pub const MESH_SURVEY_SCHEMA_JSON: &str = include_str!("../../../schemas/mesh_survey.schema.json");

/// Raw source of `schemas/mesh_sidecar.schema.json`.
pub const MESH_SIDECAR_SCHEMA_JSON: &str =
    include_str!("../../../schemas/mesh_sidecar.schema.json");

/// Raw source of `schemas/content.schema.json`.
pub const CONTENT_SCHEMA_JSON: &str = include_str!("../../../schemas/content.schema.json");

/// Raw source of `schemas/extra_bones.schema.json`.
pub const EXTRA_BONES_SCHEMA_JSON: &str = include_str!("../../../schemas/extra_bones.schema.json");
/// Raw source of `schemas/character_tags.schema.json`.
pub const CHARACTER_TAGS_SCHEMA_JSON: &str =
    include_str!("../../../schemas/character_tags.schema.json");

/// Raw source of `schemas/character_bodies.schema.json`.
pub const CHARACTER_BODIES_SCHEMA_JSON: &str =
    include_str!("../../../schemas/character_bodies.schema.json");

/// Raw source of `schemas/character_morphs.schema.json`.
pub const CHARACTER_MORPHS_SCHEMA_JSON: &str =
    include_str!("../../../schemas/character_morphs.schema.json");

/// Raw source of `schemas/character_exclusions.schema.json`.
pub const CHARACTER_EXCLUSIONS_SCHEMA_JSON: &str =
    include_str!("../../../schemas/character_exclusions.schema.json");

/// Raw source of `schemas/spatial_delta.schema.json` (draft).
pub const SPATIAL_DELTA_SCHEMA_JSON: &str =
    include_str!("../../../schemas/spatial_delta.schema.json");

/// Raw source of `schemas/quest_graph.schema.json` (draft).
pub const QUEST_GRAPH_SCHEMA_JSON: &str = include_str!("../../../schemas/quest_graph.schema.json");

/// Which locked schema contract to validate against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SchemaKind {
    /// `schemas/manifest.schema.json`
    Manifest,
    /// `schemas/patch.schema.json`
    Patch,
    /// `schemas/load_order.schema.json`
    LoadOrder,
    /// `schemas/config_ui.schema.json`
    ConfigUi,
    /// `schemas/mesh_info.schema.json` (`fablex mesh info --json` output)
    MeshInfo,
    /// `schemas/mesh_survey.schema.json` (`fablex mesh survey --json` output)
    MeshSurvey,
    /// `schemas/mesh_sidecar.schema.json` (`<mesh>.fablex.json` next to a glTF)
    MeshSidecar,
    /// `schemas/extra_bones.schema.json` (a mod's `character/extra_bones.json`)
    ExtraBones,
    /// `schemas/character_tags.schema.json` (`character/tags.json` in a mod)
    CharacterTags,
    /// `schemas/character_bodies.schema.json` (`character/bodies.json` in a mod)
    CharacterBodies,
    /// `schemas/character_morphs.schema.json` (`character/morphs.json` in a mod)
    CharacterMorphs,
    /// `schemas/character_exclusions.schema.json` (the player's character exclusion list)
    CharacterExclusions,
    /// `schemas/content.schema.json` (a mod's `content/*.json`)
    Content,
    /// `schemas/spatial_delta.schema.json` (draft `fablex.spatial-delta/1`)
    SpatialDelta,
    /// `schemas/quest_graph.schema.json` (draft `fablex.quest-graph/1`)
    QuestGraph,
}

impl SchemaKind {
    /// Returns the raw schema JSON text.
    #[must_use]
    pub const fn raw_json(self) -> &'static str {
        match self {
            Self::Manifest => MANIFEST_SCHEMA_JSON,
            Self::Patch => PATCH_SCHEMA_JSON,
            Self::LoadOrder => LOAD_ORDER_SCHEMA_JSON,
            Self::ConfigUi => CONFIG_UI_SCHEMA_JSON,
            Self::MeshInfo => MESH_INFO_SCHEMA_JSON,
            Self::MeshSurvey => MESH_SURVEY_SCHEMA_JSON,
            Self::MeshSidecar => MESH_SIDECAR_SCHEMA_JSON,
            Self::ExtraBones => EXTRA_BONES_SCHEMA_JSON,
            Self::CharacterTags => CHARACTER_TAGS_SCHEMA_JSON,
            Self::CharacterBodies => CHARACTER_BODIES_SCHEMA_JSON,
            Self::CharacterMorphs => CHARACTER_MORPHS_SCHEMA_JSON,
            Self::CharacterExclusions => CHARACTER_EXCLUSIONS_SCHEMA_JSON,
            Self::Content => CONTENT_SCHEMA_JSON,
            Self::SpatialDelta => SPATIAL_DELTA_SCHEMA_JSON,
            Self::QuestGraph => QUEST_GRAPH_SCHEMA_JSON,
        }
    }

    /// Returns the canonical repository schema filename.
    #[must_use]
    pub const fn file_name(self) -> &'static str {
        match self {
            Self::Manifest => "schemas/manifest.schema.json",
            Self::Patch => "schemas/patch.schema.json",
            Self::LoadOrder => "schemas/load_order.schema.json",
            Self::ConfigUi => "schemas/config_ui.schema.json",
            Self::MeshInfo => "schemas/mesh_info.schema.json",
            Self::MeshSurvey => "schemas/mesh_survey.schema.json",
            Self::MeshSidecar => "schemas/mesh_sidecar.schema.json",
            Self::ExtraBones => "schemas/extra_bones.schema.json",
            Self::CharacterTags => "schemas/character_tags.schema.json",
            Self::CharacterBodies => "schemas/character_bodies.schema.json",
            Self::CharacterMorphs => "schemas/character_morphs.schema.json",
            Self::CharacterExclusions => "schemas/character_exclusions.schema.json",
            Self::Content => "schemas/content.schema.json",
            Self::SpatialDelta => "schemas/spatial_delta.schema.json",
            Self::QuestGraph => "schemas/quest_graph.schema.json",
        }
    }

    /// Returns just the base filename (e.g. `manifest.schema.json`).
    #[must_use]
    pub const fn short_file_name(self) -> &'static str {
        match self {
            Self::Manifest => "manifest.schema.json",
            Self::Patch => "patch.schema.json",
            Self::LoadOrder => "load_order.schema.json",
            Self::ConfigUi => "config_ui.schema.json",
            Self::MeshInfo => "mesh_info.schema.json",
            Self::MeshSurvey => "mesh_survey.schema.json",
            Self::MeshSidecar => "mesh_sidecar.schema.json",
            Self::ExtraBones => "extra_bones.schema.json",
            Self::CharacterTags => "character_tags.schema.json",
            Self::CharacterBodies => "character_bodies.schema.json",
            Self::CharacterMorphs => "character_morphs.schema.json",
            Self::CharacterExclusions => "character_exclusions.schema.json",
            Self::Content => "content.schema.json",
            Self::SpatialDelta => "spatial_delta.schema.json",
            Self::QuestGraph => "quest_graph.schema.json",
        }
    }

    /// Mod-authoring schemas bundled into `<mod>/.fablex/schemas/` by `fablex new` and `fablex sync-sdk`.
    pub const MOD_AUTHOR_SCHEMAS: &'static [Self] = &[
        Self::Manifest,
        Self::Patch,
        Self::ConfigUi,
        Self::Content,
        Self::MeshSidecar,
        Self::ExtraBones,
        Self::CharacterTags,
        Self::CharacterBodies,
        Self::CharacterMorphs,
        Self::CharacterExclusions,
        Self::SpatialDelta,
        Self::QuestGraph,
    ];
}

/// Compiled Draft 2020-12 validator bundle for all FableExt schemas.
pub struct SchemaSuite {
    manifest: Validator,
    patch: Validator,
    load_order: Validator,
    config_ui: Validator,
    mesh_info: Validator,
    mesh_survey: Validator,
    mesh_sidecar: Validator,
    extra_bones: Validator,
    character_tags: Validator,
    character_bodies: Validator,
    character_morphs: Validator,
    character_exclusions: Validator,
    content: Validator,
    spatial_delta: Validator,
    quest_graph: Validator,
}

impl fmt::Debug for SchemaSuite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SchemaSuite").finish_non_exhaustive()
    }
}

impl SchemaSuite {
    /// Compiles all embedded Draft 2020-12 schemas with format validation enabled.
    pub fn compile() -> Result<Self, String> {
        Ok(Self {
            manifest: compile_one(SchemaKind::Manifest)?,
            patch: compile_one(SchemaKind::Patch)?,
            load_order: compile_one(SchemaKind::LoadOrder)?,
            config_ui: compile_one(SchemaKind::ConfigUi)?,
            mesh_info: compile_one(SchemaKind::MeshInfo)?,
            mesh_survey: compile_one(SchemaKind::MeshSurvey)?,
            mesh_sidecar: compile_one(SchemaKind::MeshSidecar)?,
            extra_bones: compile_one(SchemaKind::ExtraBones)?,
            character_tags: compile_one(SchemaKind::CharacterTags)?,
            character_bodies: compile_one(SchemaKind::CharacterBodies)?,
            character_morphs: compile_one(SchemaKind::CharacterMorphs)?,
            character_exclusions: compile_one(SchemaKind::CharacterExclusions)?,
            content: compile_one(SchemaKind::Content)?,
            spatial_delta: compile_one(SchemaKind::SpatialDelta)?,
            quest_graph: compile_one(SchemaKind::QuestGraph)?,
        })
    }

    /// Validates `instance` against the requested [`SchemaKind`], returning human-readable error strings.
    #[must_use]
    pub fn validate(&self, kind: SchemaKind, instance: &Value) -> Vec<String> {
        let validator = match kind {
            SchemaKind::Manifest => &self.manifest,
            SchemaKind::Patch => &self.patch,
            SchemaKind::LoadOrder => &self.load_order,
            SchemaKind::ConfigUi => &self.config_ui,
            SchemaKind::MeshInfo => &self.mesh_info,
            SchemaKind::MeshSurvey => &self.mesh_survey,
            SchemaKind::MeshSidecar => &self.mesh_sidecar,
            SchemaKind::ExtraBones => &self.extra_bones,
            SchemaKind::CharacterTags => &self.character_tags,
            SchemaKind::CharacterBodies => &self.character_bodies,
            SchemaKind::CharacterMorphs => &self.character_morphs,
            SchemaKind::CharacterExclusions => &self.character_exclusions,
            SchemaKind::Content => &self.content,
            SchemaKind::SpatialDelta => &self.spatial_delta,
            SchemaKind::QuestGraph => &self.quest_graph,
        };
        validator
            .iter_errors(instance)
            .map(|err| {
                let loc = err.instance_path().to_string();
                if loc.is_empty() {
                    err.to_string()
                } else {
                    format!("{loc}: {err}")
                }
            })
            .collect()
    }
}

fn compile_one(kind: SchemaKind) -> Result<Validator, String> {
    let schema_val: Value = serde_json::from_str(kind.raw_json())
        .map_err(|e| format!("failed to parse {}: {e}", kind.file_name()))?;
    jsonschema::options()
        .with_draft(Draft::Draft202012)
        .should_validate_formats(true)
        .build(&schema_val)
        .map_err(|e| format!("failed to compile {}: {e}", kind.file_name()))
}
