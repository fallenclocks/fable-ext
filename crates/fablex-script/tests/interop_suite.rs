//! `fablex.interop` and `fablex.has`: provide, get, call across isolated VMs, version ranges,
//! provider budgets, quarantine, re-entry and hot reload.

use std::sync::Arc;

use fablex_bridge_api::MockEngineBridge;
use fablex_scene::{ErrorCode, LuaLimits};
use fablex_script::{InteropError, ProviderKind, ScriptHost, ScriptHostOptions};
use serde_json::{json, Value as JsonValue};

const PROVIDER: &str = r#"
    fablex.interop.provide("bodies", "1.2.0", {
        assign = function(args)
            return { actor = args.actor, body = args.body, ok = true }
        end,
        count = function() return 3 end,
        fail = function(args) error("bad body " .. tostring(args)) end,
        slow = function() while true do end end,
    })
"#;

fn host() -> ScriptHost {
    ScriptHost::with_mock_bridge()
}

fn eval(host: &ScriptHost, mod_id: &str, src: &str) -> JsonValue {
    host.eval_json_in_mod(mod_id, "test.lua", src)
        .unwrap_or_else(|d| panic!("{mod_id}: {} / {}", d.what, d.why))
}

#[test]
fn provide_get_and_call_round_trip_between_two_vms() {
    let host = host();
    host.load_inline_mod("body_fw", "scripts/main.lua", PROVIDER, None, None)
        .unwrap();
    host.load_inline_mod(
        "content_mod",
        "scripts/main.lua",
        r#"
            local api = fablex.interop.get("body_fw/bodies", ">=1.2")
            RESULT = api.assign({ actor = 7, body = "athletic" })
            COLON = api:count()
            local old, err = fablex.interop.get("body_fw/bodies", ">=2")
            TOO_OLD = old == nil and err ~= nil
            local none, err2 = fablex.interop.get("missing_fw/bodies")
            MISSING = none == nil and err2 ~= nil
            VERSION = fablex.interop.version("body_fw/bodies")
            DIRECT = fablex.interop.call("body_fw/bodies", "count")
        "#,
        None,
        None,
    )
    .unwrap();
    assert_eq!(
        eval(&host, "content_mod", "return RESULT"),
        json!({ "actor": 7, "body": "athletic", "ok": true })
    );
    assert_eq!(eval(&host, "content_mod", "return COLON"), json!(3));
    assert_eq!(eval(&host, "content_mod", "return TOO_OLD"), json!(true));
    assert_eq!(eval(&host, "content_mod", "return MISSING"), json!(true));
    assert_eq!(eval(&host, "content_mod", "return VERSION"), json!("1.2.0"));
    assert_eq!(eval(&host, "content_mod", "return DIRECT"), json!(3));

    let listed = host.interop().list();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].full_name, "body_fw/bodies");
    assert_eq!(listed[0].kind, ProviderKind::Lua);
    assert_eq!(listed[0].methods, vec!["assign", "count", "fail", "slow"]);
}

#[test]
fn handler_errors_return_to_the_caller_and_do_not_quarantine_anyone() {
    let host = host();
    host.load_inline_mod("body_fw", "scripts/main.lua", PROVIDER, None, None)
        .unwrap();
    host.load_inline_mod("content_mod", "scripts/main.lua", "", None, None)
        .unwrap();
    let out = eval(
        &host,
        "content_mod",
        r#"
            local api = fablex.interop.get("body_fw/bodies")
            local r, err = api.fail("x")
            local r2, err2 = api.nope()
            return { r = r, err = err, err2 = err2 }
        "#,
    );
    assert!(out["err"].as_str().unwrap().contains("bad body x"), "{out}");
    assert!(
        out["err2"].as_str().unwrap().contains("no method 'nope'"),
        "{out}"
    );
    assert!(!host.is_quarantined("body_fw"));
    assert!(!host.is_quarantined("content_mod"));
    assert!(host
        .logs()
        .iter()
        .any(|l| l.mod_id == "body_fw" && l.message.contains("FX-W111")));
}

#[test]
fn a_slow_handler_quarantines_the_provider_not_the_caller() {
    let host = host();
    let tight = LuaLimits {
        max_instructions_per_call: 5_000,
        ..LuaLimits::default()
    };
    host.load_inline_mod("body_fw", "scripts/main.lua", PROVIDER, Some(tight), None)
        .unwrap();
    host.load_inline_mod("content_mod", "scripts/main.lua", "", None, None)
        .unwrap();
    let out = eval(
        &host,
        "content_mod",
        r#"
            local api = fablex.interop.get("body_fw/bodies")
            local r, err = api.slow()
            local again, err2 = api.count()
            return { err = err, err2 = err2 }
        "#,
    );
    assert!(
        out["err"].as_str().unwrap().contains("not available"),
        "{out}"
    );
    assert!(
        out["err2"].as_str().unwrap().contains("not available"),
        "{out}"
    );
    assert!(host.is_quarantined("body_fw"));
    assert!(!host.is_quarantined("content_mod"));
    assert!(host
        .diagnostics()
        .iter()
        .any(|d| d.code == ErrorCode::FxE402 && d.mods == vec!["body_fw".to_owned()]));
    assert!(host.interop().list().is_empty());
}

