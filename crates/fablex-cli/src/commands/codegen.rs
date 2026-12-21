//! `fablex codegen` — generates or drift-checks `sdk-types/fablex_sdk.h` (via `cbindgen`),
//! `sdk-types/fablex_api.lua` (via `fablex_script::generate_luals_stubs`),
//! `sdk-types/fablex_api.json` (via `fablex_script::generate_api_json`), and the address-library
//! ID catalogues (`sdk-types/fablex_ids.lua`, `sdk-types/fablex_ids.h`, `sdk-types/fablex_ids.rs`)
//! built from `data/addrlib/fablex-ids.json`.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use fablex_addrlib::{IdKind, IdTable};
use serde::Serialize;

use crate::cli::CodegenArgs;

#[derive(Debug, Serialize)]
struct CodegenFileSummary {
    path: String,
    bytes: usize,
}

#[derive(Debug, Serialize)]
struct CodegenReport {
    schema: &'static str,
    mode: &'static str,
    ok: bool,
    out_dir: String,
    id_count: usize,
    files: Vec<CodegenFileSummary>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    drift: Vec<String>,
}

/// Executes `fablex codegen [--out-dir <sdk-types>] [--id-table <fablex-ids.json>] [--check] [--json]`.
pub fn execute(args: &CodegenArgs) -> Result<ExitCode, String> {
    let abi_dir = locate_fablex_abi_dir()?;
    let out_dir = args.out_dir.clone().unwrap_or_else(default_sdk_types_dir);
    let id_table_path = args.id_table.clone().unwrap_or_else(default_id_table_path);
    let id_table = IdTable::load(&id_table_path)
        .map_err(|e| format!("failed to read ID table '{}': {e}", id_table_path.display()))?;

    let header_text = generate_c_header(&abi_dir)?;
    let lua_stubs = fablex_script::generate_luals_stubs().replace("\r\n", "\n");
    let api_json = fablex_script::generate_api_json();
    let catalogue = generate_id_catalogue(&id_table);

    let header_path = out_dir.join("fablex_sdk.h");
    let lua_path = out_dir.join("fablex_api.lua");
    let json_path = out_dir.join("fablex_api.json");
    let ids_lua_path = out_dir.join("fablex_ids.lua");
    let ids_h_path = out_dir.join("fablex_ids.h");
    let ids_rs_path = out_dir.join("fablex_ids.rs");

    let file_summaries = vec![
        CodegenFileSummary {
            path: header_path.display().to_string(),
            bytes: header_text.len(),
        },
        CodegenFileSummary {
            path: lua_path.display().to_string(),
            bytes: lua_stubs.len(),
        },
        CodegenFileSummary {
            path: json_path.display().to_string(),
            bytes: api_json.len(),
        },
        CodegenFileSummary {
            path: ids_lua_path.display().to_string(),
            bytes: catalogue.lua.len(),
        },
        CodegenFileSummary {
            path: ids_h_path.display().to_string(),
            bytes: catalogue.c_header.len(),
        },
        CodegenFileSummary {
            path: ids_rs_path.display().to_string(),
            bytes: catalogue.rust.len(),
        },
    ];

    if args.check {
        let mut drift_errors = Vec::new();
        check_file_exact(&header_path, header_text.as_bytes(), &mut drift_errors);
        check_file_exact(&lua_path, lua_stubs.as_bytes(), &mut drift_errors);
        check_file_exact(&json_path, api_json.as_bytes(), &mut drift_errors);
        check_file_exact(&ids_lua_path, catalogue.lua.as_bytes(), &mut drift_errors);
        check_file_exact(
            &ids_h_path,
            catalogue.c_header.as_bytes(),
            &mut drift_errors,
        );
        check_file_exact(&ids_rs_path, catalogue.rust.as_bytes(), &mut drift_errors);

        let ok = drift_errors.is_empty();
        if args.json {
            let report = CodegenReport {
                schema: "fablex.codegen/1",
                mode: "check",
                ok,
                out_dir: out_dir.display().to_string(),
                id_count: id_table.ids.len(),
                files: file_summaries,
                drift: drift_errors,
            };
            println!(
                "{}",
                serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
            );
            return Ok(if ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            });
        }

        if !ok {
            return Err(format!(
                "codegen drift detected:\n{}",
                drift_errors.join("\n")
            ));
        }

        println!(
            "codegen check OK: {}, {}, {} and ID catalogues ({}, {}, {}) are up to date (LF-only).",
            header_path.display(),
            lua_path.display(),
            json_path.display(),
            ids_lua_path.display(),
            ids_h_path.display(),
            ids_rs_path.display(),
        );
        return Ok(ExitCode::SUCCESS);
    }

    fs::create_dir_all(&out_dir)
        .map_err(|e| format!("failed to create '{}': {e}", out_dir.display()))?;
    for (path, bytes) in [
        (&header_path, header_text.as_bytes()),
        (&lua_path, lua_stubs.as_bytes()),
        (&json_path, api_json.as_bytes()),
        (&ids_lua_path, catalogue.lua.as_bytes()),
        (&ids_h_path, catalogue.c_header.as_bytes()),
        (&ids_rs_path, catalogue.rust.as_bytes()),
    ] {
        fs::write(path, bytes).map_err(|e| format!("failed to write '{}': {e}", path.display()))?;
    }

    if args.json {
        let report = CodegenReport {
            schema: "fablex.codegen/1",
            mode: "generate",
            ok: true,
            out_dir: out_dir.display().to_string(),
            id_count: id_table.ids.len(),
            files: file_summaries,
            drift: Vec::new(),
        };
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "Generated {} ({} bytes), {} ({} bytes), {} ({} bytes) and {} ID catalogue entries ({}, {}, {}).",
            header_path.display(),
            header_text.len(),
            lua_path.display(),
            lua_stubs.len(),
            json_path.display(),
            api_json.len(),
            id_table.ids.len(),
            ids_lua_path.display(),
            ids_h_path.display(),
            ids_rs_path.display(),
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// Generated LuaLS, C/C++, and Rust ID catalogue outputs built from an [`IdTable`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedIdCatalogue {
    /// LuaLS (`sdk-types/fablex_ids.lua`).
    pub lua: String,
    /// C11/C++17 header (`sdk-types/fablex_ids.h`).
    pub c_header: String,
    /// Rust constants (`sdk-types/fablex_ids.rs`).
    pub rust: String,
}

