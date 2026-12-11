//! The character data layer: what the core knows about actors beyond their facts, decided
//! without the game.
//!
//! - [`tags`]: one tag vocabulary (`<mod_id>:<tag>`), interned at boot, plus built-in `core:`
//!   tags derived from [`ActorFacts`] and equipment.
//! - [`condition`]: the shared condition format, compiled once to a flat program that
//!   evaluates without allocating.
//! - [`rules`]: generic rule sets with one winner order everywhere, returning a
//!   [`Decision`] with its reason and its losers.
//! - [`exclusions`]: the user's exclusion list, checked before any rule.
//! - [`bodies`]: body families, packages, `fits` declarations, the pure body resolver and the
//!   variant cap.
//! - [`data`]: loading and checking every mod's `character/*.json`, and the built
//!   [`CharacterData`] the runtime and `fablex check` share.
//! - [`morphs`]: declared morph channels, per-mod contributions, smooth transitions and the
//!   composed values sent to the engine.
//! - [`pending`]: writes to actors that are not loaded, replayed at their next
//!   `actor.model_ready`.
//!
//! Everything here is pure: no engine, no Lua, no I/O outside [`data`]'s loaders. The same
//! code runs in game, in tests and offline in `fablex check --explain-template`.
//!
//! [`ActorFacts`]: fablex_bridge_api::ActorFacts

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod bodies;
pub mod condition;
pub mod data;
pub mod exclusions;
pub mod ids;
pub mod morphs;
pub mod pending;
pub mod rules;
pub mod stable;
pub mod tags;

/// Canonical workspace crate name for `fablex-character`.
pub const CRATE_NAME: &str = "fablex-character";

pub use bodies::{
    BodiesFile, BodyFamily, BodyPackage, BodyRegistry, ExplicitBody, FitsEntry, ResolvedPackage,
    VariantPool, BODIES_FILE, BODY_SLUG, BODY_VPATH_ROOT,
};
pub use condition::{CompiledCondition, Condition, CustomConditionFn, CustomConditions, EvalCtx};
pub use data::{
    ActorContext, CharacterData, CharacterModInput, DefinedTag, MeshBoneSource, NoMeshBones,
};
pub use exclusions::{ExclusionList, EXCLUSIONS_FILE};
pub use morphs::{
    ActorMorphs, Contribution, MorphChannel, MorphChannelDef, MorphCurve, MorphRegistry,
    MorphWrite, MorphsFile, MORPHS_FILE, MORPH_SLUG,
};
pub use pending::PendingActorWrites;
pub use rules::{Decision, DecisionSource, Loser, Rule, RuleSet, RuleSpec, Specificity};
pub use tags::{TagId, TagInterner, TagSet, TagsFile, TAGS_FILE};
