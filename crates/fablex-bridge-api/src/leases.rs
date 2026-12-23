//! Actor control leases: one mod at a time drives a piece of shared state.
//!
//! A lease is an exclusive claim on a key `(kind, actor, sub-key)`. While mod A holds the
//! `actor_control` lease on an actor, mod B's request for the same key is refused, and the
//! refusal names A and the tag A gave, so B can tell the player (or its author) who has it.
//!
//! - **Kinds** are built-in neutral names ([`BUILTIN_LEASE_KINDS`]) or mod-named kinds
//!   `<mod_id>:<name>`. A mod registers its own kinds (acquiring one under its own prefix
//!   registers it too); other mods may then acquire them.
//! - **Tokens** ([`LeaseToken`]) are never reused within a session, so a stale token can never
//!   release somebody else's newer lease.
//! - **Priority** is a small scale ([`LeasePriority`]). A request with a strictly higher
//!   priority takes the lease from the holder; equal or lower is refused.
//! - **Automatic release.** The core releases a mod's leases when the mod is quarantined or
//!   unloaded (including hot reload), every lease when a save loads, an actor's leases when the
//!   actor despawns, and everything on [`LeaseService::preempt_all`] (cutscene takeover, once
//!   recon finds it). Leases are never saved.
//! - **Callbacks** fire only on involuntary release that the holder survives (preempted, save
//!   load, despawn, takeover), after the core has already removed the lease, so a callback may
//!   acquire again.
//! - **Effects.** Two built-in kinds do something while held: `ai_pause` pauses an actor's AI
//!   and `equipment_hide` hides one equipment slot from drawing. The core applies the effect on
//!   acquire and undoes it on every release path, so a crashed mod cannot leave an actor
//!   frozen. They need a [`LeaseEffects`] backend and their capability flag.
//!
//! The registry is meant for the frame (main) thread. [`LeaseService`] wraps it in a mutex so
//! native host functions can reach it, but nothing here is built for contention.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, Mutex, RwLock};

use serde::{Deserialize, Serialize};

use crate::capabilities::CapabilitySet;
use crate::mod_side::ModSide;
use crate::types::PersistentActorId;

/// Capability flag: `ai_pause` leases pause the actor's AI in game.
pub const CAPABILITY_LEASE_AI_PAUSE: &str = "leases.ai_pause";
/// Capability flag: `equipment_hide` leases hide equipment slots in game.
pub const CAPABILITY_LEASE_EQUIPMENT_HIDE: &str = "leases.equipment_hide";

/// Longest lease tag, in bytes.
pub const MAX_LEASE_TAG_BYTES: usize = 64;
/// Longest sub-key (for example an equipment slot name), in bytes.
pub const MAX_LEASE_KEY_BYTES: usize = 128;
/// Longest kind name after the `<mod_id>:` prefix, in bytes.
pub const MAX_LEASE_KIND_NAME_BYTES: usize = 64;

/// Whether a kind's key names an actor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeaseScope {
    /// The key must name an actor.
    Actor,
    /// The key must not name an actor (one lease for the whole game, such as the camera).
    World,
    /// Either (mod-named kinds).
    Any,
}

/// One built-in lease kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeaseKindInfo {
    /// Kind name, such as `actor_control`.
    pub name: &'static str,
    /// Whether the key names an actor.
    pub scope: LeaseScope,
    /// `true` when the sub-key is required (for `equipment_hide`, the slot name).
    pub needs_key: bool,
    /// Capability flag that must be live, for kinds with an in-game effect.
    pub capability: Option<&'static str>,
    /// What holding it means.
    pub meaning: &'static str,
}

/// Built-in kinds. The reference page's table is checked against this list.
pub const BUILTIN_LEASE_KINDS: &[LeaseKindInfo] = &[
    LeaseKindInfo {
        name: "actor_control",
        scope: LeaseScope::Actor,
        needs_key: false,
        capability: None,
        meaning: "This mod is driving the actor (a scene, a follower command). Coordination only: no effect by itself.",
    },
    LeaseKindInfo {
        name: "camera",
        scope: LeaseScope::World,
        needs_key: false,
        capability: None,
        meaning: "This mod controls the camera. Coordination only.",
    },
    LeaseKindInfo {
        name: "input",
        scope: LeaseScope::World,
        needs_key: false,
        capability: None,
        meaning: "This mod captures player input. Coordination only.",
    },
    LeaseKindInfo {
        name: "time_scale",
        scope: LeaseScope::World,
        needs_key: false,
        capability: None,
        meaning: "This mod sets game speed (slow motion, pause). Coordination only.",
    },
    LeaseKindInfo {
        name: "ai_pause",
        scope: LeaseScope::Actor,
        needs_key: false,
        capability: Some(CAPABILITY_LEASE_AI_PAUSE),
        meaning: "The actor's AI is paused while the lease is held.",
    },
    LeaseKindInfo {
        name: "equipment_hide",
        scope: LeaseScope::Actor,
        needs_key: true,
        capability: Some(CAPABILITY_LEASE_EQUIPMENT_HIDE),
        meaning: "The equipment slot named by the key is not drawn while the lease is held. Inventory and stats do not change.",
    },
];

/// Looks up a built-in kind.
#[must_use]
pub fn builtin_lease_kind(name: &str) -> Option<&'static LeaseKindInfo> {
    BUILTIN_LEASE_KINDS.iter().find(|k| k.name == name)
}

