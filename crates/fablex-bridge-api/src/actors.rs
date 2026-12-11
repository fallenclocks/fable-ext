//! What an actor is to a mod: a generation-checked [`ActorHandle`], read-only [`ActorFacts`],
//! lifecycle [`ActorEvent`]s, and the [`ActorWorld`] trait that serves them.
//!
//! The mock implements [`ActorWorld`] now (`MockActorWorld`, `mock` feature); `forzatech-bridge`
//! implements it once the game's actor class is mapped. Everything above the trait (tags,
//! rules, body packages, `actor explain`) is written against it and does not change when the
//! engine side lands.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::{BridgeError, BridgeResult};
use crate::types::{EntityHandle, PersistentActorId};
use crate::vpath::VPath;

/// Handle to a loaded actor, valid for one session.
///
/// `index` names a slot in the world's actor table and `generation` counts how often that slot
/// was reused. When an actor unloads, its slot's generation goes up, so an old handle fails
/// cleanly instead of pointing at whichever actor took the slot next.
///
/// Packs into one `u64` as `generation << 32 | index` ([`Self::to_raw`]). Index `0` is never
/// used. The player is always index `1`, generation `0`, so the raw value of the player handle
/// is `1`, the same as [`EntityHandle::PLAYER`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ActorHandle {
    /// Slot in the world's actor table (never `0`).
    pub index: u32,
    /// Times the slot was reused.
    pub generation: u32,
}

impl ActorHandle {
    /// The invalid handle (`0`).
    pub const INVALID: Self = Self {
        index: 0,
        generation: 0,
    };

    /// The player's handle (raw `1`).
    pub const PLAYER: Self = Self {
        index: 1,
        generation: 0,
    };

    /// Builds a handle from its parts.
    #[must_use]
    pub const fn new(index: u32, generation: u32) -> Self {
        Self { index, generation }
    }

    /// Returns `true` when the index is non-zero.
    #[must_use]
    pub const fn is_valid(self) -> bool {
        self.index != 0
    }

    /// Packs the handle as `generation << 32 | index`.
    #[must_use]
    pub const fn to_raw(self) -> u64 {
        ((self.generation as u64) << 32) | self.index as u64
    }

    /// Unpacks a handle made by [`Self::to_raw`].
    #[must_use]
    pub const fn from_raw(raw: u64) -> Self {
        Self {
            index: (raw & 0xFFFF_FFFF) as u32,
            generation: (raw >> 32) as u32,
        }
    }
}

impl fmt::Display for ActorHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_raw())
    }
}

impl From<EntityHandle> for ActorHandle {
    fn from(value: EntityHandle) -> Self {
        Self::from_raw(value.raw())
    }
}

impl From<ActorHandle> for EntityHandle {
    fn from(value: ActorHandle) -> Self {
        Self(value.to_raw())
    }
}

impl Serialize for ActorHandle {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(self.to_raw())
    }
}

impl<'de> Deserialize<'de> for ActorHandle {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        u64::deserialize(deserializer).map(Self::from_raw)
    }
}

/// An actor's age class, as the game reports it. A read-only fact: the core makes no decision
/// from it. Mods read it (and the built-in tag `core:age.<class>`) to include or exclude actors.
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum AgeClass {
    /// An adult.
    Adult,
    /// A child.
    Child,
    /// The game gives no age class for this actor, or it is not mapped yet.
    #[default]
    Unknown,
}

impl AgeClass {
    /// Lowercase name (`adult`, `child`, `unknown`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Adult => "adult",
            Self::Child => "child",
            Self::Unknown => "unknown",
        }
    }

    /// Parses a lowercase name.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "adult" => Some(Self::Adult),
            "child" => Some(Self::Child),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }
}

/// Read-only facts about one loaded actor. Text facts are game IDs; an empty string means the
/// game gives none (or it is not mapped yet).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorFacts {
    /// Session handle.
    pub handle: ActorHandle,
    /// Save-persistent identity.
    pub id: PersistentActorId,
    /// Base template (the actor's "kind": a named NPC, a guard type, the hero).
    pub template_id: String,
    /// Body type.
    #[serde(default)]
    pub body_type: String,
    /// Species.
    #[serde(default)]
    pub species: String,
    /// Faction.
    #[serde(default)]
    pub faction: String,
    /// Age class.
    #[serde(default)]
    pub age_class: AgeClass,
    /// The area the actor is in, for per-area limits such as the body variant cap. Empty means
    /// one shared area.
    #[serde(default)]
    pub area: String,
}

impl ActorFacts {
    /// Returns the fact named `name` (`template`, `body_type`, `species`, `faction`,
    /// `age_class`, `area`) as text, or `None` for an unknown name.
    #[must_use]
    pub fn fact(&self, name: &str) -> Option<&str> {
        Some(match name {
            "template" | "template_id" => &self.template_id,
            "body_type" => &self.body_type,
            "species" => &self.species,
            "faction" => &self.faction,
            "age_class" => self.age_class.as_str(),
            "area" => &self.area,
            _ => return None,
        })
    }

