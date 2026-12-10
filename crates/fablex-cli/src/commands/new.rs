//! `fablex new` — scaffolds a schema-valid mod directory for Tier 1 (`asset`),
//! Tier 2 (`script`), or Tier 3 (`native`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use fablex_sdk::validate_mod_id;
use forzatech_formats::{BxmlDocument, BxmlNode, BxmlValue};

use crate::cli::{ModTier, NewArgs};
use crate::schemas::{SchemaKind, SchemaSuite};

/// Executes `fablex new <mod_id> --tier <asset|script|native> [--dir <path>]`.
pub fn execute(args: &NewArgs) -> Result<(), String> {
    if args.mod_id.contains('/') || args.mod_id.contains('\\') || args.mod_id.contains("..") {
        return Err(format!(
            "invalid mod_id '{}': must not contain path separators or '..'",
            args.mod_id
        ));
    }
    validate_mod_id(&args.mod_id).map_err(|e| format!("invalid mod_id '{}': {e}", args.mod_id))?;

    let parent_dir = args.dir.clone().unwrap_or_else(|| PathBuf::from("."));
    let mod_dir = parent_dir.join(&args.mod_id);

    if mod_dir.exists() {
        if !mod_dir.is_dir() {
            return Err(format!(
                "refusing to overwrite '{}': path exists and is not a directory",
                mod_dir.display()
            ));
        }
        let mut entries = fs::read_dir(&mod_dir)
            .map_err(|e| format!("failed to inspect '{}': {e}", mod_dir.display()))?;
        if entries
            .next()
            .transpose()
            .map_err(|e| e.to_string())?
            .is_some()
        {
            return Err(format!(
                "refusing to overwrite existing non-empty directory '{}'",
                mod_dir.display()
            ));
        }
    }

    let display_name = title_case_mod_id(&args.mod_id);
    let manifest_val = build_manifest_json(&args.mod_id, &display_name, args.tier);

    // Self-verify scaffolded manifest against the locked schema before writing to disk.
    let schemas = SchemaSuite::compile()?;
    let mf_errors = schemas.validate(SchemaKind::Manifest, &manifest_val);
    if !mf_errors.is_empty() {
        return Err(format!(
            "internal error: scaffolded manifest failed schema validation: {}",
            mf_errors.join("; ")
        ));
    }

    fs::create_dir_all(&mod_dir)
        .map_err(|e| format!("failed to create '{}': {e}", mod_dir.display()))?;

    let manifest_str = serde_json::to_string_pretty(&manifest_val)
        .map_err(|e| format!("failed to serialize manifest.json: {e}"))?;
    write_lf(&mod_dir.join("manifest.json"), &format!("{manifest_str}\n"))?;

    let config_defaults = format!(
        "# Default configuration for {display_name} ({id})\n\
         # Users override these values in FableExtMods/_config/{id}.toml\n\n\
         [general]\n\
         enabled = true\n",
        id = args.mod_id
    );
    write_lf(&mod_dir.join("config.defaults.toml"), &config_defaults)?;

    match args.tier {
        ModTier::Asset => scaffold_asset_tier(&mod_dir, &args.mod_id, &schemas)?,
        ModTier::Script => scaffold_script_tier(&mod_dir, &args.mod_id)?,
        ModTier::Native => scaffold_native_tier(&mod_dir, &args.mod_id, &display_name)?,
    }

    println!(
        "Scaffolded {} mod '{}' at {}",
        args.tier.as_str(),
        args.mod_id,
        mod_dir.display()
    );
    Ok(())
}

fn build_manifest_json(mod_id: &str, display_name: &str, tier: ModTier) -> serde_json::Value {
    let tiers = match tier {
        ModTier::Asset => serde_json::json!({
            "assets": true,
            "patches": ["patches/sample.patch.json"]
        }),
        ModTier::Script => serde_json::json!({
            "scripts": ["scripts/init.lua"]
        }),
        ModTier::Native => serde_json::json!({
            "plugins": []
        }),
    };

    serde_json::json!({
        "schema_version": 1,
        "mod_id": mod_id,
        "name": display_name,
        "version": "0.1.0",
        "abi_version": format!("{}.{}", fablex_abi::FABLEX_ABI_MAJOR, fablex_abi::FABLEX_ABI_MINOR),
        "author": "FableExt Mod Author",
        "description": format!("FableExt {} tier mod scaffold for {display_name}.", tier.as_str()),
        "license": "MIT OR Apache-2.0",
        "tiers": tiers
    })
}

