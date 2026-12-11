//! One tag vocabulary shared by every registry.
//!
//! Tags are namespaced strings (`<mod_id>:<tag>`). A mod's `character/tags.json` defines tags in
//! its own namespace and attaches any mod's tags to actor templates, equipment items, body
//! packages and animations. The core adds built-in `core:` tags derived from facts and
//! equipment; it defines no content vocabulary of its own.

use std::collections::{BTreeMap, HashMap};

use fablex_bridge_api::{ActorFacts, ActorHandle, EquippedItem};
use serde::{Deserialize, Serialize};

/// Path of a mod's tag file, relative to the mod folder.
pub const TAGS_FILE: &str = "character/tags.json";

/// Interned tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TagId(pub u32);

/// Tag name to [`TagId`] table, built once at boot.
#[derive(Debug, Clone, Default)]
pub struct TagInterner {
    ids: HashMap<String, TagId>,
    names: Vec<String>,
}

impl TagInterner {
    /// An empty table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the ID of `name`, adding it if needed.
    pub fn intern(&mut self, name: &str) -> TagId {
        if let Some(&id) = self.ids.get(name) {
            return id;
        }
        let id = TagId(self.names.len() as u32);
        self.names.push(name.to_owned());
        self.ids.insert(name.to_owned(), id);
        id
    }

    /// Returns the ID of `name` if it is known.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<TagId> {
        self.ids.get(name).copied()
    }

    /// Name of `id`.
    #[must_use]
    pub fn name(&self, id: TagId) -> &str {
        self.names.get(id.0 as usize).map_or("", String::as_str)
    }

    /// Number of interned tags.
    #[must_use]
    pub fn len(&self) -> usize {
        self.names.len()
    }

    /// `true` when nothing is interned.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
}

/// A small sorted set of tags.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct TagSet(Vec<TagId>);

impl TagSet {
    /// An empty set.
    #[must_use]
    pub const fn new() -> Self {
        Self(Vec::new())
    }

    /// Builds a set from any IDs (sorted and de-duplicated).
    #[must_use]
    pub fn from_ids(ids: impl IntoIterator<Item = TagId>) -> Self {
        let mut v: Vec<TagId> = ids.into_iter().collect();
        v.sort_unstable();
        v.dedup();
        Self(v)
    }

    /// Adds `id`.
    pub fn insert(&mut self, id: TagId) {
        if let Err(pos) = self.0.binary_search(&id) {
            self.0.insert(pos, id);
        }
    }

    /// Adds every tag of `other`.
    pub fn extend(&mut self, other: &Self) {
        for &id in &other.0 {
            self.insert(id);
        }
    }

    /// `true` when `id` is in the set.
    #[must_use]
    pub fn contains(&self, id: TagId) -> bool {
        self.0.binary_search(&id).is_ok()
    }

    /// The tags, sorted by ID.
    #[must_use]
    pub fn ids(&self) -> &[TagId] {
        &self.0
    }

    /// Number of tags.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// `true` when empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// One tag a mod defines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TagDefinition {
    /// Full tag name, in the defining mod's namespace.
    pub tag: String,
    /// What the tag means, for other authors.
    #[serde(default)]
    pub description: String,
}

/// Tags attached to things by ID.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TagAttachment {
    /// Tags to attach (any mod's, never `core:`).
    pub tags: Vec<String>,
    /// Actor template IDs.
    #[serde(default)]
    pub templates: Vec<String>,
    /// Equipment item IDs.
    #[serde(default)]
    pub items: Vec<String>,
    /// Body package IDs.
    #[serde(default)]
    pub packages: Vec<String>,
    /// Animation IDs (used once the animation registry exists).
    #[serde(default)]
    pub animations: Vec<String>,
}

/// A mod's `character/tags.json` (schema `schemas/character_tags.schema.json`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TagsFile {
    /// JSON Schema reference for editors.
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    /// Tags this mod defines.
    #[serde(default)]
    pub define: Vec<TagDefinition>,
    /// Tags this mod attaches.
    #[serde(default)]
    pub attach: Vec<TagAttachment>,
}

