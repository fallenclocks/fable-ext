//! Verifies §5.4 Rule 4 (F-31): no stable Lua or native API function leaks a raw engine
//! content number. Content records are always identified by full `<mod_id>:<name>` strings.

use std::path::Path;

#[test]
fn no_stable_lua_or_native_api_returns_a_raw_content_number() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");

    // 1. Scan sdk-types/fablex_api.json for any content/item/stat function returning a raw number.
    let api_json_path = root.join("sdk-types/fablex_api.json");
    let raw = std::fs::read_to_string(&api_json_path).expect("read fablex_api.json");
    let api: serde_json::Value = serde_json::from_str(&raw).expect("parse fablex_api.json");

    let mut offenders = Vec::new();
    if let Some(funcs) = api["functions"].as_array() {
        for f in funcs {
            let path = f["path"].as_str().unwrap_or("");
            if !path.starts_with("fablex.content.") && !path.contains("raw_id") {
                continue;
            }
            if let Some(returns) = f["returns"].as_array() {
                for r in returns {
                    let ty = r["ty"].as_str().unwrap_or("");
                    let name = r["name"].as_str().unwrap_or("");
                    let looks_raw = ty == "integer"
                        || ty == "number"
                        || name.contains("raw")
                        || name.contains("engine_id");
                    // `count()` returning how many records exist is a count, not a raw ID.
                    if looks_raw && !path.ends_with(".count") {
                        offenders.push(format!("Lua {path} returns {name}: {ty}"));
                    }
                }
            }
        }
    }

    // 2. Scan sdk-types/fablex_sdk.h for any function exposing raw content/item IDs.
    let header_path = root.join("sdk-types/fablex_sdk.h");
    let header = std::fs::read_to_string(&header_path).expect("read fablex_sdk.h");
    for (lineno, line) in header.lines().enumerate() {
        let lower = line.to_ascii_lowercase();
        if (lower.contains("content_raw")
            || lower.contains("item_raw_id")
            || lower.contains("raw_content_id"))
            && !line.trim_start().starts_with("//")
            && !line.trim_start().starts_with('*')
        {
            offenders.push(format!("C ABI line {}: {}", lineno + 1, line.trim()));
        }
    }

    assert!(
        offenders.is_empty(),
        "Rule 4 violation: stable API must never expose raw content numbers:\n{}",
        offenders.join("\n")
    );
}
