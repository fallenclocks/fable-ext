//! `fablex.residents` and `fablex.settlements` on the mock bridge.

use std::sync::Arc;

use fablex_bridge_api::{EngineBridge, InMemoryWorldRecords, MockEngineBridge};
use fablex_script::{ScriptHost, ScriptHostOptions};
use serde_json::json;

fn host(bridge: MockEngineBridge) -> ScriptHost {
    let host = ScriptHost::new(ScriptHostOptions {
        engine_bridge: Arc::new(bridge) as Arc<dyn EngineBridge>,
        ..Default::default()
    });
    host.load_inline_mod("census", "scripts/main.lua", "", None, None)
        .unwrap();
    host
}

#[test]
fn scripts_read_residents_and_their_settlement() {
    let host = host(MockEngineBridge::new().with_records(InMemoryWorldRecords::example()));
    let out = host
        .exec_in_mod(
            "census",
            "t.lua",
            r#"
            local r, s = fablex.residents, fablex.settlements
            assert(r.is_available() and r.is_available("opinion") and r.is_available("id"))
            assert(not r.is_available("mood"))
            assert(#r.all() == 3 and #r.all({}) == 3)
            local here = r.all({ settlement = "1", opinion = 10 })
            local town = s.get(here[1].settlement)
            -- A copy: changing it does not change what the next read gives.
            here[1].name = "changed"
            return { #here, r.get(here[1].id).name, town.name, town.reputation.generous,
                     r.get("999") == nil, s.fields() }
            "#,
        )
        .unwrap();
    assert_eq!(
        out,
        json!([
            1,
            "Mock Baker",
            "Mock Town",
            25.0,
            true,
            ["name", "reputation.feared", "reputation.generous"]
        ])
    );
}

#[test]
fn wrong_calls_and_unmapped_builds_say_what_to_do() {
    // `pcall`, because an error that leaves the script counts against the mod.
    let error = |host: &ScriptHost, code: &str| {
        let code = format!("local ok, e = pcall(function() {code} end) return tostring(e)");
        let message = host.exec_in_mod("census", "t.lua", &code).unwrap();
        message.as_str().unwrap().to_owned()
    };
    let on = host(MockEngineBridge::new().with_records(InMemoryWorldRecords::example()));
    let expect = |code: &str, part: &str| {
        let message = error(&on, code);
        assert!(message.contains(part), "{code}: {message}");
    };
    expect("fablex.residents.all({ mood = 1 })", "no 'mood'");
    expect("fablex.residents.all({ name = {} })", "filter 'name'");
    expect("fablex.residents.all({ 'x' })", "a filter is a table");
    expect("fablex.residents.get(101)", "ID string");

    let off = host(MockEngineBridge::new());
    let out = off
        .exec_in_mod(
            "census",
            "t.lua",
            "return fablex.settlements.is_available()",
        )
        .unwrap();
    assert_eq!(out, json!(false));
    for code in ["all()", "get('1')", "fields()"] {
        let message = error(&off, &format!("fablex.settlements.{code}"));
        assert!(
            message.contains("check fablex.settlements.is_available() first"),
            "{message}"
        );
    }
}