#[test]
fn a_call_chain_that_re_enters_a_vm_is_refused() {
    let host = host();
    host.load_inline_mod(
        "mod_aa",
        "scripts/main.lua",
        r#"
            fablex.interop.provide("api", "1.0.0", {
                ping = function() return "pong-a" end,
                via_b = function()
                    local r, err = fablex.interop.call("mod_bb/api", "back_to_a")
                    if r == nil then error(err) end
                    return r
                end,
            })
        "#,
        None,
        None,
    )
    .unwrap();
    host.load_inline_mod(
        "mod_bb",
        "scripts/main.lua",
        r#"
            fablex.interop.provide("api", "1.0.0", {
                back_to_a = function()
                    local r, err = fablex.interop.call("mod_aa/api", "ping")
                    if r == nil then error(err) end
                    return r
                end,
            })
        "#,
        None,
        None,
    )
    .unwrap();
    host.load_inline_mod("mod_cc", "scripts/main.lua", "", None, None)
        .unwrap();
    // c -> b -> a is fine.
    assert_eq!(
        eval(
            &host,
            "mod_cc",
            r#"return fablex.interop.call("mod_bb/api", "back_to_a")"#
        ),
        json!("pong-a")
    );
    // c -> a -> b -> a re-enters a.
    let out = eval(
        &host,
        "mod_cc",
        r#"local r, err = fablex.interop.call("mod_aa/api", "via_b"); return err"#,
    );
    assert!(
        out.as_str().unwrap().contains("re-enter mod 'mod_aa'"),
        "{out}"
    );
    assert!(!host.is_quarantined("mod_aa"));
    assert!(!host.is_quarantined("mod_bb"));
}

#[test]
fn provide_only_while_loading_and_names_are_namespaced() {
    let host = host();
    host.load_inline_mod(
        "late_mod",
        "scripts/main.lua",
        r#"function provide_later()
               return pcall(fablex.interop.provide, "api", "1.0.0", { f = function() end })
           end
           FULL = fablex.interop.provide("api", "1.0.0", { f = function() return 1 end })"#,
        None,
        None,
    )
    .unwrap();
    assert_eq!(
        eval(&host, "late_mod", "return FULL"),
        json!("late_mod/api")
    );
    let out = eval(
        &host,
        "late_mod",
        "local ok, err = provide_later(); return { ok = ok, err = tostring(err) }",
    );
    assert_eq!(out["ok"], json!(false));
    assert!(
        out["err"].as_str().unwrap().contains("while the mod loads"),
        "{out}"
    );

    // A name with a slash cannot claim another mod's namespace.
    let err = host
        .load_inline_mod(
            "sneaky_mod",
            "scripts/main.lua",
            r#"fablex.interop.provide("late_mod/api", "9.0.0", { f = function() end })"#,
            None,
            None,
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::FxE401);
    assert_eq!(
        host.interop()
            .resolve("late_mod/api", None)
            .unwrap()
            .version
            .to_string(),
        "1.0.0"
    );
    // Undeclared provides log FX-W110.
    assert!(host
        .logs()
        .iter()
        .any(|l| l.mod_id == "late_mod" && l.message.contains("FX-W110")));
}

#[test]
fn hot_reload_replaces_the_provider_and_proxies_follow_it() {
    let host = host();
    host.load_inline_mod(
        "body_fw",
        "scripts/main.lua",
        r#"fablex.interop.provide("bodies", "1.0.0", { which = function() return "v1" end })"#,
        None,
        None,
    )
    .unwrap();
    host.load_inline_mod(
        "content_mod",
        "scripts/main.lua",
        r#"API = fablex.interop.get("body_fw/bodies", "^1")"#,
        None,
        None,
    )
    .unwrap();
    assert_eq!(
        eval(&host, "content_mod", "return API.which()"),
        json!("v1")
    );
    host.unload_mod("body_fw");
    let out = eval(&host, "content_mod", "local r, e = API.which(); return e");
    assert!(out.as_str().unwrap().contains("not available"), "{out}");
    host.load_inline_mod(
        "body_fw",
        "scripts/main.lua",
        r#"fablex.interop.provide("bodies", "1.1.0", { which = function() return "v2" end })"#,
        None,
        None,
    )
    .unwrap();
    assert_eq!(
        eval(&host, "content_mod", "return API.which()"),
        json!("v2")
    );
}

