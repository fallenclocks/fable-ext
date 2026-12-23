//! `fablex explore` over the mock game and an EXE on disk, and `addrlib find --field`.

use std::path::{Path, PathBuf};
use std::process::Command;

use fablex_addrlib::MockWorld;

fn fablex(args: &[&str]) -> (bool, String) {
    let out = Command::new(PathBuf::from(env!("CARGO_BIN_EXE_fablex")))
        .args(args)
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

#[test]
fn explore_the_mock_game() {
    let (ok, t) = fablex(&["explore", "--mock", "types", "char"]);
    assert!(ok, "{t}");
    assert!(t.contains("2 types (mock game)"), "{t}");
    let (ok, t) = fablex(&["explore", "--mock", "type", "game::Character"]);
    assert!(ok && t.contains("+0x130  f32  character.health"), "{t}");
    let (ok, t) = fablex(&["explore", "--mock", "inspect", "world.player_singleton"]);
    assert!(ok && t.contains("player.inventory = 0x200000400"), "{t}");
    let (ok, t) = fablex(&["explore", "--mock", "--json", "ids", "gold"]);
    assert!(ok, "{t}");
    let v: serde_json::Value = serde_json::from_str(&t).unwrap();
    assert_eq!(v[0]["kind"], "field_offset");
    assert_eq!(v[0]["value_type"], "i32");
    let (ok, t) = fablex(&["explore", "types"]);
    assert!(!ok && t.contains("give --mock"), "{t}");
}

fn write_exe(dir: &Path, world: &MockWorld) -> PathBuf {
    let exe = dir.join("game.exe");
    std::fs::write(&exe, world.image_file()).unwrap();
    exe
}

#[test]
fn explore_an_exe_and_propose_a_field_id() {
    let tmp = tempfile::tempdir().unwrap();
    let world = MockWorld::new(0, 0);
    let exe = write_exe(tmp.path(), &world);
    let exe_s = exe.to_str().unwrap();
    let (ok, t) = fablex(&["explore", "--exe", exe_s, "types"]);
    assert!(ok && t.contains("game::PlayerCharacter  3 slots"), "{t}");
    let (ok, t) = fablex(&["explore", "--exe", exe_s, "inspect", "0x10"]);
    assert!(!ok && t.contains("running game or the mock"), "{t}");

    // `mov`/`movss` of character.health is at .text + 0x204.
    let table = tmp.path().join("candidates.json");
    let rva = format!("0x{:X}", fablex_addrlib::testing::section_rva(0) + 0x204);
    let (ok, t) = fablex(&[
        "addrlib",
        "find",
        "--exe",
        exe_s,
        "--rva",
        &rva,
        "--field",
        "0x130",
        "--emit-id",
        "character.health",
        "--owner",
        "game::Character",
        "--type",
        "f32",
        "--into",
        table.to_str().unwrap(),
    ]);
    assert!(ok, "{t}");
    assert!(t.contains("reads field +0x130"), "{t}");
    assert!(t.contains("needs a second signature"), "{t}");

    // The proposed ID resolves on a patched build where the field moved.
    let moved = MockWorld::new(0x20, 0x40);
    let moved_dir = tmp.path().join("moved");
    std::fs::create_dir_all(&moved_dir).unwrap();
    let moved_exe = write_exe(&moved_dir, &moved);
    let (ok, t) = fablex(&[
        "explore",
        "--exe",
        moved_exe.to_str().unwrap(),
        "--table",
        table.to_str().unwrap(),
        "type",
        "game::Character",
    ]);
    assert!(ok && t.contains("+0x170  f32  character.health"), "{t}");
}

#[test]
fn a_second_signature_catches_a_wrong_field() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = write_exe(tmp.path(), &MockWorld::new(0, 0));
    let table = tmp.path().join("candidates.json");
    let text = fablex_addrlib::testing::section_rva(0);
    let (first, second) = (
        format!("0x{:X}", text + 0x204),
        format!("0x{:X}", text + 0x226),
    );
    let find = |also: &str| {
        fablex(&[
            "addrlib",
            "find",
            "--exe",
            exe.to_str().unwrap(),
            "--rva",
            &first,
            "--field",
            "0x130",
            "--also",
            also,
            "--emit-id",
            "character.health",
            "--owner",
            "game::Character",
            "--type",
            "f32",
            "--into",
            table.to_str().unwrap(),
        ])
    };
    let (ok, t) = find(&first);
    assert!(!ok && t.contains("pick another instruction"), "{t}");
    // This one reads max health, not health.
    let (ok, t) = find(&format!("0x{:X}", text + 0x244));
    assert!(!ok && t.contains("--also"), "{t}");
    assert!(!table.exists());
    let (ok, t) = find(&second);
    assert!(ok && t.contains("(2 signatures)"), "{t}");
    assert!(!t.contains("needs a second signature"), "{t}");

    // The field moved, and one of the two readers now reads something else.
    let table = fablex_addrlib::IdTable::load(&table).unwrap();
    let resolve = |bytes: &[u8]| {
        let image = fablex_addrlib::PeImage::from_file_bytes(bytes).unwrap();
        fablex_addrlib::resolve(&table, "new", &image, &Default::default())
    };
    let mut bytes = MockWorld::new(0x20, 0x40).image_file();
    assert_eq!(
        resolve(&bytes).resolved["character.health"].rva.0,
        0x170,
        "both agree"
    );
    let reader = [0xF3, 0x0F, 0x10, 0x89, 0x70, 0x01, 0, 0];
    let at = bytes.windows(8).position(|w| w == reader).unwrap();
    bytes[at + 4] = 0x74;
    assert!(!resolve(&bytes).resolved.contains_key("character.health"));
}
