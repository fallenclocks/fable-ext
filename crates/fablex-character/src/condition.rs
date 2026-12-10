//! The shared condition format, used by body distribution now and by attachment visibility,
//! material rules and animation replacement later.
//!
//! A condition is JSON: an object with exactly one key.
//!
//! | Form | True when |
//! |---|---|
//! | `{"all": [c, ...]}` | every condition is true (empty: true) |
//! | `{"any": [c, ...]}` | at least one is true (empty: false) |
//! | `{"not": c}` | `c` is false |
//! | `{"tag": "mod:t"}` | the actor has the tag (attached to its template, or built in) |
//! | `{"template": "id"}` or `{"template": ["a", "b"]}` | the actor's template is one of them |
//! | `{"fact": {"species": "human", "age_class": ["adult"]}}` | every named fact has one of the values |
//! | `{"wearing_tag": "mod:t"}` | an equipped item carries the tag |
//! | `{"chance": 0.25}` | a stable draw for (actor, rule, save) is below the value |
//! | `{"custom": {"type": "mod:name", "args": {...}}}` | a registered native condition says so |
//!
//! Conditions compile once at boot to a flat program over interned IDs
//! ([`CompiledCondition`]); evaluation walks it without allocating.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::sync::Arc;

use fablex_bridge_api::ActorFacts;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::stable;
use crate::tags::{TagId, TagInterner, TagSet};

/// One condition, as written in a data file.
#[derive(Debug, Clone, PartialEq)]
pub enum Condition {
    /// Every child is true.
    All(Vec<Condition>),
    /// At least one child is true.
    Any(Vec<Condition>),
    /// The child is false.
    Not(Box<Condition>),
    /// The actor has this tag.
    Tag(String),
    /// The actor's template is one of these.
    Template(Vec<String>),
    /// Every named fact has one of its listed values.
    Fact(Vec<(String, Vec<String>)>),
    /// An equipped item carries this tag.
    WearingTag(String),
    /// A stable draw is below this probability.
    Chance(f64),
    /// A condition registered by a native plugin.
    Custom {
        /// Namespaced type, `<mod_id>:<name>`.
        ty: String,
        /// Arguments passed to the condition as JSON.
        args: Value,
    },
}

/// How specific a rule's condition is. Higher wins ties on priority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Specificity {
    /// Matches every actor.
    MatchAll,
    /// Reads facts (or a custom condition).
    Fact,
    /// Reads tags.
    Tag,
    /// Names templates.
    Template,
}

impl Specificity {
    /// Lowercase name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MatchAll => "match_all",
            Self::Fact => "fact",
            Self::Tag => "tag",
            Self::Template => "template",
        }
    }
}

fn string_list(v: &Value, what: &str) -> Result<Vec<String>, String> {
    match v {
        Value::String(s) => Ok(vec![s.clone()]),
        Value::Array(items) if !items.is_empty() => items
            .iter()
            .map(|i| {
                i.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| format!("{what}: every entry must be a string"))
            })
            .collect(),
        _ => Err(format!(
            "{what}: expected a string or a non-empty list of strings"
        )),
    }
}

impl Condition {
    /// The condition that matches everything (`{"all": []}`).
    #[must_use]
    pub const fn match_all() -> Self {
        Self::All(Vec::new())
    }

