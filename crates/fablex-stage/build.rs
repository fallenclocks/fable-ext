//! Compiles the MSVC C SEH attribution shim on Windows targets, embeds `FABLEX_GIT_SHA`
//! and the release tag, and attaches PE `VERSIONINFO` resources to `fablex_core.dll`, `fablex-crashwatch.exe`,
//! and `fablex-mock.exe`.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=src/seh_guard.c");
    println!("cargo:rerun-if-env-changed=FABLEX_GIT_SHA");
    println!("cargo:rerun-if-env-changed=FABLEX_RELEASE_TAG");
    println!("cargo:rerun-if-env-changed=RELEASE_TAG");
    println!("cargo:rerun-if-env-changed=FABLEX_REQUIRE_PE_VERSIONINFO");

    let git_sha = env::var("FABLEX_GIT_SHA")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            Command::new("git")
                .args(["rev-parse", "--short=12", "HEAD"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "unknown".to_owned());
    println!("cargo:rustc-env=FABLEX_GIT_SHA={git_sha}");
    rerun_on_new_commit();

    // Only real release tags count, as in `fablex-cli/build.rs` (#282, #123).
    let release_tag = ["FABLEX_RELEASE_TAG", "RELEASE_TAG"]
        .iter()
        .filter_map(|name| env::var(name).ok())
        .map(|tag| tag.trim().to_owned())
        .find(|tag| !tag.is_empty())
        .filter(|tag| tag.starts_with('v') && !tag.contains("snapshot"))
        .unwrap_or_default();
    println!("cargo:rustc-env=FABLEX_RELEASE_TAG={release_tag}");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    #[cfg(windows)]
    {
        if target_os == "windows" {
            cc::Build::new()
                .file("src/seh_guard.c")
                .warnings(true)
                .compile("fablex_seh_guard");
        }
    }

    if target_os == "windows" && target_env == "msvc" {
        if let Some(res) = compile_versioninfo(
            "fablex_core",
            "fablex_core.dll",
            "FableExt Runtime Core",
            true,
        ) {
            println!("cargo:rustc-cdylib-link-arg={}", res.display());
        }
        if let Some(res) = compile_versioninfo(
            "fablex_crashwatch",
            "fablex-crashwatch.exe",
            "FableExt Crash Watcher",
            false,
        ) {
            println!(
                "cargo:rustc-link-arg-bin=fablex-crashwatch={}",
                res.display()
            );
        }
        if env::var_os("CARGO_FEATURE_MOCKGAME").is_some() {
            if let Some(res) = compile_versioninfo(
                "fablex_mock",
                "fablex-mock.exe",
                "FableExt Headless Mock Game Host",
                false,
            ) {
                println!("cargo:rustc-link-arg-bin=fablex-mock={}", res.display());
            }
        }
    }
}

/// Asks Cargo to run this script again when the checked-out commit changes. Without it the
/// binaries keep the hash of the commit they were first built from.
fn rerun_on_new_commit() {
    let git = |args: &[&str]| {
        let out = Command::new("git").args(args).output().ok()?;
        let text = String::from_utf8(out.stdout).ok()?.trim().to_owned();
        (out.status.success() && !text.is_empty()).then_some(text)
    };
    // `HEAD` changes with the branch. A new commit changes the branch's own file and the log
    // of `HEAD`, which also covers a branch that so far exists only in `packed-refs`.
    let branch = git(&["symbolic-ref", "-q", "HEAD"]);
    let names = ["HEAD", "logs/HEAD", "packed-refs"].into_iter();
    for name in names.chain(branch.as_deref()) {
        // Cargo would run the script on every build for a path that does not exist.
        if let Some(path) = git(&["rev-parse", "--git-path", name]) {
            if Path::new(&path).is_file() {
                println!("cargo:rerun-if-changed={path}");
            }
        }
    }
}

