//! Value pipeline seam specifications and thread-local purity guards.
//!
//! Every numeric value the game computes and mods may compose through the phased value law
//! ([`crate::value_pipeline`]) is described once by a [`SeamSpec`]. The first four seams
//! correspond to the `0.x-experimental` economy and combat domain events and remain
//! [`SeamStability::Experimental`] until live-verified against the real game build.
//!
//! Handlers running in pure phases (`Validate`, `BaseOverride`, `Additive`,
//! `Multiplicative`, `Clamp`) execute inside an [`enter_pure_phase`] scope. Mutating APIs
//! (actuators, co-save writes, event emits, gameplay setters) check [`is_in_pure_phase`]
//! and refuse calls while a pure phase is active.

use std::cell::RefCell;

use crate::capabilities::is_valid_capability_name;
use crate::value_pipeline::ValueDomain;

/// Stability tier of a value pipeline seam.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SeamStability {
    /// Subject to change until verified against the live game build.
    Experimental,
    /// Stable public contract.
    Stable,
}

/// Static specification of one value pipeline seam.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeamSpec {
    /// Dotted seam identifier (for example `"economy.price"`).
    pub id: &'static str,
    /// Value type (integer vs float) and engine-accepted range. Mods cannot widen it.
    pub domain: ValueDomain,
    /// Whether `Validate` handlers may veto the action.
    pub vetoable: bool,
    /// Stability tier of this seam.
    pub stability: SeamStability,
    /// `HookContext::data` keys handlers may read on this seam.
    pub context: &'static [&'static str],
}

/// Built-in seam for item buy/sell price calculation (`PriceCalcEvent`).
pub const SEAM_ECONOMY_PRICE: SeamSpec = SeamSpec {
    id: "economy.price",
    domain: ValueDomain::integer(0, i32::MAX as i64),
    vetoable: true,
    stability: SeamStability::Experimental,
    context: &[
        "shop_id",
        "item_id",
        "is_buying",
        "base_price",
        "reputation_modifier",
    ],
};

/// Built-in seam for property rent and wage payouts (`PropertyRentEvent`).
pub const SEAM_ECONOMY_PROPERTY_INCOME: SeamSpec = SeamSpec {
    id: "economy.property_income",
    domain: ValueDomain::integer(i32::MIN as i64, i32::MAX as i64),
    vetoable: false,
    stability: SeamStability::Experimental,
    context: &["property_id", "settlement_id", "base_amount", "is_wage"],
};

/// Built-in seam for job / mini-game gold payouts (`JobRewardEvent`).
pub const SEAM_ECONOMY_JOB_REWARD: SeamSpec = SeamSpec {
    id: "economy.job_reward",
    domain: ValueDomain::integer(0, i32::MAX as i64),
    vetoable: false,
    stability: SeamStability::Experimental,
    context: &["job_id", "quality_tier", "base_gold"],
};

/// Built-in seam for combat hit damage (`CombatDamageEvent`).
pub const SEAM_COMBAT_DAMAGE: SeamSpec = SeamSpec {
    id: "combat.damage",
    domain: ValueDomain::float(0.0, f32::MAX as f64),
    vetoable: true,
    stability: SeamStability::Experimental,
    context: &[
        "attacker",
        "attacker_is_player",
        "defender",
        "defender_is_player",
        "damage_kind",
        "base_damage",
        "is_critical",
    ],
};

/// Every built-in seam shipped by FableExt.
pub const BUILTIN_SEAMS: &[SeamSpec] = &[
    SEAM_ECONOMY_PRICE,
    SEAM_ECONOMY_PROPERTY_INCOME,
    SEAM_ECONOMY_JOB_REWARD,
    SEAM_COMBAT_DAMAGE,
];

/// Maximum byte length of a seam identifier.
pub const MAX_SEAM_ID_BYTES: usize = 64;

/// Returns `true` when `id` is a well-formed seam name (`^[a-z0-9_]+(\.[a-z0-9_]+)+$`,
/// at most 64 bytes).
#[must_use]
pub fn is_valid_seam_id(id: &str) -> bool {
    is_valid_capability_name(id)
}

/// Looks up one of [`BUILTIN_SEAMS`] by its exact ID.
#[must_use]
pub fn builtin_seam(id: &str) -> Option<&'static SeamSpec> {
    BUILTIN_SEAMS.iter().find(|s| s.id == id)
}

/// Maximum nesting depth of pure pipeline scopes tracked on one thread without allocating.
const MAX_PURE_DEPTH: usize = 16;

#[derive(Clone, Copy)]
struct InlineSeamName {
    bytes: [u8; MAX_SEAM_ID_BYTES],
    len: u8,
}

impl InlineSeamName {
    const EMPTY: Self = Self {
        bytes: [0u8; MAX_SEAM_ID_BYTES],
        len: 0,
    };

