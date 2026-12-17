//! Phase-ordered value algebra and standing [`ValuePipeline`]s.
//!
//! Every number a mod may change — in data patches (`fablex-scene`) and in runtime
//! pipelines (`fablex-bridge-api`, `fablex-scene`, `fablex-script`) — is computed by one
//! law, so that two mods compose without the player sorting a load order:
//!
//! ```text
//! v1 = strong override, else weak override, else base        (BaseOverride)
//! v2 = v1 + sum of adds                                      (Additive)
//! v3 = v2 * product of multipliers                           (Multiplicative)
//! v4 = v3 limited to [highest minimum, lowest maximum]       (Clamp)
//! final = v4 rounded if the value is an integer, then limited to the engine's own range
//! ```
//!
//! Load order never changes the result of the Additive, Multiplicative, and Clamp phases.
//! It is read in exactly one place: to break a tie between two overrides of equal strength
//! and priority, and that case is flagged so the player can be told.
//!
//! Non-finite operands are rejected before they enter, and any non-finite intermediate
//! result falls back to the base value with [`FLAG_NON_FINITE`] set.

use std::collections::BTreeMap;

use crate::error::{BridgeError, BridgeResult};

/// The six phases, in the order they run. The numbers are part of the native ABI.
///
/// `Validate` and `PostCommit` belong to the pipeline runner, not to [`resolve`]: a
/// `Validate` handler may veto an action, and a `PostCommit` handler observes the final
/// value. Neither can change the number.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Phase {
    /// May refuse the action (only on seams declared vetoable). Cannot change the value.
    Validate = 0,
    /// Replaces the base value. At most one override takes effect.
    BaseOverride = 1,
    /// Adds a flat amount.
    Additive = 2,
    /// Multiplies by a factor.
    Multiplicative = 3,
    /// Narrows the allowed range.
    Clamp = 4,
    /// Observes the final value after the game accepted it.
    PostCommit = 5,
}

/// What one contribution does inside [`resolve`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    /// Replace the base. A `weak` override (patch op `set_if_default`) applies only when
    /// no strong override exists. Higher `priority` wins among overrides of equal strength.
    Override {
        /// The new base.
        value: f64,
        /// Higher wins. Default 0.
        priority: i32,
        /// Yields to every strong override.
        weak: bool,
    },
    /// Add a flat amount.
    Add(f64),
    /// Multiply by a factor.
    Multiply(f64),
    /// Keep the value at or above `min` and at or below `max`.
    Clamp {
        /// Lower bound, if any.
        min: Option<f64>,
        /// Upper bound, if any.
        max: Option<f64>,
    },
}

/// Why an operand was refused before it could enter a pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejected {
    /// An operand is NaN or infinite.
    NonFinite,
    /// A clamp with no bound, or with `min > max`.
    EmptyClamp,
}

impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NonFinite => f.write_str("operand must be a finite number"),
            Self::EmptyClamp => {
                f.write_str("clamp must specify at least one bound with min <= max")
            }
        }
    }
}

impl std::error::Error for Rejected {}

impl Op {
    /// The phase this operation belongs to.
    #[must_use]
    pub const fn phase(&self) -> Phase {
        match self {
            Self::Override { .. } => Phase::BaseOverride,
            Self::Add(_) => Phase::Additive,
            Self::Multiply(_) => Phase::Multiplicative,
            Self::Clamp { .. } => Phase::Clamp,
        }
    }

    /// Checks the operands. Call it where a contribution is registered or returned by a
    /// handler; a refused operand counts as an invalid API use against the mod.
    ///
    /// # Errors
    /// Returns [`Rejected::NonFinite`] when any number is NaN or infinite, or
    /// [`Rejected::EmptyClamp`] when a clamp has no bounds or `min > max`.
    pub fn check(&self) -> Result<(), Rejected> {
        let finite = |v: f64| {
            if v.is_finite() {
                Ok(())
            } else {
                Err(Rejected::NonFinite)
            }
        };
        match *self {
            Self::Override { value, .. } => finite(value),
            Self::Add(v) | Self::Multiply(v) => finite(v),
            Self::Clamp { min, max } => {
                if let Some(v) = min {
                    finite(v)?;
                }
                if let Some(v) = max {
                    finite(v)?;
                }
                match (min, max) {
                    (None, None) => Err(Rejected::EmptyClamp),
                    (Some(lo), Some(hi)) if lo > hi => Err(Rejected::EmptyClamp),
                    _ => Ok(()),
                }
            }
        }
    }

