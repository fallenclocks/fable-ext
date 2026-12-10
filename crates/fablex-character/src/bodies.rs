//! Body packages: families, packages, `fits` declarations, the resolver and the variant cap.
//!
//! A mod's `character/bodies.json` (schema `schemas/character_bodies.schema.json`) declares:
//!
//! - `families`: the contract an outfit or skin is made for (bone set, UV layout, age class).
//! - `packages`: a body mesh with its materials and LODs, in one family.
//! - `fits`: which families an outfit item or asset fits.
//! - `rules`: a rule set whose values are package IDs.
//!
//! Each package's files are served under a synthetic virtual path,
//! `FableExt/bodies/<mod_id>/<name>/<file>`, so the engine side only has to point one actor's
//! model build at a different path. Mesh bytes stay on disk until the game asks for them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use fablex_bridge_api::{AgeClass, VPath};
use serde::{Deserialize, Serialize};

use crate::exclusions::ExclusionList;
use crate::rules::{Decision, DecisionSource, Loser, Rule, RuleSet, RuleSpec};

/// Path of a mod's body file, relative to the mod folder.
pub const BODIES_FILE: &str = "character/bodies.json";

/// Per-actor co-save slug of an explicit body assignment (under the assigning mod).
pub const BODY_SLUG: &str = "fablex.body";

/// Root of the synthetic virtual paths body package files are served under.
pub const BODY_VPATH_ROOT: &str = "FableExt/bodies";

/// A body family: what outfits, skins and attachments are made for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyFamily {
    /// Family ID, `<mod_id>:<name>`, in the declaring mod's namespace.
    pub id: String,
    /// Bones every mesh of the family may be skinned to.
    #[serde(default)]
    pub bones: Vec<String>,
    /// Name of the UV layout shared by the family's meshes.
    #[serde(default)]
    pub uv_layout: String,
    /// Age class the family is shaped for. Information only: the core makes no decision from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub age_class: Option<AgeClass>,
    /// What the family is, for other authors.
    #[serde(default)]
    pub description: String,
}

/// A body package: one body mesh, its materials and LODs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyPackage {
    /// Package ID, `<mod_id>:<name>`, in the declaring mod's namespace.
    pub id: String,
    /// Family ID (any mod's).
    pub family: String,
    /// Mesh file, relative to the mod folder (a `.modelbin`).
    pub mesh: String,
    /// Material files, relative to the mod folder.
    #[serde(default)]
    pub materials: Vec<String>,
    /// LOD mesh files, nearest first, relative to the mod folder.
    #[serde(default)]
    pub lods: Vec<String>,
    /// Default shape values (morph channel or bone offset name to value), applied once the
    /// shape registries exist.
    #[serde(default)]
    pub shape_defaults: BTreeMap<String, f64>,
    /// What the package is, for players.
    #[serde(default)]
    pub description: String,
}

impl BodyPackage {
    /// Every file of the package, mesh first.
    pub fn files(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.mesh.as_str())
            .chain(self.lods.iter().map(String::as_str))
            .chain(self.materials.iter().map(String::as_str))
    }
}

/// Which families an outfit item or asset fits.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FitsEntry {
    /// Equipment item IDs.
    #[serde(default)]
    pub items: Vec<String>,
    /// Asset files in this mod (outfit, skin or attachment meshes), relative to the mod folder.
    #[serde(default)]
    pub assets: Vec<String>,
    /// Families they fit.
    pub families: Vec<String>,
}

/// A mod's `character/bodies.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodiesFile {
    /// JSON Schema reference for editors.
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    /// Families this mod declares.
    #[serde(default)]
    pub families: Vec<BodyFamily>,
    /// Packages this mod declares.
    #[serde(default)]
    pub packages: Vec<BodyPackage>,
    /// Fit declarations.
    #[serde(default)]
    pub fits: Vec<FitsEntry>,
    /// Distribution rules (values are package IDs).
    #[serde(default)]
    pub rules: Vec<RuleSpec>,
}

/// A registered package with its served paths.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedPackage {
    /// The declaration.
    pub def: BodyPackage,
    /// Declaring mod.
    pub mod_id: String,
    /// Virtual path the mesh is served at.
    pub mesh_vpath: VPath,
    /// Every file: served virtual path and file on disk.
    pub files: Vec<(VPath, PathBuf)>,
}