    /// Names [`Self::fact`] understands.
    pub const FACT_NAMES: &'static [&'static str] = &[
        "template",
        "body_type",
        "species",
        "faction",
        "age_class",
        "area",
    ];
}

/// One equipped item: the slot it occupies and its item ID.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct EquippedItem {
    /// Equipment slot name, such as `torso`. Becomes the built-in tag `core:covers.<slot>`.
    pub slot: String,
    /// Item ID.
    pub item_id: String,
}

/// Kinds of actor lifecycle events, each with its bus topic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorEventKind {
    /// The actor entered the world for the first time.
    Spawned,
    /// The actor's model was built or rebuilt. The only point where appearance may change.
    ModelReady,
    /// The actor left the loaded set. Its handle is stale from now on.
    Unloaded,
    /// The actor's equipment changed.
    EquipmentChanged,
    /// Something the core manages about the actor's look changed (for example its body).
    AppearanceChanged,
    /// The actor died.
    Died,
}

impl ActorEventKind {
    /// Every kind, in a fixed order.
    pub const ALL: [Self; 6] = [
        Self::Spawned,
        Self::ModelReady,
        Self::Unloaded,
        Self::EquipmentChanged,
        Self::AppearanceChanged,
        Self::Died,
    ];

    /// Event bus topic, such as `actor.model_ready`.
    #[must_use]
    pub const fn topic(self) -> &'static str {
        match self {
            Self::Spawned => "actor.spawned",
            Self::ModelReady => "actor.model_ready",
            Self::Unloaded => "actor.unloaded",
            Self::EquipmentChanged => "actor.equipment_changed",
            Self::AppearanceChanged => "actor.appearance_changed",
            Self::Died => "actor.died",
        }
    }

    /// Parses a topic made by [`Self::topic`].
    #[must_use]
    pub fn from_topic(topic: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.topic() == topic)
    }
}

/// Prefix shared by every actor topic. Mods cannot emit topics with this prefix.
pub const ACTOR_TOPIC_PREFIX: &str = "actor.";

/// One actor lifecycle event. Carries the identity it needs, so it stays meaningful after the
/// actor unloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorEvent {
    /// What happened.
    pub kind: ActorEventKind,
    /// Session handle at the time of the event.
    pub handle: ActorHandle,
    /// Save-persistent identity.
    pub id: PersistentActorId,
    /// Base template.
    pub template_id: String,
}

/// The actors of the running game, as mods see them.
///
/// Implemented by the mock now and by `forzatech-bridge` after recon. Every method is cheap
/// and may be called from the frame thread.
pub trait ActorWorld: Send + Sync {
    /// Facts for a loaded actor, or `None` when the handle is stale or invalid.
    fn facts(&self, handle: ActorHandle) -> Option<ActorFacts>;

    /// Handles of every loaded actor, in a stable order.
    fn loaded(&self) -> Vec<ActorHandle>;

    /// Persistent IDs of every actor that still exists in the world (loaded or not), or `None`
    /// when the world cannot enumerate them.
    fn live_actor_ids(&self) -> Option<Vec<PersistentActorId>>;

    /// Equipped items of a loaded actor, or `None` when the handle is stale.
    fn equipment(&self, handle: ActorHandle) -> Option<Vec<EquippedItem>>;

    /// Handle of the loaded actor with persistent ID `id`.
    fn handle_of(&self, id: PersistentActorId) -> Option<ActorHandle> {
        self.loaded()
            .into_iter()
            .find(|h| self.facts(*h).is_some_and(|f| f.id == id))
    }

    /// The player's handle, when the player is loaded.
    fn player(&self) -> Option<ActorHandle> {
        self.facts(ActorHandle::PLAYER).map(|f| f.handle)
    }

    /// Moves every lifecycle event raised since the last call into `out`, oldest first.
    fn drain_events(&self, out: &mut Vec<ActorEvent>);

    /// Points a loaded actor's body at `vpath` (a mounted body package mesh), or back at the
    /// game's own body with `None`. Called by the core at `actor.model_ready`, never by mods.
    ///
    /// Defaults to unsupported: the engine side lands with the `bodies.assign` capability.
    fn set_body_override(&self, handle: ActorHandle, vpath: Option<&VPath>) -> BridgeResult<()> {
        let _ = (handle, vpath);
        Err(BridgeError::GameplayUnavailable {
            feature: "bodies.assign",
            reason: "per-actor bodies need the engine side (#72)".to_owned(),
        })
    }

    /// Sets composed morph channel weights on a loaded actor: each `(channel, weight)` pair
    /// is a channel ID (`<mod_id>:<name>`) and its final, clamped value. Only changed channels
    /// are sent; a model rebuild resets the actor, and the core sends the full set again
    /// after `actor.model_ready`. Called by the core, never by mods.
    ///
    /// Defaults to unsupported: the engine side lands with the `morphs.apply` capability.
    fn set_morph_weights(
        &self,
        handle: ActorHandle,
        weights: &[(String, f32)],
    ) -> BridgeResult<()> {
        let _ = (handle, weights);
        Err(BridgeError::GameplayUnavailable {
            feature: "morphs.apply",
            reason: "runtime morph weights need the engine side (#211)".to_owned(),
        })
    }
}