    /// Sort key inside one owner: phase first, then the operand bits, so that equal keys
    /// are equal operations and their relative order cannot matter.
    fn key(&self) -> (u8, u64, u64) {
        match *self {
            Self::Override {
                value,
                priority,
                weak,
            } => (
                Phase::BaseOverride as u8,
                (u64::from(!weak) << 32) | u64::from(priority as u32),
                value.to_bits(),
            ),
            Self::Add(v) => (Phase::Additive as u8, v.to_bits(), 0),
            Self::Multiply(v) => (Phase::Multiplicative as u8, v.to_bits(), 0),
            Self::Clamp { min, max } => (
                Phase::Clamp as u8,
                min.map_or(u64::MAX, f64::to_bits),
                max.map_or(u64::MAX, f64::to_bits),
            ),
        }
    }
}

/// One mod's single-operation contribution to a phased resolution.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhasedContribution<'a> {
    /// The contributing mod's ID.
    pub owner: &'a str,
    /// Position of that mod in the load order. Read only to break an override tie.
    pub load_index: u32,
    /// What it does.
    pub op: Op,
}

/// The range and type the engine itself accepts for a value. Mods cannot widen it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ValueDomain {
    /// Round to a whole number (half away from zero) before the range check.
    pub integer: bool,
    /// Lowest value the engine accepts.
    pub min: f64,
    /// Highest value the engine accepts.
    pub max: f64,
}

impl ValueDomain {
    /// Any finite float.
    pub const FLOAT: Self = Self {
        integer: false,
        min: f64::MIN,
        max: f64::MAX,
    };

    /// A whole number in `min..=max`.
    #[must_use]
    pub const fn integer(min: i64, max: i64) -> Self {
        Self {
            integer: true,
            min: min as f64,
            max: max as f64,
        }
    }

    /// A real number in `min..=max`.
    #[must_use]
    pub const fn float(min: f64, max: f64) -> Self {
        Self {
            integer: false,
            min,
            max,
        }
    }
}

/// More than one override was offered and the winner had higher strength or priority.
pub const FLAG_OVERRIDE_SHADOWED: u8 = 1 << 0;
/// Two mods offered overrides of equal strength and priority; load order picked the winner.
pub const FLAG_OVERRIDE_TIE: u8 = 1 << 1;
/// The highest minimum was above the lowest maximum; the minimum won.
pub const FLAG_CLAMP_CROSSED: u8 = 1 << 2;
/// The engine's own range changed the result.
pub const FLAG_DOMAIN_LIMITED: u8 = 1 << 3;
/// The arithmetic produced NaN or infinity; the base value was kept.
pub const FLAG_NON_FINITE: u8 = 1 << 4;

/// Result of [`resolve`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Resolution {
    /// The final value.
    pub value: f64,
    /// `FLAG_*` bits.
    pub flags: u8,
    /// Index (in the sorted slice) of the override that took effect.
    pub override_by: Option<usize>,
    /// Index (in the sorted slice) of the strongest override from another owner that lost to it.
    pub override_rival: Option<usize>,
}

/// Receives one call per contribution, in the order the law applies them.
pub trait TraceSink {
    /// `index` points into the sorted slice. `applied` is false for an override that lost
    /// and for a clamp bound that was not the effective one.
    fn step(&mut self, index: usize, applied: bool, value_after: f64);
}

/// A trace that lives on the stack. Steps past `N` are counted, not stored.
#[derive(Debug, Clone, Copy)]
pub struct FixedTrace<const N: usize> {
    steps: [(u16, bool, f64); N],
    len: usize,
    /// Steps that did not fit.
    pub dropped: usize,
}

impl<const N: usize> Default for FixedTrace<N> {
    fn default() -> Self {
        Self {
            steps: [(0, false, 0.0); N],
            len: 0,
            dropped: 0,
        }
    }
}

impl<const N: usize> FixedTrace<N> {
    /// The stored steps: `(index, applied, value_after)`.
    #[must_use]
    pub fn steps(&self) -> &[(u16, bool, f64)] {
        &self.steps[..self.len]
    }
}

impl<const N: usize> TraceSink for FixedTrace<N> {
    fn step(&mut self, index: usize, applied: bool, value_after: f64) {
        if self.len < N && index <= usize::from(u16::MAX) {
            self.steps[self.len] = (index as u16, applied, value_after);
            self.len += 1;
        } else {
            self.dropped += 1;
        }
    }
}

fn override_rank(c: &PhasedContribution<'_>) -> Option<(bool, i32, u32)> {
    match c.op {
        Op::Override { priority, weak, .. } => Some((!weak, priority, c.load_index)),
        _ => None,
    }
}