/// Lease priority. Higher takes a lease from lower; equal is refused.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum LeasePriority {
    /// Ambient behaviour that should give way to anything deliberate.
    Low = 0,
    /// The default.
    #[default]
    Normal = 1,
    /// Something the player started and expects to finish (a scene, a menu action).
    High = 2,
}

impl LeasePriority {
    /// Parses `low`, `normal` or `high`.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "low" => Some(Self::Low),
            "normal" => Some(Self::Normal),
            "high" => Some(Self::High),
            _ => None,
        }
    }

    /// From the C ABI value (`0` low, `1` normal, `2` high).
    #[must_use]
    pub const fn from_u32(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::Low),
            1 => Some(Self::Normal),
            2 => Some(Self::High),
            _ => None,
        }
    }

    /// `low`, `normal` or `high`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Normal => "normal",
            Self::High => "high",
        }
    }
}

/// Why something hides equipment. Recorded so `actor explain` and other mods can tell a
/// cosmetic toggle from a gameplay rule or a scene.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HideIntent {
    /// A look the player chose (hide the helmet).
    Cosmetic,
    /// A rule of the mod's gameplay (a disguise system).
    Gameplay,
    /// A scene or animation needs it out of the way.
    Scene,
}

impl HideIntent {
    /// Parses `cosmetic`, `gameplay` or `scene`.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "cosmetic" => Some(Self::Cosmetic),
            "gameplay" => Some(Self::Gameplay),
            "scene" => Some(Self::Scene),
            _ => None,
        }
    }

    /// `cosmetic`, `gameplay` or `scene`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cosmetic => "cosmetic",
            Self::Gameplay => "gameplay",
            Self::Scene => "scene",
        }
    }
}

/// Opaque lease token. Never `0`, never reused in a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LeaseToken(pub u64);

impl fmt::Display for LeaseToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// What a lease is on.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct LeaseKey {
    /// Kind name: built-in (`actor_control`) or `<mod_id>:<name>`.
    pub kind: String,
    /// The actor, or `None` for a world-wide lease.
    pub actor: Option<PersistentActorId>,
    /// Optional named sub-key (for `equipment_hide`, the slot).
    pub key: Option<String>,
}

impl LeaseKey {
    /// Builds a key.
    #[must_use]
    pub fn new(
        kind: impl Into<String>,
        actor: Option<PersistentActorId>,
        key: Option<impl Into<String>>,
    ) -> Self {
        Self {
            kind: kind.into(),
            actor,
            key: key.map(Into::into),
        }
    }
}

impl fmt::Display for LeaseKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.kind)?;
        if let Some(a) = self.actor {
            write!(f, " on actor {a}")?;
        }
        if let Some(k) = &self.key {
            write!(f, " [{k}]")?;
        }
        Ok(())
    }
}

/// A held lease, as others see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseInfo {
    /// Token.
    pub token: LeaseToken,
    /// What it is on.
    #[serde(flatten)]
    pub key: LeaseKey,
    /// Holder's mod ID.
    pub holder: String,
    /// Holder's free-text tag (what it is doing), possibly empty.
    pub tag: String,
    /// Priority it was taken with.
    pub priority: LeasePriority,
    /// Hide intent, for `equipment_hide`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub intent: Option<HideIntent>,
}

/// Why a lease ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum LeaseReleaseReason {
    /// The holder released it.
    Released,
    /// A higher-priority request took it.
    Preempted {
        /// The mod that took it.
        by: String,
        /// That mod's tag.
        by_tag: String,
    },
    /// The holder was quarantined.
    Quarantine,
    /// The holder was unloaded or hot-reloaded.
    Unload,
    /// A save was loaded.
    SaveLoad,
    /// The actor despawned.
    Despawn,
    /// The core took everything back (for example a cutscene started).
    Takeover {
        /// What took over, such as `cutscene`.
        detail: String,
    },
}

impl LeaseReleaseReason {
    /// Short name: `released`, `preempted`, `quarantine`, `unload`, `save_load`, `despawn`,
    /// `takeover`.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Released => "released",
            Self::Preempted { .. } => "preempted",
            Self::Quarantine => "quarantine",
            Self::Unload => "unload",
            Self::SaveLoad => "save_load",
            Self::Despawn => "despawn",
            Self::Takeover { .. } => "takeover",
        }
    }

    /// `true` when the holder's release callback runs: involuntary releases the holder
    /// survives. Not for its own release, quarantine or unload.
    #[must_use]
    pub const fn notifies_holder(&self) -> bool {
        matches!(
            self,
            Self::Preempted { .. } | Self::SaveLoad | Self::Despawn | Self::Takeover { .. }
        )
    }
}

/// A lease that has ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseReleased {
    /// The lease as it was.
    #[serde(flatten)]
    pub lease: LeaseInfo,
    /// Why it ended.
    #[serde(flatten)]
    pub reason: LeaseReleaseReason,
}

/// Runs exactly once when a lease ends, however it ends, after the core removed it. A
/// frontend checks [`LeaseReleaseReason::notifies_holder`] to decide whether to call the
/// mod, and frees its own bookkeeping either way.
pub type LeaseCallback = Box<dyn FnOnce(&LeaseReleased) + Send>;