    /// Parses a condition from JSON.
    pub fn from_json(v: &Value) -> Result<Self, String> {
        let Value::Object(map) = v else {
            return Err("a condition must be a JSON object with one key".to_owned());
        };
        if map.len() != 1 {
            return Err(format!(
                "a condition must have exactly one key, found {}",
                map.len()
            ));
        }
        let (key, val) = map.iter().next().expect("one entry");
        match key.as_str() {
            "all" | "any" => {
                let Value::Array(items) = val else {
                    return Err(format!("'{key}' takes a list of conditions"));
                };
                let children = items
                    .iter()
                    .map(Self::from_json)
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(if key == "all" {
                    Self::All(children)
                } else {
                    Self::Any(children)
                })
            }
            "not" => Ok(Self::Not(Box::new(Self::from_json(val)?))),
            "tag" | "wearing_tag" => {
                let tag = val
                    .as_str()
                    .ok_or_else(|| format!("'{key}' takes a tag name"))?;
                crate::ids::split_namespaced(tag)?;
                Ok(if key == "tag" {
                    Self::Tag(tag.to_owned())
                } else {
                    Self::WearingTag(tag.to_owned())
                })
            }
            "template" => Ok(Self::Template(string_list(val, "template")?)),
            "fact" => {
                let Value::Object(facts) = val else {
                    return Err("'fact' takes an object of fact names to values".to_owned());
                };
                if facts.is_empty() {
                    return Err("'fact' needs at least one fact".to_owned());
                }
                let mut out = Vec::new();
                for (name, values) in facts {
                    if !ActorFacts::FACT_NAMES.contains(&name.as_str()) {
                        return Err(format!(
                            "unknown fact '{name}' (known: {})",
                            ActorFacts::FACT_NAMES.join(", ")
                        ));
                    }
                    out.push((name.clone(), string_list(values, &format!("fact '{name}'"))?));
                }
                Ok(Self::Fact(out))
            }
            "chance" => {
                let p = val
                    .as_f64()
                    .filter(|p| (0.0..=1.0).contains(p))
                    .ok_or("'chance' takes a number from 0 to 1")?;
                Ok(Self::Chance(p))
            }
            "custom" => {
                let Value::Object(c) = val else {
                    return Err("'custom' takes {\"type\": \"mod:name\", \"args\": ...}".to_owned());
                };
                let ty = c
                    .get("type")
                    .and_then(Value::as_str)
                    .ok_or("'custom' needs a 'type'")?;
                crate::ids::split_namespaced(ty)?;
                if let Some(extra) = c.keys().find(|k| *k != "type" && *k != "args") {
                    return Err(format!("'custom' has an unknown key '{extra}'"));
                }
                Ok(Self::Custom {
                    ty: ty.to_owned(),
                    args: c.get("args").cloned().unwrap_or(Value::Null),
                })
            }
            other => Err(format!(
                "unknown condition '{other}' (known: all, any, not, tag, template, fact, wearing_tag, chance, custom)"
            )),
        }
    }

    /// Writes the condition back as JSON.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        match self {
            Self::All(c) => {
                m.insert("all".into(), c.iter().map(Self::to_json).collect());
            }
            Self::Any(c) => {
                m.insert("any".into(), c.iter().map(Self::to_json).collect());
            }
            Self::Not(c) => {
                m.insert("not".into(), c.to_json());
            }
            Self::Tag(t) => {
                m.insert("tag".into(), t.clone().into());
            }
            Self::WearingTag(t) => {
                m.insert("wearing_tag".into(), t.clone().into());
            }
            Self::Template(t) => {
                m.insert("template".into(), t.clone().into());
            }
            Self::Fact(f) => {
                let inner: Map<String, Value> = f
                    .iter()
                    .map(|(k, v)| (k.clone(), Value::from(v.clone())))
                    .collect();
                m.insert("fact".into(), Value::Object(inner));
            }
            Self::Chance(p) => {
                m.insert("chance".into(), (*p).into());
            }
            Self::Custom { ty, args } => {
                let mut c = Map::new();
                c.insert("type".into(), ty.clone().into());
                if !args.is_null() {
                    c.insert("args".into(), args.clone());
                }
                m.insert("custom".into(), Value::Object(c));
            }
        }
        Value::Object(m)
    }

    /// The most specific kind of leaf in the condition.
    #[must_use]
    pub fn specificity(&self) -> Specificity {
        match self {
            Self::All(c) | Self::Any(c) => c
                .iter()
                .map(Self::specificity)
                .max()
                .unwrap_or(Specificity::MatchAll),
            Self::Not(c) => c.specificity(),
            Self::Template(_) => Specificity::Template,
            Self::Tag(_) | Self::WearingTag(_) => Specificity::Tag,
            Self::Fact(_) | Self::Custom { .. } => Specificity::Fact,
            Self::Chance(_) => Specificity::MatchAll,
        }
    }

    /// `true` when the result can change with the actor's equipment (`wearing_tag`, or a
    /// `core:covers.*` tag).
    #[must_use]
    pub fn reads_equipment(&self) -> bool {
        match self {
            Self::All(c) | Self::Any(c) => c.iter().any(Self::reads_equipment),
            Self::Not(c) => c.reads_equipment(),
            Self::WearingTag(_) => true,
            Self::Tag(t) => t.starts_with("core:covers."),
            _ => false,
        }
    }

    /// Visits every leaf.
    pub fn for_each_leaf(&self, f: &mut impl FnMut(&Self)) {
        match self {
            Self::All(c) | Self::Any(c) => c.iter().for_each(|c| c.for_each_leaf(f)),
            Self::Not(c) => c.for_each_leaf(f),
            leaf => f(leaf),
        }
    }

    /// Templates and tags the condition requires positively (outside any `not`), for static
    /// overlap detection. `None` means "can match any actor".
    #[must_use]
    pub fn anchors(&self) -> Option<(BTreeSet<String>, BTreeSet<String>)> {
        let mut templates = BTreeSet::new();
        let mut tags = BTreeSet::new();
        fn walk(c: &Condition, t: &mut BTreeSet<String>, g: &mut BTreeSet<String>) {
            match c {
                Condition::All(cs) | Condition::Any(cs) => cs.iter().for_each(|c| walk(c, t, g)),
                Condition::Template(ids) => t.extend(ids.iter().cloned()),
                Condition::Tag(tag) => {
                    g.insert(tag.clone());
                }
                _ => {}
            }
        }
        walk(self, &mut templates, &mut tags);
        (!templates.is_empty() || !tags.is_empty()).then_some((templates, tags))
    }

    /// Reference evaluator over tag names, without compiling. Used by tests to check the
    /// compiled program; `salt` numbering matches [`CompiledCondition`] (pre-order index).
    #[must_use]
    pub fn eval_naive(&self, ctx: &NaiveCtx<'_>) -> bool {
        let mut idx = 0u32;
        self.naive(ctx, &mut idx)
    }

    fn naive(&self, ctx: &NaiveCtx<'_>, idx: &mut u32) -> bool {
        let me = *idx;
        *idx += 1;
        match self {
            // Every child is visited so pre-order numbering matches the compiled program.
            Self::All(c) => c.iter().map(|c| c.naive(ctx, idx)).fold(true, |a, b| a & b),
            Self::Any(c) => c
                .iter()
                .map(|c| c.naive(ctx, idx))
                .fold(false, |a, b| a | b),
            Self::Not(c) => !c.naive(ctx, idx),
            Self::Tag(t) => ctx.tags.contains(t),
            Self::WearingTag(t) => ctx.worn.contains(t),
            Self::Template(ids) => ids.contains(&ctx.facts.template_id),
            Self::Fact(fs) => fs
                .iter()
                .all(|(n, vs)| ctx.facts.fact(n).is_some_and(|v| vs.iter().any(|x| x == v))),
            Self::Chance(p) => {
                stable::unit(stable::draw(
                    ctx.actor,
                    ctx.rule_hash,
                    ctx.seed,
                    u64::from(me),
                )) < *p
            }
            Self::Custom { ty, args } => ctx.custom.get(ty).is_some_and(|f| f(ctx.facts, args)),
        }
    }
}

