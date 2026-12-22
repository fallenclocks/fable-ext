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
//! losers and the reason, which feeds conflict reporting and `actor explain`. The words for why
//! a rule lost are written only when someone asks ([`Loser::why`]).

use std::borrow::Cow;
use std::cmp::Ordering;
use std::sync::Arc;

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
        #[cfg(test)]
        tests::EXPLANATIONS.with(|n| n.set(n.get() + 1));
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
    rules: Vec<Arc<Rule>>,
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
        self.rules.push(Arc::new(rule));
    }

    /// Every rule, in declaration order.
    #[must_use]
    pub fn rules(&self) -> &[Arc<Rule>] {
        &self.rules
    }

    /// `true` when any rule reads equipment.
    #[must_use]
    pub const fn reads_equipment(&self) -> bool {
        self.reads_equipment
    }

    /// Rules matching the actor, winner first.
    #[must_use]
    pub fn matching(&self, ctx: &EvalCtx<'_>) -> Vec<&Arc<Rule>> {
        let mut hits: Vec<&Arc<Rule>> = self.rules.iter().filter(|r| r.when.eval(ctx)).collect();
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

/// Something that lost to the winner. Losing rules are held by reference, and why they lost is
/// put into words only by [`Self::why`]: a busy rule set has hundreds of them per actor, and
/// nobody reads most of them. The rules are the ones the decision was made with, so the answer
/// does not change when the data is reloaded.
#[derive(Debug, Clone)]
pub struct Loser(LoserKind);

#[derive(Debug, Clone)]
enum LoserKind {
    /// A rule beaten by another rule.
    Beaten { rule: Arc<Rule>, winner: Arc<Rule> },
    /// A rule that did not take part, for a fixed reason.
    Rule { rule: Arc<Rule>, why: &'static str },
    /// Anything else, already in words.
    Told {
        value: Option<String>,
        mod_id: String,
        rule: Option<Arc<Rule>>,
        why: String,
    },
}

impl Loser {
    /// `rule` lost to `winner` in the winner order.
    #[must_use]
    pub fn beaten(rule: &Arc<Rule>, winner: &Arc<Rule>) -> Self {
        Self(LoserKind::Beaten {
            rule: Arc::clone(rule),
            winner: Arc::clone(winner),
        })
    }

    /// `rule` lost for a reason that is the same for every rule.
    #[must_use]
    pub fn rule(rule: &Arc<Rule>, why: &'static str) -> Self {
        Self(LoserKind::Rule {
            rule: Arc::clone(rule),
            why,
        })
    }

    /// A rule's chosen `value` could not be used.
    #[must_use]
    pub fn choice(rule: &Arc<Rule>, value: &str, why: String) -> Self {
        Self(LoserKind::Told {
            value: Some(value.to_owned()),
            mod_id: rule.mod_id.clone(),
            rule: Some(Arc::clone(rule)),
            why,
        })
    }

    /// An explicit assignment by `mod_id` lost.
    #[must_use]
    pub fn assignment(mod_id: &str, value: &str, why: String) -> Self {
        Self(LoserKind::Told {
            value: Some(value.to_owned()),
            mod_id: mod_id.to_owned(),
            rule: None,
            why,
        })
    }

    fn losing_rule(&self) -> Option<&Rule> {
        match &self.0 {
            LoserKind::Beaten { rule, .. } | LoserKind::Rule { rule, .. } => Some(rule),
            LoserKind::Told { rule, .. } => rule.as_deref(),
        }
    }

    /// Value it would have chosen, if known.
    #[must_use]
    pub fn value(&self) -> Option<&str> {
        match &self.0 {
            LoserKind::Told { value, .. } => value.as_deref(),
            _ => None,
        }
    }

    /// Mod behind it.
    #[must_use]
    pub fn mod_id(&self) -> &str {
        match &self.0 {
            LoserKind::Told { mod_id, .. } => mod_id,
            LoserKind::Beaten { rule, .. } | LoserKind::Rule { rule, .. } => &rule.mod_id,
        }
    }

    /// Rule ID, for rules.
    #[must_use]
    pub fn rule_id(&self) -> Option<&str> {
        self.losing_rule().map(|r| r.full_id.as_str())
    }

    /// Why it lost, in words.
    #[must_use]
    pub fn why(&self) -> Cow<'_, str> {
        match &self.0 {
            LoserKind::Beaten { rule, winner } => format!(
                "rule {} wins: {}",
                winner.full_id,
                winner.beats_because(rule)
            )
            .into(),
            LoserKind::Rule { why, .. } => (*why).into(),
            LoserKind::Told { why, .. } => why.as_str().into(),
        }
    }
}

impl PartialEq for Loser {
    fn eq(&self, other: &Self) -> bool {
        self.value() == other.value()
            && self.mod_id() == other.mod_id()
            && self.rule_id() == other.rule_id()
            && self.why() == other.why()
    }
}

impl Eq for Loser {}

impl Serialize for Loser {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Fields<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            value: Option<&'a str>,
            mod_id: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            rule_id: Option<&'a str>,
            why: Cow<'a, str>,
        }
        Fields {
            value: self.value(),
            mod_id: self.mod_id(),
            rule_id: self.rule_id(),
            why: self.why(),
        }
        .serialize(serializer)
    }
}

