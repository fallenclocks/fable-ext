//! Engine-agnostic [`EngineBridge`] and capability-gated [`FableRpgBridge`] core traits.

use std::collections::BTreeMap;

use crate::actors::ActorWorld;
use crate::capabilities::CapabilitySet;
use crate::domains::{
    FableCharacterBridge, FableCombatBridge, FableEconomyBridge, FableNpcSocialBridge,
    FableUiBridge, FableWorldBridge,
};
use crate::error::BridgeResult;
use crate::gameplay::GameplayBridge;
use crate::pattern::BytePattern;
use crate::types::{
    CallbackFn, CallbackHandle, DomainId, GameBuildInfo, HookPoint, OverrideHandle, OverrideSource,
    PersistentActorId,
};
use crate::vpath::VPath;

/// OS- and engine-agnostic core bridge contract implemented by `forzatech-bridge` (live
/// Windows x64 runtime) and `MockEngineBridge` (`mock` feature, deterministic headless testing).
///
/// # Callback Priority Ordering Contract
///
/// Callbacks registered via [`Self::register_callback`] execute in **ascending
/// `(priority, registration_sequence)` order** — lower `priority` runs earlier, higher
/// `priority` runs later (aligning with MO2's ascending load-order priority where later
/// mods win Last-Writer-Wins), with strict FIFO tie-breaking for equal priorities.
pub trait EngineBridge: Send + Sync {
    /// Returns build metadata for the active game executable or synthetic mock build.
    fn build_info(&self) -> GameBuildInfo;

    /// Mounts a virtual asset override at `vpath` backed by `source`.
    fn mount_virtual_override(
        &self,
        vpath: &VPath,
        source: OverrideSource,
    ) -> BridgeResult<OverrideHandle>;

    /// Unmounts a previously mounted virtual asset override handle.
    fn unmount_virtual_override(&self, handle: OverrideHandle) -> BridgeResult<()>;

    /// Mounts a batch of overrides and returns their handles in input order.
    ///
    /// Boot mounts every mod's files through this call. Implementations should publish the
    /// whole batch at once so the cost grows linearly with the file count; the default
    /// mounts one at a time. The batch is all or nothing: on error, every override this
    /// call already mounted is unmounted again.
    fn mount_virtual_overrides(
        &self,
        mounts: Vec<(VPath, OverrideSource)>,
    ) -> BridgeResult<Vec<OverrideHandle>> {
        let mut handles = Vec::with_capacity(mounts.len());
        for (vpath, source) in mounts {
            match self.mount_virtual_override(&vpath, source) {
                Ok(handle) => handles.push(handle),
                Err(err) => {
                    for handle in handles.into_iter().rev() {
                        let _ = self.unmount_virtual_override(handle);
                    }
                    return Err(err);
                }
            }
        }
        Ok(handles)
    }

    /// Unmounts a batch of override handles.
    ///
    /// Removes every known handle, then reports the first failure, if any. The default
    /// unmounts one at a time.
    fn unmount_virtual_overrides(&self, handles: &[OverrideHandle]) -> BridgeResult<()> {
        let mut first_err = None;
        for &handle in handles {
            if let Err(err) = self.unmount_virtual_override(handle) {
                first_err.get_or_insert(err);
            }
        }
        first_err.map_or(Ok(()), Err)
    }

    /// Resolves a byte-pattern signature in the target executable, returning
    /// [`crate::BridgeError::SignatureUnresolved`] (`FX-E302`) if not found.
    fn resolve_signature(&self, pattern: &BytePattern) -> BridgeResult<usize>;

    /// Registers a priority-ordered hook callback on `hook_point`.
    fn register_callback(
        &self,
        hook_point: HookPoint,
        priority: i32,
        cb: CallbackFn,
    ) -> BridgeResult<CallbackHandle>;

    /// Unregisters a previously registered callback handle.
    fn unregister_callback(&self, handle: CallbackHandle) -> BridgeResult<()>;

    /// Queries the optional capability-gated [`FableRpgBridge`] facade.
    fn query_rpg_domain(&self) -> Option<&dyn FableRpgBridge>;

    /// Queries the launch-scoped [`GameplayBridge`] (player, inventory, stats).
    ///
    /// Defaults to `None`: the surface stays unavailable until an implementation
    /// backed by mapped engine functions exists for the active build.
    fn query_gameplay(&self) -> Option<&dyn GameplayBridge> {
        None
    }