impl Serialize for Condition {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.to_json().serialize(s)
    }
}

impl<'de> Deserialize<'de> for Condition {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Self::from_json(&v).map_err(serde::de::Error::custom)
    }
}

/// A native condition: pure and fast, called with the actor's facts and the rule's `args`.
pub type CustomConditionFn = Arc<dyn Fn(&ActorFacts, &Value) -> bool + Send + Sync>;

/// Native conditions registered by plugins, by namespaced type.
#[derive(Clone, Default)]
pub struct CustomConditions(HashMap<String, CustomConditionFn>);

impl fmt::Debug for CustomConditions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut names: Vec<&String> = self.0.keys().collect();
        names.sort();
        f.debug_tuple("CustomConditions").field(&names).finish()
    }
}

impl CustomConditions {
    /// No conditions.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `ty` (`<mod_id>:<name>`). Returns `false` if the name is invalid or taken.
    pub fn register(&mut self, ty: &str, f: CustomConditionFn) -> bool {
        if crate::ids::split_namespaced(ty).is_err() || self.0.contains_key(ty) {
            return false;
        }
        self.0.insert(ty.to_owned(), f);
        true
    }

    /// The condition named `ty`.
    #[must_use]
    pub fn get(&self, ty: &str) -> Option<&CustomConditionFn> {
        self.0.get(ty)
    }

    /// `true` when `ty` is registered.
    #[must_use]
    pub fn contains(&self, ty: &str) -> bool {
        self.0.contains_key(ty)
    }
}

/// Inputs of [`Condition::eval_naive`].
#[derive(Debug)]
pub struct NaiveCtx<'a> {
    /// Facts.
    pub facts: &'a ActorFacts,
    /// Actor tag names.
    pub tags: &'a BTreeSet<String>,
    /// Tags of equipped items.
    pub worn: &'a BTreeSet<String>,
    /// Persistent actor ID.
    pub actor: u64,
    /// Hash of the rule ID.
    pub rule_hash: u64,
    /// Per-save seed.
    pub seed: u64,
    /// Custom conditions.
    pub custom: &'a CustomConditions,
}

