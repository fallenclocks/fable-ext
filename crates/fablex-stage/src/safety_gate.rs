//! Arming gate: refuse to arm on Microsoft Store / GDK builds, when an anti-cheat
//! module is present, while an online session is active, or when the kill switch is set.
//!
//! The gate is pure: [`evaluate`] turns a [`SafetyInputs`] snapshot into a
//! [`SafetyVerdict`]. [`probe`] gathers the snapshot from the running process (Windows)
//! or from the file system only (other targets, used by tests and the CLI).
//!
//! Boot calls it twice: once in Stage 0 (before any hook is installed) and again in
//! Stage 1 (first `Present`), because anti-cheat modules and online sessions can appear
//! after the proxy bootstrap. Later online-state changes are fed through
//! [`evaluate`] again; a stricter verdict means "disarm now".
//!
//! Recon is always passive: in [`SafetyMode::PassiveRecon`] the runtime may read and
//! log (recon report, signatures dry-run) but must not install hooks, patch memory,
//! load mods or write game files.

use std::fmt;
use std::path::{Path, PathBuf};

use fablex_scene::safety_config::{read_config_text, SafetySwitches};
use forzatech_bridge::game_folder::without_redirects;
use serde::{Deserialize, Serialize};

/// Error code: kill switch engaged.
pub const FX_E501_KILL_SWITCH: &str = "FX-E501";
/// Error code: Microsoft Store / GDK packaged build.
pub const FX_E502_STORE_BUILD: &str = "FX-E502";
/// Error code: anti-cheat module loaded in the process.
pub const FX_E503_ANTI_CHEAT: &str = "FX-E503";
/// Error code: online session detected.
pub const FX_E504_ONLINE_SESSION: &str = "FX-E504";
/// Warning code: anti-cheat files ship with the game but no module is loaded.
pub const FX_W503_ANTI_CHEAT_FILES: &str = "FX-W503";

/// Kill-switch file name inside `FableExtMods/_config/`.
pub const KILL_SWITCH_FILE: &str = "DISABLE_FABLEX";
/// The same with the ending Windows adds to new text files, and hides.
pub const KILL_SWITCH_TXT_FILE: &str = "DISABLE_FABLEX.txt";
/// Kill-switch environment variable (`1` disables).
pub const KILL_SWITCH_ENV: &str = "FABLEX_DISABLE";

/// Anti-cheat user-mode modules (lowercase file names). Any of these loaded in the game
/// process disables fable-ext completely.
pub const ANTI_CHEAT_MODULES: &[&str] = &[
    "easyanticheat.dll",
    "easyanticheat_x64.dll",
    "easyanticheat_eos.dll",
    "beclient.dll",
    "beclient_x64.dll",
    "x3.xem",
    "npggnt64.des",
    "eaanticheat.gameservice.dll",
];

/// Anti-cheat files or folders that can sit next to the game EXE (lowercase).
pub const ANTI_CHEAT_FILES: &[&str] = &[
    "easyanticheat",
    "battleye",
    "start_protected_game.exe",
    "eaanticheat.installer.exe",
];

/// Files next to the EXE that mark a Microsoft Store / GDK (MSIXVC) package (lowercase).
pub const STORE_MARKER_FILES: &[&str] = &[
    "microsoftgame.config",
    "appxmanifest.xml",
    "gamelaunchhelper.exe",
];

/// Install-path fragments used by Store / Xbox app installs (lowercase, `\` separators).
pub const STORE_PATH_FRAGMENTS: &[&str] = &["\\windowsapps\\", "\\xboxgames\\"];

/// Where the kill switch came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum KillSwitchSource {
    /// `[safety] kill_switch = true` in `_config/fablex.toml`.
    Config,
    /// `_config/DISABLE_FABLEX` exists.
    File,
    /// `FABLEX_DISABLE=1` in the environment.
    Env,
}

/// Online-session signal. Nothing in the engine reports it yet; the bridge sets it once
/// the address library exposes a session/network flag.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum OnlineState {
    /// No signal available.
    #[default]
    Unknown,
    /// Known to be offline / single player.
    Offline,
    /// An online session is active.
    Online,
}

/// `[safety]` section of `_config/fablex.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SafetyConfig {
    /// Disable fable-ext entirely for this launch.
    pub kill_switch: bool,
    /// Unsupported: arm on a Microsoft Store / GDK build anyway (testing only).
    pub allow_store_build: bool,
}