fn scaffold_asset_tier(mod_dir: &Path, mod_id: &str, schemas: &SchemaSuite) -> Result<(), String> {
    let patch_val = serde_json::json!({
        "schema_version": 1,
        "target": "Media/Data/Sample.bxml",
        "description": format!("Sample composable patch for {mod_id}"),
        "operations": [
            {
                "op": "add",
                "path": "Items/Weapon[@id='sword_iron']/@base_damage",
                "value": 5,
                "value_type": "i32",
                "comment": "Sample +5 iron sword damage bonus"
            }
        ]
    });

    let patch_errors = schemas.validate(SchemaKind::Patch, &patch_val);
    if !patch_errors.is_empty() {
        return Err(format!(
            "internal error: scaffolded patch failed schema validation: {}",
            patch_errors.join("; ")
        ));
    }

    let patches_dir = mod_dir.join("patches");
    fs::create_dir_all(&patches_dir)
        .map_err(|e| format!("failed to create '{}': {e}", patches_dir.display()))?;
    let patch_str = serde_json::to_string_pretty(&patch_val)
        .map_err(|e| format!("failed to serialize sample.patch.json: {e}"))?;
    write_lf(
        &patches_dir.join("sample.patch.json"),
        &format!("{patch_str}\n"),
    )?;

    // Also emit a valid canonical sample .bxml under assets/ so `fablex inspect` and
    // `fablex inspect --trace --patches` work out of the box.
    let assets_data_dir = mod_dir.join("assets").join("Media").join("Data");
    fs::create_dir_all(&assets_data_dir)
        .map_err(|e| format!("failed to create '{}': {e}", assets_data_dir.display()))?;

    let mut weapon_attrs = BTreeMap::new();
    weapon_attrs.insert("id".to_owned(), BxmlValue::String("sword_iron".to_owned()));
    weapon_attrs.insert(
        "name".to_owned(),
        BxmlValue::String("Iron Sword".to_owned()),
    );
    weapon_attrs.insert("base_damage".to_owned(), BxmlValue::I32(25));
    weapon_attrs.insert("crit_chance".to_owned(), BxmlValue::F32(0.1));

    let weapon_node = BxmlNode {
        tag: "Weapon".to_owned(),
        attributes: weapon_attrs,
        children: Vec::new(),
    };
    let mut root = BxmlNode::new("Items");
    root.children.push(weapon_node);
    let bxml_doc = BxmlDocument::new(root);
    let bxml_bytes = bxml_doc
        .to_bytes()
        .map_err(|e| format!("failed to encode sample .bxml: {e}"))?;
    fs::write(assets_data_dir.join("Sample.bxml"), bxml_bytes)
        .map_err(|e| format!("failed to write Sample.bxml: {e}"))?;

    Ok(())
}

fn scaffold_script_tier(mod_dir: &Path, mod_id: &str) -> Result<(), String> {
    let scripts_dir = mod_dir.join("scripts");
    fs::create_dir_all(&scripts_dir)
        .map_err(|e| format!("failed to create '{}': {e}", scripts_dir.display()))?;

    let init_lua = format!(
        "-- Tier 2 sandboxed Lua 5.4 entrypoint for '{mod_id}'\n\
         local VERSION <const> = \"0.1.0\"\n\n\
         if fablex and fablex.log then\n\
           fablex.log.info(\"[{mod_id}] initialized v\" .. VERSION)\n\
         end\n\n\
         if fablex and fablex.hooks then\n\
           fablex.hooks.register(\"world_ready\", function(_ctx)\n\
             if fablex.log then\n\
               fablex.log.debug(\"[{mod_id}] world_ready hook fired\")\n\
             end\n\
             return \"continue\"\n\
           end)\n\
         end\n"
    );
    write_lf(&scripts_dir.join("init.lua"), &init_lua)?;

    let luarc = serde_json::json!({
        "$schema": "https://raw.githubusercontent.com/LuaLS/vscode-lua/master/setting/schema.json",
        "runtime.version": "Lua 5.4",
        "workspace.library": [
            "sdk-types"
        ],
        "workspace.checkThirdParty": false,
        "diagnostics.globals": [
            "fablex"
        ]
    });
    let luarc_str = serde_json::to_string_pretty(&luarc)
        .map_err(|e| format!("failed to serialize .luarc.json: {e}"))?;
    write_lf(&mod_dir.join(".luarc.json"), &format!("{luarc_str}\n"))?;

    Ok(())
}

