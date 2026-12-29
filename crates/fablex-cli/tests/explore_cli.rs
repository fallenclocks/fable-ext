//! `fablex explore` over the mock game and an EXE on disk, and `addrlib find --field`,
//! `--data` and `--globals`.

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

/// An EXE where two functions load the pointer at `.data + 0x40` and one function compares
/// the number at `.data + 0x80`. `shift` moves all code and `.data + 0x40`.
fn exe_with_globals(dir: &Path, shift: u32) -> (PathBuf, [u32; 3], u32) {
    use fablex_addrlib::testing::{section_rva, Blob, PeBuilder, SCN_CODE, SCN_DATA};
    let (text, data) = (section_rva(0), section_rva(1));
    let player = data + 0x40 + shift;
    let mut code = Blob::code(text, 0x400);
    let at = [0x40, 0x80, 0xC0].map(|a| a + shift as usize);
    let mut put = |at: usize, before: &[u8], opcode: &[u8], global: u32, after: &[u8]| {
        code.put(at, before);
        let disp = at + before.len() + opcode.len();
        code.put(disp - opcode.len(), opcode);
        // The distance counts from the end of the instruction: a `cmp` has one more byte.
        let end = disp + 4 + usize::from(opcode[0] == 0x83);
        code.put_u32(disp, global.wrapping_sub(text + end as u32));
        code.put(disp + 4, after);
    };
    // sub rsp, 28h; mov rbx, [rip+player]; cmp rcx, [rbx]; jz; ...
    let after = [0x48, 0x3B, 0x0B, 0x74, 0x06, 0x33, 0xC0, 0xC3];
    put(
        at[0],
        &[0x48, 0x83, 0xEC, 0x28],
        &[0x48, 0x8B, 0x1D],
        player,
        &after,
    );
    // push rdi; sub rsp, 20h; mov rax, [rip+player]; mov ecx, [rax+18h]; ...
    let after = [0x8B, 0x48, 0x18, 0x85, 0xC9, 0x7E, 0x04, 0xC3];
    put(
        at[1],
        &[0x57, 0x48, 0x83, 0xEC, 0x20],
        &[0x48, 0x8B, 0x05],
        player,
        &after,
    );
    // push rsi; cmp dword [rip+count], 5; ...
    let after = [0x05, 0x7F, 0x03, 0x8B, 0xC6, 0x5E, 0xC3];
    put(at[2], &[0x56], &[0x83, 0x3D], data + 0x80 + shift, &after);
    let exe = dir.join(format!("globals{shift}.exe"));
    let file = PeBuilder::new()
        .section(".text", SCN_CODE, code.bytes)
        .section(".data", SCN_DATA, vec![0; 0x200])
        .build_file();
    std::fs::write(&exe, file).unwrap();
    (exe, at.map(|a| text + a as u32), player)
}