fn id_to_const_name(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    for ch in id.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_uppercase());
        } else {
            out.push('_');
        }
    }
    if out.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    out
}

fn value_type_label(vt: fablex_bridge_api::ValueType) -> &'static str {
    vt.as_str()
}

fn kind_label(kind: IdKind) -> &'static str {
    match kind {
        IdKind::Function => "function",
        IdKind::Data => "data",
        IdKind::Vtable => "vtable",
        IdKind::FieldOffset => "field_offset",
    }
}

/// Generates LF-only LuaLS, C/C++, and Rust ID catalogues from `table`.
#[must_use]
pub fn generate_id_catalogue(table: &IdTable) -> GeneratedIdCatalogue {
    let mut lua = String::new();
    let _ = writeln!(
        lua,
        "---@meta\n-- Generated from data/addrlib/fablex-ids.json (table_version = {}). Do not edit; run `fablex codegen`.",
        table.table_version
    );
    if table.ids.is_empty() {
        let _ = writeln!(lua, "---@alias FablexIdName string");
    } else {
        let _ = write!(lua, "---@alias FablexIdName");
        for id in table.ids.keys() {
            let _ = write!(lua, "\n---| '\"{id}\"'");
        }
        let _ = writeln!(lua);
    }
    let _ = writeln!(lua, "\n---@class FablexIdCatalogue");
    for (id, entry) in &table.ids {
        let key = id_to_const_name(id);
        let kind = kind_label(entry.kind);
        let tier_note = entry
            .tier
            .map(|t| format!(" [tier: {}]", t.as_str()))
            .unwrap_or_default();
        let field_note = entry
            .field
            .as_ref()
            .map(|f| format!(" (field {} on {})", value_type_label(f.value_type), f.owner))
            .unwrap_or_default();
        let desc = if entry.description.is_empty() {
            String::new()
        } else {
            format!(" — {}", entry.description.replace('\n', " "))
        };
        let _ = writeln!(
            lua,
            "---@field {key} '\"{id}\"' {kind}{tier_note}{field_note}{desc}"
        );
    }
    let _ = writeln!(lua, "FablexIds = {{}}");

    let mut c_header = String::new();
    let _ = writeln!(
        c_header,
        "/* Generated from data/addrlib/fablex-ids.json (table_version = {}). Do not edit; run `fablex codegen`. */",
        table.table_version
    );
    let _ = writeln!(c_header, "#ifndef FABLEX_IDS_H");
    let _ = writeln!(c_header, "#define FABLEX_IDS_H\n");
    let _ = writeln!(
        c_header,
        "#define FABLEX_IDS_TABLE_VERSION {}u",
        table.table_version
    );
    let _ = writeln!(c_header, "#define FABLEX_IDS_COUNT {}u\n", table.ids.len());
    for (id, entry) in &table.ids {
        let key = id_to_const_name(id);
        let kind = kind_label(entry.kind);
        let tier_suffix = entry
            .tier
            .map(|t| format!(", tier: {}", t.as_str()))
            .unwrap_or_default();
        if let Some(field) = &entry.field {
            let _ = writeln!(
                c_header,
                "/* kind: {kind}{tier_suffix}, owner: {}, type: {} */",
                field.owner,
                value_type_label(field.value_type)
            );
        } else {
            let _ = writeln!(c_header, "/* kind: {kind}{tier_suffix} */");
        }
        let _ = writeln!(c_header, "#define FABLEX_ID_{key} \"{id}\"");
    }
    if !table.ids.is_empty() {
        let _ = writeln!(c_header);
    }
    let _ = writeln!(c_header, "#endif /* FABLEX_IDS_H */");

    let mut rust = String::new();
    let _ = writeln!(
        rust,
        "//! Generated from `data/addrlib/fablex-ids.json` (table_version = {}).",
        table.table_version
    );
    let _ = writeln!(rust, "//! Do not edit by hand; run `fablex codegen`.\n");
    let _ = writeln!(rust, "/// Version of the source `fablex-ids.json` table.");
    let _ = writeln!(
        rust,
        "pub const TABLE_VERSION: u32 = {};",
        table.table_version
    );
    let _ = writeln!(rust, "/// Number of published IDs in this catalogue.");
    let _ = writeln!(rust, "pub const ID_COUNT: usize = {};\n", table.ids.len());
    for (id, entry) in &table.ids {
        let key = id_to_const_name(id);
        let kind = kind_label(entry.kind);
        let tier_doc = entry
            .tier
            .map(|t| format!(", tier `{}`", t.as_str()))
            .unwrap_or_default();
        if let Some(field) = &entry.field {
            let _ = writeln!(
                rust,
                "/// `{id}` (`{kind}`{tier_doc}, `{}` on `{}`).",
                value_type_label(field.value_type),
                field.owner
            );
        } else {
            let _ = writeln!(rust, "/// `{id}` (`{kind}`{tier_doc}).");
        }
        let _ = writeln!(rust, "pub const {key}: &str = \"{id}\";");
    }
    let _ = writeln!(
        rust,
        "\n/// All published IDs as `(id, kind, field_value_type)`."
    );
    let _ = writeln!(
        rust,
        "pub const ALL_IDS: &[(&str, &str, Option<&str>)] = &["
    );
    for (id, entry) in &table.ids {
        let kind = kind_label(entry.kind);
        match &entry.field {
            Some(f) => {
                let _ = writeln!(
                    rust,
                    "    (\"{id}\", \"{kind}\", Some(\"{}\")),",
                    value_type_label(f.value_type)
                );
            }
            None => {
                let _ = writeln!(rust, "    (\"{id}\", \"{kind}\", None),");
            }
        }
    }
    let _ = writeln!(rust, "];");

    GeneratedIdCatalogue {
        lua,
        c_header,
        rust,
    }
}