/// Synthetic virtual path of a package file.
pub fn package_vpath(package_id: &str, rel: &str) -> Result<VPath, String> {
    let (ns, name) = crate::ids::split_namespaced(package_id)?;
    VPath::normalize(&format!("{BODY_VPATH_ROOT}/{ns}/{name}/{rel}")).map_err(|e| e.to_string())
}

/// All body data, merged across mods.
#[derive(Debug, Clone, Default)]
pub struct BodyRegistry {
    /// Families by ID, with their mod.
    pub families: BTreeMap<String, (String, BodyFamily)>,
    /// Packages by ID.
    pub packages: BTreeMap<String, ResolvedPackage>,
    /// Item ID to the families it fits (merged over every mod's `fits`).
    pub item_fits: BTreeMap<String, BTreeSet<String>>,
    /// Distribution rules.
    pub rules: RuleSet,
}

impl BodyRegistry {
    /// Every package file to serve: `(virtual path, file on disk)`.
    #[must_use]
    pub fn vfs_mounts(&self) -> Vec<(VPath, PathBuf)> {
        self.packages
            .values()
            .flat_map(|p| p.files.iter().cloned())
            .collect()
    }

    /// `true` when a decision can change with equipment (equipment rules or `fits` data).
    #[must_use]
    pub fn depends_on_equipment(&self) -> bool {
        self.rules.reads_equipment() || !self.item_fits.is_empty()
    }

    /// Family of a package.
    #[must_use]
    pub fn family_of(&self, package: &str) -> Option<&str> {
        self.packages.get(package).map(|p| p.def.family.as_str())
    }

    /// First equipped item that declares fits and does not fit `family`.
    #[must_use]
    pub fn unfitted_item<'a>(&self, family: &str, equipped: &'a [String]) -> Option<&'a str> {
        equipped
            .iter()
            .find(|item| {
                self.item_fits
                    .get(item.as_str())
                    .is_some_and(|fams| !fams.contains(family))
            })
            .map(String::as_str)
    }
}

/// A bounded pool of body variants per area.
///
/// Every distinct body is a separate mesh in memory and breaks batching, so distribution can
/// be capped: once an area uses `cap` distinct packages, new actors there only pick from
/// packages already in use. A cap of `0` means no limit. The engine side decides what an area
/// is; actors with an empty area share one pool.
#[derive(Debug, Clone, Default)]
pub struct VariantPool {
    cap: usize,
    in_use: BTreeMap<String, BTreeMap<String, usize>>,
}

impl VariantPool {
    /// A pool with at most `cap` distinct packages per area (`0`: unlimited).
    #[must_use]
    pub fn new(cap: usize) -> Self {
        Self {
            cap,
            in_use: BTreeMap::new(),
        }
    }

    /// The cap.
    #[must_use]
    pub const fn cap(&self) -> usize {
        self.cap
    }

    /// Changes the cap. Packages already in use stay.
    pub fn set_cap(&mut self, cap: usize) {
        self.cap = cap;
    }

    /// `true` when an actor in `area` may use `package`.
    #[must_use]
    pub fn allows(&self, area: &str, package: &str) -> bool {
        if self.cap == 0 {
            return true;
        }
        match self.in_use.get(area) {
            None => true,
            Some(used) => used.contains_key(package) || used.len() < self.cap,
        }
    }

    /// `true` when `area` already uses `cap` distinct packages.
    #[must_use]
    pub fn is_full(&self, area: &str) -> bool {
        self.cap != 0 && self.in_use.get(area).is_some_and(|u| u.len() >= self.cap)
    }

    /// Records one actor in `area` using `package`.
    pub fn acquire(&mut self, area: &str, package: &str) {
        *self
            .in_use
            .entry(area.to_owned())
            .or_default()
            .entry(package.to_owned())
            .or_default() += 1;
    }

    /// Records one actor in `area` no longer using `package`.
    pub fn release(&mut self, area: &str, package: &str) {
        if let Some(used) = self.in_use.get_mut(area) {
            if let Some(n) = used.get_mut(package) {
                *n -= 1;
                if *n == 0 {
                    used.remove(package);
                }
            }
            if used.is_empty() {
                self.in_use.remove(area);
            }
        }
    }

    /// Distinct packages in use in `area`.
    #[must_use]
    pub fn distinct_in(&self, area: &str) -> usize {
        self.in_use.get(area).map_or(0, BTreeMap::len)
    }
}