#[test]
fn a_global_gets_a_data_id_that_survives_an_update() {
    let tmp = tempfile::tempdir().unwrap();
    let (exe, functions, player) = exe_with_globals(tmp.path(), 0);
    let exe = exe.to_str().unwrap();

    let list = |rva: u32| {
        let rva = format!("0x{rva:X}");
        let (ok, t) = fablex(&["addrlib", "find", "--exe", exe, "--globals", &rva, "--json"]);
        assert!(ok, "{t}");
        let json = &t[t.find('{').unwrap()..=t.rfind('}').unwrap()];
        serde_json::from_str::<serde_json::Value>(json).unwrap()["globals"].clone()
    };
    let found = list(functions[0]);
    assert_eq!(found.as_array().unwrap().len(), 1, "{found}");
    assert_eq!(found[0]["global"], format!("0x{player:X}"));
    assert_eq!(found[0]["loads_pointer"], true);
    assert_eq!(list(functions[2])[0]["loads_pointer"], false);

    let table = tmp.path().join("candidates.json");
    let data = |rva: u32, id: &str| {
        let rva = format!("0x{rva:X}");
        let into = table.to_str().unwrap();
        fablex(&[
            "addrlib",
            "find",
            "--exe",
            exe,
            "--data",
            &rva,
            "--emit-id",
            id,
            "--into",
            into,
        ])
    };
    // Code and a global that nothing uses are refused, and write no table.
    let (ok, t) = data(functions[0], "world.player_singleton");
    assert!(!ok && t.contains("not data"), "{t}");
    let (ok, t) = data(player + 0x20, "world.player_singleton");
    assert!(!ok && t.contains("no instruction refers to"), "{t}");
    assert!(!table.exists());

    let (ok, t) = data(player, "world.player_singleton");
    assert!(ok && t.contains("(2 signatures)"), "{t}");
    let (ok, t) = data(player + 0x40, "world.count");
    assert!(ok && t.contains("(1 signature)"), "{t}");
    assert!(t.contains("only one signature was found"), "{t}");

    // After an update that moves the code and the globals, both IDs follow.
    let table = fablex_addrlib::IdTable::load(&table).unwrap();
    assert_eq!(
        table.ids["world.player_singleton"].kind,
        fablex_addrlib::IdKind::Data
    );
    let (exe, _, player) = exe_with_globals(tmp.path(), 0x20);
    let bytes = std::fs::read(exe).unwrap();
    let image = fablex_addrlib::PeImage::from_file_bytes(&bytes).unwrap();
    let found = fablex_addrlib::resolve(&table, "new", &image, &Default::default()).resolved;
    assert_eq!(found["world.player_singleton"].rva.0, player);
    assert_eq!(found["world.count"].rva.0, player + 0x40);
}

#[test]
fn a_second_field_signature_is_looked_for_in_the_same_function() {
    use fablex_addrlib::testing::{section_rva, Blob, PeBuilder, SCN_CODE, SCN_RDATA};
    let tmp = tempfile::tempdir().unwrap();
    let exe = tmp.path().join("game.exe");
    let begin = section_rva(0) + 0x40;
    let mut code = Blob::code(section_rva(0), 0x200);
    // push rbx; sub rsp, 20h; mov rbx, rcx; mov eax, [rcx+1A0h]; test eax, eax; jle;
    // nop; mov rdx, rbx; lea r8, [rdx+rax*4]; add edx, 11h; xor r9d, r9d; mov ecx, [rcx+1A0h]
    let body = [
        &[0x40, 0x53, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x8B, 0xD9][..],
        &[0x8B, 0x81, 0xA0, 1, 0, 0, 0x85, 0xC0, 0x7E, 0x04],
        &[0x90, 0x48, 0x8B, 0xD3, 0x4C, 0x8D, 0x04, 0x82],
        &[0x83, 0xC2, 0x11, 0x45, 0x33, 0xC9],
        &[0x8B, 0x89, 0xA0, 1, 0, 0, 0x03, 0xC1, 0x5B, 0xC3],
    ]
    .concat();
    code.put(0x40, &body);
    let mut pdata = Blob::data(section_rva(1), 0x20);
    pdata.put_u32(0, begin);
    pdata.put_u32(4, begin + body.len() as u32);
    // The unwind info: no chain, no codes.
    pdata.put_u32(8, section_rva(1) + 0x10);
    pdata.put_u32(0x10, 1);
    let file = PeBuilder::new()
        .section(".text", SCN_CODE, code.bytes)
        .section(".pdata", SCN_RDATA, pdata.bytes)
        .data_directory(3, section_rva(1), 12)
        .build_file();
    std::fs::write(&exe, file).unwrap();
    let rva = format!("0x{:X}", begin + 9);
    let exe = exe.to_str().unwrap();
    let (ok, t) = fablex(&[
        "addrlib", "find", "--exe", exe, "--rva", &rva, "--field", "0x1A0",
    ]);
    assert!(ok, "{t}");
    let second = format!("instruction 0x{:X} reads field +0x1A0", begin + 33);
    assert!(t.contains(&second), "{t}");
    assert!(t.contains("in the same function"), "{t}");
}
