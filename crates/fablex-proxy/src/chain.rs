//! Cross-platform proxy variant metadata, DLL chaining paths, and `.def` export tables.

use std::path::{Path, PathBuf};

/// Embedded `version.def` used to build the `version.dll` proxy.
pub const VERSION_DEF_SOURCE: &str = include_str!("../version.def");

/// Embedded `winhttp.def` used to build the `winhttp.dll` proxy.
pub const WINHTTP_DEF_SOURCE: &str = include_str!("../winhttp.def");

/// Exact 17 exports of Windows `version.dll` in `.def` stub index order (`0..17`).
pub const VERSION_EXPORTS: [&str; 17] = [
    "GetFileVersionInfoA",
    "GetFileVersionInfoByHandle",
    "GetFileVersionInfoExA",
    "GetFileVersionInfoExW",
    "GetFileVersionInfoSizeA",
    "GetFileVersionInfoSizeExA",
    "GetFileVersionInfoSizeExW",
    "GetFileVersionInfoSizeW",
    "GetFileVersionInfoW",
    "VerFindFileA",
    "VerFindFileW",
    "VerInstallFileA",
    "VerInstallFileW",
    "VerLanguageNameA",
    "VerLanguageNameW",
    "VerQueryValueA",
    "VerQueryValueW",
];

/// 70 exports of Windows `winhttp.dll` in `.def` stub index order (`0..70`).
pub const WINHTTP_EXPORTS: [&str; 70] = [
    "WinHttpAddRequestHeaders",
    "WinHttpAddRequestHeadersEx",
    "WinHttpAutoProxySvcMain",
    "WinHttpCheckPlatform",
    "WinHttpCloseHandle",
    "WinHttpConnect",
    "WinHttpConnectionDeletePolicyEntries",
    "WinHttpConnectionDeleteProxyInfo",
    "WinHttpConnectionFreeNameList",
    "WinHttpConnectionFreeProxyInfo",
    "WinHttpConnectionFreeProxyList",
    "WinHttpConnectionGetNameList",
    "WinHttpConnectionGetProxyInfo",
    "WinHttpConnectionGetProxyList",
    "WinHttpConnectionSetPolicyEntries",
    "WinHttpConnectionSetProxyInfo",
    "WinHttpConnectionUpdateIfIndexTable",
    "WinHttpCrackUrl",
    "WinHttpCreateProxyResolver",
    "WinHttpCreateUrl",
    "WinHttpDetectAutoProxyConfigUrl",
    "WinHttpFreeProxyResult",
    "WinHttpFreeProxyResultEx",
    "WinHttpFreeProxySettings",
    "WinHttpFreeProxySettingsEx",
    "WinHttpGetDefaultProxyConfiguration",
    "WinHttpGetIEProxyConfigForCurrentUser",
    "WinHttpGetProxyForUrl",
    "WinHttpGetProxyForUrlEx",
    "WinHttpGetProxyForUrlEx2",
    "WinHttpGetProxyForUrlHvsi",
    "WinHttpGetProxyResult",
    "WinHttpGetProxyResultEx",
    "WinHttpGetProxySettingsEx",
    "WinHttpGetProxySettingsResultEx",
    "WinHttpGetTunnelSocket",
    "WinHttpOpen",
    "WinHttpOpenRequest",
    "WinHttpPacJsWorkerCallback",
    "WinHttpProbeConnectivity",
    "WinHttpQueryAuthSchemes",
    "WinHttpQueryConnectionGroup",
    "WinHttpQueryDataAvailable",
    "WinHttpQueryHeaders",
    "WinHttpQueryHeadersEx",
    "WinHttpQueryOption",
    "WinHttpReadData",
    "WinHttpReadDataEx",
    "WinHttpReceiveResponse",
    "WinHttpRegisterProxyChangeNotification",
    "WinHttpResetAutoProxy",
    "WinHttpSaveProxyCredentials",
    "WinHttpSendRequest",
    "WinHttpSetCredentials",
    "WinHttpSetDefaultProxyConfiguration",
    "WinHttpSetOption",
    "WinHttpSetProxySettingsEx",
    "WinHttpSetStatusCallback",
    "WinHttpSetTimeouts",
    "WinHttpTimeFromSystemTime",
    "WinHttpTimeToSystemTime",
    "WinHttpUnregisterProxyChangeNotification",
    "WinHttpWebSocketClose",
    "WinHttpWebSocketCompleteUpgrade",
    "WinHttpWebSocketQueryCloseStatus",
    "WinHttpWebSocketReceive",
    "WinHttpWebSocketSend",
    "WinHttpWebSocketShutdown",
    "WinHttpWriteData",
    "WinHttpWriteProxySettings",
];

