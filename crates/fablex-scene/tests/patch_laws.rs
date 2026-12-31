//! Deterministic algebraic property tests for `PatchEngine` commutativity and parser safety.
//!
//! Verifies that commutative operations (`add`, `multiply`) produce identical final values
//! across all load-order permutations of participating mods, that clamping bounds hold
//! regardless of operand order, and that malformed patch JSON never panics.

use std::collections::{BTreeMap, BTreeSet};

use fablex_bridge_api::VPath;
use fablex_scene::{DataDocument, DataNode, ModPatch, PatchDocument, PatchEngine, TypedValue};
use serde_json::json;

struct SplitMix64(u64);

impl SplitMix64 {
    const fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn i32_range(&mut self, lo: i32, hi: i32) -> i32 {
        let span = (i64::from(hi) - i64::from(lo) + 1) as u64;
        (i64::from(lo) + (self.next_u64() % span) as i64) as i32
    }
}

fn permutations(items: &[usize]) -> Vec<Vec<usize>> {
    if items.len() <= 1 {
        return vec![items.to_vec()];
    }
    let mut out = Vec::new();
    for (idx, &item) in items.iter().enumerate() {
        let mut rest = items.to_vec();
        rest.remove(idx);
        for mut tail in permutations(&rest) {
            tail.insert(0, item);
            out.push(tail);
        }
    }
    out
}

fn make_economy_doc(base_price: i32, base_damage: f32) -> DataDocument {
    let mut item_attrs = BTreeMap::new();
    item_attrs.insert("id".to_owned(), TypedValue::String("sword_iron".into()));
    item_attrs.insert("price".to_owned(), TypedValue::I32(base_price));
    item_attrs.insert("damage".to_owned(), TypedValue::F32(base_damage));

    let root = DataNode {
        tag: "Economy".to_owned(),
        attributes: BTreeMap::new(),
        children: vec![DataNode {
            tag: "Item".to_owned(),
            attributes: item_attrs,
            children: Vec::new(),
            origin: Default::default(),
        }],
        origin: Default::default(),
    };
    DataDocument::new(root)
}

fn make_patch(mod_id: &str, ops: serde_json::Value) -> ModPatch {
    let raw = json!({
        "schema_version": 1,
        "target": "Media/Data/Economy.bxml",
        "operations": ops,
    });
    let doc = PatchDocument::from_json_value(raw, mod_id, Some("test.patch.json"))
        .expect("valid test patch document");
    ModPatch {
        mod_id: mod_id.to_owned(),
        source_location: Some(format!("{mod_id}.patch.json")),
        document: doc,
    }
}

#[test]
fn integer_add_operations_are_commutative_across_all_permutations() {
    let mut rng = SplitMix64::new(0x7A7C_0001);
    let target = VPath::new("Media/Data/Economy.bxml").unwrap();
    let perms = permutations(&[0, 1, 2, 3]);
    let loaded: BTreeSet<String> = ["mod_a", "mod_b", "mod_c", "mod_d"]
        .into_iter()
        .map(str::to_owned)
        .collect();

    for trial in 0..20 {
        let base_price = rng.i32_range(100, 5000);
        let base_doc = make_economy_doc(base_price, 25.0);
        let deltas: Vec<i32> = (0..4).map(|_| rng.i32_range(-250, 500)).collect();
        let mod_ids = ["mod_a", "mod_b", "mod_c", "mod_d"];
        let patches: Vec<ModPatch> = mod_ids
            .iter()
            .zip(&deltas)
            .map(|(m, d)| {
                make_patch(
                    m,
                    json!([{
                        "op": "add",
                        "path": "Economy/Item[@id='sword_iron']/@price",
                        "value": d,
                    }]),
                )
            })
            .collect();

        let expected = base_price + deltas.iter().sum::<i32>();
        for perm in &perms {
            let ordered: Vec<ModPatch> = perm.iter().map(|&i| patches[i].clone()).collect();
            let res = PatchEngine::apply_to_document(&target, &base_doc, &ordered, &loaded, None);
            assert!(
                res.diagnostics.is_empty(),
                "trial {trial}: {:?}",
                res.diagnostics
            );
            let doc = res.document.expect("patched document present");
            let actual = match doc.root.children[0].attributes.get("price") {
                Some(TypedValue::I32(v)) => *v,
                other => panic!("unexpected price value: {other:?}"),
            };
            assert_eq!(
                actual, expected,
                "trial {trial} perm {perm:?} violated add commutativity"
            );
        }
    }
}

