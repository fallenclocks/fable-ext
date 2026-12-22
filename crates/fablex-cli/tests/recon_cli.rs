//! End-to-end integration tests for `fablex recon` across `recon_report.json`,
//! `FableExtMods/` / `_runtime/logs/` directories, offline PE32+ `.exe`/`.dll` triage,
//! `recon.log` fallback parsing, and error handling.

#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use tempfile::TempDir;

const IMAGE_DOS_SIGNATURE: u16 = 0x5A4D;
const IMAGE_NT_SIGNATURE: u32 = 0x0000_4550;
const IMAGE_NT_OPTIONAL_HDR64_MAGIC: u16 = 0x020B;
const IMAGE_ORDINAL_FLAG64: u64 = 0x8000_0000_0000_0000;

fn fablex_exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_fablex"))
}

fn write_u16(buf: &mut [u8], off: usize, val: u16) {
    buf[off..off + 2].copy_from_slice(&val.to_le_bytes());
}

fn write_u32(buf: &mut [u8], off: usize, val: u32) {
    buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
}

fn write_u64(buf: &mut [u8], off: usize, val: u64) {
    buf[off..off + 8].copy_from_slice(&val.to_le_bytes());
}

/// Builds a minimal valid on-disk PE32+ executable importing the requested DLLs/functions.
fn build_synthetic_pe64_exe(specs: &[(&str, &[&str])]) -> Vec<u8> {
    const RDATA_RVA: u32 = 0x2000;
    const RDATA_FILE_OFF: usize = 0x200;

    let mut rdata = Vec::<u8>::new();
    let desc_table_bytes = (specs.len() + 1) * 20;
    rdata.resize(desc_table_bytes, 0);

    struct BuiltEntry {
        ilt_rel: u32,
        iat_rel: u32,
        dll_name_rel: u32,
    }
    let mut built = Vec::with_capacity(specs.len());

    for (dll, funcs) in specs {
        while !rdata.len().is_multiple_of(8) {
            rdata.push(0);
        }
        let ilt_rel = u32::try_from(rdata.len()).unwrap();
        let ilt_bytes = (funcs.len() + 1) * 8;
        rdata.resize(rdata.len() + ilt_bytes, 0);

        let iat_rel = u32::try_from(rdata.len()).unwrap();
        rdata.resize(rdata.len() + ilt_bytes, 0);

        for (i, func) in funcs.iter().enumerate() {
            let thunk_val = if let Some(ord_str) = func.strip_prefix('#') {
                let ord: u64 = ord_str.parse().unwrap();
                IMAGE_ORDINAL_FLAG64 | ord
            } else {
                while !rdata.len().is_multiple_of(2) {
                    rdata.push(0);
                }
                let hint_rel = u32::try_from(rdata.len()).unwrap();
                rdata.extend_from_slice(&0u16.to_le_bytes());
                rdata.extend_from_slice(func.as_bytes());
                rdata.push(0);
                u64::from(RDATA_RVA + hint_rel)
            };
            write_u64(&mut rdata, ilt_rel as usize + i * 8, thunk_val);
            write_u64(&mut rdata, iat_rel as usize + i * 8, thunk_val);
        }

        let dll_name_rel = u32::try_from(rdata.len()).unwrap();
        rdata.extend_from_slice(dll.as_bytes());
        rdata.push(0);

        built.push(BuiltEntry {
            ilt_rel,
            iat_rel,
            dll_name_rel,
        });
    }

    for (i, entry) in built.iter().enumerate() {
        let base = i * 20;
        write_u32(&mut rdata, base, RDATA_RVA + entry.ilt_rel);
        write_u32(&mut rdata, base + 12, RDATA_RVA + entry.dll_name_rel);
        write_u32(&mut rdata, base + 16, RDATA_RVA + entry.iat_rel);
    }

    let rdata_size = u32::try_from(rdata.len()).unwrap();
    let total_len = RDATA_FILE_OFF + rdata.len();
    let mut buf = vec![0u8; total_len];

    write_u16(&mut buf, 0, IMAGE_DOS_SIGNATURE);
    let lfanew: usize = 0x80;
    write_u32(&mut buf, 0x3C, u32::try_from(lfanew).unwrap());

    write_u32(&mut buf, lfanew, IMAGE_NT_SIGNATURE);
    let coff = lfanew + 4;
    write_u16(&mut buf, coff, 0x8664); // AMD64
    write_u16(&mut buf, coff + 2, 1); // NumberOfSections
    write_u16(&mut buf, coff + 16, 240); // SizeOfOptionalHeader (PE32+)

    let opt = coff + 20;
    write_u16(&mut buf, opt, IMAGE_NT_OPTIONAL_HDR64_MAGIC);
    write_u32(&mut buf, opt + 56, RDATA_RVA + rdata_size);
    write_u32(&mut buf, opt + 60, 0x200);
    write_u32(&mut buf, opt + 108, 16);
    write_u32(&mut buf, opt + 120, RDATA_RVA);
    write_u32(
        &mut buf,
        opt + 124,
        u32::try_from(desc_table_bytes).unwrap(),
    );

    let sec = opt + 240;
    buf[sec..sec + 6].copy_from_slice(b".rdata");
    write_u32(&mut buf, sec + 8, rdata_size);
    write_u32(&mut buf, sec + 12, RDATA_RVA);
    write_u32(&mut buf, sec + 16, rdata_size);
    write_u32(&mut buf, sec + 20, u32::try_from(RDATA_FILE_OFF).unwrap());

    buf[RDATA_FILE_OFF..RDATA_FILE_OFF + rdata.len()].copy_from_slice(&rdata);
    buf
}

