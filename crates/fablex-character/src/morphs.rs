//! Morph channels: declared, named body shapes that several mods drive at once.
//!
//! A mod's `character/morphs.json` (schema `schemas/character_morphs.schema.json`) declares
//! channels such as `mymod:muscle`, each with a range and a default. Any mod may then write
//! its own value to any declared channel on any actor. The core keeps every mod's value apart
//! and composes them: the channel default, plus the actor's body package
//! `shape_defaults`, plus every mod's value, clamped to the channel range. A body mod, a
//! muscle mod and a weight mod therefore add up instead of overwriting each other.
//!
//! A write may take time: the mod's value moves from where it is now to the new target over
//! `over` seconds along a curve. A new write midway starts from the current value, so nothing
//! jumps. Everything here is pure; the runtime (`fablex-script`) owns persistence, the frame
//! tick and the engine calls.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value as JsonValue};

use crate::ids::{is_own, split_namespaced};

/// Path of a mod's morph channel file, relative to the mod folder.
pub const MORPHS_FILE: &str = "character/morphs.json";

/// Per-actor co-save slug of a mod's saved morph targets (`{ "<channel>": value }`).
pub const MORPH_SLUG: &str = "fablex.morphs";

/// Longest transition a write may ask for, in seconds (one in-game day at 1:1 time is far
/// shorter; longer arcs are driven by the mod writing again).
pub const MAX_TRANSITION_SECONDS: f32 = 3600.0;

/// Smallest change the core sends to the engine. Smaller steps are folded into the next one.
pub const APPLY_EPSILON: f32 = 0.001;

fn default_max() -> f32 {
    1.0
}

/// One channel declaration in `character/morphs.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MorphChannelDef {
    /// Channel ID, `<mod_id>:<name>`, in the declaring mod's namespace. Meshes carry a morph
    /// target (shape key) of the same name, or map one to it in their sidecar.
    pub id: String,
    /// Lowest composed value.
    #[serde(default)]
    pub min: f32,
    /// Highest composed value.
    #[serde(default = "default_max")]
    pub max: f32,
    /// Value before any mod writes (added to every mod's contribution).
    #[serde(default)]
    pub default: f32,
    /// What the channel does, for other authors and `fablex.morphs.channels()`.
    #[serde(default)]
    pub description: String,
}

/// A mod's `character/morphs.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MorphsFile {
    /// JSON schema reference (ignored).
    #[serde(default, rename = "$schema", skip_serializing)]
    pub schema: Option<String>,
    /// Channels this mod declares.
    #[serde(default)]
    pub channels: Vec<MorphChannelDef>,
}

/// A declared channel and the mod that declared it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MorphChannel {
    /// Declaring mod.
    pub mod_id: String,
    /// The declaration.
    #[serde(flatten)]
    pub def: MorphChannelDef,
}

impl MorphChannel {
    /// Clamps a value to the channel range.
    #[must_use]
    pub fn clamp(&self, v: f32) -> f32 {
        v.clamp(self.def.min, self.def.max)
    }
}

/// Every declared channel, by ID.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MorphRegistry {
    /// Channels by ID.
    pub channels: BTreeMap<String, MorphChannel>,
}

impl MorphRegistry {
    /// Looks up a channel.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&MorphChannel> {
        self.channels.get(id)
    }

    /// Number of channels.
    #[must_use]
    pub fn len(&self) -> usize {
        self.channels.len()
    }

    /// `true` when no mod declares a channel.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.channels.is_empty()
    }

    /// Checks one declaration from `mod_id`. `Err` carries why it is refused.
    pub fn check_def(&self, def: &MorphChannelDef, mod_id: &str) -> Result<(), String> {
        split_namespaced(&def.id)?;
        if !is_own(&def.id, mod_id) {
            return Err(format!(
                "'{}' must be in the mod's own namespace ('{mod_id}:<name>')",
                def.id
            ));
        }
        if self.channels.contains_key(&def.id) {
            return Err(format!("channel '{}' is declared twice", def.id));
        }
        if !(def.min.is_finite() && def.max.is_finite() && def.default.is_finite()) {
            return Err(format!(
                "'{}': min, max and default must be numbers",
                def.id
            ));
        }
        if def.min >= def.max {
            return Err(format!(
                "'{}': min ({}) must be below max ({})",
                def.id, def.min, def.max
            ));
        }
        if def.default < def.min || def.default > def.max {
            return Err(format!(
                "'{}': default ({}) must be within min..max ({}..{})",
                def.id, def.default, def.min, def.max
            ));
        }
        Ok(())
    }

    /// Adds a checked declaration.
    pub fn insert(&mut self, def: MorphChannelDef, mod_id: &str) {
        self.channels.insert(
            def.id.clone(),
            MorphChannel {
                mod_id: mod_id.to_owned(),
                def,
            },
        );
    }
}