impl SafetyConfig {
    /// Reads `[safety]` from a `fablex.toml` string, each switch on its own: an explicit
    /// `kill_switch = true` holds even when another setting or line in the file is broken.
    #[must_use]
    pub fn from_toml_str(text: &str) -> Self {
        let switches = SafetySwitches::from_toml_str(text);
        Self {
            kill_switch: switches.kill_switch,
            allow_store_build: switches.allow_store_build,
        }
    }
}

/// Snapshot of everything the gate looks at.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SafetyInputs {
    /// Full path of the host EXE.
    pub exe_path: PathBuf,
    /// `GetCurrentPackageFullName` succeeded (packaged / MSIXVC process).
    pub is_packaged_process: bool,
    /// Store marker files found next to the EXE.
    pub store_marker_files: Vec<String>,
    /// Lowercase base names of modules loaded in the process.
    pub loaded_modules: Vec<String>,
    /// The module list couldn't be read, so `loaded_modules` says nothing about anti-cheat.
    #[serde(default)]
    pub modules_unreadable: bool,
    /// Anti-cheat files or folders found next to the EXE.
    pub anti_cheat_files: Vec<String>,
    /// Kill switch, if engaged.
    pub kill_switch: Option<KillSwitchSource>,
    /// Online-session signal.
    pub online: OnlineState,
    /// `[fablex] recon = true`.
    pub recon_enabled: bool,
    /// `[safety]` config.
    pub config: SafetyConfig,
}

/// What the runtime may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SafetyMode {
    /// Full runtime: hooks, mods, overlay.
    Armed,
    /// Read-only recon and logging; no hooks, patches, mods or game-file writes.
    PassiveRecon,
    /// Do nothing beyond writing the refusal to the log.
    Disabled,
}

impl SafetyMode {
    /// Hooks, memory patches and mod loading are allowed.
    #[must_use]
    pub const fn allows_hooks(self) -> bool {
        matches!(self, Self::Armed)
    }

    /// Passive recon (reading and logging only) is allowed.
    #[must_use]
    pub const fn allows_recon(self) -> bool {
        matches!(self, Self::Armed | Self::PassiveRecon)
    }
}

/// One reason the gate restricted (or warned about) arming.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SafetyReason {
    /// `FX-E50x` / `FX-W50x`.
    pub code: String,
    /// Mode this reason forces (`Armed` for warnings).
    pub forces: SafetyMode,
    /// One-line summary for players.
    pub what: String,
    /// What was detected.
    pub why: String,
    /// What the player can do.
    pub fix: String,
}

/// Gate result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SafetyVerdict {
    /// Most restrictive mode among all reasons.
    pub mode: SafetyMode,
    /// Every reason found, blocking ones first.
    pub reasons: Vec<SafetyReason>,
}

impl SafetyVerdict {
    /// `true` when nothing restricts arming (warnings allowed).
    #[must_use]
    pub fn is_armed(&self) -> bool {
        self.mode == SafetyMode::Armed
    }

    /// `true` when `self` is stricter than `previous` (the runtime must disarm).
    #[must_use]
    pub fn requires_disarm_from(&self, previous: &Self) -> bool {
        self.mode > previous.mode
    }

    /// Player-facing message (multi-line) for the log, overlay toast or message box.
    #[must_use]
    pub fn user_message(&self) -> String {
        self.to_string()
    }
}

impl fmt::Display for SafetyVerdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let headline = match self.mode {
            SafetyMode::Armed => "fable-ext is active.",
            SafetyMode::PassiveRecon => {
                "fable-ext did not arm: running in passive recon mode only (no mods loaded)."
            }
            SafetyMode::Disabled => "fable-ext did not arm and is disabled for this launch.",
        };
        writeln!(f, "{headline}")?;
        for r in &self.reasons {
            writeln!(f, "[{}] {}", r.code, r.what)?;
            writeln!(f, "    Detected: {}", r.why)?;
            writeln!(f, "    What to do: {}", r.fix)?;
        }
        Ok(())
    }
}

fn refused_mode(recon_enabled: bool) -> SafetyMode {
    if recon_enabled {
        SafetyMode::PassiveRecon
    } else {
        SafetyMode::Disabled
    }
}