/// An explicit assignment held by one mod for one actor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplicitBody {
    /// Mod that made it.
    pub mod_id: String,
    /// Mod's position in the load order.
    pub load_index: usize,
    /// Package ID.
    pub package: String,
    /// The mod claimed the actor exclusively.
    pub exclusive: bool,
}

/// Inputs of [`resolve_body`] that describe the actor.
#[derive(Debug, Clone, Copy)]
pub struct BodyActor<'a> {
    /// Persistent actor ID (for stable picks).
    pub actor: u64,
    /// Area (for the variant cap).
    pub area: &'a str,
    /// Equipped item IDs (for `fits`).
    pub equipped: &'a [String],
    /// Why the user's exclusion list excludes the actor, if it does.
    pub excluded_by: Option<&'a str>,
}

/// Chooses an actor's body package.
///
/// Order: the user's exclusion list, then explicit assignments, then distribution rules (by
/// the shared winner order), then the game's own body. A stored assignment whose package is
/// not installed resolves to vanilla (`FX-W612`). A choice whose family an equipped outfit
/// does not fit falls back to vanilla (`FX-W604`).
#[must_use]
pub fn resolve_body(
    registry: &BodyRegistry,
    actor: &BodyActor<'_>,
    matching_rules: &[&Rule],
    explicit: &[ExplicitBody],
    pool: Option<&VariantPool>,
    seed: u64,
) -> Decision {
    const REG: &str = "body";
    if let Some(why) = actor.excluded_by {
        let mut d = Decision::vanilla(
            REG,
            format!("excluded by the user's exclusion list ({why})"),
        );
        d.source = DecisionSource::Excluded;
        d.code = Some("FX-I613".to_owned());
        d.losers = explicit
            .iter()
            .map(|e| Loser {
                value: Some(e.package.clone()),
                mod_id: e.mod_id.clone(),
                rule_id: None,
                why: "the actor is excluded".to_owned(),
            })
            .chain(rule_losers(matching_rules, "the actor is excluded"))
            .collect();
        return d;
    }

    if let Some(d) = resolve_explicit(registry, actor, matching_rules, explicit) {
        return d;
    }

    let mut losers = Vec::new();
    for (i, rule) in matching_rules.iter().enumerate() {
        let allowed = |pkg: &str| {
            registry.packages.contains_key(pkg) && pool.is_none_or(|p| p.allows(actor.area, pkg))
        };
        let Some(pkg) = rule.pick(actor.actor, seed, allowed) else {
            let why = if pool.is_some_and(|p| p.is_full(actor.area)) {
                "variant cap reached in this area and none of its packages are in use"
            } else {
                "none of its packages are installed"
            };
            losers.push(Loser {
                value: None,
                mod_id: rule.mod_id.clone(),
                rule_id: Some(rule.full_id.clone()),
                why: why.to_owned(),
            });
            continue;
        };
        for other in &matching_rules[i + 1..] {
            losers.push(Loser {
                value: None,
                mod_id: other.mod_id.clone(),
                rule_id: Some(other.full_id.clone()),
                why: format!("rule {} wins: {}", rule.full_id, rule.beats_because(other)),
            });
        }
        let family = registry.family_of(pkg).unwrap_or_default();
        if let Some(item) = registry.unfitted_item(family, actor.equipped) {
            let mut d = Decision::vanilla(
                REG,
                format!("equipped item {item} does not fit family {family} of {pkg}"),
            );
            d.code = Some("FX-W604".to_owned());
            losers.insert(
                0,
                Loser {
                    value: Some(pkg.to_owned()),
                    mod_id: rule.mod_id.clone(),
                    rule_id: Some(rule.full_id.clone()),
                    why: format!("outfit {item} does not fit family {family}"),
                },
            );
            d.losers = losers;
            return d;
        }
        return Decision {
            registry: REG.to_owned(),
            value: Some(pkg.to_owned()),
            source: DecisionSource::Rule,
            source_mod: Some(rule.mod_id.clone()),
            rule_id: Some(rule.full_id.clone()),
            reason: if losers.is_empty() {
                "distribution rule".to_owned()
            } else {
                format!(
                    "distribution rule; {} other rule(s) also matched",
                    losers.len()
                )
            },
            code: None,
            losers,
        };
    }
    let mut d = Decision::vanilla(
        REG,
        if losers.is_empty() {
            "no rule or assignment applies"
        } else {
            "rules matched but none could pick a package"
        },
    );
    d.losers = losers;
    d
}