/// How a value moves during a transition.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MorphCurve {
    /// Constant speed.
    Linear,
    /// Eases in and out (smoothstep), the default: no visible start or stop.
    #[default]
    Smooth,
}

impl MorphCurve {
    /// Parses `linear` or `smooth`.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "linear" => Some(Self::Linear),
            "smooth" => Some(Self::Smooth),
            _ => None,
        }
    }

    /// The curve's name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Smooth => "smooth",
        }
    }

    fn ease(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Self::Linear => t,
            Self::Smooth => t * t * (3.0 - 2.0 * t),
        }
    }
}

/// One write: a target, how long to get there, and whether it is saved.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MorphWrite {
    /// Target value of this mod's contribution.
    pub value: f32,
    /// Seconds to reach it (0 = at once).
    pub over: f32,
    /// Transition curve.
    pub curve: MorphCurve,
    /// Saved in the per-actor co-save (`false`: this session only).
    pub save: bool,
}

impl MorphWrite {
    /// An instant, saved write.
    #[must_use]
    pub const fn instant(value: f32) -> Self {
        Self {
            value,
            over: 0.0,
            curve: MorphCurve::Smooth,
            save: true,
        }
    }

    /// Checks the numbers. `Err` says what is wrong.
    pub fn validate(&self) -> Result<(), String> {
        if !self.value.is_finite() {
            return Err("value must be a finite number".to_owned());
        }
        if !self.over.is_finite() || self.over < 0.0 {
            return Err("over must be 0 or more seconds".to_owned());
        }
        if self.over > MAX_TRANSITION_SECONDS {
            return Err(format!(
                "over must be at most {MAX_TRANSITION_SECONDS} seconds; write again for longer arcs"
            ));
        }
        Ok(())
    }
}

/// One mod's value on one channel of one actor.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Contribution {
    from: f32,
    to: f32,
    elapsed: f32,
    duration: f32,
    curve: MorphCurve,
    /// Saved in the co-save.
    pub save: bool,
}

impl Contribution {
    /// An instant contribution.
    #[must_use]
    pub const fn at(value: f32, save: bool) -> Self {
        Self {
            from: value,
            to: value,
            elapsed: 0.0,
            duration: 0.0,
            curve: MorphCurve::Smooth,
            save,
        }
    }

    /// The value now.
    #[must_use]
    pub fn current(&self) -> f32 {
        if self.duration <= 0.0 || self.elapsed >= self.duration {
            return self.to;
        }
        let k = self.curve.ease(self.elapsed / self.duration);
        self.from + (self.to - self.from) * k
    }

    /// The value it is heading for.
    #[must_use]
    pub const fn target(&self) -> f32 {
        self.to
    }

    /// `true` while a transition is running.
    #[must_use]
    pub fn moving(&self) -> bool {
        self.duration > 0.0 && self.elapsed < self.duration
    }

    /// Seconds left in the transition.
    #[must_use]
    pub fn remaining(&self) -> f32 {
        if self.moving() {
            self.duration - self.elapsed
        } else {
            0.0
        }
    }

    /// Starts a new transition from the current value.
    pub fn retarget(&mut self, w: &MorphWrite) {
        let now = self.current();
        *self = Self {
            from: now,
            to: w.value,
            elapsed: 0.0,
            duration: w.over,
            curve: w.curve,
            save: w.save,
        };
    }

    /// Advances time. Returns `true` if the value changed.
    pub fn advance(&mut self, dt: f32) -> bool {
        if !self.moving() {
            return false;
        }
        let before = self.current();
        self.elapsed = (self.elapsed + dt.max(0.0)).min(self.duration);
        (self.current() - before).abs() > f32::EPSILON || !self.moving()
    }
}