/// Supported Windows system DLL proxy identities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProxyVariant {
    /// Default `version.dll` proxy (`proxy-version` feature).
    Version,
    /// Alternate `winhttp.dll` proxy (`proxy-winhttp` feature).
    WinHttp,
}

impl ProxyVariant {
    /// Returns the compile-time active proxy variant for this build.
    #[must_use]
    pub const fn active() -> Self {
        #[cfg(feature = "proxy-winhttp")]
        {
            Self::WinHttp
        }
        #[cfg(not(feature = "proxy-winhttp"))]
        {
            Self::Version
        }
    }

    /// Returns the short variant identifier (`"version"` or `"winhttp"`).
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Version => "version",
            Self::WinHttp => "winhttp",
        }
    }

    /// Returns the optional adjacent chain DLL name (`version_chain.dll` / `winhttp_chain.dll`).
    #[must_use]
    pub const fn chain_dll_name(self) -> &'static str {
        match self {
            Self::Version => "version_chain.dll",
            Self::WinHttp => "winhttp_chain.dll",
        }
    }

    /// Returns the System32 fallback DLL name (`version.dll` / `winhttp.dll`).
    #[must_use]
    pub const fn system_dll_name(self) -> &'static str {
        match self {
            Self::Version => "version.dll",
            Self::WinHttp => "winhttp.dll",
        }
    }

    /// Returns the ordered exported symbol list matching the stub indices in `.def`.
    #[must_use]
    pub const fn export_names(self) -> &'static [&'static str] {
        match self {
            Self::Version => &VERSION_EXPORTS,
            Self::WinHttp => &WINHTTP_EXPORTS,
        }
    }
}

/// Returns the candidate path for `fablex_core.dll` given an executable or proxy directory.
#[must_use]
pub fn core_dll_path(base_dir: &Path) -> PathBuf {
    base_dir
        .join("FableExtMods")
        .join("_bin")
        .join("fablex_core.dll")
}

/// Returns ordered candidate paths to resolve the real upstream system/chain DLL.
///
/// Adjacent chaining (`<proxy_dir>\<variant>_chain.dll`, e.g. `version_chain.dll`)
/// is checked before `<system_dir>\<variant>.dll` resolved via `GetSystemDirectoryW`.
#[must_use]
pub fn proxy_chain_candidates(
    proxy_dir: Option<&Path>,
    system_dir: &Path,
    variant: ProxyVariant,
) -> Vec<PathBuf> {
    let mut out = Vec::with_capacity(2);
    if let Some(dir) = proxy_dir {
        out.push(dir.join(variant.chain_dll_name()));
    }
    out.push(system_dir.join(variant.system_dll_name()));
    out
}