/// `FX-E501`: the kill switch is on.
#[must_use]
pub fn kill_switch_reason(src: &KillSwitchSource) -> SafetyReason {
    let how = match src {
        KillSwitchSource::Config => {
            "`[safety] kill_switch = true` in FableExtMods/_config/fablex.toml"
        }
        KillSwitchSource::File => "FableExtMods/_config/DISABLE_FABLEX exists",
        KillSwitchSource::Env => "environment variable FABLEX_DISABLE=1",
    };
    SafetyReason {
        code: FX_E501_KILL_SWITCH.into(),
        forces: SafetyMode::Disabled,
        what: "Kill switch is on.".into(),
        why: how.into(),
        fix: "Remove the kill switch to enable fable-ext again.".into(),
    }
}

/// `FX-E503`: an anti-cheat module is loaded (`loaded` lists them).
#[must_use]
pub fn anti_cheat_reason(loaded: &str) -> SafetyReason {
    SafetyReason {
        code: FX_E503_ANTI_CHEAT.into(),
        forces: SafetyMode::Disabled,
        what: "An anti-cheat module is loaded; fable-ext never runs alongside anti-cheat.".into(),
        why: format!("loaded: {loaded}"),
        fix: "Launch the game in its offline / single-player mode without anti-cheat. \
              fable-ext is single-player only."
            .into(),
    }
}

/// `FX-E503`: the loaded modules couldn't be listed, so anti-cheat can't be ruled out.
#[must_use]
pub fn modules_unreadable_reason() -> SafetyReason {
    SafetyReason {
        code: FX_E503_ANTI_CHEAT.into(),
        forces: SafetyMode::Disabled,
        what: "fable-ext could not check whether anti-cheat is running.".into(),
        why: "Windows did not list the DLLs loaded in the game".into(),
        fix: "Restart the game. If it happens again, report it with the log.".into(),
    }
}

/// `FX-W503`: anti-cheat files ship with the game but no module is loaded.
#[must_use]
pub fn anti_cheat_files_reason(files: &str) -> SafetyReason {
    SafetyReason {
        code: FX_W503_ANTI_CHEAT_FILES.into(),
        forces: SafetyMode::Armed,
        what: "Anti-cheat files ship with this game, but no anti-cheat module is loaded.".into(),
        why: format!("found next to the game EXE: {files}"),
        fix: "Nothing to do. fable-ext checks again on the first frame and disarms if \
              anti-cheat starts."
            .into(),
    }
}

/// `FX-E502`: a Microsoft Store / GDK build (`hits` says what matched).
#[must_use]
pub fn store_build_reason(hits: &str, forces: SafetyMode) -> SafetyReason {
    SafetyReason {
        code: FX_E502_STORE_BUILD.into(),
        forces,
        what: "This looks like the Microsoft Store / Game Pass (GDK) build, which fable-ext \
               does not support."
            .into(),
        why: hits.into(),
        fix: "Use the Steam build of the game.".into(),
    }
}

/// `FX-E504`: an online session (`why` says how it was detected).
#[must_use]
pub fn online_reason(why: &str, forces: SafetyMode) -> SafetyReason {
    SafetyReason {
        code: FX_E504_ONLINE_SESSION.into(),
        forces,
        what: "An online session is active; fable-ext is single-player only.".into(),
        why: why.into(),
        fix: "Play offline. fable-ext stays disarmed until the game restarts offline.".into(),
    }
}

/// Pure gate decision.
#[must_use]
pub fn evaluate(inputs: &SafetyInputs) -> SafetyVerdict {
    let mut reasons = Vec::new();

    if let Some(src) = &inputs.kill_switch {
        reasons.push(kill_switch_reason(src));
    }

    let ac_loaded: Vec<&str> = inputs
        .loaded_modules
        .iter()
        .filter_map(|m| {
            ANTI_CHEAT_MODULES
                .iter()
                .find(|ac| m.eq_ignore_ascii_case(ac))
                .copied()
        })
        .collect();
    if !ac_loaded.is_empty() {
        reasons.push(anti_cheat_reason(&ac_loaded.join(", ")));
    } else if inputs.modules_unreadable {
        reasons.push(modules_unreadable_reason());
    } else if !inputs.anti_cheat_files.is_empty() {
        reasons.push(anti_cheat_files_reason(&inputs.anti_cheat_files.join(", ")));
    }

    let path_lower = inputs
        .exe_path
        .to_string_lossy()
        .to_ascii_lowercase()
        .replace('/', "\\");
    let mut store_hits: Vec<String> = Vec::new();
    if inputs.is_packaged_process {
        store_hits.push("process runs inside an app package".into());
    }
    for frag in STORE_PATH_FRAGMENTS {
        if path_lower.contains(frag) {
            store_hits.push(format!(
                "install path contains '{}'",
                frag.trim_matches('\\')
            ));
        }
    }
    for m in &inputs.store_marker_files {
        store_hits.push(format!("{m} next to the game EXE"));
    }
    if !store_hits.is_empty() && !inputs.config.allow_store_build {
        reasons.push(store_build_reason(
            &store_hits.join("; "),
            refused_mode(inputs.recon_enabled),
        ));
    }

    if inputs.online == OnlineState::Online {
        reasons.push(online_reason(
            "the game reports an online session",
            refused_mode(inputs.recon_enabled),
        ));
    }

    reasons.sort_by_key(|r| std::cmp::Reverse(r.forces));
    let mode = reasons
        .iter()
        .map(|r| r.forces)
        .max()
        .unwrap_or(SafetyMode::Armed);
    SafetyVerdict { mode, reasons }
}