fn rule_losers<'a>(rules: &'a [&Rule], why: &'a str) -> impl Iterator<Item = Loser> + 'a {
    rules.iter().map(move |r| Loser {
        value: None,
        mod_id: r.mod_id.clone(),
        rule_id: Some(r.full_id.clone()),
        why: why.to_owned(),
    })
}

fn resolve_explicit(
    registry: &BodyRegistry,
    actor: &BodyActor<'_>,
    matching_rules: &[&Rule],
    explicit: &[ExplicitBody],
) -> Option<Decision> {
    const REG: &str = "body";
    let mut ordered: Vec<&ExplicitBody> = explicit.iter().collect();
    // Exclusive claims first, then later mods first.
    ordered.sort_by(|a, b| {
        b.exclusive
            .cmp(&a.exclusive)
            .then_with(|| b.load_index.cmp(&a.load_index))
    });
    let (winner, rest) = ordered.split_first()?;
    let exclusive_clash = winner.exclusive && rest.iter().any(|e| e.exclusive);
    let mut losers: Vec<Loser> = rest
        .iter()
        .map(|e| Loser {
            value: Some(e.package.clone()),
            mod_id: e.mod_id.clone(),
            rule_id: None,
            why: if winner.exclusive {
                format!("{} holds an exclusive claim", winner.mod_id)
            } else {
                format!("{} is later in the load order", winner.mod_id)
            },
        })
        .chain(rule_losers(
            matching_rules,
            "an explicit assignment wins over rules",
        ))
        .collect();

    let Some(pkg) = registry.packages.get(&winner.package) else {
        let mut d = Decision::vanilla(
            REG,
            format!(
                "assignment by {} names {}, which is not installed",
                winner.mod_id, winner.package
            ),
        );
        d.code = Some("FX-W612".to_owned());
        d.source_mod = Some(winner.mod_id.clone());
        d.losers = losers;
        return Some(d);
    };
    if let Some(item) = registry.unfitted_item(&pkg.def.family, actor.equipped) {
        let mut d = Decision::vanilla(
            REG,
            format!(
                "equipped item {item} does not fit family {} of {}",
                pkg.def.family, winner.package
            ),
        );
        d.code = Some("FX-W604".to_owned());
        losers.insert(
            0,
            Loser {
                value: Some(winner.package.clone()),
                mod_id: winner.mod_id.clone(),
                rule_id: None,
                why: format!("outfit {item} does not fit family {}", pkg.def.family),
            },
        );
        d.losers = losers;
        return Some(d);
    }
    Some(Decision {
        registry: REG.to_owned(),
        value: Some(winner.package.clone()),
        source: DecisionSource::Explicit,
        source_mod: Some(winner.mod_id.clone()),
        rule_id: None,
        reason: if winner.exclusive {
            "explicit assignment (exclusive)".to_owned()
        } else {
            "explicit assignment".to_owned()
        },
        code: exclusive_clash.then(|| "FX-E611".to_owned()),
        losers,
    })
}

/// Checks a body's exclusion against `list` for an actor's facts and tag names.
#[must_use]
pub fn exclusion_reason<'a>(
    list: &ExclusionList,
    facts: &fablex_bridge_api::ActorFacts,
    tags: impl IntoIterator<Item = &'a str>,
) -> Option<String> {
    list.excludes(facts, tags)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variant_pool_caps_distinct_packages() {
        let mut p = VariantPool::new(2);
        assert!(p.allows("town", "a:1"));
        p.acquire("town", "a:1");
        p.acquire("town", "a:2");
        assert!(p.is_full("town"));
        assert!(p.allows("town", "a:1"));
        assert!(!p.allows("town", "a:3"));
        assert!(p.allows("field", "a:3"));
        p.release("town", "a:2");
        assert!(p.allows("town", "a:3"));
        assert!(VariantPool::new(0).allows("x", "y"));
    }

    #[test]
    fn package_vpaths_are_synthetic() {
        assert_eq!(
            package_vpath("bodymod:athletic", "bodies/athletic/body.modelbin")
                .unwrap()
                .as_str(),
            "FableExt/bodies/bodymod/athletic/bodies/athletic/body.modelbin"
        );
        assert!(package_vpath("nons", "a").is_err());
    }
}
