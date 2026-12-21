//! Integration tests for layered TOML configuration (`config.rs`) and declarative
//! keybind descriptors (`keybind.rs`).

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use fablex_sdk::{
    deep_merge_toml, load_mod_config, save_user_config_override, validate_mod_id, ConfigError,
    KeybindDescriptor, KeybindError, Modifiers, MAX_TOML_MERGE_DEPTH,
};
use serde::{Deserialize, Serialize};
use tempfile::TempDir;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct ModConfig {
    enabled: bool,
    multiplier: f64,
    tags: Vec<String>,
    overlay: OverlaySection,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct OverlaySection {
    opacity: f64,
    show_fps: bool,
    theme: ThemeSection,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct ThemeSection {
    accent: String,
    font_size: u32,
}

#[test]
fn validate_mod_id_boundary_matrix() {
    let valid_ids = [
        "ab",
        "00_load_first",
        "albion-tweaks_v2",
        "a123456789012345678901234567890123456789012345678901234567890123", // exact 64 chars
    ];
    for id in valid_ids {
        assert!(validate_mod_id(id).is_ok(), "expected '{id}' to be valid");
    }

    let invalid_ids = [
        "",
        "a",
        "a1234567890123456789012345678901234567890123456789012345678901234", // 65 chars
        "MyMod",
        "_bin",
        "_config",
        "_runtime",
        "_hidden",
        "-leading-dash",
        "../escape",
        "a/b",
        "a\\b",
        "a\0b",
        "mod with spaces",
        "mod.dot",
        "mod:colon",
        "con",
        "prn",
        "aux",
        "nul",
        "com1",
        "com9",
        "lpt1",
        "lpt9",
    ];
    for id in invalid_ids {
        assert!(
            matches!(validate_mod_id(id), Err(ConfigError::InvalidModId { .. })),
            "expected '{id}' to be rejected"
        );
    }
}

#[test]
fn load_mod_config_defaults_only_and_deep_merge() {
    let dir = TempDir::new().expect("tempdir");
    let mod_dir = dir.path().join("albion_hud");
    let override_dir = dir.path().join("_config");
    fs::create_dir_all(&mod_dir).expect("mkdir mod_dir");

    let defaults_toml = r#"
enabled = true
multiplier = 1.5
tags = ["combat", "hud"]

[overlay]
opacity = 0.85
show_fps = false

[overlay.theme]
accent = "gold"
font_size = 14
"#;
    fs::write(mod_dir.join("config.defaults.toml"), defaults_toml).expect("write defaults");

    // 1. Defaults-only (override dir doesn't even exist yet)
    let cfg: ModConfig =
        load_mod_config(&mod_dir, &override_dir, "albion_hud").expect("load defaults");
    assert!(cfg.enabled);
    assert_eq!(cfg.tags, vec!["combat", "hud"]);
    assert_eq!(cfg.overlay.opacity, 0.85);
    assert!(!cfg.overlay.show_fps);
    assert_eq!(cfg.overlay.theme.accent, "gold");
    assert_eq!(cfg.overlay.theme.font_size, 14);

    // 2. Partial deep-merge override: modifies nested leaf & replaces array, keeps untouched defaults
    fs::create_dir_all(&override_dir).expect("mkdir _config");
    fs::write(
        override_dir.join("albion_hud.toml"),
        r#"
tags = ["minimal"]

[overlay]
show_fps = true

[overlay.theme]
font_size = 18
"#,
    )
    .expect("write override");

    let merged: ModConfig =
        load_mod_config(&mod_dir, &override_dir, "albion_hud").expect("load merged");
    assert!(merged.enabled);
    assert_eq!(merged.multiplier, 1.5);
    assert_eq!(merged.tags, vec!["minimal"]);
    assert_eq!(merged.overlay.opacity, 0.85); // preserved!
    assert!(merged.overlay.show_fps); // overridden!
    assert_eq!(merged.overlay.theme.accent, "gold"); // preserved!
    assert_eq!(merged.overlay.theme.font_size, 18); // overridden!
}

#[test]
fn load_mod_config_errors_on_missing_defaults_corrupt_override_and_deep_nesting() {
    let dir = TempDir::new().expect("tempdir");
    let mod_dir = dir.path().join("broken_mod");
    let override_dir = dir.path().join("_config");
    fs::create_dir_all(&mod_dir).expect("mkdir mod_dir");
    fs::create_dir_all(&override_dir).expect("mkdir _config");

    // Missing defaults file
    let err =
        load_mod_config::<BTreeMap<String, toml::Value>>(&mod_dir, &override_dir, "broken_mod")
            .expect_err("missing defaults must fail");
    assert!(matches!(err, ConfigError::Io { .. }));

    // Valid defaults + corrupt override
    fs::write(mod_dir.join("config.defaults.toml"), "flag = true\n").expect("write defaults");
    fs::write(override_dir.join("broken_mod.toml"), "flag = [unclosed").expect("write corrupt");
    let err =
        load_mod_config::<BTreeMap<String, toml::Value>>(&mod_dir, &override_dir, "broken_mod")
            .expect_err("corrupt override TOML must fail");
    assert!(matches!(err, ConfigError::Parse { .. }));

    // Deeply nested (> MAX_TOML_MERGE_DEPTH) merge rejection
    let mut base = toml::Value::Table(toml::map::Map::new());
    let mut overlay = toml::Value::Table(toml::map::Map::new());
    for _ in 0..=(MAX_TOML_MERGE_DEPTH + 1) {
        let mut next_base = toml::map::Map::new();
        next_base.insert("nested".to_owned(), base);
        base = toml::Value::Table(next_base);

        let mut next_overlay = toml::map::Map::new();
        next_overlay.insert("nested".to_owned(), overlay);
        overlay = toml::Value::Table(next_overlay);
    }
    let depth_err = deep_merge_toml(&mut base, overlay).expect_err("deep nesting must error");
    assert!(matches!(
        depth_err,
        ConfigError::NestingDepthExceeded {
            max_depth: MAX_TOML_MERGE_DEPTH
        }
    ));
}

#[test]
fn save_user_config_override_is_atomic_and_never_touches_mod_dir() {
    let dir = TempDir::new().expect("tempdir");
    let mod_dir = dir.path().join("albion_hud");
    let override_dir = dir.path().join("_config");
    fs::create_dir_all(&mod_dir).expect("mkdir mod_dir");

    let defaults_bytes = b"enabled = true\nmultiplier = 1.0\ntags = [\"default\"]\n\n[overlay]\nopacity = 0.9\nshow_fps = false\n\n[overlay.theme]\naccent = \"blue\"\nfont_size = 12\n";
    let defaults_path = mod_dir.join("config.defaults.toml");
    fs::write(&defaults_path, defaults_bytes).expect("write defaults");

    #[derive(Serialize)]
    struct PartialOverride {
        multiplier: f64,
    }

    // First save creates missing _config directory atomically
    save_user_config_override(
        &override_dir,
        "albion_hud",
        &PartialOverride { multiplier: 2.5 },
    )
    .expect("save override 1");

    // Second save overwrites cleanly
    save_user_config_override(
        &override_dir,
        "albion_hud",
        &PartialOverride { multiplier: 3.25 },
    )
    .expect("save override 2");

    // Assert zero leftover .tmp files in _config/
    let entries: Vec<String> = fs::read_dir(&override_dir)
        .expect("read _config")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["albion_hud.toml"]);

    // Assert mod_dir/config.defaults.toml is completely untouched (byte-identical)
    assert_eq!(
        fs::read(&defaults_path).expect("read defaults"),
        defaults_bytes
    );

    // Reload and verify merged value
    let loaded: ModConfig =
        load_mod_config(&mod_dir, &override_dir, "albion_hud").expect("load after save");
    assert_eq!(loaded.multiplier, 3.25);
    assert_eq!(loaded.overlay.theme.accent, "blue");

    // Invalid mod_id rejected before touching disk
    assert!(matches!(
        save_user_config_override(
            Path::new("/nonexistent_should_not_create"),
            "../evil",
            &PartialOverride { multiplier: 1.0 },
        ),
        Err(ConfigError::InvalidModId { .. })
    ));
}

#[test]
fn keybind_descriptor_and_modifiers_schema_parity() {
    let kb = KeybindDescriptor {
        id: "toggle_hud".to_owned(),
        label: "Toggle Albion HUD".to_owned(),
        default_key: "F8".to_owned(),
        modifiers: Modifiers::SHIFT | Modifiers::CTRL,
        allow_gamepad_chord: true,
    };
    kb.validate().expect("valid keybind");

    // Canonical JSON emission matches manifest.schema.json array order
    let json = serde_json::to_string(&kb).expect("serialize json");
    assert!(
        json.contains("\"modifiers\":[\"ctrl\",\"shift\"]"),
        "json={json}"
    );
    let roundtrip_json: KeybindDescriptor = serde_json::from_str(&json).expect("deserialize json");
    assert_eq!(roundtrip_json, kb);

    // TOML round-trip
    let toml_str = toml::to_string(&kb).expect("serialize toml");
    assert!(
        toml_str.contains("modifiers = [\"ctrl\", \"shift\"]"),
        "toml={toml_str}"
    );
    let roundtrip_toml: KeybindDescriptor = toml::from_str(&toml_str).expect("deserialize toml");
    assert_eq!(roundtrip_toml, kb);

    // Omitting optional modifiers and allow_gamepad_chord defaults cleanly
    let minimal: KeybindDescriptor =
        serde_json::from_str(r#"{"id":"open_menu","label":"Open Menu","default_key":"Insert"}"#)
            .expect("minimal keybind");
    assert_eq!(minimal.modifiers, Modifiers::empty());
    assert!(!minimal.allow_gamepad_chord);
    assert_eq!(
        serde_json::to_string(&minimal.modifiers).expect("empty"),
        "[]"
    );
    minimal.validate().expect("minimal valid");

    // Reject unknown modifiers, uppercase modifiers, duplicate modifiers, and extra fields
    assert!(serde_json::from_str::<Modifiers>(r#"["meta"]"#).is_err());
    assert!(serde_json::from_str::<Modifiers>(r#"["CTRL"]"#).is_err());
    assert!(serde_json::from_str::<Modifiers>(r#"["ctrl","ctrl"]"#).is_err());
    assert!(serde_json::from_str::<KeybindDescriptor>(
        r#"{"id":"ok","label":"OK","default_key":"K","extra_field":123}"#
    )
    .is_err());

    // Validation rejections for id, label, default_key
    let bad_id = KeybindDescriptor {
        id: "BadId".to_owned(),
        label: "Label".to_owned(),
        default_key: "K".to_owned(),
        modifiers: Modifiers::empty(),
        allow_gamepad_chord: false,
    };
    assert!(matches!(
        bad_id.validate(),
        Err(KeybindError::InvalidId { .. })
    ));

    let empty_label = KeybindDescriptor {
        id: "valid_1".to_owned(),
        label: String::new(),
        default_key: "K".to_owned(),
        modifiers: Modifiers::empty(),
        allow_gamepad_chord: false,
    };
    assert!(matches!(
        empty_label.validate(),
        Err(KeybindError::InvalidLabel { len: 0 })
    ));

    let long_key = KeybindDescriptor {
        id: "valid_1".to_owned(),
        label: "Valid".to_owned(),
        default_key: "X".repeat(33),
        modifiers: Modifiers::empty(),
        allow_gamepad_chord: false,
    };
    assert!(matches!(
        long_key.validate(),
        Err(KeybindError::InvalidDefaultKey { len: 33 })
    ));
}
