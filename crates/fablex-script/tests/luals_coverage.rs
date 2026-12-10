//! Keeps the LuaLS stubs honest: every function a mod can call on the `fablex` table must be
//! declared in `generate_luals_stubs()` (and so in `fablex_api.json`), and every declared function
//! must exist at runtime.
//!
//! The runtime side is read from a live sandboxed VM with every mock domain enabled, so a new
//! binding without a stub (no editor autocomplete) or a stub for a removed binding fails here.

use std::collections::BTreeSet;

use fablex_script::{lua_api, ScriptHost};

const WALK_FABLEX: &str = r#"
local out = {}
local seen = {}
local function walk(tbl, path)
  if seen[tbl] then return end
  seen[tbl] = true
  for k, v in pairs(tbl) do
    if type(k) == "string" then
      local p = path .. "." .. k
      if type(v) == "function" then
        out[#out + 1] = p
      elseif type(v) == "table" then
        walk(v, p)
      end
    end
  end
end
walk(fablex, "fablex")
table.sort(out)
return out
"#;

fn runtime_functions() -> BTreeSet<String> {
    let host = ScriptHost::with_mock_bridge();
    host.load_inline_mod("luals_coverage", "init.lua", "-- empty", None, None)
        .expect("inline mod loads");
    let json = host
        .eval_json_in_mod("luals_coverage", "walk.lua", WALK_FABLEX)
        .expect("walk runs");
    json.as_array()
        .expect("array of paths")
        .iter()
        .map(|v| v.as_str().expect("string path").to_owned())
        .collect()
}

/// Every function path in the API reference, which is parsed from the LuaLS stubs.
fn stub_functions() -> BTreeSet<String> {
    lua_api().functions.into_iter().map(|f| f.path).collect()
}

#[test]
fn every_lua_binding_has_a_luals_stub_and_vice_versa() {
    let runtime = runtime_functions();
    let stubs = stub_functions();

    let missing_stub: Vec<_> = runtime.difference(&stubs).collect();
    let missing_binding: Vec<_> = stubs.difference(&runtime).collect();

    assert!(
        missing_stub.is_empty(),
        "these Lua functions exist at runtime but have no LuaLS stub (no editor autocomplete); \
         add them to fablex_script::codegen and regenerate with \
         FABLEX_UPDATE_LUA_STUBS=1 cargo test -p fablex-script --test luals_sync:\n  {}",
        missing_stub
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join("\n  ")
    );
    assert!(
        missing_binding.is_empty(),
        "these LuaLS stubs describe functions that do not exist at runtime:\n  {}",
        missing_binding
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join("\n  ")
    );
    assert!(
        runtime.len() > 40,
        "walk found too few functions; is the mock bridge missing domains?"
    );
}