/// Checks the kill switch sources and the `[safety]` config under `mods_dir`.
#[must_use]
pub fn read_kill_switch(mods_dir: &Path, config: &SafetyConfig) -> Option<KillSwitchSource> {
    if std::env::var(KILL_SWITCH_ENV).as_deref() == Ok("1") {
        return Some(KillSwitchSource::Env);
    }
    let config_dir = mods_dir.join("_config");
    if [KILL_SWITCH_FILE, KILL_SWITCH_TXT_FILE]
        .iter()
        .any(|name| config_dir.join(name).exists())
    {
        return Some(KillSwitchSource::File);
    }
    config.kill_switch.then_some(KillSwitchSource::Config)
}

fn files_present(dir: &Path, names: &[&str]) -> Vec<String> {
    // Recon mode must not count this as a call by the game.
    let Ok(entries) = without_redirects(|| std::fs::read_dir(dir)) else {
        return Vec::new();
    };
    let mut found: Vec<String> = entries
        .filter_map(Result::ok)
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| names.iter().any(|m| n.eq_ignore_ascii_case(m)))
        .collect();
    found.sort();
    found
}

/// Gathers [`SafetyInputs`] for the current process.
///
/// `exe_path` is the host EXE; `mods_dir` is `FableExtMods`. `online` comes from the
/// bridge (use [`OnlineState::Unknown`] at Stage 0).
#[must_use]
pub fn probe(exe_path: &Path, mods_dir: &Path, online: OnlineState) -> SafetyInputs {
    let fablex_toml = read_config_text(mods_dir);
    let config = SafetyConfig::from_toml_str(&fablex_toml);
    let recon_enabled = toml::from_str::<toml::Value>(&fablex_toml)
        .ok()
        .and_then(|v| v.get("fablex")?.get("recon")?.as_bool())
        .unwrap_or(false);
    let exe_dir = exe_path.parent().unwrap_or(Path::new("."));
    let modules = platform::loaded_module_names();

    SafetyInputs {
        exe_path: exe_path.to_path_buf(),
        is_packaged_process: platform::is_packaged_process(),
        store_marker_files: files_present(exe_dir, STORE_MARKER_FILES),
        modules_unreadable: modules.is_none(),
        loaded_modules: modules.unwrap_or_default(),
        anti_cheat_files: files_present(exe_dir, ANTI_CHEAT_FILES),
        kill_switch: read_kill_switch(mods_dir, &config),
        online,
        recon_enabled,
        config,
    }
}

/// One-call entry point for the boot path: probes this process and evaluates.
#[must_use]
pub fn evaluate_current_process(mods_dir: &Path, online: OnlineState) -> SafetyVerdict {
    let exe = std::env::current_exe().unwrap_or_default();
    evaluate(&probe(&exe, mods_dir, online))
}

#[cfg(windows)]
mod platform {
    #![allow(unsafe_code)]

    use windows::Win32::Foundation::{HANDLE, HMODULE, MAX_PATH};
    use windows::Win32::System::ProcessStatus::{EnumProcessModules, GetModuleBaseNameW};
    use windows::Win32::System::Threading::GetCurrentProcess;