#[test]
fn native_providers_and_lua_share_one_json_path() {
    let host = host();
    host.interop()
        .provide(
            "native_fw",
            "math",
            "2.0.0",
            ProviderKind::Native,
            Vec::new(),
            Arc::new(|method: &str, args: &JsonValue| match method {
                "double" => Ok(json!(args.as_i64().unwrap_or(0) * 2)),
                other => Err(InteropError::NoSuchMethod {
                    name: "native_fw/math".into(),
                    method: other.into(),
                }),
            }),
            0,
        )
        .unwrap();
    host.load_inline_mod("body_fw", "scripts/main.lua", PROVIDER, None, None)
        .unwrap();
    host.load_inline_mod("lua_user", "scripts/main.lua", "", None, None)
        .unwrap();
    assert_eq!(
        eval(
            &host,
            "lua_user",
            r#"return fablex.interop.get("native_fw/math", "^2").double(21)"#
        ),
        json!(42)
    );
    // Native caller reaching a Lua provider.
    let out = host
        .interop()
        .call(
            "native_user",
            ProviderKind::Native,
            "body_fw/bodies",
            Some(">=1"),
            "assign",
            &json!({ "actor": 1, "body": "b" }),
        )
        .unwrap();
    assert_eq!(out["ok"], json!(true));
}

#[test]
fn has_reports_core_and_bridge_capabilities() {
    let bridge = Arc::new(
        MockEngineBridge::new()
            .with_all_mock_domains()
            .with_capabilities(["bodies.assign"]),
    );
    let host = ScriptHost::new(ScriptHostOptions {
        engine_bridge: bridge,
        ..ScriptHostOptions::default()
    });
    host.load_inline_mod("caps_mod", "scripts/main.lua", "", None, None)
        .unwrap();
    assert_eq!(
        eval(
            &host,
            "caps_mod",
            r#"return { fablex.has("bodies.assign"), fablex.has("core.interop"), fablex.has("actors.events") }"#
        ),
        json!([true, true, false])
    );
}

#[test]
fn per_actor_cosave_from_lua_is_scoped_per_mod_and_actor() {
    let host = host();
    host.load_inline_mod(
        "body_fw",
        "scripts/main.lua",
        r#"
            local a = fablex.cosave.actor(42)
            a.set("body", { package = "athletic", weight = 0.5 })
            a:set("hair", "long")
            BIG = fablex.cosave.actor("9223372036854775813")
            BIG.set("body", "core-issued")
            FROM_TABLE = fablex.cosave.actor({ persistent_id = 42 }).get("hair")
            KEYS = a.keys()
            local ok = pcall(fablex.cosave.actor, 0)
            ZERO_OK = ok
        "#,
        None,
        None,
    )
    .unwrap();
    host.load_inline_mod(
        "other_mod",
        "scripts/main.lua",
        r#"OTHER = fablex.cosave.actor(42).get("body")"#,
        None,
        None,
    )
    .unwrap();
    assert_eq!(eval(&host, "body_fw", "return FROM_TABLE"), json!("long"));
    assert_eq!(
        eval(&host, "body_fw", "return KEYS"),
        json!(["body", "hair"])
    );
    assert_eq!(eval(&host, "body_fw", "return ZERO_OK"), json!(false));
    assert_eq!(
        eval(&host, "body_fw", "return BIG.id"),
        json!("9223372036854775813")
    );
    assert_eq!(eval(&host, "other_mod", "return OTHER"), JsonValue::Null);
    {
        let store = host.cosave().lock().unwrap();
        let view = store.scoped("body_fw").unwrap();
        assert_eq!(view.actor_ids(), vec![42, (1u64 << 63) | 5]);
        let body: JsonValue = view.actor(42).unwrap().get_json("body").unwrap().unwrap();
        assert_eq!(body["package"], json!("athletic"));
    }
    // Setting nil deletes.
    eval(
        &host,
        "body_fw",
        r#"fablex.cosave.actor(42).set("hair", nil)"#,
    );
    assert_eq!(
        eval(&host, "body_fw", r#"return fablex.cosave.actor(42).keys()"#),
        json!(["body"])
    );
}

/// A mod's native plugin writes bytes, which the scripts of the same mod may not be able to read.
#[test]
fn a_cosave_value_that_is_not_json_is_explained() {
    let host = host();
    host.load_inline_mod("both", "scripts/main.lua", "", None, None)
        .unwrap();
    host.cosave()
        .lock()
        .unwrap()
        .scoped_mut("both")
        .unwrap()
        .set("raw", Vec::new())
        .unwrap();
    let got = eval(
        &host,
        "both",
        r#"return tostring(select(2, pcall(fablex.cosave.get, "raw")))"#,
    );
    let text = got.as_str().unwrap();
    assert!(
        text.contains("'raw' is not JSON") && text.contains("native plugin"),
        "{text}"
    );
}
