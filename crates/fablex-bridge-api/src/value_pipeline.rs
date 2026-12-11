//! Order-independent combination of numeric values that several mods want to change.
//!
//! When two mods each "set" the same number (the player's damage multiplier, a
//! price, a stat), plain last-writer-wins makes the result depend on load order and
//! on which mod happened to run last. A [`ValuePipeline`] instead keeps one
//! contribution per owner (normally a mod ID) and combines them in fixed stages:
//!
//! 1. **Override**: if any owner set an override, the one with the highest priority
//!    replaces the base value (ties go to the owner that set it most recently).
//! 2. **Multiply**: every owner's factor is multiplied in.
//! 3. **Add**: every owner's amount is added.
//! 4. **Clamp**: the highest lower bound and the lowest upper bound are applied. If
//!    they cross, the lower bound wins.
//!
//! Stages 2 to 4 are commutative, so the result is the same whatever order mods
//! loaded or ran in. Removing an owner (when a mod is unloaded or quarantined) takes
//! its contribution out and the value falls back to what everyone else asked for.
//!
//! Non-finite numbers are rejected, so one broken mod cannot turn the value into NaN.

use std::collections::BTreeMap;

use crate::error::{BridgeError, BridgeResult};

/// One owner's contribution to a [`ValuePipeline`].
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

/// Per-owner contributions to one numeric value, combined in fixed stages.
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

    /// Combines every contribution with `base`, in the stages described in the module docs.
    #[must_use]
    pub fn resolve(&self, base: f64) -> f64 {
        let mut value = self
            .entries
            .values()
            .filter_map(|e| {
                e.contribution
                    .override_value
                    .map(|(v, p)| (p, e.override_seq, v))
            })
            .max_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)))
            .map_or(base, |(_, _, v)| v);

        for e in self.entries.values() {
            if let Some(f) = e.contribution.multiply {
                value *= f;
            }
        }
        for e in self.entries.values() {
            if let Some(a) = e.contribution.add {
                value += a;
            }
        }
        let lower = self
            .entries
            .values()
            .filter_map(|e| e.contribution.min)
            .reduce(f64::max);
        let upper = self
            .entries
            .values()
            .filter_map(|e| e.contribution.max)
            .reduce(f64::min);
        if let Some(hi) = upper {
            value = value.min(hi);
        }
        if let Some(lo) = lower {
            value = value.max(lo);
        }
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_pipeline_returns_base() {
        assert_eq!(ValuePipeline::new().resolve(7.5), 7.5);
    }

    #[test]
    fn multipliers_and_adds_are_order_independent() {
        let mut a = ValuePipeline::new();
        a.set_multiply("one", Some(2.0)).unwrap();
        a.set_multiply("two", Some(0.5)).unwrap();
        a.set_add("three", Some(3.0)).unwrap();
        let mut b = ValuePipeline::new();
        b.set_add("three", Some(3.0)).unwrap();
        b.set_multiply("two", Some(0.5)).unwrap();
        b.set_multiply("one", Some(2.0)).unwrap();
        assert_eq!(a.resolve(10.0), 13.0);
        assert_eq!(a.resolve(10.0), b.resolve(10.0));
    }

    #[test]
    fn override_runs_before_multiply_and_highest_priority_wins() {
        let mut p = ValuePipeline::new();
        p.set_override("low", Some(100.0), 0).unwrap();
        p.set_override("high", Some(50.0), 10).unwrap();
        p.set_multiply("half", Some(0.5)).unwrap();
        assert_eq!(p.resolve(1.0), 25.0);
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
