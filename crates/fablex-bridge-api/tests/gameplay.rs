//! Contract tests for the launch-scoped `GameplayBridge`, its argument validators,
//! the placeholder ID tables, and `EngineBridge::query_gameplay`.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::thread;

use fablex_abi::FablexStatus;
use fablex_bridge_api::gameplay::{
    validate_damage_multiplier, validate_gameplay_id, validate_health, validate_item_count,
    validate_max_health, validate_stat_value, BASE_GAME_NAMESPACE, MAX_DAMAGE_MULTIPLIER,
    MAX_GAMEPLAY_ID_BYTES, MAX_HEALTH_VALUE, MAX_ITEM_COUNT_PER_CALL, MAX_ITEM_STACK,
    MAX_STAT_MAGNITUDE,
};
use fablex_bridge_api::{
    BridgeError, EngineBridge, GameplayBridge, GameplayIdEntry, GameplayIdKind,
    InMemoryGameplayBridge, MockEngineBridge, PLACEHOLDER_ITEM_IDS, PLACEHOLDER_STAT_IDS,
};

fn assert_invalid(result: Result<impl std::fmt::Debug, BridgeError>, param: &str) {
    match result {
        Err(BridgeError::InvalidArgument { param: p, .. }) => assert_eq!(p, param),
        other => panic!("expected InvalidArgument('{param}'), got {other:?}"),
    }
}

#[test]
fn placeholder_tables_are_well_formed_unique_and_in_the_fake_raw_ranges() {
    for (table, range_tag) in [
        (PLACEHOLDER_ITEM_IDS, 0xF100_0000u32),
        (PLACEHOLDER_STAT_IDS, 0xF200_0000u32),
    ] {
        assert!(!table.is_empty());
        let mut ids = BTreeSet::new();
        let mut raws = BTreeSet::new();
        for row in table {
            validate_gameplay_id("id", row.id).unwrap();
            assert!(
                row.id.starts_with(&format!("{BASE_GAME_NAMESPACE}:")),
                "{} must use the base-game namespace",
                row.id
            );
            assert_eq!(row.raw & 0xFF00_0000, range_tag, "{} raw range", row.id);
            assert!(ids.insert(row.id), "duplicate id {}", row.id);
            assert!(raws.insert(row.raw), "duplicate raw for {}", row.id);
        }
    }
}

#[test]
fn gameplay_id_syntax_is_validated() {
    for ok in [
        "fable:gold",
        "fable:health_potion",
        "my-mod:weapons/big_sword.v2",
        "0mod:0",
    ] {
        validate_gameplay_id("item_id", ok).unwrap_or_else(|e| panic!("{ok}: {e}"));
    }
    let too_long = format!("fable:{}", "a".repeat(MAX_GAMEPLAY_ID_BYTES));
    for bad in [
        "",
        "gold",
        ":gold",
        "fable:",
        "Fable:gold",
        "fable:Gold",
        "fable:go ld",
        "fable:gold:extra",
        "_mod:gold",
        "fable:/gold",
        "fable:g\u{f6}ld",
        too_long.as_str(),
    ] {
        assert_invalid(validate_gameplay_id("item_id", bad), "item_id");
    }
    let msg = validate_gameplay_id("item_id", "gold")
        .unwrap_err()
        .to_string();
    assert!(
        msg.contains("'gold'") && msg.contains("<namespace>:<name>"),
        "{msg}"
    );
}

#[test]
fn gameplay_id_grammar_is_frozen() {
    // FROZEN CONTRACT (0.1.0, architecture plan 5.4 rule 1):
    // `<namespace>:<name>`, max 128 bytes total.
    // - namespace: `^[a-z0-9][a-z0-9_-]*$` (`fable` for base game, `<mod_id>` for mods)
    // - name:      `^[a-z0-9][a-z0-9_./-]*$`
    // Changing what this test accepts or rejects is a breaking contract change.
    let exact_max = format!("fable:{}", "a".repeat(MAX_GAMEPLAY_ID_BYTES - 6));
    assert_eq!(exact_max.len(), MAX_GAMEPLAY_ID_BYTES);
    let one_over = format!("fable:{}", "a".repeat(MAX_GAMEPLAY_ID_BYTES - 5));
    assert_eq!(one_over.len(), MAX_GAMEPLAY_ID_BYTES + 1);

    let accepted = [
        "fable:gold",
        "fable:health_potion",
        "oakvale_armory:obsidian_blade",
        "a:b",
        "0:0",
        "mod-1_2:items/tier.1/sword-v2_alpha",
        "z9_-:a0_.-/z",
        exact_max.as_str(),
    ];
    for id in accepted {
        validate_gameplay_id("id", id)
            .unwrap_or_else(|e| panic!("frozen grammar must accept '{id}': {e}"));
    }

    let rejected = [
        "",
        ":",
        "no_colon",
        ":leading_colon",
        "trailing_colon:",
        "Fable:gold",
        "fable:Gold",
        "-bad:item",
        "_bad:item",
        "bad.ns:item",
        "bad/ns:item",
        "fable:-item",
        "fable:_item",
        "fable:.item",
        "fable:/item",
        "fable:two:colons",
        "fable:has space",
        "fable:has\ttab",
        "fable:has\nnewline",
        "fable:has\0nul",
        "fable:back\\slash",
        "fable:caf\u{e9}",
        one_over.as_str(),
    ];
    for id in rejected {
        assert_invalid(validate_gameplay_id("id", id), "id");
    }
}