/// Every mod's contributions on one actor: channel, then mod.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ActorMorphs {
    channels: BTreeMap<String, BTreeMap<String, Contribution>>,
}

impl ActorMorphs {
    /// Writes `mod_id`'s value on `channel`, starting a transition when `w.over > 0`.
    pub fn set(&mut self, mod_id: &str, channel: &str, w: &MorphWrite) {
        let mods = self.channels.entry(channel.to_owned()).or_default();
        match mods.get_mut(mod_id) {
            Some(c) => c.retarget(w),
            None if w.over > 0.0 => {
                // A first write fades in from "no contribution", which is 0.
                let mut c = Contribution::at(0.0, w.save);
                c.retarget(w);
                mods.insert(mod_id.to_owned(), c);
            }
            None => {
                mods.insert(mod_id.to_owned(), Contribution::at(w.value, w.save));
            }
        }
    }

    /// Inserts a saved value without a transition, unless the mod already has one (used when
    /// loading the co-save: what happened this session wins).
    pub fn hydrate(&mut self, mod_id: &str, channel: &str, value: f32) {
        self.channels
            .entry(channel.to_owned())
            .or_default()
            .entry(mod_id.to_owned())
            .or_insert(Contribution::at(value, true));
    }

    /// `mod_id`'s contribution on `channel`.
    #[must_use]
    pub fn get(&self, mod_id: &str, channel: &str) -> Option<&Contribution> {
        self.channels.get(channel)?.get(mod_id)
    }

    /// Removes `mod_id`'s contribution on `channel`, or on every channel when `None`.
    /// Returns the channels it removed.
    pub fn clear(&mut self, mod_id: &str, channel: Option<&str>) -> Vec<String> {
        let mut removed = Vec::new();
        for (ch, mods) in &mut self.channels {
            if channel.is_some_and(|c| c != ch) {
                continue;
            }
            if mods.remove(mod_id).is_some() {
                removed.push(ch.clone());
            }
        }
        self.channels.retain(|_, m| !m.is_empty());
        removed
    }

    /// Advances every transition. Returns `true` if any value changed.
    pub fn advance(&mut self, dt: f32) -> bool {
        let mut changed = false;
        for mods in self.channels.values_mut() {
            for c in mods.values_mut() {
                changed |= c.advance(dt);
            }
        }
        changed
    }

    /// `true` while any transition runs.
    #[must_use]
    pub fn moving(&self) -> bool {
        self.channels
            .values()
            .any(|m| m.values().any(Contribution::moving))
    }

    /// `true` when no mod contributes anything.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.channels.is_empty()
    }

    /// Channels with at least one contribution.
    pub fn channels(&self) -> impl Iterator<Item = &str> {
        self.channels.keys().map(String::as_str)
    }

    /// The composed value of one channel now: default + `base` + every contribution, clamped.
    /// `None` for an undeclared channel.
    #[must_use]
    pub fn value(
        &self,
        reg: &MorphRegistry,
        base: &BTreeMap<String, f32>,
        channel: &str,
    ) -> Option<f32> {
        let ch = reg.get(channel)?;
        let sum: f32 = self
            .channels
            .get(channel)
            .map(|m| m.values().map(Contribution::current).sum())
            .unwrap_or(0.0);
        Some(ch.clamp(ch.def.default + base.get(channel).copied().unwrap_or(0.0) + sum))
    }

    /// Composed values of every declared channel that a mod or the body touches.
    #[must_use]
    pub fn composed(
        &self,
        reg: &MorphRegistry,
        base: &BTreeMap<String, f32>,
    ) -> BTreeMap<String, f32> {
        self.channels
            .keys()
            .chain(base.keys())
            .filter_map(|c| self.value(reg, base, c).map(|v| (c.clone(), v)))
            .collect()
    }

    /// `actor explain` data: per channel, the total and who contributed what.
    #[must_use]
    pub fn explain(
        &self,
        reg: &MorphRegistry,
        base: &BTreeMap<String, f32>,
        base_source: Option<&str>,
    ) -> JsonValue {
        let mut out = serde_json::Map::new();
        let names: std::collections::BTreeSet<&String> =
            self.channels.keys().chain(base.keys()).collect();
        for ch in names {
            let Some(decl) = reg.get(ch) else {
                continue;
            };
            let mods = self.channels.get(ch);
            let raw = decl.def.default
                + base.get(ch).copied().unwrap_or(0.0)
                + mods.map_or(0.0, |m| m.values().map(Contribution::current).sum());
            let total = decl.clamp(raw);
            let contributions: Vec<JsonValue> = mods
                .into_iter()
                .flatten()
                .map(|(m, c)| {
                    json!({
                        "mod": m,
                        "value": c.current(),
                        "target": c.target(),
                        "seconds_left": c.remaining(),
                        "saved": c.save,
                    })
                })
                .collect();
            out.insert(
                ch.clone(),
                json!({
                    "value": total,
                    "default": decl.def.default,
                    "body": base.get(ch).map(|v| json!({ "package": base_source, "value": v })),
                    "contributions": contributions,
                    "clamped": (raw - total).abs() > f32::EPSILON,
                    "declared_by": decl.mod_id,
                }),
            );
        }
        JsonValue::Object(out)
    }
}