/// Generates LF-normalized `fablex_sdk.h` using `crates/fablex-abi/cbindgen.toml`.
pub fn generate_c_header(abi_dir: &Path) -> Result<String, String> {
    let cfg_path = abi_dir.join("cbindgen.toml");
    let config = cbindgen::Config::from_file(&cfg_path)
        .map_err(|e| format!("failed to load '{}': {e}", cfg_path.display()))?;
    let bindings = cbindgen::Builder::new()
        .with_crate(abi_dir)
        .with_config(config)
        .generate()
        .map_err(|e| format!("cbindgen failed for '{}': {e}", abi_dir.display()))?;

    let mut raw = Vec::new();
    bindings.write(&mut raw);
    let text = String::from_utf8(raw)
        .map_err(|e| format!("generated C header is not valid UTF-8: {e}"))?;
    Ok(text.replace("\r\n", "\n"))
}

fn locate_fablex_abi_dir() -> Result<PathBuf, String> {
    if let Ok(cwd) = std::env::current_dir() {
        for ancestor in cwd.ancestors() {
            let candidate = ancestor.join("crates").join("fablex-abi");
            if candidate.join("cbindgen.toml").is_file() {
                return Ok(candidate);
            }
        }
    }

    let fallback = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(|crates_dir| crates_dir.join("fablex-abi"));
    if let Some(dir) = fallback {
        if dir.join("cbindgen.toml").is_file() {
            return Ok(dir);
        }
    }

    Err(
        "could not locate crates/fablex-abi/cbindgen.toml from current working directory"
            .to_owned(),
    )
}

