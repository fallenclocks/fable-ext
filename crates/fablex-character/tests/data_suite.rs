//! Integration tests for the character data layer: compiled rules agree with the reference
//! evaluator, picks are stable, every load-time code has a minimal fixture, and big setups
//! stay fast.

#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::Instant;

use fablex_bridge_api::{ActorFacts, ActorHandle, AgeClass, EquippedItem, PersistentActorId};
use fablex_character::condition::NaiveCtx;
use fablex_character::{
    stable, CharacterData, CharacterModInput, CompiledCondition, Condition, CustomConditions,
    EvalCtx, ExclusionList, NoMeshBones, TagInterner, TagSet,
};
use fablex_scene::ErrorCode;
use serde_json::{json, Value};

// --- tiny deterministic PRNG (no extra dev-dependencies) ---------------------------------

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        stable::mix(self.0)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len() as u64) as usize]
    }
}

const TAGS: &[&str] = &["aa:x", "aa:y", "bb:z", "core:age.adult", "core:player"];
const TEMPLATES: &[&str] = &["guard", "noble", "villager", "hero"];
const FACTIONS: &[&str] = &["watch", "army", "bandits", ""];

fn random_condition(rng: &mut Rng, depth: u32) -> Value {
    let leaf_only = depth >= 4;
    let kind = if leaf_only {
        3 + rng.below(6)
    } else {
        rng.below(9)
    };
    match kind {
        0 | 1 => {
            let n = 1 + rng.below(3);
            let kids: Vec<Value> = (0..n).map(|_| random_condition(rng, depth + 1)).collect();
            if kind == 0 {
                json!({ "all": kids })
            } else {
                json!({ "any": kids })
            }
        }
        2 => json!({ "not": random_condition(rng, depth + 1) }),
        3 => json!({ "tag": rng.pick(TAGS) }),
        4 => json!({ "wearing_tag": rng.pick(TAGS) }),
        5 => json!({ "template": [rng.pick(TEMPLATES), rng.pick(TEMPLATES)] }),
        6 => json!({ "fact": { "faction": [rng.pick(FACTIONS)] } }),
        7 => json!({ "chance": (rng.below(101) as f64) / 100.0 }),
        _ => json!({ "custom": { "type": "cc:even", "args": { "k": rng.below(3) } } }),
    }
}

fn facts_for(rng: &mut Rng, id: u64) -> ActorFacts {
    ActorFacts {
        handle: ActorHandle::new(id as u32, 0),
        id: PersistentActorId(id),
        template_id: rng.pick(TEMPLATES).to_owned(),
        body_type: "standard".into(),
        species: "human".into(),
        faction: rng.pick(FACTIONS).to_owned(),
        age_class: AgeClass::Adult,
        area: String::new(),
    }
}

#[test]
fn compiled_rules_agree_with_the_reference_evaluator() {
    let mut custom = CustomConditions::new();
    custom.register(
        "cc:even",
        std::sync::Arc::new(|f: &ActorFacts, args: &Value| {
            (f.id.0 + args["k"].as_u64().unwrap_or(0)).is_multiple_of(2)
        }),
    );
    let mut rng = Rng(0xC0FFEE);
    let mut checked = 0;
    for case in 0..3000u64 {
        let v = random_condition(&mut rng, 0);
        let cond = Condition::from_json(&v).expect("generated conditions are valid");
        let rule_id = format!("mm:r{case}");
        let mut interner = TagInterner::new();
        for t in TAGS {
            interner.intern(t);
        }
        let compiled = CompiledCondition::compile(&cond, &rule_id, &mut interner);
        for actor in 0..8u64 {
            let facts = facts_for(&mut rng, 1 + case * 8 + actor);
            let tag_names: BTreeSet<String> = TAGS
                .iter()
                .filter(|_| rng.below(2) == 0)
                .map(|t| (*t).to_owned())
                .collect();
            let worn_names: BTreeSet<String> = TAGS
                .iter()
                .filter(|_| rng.below(3) == 0)
                .map(|t| (*t).to_owned())
                .collect();
            let to_set = |names: &BTreeSet<String>| {
                TagSet::from_ids(names.iter().filter_map(|n| interner.get(n)))
            };
            let seed = rng.below(4);
            let naive = cond.eval_naive(&NaiveCtx {
                facts: &facts,
                tags: &tag_names,
                worn: &worn_names,
                actor: facts.id.0,
                rule_hash: compiled.rule_hash(),
                seed,
                custom: &custom,
            });
            let fast = compiled.eval(&EvalCtx {
                facts: &facts,
                tags: &to_set(&tag_names),
                worn: &to_set(&worn_names),
                actor: facts.id.0,
                seed,
                custom: &custom,
            });
            assert_eq!(naive, fast, "condition {v} on actor {}", facts.id.0);
            checked += 1;
        }
    }
    assert_eq!(checked, 24_000);
}