/// Applies the phased value law to `base`.
///
/// The slice is sorted in place into canonical order (owner, then phase, then operand), so
/// the caller may pass contributions in any order, including load order, and always gets
/// the same bits back. Sorting a slice does not allocate. Operands must have passed
/// [`Op::check`]; a non-finite result falls back to `base` and sets [`FLAG_NON_FINITE`].
pub fn resolve(
    base: f64,
    domain: ValueDomain,
    contributions: &mut [PhasedContribution<'_>],
    mut trace: Option<&mut dyn TraceSink>,
) -> Resolution {
    contributions.sort_unstable_by(|a, b| {
        a.owner
            .cmp(b.owner)
            .then_with(|| a.op.key().cmp(&b.op.key()))
    });
    let list: &[PhasedContribution<'_>] = contributions;
    let mut flags = 0u8;

    // BaseOverride: strong beats weak, then priority, then the later mod in the load order.
    let mut best: Option<usize> = None;
    for (i, c) in list.iter().enumerate() {
        let Some(rank) = override_rank(c) else {
            continue;
        };
        match best {
            None => best = Some(i),
            Some(b) => {
                let best_rank = override_rank(&list[b]).expect("best is an override");
                if rank >= best_rank {
                    best = Some(i);
                }
            }
        }
    }

    // Track the strongest override from a *different* owner, so multiple overrides from the
    // winning mod never mask a shadowed or tied rival mod.
    let mut rival: Option<usize> = None;
    if let Some(b) = best {
        let winner_owner = list[b].owner;
        for (i, c) in list.iter().enumerate() {
            if c.owner == winner_owner {
                continue;
            }
            let Some(rank) = override_rank(c) else {
                continue;
            };
            let replace = match rival.and_then(|r| override_rank(&list[r])) {
                None => true,
                Some(rival_rank) => rank > rival_rank,
            };
            if replace {
                rival = Some(i);
            }
        }
    }

    if let (Some(b), Some(r)) = (best, rival) {
        let (bs, bp, _) = override_rank(&list[b]).expect("override");
        let (rs, rp, _) = override_rank(&list[r]).expect("override");
        // A weak override that yields to a strong one is working as intended: no flag.
        if bs == rs {
            flags |= if bp == rp {
                FLAG_OVERRIDE_TIE
            } else {
                FLAG_OVERRIDE_SHADOWED
            };
        }
    }
    let mut v = match best.map(|b| list[b].op) {
        Some(Op::Override { value, .. }) => value,
        _ => base,
    };
    if let Some(t) = trace.as_deref_mut() {
        for (i, c) in list.iter().enumerate() {
            if c.op.phase() == Phase::BaseOverride {
                t.step(i, best == Some(i), v);
            }
        }
    }

    // Additive, then Multiplicative, each folded in canonical order.
    for (i, c) in list.iter().enumerate() {
        if let Op::Add(d) = c.op {
            v += d;
            if let Some(t) = trace.as_deref_mut() {
                t.step(i, true, v);
            }
        }
    }
    for (i, c) in list.iter().enumerate() {
        if let Op::Multiply(f) = c.op {
            v *= f;
            if let Some(t) = trace.as_deref_mut() {
                t.step(i, true, v);
            }
        }
    }

    // Check finiteness *before* Clamp: in IEEE 754 / Rust `f64::min` and `f64::max`,
    // `NAN.min(h) == h` and `INFINITY.min(h) == h`, which would otherwise silently mask
    // overflow or NaN behind a clamp bound instead of falling back to `base`.
    if !v.is_finite() {
        flags |= FLAG_NON_FINITE;
        v = base;
        if let Some(t) = trace {
            for (i, c) in list.iter().enumerate() {
                if matches!(c.op, Op::Clamp { .. }) {
                    t.step(i, false, v);
                }
            }
        }
    } else {
        // Clamp: the intersection of every range. If it is empty, the minimum wins.
        let mut lo: Option<f64> = None;
        let mut hi: Option<f64> = None;
        for c in list {
            if let Op::Clamp { min, max } = c.op {
                if let Some(m) = min {
                    lo = Some(lo.map_or(m, |cur| cur.max(m)));
                }
                if let Some(m) = max {
                    hi = Some(hi.map_or(m, |cur| cur.min(m)));
                }
            }
        }
        if let (Some(l), Some(h)) = (lo, hi) {
            if l > h {
                flags |= FLAG_CLAMP_CROSSED;
                hi = Some(l);
            }
        }
        let unclamped = v;
        if let Some(h) = hi {
            v = v.min(h);
        }
        if let Some(l) = lo {
            v = v.max(l);
        }
        if let Some(t) = trace {
            for (i, c) in list.iter().enumerate() {
                if let Op::Clamp { min, max } = c.op {
                    let binding = v != unclamped && (min == Some(v) || max == Some(v));
                    t.step(i, binding, v);
                }
            }
        }
    }

    if v.is_finite() {
        if domain.integer {
            v = v.round();
        }
        let limited = v.max(domain.min).min(domain.max);
        if limited != v {
            flags |= FLAG_DOMAIN_LIMITED;
            v = limited;
        }
    }
    Resolution {
        value: v,
        flags,
        override_by: best,
        override_rival: rival,
    }
}

/// Formats a trace in phase order: `base(25) -> b(+10) -> a(*1.2) = 42`.
#[must_use]
pub fn format_chain<const N: usize>(
    base: f64,
    sorted: &[PhasedContribution<'_>],
    trace: &FixedTrace<N>,
    result: &Resolution,
) -> String {
    let mut out = format!("base({base})");
    for &(index, applied, _) in trace.steps() {
        let c = &sorted[usize::from(index)];
        let what = match c.op {
            Op::Override {
                value, weak: false, ..
            } => format!("set {value}"),
            Op::Override {
                value, weak: true, ..
            } => format!("set_if_default {value}"),
            Op::Add(d) if d < 0.0 => format!("{d}"),
            Op::Add(d) => format!("+{d}"),
            Op::Multiply(f) => format!("*{f}"),
            Op::Clamp { min, max } => format!(
                "clamp {}..{}",
                min.map_or(String::new(), |v| v.to_string()),
                max.map_or(String::new(), |v| v.to_string())
            ),
        };
        let mark = if applied { "" } else { ", not applied" };
        out.push_str(&format!(" -> {}({what}{mark})", c.owner));
    }
    out.push_str(&format!(" = {}", result.value));
    out
}

/// One owner's standing contribution to a [`ValuePipeline`].
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Contribution {
    /// Replacement value and its priority, if this owner set one.
    pub override_value: Option<(f64, i32)>,
    /// Factor multiplied into the value (`None` means 1).
    pub multiply: Option<f64>,
    /// Amount added to the value (`None` means 0).
    pub add: Option<f64>,
    /// Lower bound, if any.
    pub min: Option<f64>,
    /// Upper bound, if any.
    pub max: Option<f64>,
}

impl Contribution {
    fn is_empty(&self) -> bool {
        self.override_value.is_none()
            && self.multiply.is_none()
            && self.add.is_none()
            && self.min.is_none()
            && self.max.is_none()
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Entry {
    contribution: Contribution,
    /// Sequence of the last override write, for tie-breaking equal priorities.
    override_seq: u64,
}

/// Per-owner standing contributions to one numeric value, combined by the phased law
/// (`BaseOverride -> Additive -> Multiplicative -> Clamp`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ValuePipeline {
    entries: BTreeMap<String, Entry>,
    next_seq: u64,
}

fn finite(param: &'static str, value: f64) -> BridgeResult<f64> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(BridgeError::InvalidArgument {
            param,
            reason: format!("must be a finite number (got {value})"),
        })
    }
}

impl ValuePipeline {
    /// Creates an empty pipeline.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn edit(&mut self, owner: &str, f: impl FnOnce(&mut Contribution)) {
        let entry = self.entries.entry(owner.to_owned()).or_insert(Entry {
            contribution: Contribution::default(),
            override_seq: 0,
        });
        f(&mut entry.contribution);
        if entry.contribution.is_empty() {
            self.entries.remove(owner);
        }
    }

    /// Sets (or with `None` clears) `owner`'s replacement value at `priority`.
    ///
    /// # Errors
    /// [`BridgeError::InvalidArgument`] when `value` is not finite.
    pub fn set_override(
        &mut self,
        owner: &str,
        value: Option<f64>,
        priority: i32,
    ) -> BridgeResult<()> {
        let value = value.map(|v| finite("value", v)).transpose()?;
        self.next_seq += 1;
        let seq = self.next_seq;
        self.edit(owner, |c| c.override_value = value.map(|v| (v, priority)));
        if let Some(entry) = self.entries.get_mut(owner) {
            entry.override_seq = seq;
        }
        Ok(())
    }

    /// Sets `owner`'s factor. `None` or `1.0` clears it.
    ///
    /// # Errors
    /// [`BridgeError::InvalidArgument`] when `factor` is not finite.
    pub fn set_multiply(&mut self, owner: &str, factor: Option<f64>) -> BridgeResult<()> {
        let factor = factor
            .map(|v| finite("factor", v))
            .transpose()?
            .filter(|v| *v != 1.0);
        self.edit(owner, |c| c.multiply = factor);
        Ok(())
    }

    /// Sets `owner`'s added amount. `None` or `0.0` clears it.
    ///
    /// # Errors
    /// [`BridgeError::InvalidArgument`] when `amount` is not finite.
    pub fn set_add(&mut self, owner: &str, amount: Option<f64>) -> BridgeResult<()> {
        let amount = amount
            .map(|v| finite("amount", v))
            .transpose()?
            .filter(|v| *v != 0.0);
        self.edit(owner, |c| c.add = amount);
        Ok(())
    }

    /// Sets `owner`'s bounds. `None` clears that side.
    ///
    /// # Errors
    /// [`BridgeError::InvalidArgument`] when a bound is not finite, or `min > max`.
    pub fn set_clamp(
        &mut self,
        owner: &str,
        min: Option<f64>,
        max: Option<f64>,
    ) -> BridgeResult<()> {
        let min = min.map(|v| finite("min", v)).transpose()?;
        let max = max.map(|v| finite("max", v)).transpose()?;
        if let (Some(lo), Some(hi)) = (min, max) {
            if lo > hi {
                return Err(BridgeError::InvalidArgument {
                    param: "min",
                    reason: format!("must not be greater than max ({lo} > {hi})"),
                });
            }
        }
        self.edit(owner, |c| {
            c.min = min;
            c.max = max;
        });
        Ok(())
    }

    /// Removes everything `owner` contributed. Returns `true` if it had anything.
    pub fn remove_owner(&mut self, owner: &str) -> bool {
        self.entries.remove(owner).is_some()
    }

    /// Returns `owner`'s current contribution, if any.
    #[must_use]
    pub fn contribution(&self, owner: &str) -> Option<Contribution> {
        self.entries.get(owner).map(|e| e.contribution)
    }

    /// Every owner with a contribution, sorted by owner, for diagnostics.
    #[must_use]
    pub fn contributions(&self) -> Vec<(String, Contribution)> {
        self.entries
            .iter()
            .map(|(k, e)| (k.clone(), e.contribution))
            .collect()
    }

    /// Returns `true` when no owner contributes anything.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Materializes every active operation as a [`PhasedContribution`] slice ready for
    /// [`resolve`].
    #[must_use]
    pub fn to_phased_contributions(&self) -> Vec<PhasedContribution<'_>> {
        let mut out = Vec::with_capacity(self.entries.len() * 2);
        for (owner, entry) in &self.entries {
            let load_index = u32::try_from(entry.override_seq).unwrap_or(u32::MAX);
            let c = &entry.contribution;
            if let Some((value, priority)) = c.override_value {
                out.push(PhasedContribution {
                    owner: owner.as_str(),
                    load_index,
                    op: Op::Override {
                        value,
                        priority,
                        weak: false,
                    },
                });
            }
            if let Some(d) = c.add {
                out.push(PhasedContribution {
                    owner: owner.as_str(),
                    load_index,
                    op: Op::Add(d),
                });
            }
            if let Some(f) = c.multiply {
                out.push(PhasedContribution {
                    owner: owner.as_str(),
                    load_index,
                    op: Op::Multiply(f),
                });
            }
            if c.min.is_some() || c.max.is_some() {
                out.push(PhasedContribution {
                    owner: owner.as_str(),
                    load_index,
                    op: Op::Clamp {
                        min: c.min,
                        max: c.max,
                    },
                });
            }
        }
        out
    }

    /// Combines every contribution with `base` using [`resolve`] under [`ValueDomain::FLOAT`].
    #[must_use]
    pub fn resolve(&self, base: f64) -> f64 {
        let mut list = self.to_phased_contributions();
        resolve(base, ValueDomain::FLOAT, &mut list, None).value
    }

    /// Combines every contribution with `base` under `domain` and returns both the
    /// [`Resolution`] and a formatted phase-order trace string.
    #[must_use]
    pub fn resolve_traced(&self, base: f64, domain: ValueDomain) -> (Resolution, String) {
        let mut list = self.to_phased_contributions();
        let mut trace = FixedTrace::<64>::default();
        let res = resolve(base, domain, &mut list, Some(&mut trace));
        let chain = format_chain(base, &list, &trace, &res);
        (res, chain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(owner: &'static str, load_index: u32, op: Op) -> PhasedContribution<'static> {
        PhasedContribution {
            owner,
            load_index,
            op,
        }
    }

    fn set(value: f64, priority: i32) -> Op {
        Op::Override {
            value,
            priority,
            weak: false,
        }
    }

    #[test]
    fn the_law_adds_before_it_multiplies_and_clamps_last() {
        let mut list = [
            c("economy", 0, Op::Multiply(1.2)),
            c("fees", 1, Op::Add(10.0)),
            c(
                "cap",
                2,
                Op::Clamp {
                    min: None,
                    max: Some(40.0),
                },
            ),
        ];
        let r = resolve(25.0, ValueDomain::FLOAT, &mut list, None);
        // (25 + 10) * 1.2 = 42, then at most 40.
        assert_eq!(r.value, 40.0);
        assert_eq!(r.flags, 0);
    }

    #[test]
    fn every_order_of_the_same_contributions_gives_the_same_bits() {
        let base = [
            c("a", 0, Op::Add(0.1)),
            c("b", 1, Op::Add(0.2)),
            c("c", 2, Op::Add(0.3)),
            c("d", 3, Op::Multiply(1.1)),
            c("e", 4, Op::Multiply(1.3)),
            c("f", 5, Op::Multiply(0.7)),
        ];
        let mut expected: Option<u64> = None;
        let mut idx = [0usize, 1, 2, 3, 4, 5];
        let mut count = 0;
        // Heap's algorithm over all 720 orders, with load_index following the order.
        fn permute(k: usize, idx: &mut [usize; 6], f: &mut dyn FnMut(&[usize; 6])) {
            if k == 1 {
                f(idx);
                return;
            }
            for i in 0..k {
                permute(k - 1, idx, f);
                if k & 1 == 0 {
                    idx.swap(i, k - 1);
                } else {
                    idx.swap(0, k - 1);
                }
            }
        }
        permute(6, &mut idx, &mut |order| {
            let mut list: Vec<PhasedContribution<'static>> = order
                .iter()
                .enumerate()
                .map(|(pos, &i)| PhasedContribution {
                    load_index: pos as u32,
                    ..base[i]
                })
                .collect();
            let bits = resolve(7.3, ValueDomain::FLOAT, &mut list, None)
                .value
                .to_bits();
            assert_eq!(*expected.get_or_insert(bits), bits);
            count += 1;
        });
        assert_eq!(count, 720);
    }

    #[test]
    fn an_override_replaces_the_base_and_later_phases_still_apply() {
        let mut list = [
            c("rebalance", 0, set(40.0, 0)),
            c("economy", 1, Op::Multiply(1.2)),
        ];
        let r = resolve(25.0, ValueDomain::FLOAT, &mut list, None);
        assert_eq!(r.value, 48.0);
        assert_eq!(r.flags, 0);
        assert_eq!(list[r.override_by.unwrap()].owner, "rebalance");
    }

    #[test]
    fn override_conflicts_are_flagged_and_resolved_the_same_way_every_time() {
        // Higher priority wins: shadowed, not a tie.
        let mut list = [c("a", 5, set(10.0, 0)), c("b", 0, set(20.0, 7))];
        let r = resolve(1.0, ValueDomain::FLOAT, &mut list, None);
        assert_eq!((r.value, r.flags), (20.0, FLAG_OVERRIDE_SHADOWED));

        // Equal priority: the later mod in the load order wins, and it is a tie.
        let mut list = [c("a", 5, set(10.0, 0)), c("b", 0, set(20.0, 0))];
        let r = resolve(1.0, ValueDomain::FLOAT, &mut list, None);
        assert_eq!((r.value, r.flags), (10.0, FLAG_OVERRIDE_TIE));
        assert_eq!(list[r.override_rival.unwrap()].owner, "b");

        // A weak override yields to a strong one without a flag, whatever its priority.
        let weak = Op::Override {
            value: 99.0,
            priority: 100,
            weak: true,
        };
        let mut list = [c("a", 0, weak), c("b", 1, set(20.0, 0))];
        let r = resolve(1.0, ValueDomain::FLOAT, &mut list, None);
        assert_eq!((r.value, r.flags), (20.0, 0));

        // With no strong override the weak one applies.
        let mut list = [c("a", 0, weak)];
        assert_eq!(
            resolve(1.0, ValueDomain::FLOAT, &mut list, None).value,
            99.0
        );

        // Two overrides from one mod are not a conflict between mods.
        let mut list = [c("a", 0, set(10.0, 0)), c("a", 0, set(20.0, 1))];
        let r = resolve(1.0, ValueDomain::FLOAT, &mut list, None);
        assert_eq!((r.value, r.flags), (20.0, 0));
        assert_eq!(r.override_rival, None);
    }

    #[test]
    fn winning_mod_emitting_multiple_overrides_does_not_mask_rival_mod() {
        // Regression: mod "winner" has two strong overrides (prio 10 and prio 5) while mod
        // "loser" has a strong override at prio 1. Rival must point at "loser", not "winner".
        let mut list = [
            c("winner", 1, set(200.0, 10)),
            c("winner", 1, set(150.0, 5)),
            c("loser", 0, set(50.0, 1)),
        ];
        let r = resolve(1.0, ValueDomain::FLOAT, &mut list, None);
        assert_eq!(r.value, 200.0);
        assert_eq!(r.flags, FLAG_OVERRIDE_SHADOWED);
        assert_eq!(list[r.override_by.unwrap()].owner, "winner");
        assert_eq!(list[r.override_rival.unwrap()].owner, "loser");

        // Same check for an equal-priority tie.
        let mut tie = [
            c("winner", 2, set(200.0, 10)),
            c("winner", 2, set(150.0, 10)),
            c("loser", 1, set(50.0, 10)),
        ];
        let r = resolve(1.0, ValueDomain::FLOAT, &mut tie, None);
        assert_eq!(r.flags, FLAG_OVERRIDE_TIE);
        assert_eq!(tie[r.override_rival.unwrap()].owner, "loser");
    }

    #[test]
    fn crossed_clamps_keep_the_minimum() {
        let mut list = [
            c(
                "floor",
                0,
                Op::Clamp {
                    min: Some(50.0),
                    max: None,
                },
            ),
            c(
                "ceiling",
                1,
                Op::Clamp {
                    min: None,
                    max: Some(30.0),
                },
            ),
        ];
        let r = resolve(40.0, ValueDomain::FLOAT, &mut list, None);
        assert_eq!((r.value, r.flags), (50.0, FLAG_CLAMP_CROSSED));
    }

    #[test]
    fn integer_values_round_half_away_from_zero_and_stay_in_the_engine_range() {
        let gold = ValueDomain::integer(0, 999_999);
        let mut list = [c("tax", 0, Op::Multiply(1.1))];
        assert_eq!(resolve(25.0, gold, &mut list, None).value, 28.0); // 27.5 rounds up
        let mut list = [c("sale", 0, Op::Multiply(-3.0))];
        let r = resolve(25.0, gold, &mut list, None);
        assert_eq!((r.value, r.flags), (0.0, FLAG_DOMAIN_LIMITED));
    }

    #[test]
    fn a_non_finite_result_falls_back_to_the_base_even_with_a_clamp() {
        let mut list = [
            c("a", 0, Op::Multiply(f64::MAX)),
            c("b", 1, Op::Multiply(f64::MAX)),
        ];
        let r = resolve(2.0, ValueDomain::FLOAT, &mut list, None);
        assert_eq!((r.value, r.flags), (2.0, FLAG_NON_FINITE));

        // Regression: infinity or NaN before Clamp must NOT be silently turned into a clamp bound.
        let mut clamped_inf = [
            c("a", 0, Op::Multiply(f64::MAX)),
            c("b", 1, Op::Multiply(f64::MAX)),
            c(
                "cap",
                2,
                Op::Clamp {
                    min: Some(1.0),
                    max: Some(100.0),
                },
            ),
        ];
        let r = resolve(2.0, ValueDomain::FLOAT, &mut clamped_inf, None);
        assert_eq!((r.value, r.flags), (2.0, FLAG_NON_FINITE));

        let mut clamped_nan = [
            c("a", 0, Op::Add(f64::MAX)),
            c("b", 1, Op::Add(f64::MAX)),
            c("c", 2, Op::Multiply(0.0)), // +inf * 0 = NaN
            c(
                "cap",
                3,
                Op::Clamp {
                    min: Some(10.0),
                    max: Some(50.0),
                },
            ),
        ];
        let r = resolve(7.0, ValueDomain::FLOAT, &mut clamped_nan, None);
        assert_eq!((r.value, r.flags), (7.0, FLAG_NON_FINITE));
    }

    #[test]
    fn operands_are_checked_before_they_enter() {
        assert_eq!(Op::Add(f64::NAN).check(), Err(Rejected::NonFinite));
        assert_eq!(
            Op::Multiply(f64::INFINITY).check(),
            Err(Rejected::NonFinite)
        );
        assert_eq!(
            Op::Clamp {
                min: None,
                max: None
            }
            .check(),
            Err(Rejected::EmptyClamp)
        );
        let crossed = Op::Clamp {
            min: Some(2.0),
            max: Some(1.0),
        };
        assert_eq!(crossed.check(), Err(Rejected::EmptyClamp));
        assert_eq!(set(1.0, 0).check(), Ok(()));
    }

    #[test]
    fn the_trace_lists_steps_in_phase_order_without_allocating() {
        let mut list = [
            c("economy", 0, Op::Multiply(1.2)),
            c("fees", 1, Op::Add(10.0)),
            c("old", 2, set(30.0, 0)),
            c("new", 3, set(25.0, 1)),
        ];
        let mut trace = FixedTrace::<8>::default();
        let r = resolve(20.0, ValueDomain::FLOAT, &mut list, Some(&mut trace));
        assert_eq!(r.value, 42.0);
        assert_eq!(
            format_chain(20.0, &list, &trace, &r),
            "base(20) -> new(set 25) -> old(set 30, not applied) -> fees(+10) -> economy(*1.2) = 42"
        );
        assert_eq!(trace.dropped, 0);
    }

    #[test]
    fn empty_pipeline_returns_base() {
        assert_eq!(ValuePipeline::new().resolve(7.5), 7.5);
    }

    #[test]
    fn multipliers_and_adds_are_order_independent_and_add_before_multiply() {
        let mut a = ValuePipeline::new();
        a.set_multiply("one", Some(2.0)).unwrap();
        a.set_add("two", Some(3.0)).unwrap();
        let mut b = ValuePipeline::new();
        b.set_add("two", Some(3.0)).unwrap();
        b.set_multiply("one", Some(2.0)).unwrap();
        // (10 + 3) * 2 = 26
        assert_eq!(a.resolve(10.0), 26.0);
        assert_eq!(a.resolve(10.0), b.resolve(10.0));

        let (res, chain) = a.resolve_traced(10.0, ValueDomain::FLOAT);
        assert_eq!(res.value, 26.0);
        assert_eq!(chain, "base(10) -> two(+3) -> one(*2) = 26");
    }

    #[test]
    fn override_runs_before_add_and_multiply_and_highest_priority_wins() {
        let mut p = ValuePipeline::new();
        p.set_override("low", Some(100.0), 0).unwrap();
        p.set_override("high", Some(50.0), 10).unwrap();
        p.set_add("bonus", Some(10.0)).unwrap();
        p.set_multiply("half", Some(0.5)).unwrap();
        // (50 + 10) * 0.5 = 30
        assert_eq!(p.resolve(1.0), 30.0);
    }

    #[test]
    fn override_ties_go_to_the_latest_write() {
        let mut p = ValuePipeline::new();
        p.set_override("a", Some(1.0), 5).unwrap();
        p.set_override("b", Some(2.0), 5).unwrap();
        assert_eq!(p.resolve(0.0), 2.0);
        p.set_override("a", Some(3.0), 5).unwrap();
        assert_eq!(p.resolve(0.0), 3.0);
    }

    #[test]
    fn clamps_combine_and_lower_bound_wins_when_they_cross() {
        let mut p = ValuePipeline::new();
        p.set_clamp("cap", None, Some(5.0)).unwrap();
        assert_eq!(p.resolve(9.0), 5.0);
        p.set_clamp("floor", Some(8.0), None).unwrap();
        assert_eq!(p.resolve(9.0), 8.0);
        assert!(p.set_clamp("bad", Some(2.0), Some(1.0)).is_err());
    }

    #[test]
    fn neutral_values_clear_and_remove_owner_restores() {
        let mut p = ValuePipeline::new();
        p.set_multiply("m", Some(3.0)).unwrap();
        assert_eq!(p.resolve(2.0), 6.0);
        p.set_multiply("m", Some(1.0)).unwrap();
        assert!(p.is_empty());
        p.set_add("m", Some(1.0)).unwrap();
        p.set_multiply("n", Some(2.0)).unwrap();
        assert!(p.remove_owner("n"));
        assert_eq!(p.resolve(2.0), 3.0);
        assert!(!p.remove_owner("n"));
    }

    #[test]
    fn non_finite_values_are_rejected_and_leave_state_unchanged() {
        let mut p = ValuePipeline::new();
        p.set_multiply("m", Some(2.0)).unwrap();
        assert!(p.set_multiply("m", Some(f64::NAN)).is_err());
        assert!(p.set_add("m", Some(f64::INFINITY)).is_err());
        assert!(p.set_override("m", Some(f64::NEG_INFINITY), 0).is_err());
        assert!(p.set_clamp("m", Some(f64::NAN), None).is_err());
        assert_eq!(p.resolve(1.0), 2.0);
    }
}