#[test]
fn numeric_validators_enforce_finite_bounded_values() {
    assert_eq!(validate_health(0.0).unwrap(), 0.0);
    assert_eq!(validate_health(MAX_HEALTH_VALUE).unwrap(), MAX_HEALTH_VALUE);
    for bad in [
        -0.001,
        MAX_HEALTH_VALUE * 2.0,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ] {
        assert_invalid(validate_health(bad), "health");
        assert_invalid(validate_max_health(bad), "max_health");
    }
    assert_invalid(validate_max_health(0.0), "max_health");
    assert_eq!(validate_max_health(0.5).unwrap(), 0.5);

    assert_eq!(validate_damage_multiplier(0.0).unwrap(), 0.0);
    assert_eq!(
        validate_damage_multiplier(MAX_DAMAGE_MULTIPLIER).unwrap(),
        MAX_DAMAGE_MULTIPLIER
    );
    for bad in [-1.0, MAX_DAMAGE_MULTIPLIER + 0.5, f64::NAN, f64::INFINITY] {
        assert_invalid(validate_damage_multiplier(bad), "multiplier");
    }

    assert_eq!(
        validate_stat_value(-MAX_STAT_MAGNITUDE).unwrap(),
        -MAX_STAT_MAGNITUDE
    );
    for bad in [
        MAX_STAT_MAGNITUDE * 10.0,
        -MAX_STAT_MAGNITUDE * 10.0,
        f64::NAN,
    ] {
        assert_invalid(validate_stat_value(bad), "value");
    }

    assert_eq!(validate_item_count(1).unwrap(), 1);
    assert_eq!(
        validate_item_count(MAX_ITEM_COUNT_PER_CALL).unwrap(),
        MAX_ITEM_COUNT_PER_CALL
    );
    assert_invalid(validate_item_count(0), "count");
    assert_invalid(validate_item_count(MAX_ITEM_COUNT_PER_CALL + 1), "count");

    let msg = validate_health(f64::NAN).unwrap_err().to_string();
    assert!(msg.contains("health") && msg.contains("finite"), "{msg}");
}

#[test]
fn player_health_damage_and_god_mode_round_trip_with_clamping() {
    let g = InMemoryGameplayBridge::new();
    assert_eq!(g.player_health().unwrap(), 100.0);
    assert_eq!(g.player_max_health().unwrap(), 100.0);
    assert_eq!(g.damage_multiplier().unwrap(), 1.0);
    assert!(!g.god_mode().unwrap());

    assert_eq!(g.set_player_health(40.0).unwrap(), 40.0);
    assert_eq!(
        g.set_player_health(5_000.0).unwrap(),
        100.0,
        "clamped to max"
    );
    assert_eq!(g.player_health().unwrap(), 100.0);

    g.set_player_max_health(250.0).unwrap();
    assert_eq!(
        g.player_health().unwrap(),
        100.0,
        "raising max leaves health"
    );
    assert_eq!(g.set_player_health(250.0).unwrap(), 250.0);
    g.set_player_max_health(60.0).unwrap();
    assert_eq!(
        g.player_health().unwrap(),
        60.0,
        "lowering max lowers health"
    );

    assert_invalid(g.set_player_health(-1.0), "health");
    assert_invalid(g.set_player_health(f64::NAN), "health");
    assert_invalid(g.set_player_max_health(0.0), "max_health");
    assert_eq!(
        g.player_health().unwrap(),
        60.0,
        "rejected calls change nothing"
    );
    assert_eq!(g.player_max_health().unwrap(), 60.0);

    g.set_damage_multiplier(12.5).unwrap();
    assert_eq!(g.damage_multiplier().unwrap(), 12.5);
    assert_invalid(g.set_damage_multiplier(-0.1), "multiplier");
    assert_invalid(g.set_damage_multiplier(f64::INFINITY), "multiplier");
    assert_eq!(g.damage_multiplier().unwrap(), 12.5);

    g.set_god_mode(true).unwrap();
    assert!(g.god_mode().unwrap());
    g.set_god_mode(false).unwrap();
    assert!(!g.god_mode().unwrap());
}

