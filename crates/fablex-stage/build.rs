//! Compiles the MSVC C SEH attribution shim on Windows targets and embeds `FABLEX_GIT_SHA`.

fn main() {
    println!("cargo:rerun-if-changed=src/seh_guard.c");
    println!("cargo:rerun-if-env-changed=FABLEX_GIT_SHA");

    let git_sha = std::env::var("FABLEX_GIT_SHA")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::process::Command::new("git")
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

    #[cfg(windows)]
    {
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
            cc::Build::new()
                .file("src/seh_guard.c")
                .warnings(true)
                .compile("fablex_seh_guard");
        }
    }
}