    /// Reads the game's residents and settlements, or `None` until the lists are mapped.
    fn query_records(&self) -> Option<&dyn crate::records::WorldRecords> {
        None
    }

    /// Engine surface for registering new mod items, or `None` until the game's item table
    /// is mapped on this build (capability `content.items`).
    fn query_content(&self) -> Option<&dyn crate::content::ContentBridge> {
        None
    }

    /// Engine surface for isolating mod-range content from the game's own saves (Rule 9), or
    /// `None` until verified on the active build (capability `cosave.isolation`).
    fn query_persistence(&self) -> Option<&dyn crate::content::PersistenceBridge> {
        None
    }

    /// Engine-side capabilities live on this build (`fablex.has`). The core's own
    /// capabilities ([`CapabilitySet::core`]) are added by the runtime and need not be listed.
    ///
    /// Defaults to none: a capability is switched on only once its engine side exists.
    fn capabilities(&self) -> CapabilitySet {
        CapabilitySet::new()
    }

    /// Persistent IDs of every actor currently live in the world, or `None` when the bridge
    /// cannot enumerate actors.
    ///
    /// Co-saves drop per-actor data of actors absent from this list at save time. `None`
    /// (the default, and the real game until recon) means nothing is ever dropped: data is
    /// deleted only on positive knowledge that its actor is gone.
    fn live_actor_ids(&self) -> Option<Vec<PersistentActorId>> {
        self.actor_world().and_then(ActorWorld::live_actor_ids)
    }

    /// The game's actors (handles, facts, lifecycle events), or `None` until the engine side
    /// of the actor layer exists on this build (capability `actors.events`).
    fn actor_world(&self) -> Option<&dyn ActorWorld> {
        None
    }

    /// Engine-side actuator execution surface (`F-75`), or `None` when no engine-backed
    /// actuators are wired on this build. Core actuators (`ShowToast`, mod-owned `SetWorldFlag`)
    /// always work regardless.
    fn query_actuators(&self) -> Option<&dyn crate::actuators::ActuatorBridge> {
        None
    }
}

/// Capability-gated facade exposing the six `0.x-experimental` Fable RPG domains.
///
/// Every domain accessor defaults to `None`, enabling graceful per-domain degradation
/// whenever a game update shifts signatures (`FX-E302`) or safe mode disables the overlay (`FX-E310`).
pub trait FableRpgBridge: Send + Sync {
    /// Returns the `0.x-experimental` Character domain, if available.
    fn character(&self) -> Option<&dyn FableCharacterBridge> {
        None
    }

    /// Returns the `0.x-experimental` UI domain, if available.
    fn ui(&self) -> Option<&dyn FableUiBridge> {
        None
    }

    /// Returns the `0.x-experimental` Economy domain, if available.
    fn economy(&self) -> Option<&dyn FableEconomyBridge> {
        None
    }

    /// Returns the `0.x-experimental` NPC Social domain, if available.
    fn npc_social(&self) -> Option<&dyn FableNpcSocialBridge> {
        None
    }

    /// Returns the `0.x-experimental` Combat domain, if available.
    fn combat(&self) -> Option<&dyn FableCombatBridge> {
        None
    }

    /// Returns the `0.x-experimental` World domain, if available.
    fn world(&self) -> Option<&dyn FableWorldBridge> {
        None
    }

    /// Returns `true` if `domain` is currently available on this bridge.
    fn is_domain_available(&self, domain: DomainId) -> bool {
        match domain {
            DomainId::Character => self.character().is_some(),
            DomainId::Ui => self.ui().is_some(),
            DomainId::Economy => self.economy().is_some(),
            DomainId::NpcSocial => self.npc_social().is_some(),
            DomainId::Combat => self.combat().is_some(),
            DomainId::World => self.world().is_some(),
        }
    }

    /// Returns a deterministic availability matrix across all six RPG domains
    /// (for `fablex check`, diagnostics, and crashwatch `domains.json`).
    fn availability_matrix(&self) -> BTreeMap<DomainId, bool> {
        let mut matrix = BTreeMap::new();
        for domain in DomainId::ALL {
            matrix.insert(domain, self.is_domain_available(domain));
        }
        matrix
    }
}
