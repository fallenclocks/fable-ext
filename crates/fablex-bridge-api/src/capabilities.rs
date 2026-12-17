//! Capability flags: which engine-side features are live on the running game build.
//!
//! Engine-side pieces arrive one at a time after recon. Each one is a named capability, so a
//! framework can ship early and switch features on as they land (`fablex.has("bodies.assign")`
//! in Lua, `has_capability` in the C ABI). The engine bridge fills a [`CapabilitySet`] at boot;
//! the mock sets whatever a test asks for.
//!
//! Names are lowercase dotted words (`area.feature`). A name nobody knows is simply absent.

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};

/// One documented capability: its name and what it means when present.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapabilityInfo {
    /// Capability name, for example `bodies.assign`.
    pub name: &'static str,
    /// What a mod can rely on when the capability is present.
    pub meaning: &'static str,
    /// `true` when the core provides it on every build (not engine-dependent).
    pub always: bool,
}

/// Capabilities the core provides on every build, engine or not.
pub const CORE_CAPABILITIES: &[&str] = &[
    "core.interop",
    "core.leases",
    "cosave.actor",
    "cosave.pairing",
    "patch.set_if_default",
    "pipeline.v1",
    "actuator.show_toast",
    "actuator.set_world_flag",
];

/// Every documented capability name. The reference page's table is checked against this list.
pub const KNOWN_CAPABILITIES: &[CapabilityInfo] = &[
    CapabilityInfo {
        name: "core.interop",
        meaning: "Mods can publish and call versioned interfaces (`fablex.interop`).",
        always: true,
    },
    CapabilityInfo {
        name: "core.leases",
        meaning: "Mods can take exclusive leases (`fablex.leases`) and are refused with the holder named.",
        always: true,
    },
    CapabilityInfo {
        name: "cosave.actor",
        meaning: "Per-actor co-save data (`fablex.cosave.actor`) is stored and saved.",
        always: true,
    },
    CapabilityInfo {
        name: "actors.identity",
        meaning: "Actors have save-persistent IDs, so per-actor data follows the right actor.",
        always: false,
    },
    CapabilityInfo {
        name: "actors.enumerate",
        meaning: "The core can list live actors, so per-actor data of despawned actors is cleaned up at save time.",
        always: false,
    },
    CapabilityInfo {
        name: "actors.events",
        meaning: "Actor lifecycle events (spawned, model ready, unloaded) are delivered.",
        always: false,
    },
    CapabilityInfo {
        name: "bodies.assign",
        meaning: "Body assignments take effect on actors in game.",
        always: false,
    },
    CapabilityInfo {
        name: "morphs.apply",
        meaning: "Morph channel values (`fablex.morphs`) change actors' bodies in game.",
        always: false,
    },
    CapabilityInfo {
        name: "content.items",
        meaning: "New items declared in `content/*.json` are created in game and can be given to the player.",
        always: false,
    },
    CapabilityInfo {
        name: "leases.ai_pause",
        meaning: "`ai_pause` leases pause the actor's AI in game.",
        always: false,
    },
    CapabilityInfo {
        name: "leases.equipment_hide",
        meaning: "`equipment_hide` leases hide an equipment slot from drawing in game (inventory unchanged).",
        always: false,
    },
    CapabilityInfo {
        name: "patch.set_if_default",
        meaning: "Data patches support the weak override operation `set_if_default`.",
        always: true,
    },
    CapabilityInfo {
        name: "pipeline.v1",
        meaning: "Phase-ordered value pipelines (`fablex.pipeline`) are active.",
        always: true,
    },
    CapabilityInfo {
        name: "pipeline.economy.price",
        meaning: "The `economy.price` value seam is wired on this game build.",
        always: false,
    },
    CapabilityInfo {
        name: "pipeline.economy.property_income",
        meaning: "The `economy.property_income` value seam is wired on this game build.",
        always: false,
    },
    CapabilityInfo {
        name: "pipeline.economy.job_reward",
        meaning: "The `economy.job_reward` value seam is wired on this game build.",
        always: false,
    },
    CapabilityInfo {
        name: "pipeline.combat.damage",
        meaning: "The `combat.damage` value seam is wired on this game build.",
        always: false,
    },
    CapabilityInfo {
        name: "cosave.pairing",
        meaning: "Co-save files are bound by SHA-256 hash to their save file bytes.",
        always: true,
    },
    CapabilityInfo {
        name: "cosave.isolation",
        meaning: "Mod-range content is stripped before the game writes its save and restored afterwards.",
        always: false,
    },
    CapabilityInfo {
        name: "actuator.adjust_gold",
        meaning: "The `AdjustGold` actuator is wired on this build.",
        always: false,
    },
    CapabilityInfo {
        name: "actuator.spawn_item",
        meaning: "The `SpawnItem` actuator is wired on this build.",
        always: false,
    },
    CapabilityInfo {
        name: "actuator.modify_stat",
        meaning: "The `ModifyStat` actuator is wired on this build.",
        always: false,
    },
    CapabilityInfo {
        name: "actuator.set_npc_attitude",
        meaning: "The `SetNpcAttitude` actuator is wired on this build.",
        always: false,
    },
    CapabilityInfo {
        name: "actuator.show_toast",
        meaning: "The `ShowToast` actuator delivers core runtime toast notices.",
        always: true,
    },
    CapabilityInfo {
        name: "actuator.play_stock_emote",
        meaning: "The `PlayStockEmote` actuator is wired on this build.",
        always: false,
    },
    CapabilityInfo {
        name: "actuator.set_world_flag",
        meaning: "The `SetWorldFlag` actuator stores mod-owned `<mod_id>:<flag>` flags in the co-save.",
        always: true,
    },
    CapabilityInfo {
        name: "actuator.register_interact_prompt",
        meaning: "The `RegisterInteractPrompt` actuator is wired on this build.",
        always: false,
    },
];