    fn from_str(s: &str) -> Self {
        let mut out = Self::EMPTY;
        let take = s.len().min(MAX_SEAM_ID_BYTES);
        out.bytes[..take].copy_from_slice(&s.as_bytes()[..take]);
        out.len = take as u8;
        out
    }

    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..usize::from(self.len)]).unwrap_or("")
    }
}

struct PurePhaseStack {
    depth: usize,
    names: [InlineSeamName; MAX_PURE_DEPTH],
}

impl PurePhaseStack {
    const fn new() -> Self {
        Self {
            depth: 0,
            names: [InlineSeamName::EMPTY; MAX_PURE_DEPTH],
        }
    }

    fn push(&mut self, seam: &str) {
        if self.depth < MAX_PURE_DEPTH {
            self.names[self.depth] = InlineSeamName::from_str(seam);
        }
        self.depth += 1;
    }

    fn pop(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn top(&self) -> Option<&str> {
        if self.depth == 0 {
            return None;
        }
        let idx = (self.depth - 1).min(MAX_PURE_DEPTH - 1);
        Some(self.names[idx].as_str())
    }
}

thread_local! {
    static PURE_PHASE: RefCell<PurePhaseStack> = const { RefCell::new(PurePhaseStack::new()) };
}

/// RAII scope guard marking the current thread as inside a pure pipeline phase.
///
/// Entering and exiting performs zero heap allocations.
#[derive(Debug)]
pub struct PurePhaseGuard {
    _private: (),
}

impl Drop for PurePhaseGuard {
    fn drop(&mut self) {
        PURE_PHASE.with(|cell| cell.borrow_mut().pop());
    }
}

/// Marks the current thread as executing a pure pipeline phase for `seam` until the
/// returned [`PurePhaseGuard`] is dropped.
#[must_use]
pub fn enter_pure_phase(seam: &str) -> PurePhaseGuard {
    PURE_PHASE.with(|cell| cell.borrow_mut().push(seam));
    PurePhaseGuard { _private: () }
}

/// Returns `true` when the current thread is inside a pure pipeline phase (`Validate`,
/// `BaseOverride`, `Additive`, `Multiplicative`, or `Clamp`).
#[must_use]
pub fn is_in_pure_phase() -> bool {
    PURE_PHASE.with(|cell| cell.borrow().depth > 0)
}

/// Returns the seam name of the innermost active pure phase on this thread, if any.
#[must_use]
pub fn active_pure_seam() -> Option<String> {
    PURE_PHASE.with(|cell| cell.borrow().top().map(str::to_owned))
}

/// Checks that the current thread is NOT inside a pure pipeline phase, returning an error
/// message naming `action` and the active seam if it is.
///
/// # Errors
/// Returns an explanatory error string when [`is_in_pure_phase`] is `true`.
pub fn ensure_not_in_pure_phase(action: &str) -> Result<(), String> {
    PURE_PHASE.with(|cell| {
        let guard = cell.borrow();
        if let Some(seam) = guard.top() {
            Err(format!(
                "{action} is forbidden inside a pure pipeline phase on seam '{seam}' (move side effects into :after / PostCommit)"
            ))
        } else {
            Ok(())
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_seams_have_valid_ids_and_lookup() {
        assert_eq!(BUILTIN_SEAMS.len(), 4);
        for spec in BUILTIN_SEAMS {
            assert!(is_valid_seam_id(spec.id), "invalid seam id {}", spec.id);
            assert_eq!(builtin_seam(spec.id), Some(spec));
            assert_eq!(spec.stability, SeamStability::Experimental);
            assert!(!spec.context.is_empty());
        }
        assert!(builtin_seam("economy.unknown").is_none());
        assert!(!is_valid_seam_id("single"));
        assert!(!is_valid_seam_id("Economy.Price"));
        assert!(!is_valid_seam_id("economy..price"));
    }

    #[test]
    fn pure_phase_guard_nests_and_restores_on_drop() {
        assert!(!is_in_pure_phase());
        assert_eq!(active_pure_seam(), None);
        assert!(ensure_not_in_pure_phase("cosave.set").is_ok());

        {
            let _outer = enter_pure_phase("economy.price");
            assert!(is_in_pure_phase());
            assert_eq!(active_pure_seam().as_deref(), Some("economy.price"));
            let err = ensure_not_in_pure_phase("cosave.set").unwrap_err();
            assert!(err.contains("economy.price"));
            assert!(err.contains("PostCommit"));

            {
                let _inner = enter_pure_phase("combat.damage");
                assert_eq!(active_pure_seam().as_deref(), Some("combat.damage"));
            }

            assert!(is_in_pure_phase());
            assert_eq!(active_pure_seam().as_deref(), Some("economy.price"));
        }

        assert!(!is_in_pure_phase());
        assert_eq!(active_pure_seam(), None);
    }
}