#[test]
fn recon_json_report_and_human_output_roundtrip() {
    let tmp = TempDir::new().expect("tempdir");
    let report_path = tmp.path().join("recon_report.json");
    let input_json = serde_json::json!({
        "schema_version": 1,
        "recon_enabled": true,
        "host_executable": "Fable.exe",
        "modules": ["d3d12.dll", "sl.interposer.dll", "dstorage.dll", "steam_api64.dll"],
        "pe_imports": [
            { "dll": "winhttp.dll", "functions": ["WinHttpOpen"] },
            { "dll": "dstorage.dll", "functions": ["DStorageGetFactory"] },
            { "dll": "sl.interposer.dll", "functions": ["slInit"] },
            { "dll": "steam_api64.dll", "functions": ["SteamAPI_Init"] }
        ],
        "streamline_detected": true,
        "directstorage_detected": true,
        "steam_api_detected": true,
        "encrypted_archives_detected": false,
        "dxgi_events": ["ResizeBuffers completed format=24 mode=Hdr10"],
        "vfs_events": ["CreateFileW open Media\\config.bxml"],
        "directstorage_events": ["IDStorageFactory::OpenFile Media\\world.minizip"],
        "signature_hits": ["vtable_match_ok"]
    });
    fs::write(
        &report_path,
        serde_json::to_string_pretty(&input_json).unwrap(),
    )
    .expect("write recon_report.json");

    let json_res = Command::new(fablex_exe())
        .args(["recon"])
        .arg(&report_path)
        .arg("--json")
        .output()
        .expect("run fablex recon --json");
    assert!(
        json_res.status.success(),
        "fablex recon --json failed: {}",
        String::from_utf8_lossy(&json_res.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_slice(&json_res.stdout).expect("stdout must be pure JSON");
    assert_eq!(parsed["schema_version"], 1);
    assert_eq!(parsed["host_executable"], "Fable.exe");
    assert_eq!(parsed["triage"]["recommended_proxy"], "winhttp.dll");
    assert_eq!(
        parsed["triage"]["recommended_vfs_strategy"],
        "internal_forzatech_mount"
    );
    let warnings = parsed["triage"]["overlay_warnings"]
        .as_array()
        .expect("overlay_warnings array");
    assert_eq!(warnings.len(), 2);
    assert!(warnings
        .iter()
        .any(|w| w.as_str().unwrap_or("").contains("sl.interposer.dll")));
    assert!(warnings
        .iter()
        .any(|w| w.as_str().unwrap_or("").contains("HDR10/scRGB")));

    let human_res = Command::new(fablex_exe())
        .args(["recon"])
        .arg(&report_path)
        .output()
        .expect("run fablex recon human");
    assert!(human_res.status.success());
    let stdout = String::from_utf8_lossy(&human_res.stdout);
    assert!(stdout.contains("mode=recon_report.json"));
    assert!(stdout.contains("Host Executable: Fable.exe"));
    assert!(stdout.contains("Recommended Proxy: winhttp.dll"));
    assert!(stdout.contains("Recommended VFS Strategy: internal_forzatech_mount"));
    assert!(stdout.contains("pe_imports=4"));
    assert!(stdout.contains("modules=4"));
    assert!(stdout.contains("directstorage_events=1"));
}

#[test]
fn recon_discovers_report_inside_mods_directory() {
    let tmp = TempDir::new().expect("tempdir");
    let mods_dir = tmp.path().join("FableExtMods");
    let logs_dir = mods_dir.join("_runtime/logs");
    fs::create_dir_all(&logs_dir).expect("mkdir logs");

    let report_json = serde_json::json!({
        "schema_version": 1,
        "recon_enabled": true,
        "host_executable": "Fable.exe",
        "modules": ["version.dll", "dstoragecore.dll"],
        "pe_imports": [
            { "dll": "version.dll", "functions": ["GetFileVersionInfoSizeW"] },
            { "dll": "dstoragecore.dll", "functions": ["DStorageGetFactory"] }
        ],
        "streamline_detected": false,
        "directstorage_detected": true,
        "steam_api_detected": false,
        "encrypted_archives_detected": false,
        "dxgi_events": [],
        "vfs_events": [],
        "directstorage_events": ["IDStorageFactory::OpenFile Media\\data.minizip"],
        "signature_hits": []
    });
    fs::write(
        logs_dir.join("recon_report.json"),
        serde_json::to_string_pretty(&report_json).unwrap(),
    )
    .expect("write report");

    let out = Command::new(fablex_exe())
        .args(["recon"])
        .arg(&mods_dir)
        .arg("--json")
        .output()
        .expect("run fablex recon on mods dir");
    assert!(
        out.status.success(),
        "fablex recon <mods_dir> failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&out.stdout).expect("pure JSON");
    assert_eq!(parsed["schema_version"], 1);
    assert_eq!(parsed["triage"]["recommended_proxy"], "version.dll");
    assert_eq!(
        parsed["triage"]["recommended_vfs_strategy"],
        "internal_forzatech_mount"
    );
}

#[test]
fn recon_offline_pe64_executable_performs_day1_triage() {
    let tmp = TempDir::new().expect("tempdir");
    let exe_path = tmp.path().join("Fable.exe");
    let pe_bytes = build_synthetic_pe64_exe(&[
        ("winhttp.dll", &["WinHttpOpen"]),
        ("dstorage.dll", &["DStorageGetFactory"]),
        ("sl.interposer.dll", &["slInit", "#42"]),
        ("steam_api64.dll", &["SteamAPI_Init"]),
        ("d3d12.dll", &["D3D12CreateDevice"]),
    ]);
    fs::write(&exe_path, pe_bytes).expect("write synthetic PE64");

    let json_res = Command::new(fablex_exe())
        .args(["recon"])
        .arg(&exe_path)
        .arg("--json")
        .output()
        .expect("run fablex recon on PE64");
    assert!(
        json_res.status.success(),
        "fablex recon PE64 failed: {}",
        String::from_utf8_lossy(&json_res.stderr)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&json_res.stdout).expect("pure JSON");
    assert_eq!(parsed["schema_version"], 1);
    assert_eq!(parsed["host_executable"], "Fable.exe");
    assert_eq!(parsed["streamline_detected"], true);
    assert_eq!(parsed["directstorage_detected"], true);
    assert_eq!(parsed["steam_api_detected"], true);
    assert_eq!(parsed["pe_imports"].as_array().unwrap().len(), 5);
    assert_eq!(parsed["triage"]["recommended_proxy"], "winhttp.dll");
    assert_eq!(
        parsed["triage"]["recommended_vfs_strategy"],
        "internal_forzatech_mount"
    );
    let warnings = parsed["triage"]["overlay_warnings"].as_array().unwrap();
    assert!(warnings
        .iter()
        .any(|w| w.as_str().unwrap_or("").contains("sl.interposer.dll")));

    let human_res = Command::new(fablex_exe())
        .args(["recon"])
        .arg(&exe_path)
        .output()
        .expect("run fablex recon PE64 human");
    assert!(human_res.status.success());
    let stdout = String::from_utf8_lossy(&human_res.stdout);
    assert!(stdout.contains("mode=pe64_offline"));
    assert!(stdout.contains("Recommended Proxy: winhttp.dll"));
    assert!(stdout.contains("Recommended VFS Strategy: internal_forzatech_mount"));
    assert!(stdout.contains("pe_imports=5"));
}

#[test]
fn recon_shows_the_file_calls_that_are_not_redirected() {
    let tmp = TempDir::new().expect("tempdir");
    let path = tmp.path().join("recon_report.json");
    let report = serde_json::json!({
        "recon_enabled": true,
        "modules": [],
        "streamline_detected": false,
        "dxgi_events": [],
        "vfs_events": [],
        "signature_hits": [],
        "unwatched_file_calls": [
            {
                "function": "CreateFile2",
                "calls": 0, "in_game_folder": 0, "replaced_by_mod": 0, "first_paths": [],
            },
            {
                "function": "GetFileAttributesExW",
                "calls": 9, "in_game_folder": 5, "replaced_by_mod": 2,
                "first_paths": [
                    { "path": "Media/a.zip", "replaced_by_mod": true },
                    { "path": "Media/b.zip", "replaced_by_mod": false },
                ],
            },
        ],
    });
    fs::write(&path, report.to_string()).expect("write recon_report.json");
    let res = Command::new(fablex_exe())
        .arg("recon")
        .arg(&path)
        .output()
        .expect("run fablex recon");
    assert!(res.status.success());
    let stdout = String::from_utf8_lossy(&res.stdout);
    for line in [
        "Not redirected: CreateFile2 calls=0 in_game_folder=0 replaced_by_mod=0\n",
        "Not redirected: GetFileAttributesExW calls=9 in_game_folder=5 replaced_by_mod=2\n",
        "    - Media/a.zip (a loaded mod replaces it)\n    - Media/b.zip\n",
    ] {
        assert!(stdout.contains(line), "missing {line:?} in:\n{stdout}");
    }
}

#[test]
fn recon_parses_raw_recon_log_fallback() {
    let tmp = TempDir::new().expect("tempdir");
    let log_path = tmp.path().join("recon.log");
    let log_contents = "\
[1700000000001] [host] Fable.exe
[1700000000002] [pe_imports] parsed 6 imported DLL(s) (directstorage=true, steam=true, streamline=true)
[1700000000003] [module] d3d12.dll
[1700000000004] [module] sl.interposer.dll
[1700000000005] [dxgi] ResizeBuffers completed format=10 mode=ScRgb
[1700000000006] [vfs] CreateFileW open C:\\Games\\Fable\\Media\\data.slt
[1700000000007] [directstorage] IDStorageFactory::OpenFile C:\\Games\\Fable\\Media\\world.minizip
[1700000000008] [encrypted_archive] TFIT cipher header observed on data.slt
[1700000000009] [signature] vtable_match_ok
[1700000000010] [unwatched_file] CreateFile2 C:\\Games\\Fable\\Media\\hero body.minizip
";
    fs::write(&log_path, log_contents).expect("write recon.log");

    let res = Command::new(fablex_exe())
        .args(["recon"])
        .arg(&log_path)
        .arg("--json")
        .output()
        .expect("run fablex recon on recon.log");
    assert!(
        res.status.success(),
        "fablex recon recon.log failed: {}",
        String::from_utf8_lossy(&res.stderr)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&res.stdout).expect("pure JSON");
    assert_eq!(parsed["schema_version"], 1);
    assert_eq!(parsed["recon_enabled"], true);
    assert_eq!(parsed["host_executable"], "Fable.exe");
    assert_eq!(parsed["streamline_detected"], true);
    assert_eq!(parsed["directstorage_detected"], true);
    assert_eq!(parsed["steam_api_detected"], true);
    assert_eq!(parsed["encrypted_archives_detected"], true);
    let unwatched = serde_json::json!([{
        "function": "CreateFile2",
        "calls": 1,
        "in_game_folder": 1,
        "replaced_by_mod": 0,
        "first_paths": [{
            "path": r"C:\Games\Fable\Media\hero body.minizip",
            "replaced_by_mod": false,
        }],
    }]);
    assert_eq!(parsed["unwatched_file_calls"], unwatched);
    assert_eq!(parsed["triage"]["recommended_proxy"], "version.dll");
    assert_eq!(
        parsed["triage"]["recommended_vfs_strategy"],
        "post_decryption_loader"
    );
    assert_eq!(
        parsed["triage"]["overlay_warnings"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(parsed["directstorage_events"].as_array().unwrap().len(), 1);
    assert_eq!(parsed["vfs_events"].as_array().unwrap().len(), 1);
    assert_eq!(parsed["signature_hits"].as_array().unwrap().len(), 1);
}

#[test]
fn recon_rejects_nonexistent_and_corrupt_inputs_cleanly() {
    let tmp = TempDir::new().expect("tempdir");

    // 1. Nonexistent path
    let missing = tmp.path().join("does_not_exist.json");
    let res_missing = Command::new(fablex_exe())
        .args(["recon"])
        .arg(&missing)
        .output()
        .expect("run missing");
    assert!(!res_missing.status.success());
    let err_missing = String::from_utf8_lossy(&res_missing.stderr);
    assert!(!err_missing.contains("panicked at"));
    assert!(err_missing.contains("does not exist"));

    // 2. Empty directory with no recon files
    let empty_dir = tmp.path().join("empty_mods");
    fs::create_dir_all(&empty_dir).expect("mkdir");
    let res_dir = Command::new(fablex_exe())
        .args(["recon"])
        .arg(&empty_dir)
        .output()
        .expect("run empty dir");
    assert!(!res_dir.status.success());
    let err_dir = String::from_utf8_lossy(&res_dir.stderr);
    assert!(!err_dir.contains("panicked at"));
    assert!(err_dir.contains("no recon_report.json or recon.log found"));

    // 3. Corrupt JSON
    let bad_json = tmp.path().join("recon_report.json");
    fs::write(&bad_json, b"{not valid json").expect("write bad json");
    let res_json = Command::new(fablex_exe())
        .args(["recon"])
        .arg(&bad_json)
        .output()
        .expect("run bad json");
    assert!(!res_json.status.success());
    let err_json = String::from_utf8_lossy(&res_json.stderr);
    assert!(!err_json.contains("panicked at"));
    assert!(err_json.contains("failed to parse recon JSON"));

    // 4. Truncated/corrupt PE64 .exe
    let bad_exe = tmp.path().join("corrupt.exe");
    fs::write(&bad_exe, b"MZ\x00\x00not_a_real_pe").expect("write bad exe");
    let res_exe = Command::new(fablex_exe())
        .args(["recon"])
        .arg(&bad_exe)
        .output()
        .expect("run bad exe");
    assert!(!res_exe.status.success());
    let err_exe = String::from_utf8_lossy(&res_exe.stderr);
    assert!(!err_exe.contains("panicked at"));
    assert!(err_exe.contains("invalid or truncated PE binary"));

    // 5. Garbage text log with no recon entries
    let bad_log = tmp.path().join("recon.log");
    fs::write(&bad_log, b"just some unrelated text\n").expect("write bad log");
    let res_log = Command::new(fablex_exe())
        .args(["recon"])
        .arg(&bad_log)
        .output()
        .expect("run bad log");
    assert!(!res_log.status.success());
    let err_log = String::from_utf8_lossy(&res_log.stderr);
    assert!(!err_log.contains("panicked at"));
    assert!(err_log.contains("unrecognized or empty recon input"));
}