// --- fixtures ------------------------------------------------------------------------------

fn write_mod(root: &Path, mod_id: &str, tags: Option<Value>, bodies: Option<Value>) {
    let dir = root.join(mod_id);
    fs::create_dir_all(dir.join("character")).unwrap();
    if let Some(t) = tags {
        fs::write(dir.join("character/tags.json"), t.to_string()).unwrap();
    }
    if let Some(b) = bodies {
        fs::write(dir.join("character/bodies.json"), b.to_string()).unwrap();
        for pkg in b["packages"].as_array().into_iter().flatten() {
            let mesh = dir.join(pkg["mesh"].as_str().unwrap());
            fs::create_dir_all(mesh.parent().unwrap()).unwrap();
            fs::write(mesh, b"mesh").unwrap();
        }
    }
}

fn load(root: &Path, order: &[&str]) -> (CharacterData, Vec<fablex_scene::Diagnostic>) {
    let mods: Vec<CharacterModInput> = order
        .iter()
        .map(|m| CharacterModInput {
            mod_id: (*m).to_owned(),
            mod_dir: root.join(m),
        })
        .collect();
    CharacterData::load(
        &mods,
        ExclusionList::default(),
        CustomConditions::new(),
        &NoMeshBones,
    )
}

fn body_mod(ns: &str, rules: Value) -> Value {
    json!({
        "families": [{ "id": format!("{ns}:fam") }],
        "packages": [
            { "id": format!("{ns}:a"), "family": format!("{ns}:fam"), "mesh": "bodies/a.modelbin" },
            { "id": format!("{ns}:b"), "family": format!("{ns}:fam"), "mesh": "bodies/b.modelbin" }
        ],
        "rules": rules
    })
}

fn actor(id: u64, template: &str) -> ActorFacts {
    ActorFacts {
        handle: ActorHandle::new(id as u32, 0),
        id: PersistentActorId(id),
        template_id: template.to_owned(),
        body_type: "standard".into(),
        species: "human".into(),
        faction: "watch".into(),
        age_class: AgeClass::Adult,
        area: String::new(),
    }
}

fn codes(diags: &[fablex_scene::Diagnostic]) -> Vec<ErrorCode> {
    diags.iter().map(|d| d.code).collect()
}