/// Inputs of [`CompiledCondition::eval`].
#[derive(Debug, Clone, Copy)]
pub struct EvalCtx<'a> {
    /// Facts.
    pub facts: &'a ActorFacts,
    /// Actor tags (template tags and built-ins).
    pub tags: &'a TagSet,
    /// Tags of equipped items.
    pub worn: &'a TagSet,
    /// Persistent actor ID.
    pub actor: u64,
    /// Per-save seed.
    pub seed: u64,
    /// Custom conditions.
    pub custom: &'a CustomConditions,
}

#[derive(Debug, Clone, Copy)]
enum Node {
    All { start: u32, len: u32 },
    Any { start: u32, len: u32 },
    Not(u32),
    Tag(Option<TagId>),
    WearingTag(Option<TagId>),
    Template { start: u32, len: u32 },
    Fact { start: u32, len: u32 },
    Chance(f64),
    Custom(u32),
}

/// A condition compiled to a flat program over interned IDs.
#[derive(Debug, Clone)]
pub struct CompiledCondition {
    nodes: Vec<Node>,
    children: Vec<u32>,
    strings: Vec<String>,
    /// `(fact name, start, len)` into `strings`.
    facts: Vec<(String, u32, u32)>,
    custom: Vec<(String, Value)>,
    rule_hash: u64,
    reads_equipment: bool,
    specificity: Specificity,
}

impl CompiledCondition {
    /// Compiles `cond` for the rule `rule_id`. Tags are interned into `tags`; tags that are
    /// never attached or built in simply never match.
    #[must_use]
    pub fn compile(cond: &Condition, rule_id: &str, tags: &mut TagInterner) -> Self {
        let mut out = Self {
            nodes: Vec::new(),
            children: Vec::new(),
            strings: Vec::new(),
            facts: Vec::new(),
            custom: Vec::new(),
            rule_hash: stable::fnv1a(rule_id.as_bytes()),
            reads_equipment: cond.reads_equipment(),
            specificity: cond.specificity(),
        };
        out.push(cond, tags);
        out
    }

    fn push(&mut self, cond: &Condition, tags: &mut TagInterner) -> u32 {
        let me = self.nodes.len() as u32;
        self.nodes.push(Node::Chance(0.0)); // placeholder, set below
        let node = match cond {
            Condition::All(c) | Condition::Any(c) => {
                let kids: Vec<u32> = c.iter().map(|c| self.push(c, tags)).collect();
                let start = self.children.len() as u32;
                self.children.extend(kids);
                let len = c.len() as u32;
                if matches!(cond, Condition::All(_)) {
                    Node::All { start, len }
                } else {
                    Node::Any { start, len }
                }
            }
            Condition::Not(c) => Node::Not(self.push(c, tags)),
            Condition::Tag(t) => Node::Tag(Some(tags.intern(t))),
            Condition::WearingTag(t) => Node::WearingTag(Some(tags.intern(t))),
            Condition::Template(ids) => {
                let start = self.strings.len() as u32;
                self.strings.extend(ids.iter().cloned());
                Node::Template {
                    start,
                    len: ids.len() as u32,
                }
            }
            Condition::Fact(fs) => {
                let start = self.facts.len() as u32;
                for (name, values) in fs {
                    let s = self.strings.len() as u32;
                    self.strings.extend(values.iter().cloned());
                    self.facts.push((name.clone(), s, values.len() as u32));
                }
                Node::Fact {
                    start,
                    len: fs.len() as u32,
                }
            }
            Condition::Chance(p) => Node::Chance(*p),
            Condition::Custom { ty, args } => {
                self.custom.push((ty.clone(), args.clone()));
                Node::Custom(self.custom.len() as u32 - 1)
            }
        };
        self.nodes[me as usize] = node;
        me
    }

    /// `true` when the condition reads equipment, so it must be re-evaluated on
    /// `actor.equipment_changed`.
    #[must_use]
    pub const fn reads_equipment(&self) -> bool {
        self.reads_equipment
    }

    /// The condition's specificity.
    #[must_use]
    pub const fn specificity(&self) -> Specificity {
        self.specificity
    }

    /// Evaluates the condition for one actor. Allocates nothing.
    #[must_use]
    pub fn eval(&self, ctx: &EvalCtx<'_>) -> bool {
        self.eval_node(0, ctx)
    }

