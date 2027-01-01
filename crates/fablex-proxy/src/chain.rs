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

/// Executables that must never get the runtime even though they may load the proxy
/// (helpers that ship next to game executables and load `version.dll` / `winhttp.dll`
/// from the same folder). Compared case-insensitively against the host EXE file name.
///
/// This is the proxy's coarse first gate. The configurable allowlist that decides
/// whether a candidate host really is the game is `boot.allowed_exes` in `fablex-stage`
/// (Stage 0, `FX-W001`).
pub const DENIED_HOST_EXES: &[&str] = &[
    // Our own watcher: a copy next to the game EXE would otherwise load the proxy,
    // bootstrap the runtime and spawn another watcher.
    "fablex-crashwatch.exe",
    // Crash reporters.
    "crashreportclient.exe",
    "crashpad_handler.exe",
    "unitycrashhandler64.exe",
    "werfault.exe",
    "steamerrorreporter.exe",
    "steamerrorreporter64.exe",
    "redengineerrorreporter.exe",
    // Anti-cheat bootstrappers and launchers.
    "start_protected_game.exe",
    "easyanticheat_setup.exe",
    "easyanticheat_eos_setup.exe",
    "beservice.exe",
    "beservice_x64.exe",
    // Generic Windows hosts that can be pointed at a game folder.
    "rundll32.exe",
    "regsvr32.exe",
    "dllhost.exe",
];

/// Environment variable the proxy sets (before loading `fablex_core.dll`) to say which
/// path triggered the bootstrap: `iat`, `export-stub` or `fallback-thread`.
pub const BOOT_PATH_ENV: &str = "FABLEX_PROXY_BOOT";

/// Test-only switch: when set to `1`, the proxy skips its IAT hooks and boots from the
/// fallback thread, as it would for an EXE whose imports are hidden or packed.
pub const FORCE_FALLBACK_ENV: &str = "FABLEX_PROXY_FORCE_FALLBACK";

/// Test-only file switch with the same effect as [`FORCE_FALLBACK_ENV`], for launches
/// that cannot carry an environment variable (a game started through Steam).
#[must_use]
pub fn force_fallback_marker_path(exe_dir: &Path) -> PathBuf {
    exe_dir
        .join("FableExtMods")
        .join("_selftest")
        .join("force_fallback")
}

/// What the proxy does in a given host process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostVerdict {
    /// Pure pass-through proxy: no IAT hooks, no runtime. Carries the matched entry.
    Passthrough(&'static str),
    /// Possible game host; the stage's allowlist makes the final call.
    Candidate,
}

/// Classifies the host by its EXE path or file name (case-insensitive, `\` or `/`).
#[must_use]
pub fn classify_host_exe(exe_path: &str) -> HostVerdict {
    let name = exe_path
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(exe_path)
        .trim();
    if name.is_empty() {
        return HostVerdict::Passthrough("<unknown host>");
    }
    for denied in DENIED_HOST_EXES {
        if name.eq_ignore_ascii_case(denied) {
            return HostVerdict::Passthrough(denied);
        }
    }
    HostVerdict::Candidate
}

/// How the runtime gets bootstrapped once the loader lock is released.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootstrapPlan {
    /// At least one host IAT slot was patched; the first hooked call boots the runtime.
    IatHooks,
    /// No IAT slot could be patched (imports hidden, packed or resolved at runtime), or the
    /// fallback was forced: a thread started from `DllMain` boots the runtime as soon as
    /// the loader lock is released.
    FallbackThread,
}

/// Chooses the bootstrap path from the number of patched IAT slots.
#[must_use]
pub const fn plan_bootstrap(patched_slots: usize, force_fallback: bool) -> BootstrapPlan {
    if force_fallback || patched_slots == 0 {
        BootstrapPlan::FallbackThread
    } else {
        BootstrapPlan::IatHooks
    }
}

/// Which trigger performed the bootstrap (value of [`BOOT_PATH_ENV`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootPath {
    /// A hooked host IAT import (`GetSystemTimeAsFileTime`, `GetCommandLineW`, ...).
    Iat,
    /// One of the proxy's own forwarded exports.
    ExportStub,
    /// The fallback thread.
    FallbackThread,
}

impl BootPath {
    /// Value written to [`BOOT_PATH_ENV`].
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Iat => "iat",
            Self::ExportStub => "export-stub",
            Self::FallbackThread => "fallback-thread",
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
    fn helper_processes_get_a_passthrough_proxy() {
        for exe in [
            r"C:\Games\Fable\fablex-crashwatch.exe",
            r"C:\Games\Fable\CrashReportClient.exe",
            "D:/steam/steamapps/common/x/START_PROTECTED_GAME.EXE",
            "werfault.exe",
            "",
        ] {
            assert!(
                matches!(classify_host_exe(exe), HostVerdict::Passthrough(_)),
                "{exe} should be passthrough"
            );
        }
        for exe in [
            r"C:\Games\Fable\Fable.exe",
            r"C:\Games\Cyberpunk 2077\bin\x64\Cyberpunk2077.exe",
            "dummy-dx12-host.exe",
        ] {
            assert_eq!(classify_host_exe(exe), HostVerdict::Candidate, "{exe}");
        }
    }

    #[test]
    fn hidden_iat_falls_back_to_the_bootstrap_thread() {
        assert_eq!(plan_bootstrap(0, false), BootstrapPlan::FallbackThread);
        assert_eq!(plan_bootstrap(3, false), BootstrapPlan::IatHooks);
        assert_eq!(plan_bootstrap(3, true), BootstrapPlan::FallbackThread);
        assert_eq!(BootPath::FallbackThread.id(), "fallback-thread");
    }

    #[test]
    fn force_fallback_marker_lives_in_selftest_folder() {
        let p = force_fallback_marker_path(Path::new("/game"));
        assert!(p.ends_with(Path::new("FableExtMods/_selftest/force_fallback")));
    }

    #[test]
    fn core_dll_path_uses_fable_ext_mods_bin() {
        let p = core_dll_path(Path::new("/game"));
        assert!(p.ends_with(Path::new("FableExtMods/_bin/fablex_core.dll")));
    }
}
