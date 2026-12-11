//! Links the `.def` for the selected proxy variant (MSVC Windows targets only).

use sledgehammer_proxy::ProxyVariant;

fn main() {
    let winhttp = std::env::var_os("CARGO_FEATURE_PROXY_WINHTTP").is_some();
    let version = std::env::var_os("CARGO_FEATURE_PROXY_VERSION").is_some();
    let variant = match (version, winhttp) {
        (_, false) => ProxyVariant::Version,
        (false, true) => ProxyVariant::WinHttp,
        // lib.rs reports the conflict with a clear compile_error!.
        (true, true) => return,
    };
    sledgehammer_proxy::build_support::link_def(variant);
}