fn scaffold_native_tier(mod_dir: &Path, mod_id: &str, display_name: &str) -> Result<(), String> {
    let plugins_dir = mod_dir.join("plugins");
    fs::create_dir_all(&plugins_dir)
        .map_err(|e| format!("failed to create '{}': {e}", plugins_dir.display()))?;
    write_lf(
        &plugins_dir.join(".gitkeep"),
        "# Place compiled <mod_id>.dll plugin binaries here and declare them in manifest.json tiers.plugins\n",
    )?;

    let src_dir = mod_dir.join("src");
    fs::create_dir_all(&src_dir)
        .map_err(|e| format!("failed to create '{}': {e}", src_dir.display()))?;

    let crate_name = mod_id.replace('-', "_");
    let struct_name = pascal_case_ident(mod_id);

    let cargo_toml = format!(
        "[package]\n\
         name = \"{mod_id}\"\n\
         version = \"0.1.0\"\n\
         edition = \"2021\"\n\n\
         [lib]\n\
         name = \"{crate_name}\"\n\
         crate-type = [\"cdylib\"]\n\n\
         [dependencies]\n\
         fablex-abi = \"0.1\"\n\
         fablex-sdk = \"0.1\"\n\n\
         [dev-dependencies]\n\
         fablex-bridge-api = \"0.1\"\n"
    );
    write_lf(&mod_dir.join("Cargo.toml"), &cargo_toml)?;

    let lib_rs = format!(
        "//! Tier 3 native FableExt plugin template for {display_name} (`{mod_id}`).\n\
         //! See `sdk-types/fablex_sdk.h` for the stable C ABI contract (`fablex_plugin_entry`).\n\n\
         use fablex_sdk::{{export_fablex_plugin, FablexLogLevel, FablexPlugin, FablexStatus, HostApi}};\n\n\
         #[derive(Default)]\n\
         pub struct {struct_name}Plugin;\n\n\
         impl FablexPlugin for {struct_name}Plugin {{\n\
             fn mod_id(&self) -> &'static str {{\n\
                 \"{mod_id}\"\n\
             }}\n\n\
             fn on_register(&mut self, host: &HostApi) -> Result<(), FablexStatus> {{\n\
                 host.log(FablexLogLevel::Info, \"[{mod_id}] native plugin registered\");\n\
                 Ok(())\n\
             }}\n\n\
             fn on_world_ready(&mut self, host: &HostApi) -> Result<(), FablexStatus> {{\n\
                 if let Some(economy) = host.economy() {{\n\
                     let _ = economy;\n\
                     host.log(FablexLogLevel::Debug, \"[{mod_id}] economy domain available\");\n\
                 }}\n\
                 Ok(())\n\
             }}\n\
         }}\n\n\
         export_fablex_plugin!({struct_name}Plugin);\n\n\
         #[cfg(test)]\n\
         mod tests {{\n\
             use fablex_bridge_api::{{EngineBridge, GameBuildInfo, MockEngineBridge}};\n\n\
             #[test]\n\
             fn mock_engine_bridge_smoke() {{\n\
                 let bridge = MockEngineBridge::new(GameBuildInfo::new(\"1.0.0\", 1));\n\
                 assert_eq!(bridge.build_info().version, \"1.0.0\");\n\
                 assert!(bridge.query_rpg_domain().economy().is_some());\n\
             }}\n\
         }}\n"
    );
    write_lf(&src_dir.join("lib.rs"), &lib_rs)?;

    Ok(())
}

fn write_lf(path: &Path, content: &str) -> Result<(), String> {
    let normalized = content.replace("\r\n", "\n");
    fs::write(path, normalized.as_bytes())
        .map_err(|e| format!("failed to write '{}': {e}", path.display()))
}

fn title_case_mod_id(mod_id: &str) -> String {
    mod_id
        .split(['_', '-'])
        .filter(|seg| !seg.is_empty())
        .map(|seg| {
            let mut chars = seg.chars();
            match chars.next() {
                Some(first) => {
                    let mut out = first.to_uppercase().to_string();
                    out.push_str(chars.as_str());
                    out
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn pascal_case_ident(mod_id: &str) -> String {
    let raw: String = mod_id
        .split(['_', '-'])
        .filter(|seg| !seg.is_empty())
        .map(|seg| {
            let mut chars = seg.chars();
            match chars.next() {
                Some(first) => {
                    let mut out = first.to_uppercase().to_string();
                    out.push_str(chars.as_str());
                    out
                }
                None => String::new(),
            }
        })
        .collect();
    if raw.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        format!("Mod{raw}")
    } else if raw.is_empty() {
        "FableMod".to_owned()
    } else {
        raw
    }
}
