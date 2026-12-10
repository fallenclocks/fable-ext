//! Compiles the MSVC C SEH attribution shim on Windows targets.

fn main() {
    println!("cargo:rerun-if-changed=src/seh_guard.c");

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