/// Parses an MSVC `.def` `EXPORTS` block into `(export_name, stub_target)` pairs.
#[must_use]
pub fn parse_def_exports(def_text: &str) -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    let mut in_exports = false;

    for raw in def_text.lines() {
        let uncommented = raw.split(';').next().unwrap_or("").trim();
        if uncommented.is_empty() {
            continue;
        }
        let head = uncommented
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_uppercase();
        if head == "EXPORTS" {
            in_exports = true;
            let rest = uncommented[7..].trim();
            if rest.is_empty() {
                continue;
            }
            if let Some(entry) = parse_export_token(rest) {
                out.push(entry);
            }
            continue;
        }
        if matches!(
            head.as_str(),
            "NAME"
                | "LIBRARY"
                | "DESCRIPTION"
                | "STACKSIZE"
                | "HEAPSIZE"
                | "SECTIONS"
                | "SEGMENTS"
                | "VERSION"
                | "STUB"
                | "IMPORTS"
        ) {
            in_exports = false;
            continue;
        }
        if in_exports {
            if let Some(entry) = parse_export_token(uncommented) {
                out.push(entry);
            }
        }
    }

    out
}

fn parse_export_token(line: &str) -> Option<(String, Option<String>)> {
    let first = line.split_whitespace().next()?;
    if first.is_empty() || first.starts_with('@') {
        return None;
    }
    if let Some((name, target)) = first.split_once('=') {
        Some((name.trim().to_string(), Some(target.trim().to_string())))
    } else {
        Some((first.trim().to_string(), None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn version_def_matches_exact_export_table_order() {
        let parsed = parse_def_exports(VERSION_DEF_SOURCE);
        assert_eq!(parsed.len(), VERSION_EXPORTS.len());
        let mut seen = HashSet::new();
        for (idx, ((name, target), expected)) in
            parsed.iter().zip(VERSION_EXPORTS.iter()).enumerate()
        {
            assert_eq!(name, expected);
            assert!(seen.insert(name.as_str()), "duplicate {name}");
            let expected_stub = format!("fablex_stub_{idx}");
            assert_eq!(target.as_deref(), Some(expected_stub.as_str()));
            let lower = target.as_deref().unwrap_or("").to_ascii_lowercase();
            assert!(!lower.contains("system32") && !lower.contains("c:\\windows"));
        }
    }

    #[test]
    fn winhttp_def_matches_exact_export_table_order() {
        let parsed = parse_def_exports(WINHTTP_DEF_SOURCE);
        assert_eq!(parsed.len(), WINHTTP_EXPORTS.len());
        assert!(parsed.len() >= 53);
        let mut seen = HashSet::new();
        for (idx, ((name, target), expected)) in
            parsed.iter().zip(WINHTTP_EXPORTS.iter()).enumerate()
        {
            assert_eq!(name, expected);
            assert!(seen.insert(name.as_str()), "duplicate {name}");
            let expected_stub = format!("fablex_stub_{idx}");
            assert_eq!(target.as_deref(), Some(expected_stub.as_str()));
            let lower = target.as_deref().unwrap_or("").to_ascii_lowercase();
            assert!(!lower.contains("system32") && !lower.contains("c:\\windows"));
        }
    }

    #[test]
    fn chain_candidates_prioritize_chain_dll_before_system_dir() {
        let proxy_dir = Path::new("/game/bin");
        let sys_dir = Path::new("/windows/system32");
        let v_cands = proxy_chain_candidates(Some(proxy_dir), sys_dir, ProxyVariant::Version);
        assert_eq!(
            v_cands,
            vec![
                PathBuf::from("/game/bin/version_chain.dll"),
                PathBuf::from("/windows/system32/version.dll"),
            ]
        );
        let w_cands = proxy_chain_candidates(Some(proxy_dir), sys_dir, ProxyVariant::WinHttp);
        assert_eq!(
            w_cands,
            vec![
                PathBuf::from("/game/bin/winhttp_chain.dll"),
                PathBuf::from("/windows/system32/winhttp.dll"),
            ]
        );
    }

    #[test]
    fn core_dll_path_uses_fable_ext_mods_bin() {
        let p = core_dll_path(Path::new("/game"));
        assert!(p.ends_with(Path::new("FableExtMods/_bin/fablex_core.dll")));
    }
}