fn find_rc_tool() -> Option<PathBuf> {
    for candidate in ["rc.exe", "llvm-rc.exe", "llvm-rc"] {
        if Command::new(candidate).arg("/?").output().is_ok() {
            return Some(PathBuf::from(candidate));
        }
    }
    let kits_bin = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if let Ok(entries) = std::fs::read_dir(kits_bin) {
        let mut versions: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.join("x64").join("rc.exe").is_file())
            .collect();
        versions.sort();
        if let Some(latest) = versions.pop() {
            return Some(latest.join("x64").join("rc.exe"));
        }
    }
    None
}

fn compile_versioninfo(
    stem: &str,
    original_filename: &str,
    description: &str,
    is_dll: bool,
) -> Option<PathBuf> {
    let required = env::var("FABLEX_REQUIRE_PE_VERSIONINFO").as_deref() == Ok("1");
    let Some(rc_tool) = find_rc_tool() else {
        if required {
            panic!("FABLEX_REQUIRE_PE_VERSIONINFO=1 but rc.exe / llvm-rc was not found");
        }
        return None;
    };
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR must exist"));
    let major = env::var("CARGO_PKG_VERSION_MAJOR").unwrap_or_else(|_| "0".to_owned());
    let minor = env::var("CARGO_PKG_VERSION_MINOR").unwrap_or_else(|_| "1".to_owned());
    let patch = env::var("CARGO_PKG_VERSION_PATCH").unwrap_or_else(|_| "0".to_owned());
    let ver_str =
        env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| format!("{major}.{minor}.{patch}"));
    let file_type = if is_dll { "0x2L" } else { "0x1L" };

    let rc_content = format!(
        "1 VERSIONINFO\r\n\
         FILEVERSION {major},{minor},{patch},0\r\n\
         PRODUCTVERSION {major},{minor},{patch},0\r\n\
         FILEFLAGSMASK 0x3fL\r\n\
         FILEFLAGS 0x0L\r\n\
         FILEOS 0x40004L\r\n\
         FILETYPE {file_type}\r\n\
         FILESUBTYPE 0x0L\r\n\
         BEGIN\r\n\
             BLOCK \"StringFileInfo\"\r\n\
             BEGIN\r\n\
                 BLOCK \"040904b0\"\r\n\
                 BEGIN\r\n\
                     VALUE \"CompanyName\", \"FableExt contributors\"\r\n\
                     VALUE \"FileDescription\", \"{description}\"\r\n\
                     VALUE \"FileVersion\", \"{ver_str}\"\r\n\
                     VALUE \"InternalName\", \"{original_filename}\"\r\n\
                     VALUE \"LegalCopyright\", \"Copyright (c) 2026 FableExt contributors (MPL-2.0)\"\r\n\
                     VALUE \"OriginalFilename\", \"{original_filename}\"\r\n\
                     VALUE \"ProductName\", \"FableExt\"\r\n\
                     VALUE \"ProductVersion\", \"{ver_str}\"\r\n\
                 END\r\n\
             END\r\n\
             BLOCK \"VarFileInfo\"\r\n\
             BEGIN\r\n\
                 VALUE \"Translation\", 0x0409, 1200\r\n\
             END\r\n\
         END\r\n"
    );
    let rc_path = out_dir.join(format!("{stem}_versioninfo.rc"));
    let res_path = out_dir.join(format!("{stem}_versioninfo.res"));
    std::fs::write(&rc_path, rc_content).expect("failed to write .rc versioninfo");

    let status = Command::new(&rc_tool)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_path)
        .arg(&rc_path)
        .status();
    match status {
        Ok(s) if s.success() && res_path.is_file() => Some(res_path),
        other => {
            if required {
                panic!(
                    "FABLEX_REQUIRE_PE_VERSIONINFO=1 and {} failed compiling {}: {other:?}",
                    rc_tool.display(),
                    rc_path.display()
                );
            }
            None
        }
    }
}
