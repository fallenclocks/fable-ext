//! `fablex dev --once` / `--stop` against a fake game folder.

use std::fs;
use std::path::Path;
use std::process::Command;

fn fablex() -> Command {
    Command::new(env!("CARGO_BIN_EXE_fablex"))
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn author_mod(root: &Path) -> std::path::PathBuf {
    let dir = root.join("src").join("my_mod");
    let abi = format!(
        "{}.{}",
        fablex_abi::FABLEX_ABI_MAJOR,
        fablex_abi::FABLEX_ABI_MINOR
    );
    write(
        &dir.join("manifest.json"),
        &format!(
            r#"{{"schema_version":1,"mod_id":"my_mod","name":"My Mod","version":"1.0.0","abi_version":"{abi}","tiers":{{"scripts":["scripts/init.lua"]}}}}"#
        ),
    );
    write(&dir.join("scripts/init.lua"), "fablex.log.info('hi')\n");
    write(&dir.join("scripts/util.lua"), "return {}\n");
    write(&dir.join("AGENTS.md"), "notes for an assistant\n");
    write(&dir.join("target/debug/junk.txt"), "build output\n");
    dir
}

#[test]
fn dev_once_copies_checks_and_turns_on_hot_reload_then_stop_undoes_it() {
    let tmp = tempfile::tempdir().unwrap();
    let game = tmp.path().join("game");
    let mods = game.join("FableExtMods");
    write(
        &mods.join("_config/fablex.toml"),
        "# player settings\n[boot]\nstage1_fallback_seconds = 30\n",
    );
    let src = author_mod(tmp.path());

    let out = fablex()
        .arg("dev")
        .arg(&src)
        .arg("--game")
        .arg(&game)
        .arg("--once")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let target = mods.join("my_mod");
    assert!(target.join("manifest.json").is_file());
    assert!(target.join("scripts/init.lua").is_file());
    assert!(target.join(".fablex-dev").is_file());
    assert!(
        !target.join("AGENTS.md").exists(),
        "same files as fablex pack"
    );
    assert!(!target.join("target").exists());
    let cfg = fs::read_to_string(mods.join("_config/fablex.toml")).unwrap();
    assert!(cfg.starts_with("# player settings\n[boot]"), "{cfg}");
    assert!(
        cfg.contains("[dev]\nhot_reload = true\nlive_link = true"),
        "{cfg}"
    );

    // A deleted source file disappears from the copy on the next sync.
    assert!(target.join("scripts/util.lua").is_file());
    fs::remove_file(src.join("scripts/util.lua")).unwrap();
    write(&src.join("scripts/main.lua"), "return 1\n");
    let out = fablex()
        .args(["dev", "--once", "--game"])
        .arg(&game)
        .arg(&src)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!target.join("scripts/util.lua").exists());
    assert!(target.join("scripts/main.lua").exists());

    let out = fablex()
        .args(["dev", "--stop", "--game"])
        .arg(&game)
        .arg(&src)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!target.exists());
    let cfg = fs::read_to_string(mods.join("_config/fablex.toml")).unwrap();
    assert!(
        cfg.contains("hot_reload = false\nlive_link = false"),
        "{cfg}"
    );
}

#[test]
fn dev_refuses_to_overwrite_an_installed_copy_without_replace() {
    let tmp = tempfile::tempdir().unwrap();
    let game = tmp.path().join("game");
    let mods = game.join("FableExtMods");
    write(&mods.join("my_mod/manifest.json"), "{}");
    let src = author_mod(tmp.path());

    let out = fablex()
        .args(["dev", "--once", "--game"])
        .arg(&game)
        .arg(&src)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--replace"));
    assert_eq!(
        fs::read_to_string(mods.join("my_mod/manifest.json")).unwrap(),
        "{}"
    );

    let out = fablex()
        .args(["dev", "--once", "--replace", "--game"])
        .arg(&game)
        .arg(&src)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(mods.join("my_mod/.fablex-dev").exists());
}

#[test]
fn dev_needs_an_installed_game() {
    let tmp = tempfile::tempdir().unwrap();
    let src = author_mod(tmp.path());
    let out = fablex()
        .args(["dev", "--once", "--game"])
        .arg(tmp.path().join("nowhere"))
        .arg(&src)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("no FableExtMods folder"));
}

