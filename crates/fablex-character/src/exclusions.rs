//! The user's exclusion list: actors, templates and tags that no registry may touch.
//!
//! One file, `FableExtMods/_user/character_exclusions.json`, checked before any rule set.
//! Every registry honors it. A settings-menu page to edit it comes later; the format is fixed
//! now.

use std::collections::BTreeSet;
use std::path::Path;

use fablex_bridge_api::{ActorFacts, PersistentActorId};
use serde::{Deserialize, Serialize};

/// Path of the exclusion list, relative to `FableExtMods/`.
pub const EXCLUSIONS_FILE: &str = "_user/character_exclusions.json";

/// The user's exclusion list.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExclusionList {
    /// JSON Schema reference for editors.
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    /// Persistent actor IDs.
    #[serde(default)]
    pub actors: BTreeSet<PersistentActorId>,
    /// Actor template IDs.
    #[serde(default)]
    pub templates: BTreeSet<String>,
    /// Tags (any actor carrying one is excluded), including built-ins such as `core:player`.
    #[serde(default)]
    pub tags: BTreeSet<String>,
}

impl ExclusionList {
    /// Reads the list from `path`. A missing file is an empty list.
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(raw) => serde_json::from_str(&raw).map_err(|e| e.to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.to_string()),
        }
    }

    /// `true` when nothing is excluded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.actors.is_empty() && self.templates.is_empty() && self.tags.is_empty()
    }

    /// Why the actor is excluded (`actor`, `template <id>` or `tag <name>`), or `None`.
    #[must_use]
    pub fn excludes<'a>(
        &self,
        facts: &ActorFacts,
        tag_names: impl IntoIterator<Item = &'a str>,
    ) -> Option<String> {
        if self.actors.contains(&facts.id) {
            return Some(format!("actor {}", facts.id));
        }
        if self.templates.contains(&facts.template_id) {
            return Some(format!("template {}", facts.template_id));
        }
        if self.tags.is_empty() {
            return None;
        }
        tag_names
            .into_iter()
            .find(|t| self.tags.contains(*t))
            .map(|t| format!("tag {t}"))
    }
}