#[test]
fn picks_do_not_change_when_unrelated_mods_are_added_or_reordered() {
    let tmp = tempfile::tempdir().unwrap();
    write_mod(
        tmp.path(),
        "bodymod",
        None,
        Some(body_mod(
            "bodymod",
            json!([{ "id": "all", "when": { "chance": 0.7 }, "pick": [
                { "value": "bodymod:a", "weight": 1 }, { "value": "bodymod:b", "weight": 2 }
            ] }]),
        )),
    );
    write_mod(
        tmp.path(),
        "tagsonly",
        Some(
            json!({ "define": [{ "tag": "tagsonly:x" }], "attach": [{ "tags": ["tagsonly:x"], "templates": ["guard"] }] }),
        ),
        None,
    );
    let orders: [&[&str]; 3] = [
        &["bodymod"],
        &["tagsonly", "bodymod"],
        &["bodymod", "tagsonly"],
    ];
    let mut results: Vec<Vec<Option<String>>> = Vec::new();
    for order in orders {
        let (data, diags) = load(tmp.path(), order);
        assert!(
            diags.iter().all(|d| d.code != ErrorCode::FxE601),
            "{diags:?}"
        );
        let picks = (1..=300u64)
            .map(|id| {
                let ctx = data.actor_context(actor(id, "guard"), Vec::new());
                data.resolve_body(&ctx, &[], None, 99).value
            })
            .collect();
        results.push(picks);
    }
    assert_eq!(results[0], results[1]);
    assert_eq!(results[0], results[2]);
    let chosen = results[0].iter().filter(|v| v.is_some()).count();
    assert!(
        (150..=270).contains(&chosen),
        "chance 0.7 of 300 gave {chosen}"
    );
    let b = results[0]
        .iter()
        .filter(|v| v.as_deref() == Some("bodymod:b"))
        .count();
    assert!(
        b > chosen / 2,
        "weight 2 should win more often ({b} of {chosen})"
    );
    // A different save seed gives a different (but again stable) distribution.
    let (data, _) = load(tmp.path(), &["bodymod"]);
    let other: Vec<Option<String>> = (1..=300u64)
        .map(|id| {
            let ctx = data.actor_context(actor(id, "guard"), Vec::new());
            data.resolve_body(&ctx, &[], None, 100).value
        })
        .collect();
    assert_ne!(results[0], other);
}

#[test]
fn every_load_time_code_has_a_minimal_fixture() {
    // FX-E601: not JSON.
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("broken");
    fs::create_dir_all(dir.join("character")).unwrap();
    fs::write(dir.join("character/bodies.json"), "{ nope").unwrap();
    assert!(codes(&load(tmp.path(), &["broken"]).1).contains(&ErrorCode::FxE601));

    // FX-E601: an ID outside the mod's namespace.
    let tmp = tempfile::tempdir().unwrap();
    write_mod(
        tmp.path(),
        "squatter",
        Some(json!({ "define": [{ "tag": "othermod:x" }] })),
        None,
    );
    assert!(codes(&load(tmp.path(), &["squatter"]).1).contains(&ErrorCode::FxE601));

    // FX-E602: a package in a family nobody declares.
    let tmp = tempfile::tempdir().unwrap();
    write_mod(
        tmp.path(),
        "lost",
        None,
        Some(
            json!({ "packages": [{ "id": "lost:a", "family": "nobody:fam", "mesh": "a.modelbin" }] }),
        ),
    );
    assert!(codes(&load(tmp.path(), &["lost"]).1).contains(&ErrorCode::FxE602));

    // FX-E602: a rule picks a package that does not exist.
    let tmp = tempfile::tempdir().unwrap();
    write_mod(
        tmp.path(),
        "picker",
        None,
        Some(body_mod(
            "picker",
            json!([{ "id": "r", "pick": [{ "value": "picker:missing" }] }]),
        )),
    );
    assert!(codes(&load(tmp.path(), &["picker"]).1).contains(&ErrorCode::FxE602));

    // FX-W610: two mods, same template, same priority.
    let tmp = tempfile::tempdir().unwrap();
    for m in ["first", "second"] {
        write_mod(
            tmp.path(),
            m,
            None,
            Some(body_mod(
                m,
                json!([{ "id": "g", "when": { "template": "guard" }, "pick": [{ "value": format!("{m}:a") }] }]),
            )),
        );
    }
    let (_, d) = load(tmp.path(), &["first", "second"]);
    let w610: Vec<_> = d.iter().filter(|d| d.code == ErrorCode::FxW610).collect();
    assert_eq!(w610.len(), 1, "{d:?}");
    // Winner first: the later mod wins the overlap.
    assert_eq!(w610[0].mods, vec!["second".to_owned(), "first".to_owned()]);

    // FX-E611: both rules exclusive.
    let tmp = tempfile::tempdir().unwrap();
    for m in ["first", "second"] {
        write_mod(
            tmp.path(),
            m,
            None,
            Some(body_mod(
                m,
                json!([{ "id": "g", "exclusive": true, "when": { "template": "guard" }, "pick": [{ "value": format!("{m}:a") }] }]),
            )),
        );
    }
    assert!(codes(&load(tmp.path(), &["first", "second"]).1).contains(&ErrorCode::FxE611));

    // Different templates never overlap: no FX-W610.
    let tmp = tempfile::tempdir().unwrap();
    for (m, t) in [("first", "guard"), ("second", "noble")] {
        write_mod(
            tmp.path(),
            m,
            None,
            Some(body_mod(
                m,
                json!([{ "id": "g", "when": { "template": t }, "pick": [{ "value": format!("{m}:a") }] }]),
            )),
        );
    }
    assert!(!codes(&load(tmp.path(), &["first", "second"]).1).contains(&ErrorCode::FxW610));
}