/// A request for a lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseRequest {
    /// Requesting mod.
    pub mod_id: String,
    /// Part of the mod that asks; its cleanup ends the lease ([`LeaseService::release_side`]).
    pub side: ModSide,
    /// What to lease.
    pub key: LeaseKey,
    /// Priority.
    pub priority: LeasePriority,
    /// Free-text tag shown in refusals and `actor explain` (at most 64 bytes).
    pub tag: String,
    /// Required for `equipment_hide`, refused for every other kind.
    pub intent: Option<HideIntent>,
}

impl LeaseRequest {
    /// A normal-priority request with no tag, from the mod's Lua side.
    #[must_use]
    pub fn new(mod_id: impl Into<String>, key: LeaseKey) -> Self {
        Self {
            mod_id: mod_id.into(),
            side: ModSide::Lua,
            key,
            priority: LeasePriority::Normal,
            tag: String::new(),
            intent: None,
        }
    }

    /// Sets the part of the mod that asks.
    #[must_use]
    pub fn side(mut self, side: ModSide) -> Self {
        self.side = side;
        self
    }

    /// Sets the priority.
    #[must_use]
    pub fn priority(mut self, p: LeasePriority) -> Self {
        self.priority = p;
        self
    }

    /// Sets the tag.
    #[must_use]
    pub fn tag(mut self, tag: impl Into<String>) -> Self {
        self.tag = tag.into();
        self
    }

    /// Sets the hide intent.
    #[must_use]
    pub fn intent(mut self, intent: HideIntent) -> Self {
        self.intent = Some(intent);
        self
    }
}

/// Lease failures.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LeaseError {
    /// Somebody else holds it at equal or higher priority.
    #[error("{key} is held by '{}'{}", .holder.holder, tag_suffix(&.holder.tag))]
    Refused {
        /// The key asked for.
        key: LeaseKey,
        /// The current holder.
        holder: Box<LeaseInfo>,
    },
    /// Malformed request (bad kind name, actor where none belongs, oversize tag...).
    #[error("invalid lease request: {0}")]
    Invalid(String),
    /// Mod-named kind nobody registered.
    #[error(
        "unknown lease kind '{0}' (built-in kinds, or '<mod_id>:<name>' registered by that mod)"
    )]
    UnknownKind(String),
    /// The kind belongs to another mod and only it may register it.
    #[error("lease kind '{kind}' belongs to mod '{owner}'")]
    NotYourKind {
        /// The kind.
        kind: String,
        /// Its owner.
        owner: String,
    },
    /// The kind's in-game effect is not available on this game build.
    #[error("lease kind '{kind}' needs capability '{capability}', which this game build does not have yet")]
    Unsupported {
        /// The kind.
        kind: String,
        /// The missing capability.
        capability: &'static str,
    },
    /// The engine failed to apply the effect.
    #[error("lease effect failed: {0}")]
    EffectFailed(String),
    /// Token unknown or already released.
    #[error("lease {0} is not held (released already, or never existed)")]
    NotHeld(LeaseToken),
    /// Token belongs to another mod.
    #[error("lease {token} belongs to mod '{holder}'")]
    NotOwner {
        /// Token.
        token: LeaseToken,
        /// Its holder.
        holder: String,
    },
}

fn tag_suffix(tag: &str) -> String {
    if tag.is_empty() {
        String::new()
    } else {
        format!(" ({tag})")
    }
}

/// Applies the in-game effects of effect kinds. Implemented by the engine bridge once the
/// seams are mapped, and by `MockLeaseEffects` (feature `mock`) now.
///
/// Called with the lease registry locked: implementations must not call back into leases.
pub trait LeaseEffects: Send + Sync {
    /// Pauses (`true`) or resumes (`false`) the actor's AI and the world's reactions to it.
    ///
    /// # Errors
    /// A message when the engine cannot do it right now.
    fn set_ai_paused(&self, actor: PersistentActorId, paused: bool) -> Result<(), String>;

    /// Hides (`true`) or shows again (`false`) what is drawn in equipment slot `slot`. Never
    /// changes the inventory or stats.
    ///
    /// # Errors
    /// A message when the engine cannot do it right now.
    fn set_equipment_hidden(
        &self,
        actor: PersistentActorId,
        slot: &str,
        intent: HideIntent,
        hidden: bool,
    ) -> Result<(), String>;
}

struct Held {
    info: LeaseInfo,
    side: ModSide,
    callback: Option<LeaseCallback>,
}

/// The plain lease map. Use [`LeaseService`] unless you are testing the rules.
#[derive(Default)]
pub struct LeaseRegistry {
    held: BTreeMap<LeaseKey, Held>,
    by_token: BTreeMap<LeaseToken, LeaseKey>,
    /// Mod-named kinds: full name -> owner.
    kinds: BTreeMap<String, String>,
    next_token: u64,
    /// Bumped on every acquire and release.
    generation: u64,
}

impl fmt::Debug for LeaseRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LeaseRegistry")
            .field("held", &self.held.len())
            .field("kinds", &self.kinds)
            .finish_non_exhaustive()
    }
}

/// An ended lease and its callback, still to be run.
pub type PendingRelease = (LeaseReleased, Option<LeaseCallback>);

/// A granted lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseGrant {
    /// The new token.
    pub token: LeaseToken,
    /// The lease taken from a lower-priority holder, if any.
    pub preempted: Option<LeaseReleased>,
}

fn valid_kind_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_LEASE_KIND_NAME_BYTES
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'.')
}