/// Channels whose composed value moved by more than [`APPLY_EPSILON`] since `last`, plus
/// channels no longer composed (sent back to their default). Updates `last`. When `settled`
/// (no transition is running on the actor), any difference is sent, so the engine ends on the
/// exact value.
#[must_use]
pub fn diff_for_apply(
    reg: &MorphRegistry,
    last: &mut BTreeMap<String, f32>,
    now: &BTreeMap<String, f32>,
    settled: bool,
) -> Vec<(String, f32)> {
    let mut out = Vec::new();
    for (ch, v) in now {
        let send = match last.get(ch) {
            Some(old) => {
                let d = (old - v).abs();
                d > APPLY_EPSILON || (settled && d > 0.0)
            }
            None => true,
        };
        if send {
            out.push((ch.clone(), *v));
            last.insert(ch.clone(), *v);
        }
    }
    let gone: Vec<String> = last
        .keys()
        .filter(|c| !now.contains_key(*c))
        .cloned()
        .collect();
    for ch in gone {
        last.remove(&ch);
        let v = reg.get(&ch).map_or(0.0, |c| c.def.default);
        out.push((ch, v));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reg() -> MorphRegistry {
        let mut r = MorphRegistry::default();
        r.insert(
            MorphChannelDef {
                id: "body:muscle".into(),
                min: 0.0,
                max: 1.0,
                default: 0.0,
                description: String::new(),
            },
            "body",
        );
        r.insert(
            MorphChannelDef {
                id: "body:weight".into(),
                min: -1.0,
                max: 1.0,
                default: 0.0,
                description: String::new(),
            },
            "body",
        );
        r
    }

    #[test]
    fn declarations_are_checked() {
        let r = reg();
        let d = |id: &str, min, max, default| MorphChannelDef {
            id: id.into(),
            min,
            max,
            default,
            description: String::new(),
        };
        assert!(r
            .check_def(&d("body:muscle", 0.0, 1.0, 0.0), "body")
            .is_err());
        assert!(r.check_def(&d("other:x", 0.0, 1.0, 0.0), "body").is_err());
        assert!(r.check_def(&d("body:x", 1.0, 1.0, 1.0), "body").is_err());
        assert!(r.check_def(&d("body:x", 0.0, 1.0, 2.0), "body").is_err());
        assert!(r
            .check_def(&d("body:x", 0.0, f32::NAN, 0.0), "body")
            .is_err());
        assert!(r.check_def(&d("body:Bad", 0.0, 1.0, 0.0), "body").is_err());
        assert!(r.check_def(&d("body:x", -1.0, 1.0, 0.0), "body").is_ok());
    }

    #[test]
    fn mods_compose_and_clamp() {
        let r = reg();
        let mut a = ActorMorphs::default();
        a.set("gym", "body:muscle", &MorphWrite::instant(0.6));
        a.set("potion", "body:muscle", &MorphWrite::instant(0.7));
        let base = BTreeMap::new();
        assert_eq!(a.value(&r, &base, "body:muscle"), Some(1.0));
        let e = a.explain(&r, &base, None);
        assert_eq!(e["body:muscle"]["clamped"], true);
        assert_eq!(
            e["body:muscle"]["contributions"].as_array().unwrap().len(),
            2
        );
        a.clear("potion", None);
        assert!((a.value(&r, &base, "body:muscle").unwrap() - 0.6).abs() < 1e-6);
        assert_eq!(a.value(&r, &base, "nobody:x"), None);
    }

    #[test]
    fn body_defaults_add_to_mods() {
        let r = reg();
        let mut a = ActorMorphs::default();
        a.set("gym", "body:weight", &MorphWrite::instant(-0.25));
        let base: BTreeMap<String, f32> = [("body:weight".to_owned(), 0.5)].into();
        let c = a.composed(&r, &base);
        assert!((c["body:weight"] - 0.25).abs() < 1e-6);
    }

    #[test]
    fn transitions_move_smoothly_and_retarget_without_jumping() {
        let r = reg();
        let base = BTreeMap::new();
        let mut a = ActorMorphs::default();
        a.set(
            "gym",
            "body:muscle",
            &MorphWrite {
                value: 1.0,
                over: 10.0,
                curve: MorphCurve::Linear,
                save: true,
            },
        );
        assert_eq!(a.value(&r, &base, "body:muscle"), Some(0.0));
        assert!(a.moving());
        assert!(a.advance(5.0));
        let mid = a.value(&r, &base, "body:muscle").unwrap();
        assert!((mid - 0.5).abs() < 1e-5);
        // Retarget midway: starts from 0.5, not from 0 or 1.
        a.set(
            "gym",
            "body:muscle",
            &MorphWrite {
                value: 0.0,
                over: 2.0,
                curve: MorphCurve::Smooth,
                save: true,
            },
        );
        assert!((a.value(&r, &base, "body:muscle").unwrap() - 0.5).abs() < 1e-5);
        a.advance(1.0);
        assert!((a.value(&r, &base, "body:muscle").unwrap() - 0.25).abs() < 1e-5);
        a.advance(5.0);
        assert_eq!(a.value(&r, &base, "body:muscle"), Some(0.0));
        assert!(!a.moving());
        assert!(!a.advance(1.0));
    }

    #[test]
    fn hydrate_keeps_session_values() {
        let mut a = ActorMorphs::default();
        a.set("gym", "body:muscle", &MorphWrite::instant(0.3));
        a.hydrate("gym", "body:muscle", 0.9);
        a.hydrate("fat", "body:weight", 0.4);
        assert_eq!(a.get("gym", "body:muscle").unwrap().target(), 0.3);
        assert_eq!(a.get("fat", "body:weight").unwrap().target(), 0.4);
    }

    #[test]
    fn apply_diff_sends_changes_and_resets() {
        let r = reg();
        let mut last = BTreeMap::new();
        let now: BTreeMap<String, f32> = [("body:muscle".to_owned(), 0.5)].into();
        assert_eq!(diff_for_apply(&r, &mut last, &now, false).len(), 1);
        assert!(diff_for_apply(&r, &mut last, &now, false).is_empty());
        let tiny: BTreeMap<String, f32> = [("body:muscle".to_owned(), 0.5004)].into();
        assert!(diff_for_apply(&r, &mut last, &tiny, false).is_empty());
        // Settled: the exact end value goes out even under the epsilon.
        assert_eq!(
            diff_for_apply(&r, &mut last, &tiny, true),
            vec![("body:muscle".to_owned(), 0.5004)]
        );
        let gone = BTreeMap::new();
        assert_eq!(
            diff_for_apply(&r, &mut last, &gone, true),
            vec![("body:muscle".to_owned(), 0.0)]
        );
        assert!(last.is_empty());
    }

    #[test]
    fn writes_are_validated() {
        assert!(MorphWrite::instant(f32::NAN).validate().is_err());
        let mut w = MorphWrite::instant(1.0);
        w.over = -1.0;
        assert!(w.validate().is_err());
        w.over = 4000.0;
        assert!(w.validate().is_err());
        w.over = 30.0;
        assert!(w.validate().is_ok());
    }
}
