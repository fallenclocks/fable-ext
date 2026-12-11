//! The `$defs/vpath` pattern in every schema accepts exactly the paths `VPath::new` accepts,
//! except Windows device names (`CON`, `nul.txt` ...): only `VPath::new` refuses those, because
//! the schemas must stay linear-time regexes (no lookahead).

use fablex_bridge_api::VPath;
use serde_json::{json, Value};

const SCHEMAS: [&str; 3] = [
    fablex_cli::schemas::MANIFEST_SCHEMA_JSON,
    fablex_cli::schemas::PATCH_SCHEMA_JSON,
    fablex_cli::schemas::LOAD_ORDER_SCHEMA_JSON,
];

fn corpus() -> Vec<String> {
    let mut paths: Vec<String> = [
        "Media/Data/Items.bxml",
        ".hidden",
        "Media/..weird",
        "Media/...test",
        "Media/.../test",
        "Media/console.bxml",
        "Media/nullify.bxml",
        "Media/com10.bxml",
        "Media/comx.bxml",
        "Media/Ünïcödé/角色.bxml",
        "Media/con",
        "CON",
        "Media/NUL.bxml",
        "Media/nul.tar.gz",
        "Media/con .bxml",
        "Media/con x.bxml",
        "Com1",
        "lpt0/x",
        "Media/COM\u{b9}.bxml",
        "Media/LPT\u{b3}",
        "Media/conin$",
        "Media/CONOUT$.txt",
        "Media/trailing./x",
        "Media/trailing /x",
        "Media/file.",
        "Media/ leading space",
        "Media/what?.bxml",
        "Media/a*b",
        "Media/a<b>",
        "Media/a|b",
        "Media/\"q\"",
        "a:b",
        "a\\b",
        "/a",
        "a/",
        "a//b",
        ".",
        "..",
        "a/./b",
        "a/../b",
        "bad\u{1}",
        "",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    paths.push("a".repeat(1024));
    paths.push("a".repeat(1025));
    paths
}

#[test]
fn schema_vpath_pattern_matches_vpath_new() {
    for (i, text) in SCHEMAS.iter().enumerate() {
        let schema: Value = serde_json::from_str(text).unwrap();
        let def = schema["$defs"]["vpath"].clone();
        assert!(def.is_object(), "schema {i} has no $defs/vpath");
        let validator = jsonschema::validator_for(&def).unwrap();
        for p in corpus() {
            let by_schema = validator.is_valid(&json!(p));
            let by_rust = VPath::new(p.clone()).is_ok()
                || (VPath::new(p.clone()).is_err()
                    && p.split('/')
                        .any(fablex_bridge_api::vpath::is_windows_reserved_name)
                    && p.split('/').all(|seg| {
                        fablex_bridge_api::vpath::is_windows_reserved_name(seg)
                            || VPath::new(seg.to_owned()).is_ok()
                    })
                    && p.chars().count() <= VPath::MAX_LEN);
            assert_eq!(
                by_schema, by_rust,
                "schema {i} and VPath::new disagree on {p:?} (schema: {by_schema}, rust: {by_rust})"
            );
        }
    }
}
