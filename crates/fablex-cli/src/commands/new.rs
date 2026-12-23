//! `fablex new` — scaffolds a schema-valid mod: Tier 1 assets/patches, a Lua mod with editor
//! autocomplete, or a native plugin in Rust (cargo) or C++ (CMake). Every scaffold runs in
//! `fablex run` as generated; CI builds and runs all three.

use std::fs;
use std::path::{Path, PathBuf};

use fablex_formats::{BxmlDocument, BxmlNode};
use fablex_sdk::validate_mod_id;

use crate::cli::{ModLang, ModTier, NewArgs};
use crate::schemas::{SchemaKind, SchemaSuite};

/// What `fablex new` scaffolds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Asset,
    Lua,
    Rust,
    Cpp,
}

impl Kind {
    fn resolve(lang: Option<ModLang>, tier: Option<ModTier>) -> Result<Self, String> {
        match (lang, tier) {
            (Some(ModLang::Lua), None | Some(ModTier::Script)) | (None, Some(ModTier::Script)) => {
                Ok(Self::Lua)
            }
            (Some(ModLang::Rust), None | Some(ModTier::Native)) | (None, Some(ModTier::Native)) => {
                Ok(Self::Rust)
            }
            (Some(ModLang::Cpp), None | Some(ModTier::Native)) => Ok(Self::Cpp),
            (None, Some(ModTier::Asset)) => Ok(Self::Asset),
            (Some(lang), Some(tier)) => Err(format!(
                "--lang {} does not go with --tier {} (Lua is the script tier; Rust and C++ are native)",
                format!("{lang:?}").to_ascii_lowercase(),
                tier.as_str()
            )),
            (None, None) => Err(
                "choose a language: --lang lua, --lang rust or --lang cpp (or --tier asset for a \
                 patch/asset-only mod)"
                    .to_owned(),
            ),
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Asset => "asset",
            Self::Lua => "Lua",
            Self::Rust => "Rust native",
            Self::Cpp => "C++ native",
        }
    }
}

const ASSET_README: &str = include_str!("../../templates/asset/README.md");
const ASSET_AGENTS: &str = include_str!("../../templates/asset/AGENTS.md");
const LUA_INIT: &str = include_str!("../../templates/lua/init.lua");
const LUA_SMOKE_TEST: &str = include_str!("../../templates/lua/smoke.test.lua");
const LUA_TASKS: &str = include_str!("../../templates/lua/tasks.json");
const LUA_CONFIG: &str = include_str!("../../templates/lua/config.defaults.toml");
const LUA_README: &str = include_str!("../../templates/lua/README.md");
const LUA_AGENTS: &str = include_str!("../../templates/lua/AGENTS.md");
const RUST_CARGO: &str = include_str!("../../templates/rust/Cargo.toml.tmpl");
const RUST_LIB: &str = include_str!("../../templates/rust/lib.rs");
const RUST_README: &str = include_str!("../../templates/rust/README.md");
const RUST_AGENTS: &str = include_str!("../../templates/rust/AGENTS.md");
const CPP_CMAKE: &str = include_str!("../../templates/cpp/CMakeLists.txt");
const CPP_PLUGIN: &str = include_str!("../../templates/cpp/plugin.cpp");
const CPP_README: &str = include_str!("../../templates/cpp/README.md");
const CPP_AGENTS: &str = include_str!("../../templates/cpp/AGENTS.md");
/// Points Claude Code at `AGENTS.md` (other assistants read `AGENTS.md` directly).
const CLAUDE_MD: &str = include_str!("../../templates/common/CLAUDE.md");
const GITIGNORE: &str = include_str!("../../templates/common/gitignore");
const COMMON_TASKS: &str = include_str!("../../templates/common/tasks.json");
const VSCODE_EXTENSIONS: &str = include_str!("../../templates/common/vscode-extensions.json");
/// The C header and Lua stubs this CLI was built with, copied into new mods.
const SDK_HEADER: &str = include_str!("../../../../sdk-types/fablex_sdk.h");
const SDK_CPP_WRAPPER: &str = include_str!("../../../../sdk-types/fablex.hpp");
const LUA_STUBS: &str = include_str!("../../../../sdk-types/fablex_api.lua");
const LUA_API_JSON: &str = include_str!("../../../../sdk-types/fablex_api.json");
/// Where Rust mods get the SDK crates from unless `--sdk-path` is given.
const SDK_GIT: &str = "https://github.com/fallenclocks/fable-ext";