/// What kind of thing a tag is attached to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TagTarget {
    /// Actor template.
    Template,
    /// Equipment item.
    Item,
    /// Body package.
    Package,
    /// Animation.
    Animation,
}

/// Every attachment, merged across mods: target kind and ID to tags.
#[derive(Debug, Clone, Default)]
pub struct TagIndex {
    attached: BTreeMap<(TagTarget, String), TagSet>,
}

impl TagIndex {
    /// Attaches `tag` to `(kind, id)`.
    pub fn attach(&mut self, kind: TagTarget, id: &str, tag: TagId) {
        self.attached
            .entry((kind, id.to_owned()))
            .or_default()
            .insert(tag);
    }

    /// Tags attached to `(kind, id)`.
    #[must_use]
    pub fn of(&self, kind: TagTarget, id: &str) -> Option<&TagSet> {
        self.attached.get(&(kind, id.to_owned()))
    }
}

/// Lowercases a game ID and replaces anything outside `[a-z0-9_.-]` with `_`, so it fits in a
/// tag name.
#[must_use]
pub fn tag_fragment(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            let c = c.to_ascii_lowercase();
            if c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Built-in tags for an actor: `core:age.<class>`, `core:body.<type>`,
/// `core:species.<x>`, `core:faction.<x>`, `core:covers.<slot>` for each equipped slot, and
/// `core:player` for the player. Empty facts add no tag.
#[must_use]
pub fn builtin_tags(facts: &ActorFacts, equipment: &[EquippedItem]) -> Vec<String> {
    let mut out = vec![format!("core:age.{}", facts.age_class.as_str())];
    for (prefix, value) in [
        ("body", &facts.body_type),
        ("species", &facts.species),
        ("faction", &facts.faction),
    ] {
        if !value.is_empty() {
            out.push(format!("core:{prefix}.{}", tag_fragment(value)));
        }
    }
    for item in equipment {
        if !item.slot.is_empty() {
            out.push(format!("core:covers.{}", tag_fragment(&item.slot)));
        }
    }
    if facts.handle == ActorHandle::PLAYER {
        out.push("core:player".to_owned());
    }
    out.sort();
    out.dedup();
    out
}

/// Built-in tag prefixes, for checks that a referenced `core:` tag can exist.
pub const BUILTIN_PREFIXES: &[&str] = &[
    "core:age.",
    "core:body.",
    "core:species.",
    "core:faction.",
    "core:covers.",
];

/// `true` when `tag` is a built-in tag name the core can produce.
#[must_use]
pub fn is_builtin(tag: &str) -> bool {
    tag == "core:player" || BUILTIN_PREFIXES.iter().any(|p| tag.starts_with(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fablex_bridge_api::{AgeClass, PersistentActorId};

    #[test]
    fn builtins_follow_facts_and_equipment() {
        let facts = ActorFacts {
            handle: ActorHandle::new(5, 0),
            id: PersistentActorId(9),
            template_id: "guard".into(),
            body_type: "Tall".into(),
            species: "human".into(),
            faction: "".into(),
            age_class: AgeClass::Child,
            area: String::new(),
        };
        let eq = [EquippedItem {
            slot: "torso".into(),
            item_id: "coat".into(),
        }];
        assert_eq!(
            builtin_tags(&facts, &eq),
            vec![
                "core:age.child",
                "core:body.tall",
                "core:covers.torso",
                "core:species.human"
            ]
        );
    }

    #[test]
    fn tag_set_is_sorted_and_unique() {
        let mut s = TagSet::from_ids([TagId(3), TagId(1), TagId(3)]);
        s.insert(TagId(2));
        assert_eq!(s.ids(), &[TagId(1), TagId(2), TagId(3)]);
        assert!(s.contains(TagId(2)) && !s.contains(TagId(4)));
    }
}