#[test]
fn inventory_add_remove_count_saturate_and_reject_bad_input() {
    let g = InMemoryGameplayBridge::new();
    assert_eq!(g.item_count("fable:gold").unwrap(), 0);
    assert_eq!(g.add_item("fable:gold", 500).unwrap(), 500);
    assert_eq!(g.add_item("fable:gold", 1).unwrap(), 501);
    assert_eq!(g.add_item("fable:lockpick", 3).unwrap(), 3);
    assert_eq!(g.item_count("fable:gold").unwrap(), 501);

    assert_eq!(g.remove_item("fable:gold", 1).unwrap(), 1);
    assert_eq!(
        g.remove_item("fable:lockpick", 10).unwrap(),
        3,
        "removes what is held"
    );
    assert_eq!(g.remove_item("fable:lockpick", 1).unwrap(), 0);
    assert_eq!(g.item_count("fable:lockpick").unwrap(), 0);
    assert_eq!(g.items_by_raw_id().len(), 1, "emptied rows are dropped");

    // Saturates at MAX_ITEM_STACK instead of overflowing.
    for _ in 0..(MAX_ITEM_STACK / MAX_ITEM_COUNT_PER_CALL + 2) {
        g.add_item("fable:gold", MAX_ITEM_COUNT_PER_CALL).unwrap();
    }
    assert_eq!(g.item_count("fable:gold").unwrap(), MAX_ITEM_STACK);

    assert_invalid(g.add_item("fable:gold", 0), "count");
    assert_invalid(
        g.add_item("fable:gold", MAX_ITEM_COUNT_PER_CALL + 1),
        "count",
    );
    assert_invalid(g.remove_item("fable:gold", 0), "count");
    assert_invalid(g.add_item("not an id", 1), "item_id");
    assert_invalid(g.item_count(""), "item_id");

    let unknown = g.add_item("fable:does_not_exist", 1).unwrap_err();
    assert_eq!(
        unknown,
        BridgeError::UnknownGameplayId {
            kind: "item",
            id: "fable:does_not_exist".to_owned()
        }
    );
    assert!(unknown
        .to_string()
        .contains("unknown item ID 'fable:does_not_exist'"));
    // A stat ID is not an item ID: the two tables are separate.
    assert!(matches!(
        g.item_count("fable:strength"),
        Err(BridgeError::UnknownGameplayId { kind: "item", .. })
    ));
}

#[test]
fn stats_get_set_default_zero_and_reject_bad_input() {
    let g = InMemoryGameplayBridge::new();
    assert_eq!(g.stat("fable:strength").unwrap(), 0.0);
    g.set_stat("fable:strength", 42.5).unwrap();
    g.set_stat("fable:renown", -3.0).unwrap();
    assert_eq!(g.stat("fable:strength").unwrap(), 42.5);
    assert_eq!(g.stat("fable:renown").unwrap(), -3.0);
    assert_eq!(g.stat("fable:skill").unwrap(), 0.0);

    assert_invalid(g.set_stat("fable:strength", f64::NAN), "value");
    assert_invalid(
        g.set_stat("fable:strength", MAX_STAT_MAGNITUDE * 2.0),
        "value",
    );
    assert_invalid(g.set_stat("STRENGTH", 1.0), "stat_id");
    assert_eq!(g.stat("fable:strength").unwrap(), 42.5);
    assert!(matches!(
        g.set_stat("fable:gold", 1.0),
        Err(BridgeError::UnknownGameplayId { kind: "stat", .. })
    ));
}

#[test]
fn known_ids_are_sorted_and_match_the_tables() {
    let g = InMemoryGameplayBridge::new();
    let items = g.known_item_ids();
    let stats = g.known_stat_ids();
    assert_eq!(items.len(), PLACEHOLDER_ITEM_IDS.len());
    assert_eq!(stats.len(), PLACEHOLDER_STAT_IDS.len());
    assert!(items.windows(2).all(|w| w[0] < w[1]));
    assert!(stats.windows(2).all(|w| w[0] < w[1]));
    assert!(items.contains(&"fable:health_potion".to_owned()));
    assert!(stats.contains(&"fable:strength".to_owned()));
}