    fn eval_node(&self, idx: u32, ctx: &EvalCtx<'_>) -> bool {
        match self.nodes[idx as usize] {
            Node::All { start, len } => self.kids(start, len).all(|k| self.eval_node(k, ctx)),
            Node::Any { start, len } => self.kids(start, len).any(|k| self.eval_node(k, ctx)),
            Node::Not(k) => !self.eval_node(k, ctx),
            Node::Tag(t) => t.is_some_and(|t| ctx.tags.contains(t)),
            Node::WearingTag(t) => t.is_some_and(|t| ctx.worn.contains(t)),
            Node::Template { start, len } => {
                self.strs(start, len).any(|s| *s == ctx.facts.template_id)
            }
            Node::Fact { start, len } => self.facts[start as usize..(start + len) as usize]
                .iter()
                .all(|(name, s, l)| {
                    ctx.facts
                        .fact(name)
                        .is_some_and(|v| self.strs(*s, *l).any(|x| x == v))
                }),
            Node::Chance(p) => {
                stable::unit(stable::draw(
                    ctx.actor,
                    self.rule_hash,
                    ctx.seed,
                    u64::from(idx),
                )) < p
            }
            Node::Custom(i) => {
                let (ty, args) = &self.custom[i as usize];
                ctx.custom.get(ty).is_some_and(|f| f(ctx.facts, args))
            }
        }
    }

    fn kids(&self, start: u32, len: u32) -> impl Iterator<Item = u32> + '_ {
        self.children[start as usize..(start + len) as usize]
            .iter()
            .copied()
    }

    fn strs(&self, start: u32, len: u32) -> impl Iterator<Item = &String> + '_ {
        self.strings[start as usize..(start + len) as usize].iter()
    }

    /// Hash of the rule ID this condition was compiled for.
    #[must_use]
    pub const fn rule_hash(&self) -> u64 {
        self.rule_hash
    }
}

/// Tag names used by a condition, grouped by how they are used (`tag` or `wearing_tag`).
#[must_use]
pub fn referenced_tags(cond: &Condition) -> BTreeMap<String, &'static str> {
    let mut out = BTreeMap::new();
    cond.for_each_leaf(&mut |leaf| match leaf {
        Condition::Tag(t) => {
            out.insert(t.clone(), "tag");
        }
        Condition::WearingTag(t) => {
            out.insert(t.clone(), "wearing_tag");
        }
        _ => {}
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use fablex_bridge_api::{ActorHandle, AgeClass, PersistentActorId};
    use serde_json::json;

    fn facts() -> ActorFacts {
        ActorFacts {
            handle: ActorHandle::new(3, 0),
            id: PersistentActorId(77),
            template_id: "guard".into(),
            body_type: "tall".into(),
            species: "human".into(),
            faction: "watch".into(),
            age_class: AgeClass::Adult,
            area: String::new(),
        }
    }

    #[test]
    fn parses_and_round_trips() {
        let v = json!({"all": [
            {"tag": "aa:x"},
            {"not": {"template": ["t1", "t2"]}},
            {"fact": {"species": "human"}},
            {"any": [{"wearing_tag": "bb:y"}, {"chance": 0.5}]},
            {"custom": {"type": "cc:z", "args": {"k": 1}}}
        ]});
        let c = Condition::from_json(&v).unwrap();
        let back = Condition::from_json(&c.to_json()).unwrap();
        assert_eq!(c, back);
        assert_eq!(c.specificity(), Specificity::Template);
        assert!(c.reads_equipment());
    }

    #[test]
    fn rejects_bad_conditions() {
        for bad in [
            json!({}),
            json!({"tag": "nonamespace"}),
            json!({"fact": {"height": "tall"}}),
            json!({"chance": 2}),
            json!({"all": [], "any": []}),
            json!({"teleport": true}),
            json!({"custom": {"type": "a:b", "extra": 1}}),
        ] {
            assert!(Condition::from_json(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn compiled_matches_simple_cases() {
        let mut interner = TagInterner::new();
        let c = Condition::from_json(&json!({"all": [
            {"tag": "aa:x"}, {"fact": {"faction": ["watch", "army"]}}, {"not": {"template": "noble"}}
        ]}))
        .unwrap();
        let cc = CompiledCondition::compile(&c, "mm:r", &mut interner);
        let x = interner.intern("aa:x");
        let custom = CustomConditions::new();
        let f = facts();
        let with = TagSet::from_ids([x]);
        let without = TagSet::new();
        let ctx = |tags| EvalCtx {
            facts: &f,
            tags,
            worn: &without,
            actor: 77,
            seed: 1,
            custom: &custom,
        };
        assert!(cc.eval(&ctx(&with)));
        assert!(!cc.eval(&ctx(&without)));
    }
}
