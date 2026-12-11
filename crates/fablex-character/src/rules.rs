//! Generic rule sets and the one winner order every registry uses.
//!
//! A rule is `{ id, priority, when, pick: [{ value, weight }], exclusive }`. Among rules that
//! match an actor the winner is chosen by, in order:
//!
//! 1. explicit `priority` (higher wins),
//! 2. specificity of `when` (template, then tag, then fact, then match-all),
//! 3. load order (the later mod wins), then the earlier rule in the same file.
//!
//! The winner's `pick` is drawn with a stable hash, so the same actor gets the same value on
//! every load without storing it. Every resolver returns a [`Decision`] with the winner, the
//! losers and the reason, which feeds conflict reporting and `actor explain`.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

pub use crate::condition::Specificity;
use crate::condition::{CompiledCondition, Condition, EvalCtx};
use crate::stable;
use crate::tags::TagInterner;

/// One weighted choice of a rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PickSpec {
    /// The value, such as a body package ID.
    pub value: String,
    /// Relative weight (default 1).
    #[serde(default = "one")]
    pub weight: f64,
}

fn one() -> f64 {
    1.0
}

/// One rule, as written in a data file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleSpec {
    /// Rule ID, unique within the mod. The full ID is `<mod_id>:<id>`.
    pub id: String,
    /// Higher wins over every lower priority, whatever the specificity.
    #[serde(default)]
    pub priority: i32,
    /// Which actors the rule applies to. Absent: every actor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<Condition>,
    /// Values to choose from, by weight.
    pub pick: Vec<PickSpec>,
    /// The mod cannot work alongside another mod's rule for the same actors. Two exclusive
    /// rules that overlap are `FX-E611`; an exclusive rule that overlaps any other mod's rule
    /// is reported too.
    #[serde(default)]
    pub exclusive: bool,
}

/// A compiled rule from one mod.
#[derive(Debug, Clone)]
pub struct Rule {
    /// Full rule ID, `<mod_id>:<id>`.
    pub full_id: String,
    /// Mod that declared it.
    pub mod_id: String,
    /// Position of the mod in the load order.
    pub load_index: usize,
    /// Position of the rule in its file.
    pub order: usize,
    /// Explicit priority.
    pub priority: i32,
    /// Compiled `when`.
    pub when: CompiledCondition,
    /// Source `when`, for checks and explain.
    pub source: Condition,
    /// Weighted values.
    pub picks: Vec<(String, f64)>,
    /// Exclusive claim.
    pub exclusive: bool,
}

impl Rule {
    /// Compiles a rule spec from `mod_id`.
    #[must_use]
    pub fn compile(
        spec: &RuleSpec,
        mod_id: &str,
        load_index: usize,
        order: usize,
        tags: &mut TagInterner,
    ) -> Self {
        let full_id = format!("{mod_id}:{}", spec.id);
        let source = spec.when.clone().unwrap_or_else(Condition::match_all);
        Self {
            when: CompiledCondition::compile(&source, &full_id, tags),
            full_id,
            mod_id: mod_id.to_owned(),
            load_index,
            order,
            priority: spec.priority,
            source,
            picks: spec
                .pick
                .iter()
                .map(|p| (p.value.clone(), p.weight))
                .collect(),
            exclusive: spec.exclusive,
        }
    }

    /// Specificity of the rule's condition.
    #[must_use]
    pub fn specificity(&self) -> Specificity {
        self.when.specificity()
    }

    /// Orders two rules winner-first.
    #[must_use]
    pub fn winner_order(a: &Self, b: &Self) -> Ordering {
        b.priority
            .cmp(&a.priority)
            .then_with(|| b.specificity().cmp(&a.specificity()))
            .then_with(|| b.load_index.cmp(&a.load_index))
            .then_with(|| a.order.cmp(&b.order))
    }

    /// Why `self` beats `other`, in words.
    #[must_use]
    pub fn beats_because(&self, other: &Self) -> String {
        if self.priority != other.priority {
            format!(
                "higher priority ({} over {})",
                self.priority, other.priority
            )
        } else if self.specificity() != other.specificity() {
            format!(
                "more specific ({} over {})",
                self.specificity().as_str(),
                other.specificity().as_str()
            )
        } else if self.load_index != other.load_index {
            "later in the load order".to_owned()
        } else {
            "earlier in the same file".to_owned()
        }
    }

