//! Build script selecting the appropriate MSVC `.def` file for `fablex-proxy`.

use std::env;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=version.def");
    println!("cargo:rerun-if-changed=winhttp.def");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    if target_os == "windows" && target_env == "msvc" {
        let manifest_dir =
            PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR must exist"));
        let is_winhttp = env::var_os("CARGO_FEATURE_PROXY_WINHTTP").is_some();
        let def_name = if is_winhttp {
            "winhttp.def"
        } else {
            "version.def"
        };
        let def_path = manifest_dir.join(def_name);
        println!("cargo:rustc-cdylib-link-arg=/DEF:{}", def_path.display());
    }
}