#[test]
fn rule_order_is_priority_then_specificity_then_load_order() {
    let tmp = tempfile::tempdir().unwrap();
    write_mod(
        tmp.path(),
        "early",
        Some(
            json!({ "define": [{ "tag": "early:guards" }], "attach": [{ "tags": ["early:guards"], "templates": ["guard"] }] }),
        ),
        Some(body_mod(
            "early",
            json!([
                { "id": "by_template", "when": { "template": "guard" }, "pick": [{ "value": "early:a" }] },
                { "id": "high", "priority": 5, "when": { "fact": { "faction": "nobody" } }, "pick": [{ "value": "early:b" }] }
            ]),
        )),
    );
    write_mod(
        tmp.path(),
        "late",
        None,
        Some(body_mod(
            "late",
            json!([
                { "id": "by_tag", "when": { "tag": "early:guards" }, "pick": [{ "value": "late:a" }] },
                { "id": "everyone", "pick": [{ "value": "late:b" }] }
            ]),
        )),
    );
    let (data, _) = load(tmp.path(), &["early", "late"]);
    // Template beats tag even though the tag rule's mod loads later.
    let ctx = data.actor_context(actor(1, "guard"), Vec::new());
    let d = data.resolve_body(&ctx, &[], None, 0);
    assert_eq!(d.value.as_deref(), Some("early:a"));
    assert_eq!(d.rule_id.as_deref(), Some("early:by_template"));
    assert!(
        d.losers.iter().any(|l| l.rule_id() == Some("late:by_tag")),
        "{d:?}"
    );
    // Higher priority beats a more specific rule.
    let mut f = actor(2, "guard");
    f.faction = "nobody".into();
    let ctx = data.actor_context(f, Vec::new());
    assert_eq!(
        data.resolve_body(&ctx, &[], None, 0).value.as_deref(),
        Some("early:b")
    );
    // Match-all only when nothing else matches.
    let ctx = data.actor_context(actor(3, "villager"), Vec::new());
    assert_eq!(
        data.resolve_body(&ctx, &[], None, 0).value.as_deref(),
        Some("late:b")
    );
}

#[test]
fn two_thousand_packages_load_quickly() {
    let tmp = tempfile::tempdir().unwrap();
    for m in 0..20 {
        let ns = format!("pack{m:02}");
        let packages: Vec<Value> = (0..100)
            .map(|p| json!({ "id": format!("{ns}:p{p}"), "family": format!("{ns}:fam"), "mesh": format!("b/{p}.modelbin") }))
            .collect();
        let rules: Vec<Value> = (0..25)
            .map(|r| json!({ "id": format!("r{r}"), "when": { "template": format!("t{m}_{r}") }, "pick": [{ "value": format!("{ns}:p{}", r * 4) }] }))
            .collect();
        write_mod(
            tmp.path(),
            &ns,
            None,
            Some(
                json!({ "families": [{ "id": format!("{ns}:fam") }], "packages": packages, "rules": rules }),
            ),
        );
    }
    let order: Vec<String> = (0..20).map(|m| format!("pack{m:02}")).collect();
    let order_refs: Vec<&str> = order.iter().map(String::as_str).collect();
    let start = Instant::now();
    let (data, diags) = load(tmp.path(), &order_refs);
    let took = start.elapsed();
    assert!(
        diags
            .iter()
            .all(|d| d.severity != fablex_scene::Severity::Error),
        "{diags:?}"
    );
    assert_eq!(data.bodies().packages.len(), 2000);
    assert!(
        took.as_secs_f64() < 10.0,
        "loading 2000 packages took {took:?}"
    );
    let ctx = data.actor_context(actor(1, "t7_3"), Vec::new());
    assert_eq!(
        data.resolve_body(&ctx, &[], None, 0).value.as_deref(),
        Some("pack07:p12")
    );
}