/// Splits `<mod_id>:<name>`, validating both halves.
fn split_mod_kind(kind: &str) -> Result<(&str, &str), LeaseError> {
    let Some((owner, name)) = kind.split_once(':') else {
        return Err(LeaseError::UnknownKind(kind.to_owned()));
    };
    if fablex_sdk::validate_mod_id(owner).is_err() || !valid_kind_name(name) {
        return Err(LeaseError::Invalid(format!(
            "kind '{kind}' must be '<mod_id>:<name>' with a lowercase name of letters, digits, '_' and '.'"
        )));
    }
    Ok((owner, name))
}

fn check_text(what: &str, s: &str, max: usize) -> Result<(), LeaseError> {
    if s.len() > max {
        return Err(LeaseError::Invalid(format!(
            "{what} is {} bytes; at most {max}",
            s.len()
        )));
    }
    if s.chars().any(char::is_control) {
        return Err(LeaseError::Invalid(format!(
            "{what} must not contain control characters"
        )));
    }
    Ok(())
}

impl LeaseRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers kind `<mod_id>:<name>` for `mod_id`. `name` may be given with or without the
    /// prefix. Registering again is fine. Returns the full name.
    ///
    /// # Errors
    /// [`LeaseError::Invalid`] for a bad name, [`LeaseError::NotYourKind`] for another
    /// mod's prefix.
    pub fn register_kind(&mut self, mod_id: &str, name: &str) -> Result<String, LeaseError> {
        let full = if name.contains(':') {
            name.to_owned()
        } else {
            format!("{mod_id}:{name}")
        };
        let owner = split_mod_kind(&full)?.0.to_owned();
        if owner != mod_id {
            return Err(LeaseError::NotYourKind { kind: full, owner });
        }
        self.kinds.insert(full.clone(), mod_id.to_owned());
        Ok(full)
    }

    /// `true` for a built-in kind or a registered mod kind.
    #[must_use]
    pub fn kind_exists(&self, kind: &str) -> bool {
        builtin_lease_kind(kind).is_some() || self.kinds.contains_key(kind)
    }

    /// Registered mod-named kinds and their owners.
    #[must_use]
    pub fn mod_kinds(&self) -> Vec<(String, String)> {
        self.kinds
            .iter()
            .map(|(k, o)| (k.clone(), o.clone()))
            .collect()
    }

    /// Checks a request against the kind's rules. Registers a mod kind under the requester's
    /// own prefix on first use. Returns the built-in kind, if any.
    fn validate(
        &mut self,
        req: &LeaseRequest,
    ) -> Result<Option<&'static LeaseKindInfo>, LeaseError> {
        fablex_sdk::validate_mod_id(&req.mod_id).map_err(|e| LeaseError::Invalid(e.to_string()))?;
        check_text("tag", &req.tag, MAX_LEASE_TAG_BYTES)?;
        if let Some(k) = &req.key.key {
            if k.is_empty() {
                return Err(LeaseError::Invalid("sub-key must not be empty".to_owned()));
            }
            check_text("sub-key", k, MAX_LEASE_KEY_BYTES)?;
        }
        if req.key.actor == Some(PersistentActorId::INVALID) {
            return Err(LeaseError::Invalid(
                "actor ID 0 means no actor; leave the actor out for a world-wide lease".to_owned(),
            ));
        }
        let builtin = builtin_lease_kind(&req.key.kind);
        let scope = match builtin {
            Some(info) => {
                if info.needs_key && req.key.key.is_none() {
                    return Err(LeaseError::Invalid(format!(
                        "kind '{}' needs a key (the slot name)",
                        info.name
                    )));
                }
                info.scope
            }
            None => {
                if !self.kinds.contains_key(&req.key.kind) {
                    let (owner, _) = split_mod_kind(&req.key.kind)?;
                    if owner != req.mod_id {
                        return Err(LeaseError::UnknownKind(req.key.kind.clone()));
                    }
                    self.kinds.insert(req.key.kind.clone(), owner.to_owned());
                }
                LeaseScope::Any
            }
        };
        match (scope, req.key.actor) {
            (LeaseScope::Actor, None) => {
                return Err(LeaseError::Invalid(format!(
                    "kind '{}' needs an actor",
                    req.key.kind
                )))
            }
            (LeaseScope::World, Some(_)) => {
                return Err(LeaseError::Invalid(format!(
                    "kind '{}' is world-wide; leave the actor out",
                    req.key.kind
                )))
            }
            _ => {}
        }
        let is_hide = builtin.is_some_and(|b| b.name == "equipment_hide");
        match (is_hide, req.intent) {
            (true, None) => Err(LeaseError::Invalid(
                "equipment_hide needs an intent: cosmetic, gameplay or scene".to_owned(),
            )),
            (false, Some(_)) => Err(LeaseError::Invalid(format!(
                "intent only applies to equipment_hide, not '{}'",
                req.key.kind
            ))),
            _ => Ok(builtin),
        }
    }

    /// Who holds `key`, if anyone.
    #[must_use]
    pub fn check(&self, key: &LeaseKey) -> Option<LeaseInfo> {
        self.held.get(key).map(|h| h.info.clone())
    }

    /// The lease behind `token`, if still held.
    #[must_use]
    pub fn get(&self, token: LeaseToken) -> Option<LeaseInfo> {
        self.check(self.by_token.get(&token)?)
    }

    /// Every held lease, ordered by key.
    #[must_use]
    pub fn all(&self) -> Vec<LeaseInfo> {
        self.held.values().map(|h| h.info.clone()).collect()
    }

    /// Leases on `actor`.
    #[must_use]
    pub fn for_actor(&self, actor: PersistentActorId) -> Vec<LeaseInfo> {
        self.held
            .values()
            .filter(|h| h.info.key.actor == Some(actor))
            .map(|h| h.info.clone())
            .collect()
    }

    fn take(&mut self, key: &LeaseKey, reason: LeaseReleaseReason) -> Option<PendingRelease> {
        let held = self.held.remove(key)?;
        self.generation += 1;
        self.by_token.remove(&held.info.token);
        Some((
            LeaseReleased {
                lease: held.info,
                reason,
            },
            held.callback,
        ))
    }

    fn take_where(
        &mut self,
        mut pred: impl FnMut(&Held) -> bool,
        reason: &LeaseReleaseReason,
    ) -> Vec<PendingRelease> {
        let keys: Vec<LeaseKey> = self
            .held
            .values()
            .filter(|h| pred(h))
            .map(|h| h.info.key.clone())
            .collect();
        keys.iter()
            .filter_map(|k| self.take(k, reason.clone()))
            .collect()
    }
}