fn default_sdk_types_dir() -> PathBuf {
    if let Ok(cwd) = std::env::current_dir() {
        for ancestor in cwd.ancestors() {
            let candidate = ancestor.join("sdk-types");
            if candidate.is_dir() {
                return candidate;
            }
        }
    }
    PathBuf::from("sdk-types")
}

fn default_id_table_path() -> PathBuf {
    if let Ok(cwd) = std::env::current_dir() {
        for ancestor in cwd.ancestors() {
            let candidate = ancestor
                .join("data")
                .join("addrlib")
                .join("fablex-ids.json");
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("data")
        .join("addrlib")
        .join("fablex-ids.json")
}

fn check_file_exact(path: &Path, expected: &[u8], errors: &mut Vec<String>) {
    let actual = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) => {
            errors.push(format!(
                "- {}: missing or unreadable ({err})",
                path.display()
            ));
            return;
        }
    };

    if actual.windows(2).any(|w| w == b"\r\n") {
        errors.push(format!(
            "- {}: contains CRLF line endings (must be LF-only)",
            path.display()
        ));
        return;
    }

    if actual != expected {
        let diff_hint = first_diff_summary(&actual, expected);
        errors.push(format!(
            "- {}: out of sync with generator ({diff_hint}); run `fablex codegen` to update",
            path.display()
        ));
    }
}

fn first_diff_summary(actual: &[u8], expected: &[u8]) -> String {
    let actual_str = String::from_utf8_lossy(actual);
    let expected_str = String::from_utf8_lossy(expected);
    let mut a_lines = actual_str.lines();
    let mut e_lines = expected_str.lines();
    let mut line_no = 1usize;
    loop {
        match (a_lines.next(), e_lines.next()) {
            (Some(a), Some(e)) if a == e => line_no += 1,
            (a, e) => {
                return format!(
                    "first difference at line {line_no}: on_disk={a:?} vs generated={e:?}"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_id_fixture_table_generates_five_entries_across_lua_c_and_rust() {
        let fn_sig =
            serde_json::json!([{ "kind": "pattern", "pattern": "48 89 5C 24 ?? 57 48 83 EC 20" }]);
        let field_sig = serde_json::json!([{
            "kind": "field_insn",
            "pattern": "48 83 EC 28 48 8D 05 ?? ?? ?? ?? 8B 40 ?? 48 83 C4 28 C3",
            "offset": 0,
            "insn_index": 2,
            "base_reg": 0
        }]);
        let json = serde_json::json!({
            "format": 1,
            "game": "fable",
            "table_version": 4,
            "ids": {
                "combat.apply_damage": { "kind": "function", "tier": "common", "description": "Apply damage", "signatures": fn_sig },
                "economy.calc_price": { "kind": "function", "tier": "domain", "signatures": fn_sig },
                "game.world_loaded": { "kind": "function", "tier": "boot", "signatures": fn_sig },
                "hero.health": {
                    "kind": "field_offset",
                    "description": "Hero health",
                    "signatures": field_sig,
                    "field": { "owner": "Hero", "type": "f32" }
                },
                "hero.gold": {
                    "kind": "field_offset",
                    "signatures": field_sig,
                    "field": { "owner": "Hero", "type": "i32" }
                }
            },
            "builds": {}
        });
        let table = IdTable::from_json(&json.to_string()).expect("fixture table parses");
        let cat = generate_id_catalogue(&table);

        for id in [
            "combat.apply_damage",
            "economy.calc_price",
            "game.world_loaded",
            "hero.health",
            "hero.gold",
        ] {
            assert!(cat.lua.contains(id), "lua missing {id}");
            assert!(cat.c_header.contains(id), "header missing {id}");
            assert!(cat.rust.contains(id), "rust missing {id}");
        }
        assert!(cat.lua.contains("f32 on Hero"));
        assert!(cat.c_header.contains("#define FABLEX_IDS_COUNT 5u"));
        assert!(cat
            .c_header
            .contains("#define FABLEX_ID_HERO_GOLD \"hero.gold\""));
        assert!(cat.rust.contains("pub const ID_COUNT: usize = 5;"));
        assert!(cat
            .rust
            .contains("pub const HERO_HEALTH: &str = \"hero.health\";"));
        assert!(cat.lua.contains("[tier: boot]"));
        assert!(cat.c_header.contains("tier: boot"));
        assert!(cat.rust.contains("tier `boot`"));
        assert!(!cat.lua.contains("\r\n"));
        assert!(!cat.c_header.contains("\r\n"));
        assert!(!cat.rust.contains("\r\n"));
    }
}
