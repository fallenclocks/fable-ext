//! `fablex sync-sdk` — refreshes embedded LuaLS stubs, JSON Schemas, and C/C++ SDK headers
//! inside an existing mod project from the currently installed `fablex` CLI binary.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::cli::SyncSdkArgs;
use crate::schemas::SchemaKind;

/// Embedded C ABI header (`sdk-types/fablex_sdk.h`).
pub const SDK_HEADER: &str = include_str!("../../../../sdk-types/fablex_sdk.h");

/// Embedded C++17 RAII wrapper (`sdk-types/fablex.hpp`).
pub const SDK_CPP_WRAPPER: &str = include_str!("../../../../sdk-types/fablex.hpp");

/// Schema identifier for `fablex sync-sdk --json`.
pub const SYNC_SDK_SCHEMA: &str = "fablex.sync-sdk/1";

#[derive(Debug, Serialize)]
struct SyncSdkReport {
    schema: &'static str,
    ok: bool,
    dir: String,
    cli_version: &'static str,
    written: Vec<String>,
}

/// Writes the bundled mod-authoring Draft 2020-12 JSON Schemas into `<mod_dir>/.fablex/schemas/`.
pub(crate) fn write_mod_schemas(mod_dir: &Path) -> Result<Vec<String>, String> {
    let schemas_dir = mod_dir.join(".fablex").join("schemas");
    fs::create_dir_all(&schemas_dir)
        .map_err(|e| format!("failed to create '{}': {e}", schemas_dir.display()))?;
    let mut written = Vec::with_capacity(SchemaKind::MOD_AUTHOR_SCHEMAS.len());
    for &kind in SchemaKind::MOD_AUTHOR_SCHEMAS {
        let name = kind.short_file_name();
        let dest = schemas_dir.join(name);
        write_lf(&dest, kind.raw_json())?;
        written.push(format!(".fablex/schemas/{name}"));
    }
    Ok(written)
}

/// Writes the Lua API types of this CLI into `<mod_dir>/.fablex/types/`.
pub(crate) fn write_lua_types(mod_dir: &Path) -> Result<Vec<String>, String> {
    let types_dir = mod_dir.join(".fablex").join("types");
    fs::create_dir_all(&types_dir)
        .map_err(|e| format!("failed to create '{}': {e}", types_dir.display()))?;
    let stubs = fablex_script::generate_luals_stubs();
    let api_json = fablex_script::generate_api_json();
    write_lf(&types_dir.join("fablex_api.lua"), &stubs)?;
    write_lf(&types_dir.join("fablex_api.json"), &api_json)?;
    Ok(vec![
        ".fablex/types/fablex_api.lua".to_owned(),
        ".fablex/types/fablex_api.json".to_owned(),
    ])
}

/// Builds the VS Code `settings.json` payload wiring offline JSON Schema validation (and LuaLS
/// workspace settings when `is_lua` is true).
#[must_use]
pub(crate) fn build_vscode_settings(is_lua: bool) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    map.insert(
        "json.schemas".to_owned(),
        serde_json::json!([
            {
                "fileMatch": ["manifest.json"],
                "url": "./.fablex/schemas/manifest.schema.json"
            },
            {
                "fileMatch": ["patches/*.patch.json", "patches/**/*.patch.json"],
                "url": "./.fablex/schemas/patch.schema.json"
            },
            {
                "fileMatch": ["content/*.json", "content/**/*.json"],
                "url": "./.fablex/schemas/content.schema.json"
            },
            {
                "fileMatch": ["*.fablex.json", "**/*.fablex.json"],
                "url": "./.fablex/schemas/mesh_sidecar.schema.json"
            },
            {
                "fileMatch": ["character/extra_bones.json"],
                "url": "./.fablex/schemas/extra_bones.schema.json"
            },
            {
                "fileMatch": ["character/tags.json"],
                "url": "./.fablex/schemas/character_tags.schema.json"
            },
            {
                "fileMatch": ["character/bodies.json"],
                "url": "./.fablex/schemas/character_bodies.schema.json"
            },
            {
                "fileMatch": ["character/morphs.json"],
                "url": "./.fablex/schemas/character_morphs.schema.json"
            },
            {
                "fileMatch": ["world/*.json", "world/**/*.json"],
                "url": "./.fablex/schemas/spatial_delta.schema.json"
            },
            {
                "fileMatch": ["quests/*.json", "quests/**/*.json"],
                "url": "./.fablex/schemas/quest_graph.schema.json"
            }
        ]),
    );
    if is_lua {
        map.insert(
            "Lua.runtime.version".to_owned(),
            serde_json::json!("Lua 5.4"),
        );
        map.insert(
            "Lua.workspace.library".to_owned(),
            serde_json::json!([".fablex/types"]),
        );
        map.insert(
            "Lua.workspace.checkThirdParty".to_owned(),
            serde_json::json!(false),
        );
    }
    serde_json::Value::Object(map)
}

/// Executes `fablex sync-sdk [dir] [--native] [--lua] [--json]`.
pub fn execute(args: &SyncSdkArgs) -> Result<(), String> {
    let mod_dir = args.dir.clone().unwrap_or_else(|| PathBuf::from("."));
    if !mod_dir.is_dir() {
        return Err(format!(
            "mod directory '{}' does not exist or is not a directory",
            mod_dir.display()
        ));
    }
    if !mod_dir.join("manifest.json").is_file() {
        return Err(format!(
            "'{}' does not contain a manifest.json; point `fablex sync-sdk` at a mod folder",
            mod_dir.display()
        ));
    }

    let mut written = write_mod_schemas(&mod_dir)?;

    let wants_lua = args.lua
        || mod_dir.join("scripts").is_dir()
        || mod_dir.join(".luarc.json").is_file()
        || mod_dir.join(".fablex").join("types").is_dir();

    if wants_lua {
        written.extend(write_lua_types(&mod_dir)?);
    }

    let wants_native =
        args.native || mod_dir.join("include").is_dir() || mod_dir.join("CMakeLists.txt").is_file();

    if wants_native {
        let include_dir = mod_dir.join("include");
        fs::create_dir_all(&include_dir)
            .map_err(|e| format!("failed to create '{}': {e}", include_dir.display()))?;
        write_lf(&include_dir.join("fablex_sdk.h"), SDK_HEADER)?;
        write_lf(&include_dir.join("fablex.hpp"), SDK_CPP_WRAPPER)?;
        written.push("include/fablex_sdk.h".to_owned());
        written.push("include/fablex.hpp".to_owned());
    }

    if args.json {
        let report = SyncSdkReport {
            schema: SYNC_SDK_SCHEMA,
            ok: true,
            dir: mod_dir.display().to_string(),
            cli_version: crate::CLI_VERSION,
            written,
        };
        println!(
            "{}",
            serde_json::to_string_pretty(&report)
                .map_err(|e| format!("failed to serialize sync-sdk report: {e}"))?
        );
    } else {
        println!(
            "Synced {} SDK/schema file(s) in {} (fablex {})",
            written.len(),
            mod_dir.display(),
            crate::CLI_VERSION
        );
        for item in &written {
            println!("  {item}");
        }
    }
    Ok(())
}

pub(crate) fn write_lf(path: &Path, content: &str) -> Result<(), String> {
    let normalized = content.replace("\r\n", "\n");
    fs::write(path, normalized.as_bytes())
        .map_err(|e| format!("failed to write '{}': {e}", path.display()))
}
