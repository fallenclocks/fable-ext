//! `fablex check` warns when two mods, or a mod and FableExt, bind the same key by default
//! (`FX-E115`), from manifest `keybinds` and from `keybind` settings in `config.ui.toml`.

use std::fs;
use std::path::Path;

use fablex_cli::commands::check::run_check_pipeline;
use fablex_scene::{ErrorCode, Severity};
use serde_json::json;

fn write_mod(mods: &Path, id: &str, keybinds: serde_json::Value) {
    let dir = mods.join(id);
    fs::create_dir_all(&dir).unwrap();
    let manifest = json!({
        "schema_version": 1,
        "mod_id": id,
        "name": id,
        "version": "1.0.0",
        "abi_version": format!("{}.{}", fablex_abi::FABLEX_ABI_MAJOR, fablex_abi::FABLEX_ABI_MINOR),
        "keybinds": keybinds,
    });
    fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
}

fn e115(mods: &Path) -> Vec<fablex_scene::Diagnostic> {
    let report = run_check_pipeline(mods, None, None, false).unwrap();
    report
        .diagnostics
        .into_iter()
        .filter(|d| d.code == ErrorCode::FxE115)
        .collect()
}

#[test]
fn two_mods_with_the_same_default_key_warn_once() {
    let tmp = tempfile::tempdir().unwrap();
    write_mod(
        tmp.path(),
        "god_mode",
        json!([{ "id": "toggle", "label": "Toggle", "default_key": "F8", "modifiers": ["ctrl"] }]),
    );
    write_mod(
        tmp.path(),
        "fly_mode",
        json!([{ "id": "fly", "label": "Fly", "default_key": "f8", "modifiers": ["ctrl"] }]),
    );
    write_mod(
        tmp.path(),
        "other",
        json!([{ "id": "x", "label": "X", "default_key": "F8" }]),
    );
    let diags = e115(tmp.path());
    assert_eq!(diags.len(), 1, "{diags:#?}");
    let d = &diags[0];
    assert_eq!(d.severity, Severity::Warning);
    assert_eq!(d.mods, vec!["fly_mode".to_owned(), "god_mode".to_owned()]);
    assert!(d.why.contains("Ctrl+F8"), "{}", d.why);
}

#[test]
fn a_mod_using_a_fablex_key_or_a_settings_default_warns() {
    let tmp = tempfile::tempdir().unwrap();
    write_mod(
        tmp.path(),
        "menu_mod",
        json!([{ "id": "open", "label": "Open", "default_key": "F10" }]),
    );
    write_mod(tmp.path(), "settings_mod", json!([]));
    let dir = tmp.path().join("settings_mod");
    fs::write(
        dir.join("config.defaults.toml"),
        "[keys]\nopen = { key = \"Grave\", modifiers = [] }\n",
    )
    .unwrap();
    fs::write(
        dir.join("config.ui.toml"),
        "schema_version = 1\n\n[[pages]]\nid = \"main\"\nlabel = \"Main\"\n\n\
         [[pages.sections]]\nid = \"keys\"\nlabel = \"Keys\"\n\n\
         [[pages.sections.settings]]\ntype = \"keybind\"\nkey = \"keys.open\"\nlabel = \"Open\"\n",
    )
    .unwrap();
    let diags = e115(tmp.path());
    assert_eq!(diags.len(), 2, "{diags:#?}");
    assert!(diags
        .iter()
        .any(|d| d.mods == ["menu_mod"] && d.why.contains("settings menu")));
    assert!(diags
        .iter()
        .any(|d| d.mods == ["settings_mod"] && d.why.contains("console")));
}

#[test]
fn distinct_keys_do_not_warn() {
    let tmp = tempfile::tempdir().unwrap();
    write_mod(
        tmp.path(),
        "a_mod",
        json!([{ "id": "a", "label": "A", "default_key": "F7" }]),
    );
    write_mod(
        tmp.path(),
        "b_mod",
        json!([{ "id": "b", "label": "B", "default_key": "F7", "modifiers": ["shift"] }]),
    );
    assert!(e115(tmp.path()).is_empty());
}