    /// Draws this rule's value for an actor. `allowed` can veto values (unknown packages, the
    /// variant cap); vetoed values do not take part in the draw.
    #[must_use]
    pub fn pick(&self, actor: u64, seed: u64, allowed: impl Fn(&str) -> bool) -> Option<&str> {
        let picks: Vec<(&str, f64)> = self
            .picks
            .iter()
            .map(|(v, w)| (v.as_str(), if allowed(v) { *w } else { 0.0 }))
            .collect();
        let h = stable::draw(actor, self.when.rule_hash(), seed, u64::MAX);
        stable::weighted_index(picks.iter().map(|(_, w)| *w), h).map(|i| picks[i].0)
    }
}

/// An ordered collection of compiled rules for one registry.
#[derive(Debug, Clone, Default)]
pub struct RuleSet {
    rules: Vec<Rule>,
    reads_equipment: bool,
}

impl RuleSet {
    /// An empty set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a rule.
    pub fn push(&mut self, rule: Rule) {
        self.reads_equipment |= rule.when.reads_equipment();
        self.rules.push(rule);
    }

    /// Every rule, in declaration order.
    #[must_use]
    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    /// `true` when any rule reads equipment.
    #[must_use]
    pub const fn reads_equipment(&self) -> bool {
        self.reads_equipment
    }

    /// Rules matching the actor, winner first.
    #[must_use]
    pub fn matching(&self, ctx: &EvalCtx<'_>) -> Vec<&Rule> {
        let mut hits: Vec<&Rule> = self.rules.iter().filter(|r| r.when.eval(ctx)).collect();
        hits.sort_by(|a, b| Rule::winner_order(a, b));
        hits
    }
}

/// Where a decision came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionSource {
    /// The user's exclusion list kept every registry away.
    Excluded,
    /// An explicit assignment (`fablex.bodies.assign`).
    Explicit,
    /// A distribution rule.
    Rule,
    /// The game's own (nothing applies, or a fallback).
    Vanilla,
}

/// Something that lost to the winner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Loser {
    /// Value it would have chosen, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// Mod behind it.
    pub mod_id: String,
    /// Rule ID, for rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,
    /// Why it lost.
    pub why: String,
}

/// The result of one registry for one actor, with its reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    /// Registry name, such as `body`.
    pub registry: String,
    /// Chosen value; `None` is the game's own.
    #[serde(default)]
    pub value: Option<String>,
    /// Where it came from.
    pub source: DecisionSource,
    /// Mod behind the value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_mod: Option<String>,
    /// Rule behind the value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,
    /// Why, in words.
    pub reason: String,
    /// A diagnostic code that applies (`FX-W604`, `FX-W612`, `FX-I613`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// What lost, winner's closest rival first.
    #[serde(default)]
    pub losers: Vec<Loser>,
}

impl Decision {
    /// The game's own value, for `reason`.
    #[must_use]
    pub fn vanilla(registry: &str, reason: impl Into<String>) -> Self {
        Self {
            registry: registry.to_owned(),
            value: None,
            source: DecisionSource::Vanilla,
            source_mod: None,
            rule_id: None,
            reason: reason.into(),
            code: None,
            losers: Vec::new(),
        }
    }

    /// One line for the console.
    #[must_use]
    pub fn summary(&self) -> String {
        let value = self.value.as_deref().unwrap_or("vanilla");
        let mut s = format!("{}: {value}", self.registry);
        match (&self.source_mod, &self.rule_id) {
            (Some(m), Some(r)) => s.push_str(&format!(" (mod {m}, rule {r})")),
            (Some(m), None) => s.push_str(&format!(" (mod {m})")),
            _ => {}
        }
        s.push_str(&format!(" - {}", self.reason));
        if let Some(code) = &self.code {
            s.push_str(&format!(" [{code}]"));
        }
        s
    }
}
