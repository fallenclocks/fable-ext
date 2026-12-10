//! Verifies that `sdk-types/fablex_api.lua` matches `fablex_script::generate_luals_stubs()`
//! byte-for-byte with LF line endings and complete LuaLS / LuaCATS declarations.
//!
//! Also checks `sdk-types/fablex_api.json`, the machine-readable reference built from the stubs.
//!
//! Set `FABLEX_UPDATE_LUA_STUBS=1` to regenerate `sdk-types/fablex_api.lua` and `fablex_api.json`.

use std::path::{Path, PathBuf};

use fablex_script::generate_luals_stubs;

fn stubs_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
        .join("sdk-types")
        .join("fablex_api.lua")
}

#[test]
fn luals_stubs_are_in_sync_and_complete() {
    let generated = generate_luals_stubs();
    assert!(
        !generated.is_empty(),
        "generated LuaLS stubs must not be empty"
    );
    assert!(
        !generated.as_bytes().windows(2).any(|w| w == b"\r\n"),
        "generated LuaLS stubs must use Unix LF line endings only"
    );

    for required in [
        "---@meta",
        "---@class",
        "---@param",
        "---@return",
        "fablex.log",
        "fablex.mod",
        "fablex.config",
        "fablex.cosave",
        "fablex.events",
        "fablex.hooks",
        "fablex.domains",
        "character",
        "ui",
        "economy",
        "npc_social",
        "combat",
        "world",
    ] {
        assert!(
            generated.contains(required),
            "generated LuaLS stubs missing required symbol/annotation '{required}'"
        );
    }

    let target = stubs_path();
    if std::env::var_os("FABLEX_UPDATE_LUA_STUBS").as_deref() == Some("1".as_ref()) {
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).expect("create sdk-types directory");
        }
        std::fs::write(&target, generated.as_bytes()).expect("write sdk-types/fablex_api.lua");
    }

    let on_disk = std::fs::read_to_string(&target).unwrap_or_else(|e| {
        panic!(
            "Failed reading {}: {e}. Run `FABLEX_UPDATE_LUA_STUBS=1 cargo test -p fablex-script --test luals_sync`.",
            target.display()
        )
    });
    assert!(
        !on_disk.contains("\r\n"),
        "{} must use LF line endings",
        target.display()
    );
    assert_eq!(
        on_disk,
        generated,
        "{} is out of date with generate_luals_stubs(); run `FABLEX_UPDATE_LUA_STUBS=1 cargo test -p fablex-script --test luals_sync`",
        target.display()
    );
}

#[test]
fn api_json_is_in_sync() {
    let generated = fablex_script::generate_api_json();
    let target = stubs_path().with_file_name("fablex_api.json");
    if std::env::var_os("FABLEX_UPDATE_LUA_STUBS").as_deref() == Some("1".as_ref()) {
        std::fs::write(&target, generated.as_bytes()).expect("write sdk-types/fablex_api.json");
    }
    let on_disk = std::fs::read_to_string(&target).unwrap_or_default();
    assert_eq!(
        on_disk,
        generated,
        "{} is out of date; run `cargo run -p fablex-cli -- codegen` or \
         `FABLEX_UPDATE_LUA_STUBS=1 cargo test -p fablex-script --test luals_sync`",
        target.display()
    );
    let parsed: serde_json::Value = serde_json::from_str(&on_disk).expect("valid JSON");
    assert_eq!(parsed["schema"], fablex_script::api_json::API_JSON_SCHEMA);
}
