//! Windows x64 `version.dll` / `winhttp.dll` proxy with deferred post-loader-lock IAT bootstrap.

#[cfg(all(windows, feature = "proxy-version", feature = "proxy-winhttp"))]
compile_error!(
    "fablex-proxy features `proxy-version` and `proxy-winhttp` are mutually exclusive; pass `--no-default-features --features proxy-winhttp`"
);

#[cfg(all(
    windows,
    not(any(feature = "proxy-version", feature = "proxy-winhttp"))
))]
compile_error!("fablex-proxy requires either `proxy-version` or `proxy-winhttp` on Windows");

pub mod breadcrumb;
pub mod chain;

#[cfg(all(windows, target_arch = "x86_64"))]
mod iat;
#[cfg(all(windows, target_arch = "x86_64"))]
mod stubs;

/// Crate name constant used by workspace topology tests.
pub const CRATE_NAME: &str = "fablex-proxy";