#[test]
fn dev_and_pack_stream_large_new_assets_and_reject_corrupt_new_assets() {
    use fablex_formats::archive::{build_synthetic_minizip, SyntheticMiniZipEntry};
    use fablex_formats::swatchbin::{encode_swatchbin_grub_pc, DxgiFormat, SwatchBinSpec};

    let tmp = tempfile::tempdir().unwrap();
    let game = tmp.path().join("game");
    let mods = game.join("FableExtMods");
    fs::create_dir_all(&mods).unwrap();
    let src = author_mod(tmp.path());

    // Add a 200 KiB (> 64 KiB metadata threshold) valid PC `.swatchbin` and a `.minizip` under `new_assets/`.
    let payload: Vec<u8> = (0..204_800u32)
        .map(|i| (i.wrapping_mul(13)) as u8)
        .collect();
    let swatch = encode_swatchbin_grub_pc(
        &SwatchBinSpec {
            width: 1024,
            height: 1024,
            depth: 1,
            mip_count: 10,
            array_size: 1,
            dxgi_format: DxgiFormat::Bc7UnormSrgb,
            is_cubemap: false,
            guid: Some([0x42; 16]),
        },
        &payload,
    )
    .unwrap();
    let tex_src = src.join("new_assets/textures/cape_albedo.swatchbin");
    fs::create_dir_all(tex_src.parent().unwrap()).unwrap();
    fs::write(&tex_src, &swatch).unwrap();

    let minizip = build_synthetic_minizip(
        101,
        1,
        &[1],
        &[SyntheticMiniZipEntry {
            data: &[0; 64],
            uncompressed_size: 64,
            method: 0,
        }],
    );
    fs::write(src.join("new_assets/textures/mips.minizip"), &minizip).unwrap();

    // 1. `fablex dev --once` deploys and validates `new_assets/`, stamping source mtime.
    let out = fablex()
        .args(["dev", "--once", "--game"])
        .arg(&game)
        .arg(&src)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let tex_dst = mods.join("my_mod/new_assets/textures/cape_albedo.swatchbin");
    assert_eq!(fs::metadata(&tex_dst).unwrap().len(), swatch.len() as u64);
    assert_eq!(
        fs::metadata(&tex_dst).unwrap().modified().ok(),
        fs::metadata(&tex_src).unwrap().modified().ok(),
        "sync_mod must preserve mtime for O(1) metadata skip on unchanged large assets"
    );

    // 2. `fablex pack` streams `new_assets/` and stores `.minizip` without re-deflating.
    let zip_out = tmp.path().join("my_mod.zip");
    let pack = fablex()
        .arg("pack")
        .arg(&src)
        .arg("--out")
        .arg(&zip_out)
        .output()
        .unwrap();
    assert!(
        pack.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&pack.stdout),
        String::from_utf8_lossy(&pack.stderr)
    );
    let zip_file = fs::File::open(&zip_out).unwrap();
    let mut arch = zip::ZipArchive::new(zip_file).unwrap();
    let mz_entry = arch
        .by_name("my_mod/new_assets/textures/mips.minizip")
        .unwrap();
    assert_eq!(mz_entry.compression(), zip::CompressionMethod::Stored);
    drop(mz_entry);
    let sw_entry = arch
        .by_name("my_mod/new_assets/textures/cape_albedo.swatchbin")
        .unwrap();
    assert_eq!(sw_entry.size(), swatch.len() as u64);
    drop(sw_entry);

    // 3. Dropping a corrupt `.swatchbin` inside `new_assets/` fails both `fablex check` and `fablex pack` with FX-E203.
    fs::write(
        src.join("new_assets/textures/corrupt.swatchbin"),
        b"NOT_A_SWATCHBIN_HEADER",
    )
    .unwrap();
    let bad_pack = fablex()
        .arg("pack")
        .arg(&src)
        .arg("--out")
        .arg(tmp.path().join("should_not_exist.zip"))
        .output()
        .unwrap();
    assert!(!bad_pack.status.success());
    let stderr = String::from_utf8_lossy(&bad_pack.stderr);
    assert!(
        stderr.contains("FX-E203") && stderr.contains("new_assets/"),
        "expected FX-E203 pointing to new_assets/, got: {stderr}"
    );
}