#[test]
fn multiply_and_clamp_compose_commutatively_across_all_permutations() {
    let mut rng = SplitMix64::new(0x7A7C_0002);
    let target = VPath::new("Media/Data/Economy.bxml").unwrap();
    let perms = permutations(&[0, 1, 2, 3]);
    let loaded: BTreeSet<String> = ["mod_a", "mod_b", "mod_c", "mod_d"]
        .into_iter()
        .map(str::to_owned)
        .collect();

    for trial in 0..15 {
        let base_dmg = rng.i32_range(10, 100) as f32;
        let base_doc = make_economy_doc(100, base_dmg);
        // Exact binary fractions keep floating-point multiplication associative and exact.
        let factors_pool = [0.5_f32, 1.25, 1.5, 2.0, 0.75];
        let f0 = factors_pool[rng.i32_range(0, 4) as usize];
        let f1 = factors_pool[rng.i32_range(0, 4) as usize];
        let f2 = factors_pool[rng.i32_range(0, 4) as usize];
        let min_bound = 20.0_f32;
        let max_bound = 150.0_f32;

        let patches = [
            make_patch(
                "mod_a",
                json!([{ "op": "multiply", "path": "Economy/Item[@id='sword_iron']/@damage", "value": f0 }]),
            ),
            make_patch(
                "mod_b",
                json!([{ "op": "multiply", "path": "Economy/Item[@id='sword_iron']/@damage", "value": f1 }]),
            ),
            make_patch(
                "mod_c",
                json!([{ "op": "multiply", "path": "Economy/Item[@id='sword_iron']/@damage", "value": f2 }]),
            ),
            make_patch(
                "mod_d",
                json!([{
                    "op": "clamp",
                    "path": "Economy/Item[@id='sword_iron']/@damage",
                    "min": min_bound,
                    "max": max_bound,
                }]),
            ),
        ];

        let expected = (base_dmg * f0 * f1 * f2).clamp(min_bound, max_bound);
        for perm in &perms {
            let ordered: Vec<ModPatch> = perm.iter().map(|&i| patches[i].clone()).collect();
            let res = PatchEngine::apply_to_document(&target, &base_doc, &ordered, &loaded, None);
            let doc = res.document.expect("patched document present");
            let actual = match doc.root.children[0].attributes.get("damage") {
                Some(TypedValue::F32(v)) => *v,
                other => panic!("unexpected damage value: {other:?}"),
            };
            assert!(
                (actual - expected).abs() < 1e-4,
                "trial {trial} perm {perm:?}: got {actual}, expected {expected}"
            );
        }
    }
}

#[test]
fn malformed_patch_json_inputs_never_panic() {
    let inputs = [
        "",
        "{}",
        "null",
        "[]",
        r#"{"schema_version": 999, "target": "", "ops": []}"#,
        r#"{"schema_version": 1, "target": "../escape.bxml", "ops": []}"#,
        r#"{"schema_version": 1, "target": "Media/Data/Economy.bxml", "ops": [{"op":"add","path":"","value":1}]}"#,
        r#"{"schema_version": 1, "target": "Media/Data/Economy.bxml", "ops": [{"op":"clamp","path":"/A/@x","min":10,"max":5}]}"#,
        r#"{"schema_version": 1, "target": "Media/Data/Economy.bxml", "ops": [{"op":"set","path":"/A/B[@id='unterminated","value":1}]}"#,
    ];
    for raw in inputs {
        let _ = PatchDocument::from_json_str(raw, "fuzz_mod", Some("fuzz.patch.json"));
    }
}
