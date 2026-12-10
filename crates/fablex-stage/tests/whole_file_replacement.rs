//! Whole-file body and outfit replacement, end to end against mocks (#23).
//!
//! Drives the same path the runtime uses: mods' `assets/` folders are discovered and ordered by
//! `fablex-scene`, the winning layer for each path is mounted into the bridge's
//! `VfsOverrideTable`, and a game-style `CreateFileW` path is resolved through the
//! allocation-free hook lookup. Needs in-game confirmation that Fable opens these assets
//! through a hooked API (see docs: Runtime Asset Serving).

use std::fs;
use std::path::Path;

use fablex_abi::{FABLEX_ABI_MAJOR, FABLEX_ABI_MINOR};
use fablex_bridge_api::VPath;
use fablex_scene::{check_mods_dir, SceneCheckOptions};
use forzatech_bridge::VfsOverrideTable;

const BODY: &str = "Media/Characters/Hero/body.modelbin";
const BODY_TEX: &str = "Media/Characters/Hero/body_d.swatchbin";
const OUTFIT: &str = "Media/Outfits/Leather/torso.modelbin";

fn write_mod(mods: &Path, id: &str, files: &[(&str, &[u8])]) {
    let dir = mods.join(id);
    fs::create_dir_all(&dir).unwrap();
    let manifest = serde_json::json!({
        "schema_version": 1,
        "mod_id": id,
        "name": id,
        "version": "1.0.0",
        "abi_version": format!("{FABLEX_ABI_MAJOR}.{FABLEX_ABI_MINOR}"),
        "tiers": { "assets": true }
    });
    fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
    for (rel, bytes) in files {
        let path = dir.join("assets").join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
}

#[test]
fn body_and_outfit_replacers_are_served_without_rebuild() {
    let tmp = tempfile::tempdir().unwrap();
    let mods = tmp.path().join("mods");
    write_mod(
        &mods,
        "body-a",
        &[(BODY, b"body-a mesh"), (BODY_TEX, b"body-a texture")],
    );
    write_mod(&mods, "body-b", &[(BODY, b"body-b mesh")]);
    write_mod(&mods, "leather-outfit", &[(OUTFIT, b"outfit mesh")]);

    let outcome = check_mods_dir(&mods, &SceneCheckOptions::default());
    assert!(
        outcome.report.summary.errors == 0,
        "unexpected errors: {:#?}",
        outcome.report.diagnostics
    );

    // Both body mods are recorded for the shared path, so the conflict is visible to tools.
    let body_vp = VPath::new(BODY).unwrap();
    let layers = outcome.vfs.layers_for(&body_vp);
    assert_eq!(layers.len(), 2, "both providers must be tracked");
    let winner = layers.last().unwrap().mod_id.clone();

    // Mount the winning layer per path, as fablex-stage does at boot.
    let table = VfsOverrideTable::new(None);
    for layer in outcome.vfs.active_overrides() {
        table.mount(&layer.vpath, &layer.source).unwrap();
    }

    let serve = |game_path: &str| -> Option<Vec<u8>> {
        let wide: Vec<u16> = game_path.encode_utf16().collect();
        table.resolve_wide(&wide, |t| fs::read(t.disk_path()).unwrap())
    };

    let body = serve(r"\\?\D:\Games\Fable\Media\Characters\Hero\BODY.modelbin").unwrap();
    assert_eq!(body, format!("{winner} mesh").into_bytes());
    // The texture only exists in body-a, so it is served from there regardless of order.
    assert_eq!(
        serve(r"D:\Games\Fable\media\characters\hero\body_d.swatchbin").unwrap(),
        b"body-a texture"
    );
    assert_eq!(
        serve("D:/Games/Fable/Media/Outfits/Leather/torso.modelbin").unwrap(),
        b"outfit mesh"
    );
    // Untouched game assets fall through to the game.
    assert!(serve(r"D:\Games\Fable\Media\Characters\Villager\body.modelbin").is_none());

    // Hit counters prove the game was handed the replacement.
    assert_eq!(table.hit_count(&body_vp), 1);
    assert_eq!(table.hit_count(&VPath::new(OUTFIT).unwrap()), 1);
    assert_eq!(
        table.hit_count(&VPath::new("Media/Characters/Villager/body.modelbin").unwrap()),
        0
    );
}
