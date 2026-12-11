//! `fablex codegen` — generates or drift-checks `sdk-types/fablex_sdk.h` (via `cbindgen`)
//! `sdk-types/fablex_api.lua` (via `fablex_script::generate_luals_stubs`) and
//! `sdk-types/fablex_api.json` (via `fablex_script::generate_api_json`).

use std::fs;
use std::path::{Path, PathBuf};

use crate::cli::CodegenArgs;

/// Executes `fablex codegen [--out-dir <sdk-types>] [--check]`.
pub fn execute(args: &CodegenArgs) -> Result<(), String> {
    let abi_dir = locate_fablex_abi_dir()?;
    let out_dir = args.out_dir.clone().unwrap_or_else(default_sdk_types_dir);

    let header_text = generate_c_header(&abi_dir)?;
    let lua_stubs = fablex_script::generate_luals_stubs().replace("\r\n", "\n");
    let api_json = fablex_script::generate_api_json();

    let header_path = out_dir.join("fablex_sdk.h");
    let lua_path = out_dir.join("fablex_api.lua");
    let json_path = out_dir.join("fablex_api.json");

    if args.check {
        let mut drift_errors = Vec::new();
        check_file_exact(&header_path, header_text.as_bytes(), &mut drift_errors);
        check_file_exact(&lua_path, lua_stubs.as_bytes(), &mut drift_errors);
        check_file_exact(&json_path, api_json.as_bytes(), &mut drift_errors);

        if !drift_errors.is_empty() {
            return Err(format!(
                "codegen drift detected:\n{}",
                drift_errors.join("\n")
            ));
        }

        println!(
            "codegen check OK: {}, {} and {} are up to date (LF-only).",
            header_path.display(),
            lua_path.display(),
            json_path.display()
        );
        return Ok(());
    }

    fs::create_dir_all(&out_dir)
        .map_err(|e| format!("failed to create '{}': {e}", out_dir.display()))?;
    fs::write(&header_path, header_text.as_bytes())
        .map_err(|e| format!("failed to write '{}': {e}", header_path.display()))?;
    fs::write(&lua_path, lua_stubs.as_bytes())
        .map_err(|e| format!("failed to write '{}': {e}", lua_path.display()))?;
    fs::write(&json_path, api_json.as_bytes())
        .map_err(|e| format!("failed to write '{}': {e}", json_path.display()))?;

    println!(
        "Generated {} ({} bytes), {} ({} bytes) and {} ({} bytes).",
        header_path.display(),
        header_text.len(),
        lua_path.display(),
        lua_stubs.len(),
        json_path.display(),
        api_json.len()
    );
    Ok(())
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