/// Returns `true` when `name` is a well-formed capability name (`^[a-z0-9_]+(\.[a-z0-9_]+)+$`,
/// at most 64 bytes).
#[must_use]
pub fn is_valid_capability_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 64 {
        return false;
    }
    let mut parts = 0usize;
    for part in name.split('.') {
        if part.is_empty()
            || !part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            return false;
        }
        parts += 1;
    }
    parts >= 2
}

/// Set of capability names live on this game build.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CapabilitySet(BTreeSet<String>);

impl CapabilitySet {
    /// An empty set (no engine-side feature is live).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The capabilities the core provides on every build ([`CORE_CAPABILITIES`]).
    #[must_use]
    pub fn core() -> Self {
        CORE_CAPABILITIES.iter().copied().collect()
    }

    /// Adds `name`. Returns `false` if it was already present or is not a valid name.
    pub fn insert(&mut self, name: impl Into<String>) -> bool {
        let name = name.into();
        is_valid_capability_name(&name) && self.0.insert(name)
    }

    /// Removes `name`, returning `true` if it was present.
    pub fn remove(&mut self, name: &str) -> bool {
        self.0.remove(name)
    }

    /// Returns `true` when `name` is live.
    #[must_use]
    pub fn has(&self, name: &str) -> bool {
        self.0.contains(name)
    }

    /// Adds every name in `other`.
    pub fn extend_from(&mut self, other: &Self) {
        self.0.extend(other.0.iter().cloned());
    }

    /// Iterates names in sorted order.
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }

    /// Number of live capabilities.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Returns `true` when no capability is live.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Returns the names as a sorted set.
    #[must_use]
    pub fn to_set(&self) -> BTreeSet<String> {
        self.0.clone()
    }
}

impl<S: Into<String>> FromIterator<S> for CapabilitySet {
    fn from_iter<I: IntoIterator<Item = S>>(iter: I) -> Self {
        let mut set = Self::new();
        for name in iter {
            set.insert(name);
        }
        set
    }
}

impl fmt::Display for CapabilitySet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.iter().collect();
        f.write_str(&names.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_set() {
        assert!(is_valid_capability_name("bodies.assign"));
        assert!(is_valid_capability_name("a.b.c_1"));
        assert!(!is_valid_capability_name("bodies"));
        assert!(!is_valid_capability_name("Bodies.assign"));
        assert!(!is_valid_capability_name("bodies..assign"));
        assert!(!is_valid_capability_name(""));
        for info in KNOWN_CAPABILITIES {
            assert!(is_valid_capability_name(info.name), "{}", info.name);
            assert_eq!(info.always, CORE_CAPABILITIES.contains(&info.name));
        }
        let mut set = CapabilitySet::core();
        assert!(set.has("core.interop"));
        assert!(!set.has("bodies.assign"));
        assert!(set.insert("bodies.assign"));
        assert!(!set.insert("bodies.assign"));
        assert!(!set.insert("nope"));
        assert!(set.has("bodies.assign"));
        assert_eq!(
            serde_json::to_string(&set).unwrap(),
            r#"["actuator.set_world_flag","actuator.show_toast","bodies.assign","core.interop","core.leases","cosave.actor","cosave.pairing","patch.set_if_default","pipeline.v1"]"#
        );
    }
}
