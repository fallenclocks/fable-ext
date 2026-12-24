//! Keeps the generated Lua API reference pages (`docs/src/content/docs/reference/lua/`) in step
//! with the stubs and `docs/lua-api-notes.toml`, and runs every example in the mock game.
//!
//! Set `FABLEX_UPDATE_LUA_DOCS=1` to rewrite the pages and `docs/src/lua-api-sidebar.mjs`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fablex_bridge_api::{EngineBridge, MockEngineBridge};
use fablex_script::api_docs::{generate_lua_reference, note_keys, sidebar_module, FunctionNote};
use fablex_script::{ScriptHost, ScriptHostOptions};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn pages_dir() -> PathBuf {
    repo_root().join("docs/src/content/docs/reference/lua")
}

fn load_notes() -> BTreeMap<String, FunctionNote> {
    let text = fs::read_to_string(repo_root().join("docs/lua-api-notes.toml")).unwrap();
    toml::from_str(&text).expect("docs/lua-api-notes.toml parses")
}

#[test]
fn notes_cover_every_function_and_name_only_real_ones() {
    let notes = load_notes();
    let keys = note_keys();
    for key in notes.keys() {
        assert!(
            keys.contains(key),
            "docs/lua-api-notes.toml has notes for `{key}`, which is not in the Lua API"
        );
    }
    let missing: Vec<&String> = keys
        .iter()
        .filter(|k| notes.get(*k).and_then(|n| n.example.as_ref()).is_none())
        .collect();
    assert!(
        missing.is_empty(),
        "add an `example` to docs/lua-api-notes.toml for: {missing:?}"
    );
}

#[test]
fn generated_pages_are_in_sync() {
    let pages = generate_lua_reference(&load_notes());
    let sidebar = sidebar_module(&pages);
    let sidebar_path = repo_root().join("docs/src/lua-api-sidebar.mjs");

    if std::env::var_os("FABLEX_UPDATE_LUA_DOCS").as_deref() == Some("1".as_ref()) {
        let dir = pages_dir();
        if dir.is_dir() {
            fs::remove_dir_all(&dir).unwrap();
        }
        fs::create_dir_all(&dir).unwrap();
        for page in &pages {
            fs::write(dir.join(&page.file), &page.markdown).unwrap();
        }
        fs::write(&sidebar_path, &sidebar).unwrap();
        return;
    }

    let hint = "regenerate with: FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs";
    let mut on_disk: Vec<String> = fs::read_dir(pages_dir())
        .unwrap_or_else(|e| panic!("{}: {e}; {hint}", pages_dir().display()))
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    on_disk.sort();
    let mut expected: Vec<String> = pages.iter().map(|p| p.file.clone()).collect();
    expected.sort();
    assert_eq!(
        on_disk, expected,
        "pages under reference/lua/ differ; {hint}"
    );
    for page in &pages {
        let current = fs::read_to_string(pages_dir().join(&page.file))
            .unwrap()
            .replace("\r\n", "\n");
        assert!(
            current == page.markdown,
            "reference/lua/{} is out of date; {hint}",
            page.file
        );
    }
    let current = fs::read_to_string(&sidebar_path)
        .unwrap_or_default()
        .replace("\r\n", "\n");
    assert!(
        current == sidebar,
        "docs/src/lua-api-sidebar.mjs is out of date; {hint}"
    );
}

/// A host with every RPG domain and gameplay function on, plus a framework mod for the
/// interop examples to call.
fn example_host() -> ScriptHost {
    let bridge = Arc::new(
        MockEngineBridge::new()
            .with_mock_gameplay()
            .with_records(fablex_bridge_api::InMemoryWorldRecords::example())
            .with_mock_actuators()
            .with_cosave_isolation()
            .with_all_mock_domains(),
    );
    let host = ScriptHost::new(ScriptHostOptions {
        engine_bridge: bridge as Arc<dyn EngineBridge>,
        ..Default::default()
    });
    host.load_inline_mod(
        "example_framework",
        "scripts/init.lua",
        r#"fablex.interop.provide("greetings", "1.0.0", {
             hello = function(args) return { text = "Hello, " .. tostring(args and args.name) } end,
           })"#,
        None,
        None,
    )
    .unwrap();
    host
}