    /// `true` when the process has package identity (Store / MSIXVC / GDK).
    pub(super) fn is_packaged_process() -> bool {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentPackageFullName(len: *mut u32, name: *mut u16) -> i32;
        }
        const APPMODEL_ERROR_NO_PACKAGE: i32 = 15700;
        let mut len = 0u32;
        // SAFETY: Querying the required length with a null buffer is documented usage.
        let rc = unsafe { GetCurrentPackageFullName(&mut len, core::ptr::null_mut()) };
        rc != APPMODEL_ERROR_NO_PACKAGE
    }

    /// Windows documents that listing modules can fail while one loads or unloads.
    const LIST_ATTEMPTS: usize = 8;

    /// Lowercase base names of all modules loaded in this process, or `None` when Windows
    /// doesn't give the whole list.
    pub(super) fn loaded_module_names() -> Option<Vec<String>> {
        // SAFETY: Pseudo-handle for the current process.
        module_names(unsafe { GetCurrentProcess() })
    }

    pub(super) fn module_names(proc: HANDLE) -> Option<Vec<String>> {
        let mods = module_handles(proc)?;
        let mut out = Vec::with_capacity(mods.len());
        let mut buf = [0u16; MAX_PATH as usize];
        for m in mods {
            // SAFETY: `m` came from EnumProcessModules; `buf` is writable.
            let n = unsafe { GetModuleBaseNameW(proc, Some(m), &mut buf) } as usize;
            if n > 0 {
                out.push(String::from_utf16_lossy(&buf[..n]).to_ascii_lowercase());
            }
        }
        // The EXE itself is always a module, so no name at all is a failure too.
        (!out.is_empty()).then_some(out)
    }

    fn module_handles(proc: HANDLE) -> Option<Vec<HMODULE>> {
        let mut mods = vec![HMODULE::default(); 1024];
        for _ in 0..LIST_ATTEMPTS {
            let mut needed = 0u32;
            // SAFETY: `mods` is writable for its byte size.
            let listed = unsafe {
                EnumProcessModules(
                    proc,
                    mods.as_mut_ptr(),
                    (mods.len() * core::mem::size_of::<HMODULE>()) as u32,
                    &mut needed,
                )
            };
            if listed.is_err() {
                continue;
            }
            let total = needed as usize / core::mem::size_of::<HMODULE>();
            if total <= mods.len() {
                mods.truncate(total);
                return Some(mods);
            }
            mods.resize(total + 64, HMODULE::default());
        }
        None
    }
}

