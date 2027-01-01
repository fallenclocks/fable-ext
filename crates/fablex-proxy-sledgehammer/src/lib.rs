//! FableExt's proxy DLL built on Sledgehammer's shared proxy (`sledgehammer-proxy`).
//!
//! It keeps today's install layout ([`ProxyConfig::FABLEX`]): it stands in for
//! `version.dll` (default) or `winhttp.dll` (`--no-default-features --features
//! proxy-winhttp`), loads `FableExtMods\_bin\fablex_core.dll` once the loader lock is
//! released and calls its `fablex_bootstrap` export, with the same `FABLEX_PROXY_BOOT`,
//! `FABLEX_PROXY_FORCE_FALLBACK` and `_selftest/force_fallback` switches. Mod managers,
//! installers and docs see no difference.
//!
//! Sledgehammer's extra DLL list (`sledgehammer-companions.txt`,
//! `SLEDGEHAMMER_COMPANION_CORES`) is switched off here: those DLLs would load without
//! passing FableExt's safety gate or mod checks.
//!
//! This is the proxy that ships. `fablex-proxy`, FableExt's own, is still built and tested
//! in CI and goes into the self-test bundle for comparison runs. Which proxy is installed is independent of `[core] runtime`: both load the same core
//! DLL, and the core decides which runtime it boots on.

use sledgehammer_proxy::{ProxyConfig, ProxyVariant};

#[cfg(all(feature = "proxy-version", feature = "proxy-winhttp"))]
compile_error!(
    "fablex-proxy-sledgehammer: pick one of `proxy-version`, `proxy-winhttp` (use --no-default-features)"
);

const VARIANT: ProxyVariant = if cfg!(feature = "proxy-winhttp") {
    ProxyVariant::WinHttp
} else {
    ProxyVariant::Version
};

/// This DLL's configuration: fable-ext's layout with the selected variant.
pub const CONFIG: ProxyConfig = ProxyConfig {
    extra_denied_host_exes: HELPER_EXES,
    ..ProxyConfig::FABLEX.with_variant(VARIANT)
};

/// Programs that only get forwarded exports, besides the ones Sledgehammer knows. In these
/// `fablex_core.dll` is never loaded and `proxy_boot.txt` stays the game's. The names have to
/// match as a whole here; the core also refuses a crash reporter with a name that is not listed
/// (`is_helper_exe` in `fablex-stage`).
const HELPER_EXES: &[&str] = &[
    "fablex-crashwatch.exe",
    // Cyberpunk 2077 starts it about a second after the game.
    "redengineerrorreporter.exe",
    "bssndrpt64.exe",
    "crashreport.exe",
    "crashreporter.exe",
    "crashhandler.exe",
    "crashhandler64.exe",
    "crashsender.exe",
    "errorreporter.exe",
    "bugreporter.exe",
];

sledgehammer_proxy::proxy_dll!(CONFIG);

/// Crate name constant used by workspace topology tests.
pub const CRATE_NAME: &str = "fablex-proxy-sledgehammer";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_keeps_fablex_layout() {
        assert_eq!(CONFIG.validate(), Ok(()));
        assert_eq!(CONFIG.core_dll, "FableExtMods/_bin/fablex_core.dll");
        assert_eq!(CONFIG.bootstrap_symbol, "fablex_bootstrap");
        assert_eq!(CONFIG.boot_path_env, "FABLEX_PROXY_BOOT");
        assert_eq!(CONFIG.force_fallback_env, "FABLEX_PROXY_FORCE_FALLBACK");
        assert_eq!(CONFIG.variant, VARIANT);
    }

    #[test]
    fn helpers_get_no_runtime_and_games_do() {
        use sledgehammer_proxy::chain::{classify_host_exe, HostVerdict};
        let verdict = |exe| classify_host_exe(exe, CONFIG.extra_denied_host_exes);
        for exe in ProxyConfig::FABLEX
            .extra_denied_host_exes
            .iter()
            .chain(HELPER_EXES)
            .chain(&[r"C:\Games\Cyberpunk 2077\bin\x64\REDEngineErrorReporter.exe"])
        {
            assert!(matches!(verdict(exe), HostVerdict::Passthrough(_)), "{exe}");
        }
        for exe in [r"C:\Games\Fable\Fable.exe", "Cyberpunk2077.exe", "RDR2.exe"] {
            assert_eq!(verdict(exe), HostVerdict::Candidate, "{exe}");
        }
    }

    #[test]
    fn shipped_proxy_ignores_the_extra_dll_list() {
        const { assert!(!CONFIG.companion_cores) };
    }
}