/// The point of the indirection: remapping every raw number leaves callers that use
/// string IDs unaffected, while storage follows the new numbers.
#[test]
fn remapped_raw_ids_do_not_change_behaviour_for_string_id_callers() {
    fn run(g: &InMemoryGameplayBridge) -> (u32, u32, f64) {
        g.add_item("fable:health_potion", 5).unwrap();
        g.remove_item("fable:health_potion", 2).unwrap();
        g.set_stat("fable:strength", 9.0).unwrap();
        (
            g.item_count("fable:health_potion").unwrap(),
            g.item_count("fable:gold").unwrap(),
            g.stat("fable:strength").unwrap(),
        )
    }

    let placeholder = InMemoryGameplayBridge::new();
    let remapped = InMemoryGameplayBridge::with_id_tables(
        &[
            GameplayIdEntry {
                id: "fable:health_potion",
                raw: 7,
            },
            GameplayIdEntry {
                id: "fable:gold",
                raw: 8,
            },
        ],
        &[GameplayIdEntry {
            id: "fable:strength",
            raw: 7,
        }],
    );
    assert_eq!(run(&placeholder), run(&remapped));
    assert_eq!(run(&remapped), (6, 0, 9.0));

    assert_eq!(
        placeholder.resolve_raw_id(GameplayIdKind::Item, "fable:health_potion"),
        Some(0xF100_0002)
    );
    assert_eq!(
        remapped.resolve_raw_id(GameplayIdKind::Item, "fable:health_potion"),
        Some(7)
    );
    assert_eq!(
        remapped.resolve_raw_id(GameplayIdKind::Stat, "fable:health_potion"),
        None
    );
    assert_eq!(remapped.items_by_raw_id().get(&7), Some(&6));
    // Item raw 7 and stat raw 7 are different tables and do not collide.
    assert_eq!(remapped.stat("fable:strength").unwrap(), 9.0);
    // An ID the mapped table dropped reports unknown rather than silently no-oping.
    assert!(matches!(
        remapped.add_item("fable:lockpick", 1),
        Err(BridgeError::UnknownGameplayId { .. })
    ));
}

#[test]
fn engine_bridge_gameplay_is_absent_by_default_and_opt_in_on_the_mock() {
    let plain = MockEngineBridge::new().with_all_mock_domains();
    assert!(plain.query_gameplay().is_none());
    assert!(plain.mock_gameplay().is_none());

    let bridge = MockEngineBridge::new().with_mock_gameplay();
    let dynamic: &dyn EngineBridge = &bridge;
    let gameplay: &dyn GameplayBridge = dynamic.query_gameplay().expect("gameplay attached");
    assert_eq!(gameplay.add_item("fable:gold", 10).unwrap(), 10);
    assert_eq!(
        bridge
            .mock_gameplay()
            .unwrap()
            .item_count("fable:gold")
            .unwrap(),
        10
    );
}

#[test]
fn new_errors_map_to_abi_statuses_without_structured_codes() {
    let unavailable = BridgeError::GameplayUnavailable {
        feature: "inventory",
        reason: "add_item is not mapped".to_owned(),
    };
    assert_eq!(
        unavailable.to_abi_status(),
        FablexStatus::ErrDomainUnavailable
    );
    assert_eq!(unavailable.error_code(), None);
    assert_eq!(
        unavailable.to_string(),
        "gameplay feature 'inventory' is unavailable: add_item is not mapped"
    );

    let unknown = BridgeError::UnknownGameplayId {
        kind: "stat",
        id: "fable:nope".to_owned(),
    };
    assert_eq!(unknown.to_abi_status(), FablexStatus::ErrNotFound);
    assert_eq!(unknown.error_code(), None);
}

#[test]
fn concurrent_adds_are_not_lost() {
    let g = Arc::new(InMemoryGameplayBridge::new());
    let workers: Vec<_> = (0..8)
        .map(|_| {
            let g = Arc::clone(&g);
            thread::spawn(move || {
                for _ in 0..100 {
                    g.add_item("fable:gold", 1).unwrap();
                }
            })
        })
        .collect();
    for w in workers {
        w.join().unwrap();
    }
    assert_eq!(g.item_count("fable:gold").unwrap(), 800);
}