/// `cargo test --release -p fablex-character --test data_suite -- --ignored --nocapture`
#[test]
#[ignore = "benchmark"]
fn bench_1000_actors_500_rules() {
    let tmp = tempfile::tempdir().unwrap();
    for m in 0..10 {
        let ns = format!("rules{m}");
        let rules: Vec<Value> = (0..50)
            .map(|r| {
                json!({ "id": format!("r{r}"), "priority": r % 3, "when": { "all": [
                    { "any": [{ "template": format!("t{}", r % 40) }, { "fact": { "faction": "watch" } }] },
                    { "not": { "wearing_tag": "core:covers.torso" } },
                    { "chance": 0.5 }
                ] }, "pick": [{ "value": format!("{ns}:a") }, { "value": format!("{ns}:b") }] })
            })
            .collect();
        write_mod(
            tmp.path(),
            &ns,
            None,
            Some(body_mod(&ns, Value::Array(rules))),
        );
    }
    let order: Vec<String> = (0..10).map(|m| format!("rules{m}")).collect();
    let order_refs: Vec<&str> = order.iter().map(String::as_str).collect();
    let (data, _) = load(tmp.path(), &order_refs);
    let start = Instant::now();
    let mut chosen = 0;
    for id in 1..=1000u64 {
        let ctx = data.actor_context(
            actor(id, &format!("t{}", id % 60)),
            vec![EquippedItem {
                slot: "hands".into(),
                item_id: "gloves".into(),
            }],
        );
        if data.resolve_body(&ctx, &[], None, 7).value.is_some() {
            chosen += 1;
        }
    }
    let took = start.elapsed();
    println!(
        "1000 actors x 500 rules: {took:?} ({:.1} us per actor), {chosen} chose a body",
        took.as_secs_f64() * 1e6 / 1000.0
    );
}

/// Selection cost when few and when many rules match each actor (`#338`):
/// `cargo test --release -p fablex-character --test data_suite -- --ignored --nocapture selection`
#[test]
#[ignore = "benchmark"]
fn bench_sparse_and_dense_selection() {
    // Every rule wants one of `groups` templates, so 1000 / groups rules match each actor.
    for (name, groups) in [("sparse", 250), ("dense", 4)] {
        let tmp = tempfile::tempdir().unwrap();
        let order: Vec<String> = (0..10).map(|m| format!("rules{m}")).collect();
        for (m, ns) in order.iter().enumerate() {
            let rules: Vec<Value> = (0..100)
                .map(|r| {
                    json!({ "id": format!("r{r}"), "priority": r % 3,
                        "when": { "template": format!("t{}", (m * 100 + r) % groups) },
                        "pick": [{ "value": format!("{ns}:a") }] })
                })
                .collect();
            write_mod(
                tmp.path(),
                ns,
                None,
                Some(body_mod(ns, Value::Array(rules))),
            );
        }
        let order_refs: Vec<&str> = order.iter().map(String::as_str).collect();
        let (data, _) = load(tmp.path(), &order_refs);
        let contexts: Vec<_> = (1..=1000u64)
            .map(|id| {
                data.actor_context(actor(id, &format!("t{}", id % groups as u64)), Vec::new())
            })
            .collect();
        let mut times = Vec::new();
        let mut lost = 0;
        for _ in 0..9 {
            let start = Instant::now();
            // The runtime keeps one copy of each decision and returns another.
            let kept: Vec<_> = contexts
                .iter()
                .map(|ctx| {
                    let d = data.resolve_body(ctx, &[], None, 7);
                    (d.clone(), d)
                })
                .collect();
            times.push(start.elapsed());
            lost = kept.iter().map(|(d, _)| d.losers.len()).sum();
        }
        times.sort();
        println!(
            "{name}: 1000 actors x 1000 rules, {lost} losing matches, median {:?} (fastest {:?})",
            times[4], times[0]
        );
    }
}