fn serialize_losers<S: serde::Serializer>(
    losers: &Arc<[Loser]>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(losers.iter())
}

/// The result of one registry for one actor, with its reason. Cheap to clone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Decision {
    /// Registry name, such as `body`.
    pub registry: String,
    /// Chosen value; `None` is the game's own.
    pub value: Option<String>,
    /// Where it came from.
    pub source: DecisionSource,
    /// Mod behind the value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_mod: Option<String>,
    /// Rule behind the value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,
    /// Why, in words.
    pub reason: String,
    /// A diagnostic code that applies (`FX-W604`, `FX-W612`, `FX-I613`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// What lost, winner's closest rival first.
    #[serde(serialize_with = "serialize_losers")]
    pub losers: Arc<[Loser]>,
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
            losers: Arc::new([]),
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

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    thread_local! {
        /// Explanations put into words on this thread.
        pub(super) static EXPLANATIONS: Cell<usize> = const { Cell::new(0) };
    }

    fn rule(id: &str, priority: i32, order: usize) -> Arc<Rule> {
        let spec: RuleSpec = serde_json::from_value(serde_json::json!({
            "id": id, "priority": priority, "pick": [{ "value": "m:a" }]
        }))
        .unwrap();
        let mut tags = TagInterner::default();
        Arc::new(Rule::compile(&spec, "m", 0, order, &mut tags))
    }

    #[test]
    fn losing_rules_are_explained_only_when_asked() {
        let mut registry = crate::bodies::BodyRegistry::default();
        registry.packages.insert(
            "m:a".into(),
            crate::bodies::ResolvedPackage {
                def: serde_json::from_value(serde_json::json!({
                    "id": "m:a", "family": "m:f", "mesh": "a.modelbin"
                }))
                .unwrap(),
                mod_id: "m".into(),
                mesh_vpath: fablex_bridge_api::VPath::normalize("a.modelbin").unwrap(),
                files: Vec::new(),
            },
        );
        let rules: Vec<Arc<Rule>> = (0..300).map(|i| rule(&format!("r{i}"), 0, i)).collect();
        let matching: Vec<&Arc<Rule>> = rules.iter().collect();
        let actor = crate::bodies::BodyActor {
            actor: 1,
            area: "",
            equipped: &[],
            excluded_by: None,
        };
        EXPLANATIONS.with(|n| n.set(0));
        let d = crate::bodies::resolve_body(&registry, &actor, &matching, &[], None, 0);
        let copy = d.clone();
        assert_eq!(d.rule_id.as_deref(), Some("m:r0"));
        assert_eq!(copy.losers.len(), 299);
        assert_eq!(copy.losers[0].rule_id(), Some("m:r1"));
        assert_eq!(EXPLANATIONS.with(Cell::get), 0);

        // The rule set may be reloaded in between; the explanation is about this decision.
        drop(rules);
        assert_eq!(
            serde_json::to_value(&copy.losers[0]).unwrap(),
            serde_json::json!({
                "mod_id": "m",
                "rule_id": "m:r1",
                "why": "rule m:r0 wins: earlier in the same file",
            })
        );
        assert_eq!(EXPLANATIONS.with(Cell::get), 1);
        assert_eq!(copy, d);
    }

    #[test]
    fn a_beaten_rule_names_the_deciding_difference() {
        let (low, high) = (rule("low", 1, 0), rule("high", 5, 1));
        assert_eq!(
            Loser::beaten(&low, &high).why(),
            "rule m:high wins: higher priority (5 over 1)"
        );
    }
}