/// Thread-safe lease service: the registry plus capability gating, effects and callbacks.
///
/// Every method that ends leases runs their callbacks after unlocking, in key order.
pub struct LeaseService {
    reg: Mutex<LeaseRegistry>,
    effects: RwLock<Option<Arc<dyn LeaseEffects>>>,
    capabilities: RwLock<CapabilitySet>,
}

impl fmt::Debug for LeaseService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LeaseService")
            .field("held", &self.lock().held.len())
            .field("has_effects", &self.effects().is_some())
            .finish_non_exhaustive()
    }
}

impl Default for LeaseService {
    fn default() -> Self {
        Self::new()
    }
}

impl LeaseService {
    /// An empty service with no effects backend.
    #[must_use]
    pub fn new() -> Self {
        Self {
            reg: Mutex::new(LeaseRegistry::new()),
            effects: RwLock::new(None),
            capabilities: RwLock::new(CapabilitySet::new()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, LeaseRegistry> {
        self.reg.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn effects(&self) -> Option<Arc<dyn LeaseEffects>> {
        self.effects
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Installs (or removes) the backend that applies `ai_pause` / `equipment_hide`.
    pub fn set_effects(&self, effects: Option<Arc<dyn LeaseEffects>>) {
        *self.effects.write().unwrap_or_else(|e| e.into_inner()) = effects;
    }

    /// Sets the capability flags live on this build (effect kinds check theirs).
    pub fn set_capabilities(&self, caps: &CapabilitySet) {
        *self.capabilities.write().unwrap_or_else(|e| e.into_inner()) = caps.clone();
    }

    /// `true` when a lease of `kind` can be acquired. For an effect kind that needs its live
    /// capability and an installed backend. `false` for a kind nobody has registered.
    #[must_use]
    pub fn kind_available(&self, kind: &str) -> bool {
        match builtin_lease_kind(kind).and_then(|k| k.capability) {
            None => self.lock().kind_exists(kind),
            Some(cap) => {
                self.effects().is_some()
                    && self
                        .capabilities
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .has(cap)
            }
        }
    }

    /// See [`LeaseRegistry::register_kind`].
    ///
    /// # Errors
    /// As [`LeaseRegistry::register_kind`].
    pub fn register_kind(&self, mod_id: &str, name: &str) -> Result<String, LeaseError> {
        self.lock().register_kind(mod_id, name)
    }

    /// Takes a lease. `callback` runs once when it ends (see [`LeaseCallback`]); on error it
    /// is dropped without running.
    ///
    /// # Errors
    /// [`LeaseError::Refused`] names the holder. Others for bad requests or a missing effect.
    pub fn acquire(
        &self,
        req: LeaseRequest,
        callback: Option<LeaseCallback>,
    ) -> Result<LeaseGrant, LeaseError> {
        let mut preempted_pending = None;
        let grant = {
            let mut reg = self.lock();
            let builtin = reg.validate(&req)?;
            if let Some(cap) = builtin.and_then(|b| b.capability) {
                if !self.kind_available(&req.key.kind) {
                    return Err(LeaseError::Unsupported {
                        kind: req.key.kind.clone(),
                        capability: cap,
                    });
                }
            }
            if let Some(cur) = reg.held.get(&req.key) {
                if req.priority <= cur.info.priority || cur.info.holder == req.mod_id {
                    return Err(LeaseError::Refused {
                        key: req.key.clone(),
                        holder: Box::new(cur.info.clone()),
                    });
                }
            }
            // Apply the new effect before taking anything away, so a failure changes nothing.
            // A preempted lease of the same key keeps the effect on: no flicker.
            let had_effect = reg.held.contains_key(&req.key);
            self.apply_effect(&req.key, req.intent, true)?;
            if had_effect {
                preempted_pending = reg.take(
                    &req.key,
                    LeaseReleaseReason::Preempted {
                        by: req.mod_id.clone(),
                        by_tag: req.tag.clone(),
                    },
                );
            }
            reg.next_token += 1;
            let token = LeaseToken(reg.next_token);
            let info = LeaseInfo {
                token,
                key: req.key.clone(),
                holder: req.mod_id,
                tag: req.tag,
                priority: req.priority,
                intent: req.intent,
            };
            reg.generation += 1;
            reg.by_token.insert(token, req.key.clone());
            reg.held.insert(
                req.key,
                Held {
                    info,
                    side: req.side,
                    callback,
                },
            );
            LeaseGrant {
                token,
                preempted: preempted_pending.as_ref().map(|(ev, _)| ev.clone()),
            }
        };
        if let Some(p) = preempted_pending {
            Self::run_callbacks(vec![p]);
        }
        Ok(grant)
    }

    /// Releases `token` on behalf of `mod_id`.
    ///
    /// # Errors
    /// [`LeaseError::NotHeld`] for a stale token, [`LeaseError::NotOwner`] for another mod's.
    pub fn release(&self, mod_id: &str, token: LeaseToken) -> Result<LeaseInfo, LeaseError> {
        let pending = {
            let mut reg = self.lock();
            let key = reg
                .by_token
                .get(&token)
                .cloned()
                .ok_or(LeaseError::NotHeld(token))?;
            let holder = &reg.held[&key].info.holder;
            if holder != mod_id {
                return Err(LeaseError::NotOwner {
                    token,
                    holder: holder.clone(),
                });
            }
            let p = reg
                .take(&key, LeaseReleaseReason::Released)
                .ok_or(LeaseError::NotHeld(token))?;
            self.revert_effect(&p.0);
            p
        };
        let info = pending.0.lease.clone();
        Self::run_callbacks(vec![pending]);
        Ok(info)
    }

    /// Who holds `key`, if anyone.
    #[must_use]
    pub fn check(&self, key: &LeaseKey) -> Option<LeaseInfo> {
        self.lock().check(key)
    }

    /// The lease behind `token`, if still held.
    #[must_use]
    pub fn get(&self, token: LeaseToken) -> Option<LeaseInfo> {
        self.lock().get(token)
    }

    /// Every held lease.
    #[must_use]
    pub fn all(&self) -> Vec<LeaseInfo> {
        self.lock().all()
    }

    /// Changes with every acquire and release, so a poller can tell when to log again.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.lock().generation
    }

    /// One line per held lease (`holder kind actor [key] (tag)`), at most `max_bytes` in
    /// total, for crash bundles and logs. Returns the lines and how many were left out.
    #[must_use]
    pub fn summary(&self, max_bytes: usize) -> (Vec<String>, usize) {
        let all = self.all();
        let mut out = Vec::new();
        let mut used = 0usize;
        for (i, l) in all.iter().enumerate() {
            let line = format!("{} {}{}", l.holder, l.key, tag_suffix(&l.tag));
            if used + line.len() + 4 > max_bytes {
                return (out, all.len() - i);
            }
            used += line.len() + 4;
            out.push(line);
        }
        (out, 0)
    }

    /// Leases on `actor` (for `actor explain`).
    #[must_use]
    pub fn for_actor(&self, actor: PersistentActorId) -> Vec<LeaseInfo> {
        self.lock().for_actor(actor)
    }

    /// Ends every lease `mod_id` holds, whichever part of the mod took it.
    pub fn release_mod(&self, mod_id: &str, reason: LeaseReleaseReason) -> Vec<LeaseReleased> {
        self.release_where(|h| h.info.holder == mod_id, &reason)
    }

    /// Ends the leases that one part of `mod_id` took (its quarantine, unload or hot reload).
    pub fn release_side(
        &self,
        mod_id: &str,
        side: ModSide,
        reason: LeaseReleaseReason,
    ) -> Vec<LeaseReleased> {
        self.release_where(|h| h.side == side && h.info.holder == mod_id, &reason)
    }

    /// Ends every lease on `actor` (despawn).
    pub fn release_actor(&self, actor: PersistentActorId) -> Vec<LeaseReleased> {
        self.release_where(
            |h| h.info.key.actor == Some(actor),
            &LeaseReleaseReason::Despawn,
        )
    }

    /// Ends every lease (a save loaded).
    pub fn release_all(&self, reason: LeaseReleaseReason) -> Vec<LeaseReleased> {
        self.release_where(|_| true, &reason)
    }

    /// The core takes everything back, for example when a cutscene starts. Holders are told
    /// with reason `takeover` and `detail`.
    pub fn preempt_all(&self, detail: &str) -> Vec<LeaseReleased> {
        self.release_all(LeaseReleaseReason::Takeover {
            detail: detail.to_owned(),
        })
    }

    fn release_where(
        &self,
        pred: impl FnMut(&Held) -> bool,
        reason: &LeaseReleaseReason,
    ) -> Vec<LeaseReleased> {
        let pending = {
            let mut reg = self.lock();
            let p = reg.take_where(pred, reason);
            for (ev, _) in &p {
                self.revert_effect(ev);
            }
            p
        };
        let out = pending.iter().map(|(ev, _)| ev.clone()).collect();
        Self::run_callbacks(pending);
        out
    }

    fn apply_effect(
        &self,
        key: &LeaseKey,
        intent: Option<HideIntent>,
        on: bool,
    ) -> Result<(), LeaseError> {
        let Some(actor) = key.actor else {
            return Ok(());
        };
        let result = match key.kind.as_str() {
            "ai_pause" => self.effects().map(|e| e.set_ai_paused(actor, on)),
            "equipment_hide" => self.effects().map(|e| {
                e.set_equipment_hidden(
                    actor,
                    key.key.as_deref().unwrap_or_default(),
                    intent.unwrap_or(HideIntent::Cosmetic),
                    on,
                )
            }),
            _ => None,
        };
        match result {
            Some(Err(msg)) => Err(LeaseError::EffectFailed(msg)),
            _ => Ok(()),
        }
    }

    fn revert_effect(&self, ev: &LeaseReleased) {
        if let Err(e) = self.apply_effect(&ev.lease.key, ev.lease.intent, false) {
            // Nothing to give back to: the lease is gone either way. The engine side logs it.
            let _ = e;
        }
    }

    fn run_callbacks(pending: Vec<PendingRelease>) {
        for (ev, cb) in pending {
            if let Some(cb) = cb {
                cb(&ev);
            }
        }
    }
}

/// Mods holding at least one lease, sorted (for diagnostics).
#[must_use]
pub fn holders(leases: &[LeaseInfo]) -> BTreeSet<String> {
    leases.iter().map(|l| l.holder.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const A: PersistentActorId = PersistentActorId(7);

    fn control(mod_id: &str) -> LeaseRequest {
        LeaseRequest::new(
            mod_id,
            LeaseKey::new("actor_control", Some(A), None::<String>),
        )
    }

    #[test]
    fn second_mod_is_refused_with_the_holder_named() {
        let s = LeaseService::new();
        let g = s.acquire(control("alpha").tag("dance"), None).unwrap();
        assert_eq!(g.token, LeaseToken(1));
        let err = s.acquire(control("beta"), None).unwrap_err();
        match &err {
            LeaseError::Refused { holder, .. } => {
                assert_eq!(holder.holder, "alpha");
                assert_eq!(holder.tag, "dance");
            }
            other => panic!("{other:?}"),
        }
        assert!(err.to_string().contains("held by 'alpha' (dance)"));
        // The holder asking again is refused too (one lease per key).
        assert!(matches!(
            s.acquire(control("alpha"), None),
            Err(LeaseError::Refused { .. })
        ));
    }

    #[test]
    fn tokens_are_never_reused_and_stale_tokens_do_nothing() {
        let s = LeaseService::new();
        let t1 = s.acquire(control("alpha"), None).unwrap().token;
        s.release("alpha", t1).unwrap();
        let t2 = s.acquire(control("alpha"), None).unwrap().token;
        assert_ne!(t1, t2);
        assert_eq!(s.release("alpha", t1), Err(LeaseError::NotHeld(t1)));
        assert!(s.get(t2).is_some());
        assert!(matches!(
            s.release("beta", t2),
            Err(LeaseError::NotOwner { .. })
        ));
    }

    #[test]
    fn higher_priority_preempts_and_tells_the_holder() {
        let s = LeaseService::new();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen2 = Arc::clone(&seen);
        s.acquire(
            control("alpha"),
            Some(Box::new(move |ev| {
                seen2.lock().unwrap().push(ev.reason.clone());
            })),
        )
        .unwrap();
        let err = s.acquire(control("beta"), None).unwrap_err();
        assert!(matches!(err, LeaseError::Refused { .. }));
        let g = s
            .acquire(
                control("beta").priority(LeasePriority::High).tag("scene"),
                None,
            )
            .unwrap();
        assert_eq!(g.preempted.unwrap().lease.holder, "alpha");
        assert_eq!(
            *seen.lock().unwrap(),
            vec![LeaseReleaseReason::Preempted {
                by: "beta".into(),
                by_tag: "scene".into()
            }]
        );
        assert_eq!(
            s.check(&control("x").key).unwrap().holder,
            "beta".to_owned()
        );
    }

    #[test]
    fn callback_runs_once_on_every_path_and_may_reacquire() {
        let s = Arc::new(LeaseService::new());
        let count = Arc::new(AtomicUsize::new(0));
        let c = Arc::clone(&count);
        let s2 = Arc::clone(&s);
        s.acquire(
            control("alpha"),
            Some(Box::new(move |ev| {
                c.fetch_add(1, Ordering::SeqCst);
                assert!(ev.reason.notifies_holder());
                // Re-entering the service from a callback must not deadlock.
                s2.acquire(control("alpha").tag("again"), None).unwrap();
            })),
        )
        .unwrap();
        s.release_all(LeaseReleaseReason::SaveLoad);
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(s.check(&control("x").key).unwrap().tag, "again");
    }

    #[test]
    fn release_paths() {
        let s = LeaseService::new();
        s.acquire(control("alpha"), None).unwrap();
        s.acquire(
            LeaseRequest::new("alpha", LeaseKey::new("camera", None, None::<String>)),
            None,
        )
        .unwrap();
        s.acquire(
            LeaseRequest::new(
                "beta",
                LeaseKey::new("actor_control", Some(PersistentActorId(9)), None::<String>),
            ),
            None,
        )
        .unwrap();
        assert_eq!(s.release_actor(PersistentActorId(9)).len(), 1);
        let gone = s.release_mod("alpha", LeaseReleaseReason::Quarantine);
        assert_eq!(gone.len(), 2);
        assert!(!gone[0].reason.notifies_holder());
        assert!(s.all().is_empty());
        s.acquire(control("alpha"), None).unwrap();
        let t = s.preempt_all("cutscene");
        assert_eq!(
            t[0].reason,
            LeaseReleaseReason::Takeover {
                detail: "cutscene".into()
            }
        );
    }

    #[test]
    fn kinds_and_scope_rules() {
        let s = LeaseService::new();
        let world = |m: &str, k: &str| LeaseRequest::new(m, LeaseKey::new(k, None, None::<String>));
        // Unregistered kinds of other mods are unknown; own prefix registers on first use.
        assert!(matches!(
            s.acquire(world("beta", "alpha:ride"), None),
            Err(LeaseError::UnknownKind(_))
        ));
        s.acquire(world("alpha", "alpha:ride"), None).unwrap();
        s.acquire(
            LeaseRequest::new("beta", LeaseKey::new("alpha:ride", Some(A), None::<String>)),
            None,
        )
        .unwrap();
        assert_eq!(s.register_kind("beta", "mount").unwrap(), "beta:mount");
        assert!(matches!(
            s.register_kind("beta", "alpha:x"),
            Err(LeaseError::NotYourKind { .. })
        ));
        assert!(matches!(
            s.acquire(world("alpha", "actor_control"), None),
            Err(LeaseError::Invalid(_))
        ));
        assert!(matches!(
            s.acquire(
                LeaseRequest::new("alpha", LeaseKey::new("camera", Some(A), None::<String>)),
                None
            ),
            Err(LeaseError::Invalid(_))
        ));
        assert!(matches!(
            s.acquire(world("alpha", "Bad Kind"), None),
            Err(LeaseError::UnknownKind(_) | LeaseError::Invalid(_))
        ));
        assert!(matches!(
            s.acquire(world("alpha", "camera").tag("x".repeat(65)), None),
            Err(LeaseError::Invalid(_))
        ));
        assert!(matches!(
            s.acquire(world("alpha", "time_scale").intent(HideIntent::Scene), None),
            Err(LeaseError::Invalid(_))
        ));
        // Different sub-keys are different leases.
        let k = |key: &str| LeaseKey::new("alpha:ride", Some(A), Some(key));
        s.acquire(LeaseRequest::new("alpha", k("left")), None)
            .unwrap();
        s.acquire(LeaseRequest::new("beta", k("right")), None)
            .unwrap();
    }

    #[derive(Default)]
    struct Fx(Mutex<Vec<String>>);
    impl LeaseEffects for Fx {
        fn set_ai_paused(&self, actor: PersistentActorId, paused: bool) -> Result<(), String> {
            self.0.lock().unwrap().push(format!("ai {actor} {paused}"));
            Ok(())
        }
        fn set_equipment_hidden(
            &self,
            actor: PersistentActorId,
            slot: &str,
            intent: HideIntent,
            hidden: bool,
        ) -> Result<(), String> {
            if slot == "broken" {
                return Err("no such slot".into());
            }
            self.0
                .lock()
                .unwrap()
                .push(format!("hide {actor} {slot} {} {hidden}", intent.as_str()));
            Ok(())
        }
    }

    #[test]
    fn effect_kinds_need_capability_and_backend_and_always_revert() {
        let s = LeaseService::new();
        let pause = LeaseRequest::new("alpha", LeaseKey::new("ai_pause", Some(A), None::<String>));
        assert!(matches!(
            s.acquire(pause.clone(), None),
            Err(LeaseError::Unsupported { .. })
        ));
        let fx = Arc::new(Fx::default());
        s.set_effects(Some(fx.clone()));
        assert!(!s.kind_available("ai_pause"));
        s.set_capabilities(&CapabilitySet::from_iter([
            CAPABILITY_LEASE_AI_PAUSE,
            CAPABILITY_LEASE_EQUIPMENT_HIDE,
        ]));
        s.acquire(pause, None).unwrap();
        let hide = |slot: &str| {
            LeaseRequest::new(
                "alpha",
                LeaseKey::new("equipment_hide", Some(A), Some(slot)),
            )
        };
        assert!(matches!(
            s.acquire(hide("helmet"), None),
            Err(LeaseError::Invalid(_))
        ));
        s.acquire(hide("helmet").intent(HideIntent::Cosmetic), None)
            .unwrap();
        assert!(matches!(
            s.acquire(hide("broken").intent(HideIntent::Scene), None),
            Err(LeaseError::EffectFailed(_))
        ));
        assert!(s.all().len() == 2, "a failed effect leaves no lease");
        // Quarantine undoes both effects.
        s.release_mod("alpha", LeaseReleaseReason::Quarantine);
        assert_eq!(
            *fx.0.lock().unwrap(),
            vec![
                "ai 7 true",
                "hide 7 helmet cosmetic true",
                "ai 7 false",
                "hide 7 helmet cosmetic false"
            ]
        );
    }

    #[test]
    fn json_shape() {
        let ev = LeaseReleased {
            lease: LeaseInfo {
                token: LeaseToken(3),
                key: LeaseKey::new("equipment_hide", Some(A), Some("helmet")),
                holder: "alpha".into(),
                tag: "t".into(),
                priority: LeasePriority::High,
                intent: Some(HideIntent::Scene),
            },
            reason: LeaseReleaseReason::Preempted {
                by: "beta".into(),
                by_tag: String::new(),
            },
        };
        let v = serde_json::to_value(&ev).unwrap();
        assert_eq!(
            v,
            serde_json::json!({
                "token": 3, "kind": "equipment_hide", "actor": "7", "key": "helmet",
                "holder": "alpha", "tag": "t", "priority": "high", "intent": "scene",
                "reason": "preempted", "by": "beta", "by_tag": ""
            })
        );
    }
}