/// Names a template can use.
struct Names<'a> {
    mod_id: &'a str,
    display: String,
    crate_name: String,
    struct_name: String,
}

impl Names<'_> {
    fn fill(&self, template: &str) -> String {
        template
            .replace("__MOD_ID__", self.mod_id)
            .replace("__NAME__", &self.display)
            .replace("__CRATE__", &self.crate_name)
            .replace("__STRUCT__", &self.struct_name)
    }
}

/// The closest valid mod ID to what was typed: `My Mod` becomes `my_mod`.
fn suggest_mod_id(typed: &str) -> Option<String> {
    let mut id = String::new();
    for c in typed.trim().chars() {
        match c {
            _ if c.is_ascii_alphanumeric() || c == '-' => id.push(c.to_ascii_lowercase()),
            // One separator for a run of spaces, dots or anything else.
            _ if !id.ends_with(['_', '-']) => id.push('_'),
            _ => {}
        }
    }
    let id = id.trim_matches(['_', '-']).to_owned();
    (id != typed && validate_mod_id(&id).is_ok()).then_some(id)
}

/// Executes `fablex new <mod_id> --lang <lua|rust|cpp> | --tier <asset|script|native>`.
pub fn execute(args: &NewArgs) -> Result<(), String> {
    if args.mod_id.contains('/') || args.mod_id.contains('\\') || args.mod_id.contains("..") {
        return Err(format!(
            "invalid mod_id '{}': must not contain path separators or '..'",
            args.mod_id
        ));
    }
    validate_mod_id(&args.mod_id).map_err(|e| match suggest_mod_id(&args.mod_id) {
        Some(id) => format!("{e}. Try '{id}'; the name players see is `name` in manifest.json"),
        None => e.to_string(),
    })?;
    let kind = Kind::resolve(args.lang, args.tier)?;
    if args.sdk_path.is_some() && kind != Kind::Rust {
        return Err("--sdk-path only applies to --lang rust".to_owned());
    }
    let sdk_deps = rust_sdk_deps(args.sdk_path.as_deref())?;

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

    let names = Names {
        mod_id: &args.mod_id,
        display: title_case_mod_id(&args.mod_id),
        crate_name: args.mod_id.replace('-', "_"),
        struct_name: pascal_case_ident(&args.mod_id),
    };
    let manifest_val = build_manifest_json(&names, kind);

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

    if kind != Kind::Lua {
        let config_defaults = format!(
            "# Default configuration for {display} ({id})\n\
             # Users override these values in FableExtMods/_config/{id}.toml\n\n\
             [general]\n\
             enabled = true\n",
            display = names.display,
            id = args.mod_id
        );
        write_lf(&mod_dir.join("config.defaults.toml"), &config_defaults)?;
    }

    crate::commands::sync_sdk::write_mod_schemas(&mod_dir)?;
    write_vscode_settings(&mod_dir, kind == Kind::Lua)?;

    match kind {
        Kind::Asset => scaffold_asset_tier(&mod_dir, &names, &schemas)?,
        Kind::Lua => scaffold_lua(&mod_dir, &names)?,
        Kind::Rust => scaffold_rust(&mod_dir, &names, &sdk_deps)?,
        Kind::Cpp => scaffold_cpp(&mod_dir, &names)?,
    }

    let next = next_commands(&mod_dir, kind);
    if args.json {
        let payload = serde_json::json!({
            "schema": "fablex.new/1",
            "ok": true,
            "mod_id": args.mod_id,
            "kind": kind.label(),
            "path": mod_dir.display().to_string(),
            "next_commands": next,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "Scaffolded {} mod '{}' at {}",
            kind.label(),
            args.mod_id,
            mod_dir.display()
        );
        if let Some(next) = next {
            println!("{next}");
        } else {
            println!("Open the new project's README for the next steps.");
        }
    }
    Ok(())
}

// A command is optional guidance. Never print a lossy path, a second line of
// shell input, or a guessed executable from PATH.
fn shell_path(path: &Path) -> Option<String> {
    let value = path.to_str()?;
    if value.chars().any(char::is_control) {
        return None;
    }
    #[cfg(windows)]
    {
        // PowerShell also treats typographic apostrophes as delimiters.
        let mut quoted = String::from("'");
        for c in value.chars() {
            match c {
                '\'' => quoted.push_str("''"),
                '\u{2018}'..='\u{201b}' => quoted.push_str(&format!("'+[char]{}+'", u32::from(c))),
                _ => quoted.push(c),
            }
        }
        quoted.push('\'');
        Some(format!("({quoted})"))
    }
    #[cfg(not(windows))]
    {
        Some(format!("'{}'", value.replace('\'', "'\\''")))
    }
}

fn next_commands(mod_dir: &Path, kind: Kind) -> Option<String> {
    let exe = shell_path(&std::env::current_exe().ok()?)?;
    let project = shell_path(&std::path::absolute(mod_dir).ok()?)?;
    let (shell, cli) = if cfg!(windows) {
        ("PowerShell 7", format!("& {exe}"))
    } else {
        ("sh", exe)
    };
    let first = match kind {
        Kind::Asset => format!("{cli} check {project}"),
        Kind::Lua => format!(
            "{cli} run {project} --frames 120 --expect 'The world is ready.'\nAfter it passes, edit scripts/init.lua and watch changes:\n{cli} run {project} --watch"
        ),
        Kind::Rust | Kind::Cpp => {
            let build = if kind == Kind::Rust {
                "cargo build"
            } else {
                "cmake -S . -B build && cmake --build build"
            };
            if cfg!(windows) {
                format!("Set-Location -LiteralPath {project} && {build} && {cli} run . --frames 120")
            } else {
                format!("(cd {project} && {build} && {cli} run . --frames 120)")
            }
        }
    };
    Some(format!("Next ({shell}):\n{first}"))
}

/// Static VC runtime Cargo config written into every scaffolded Rust plugin (`#275`).
const RUST_CARGO_CONFIG: &str = "\
# Link the Visual C++ runtime statically on Windows x64 so players need no VC++ redistributable.
[target.x86_64-pc-windows-msvc]
rustflags = [\"-C\", \"target-feature=+crt-static\"]
";

/// The `[dependencies]` lines for a Rust mod: a pinned release tag on release builds, `branch = "main"`
/// on development builds (`#282`), or a local checkout (`--sdk-path`).
fn rust_sdk_deps(sdk_path: Option<&Path>) -> Result<String, String> {
    rust_sdk_deps_for_tag(sdk_path, crate::build_release_tag())
}

fn rust_sdk_deps_for_tag(
    sdk_path: Option<&Path>,
    release_tag: Option<&str>,
) -> Result<String, String> {
    let Some(path) = sdk_path else {
        if let Some(tag) = release_tag.filter(|t| !t.trim().is_empty()) {
            return Ok(format!(
                "# Pinned to the FableExt release tag that generated this project.\n\
                 fablex-sdk = {{ git = \"{SDK_GIT}\", tag = \"{tag}\" }}"
            ));
        }
        return Ok(format!(
            "# Development build of fablex: tracking branch \"main\". Pin a release tag (tag = \"v...\") before releasing.\n\
             fablex-sdk = {{ git = \"{SDK_GIT}\", branch = \"main\" }}"
        ));
    };
    let crate_dir = path.join("crates").join("fablex-sdk");
    if !crate_dir.join("Cargo.toml").is_file() {
        return Err(format!(
            "--sdk-path '{}' is missing crates/fablex-sdk/Cargo.toml. Choose the root of the extracted SDK or checkout.",
            path.display()
        ));
    }
    let abs = fs::canonicalize(&crate_dir).map_err(|e| e.to_string())?;
    let path = abs
        .to_str()
        .ok_or("--sdk-path must resolve to a UTF-8 path for Cargo.toml")?
        .to_owned();
    // Keep ordinary Windows drive paths readable. Other prefixes (including
    // verbatim UNC shares) and literal Unix backslashes must round-trip intact.
    #[cfg(windows)]
    let path = match abs.components().next() {
        Some(std::path::Component::Prefix(p))
            if matches!(p.kind(), std::path::Prefix::VerbatimDisk(_)) =>
        {
            path.trim_start_matches(r"\\?\").replace('\\', "/")
        }
        _ => path,
    };
    let quoted = toml::Value::String(path);
    Ok(format!("fablex-sdk = {{ path = {quoted} }}"))
}

/// The author in a new `manifest.json`, until the real one is filled in.
pub(crate) const PLACEHOLDER_AUTHOR: &str = "FableExt Mod Author";
/// The made-up game file that the asset template patches, relative to `assets/`.
pub(crate) const SAMPLE_ASSET: &str = "Media/Data/Sample.bxml";

fn build_manifest_json(names: &Names<'_>, kind: Kind) -> serde_json::Value {
    let tiers = match kind {
        Kind::Asset => serde_json::json!({
            "assets": true,
            "patches": ["patches/sample.patch.json"]
        }),
        Kind::Lua => serde_json::json!({
            "scripts": ["scripts/init.lua"]
        }),
        Kind::Rust | Kind::Cpp => serde_json::json!({
            "plugins": [format!("plugins/{}.dll", names.crate_name)]
        }),
    };

    let mut manifest = serde_json::json!({
        "$schema": "./.fablex/schemas/manifest.schema.json",
        "schema_version": 1,
        "mod_id": names.mod_id,
        "name": names.display,
        "version": "0.1.0",
        "author": PLACEHOLDER_AUTHOR,
        "description": format!("{} ({} mod made with fablex new).", names.display, kind.label()),
        "license": "MIT OR Apache-2.0",
        "tiers": tiers
    });
    if matches!(kind, Kind::Rust | Kind::Cpp) {
        if let Some(obj) = manifest.as_object_mut() {
            obj.insert(
                "abi_version".to_owned(),
                serde_json::json!(format!(
                    "{}.{}",
                    fablex_abi::FABLEX_ABI_MAJOR,
                    fablex_abi::FABLEX_ABI_MINOR
                )),
            );
        }
    }
    manifest
}

fn scaffold_asset_tier(
    mod_dir: &Path,
    names: &Names<'_>,
    schemas: &SchemaSuite,
) -> Result<(), String> {
    let mod_id = names.mod_id;
    let patch_val = serde_json::json!({
        "$schema": "../.fablex/schemas/patch.schema.json",
        "schema_version": 1,
        "target": SAMPLE_ASSET,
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

    // Shipped .bxml stores every attribute as text; numeric patches still work because the
    // patch engine infers a typed view (see `bxml_adapter`).
    let weapon_node = BxmlNode::new("Weapon")
        .with_attr("id", "sword_iron")
        .with_attr("name", "Iron Sword")
        .with_attr("base_damage", "25")
        .with_attr("crit_chance", "0.1");
    let mut root = BxmlNode::new("Items");
    root.children.push(weapon_node);
    let bxml_doc = BxmlDocument::new(root);
    let bxml_bytes = bxml_doc
        .to_bytes()
        .map_err(|e| format!("failed to encode sample .bxml: {e}"))?;
    fs::write(assets_data_dir.join("Sample.bxml"), bxml_bytes)
        .map_err(|e| format!("failed to write Sample.bxml: {e}"))?;

    write_lf(&mod_dir.join("README.md"), &names.fill(ASSET_README))?;
    write_agent_notes(mod_dir, names, ASSET_AGENTS)?;
    write_lf(&mod_dir.join(".gitignore"), GITIGNORE)?;
    mkdir(&mod_dir.join(".vscode"))?;
    write_lf(&mod_dir.join(".vscode").join("tasks.json"), COMMON_TASKS)?;

    Ok(())
}

fn mkdir(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|e| format!("failed to create '{}': {e}", path.display()))
}

fn write_vscode_settings(mod_dir: &Path, is_lua: bool) -> Result<(), String> {
    mkdir(&mod_dir.join(".vscode"))?;
    let settings = crate::commands::sync_sdk::build_vscode_settings(is_lua);
    let pretty = serde_json::to_string_pretty(&settings)
        .map_err(|e| format!("failed to serialize .vscode/settings.json: {e}"))?;
    write_lf(
        &mod_dir.join(".vscode").join("settings.json"),
        &format!("{pretty}\n"),
    )
}

fn write_vscode_extension(mod_dir: &Path, extension: &str) -> Result<(), String> {
    mkdir(&mod_dir.join(".vscode"))?;
    write_lf(
        &mod_dir.join(".vscode").join("extensions.json"),
        &VSCODE_EXTENSIONS.replace("__EXTENSION__", extension),
    )
}

fn scaffold_lua(mod_dir: &Path, names: &Names<'_>) -> Result<(), String> {
    mkdir(&mod_dir.join("scripts"))?;
    mkdir(&mod_dir.join("tests"))?;
    write_lf(
        &mod_dir.join("scripts").join("init.lua"),
        &names.fill(LUA_INIT),
    )?;
    write_lf(
        &mod_dir.join("tests").join("smoke.test.lua"),
        &names.fill(LUA_SMOKE_TEST),
    )?;
    write_lf(
        &mod_dir.join("config.defaults.toml"),
        &names.fill(LUA_CONFIG),
    )?;
    write_lf(&mod_dir.join("README.md"), &names.fill(LUA_README))?;
    write_agent_notes(mod_dir, names, LUA_AGENTS)?;
    write_lf(&mod_dir.join(".gitignore"), GITIGNORE)?;

    // Editor autocomplete: the API stubs this CLI was built with, wired up for LuaLS.
    let types_dir = mod_dir.join(".fablex").join("types");
    mkdir(&types_dir)?;
    write_lf(&types_dir.join("fablex_api.lua"), LUA_STUBS)?;
    write_lf(&types_dir.join("fablex_api.json"), LUA_API_JSON)?;
    let luarc = serde_json::json!({
        "$schema": "https://raw.githubusercontent.com/LuaLS/vscode-lua/master/setting/schema.json",
        "runtime.version": "Lua 5.4",
        "workspace.library": [".fablex/types"],
        "workspace.checkThirdParty": false,
        "diagnostics.globals": [
            "fablex", "on_init", "on_world_pre_init", "on_world_ready", "on_tick",
            "on_reload", "on_save", "on_load", "on_shutdown",
            "test", "assert_eq", "assert_ne", "assert_true", "assert_false",
            "assert_near", "assert_contains", "assert_throws", "fablex_test"
        ]
    });
    let luarc_str = serde_json::to_string_pretty(&luarc)
        .map_err(|e| format!("failed to serialize .luarc.json: {e}"))?;
    write_lf(&mod_dir.join(".luarc.json"), &format!("{luarc_str}\n"))?;
    write_vscode_extension(mod_dir, "sumneko.lua")?;
    write_lf(&mod_dir.join(".vscode").join("tasks.json"), LUA_TASKS)
}

fn scaffold_rust(mod_dir: &Path, names: &Names<'_>, sdk_deps: &str) -> Result<(), String> {
    mkdir(&mod_dir.join("src"))?;
    mkdir(&mod_dir.join("plugins"))?;
    mkdir(&mod_dir.join(".cargo"))?;
    write_lf(
        &mod_dir.join(".cargo").join("config.toml"),
        RUST_CARGO_CONFIG,
    )?;
    write_lf(
        &mod_dir.join("Cargo.toml"),
        &names.fill(RUST_CARGO).replace("__SDK_DEPS__", sdk_deps),
    )?;
    write_lf(&mod_dir.join("src").join("lib.rs"), &names.fill(RUST_LIB))?;
    write_lf(&mod_dir.join("README.md"), &names.fill(RUST_README))?;
    write_agent_notes(mod_dir, names, RUST_AGENTS)?;
    write_lf(&mod_dir.join(".gitignore"), GITIGNORE)?;
    write_lf(
        &mod_dir.join("plugins").join(".gitkeep"),
        "# Release builds of the plugin go here for `fablex pack`.\n",
    )?;
    write_vscode_extension(mod_dir, "rust-lang.rust-analyzer")?;
    write_lf(&mod_dir.join(".vscode").join("tasks.json"), COMMON_TASKS)
}

fn scaffold_cpp(mod_dir: &Path, names: &Names<'_>) -> Result<(), String> {
    mkdir(&mod_dir.join("src"))?;
    mkdir(&mod_dir.join("include"))?;
    mkdir(&mod_dir.join("plugins"))?;
    write_lf(&mod_dir.join("CMakeLists.txt"), &names.fill(CPP_CMAKE))?;
    write_lf(
        &mod_dir.join("src").join("plugin.cpp"),
        &names.fill(CPP_PLUGIN),
    )?;
    write_lf(&mod_dir.join("include").join("fablex_sdk.h"), SDK_HEADER)?;
    write_lf(&mod_dir.join("include").join("fablex.hpp"), SDK_CPP_WRAPPER)?;
    write_lf(&mod_dir.join("README.md"), &names.fill(CPP_README))?;
    write_agent_notes(mod_dir, names, CPP_AGENTS)?;
    write_lf(&mod_dir.join(".gitignore"), GITIGNORE)?;
    write_lf(
        &mod_dir.join("plugins").join(".gitkeep"),
        "# Release builds of the plugin go here for `fablex pack`.\n",
    )?;
    write_vscode_extension(mod_dir, "ms-vscode.cmake-tools")?;
    write_lf(&mod_dir.join(".vscode").join("tasks.json"), COMMON_TASKS)
}

/// `AGENTS.md` for coding assistants, plus the `CLAUDE.md` pointer to it.
fn write_agent_notes(mod_dir: &Path, names: &Names<'_>, agents: &str) -> Result<(), String> {
    write_lf(&mod_dir.join("AGENTS.md"), &names.fill(agents))?;
    write_lf(&mod_dir.join("CLAUDE.md"), CLAUDE_MD)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_command_rejects_multiline_paths() {
        assert!(shell_path(Path::new("a\nb")).is_none());
        assert!(shell_path(Path::new("a\rb")).is_none());
    }

    #[test]
    fn local_sdk_path_round_trips_through_cargo_toml() {
        let tmp = tempfile::tempdir().unwrap();
        for name in [
            "local-sdk",
            "Modder's SDK café",
            #[cfg(unix)]
            "literal\\directory \"quote\"\ncontrol\u{7f}",
        ] {
            let sdk = tmp.path().join(name);
            let crate_dir = sdk.join("crates/fablex-sdk");
            fs::create_dir_all(&crate_dir).unwrap();
            fs::write(crate_dir.join("Cargo.toml"), "").unwrap();
            let deps = rust_sdk_deps_for_tag(Some(&sdk), Some("v0.1.0")).unwrap();
            let manifest = RUST_CARGO.replace("__SDK_DEPS__", &deps);
            let parsed: toml::Table = toml::from_str(&manifest).unwrap();
            let resolved = parsed["dependencies"]["fablex-sdk"]["path"]
                .as_str()
                .unwrap();
            assert_eq!(
                fs::canonicalize(resolved).unwrap(),
                fs::canonicalize(crate_dir).unwrap()
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn local_sdk_rejects_non_utf8_dependency_paths() {
        use std::os::unix::ffi::OsStrExt;
        let tmp = tempfile::tempdir().unwrap();
        let sdk = tmp.path().join(std::ffi::OsStr::from_bytes(b"sdk-\xff"));
        let crate_dir = sdk.join("crates/fablex-sdk");
        fs::create_dir_all(&crate_dir).unwrap();
        fs::write(crate_dir.join("Cargo.toml"), "").unwrap();
        assert!(rust_sdk_deps_for_tag(Some(&sdk), None)
            .unwrap_err()
            .contains("UTF-8"));
    }

    #[test]
    fn rust_sdk_deps_pins_release_tag_and_marks_dev_main_branch() {
        let release = rust_sdk_deps_for_tag(None, Some("v0.1.0")).expect("release deps");
        assert!(release.contains("tag = \"v0.1.0\""), "{release}");
        assert!(!release.contains("branch = \"main\""), "{release}");

        let dev = rust_sdk_deps_for_tag(None, None).expect("dev deps");
        assert!(dev.contains("branch = \"main\""), "{dev}");
        assert!(
            dev.to_ascii_lowercase().contains("development build") && dev.contains("main"),
            "{dev}"
        );
    }
}
