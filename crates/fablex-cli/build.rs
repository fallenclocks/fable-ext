//! Embeds the git commit hash (`FABLEX_GIT_SHA`, `#278`) and optional release tag
//! (`FABLEX_RELEASE_TAG`, `#282`) into `fablex-cli`.

fn main() {
    println!("cargo:rerun-if-env-changed=FABLEX_GIT_SHA");
    println!("cargo:rerun-if-env-changed=FABLEX_RELEASE_TAG");
    println!("cargo:rerun-if-env-changed=RELEASE_TAG");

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

    // Stamp a release tag only when built for an actual release tag (e.g. `v0.1.0`),
    // never for local dev builds or `v0.0.0-snapshot` dry-run packages (#282).
    let raw_tag = std::env::var("FABLEX_RELEASE_TAG")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::env::var("RELEASE_TAG")
                .ok()
                .filter(|s| !s.trim().is_empty())
        });
    let release_tag = raw_tag
        .map(|s| s.trim().to_owned())
        .filter(|t| t.starts_with('v') && !t.contains("snapshot"))
        .unwrap_or_default();
    println!("cargo:rustc-env=FABLEX_RELEASE_TAG={release_tag}");
}
