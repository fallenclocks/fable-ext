//! The character data schemas accept what `fablex-character` accepts and reject what it
//! rejects, for the documented examples and the common mistakes.

#![forbid(unsafe_code)]

use fablex_character::{BodiesFile, ExclusionList, TagsFile};
use fablex_cli::schemas::{SchemaKind, SchemaSuite};
use serde_json::{json, Value};

fn tags_ok(v: &Value) -> bool {
    serde_json::from_value::<TagsFile>(v.clone()).is_ok()
}
fn bodies_ok(v: &Value) -> bool {
    serde_json::from_value::<BodiesFile>(v.clone()).is_ok()
}
fn exclusions_ok(v: &Value) -> bool {
    serde_json::from_value::<ExclusionList>(v.clone()).is_ok()
}

fn good_bodies() -> Value {
    json!({
        "$schema": "https://fable-ext.dev/schemas/character_bodies.schema.json",
        "families": [{
            "id": "basebody:standard",
            "bones": ["pelvis", "spine_01"],
            "uv_layout": "basebody_v1",
            "age_class": "adult",
            "description": "Shared adult body family"
        }],
        "packages": [{
            "id": "basebody:athletic",
            "family": "basebody:standard",
            "mesh": "bodies/athletic/body.modelbin",
            "materials": ["bodies/athletic/skin.materialbin"],
            "lods": [],
            "shape_defaults": {"muscle": 0.6}
        }],
        "fits": [{"items": ["guard_armour"], "families": ["basebody:standard"]}],
        "rules": [{
            "id": "guards",
            "priority": 10,
            "when": {"all": [
                {"tag": "basebody:guards"},
                {"fact": {"age_class": "adult", "area": ["bowerstone", "oakvale"]}},
                {"not": {"wearing_tag": "core:covers.torso"}},
                {"chance": 0.5}
            ]},
            "pick": [{"value": "basebody:athletic", "weight": 2}],
            "exclusive": false
        }]
    })
}

#[test]
fn documented_examples_pass_schema_and_parser() {
    let suite = SchemaSuite::compile().expect("schemas compile");

    let tags = json!({
        "define": [{"tag": "basebody:guards", "description": "Town guards"}],
        "attach": [
            {"tags": ["basebody:guards"], "templates": ["guard", "guard_captain"]},
            {"tags": ["core:covers.torso"], "items": ["guard_armour"]}
        ]
    });
    assert!(suite.validate(SchemaKind::CharacterTags, &tags).is_empty());
    assert!(tags_ok(&tags));

    let bodies = good_bodies();
    let errs = suite.validate(SchemaKind::CharacterBodies, &bodies);
    assert!(errs.is_empty(), "{errs:?}");
    assert!(bodies_ok(&bodies));

    let excl = json!({"actors": [42, "18446744073709551000"], "templates": ["merchant"], "tags": ["core:player"]});
    assert!(suite
        .validate(SchemaKind::CharacterExclusions, &excl)
        .is_empty());
    assert!(exclusions_ok(&excl));
}

#[test]
fn structural_mistakes_fail_both() {
    let suite = SchemaSuite::compile().expect("schemas compile");
    let mut cases: Vec<(SchemaKind, Value)> = vec![
        (SchemaKind::CharacterTags, json!({"defines": []})),
        (
            SchemaKind::CharacterTags,
            json!({"attach": [{"templates": ["guard"]}]}),
        ),
        (SchemaKind::CharacterExclusions, json!({"actor": [1]})),
    ];
    let mut b = good_bodies();
    b["packages"][0].as_object_mut().unwrap().remove("mesh");
    cases.push((SchemaKind::CharacterBodies, b));
    let mut b = good_bodies();
    b["rules"][0]["when"] = json!({"tag": "basebody:guards", "template": "guard"});
    cases.push((SchemaKind::CharacterBodies, b));
    let mut b = good_bodies();
    b["rules"][0]["when"] = json!({"fact": {"height": "tall"}});
    cases.push((SchemaKind::CharacterBodies, b));
    let mut b = good_bodies();
    b["rules"][0]["when"] = json!({"chance": 1.5});
    cases.push((SchemaKind::CharacterBodies, b));
    let mut b = good_bodies();
    b["rules"][0]["when"] = json!({"tag": "no_namespace"});
    cases.push((SchemaKind::CharacterBodies, b));
    let mut b = good_bodies();
    b["families"][0]["age_class"] = json!("teen");
    cases.push((SchemaKind::CharacterBodies, b));

    for (kind, bad) in cases {
        assert!(
            !suite.validate(kind, &bad).is_empty(),
            "schema accepted {bad}"
        );
        let parsed = match kind {
            SchemaKind::CharacterTags => tags_ok(&bad),
            SchemaKind::CharacterBodies => bodies_ok(&bad),
            _ => exclusions_ok(&bad),
        };
        assert!(!parsed, "parser accepted {bad}");
    }
}