#[cfg(not(windows))]
mod platform {
    pub(super) fn is_packaged_process() -> bool {
        false
    }
    pub(super) fn loaded_module_names() -> Option<Vec<String>> {
        Some(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steam_inputs() -> SafetyInputs {
        SafetyInputs {
            exe_path: PathBuf::from(
                r"C:\Program Files (x86)\Steam\steamapps\common\Fable\Fable.exe",
            ),
            loaded_modules: vec!["kernel32.dll".into(), "d3d12.dll".into()],
            ..SafetyInputs::default()
        }
    }

    #[test]
    fn clean_steam_install_arms() {
        let v = evaluate(&steam_inputs());
        assert_eq!(v.mode, SafetyMode::Armed);
        assert!(v.reasons.is_empty());
        assert!(v.mode.allows_hooks());
    }

    #[test]
    fn store_build_refuses_and_recon_stays_passive() {
        let mut i = steam_inputs();
        i.exe_path = PathBuf::from(r"C:\XboxGames\Fable\Content\Fable.exe");
        i.store_marker_files = vec!["MicrosoftGame.Config".into()];
        let v = evaluate(&i);
        assert_eq!(v.mode, SafetyMode::Disabled);
        assert_eq!(v.reasons[0].code, FX_E502_STORE_BUILD);
        assert!(v.user_message().contains("Steam build"));

        i.recon_enabled = true;
        let v = evaluate(&i);
        assert_eq!(v.mode, SafetyMode::PassiveRecon);
        assert!(!v.mode.allows_hooks());
        assert!(v.mode.allows_recon());

        i.config.allow_store_build = true;
        assert!(evaluate(&i).is_armed());

        let mut p = steam_inputs();
        p.is_packaged_process = true;
        assert_eq!(evaluate(&p).reasons[0].code, FX_E502_STORE_BUILD);
        let mut w = steam_inputs();
        w.exe_path = PathBuf::from("C:/Program Files/WindowsApps/Game_1.0_x64/Fable.exe");
        assert_eq!(evaluate(&w).reasons[0].code, FX_E502_STORE_BUILD);
    }

    #[test]
    fn loaded_anti_cheat_disables_even_with_recon() {
        let mut i = steam_inputs();
        i.recon_enabled = true;
        i.loaded_modules.push("EasyAntiCheat_EOS.dll".into());
        let v = evaluate(&i);
        assert_eq!(v.mode, SafetyMode::Disabled);
        assert!(!v.mode.allows_recon());
        assert_eq!(v.reasons[0].code, FX_E503_ANTI_CHEAT);
    }

    #[test]
    fn an_unreadable_module_list_disables_even_with_recon() {
        let armed = evaluate(&steam_inputs());
        let i = SafetyInputs {
            loaded_modules: Vec::new(),
            modules_unreadable: true,
            recon_enabled: true,
            ..steam_inputs()
        };
        let v = evaluate(&i);
        assert_eq!(v.mode, SafetyMode::Disabled);
        assert_eq!(v.reasons, [modules_unreadable_reason()]);
        assert!(v.requires_disarm_from(&armed));
    }

    #[cfg(windows)]
    #[test]
    fn a_module_list_windows_refuses_to_give_is_reported_as_unreadable() {
        // No process has a null handle, so Windows refuses the call.
        assert_eq!(platform::module_names(Default::default()), None);
        let modules = platform::loaded_module_names().unwrap();
        assert!(modules.iter().any(|m| m == "kernel32.dll"), "{modules:?}");
    }

    #[test]
    fn anti_cheat_files_without_module_only_warn() {
        let mut i = steam_inputs();
        i.anti_cheat_files = vec!["EasyAntiCheat".into()];
        let v = evaluate(&i);
        assert_eq!(v.mode, SafetyMode::Armed);
        assert_eq!(v.reasons[0].code, FX_W503_ANTI_CHEAT_FILES);
    }

    #[test]
    fn going_online_requires_disarm() {
        let armed = evaluate(&steam_inputs());
        let mut i = steam_inputs();
        i.online = OnlineState::Online;
        let online = evaluate(&i);
        assert_eq!(online.mode, SafetyMode::Disabled);
        assert!(online.requires_disarm_from(&armed));
        assert!(!armed.requires_disarm_from(&online));
        i.online = OnlineState::Offline;
        assert!(evaluate(&i).is_armed());
    }

    #[test]
    fn kill_switch_wins_and_reasons_are_ordered_strictest_first() {
        let mut i = steam_inputs();
        i.recon_enabled = true;
        i.online = OnlineState::Online;
        i.kill_switch = Some(KillSwitchSource::File);
        let v = evaluate(&i);
        assert_eq!(v.mode, SafetyMode::Disabled);
        assert_eq!(v.reasons[0].code, FX_E501_KILL_SWITCH);
        assert_eq!(v.reasons[1].code, FX_E504_ONLINE_SESSION);
    }

    #[test]
    fn probe_reads_config_kill_switch_file_and_markers_from_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path().join("game");
        let mods = game.join("FableExtMods");
        std::fs::create_dir_all(mods.join("_config")).unwrap();
        std::fs::create_dir_all(game.join("EasyAntiCheat")).unwrap();
        std::fs::write(game.join("MicrosoftGame.Config"), "<Game/>").unwrap();
        std::fs::write(
            mods.join("_config/fablex.toml"),
            "[fablex]\nrecon = true\n[safety]\nkill_switch = false\nallow_store_build = false\n",
        )
        .unwrap();
        let exe = game.join("Fable.exe");

        let i = probe(&exe, &mods, OnlineState::Unknown);
        assert!(i.recon_enabled);
        assert_eq!(
            i.store_marker_files,
            vec!["MicrosoftGame.Config".to_string()]
        );
        assert_eq!(i.anti_cheat_files, vec!["EasyAntiCheat".to_string()]);
        assert_eq!(evaluate(&i).mode, SafetyMode::PassiveRecon);

        std::fs::write(mods.join("_config").join(KILL_SWITCH_FILE), "").unwrap();
        let i = probe(&exe, &mods, OnlineState::Unknown);
        assert_eq!(i.kill_switch, Some(KillSwitchSource::File));
        assert_eq!(evaluate(&i).mode, SafetyMode::Disabled);
    }

    #[test]
    fn bad_config_falls_back_to_defaults() {
        assert_eq!(
            SafetyConfig::from_toml_str("not = [valid"),
            SafetyConfig::default()
        );
        assert!(SafetyConfig::from_toml_str("[safety]\nkill_switch = true\n").kill_switch);
    }
}