#[test]
fn every_example_runs_in_the_mock_game() {
    let notes = load_notes();
    let mut failures = Vec::new();
    let mut ran = 0;
    for (key, note) in &notes {
        let Some(example) = note.example.as_deref() else {
            continue;
        };
        if note.run == Some(false) {
            continue;
        }
        let host = example_host();
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("config.defaults.toml"),
            "[cheats]\ndamage_scale = 1.0\ngod_mode = false\n",
        )
        .unwrap();
        if let Err(d) = host.load_inline_mod(
            "example",
            "scripts/init.lua",
            example,
            None,
            Some(dir.path()),
        ) {
            failures.push(format!("{key}: {} / {}", d.what, d.why));
            continue;
        }
        for stage in ["on_init", "on_world_pre_init", "on_world_ready"] {
            for d in host.dispatch_lifecycle_global(stage, None) {
                failures.push(format!("{key} ({stage}): {} / {}", d.what, d.why));
            }
        }
        for _ in 0..180 {
            host.run_frame(1.0 / 60.0);
        }
        let quarantined: Vec<String> = host
            .take_diagnostics()
            .into_iter()
            .filter(|d| d.severity == fablex_scene::Severity::Error)
            .map(|d| format!("{key}: {} / {}", d.what, d.why))
            .collect();
        failures.extend(quarantined);
        ran += 1;
    }
    assert!(ran > 50, "only {ran} examples ran");
    assert!(
        failures.is_empty(),
        "{} example(s) failed in the mock game:\n  {}",
        failures.len(),
        failures.join("\n  ")
    );
}

#[test]
fn stability_levels_and_threading_contract_match_single_source() {
    use fablex_script::stability::namespace_stability;

    let stubs = fablex_script::generate_luals_stubs();
    let api = fablex_script::lua_api();
    let pages = generate_lua_reference(&load_notes());

    // Every preview function carries its stability level in both stubs and fablex_api.json.
    for func in &api.functions {
        let expected = namespace_stability(&func.path);
        assert_eq!(func.stability, expected.as_str(), "{}", func.path);
    }
    assert!(
        stubs.contains("Stability: Preview until verified in game"),
        "LuaLS stubs must mark preview namespaces"
    );

    // Reference pages carry the stability level and threading contract (#284, #271).
    let fablex_page = pages.iter().find(|p| p.file == "fablex.md").unwrap();
    assert!(
        fablex_page.markdown.contains("frame thread") && fablex_page.markdown.contains("Threading"),
        "fablex.md must document the frame-thread threading contract"
    );
    let player_page = pages.iter().find(|p| p.file == "player.md").unwrap();
    assert!(
        player_page
            .markdown
            .contains("Preview until verified in game"),
        "player.md must be marked Preview until verified in game"
    );

    // Header carries the threading contract too (#271).
    let header = fs::read_to_string(repo_root().join("sdk-types/fablex_sdk.h")).unwrap();
    assert!(
        header.contains("Threading contract") && header.contains("frame thread"),
        "sdk-types/fablex_sdk.h must document the threading contract"
    );

    // No docs page still claims the entire Lua API is stable from launch (#284).
    let docs_root = repo_root().join("docs/src/content/docs");
    let mut stack = vec![docs_root];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if matches!(p.extension().and_then(|e| e.to_str()), Some("md" | "mdx")) {
                let text = fs::read_to_string(&p).unwrap();
                assert!(
                    !text.contains("The Lua API's shape is stable from launch;")
                        && !text.contains(
                            "The shape of these functions is stable from launch, except `fablex.ui`"
                        )
                        && !text.contains(
                            "Lua API (`fablex.*`, except `fablex.ui` and `fablex.domains`"
                        ),
                    "{} still claims the whole Lua API is stable from launch",
                    p.display()
                );
            }
        }
    }
}
