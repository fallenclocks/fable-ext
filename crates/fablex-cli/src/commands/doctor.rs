//! `fablex doctor`: explains, in plain words, why a player's FableExt install is not working.
//!
//! Everything here only reads files. It never changes the install, never runs the game and
//! never sends anything anywhere, so it is safe to run from the Vortex extension or the MO2
//! plugin as well as by hand. Each check produces one [`DoctorCheck`] with what was found and
//! what to do; `--json` prints the whole [`DoctorReport`] for the mod-manager integrations.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::cli::{DoctorArgs, ModManager};
use crate::codes;

/// Version of the `--json` envelope.
pub const DOCTOR_SCHEMA_VERSION: u32 = 1;

/// Proxy DLL names FableExt can be installed as.
const PROXY_NAMES: [&str; 2] = ["version.dll", "winhttp.dll"];

/// Strings only FableExt's proxy contains (it sets this variable and loads this DLL).
const PROXY_MARKERS: [&str; 2] = ["FABLEX_PROXY_BOOT", "fablex_core.dll"];

/// Executables in the game folder that are never the game itself.
const HELPER_EXES: &[&str] = &[
    "crashreportclient.exe",
    "unitycrashhandler64.exe",
    "steamerrorreporter.exe",
    "steamerrorreporter64.exe",
    "fablex-crashwatch.exe",
    "fablex.exe",
    "easyanticheat_eos_setup.exe",
    "start_protected_game.exe",
    "beservice.exe",
    "bssndrpt64.exe",
    "unins000.exe",
    "vc_redist.x64.exe",
    "dxsetup.exe",
];

/// Other DLL wrappers and loaders players often have next to a game.
const OTHER_WRAPPERS: &[&str] = &[
    "dxgi.dll",
    "d3d12.dll",
    "d3d11.dll",
    "dinput8.dll",
    "winmm.dll",
    "dsound.dll",
    "xinput1_3.dll",
    "xinput1_4.dll",
    "reshade.ini",
];

/// Folders in `FableExtMods/` that belong to FableExt itself, not to a mod.
fn is_reserved_mods_entry(name: &str) -> bool {
    name.starts_with('_') || name.starts_with('.') || name.eq_ignore_ascii_case("licenses")
}

/// Outcome of one check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Works.
    Ok,
    /// Worth knowing; nothing is wrong.
    Info,
    /// Probably works, but something may go wrong or some mods are off.
    Warn,
    /// FableExt (or a mod) will not work until this is fixed.
    Fail,
}

impl Status {
    fn tag(self) -> &'static str {
        match self {
            Self::Ok => "[ OK ]",
            Self::Info => "[INFO]",
            Self::Warn => "[WARN]",
            Self::Fail => "[FAIL]",
        }
    }
}

/// One check and its result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorCheck {
    /// Stable id (`proxy`, `core_files`, `id_table`, ...), for tools.
    pub id: String,
    /// Result.
    pub status: Status,
    /// One-line plain-language result.
    pub title: String,
    /// What was found.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<String>,
    /// What to do, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fix: Vec<String>,
    /// `FX-*` codes this check relates to (see `fablex explain`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub codes: Vec<String>,
}

impl DoctorCheck {
    fn new(id: &str, status: Status, title: impl Into<String>) -> Self {
        Self {
            id: id.to_owned(),
            status,
            title: title.into(),
            details: Vec::new(),
            fix: Vec::new(),
            codes: Vec::new(),
        }
    }

    fn detail(mut self, line: impl Into<String>) -> Self {
        self.details.push(line.into());
        self
    }

    fn fix(mut self, line: impl Into<String>) -> Self {
        self.fix.push(line.into());
        self
    }

    fn code(mut self, code: &str) -> Self {
        if !self.codes.iter().any(|c| c == code) {
            self.codes.push(code.to_owned());
        }
        self
    }
}

/// Counts per status.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DoctorSummary {
    /// Checks that failed.
    pub fail: usize,
    /// Warnings.
    pub warn: usize,
    /// Informational checks.
    pub info: usize,
    /// Checks that passed.
    pub ok: usize,
}

/// The whole report (`fablex doctor --json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorReport {
    /// Envelope version ([`DOCTOR_SCHEMA_VERSION`]).
    pub schema_version: u32,
    /// `true` when no check failed.
    pub ok: bool,
    /// The game folder that was checked, if one was found.
    pub game_dir: Option<String>,
    /// The `FableExtMods` folder that was checked.
    pub mods_dir: Option<String>,
    /// The game executable FableExt will run in, if one was found.
    pub game_exe: Option<String>,
    /// File version of the game executable, when it has one.
    pub game_version: Option<String>,
    /// Counts per status.
    pub summary: DoctorSummary,
    /// Parsed proxy boot breadcrumb (`_runtime/logs/proxy_boot.txt`), when present (`#276`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_boot: Option<serde_json::Value>,
    /// Last completed Stage 1 summary (`_runtime/logs/last_boot.json`), when present (`#276`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_boot: Option<serde_json::Value>,
    /// Every check, in the order it ran.
    pub checks: Vec<DoctorCheck>,
}

/// Inputs for [`run_doctor`]; mirrors the CLI flags.
#[derive(Debug, Clone, Default)]
pub struct DoctorOptions {
    /// Game folder (the one with the game's `.exe`). Found automatically when `None`.
    pub game_dir: Option<PathBuf>,
    /// `FableExtMods` folder, when it is not `<game_dir>/FableExtMods`.
    pub mods_dir: Option<PathBuf>,
    /// Game executable file name, when it cannot be guessed.
    pub exe: Option<String>,
    /// Which mod manager deploys mods.
    pub mod_manager: Option<ModManager>,
    /// Skip hashing the game executable (faster, but the game version check is skipped).
    pub no_hash: bool,
    /// Clear `_runtime/asset_strikes.json` before running checks (`F-72`).
    pub reset_asset_strikes: bool,
}

/// Executes `fablex doctor`. Returns `Ok(true)` when no check failed.
pub fn execute(args: &DoctorArgs) -> Result<bool, String> {
    let opts = DoctorOptions {
        game_dir: args.game_dir.clone(),
        mods_dir: args.mods_dir.clone(),
        exe: args.exe.clone(),
        mod_manager: args.mod_manager,
        no_hash: args.no_hash,
        reset_asset_strikes: args.reset_asset_strikes,
    };
    let report = run_doctor(&opts);
    if args.json {
        let json = serde_json::to_string_pretty(&report)
            .map_err(|e| format!("failed to serialize doctor report: {e}"))?;
        println!("{json}");
    } else {
        print!("{}", format_report_text(&report));
    }
    Ok(report.ok)
}

/// Runs every check. Never fails: anything that cannot be read becomes a check result.
#[must_use]
pub fn run_doctor(opts: &DoctorOptions) -> DoctorReport {
    let mut checks = Vec::new();
    let manager = opts.mod_manager.unwrap_or(ModManager::Auto);

    let Some(game_dir) = resolve_game_dir(opts.game_dir.as_deref()) else {
        checks.push(
            DoctorCheck::new("game_dir", Status::Fail, "Could not find the game folder")
                .detail("Looked for a FableExtMods folder next to this program, in the current folder and one level up.")
                .fix("Run it again and say where the game is: fablex doctor --game-dir \"<the folder that has the game's .exe>\"")
                .fix("Or double-click Run-FableExt-Doctor.cmd inside FableExtMods."),
        );
        return finish(None, None, None, None, None, None, checks);
    };
    let mods_dir = opts
        .mods_dir
        .clone()
        .unwrap_or_else(|| game_dir.join("FableExtMods"));

    // Create `_config/fablex.toml` once from built-in defaults if missing so the docs'
    // "edit fablex.toml" steps work even before the first game launch (#288).
    let created_config = if mods_dir.is_dir() {
        fablex_scene::ensure_default_fablex_toml(&mods_dir).unwrap_or(false)
    } else {
        false
    };
    let config = RuntimeConfig::load(&mods_dir);
    let exe = find_game_exe(&game_dir, opts.exe.as_deref(), &config);

    checks.push(check_game_folder(&game_dir, &mods_dir, exe.as_ref()));
    checks.push(check_store_build(&game_dir, exe.as_ref()));
    let proxy = check_proxy(&game_dir, exe.as_ref());
    let proxy_ok = proxy.status != Status::Fail;
    checks.push(proxy);
    checks.push(check_core_files(&game_dir, &mods_dir));
    if let Some(c) = check_release_hashes(&game_dir, &mods_dir) {
        checks.push(c);
    }
    checks.push(check_config(
        &mods_dir,
        &config,
        exe.as_ref(),
        created_config,
    ));
    let identity = exe.as_ref().map(|e| probe_exe(e, &mods_dir, opts.no_hash));
    checks.push(check_id_table(&mods_dir, identity.as_ref(), opts.no_hash));
    if let Some(c) = check_anti_cheat(&game_dir) {
        checks.push(c);
    }
    if let Some(c) = check_other_wrappers(&game_dir) {
        checks.push(c);
    }
    checks.push(check_mod_layout(&game_dir, &mods_dir));
    checks.push(check_mod_manager(&game_dir, &mods_dir, manager));
    checks.push(check_mods(
        &mods_dir,
        identity.as_ref().and_then(|i| i.version.as_deref()),
        manager,
    ));
    if let Some(c) = check_mod_states(&mods_dir, manager) {
        checks.push(c);
    }
    checks.push(check_native_mods(&mods_dir, manager));
    if let Some(c) = check_native_dll_deps(&game_dir, &mods_dir, manager) {
        checks.push(c);
    }
    if let Some(c) = config.save_dir.as_deref().and_then(check_cosave_sync) {
        checks.push(c);
    }
    let (boot_check, proxy_boot_val, last_boot_val) = check_boot_status(&mods_dir);
    if let Some(c) = boot_check {
        checks.push(c);
    }
    checks.push(check_logs(&mods_dir, proxy_ok));
    if let Some(c) = check_startup_timings(&mods_dir) {
        checks.push(c);
    }
    checks.push(check_crash_reports(&mods_dir));
    if let Some(c) = check_asset_strikes(&mods_dir, opts.reset_asset_strikes) {
        checks.push(c);
    }
    if cfg!(target_os = "linux") {
        checks.push(
            DoctorCheck::new("proton", Status::Info, "On Steam Deck / Linux, Proton needs a launch option")
                .detail("Wine prefers its own version.dll unless told otherwise, so FableExt would never load.")
                .fix("Steam > Fable > Properties > Launch Options: WINEDLLOVERRIDES=\"version=n,b\" %command%")
                .fix("Using the winhttp.dll fallback instead? Use WINEDLLOVERRIDES=\"winhttp=n,b\" %command%"),
        );
    }

    let game_exe = exe.map(|e| e.display().to_string());
    let version = identity.and_then(|i| i.version);
    finish(
        Some(game_dir.display().to_string()),
        Some(mods_dir.display().to_string()),
        game_exe,
        version,
        proxy_boot_val,
        last_boot_val,
        checks,
    )
}

fn finish(
    game_dir: Option<String>,
    mods_dir: Option<String>,
    game_exe: Option<String>,
    game_version: Option<String>,
    proxy_boot: Option<serde_json::Value>,
    last_boot: Option<serde_json::Value>,
    checks: Vec<DoctorCheck>,
) -> DoctorReport {
    let mut summary = DoctorSummary::default();
    for c in &checks {
        match c.status {
            Status::Ok => summary.ok += 1,
            Status::Info => summary.info += 1,
            Status::Warn => summary.warn += 1,
            Status::Fail => summary.fail += 1,
        }
    }
    DoctorReport {
        schema_version: DOCTOR_SCHEMA_VERSION,
        ok: summary.fail == 0,
        game_dir,
        mods_dir,
        game_exe,
        game_version,
        summary,
        proxy_boot,
        last_boot,
        checks,
    }
}

/// Formats the report for a terminal or a text box.
#[must_use]
pub fn format_report_text(report: &DoctorReport) -> String {
    let mut out = String::from("FableExt doctor\n");
    out.push_str(&format!(
        "Game folder: {}\n",
        report.game_dir.as_deref().unwrap_or("(not found)")
    ));
    if let Some(exe) = &report.game_exe {
        let name = Path::new(exe)
            .file_name()
            .map_or_else(|| exe.clone(), |n| n.to_string_lossy().into_owned());
        match &report.game_version {
            Some(v) => out.push_str(&format!("Game:        {name} (version {v})\n")),
            None => out.push_str(&format!("Game:        {name}\n")),
        }
    }
    out.push('\n');
    for c in &report.checks {
        out.push_str(&format!("{} {}\n", c.status.tag(), c.title));
        if c.status == Status::Ok {
            continue;
        }
        for d in &c.details {
            out.push_str(&format!("       {d}\n"));
        }
        for (i, f) in c.fix.iter().enumerate() {
            let label = if i == 0 { "Fix:" } else { "    " };
            out.push_str(&format!("       {label} {f}\n"));
        }
        if !c.codes.is_empty() {
            out.push_str(&format!(
                "       More: fablex explain {}\n",
                c.codes.join(" / ")
            ));
        }
    }
    let s = &report.summary;
    out.push('\n');
    if s.fail == 0 && s.warn == 0 {
        out.push_str("Everything FableExt can check looks right.\n");
    } else {
        out.push_str(&format!(
            "{} problem(s), {} warning(s). Fix the [FAIL] lines first, from the top.\n",
            s.fail, s.warn
        ));
    }
    out.push_str("To ask for help, share the output of: fablex doctor --json\n");
    out
}

// ---------------------------------------------------------------------------------------
// Locating the game.

fn is_named(path: &Path, name: &str) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case(name))
}

/// Finds the game folder: the explicit one, the one this program is installed in
/// (`<game>/FableExtMods/_bin/fablex.exe`), or the current folder or its parent.
#[must_use]
pub fn resolve_game_dir(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = explicit {
        if is_named(dir, "FableExtMods") {
            return dir.parent().map(Path::to_path_buf);
        }
        return Some(dir.to_path_buf());
    }
    if let Ok(exe) = std::env::current_exe() {
        let parent = exe.parent();
        // `<game>/FableExtMods/FableExt Mods.exe`
        if let Some(mods) = parent.filter(|p| is_named(p, "FableExtMods")) {
            return mods.parent().map(Path::to_path_buf);
        }
        // `<game>/FableExtMods/_bin/fablex.exe`
        if let Some(bin) = parent.filter(|b| is_named(b, "_bin")) {
            if let Some(mods) = bin.parent().filter(|m| is_named(m, "FableExtMods")) {
                return mods.parent().map(Path::to_path_buf);
            }
        }
    }
    let cwd = std::env::current_dir().ok()?;
    let mut dir = Some(cwd.as_path());
    for _ in 0..3 {
        let d = dir?;
        if is_named(d, "FableExtMods") {
            return d.parent().map(Path::to_path_buf);
        }
        if d.join("FableExtMods").is_dir() {
            return Some(d.to_path_buf());
        }
        dir = d.parent();
    }
    None
}

fn list_dir(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = fs::read_dir(dir)
        .map(|rd| rd.filter_map(Result::ok).map(|e| e.path()).collect())
        .unwrap_or_default();
    out.sort();
    out
}

fn file_name_lower(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

/// Finds a file in `dir` by name, ignoring case (Windows file names are case-insensitive).
fn find_file_ci(dir: &Path, name: &str) -> Option<PathBuf> {
    let direct = dir.join(name);
    if direct.is_file() {
        return Some(direct);
    }
    list_dir(dir)
        .into_iter()
        .find(|p| p.is_file() && file_name_lower(p) == name.to_ascii_lowercase())
}

fn exe_candidates(dir: &Path) -> Vec<PathBuf> {
    list_dir(dir)
        .into_iter()
        .filter(|p| {
            let n = file_name_lower(p);
            p.is_file() && n.ends_with(".exe") && !HELPER_EXES.contains(&n.as_str())
        })
        .collect()
}

fn find_game_exe(
    game_dir: &Path,
    explicit: Option<&str>,
    config: &RuntimeConfig,
) -> Option<PathBuf> {
    if let Some(name) = explicit {
        return Some(game_dir.join(name));
    }
    if let Some(allowed) = &config.allowed_exes {
        if let Some(p) = allowed.iter().find_map(|n| find_file_ci(game_dir, n)) {
            return Some(p);
        }
    }
    let mut candidates = exe_candidates(game_dir);
    if let Some(i) = candidates
        .iter()
        .position(|p| file_name_lower(p).contains("fable"))
    {
        return Some(candidates.swap_remove(i));
    }
    // Otherwise the largest executable is almost always the game.
    candidates
        .into_iter()
        .max_by_key(|p| fs::metadata(p).map(|m| m.len()).unwrap_or(0))
}

fn exe_label(exe: Option<&PathBuf>) -> String {
    exe.and_then(|e| e.file_name()).map_or_else(
        || "the game's .exe".to_owned(),
        |n| n.to_string_lossy().into_owned(),
    )
}

fn check_game_folder(game_dir: &Path, mods_dir: &Path, exe: Option<&PathBuf>) -> DoctorCheck {
    if !game_dir.is_dir() {
        return DoctorCheck::new("game_dir", Status::Fail, "The game folder does not exist")
            .detail(format!("Checked: {}", game_dir.display()))
            .fix("Pass the folder that has the game's .exe: fablex doctor --game-dir \"<path>\"");
    }
    let mut check = match exe {
        Some(e) if e.is_file() => DoctorCheck::new(
            "game_dir",
            Status::Ok,
            format!("Found the game: {}", exe_label(Some(e))),
        ),
        Some(e) => DoctorCheck::new(
            "game_dir",
            Status::Fail,
            format!("{} is not in the game folder", exe_label(Some(e))),
        )
        .detail(format!("Checked: {}", game_dir.display())),
        None => {
            let mut c = DoctorCheck::new(
                "game_dir",
                Status::Fail,
                "There is no game .exe in this folder",
            )
            .detail(format!("Checked: {}", game_dir.display()));
            if let Some(sub) = find_exe_below(game_dir) {
                c = c
                    .detail(format!("Found {} in a subfolder.", sub.display()))
                    .fix("FableExt (version.dll and the FableExtMods folder) must sit in the same folder as the game's .exe. Move them there.");
            } else {
                c = c.fix("Install FableExt into the folder that has the game's .exe (in Steam: right-click Fable > Manage > Browse local files).");
            }
            c
        }
    };
    if !mods_dir.is_dir() {
        check.status = Status::Fail;
        check = check
            .detail(format!("No FableExtMods folder at {}", mods_dir.display()))
            .fix(
                "Extract the whole FableExt runtime zip into the game folder, keeping its folders.",
            );
    }
    check
}

fn find_exe_below(dir: &Path) -> Option<PathBuf> {
    for sub in list_dir(dir).into_iter().filter(|p| p.is_dir()) {
        if is_named(&sub, "FableExtMods") {
            continue;
        }
        let found = exe_candidates(&sub)
            .into_iter()
            .find(|p| file_name_lower(p).contains("fable"));
        if found.is_some() {
            return found;
        }
        for sub2 in list_dir(&sub).into_iter().filter(|p| p.is_dir()) {
            let found = exe_candidates(&sub2)
                .into_iter()
                .find(|p| file_name_lower(p).contains("fable"));
            if found.is_some() {
                return found;
            }
        }
    }
    None
}

fn check_store_build(game_dir: &Path, exe: Option<&PathBuf>) -> DoctorCheck {
    let path_text = game_dir
        .to_string_lossy()
        .to_ascii_lowercase()
        .replace('\\', "/");
    let store_path = path_text.contains("/windowsapps/") || path_text.contains("/xboxgames/");
    let gdk_config = exe
        .and_then(|e| e.parent())
        .unwrap_or(game_dir)
        .join("MicrosoftGame.Config")
        .is_file();
    if store_path || gdk_config {
        return DoctorCheck::new(
            "store_build",
            Status::Fail,
            "This is the Microsoft Store / Game Pass version, which FableExt does not support",
        )
        .detail(if gdk_config {
            "MicrosoftGame.Config sits next to the game's .exe."
        } else {
            "The game is installed under WindowsApps or XboxGames."
        })
        .fix("Use the Steam version of the game.")
        .code("FX-E502");
    }
    DoctorCheck::new(
        "store_build",
        Status::Ok,
        "Steam (not Store / Game Pass) install",
    )
}

// ---------------------------------------------------------------------------------------
// Proxy DLL.

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// `true` when the DLL at `path` is FableExt's proxy (it holds strings only the proxy has).
#[must_use]
pub fn is_fablex_proxy(path: &Path) -> bool {
    let Ok(bytes) = fs::read(path) else {
        return false;
    };
    PROXY_MARKERS.iter().any(|m| {
        let wide: Vec<u8> = m.encode_utf16().flat_map(u16::to_le_bytes).collect();
        contains(&bytes, m.as_bytes()) || contains(&bytes, &wide)
    })
}

fn check_proxy(game_dir: &Path, exe: Option<&PathBuf>) -> DoctorCheck {
    let exe_dir = exe
        .and_then(|e| e.parent())
        .map_or_else(|| game_dir.to_path_buf(), Path::to_path_buf);
    let found: Vec<(&str, PathBuf, bool)> = PROXY_NAMES
        .iter()
        .filter_map(|n| find_file_ci(&exe_dir, n).map(|p| (*n, p.clone(), is_fablex_proxy(&p))))
        .collect();
    let ours: Vec<&(&str, PathBuf, bool)> = found.iter().filter(|f| f.2).collect();
    let foreign: Vec<&(&str, PathBuf, bool)> = found.iter().filter(|f| !f.2).collect();
    let exe_name = exe_label(exe);

    if ours.len() > 1 {
        return DoctorCheck::new(
            "proxy",
            Status::Fail,
            "Both version.dll and winhttp.dll from FableExt are installed",
        )
        .detail("FableExt would start twice. Only one proxy may be in the game folder.")
        .fix("Delete winhttp.dll from the game folder and keep version.dll (unless you switched to winhttp.dll on purpose; then delete version.dll).");
    }
    if let Some((name, path, _)) = ours.first() {
        let empty = fs::metadata(path).map(|m| m.len() == 0).unwrap_or(true);
        let mut c = DoctorCheck::new(
            "proxy",
            Status::Ok,
            format!("FableExt's {name} is next to {exe_name}"),
        );
        if empty {
            c.status = Status::Fail;
            c.title = format!("{name} is empty (0 bytes)");
            c = c.fix("Your antivirus probably emptied it. Allow it (see the Verifying Downloads page) and extract the runtime zip again.");
        }
        for (other, _, _) in &foreign {
            c.status = c.status.max(Status::Warn);
            c = c.detail(format!(
                "{other} in the game folder belongs to another mod. It and FableExt can both load, but if the game crashes on start, test without it."
            ));
        }
        if find_file_ci(&exe_dir, "version_chain.dll").is_some()
            || find_file_ci(&exe_dir, "winhttp_chain.dll").is_some()
        {
            c = c.detail("A *_chain.dll is present: FableExt passes calls on to it, so the other mod keeps working.");
        }
        return c;
    }
    if let Some((name, _, _)) = foreign.first() {
        return DoctorCheck::new(
            "proxy",
            Status::Fail,
            format!("{name} in the game folder belongs to another mod, not FableExt"),
        )
        .detail("Only one program can use that file name, so FableExt never loads.")
        .fix(format!(
            "Rename the other mod's {name} to {} (FableExt loads it for you), then copy FableExt's {name} into the game folder.",
            name.replace(".dll", "_chain.dll")
        ))
        .fix("Or use FableExt's fallback: copy fallback-winhttp\\winhttp.dll from the runtime zip into the game folder instead.");
    }

    let mut c = DoctorCheck::new(
        "proxy",
        Status::Fail,
        format!("FableExt's version.dll is not next to {exe_name}"),
    )
    .detail("Without it the game never loads FableExt.");
    if let Some(misplaced) = find_misplaced_proxy(game_dir, &exe_dir) {
        c = c
            .detail(format!("Found it here instead: {}", misplaced.display()))
            .fix(format!(
                "Move it into {} (the folder with {exe_name}).",
                exe_dir.display()
            ));
        let parent = misplaced.parent().unwrap_or(game_dir);
        if parent.join("FableExtMods").is_dir() && parent != exe_dir {
            c = c.fix(
                "It looks like the zip was extracted into its own subfolder. Move version.dll and FableExtMods up into the game folder.",
            );
        }
    } else {
        c = c
            .fix("Extract version.dll from the FableExt runtime zip into the game folder.")
            .fix("If it disappears again, your antivirus removed it: see the Verifying Downloads page.");
    }
    c
}

fn find_misplaced_proxy(game_dir: &Path, exe_dir: &Path) -> Option<PathBuf> {
    let mut stack = vec![(game_dir.to_path_buf(), 0u8)];
    while let Some((dir, depth)) = stack.pop() {
        for p in list_dir(&dir) {
            if p.is_dir() {
                if depth < 3 && !is_named(&p, "fallback-winhttp") {
                    stack.push((p, depth + 1));
                }
            } else if dir != exe_dir
                && PROXY_NAMES.contains(&file_name_lower(&p).as_str())
                && is_fablex_proxy(&p)
            {
                return Some(p);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------------------
// FableExt's own files.

fn check_core_files(game_dir: &Path, mods_dir: &Path) -> DoctorCheck {
    let core = mods_dir.join("_bin").join("fablex_core.dll");
    let watch = mods_dir.join("_bin").join("fablex-crashwatch.exe");
    let size = |p: &Path| fs::metadata(p).map(|m| m.len()).ok();
    let mut c = match size(&core) {
        Some(0) => DoctorCheck::new("core_files", Status::Fail, "fablex_core.dll is empty (0 bytes)")
            .fix("Your antivirus probably emptied it. Allow it and extract the runtime zip again (see Verifying Downloads)."),
        Some(_) => DoctorCheck::new("core_files", Status::Ok, "FableExt's runtime files are in place"),
        None => {
            let mut c = DoctorCheck::new(
                "core_files",
                Status::Fail,
                "FableExtMods/_bin/fablex_core.dll is missing",
            )
            .detail("The proxy loads FableExt from this file; without it nothing happens.");
            let stray = find_file_ci(game_dir, "fablex_core.dll").or_else(|| find_file_ci(mods_dir, "fablex_core.dll"));
            if let Some(s) = stray {
                c = c
                    .detail(format!("Found it at {}", s.display()))
                    .fix("Move it into FableExtMods\\_bin\\. Extract the zip with its folders, not flattened.");
            } else {
                c = c
                    .fix("Extract the whole runtime zip into the game folder, keeping its folders.")
                    .fix("If it disappears again, your antivirus removed it: see the Verifying Downloads page.");
            }
            c
        }
    };
    if size(&watch).is_none() {
        c.status = c.status.max(Status::Warn);
        if c.status == Status::Warn {
            c.title =
                "fablex-crashwatch.exe is missing, so crashes will not be reported".to_owned();
        }
        c = c
            .detail("FableExtMods/_bin/fablex-crashwatch.exe is missing.")
            .fix("Extract it from the runtime zip again; if it keeps vanishing, allow it in your antivirus.");
    }
    c
}

/// Parses a `sha256sum` file: `<hash>  <relative path>`.
fn parse_sums(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            let (hash, rest) = line.split_once(char::is_whitespace)?;
            let path = rest.trim_start().trim_start_matches('*');
            (hash.len() == 64 && !path.is_empty())
                .then(|| (hash.to_ascii_lowercase(), path.replace('\\', "/")))
        })
        .collect()
}

fn sha256_file(path: &Path) -> Option<String> {
    let mut file = fs::File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Some(
        hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    )
}

fn check_release_hashes(game_dir: &Path, mods_dir: &Path) -> Option<DoctorCheck> {
    let text = fs::read_to_string(mods_dir.join("SHA256SUMS.txt")).ok()?;
    let sums = parse_sums(&text);
    if sums.is_empty() {
        return None;
    }
    let listed: BTreeMap<&str, &str> = sums.iter().map(|(h, p)| (p.as_str(), h.as_str())).collect();
    let mut changed = Vec::new();
    let mut matched = 0usize;
    for (hash, rel) in &sums {
        // The fallback folder is optional; a winhttp.dll in the game root is checked below.
        if rel.starts_with("fallback-winhttp/") {
            continue;
        }
        let path = game_dir.join(rel);
        if !path.is_file() {
            continue; // Missing files are reported by the proxy and core-file checks.
        }
        match sha256_file(&path) {
            Some(h) if &h == hash => matched += 1,
            _ => changed.push(rel.clone()),
        }
    }
    if let (Some(fallback_hash), Some(root)) = (
        listed.get("fallback-winhttp/winhttp.dll"),
        find_file_ci(game_dir, "winhttp.dll").filter(|p| is_fablex_proxy(p)),
    ) {
        match sha256_file(&root) {
            Some(h) if h == *fallback_hash => matched += 1,
            _ => changed.push("winhttp.dll".to_owned()),
        }
    }
    if changed.is_empty() {
        return Some(DoctorCheck::new(
            "release_hashes",
            Status::Ok,
            format!("{matched} FableExt file(s) match the release they came from"),
        ));
    }
    Some(
        DoctorCheck::new(
            "release_hashes",
            Status::Warn,
            "Some FableExt files do not match the release they came with",
        )
        .detail(format!("Changed: {}", changed.join(", ")))
        .detail("Usually files from two different FableExt versions got mixed, or an antivirus changed a file.")
        .fix("Extract the same runtime zip again over the game folder, replacing all files."),
    )
}

// ---------------------------------------------------------------------------------------
// Config.

#[derive(Debug, Default)]
struct RuntimeConfig {
    exists: bool,
    parse_error: Option<String>,
    allowed_exes: Option<Vec<String>>,
    kill_switch: bool,
    selftest: bool,
    /// `[lifecycle] save_dir`, `%VAR%` expanded.
    save_dir: Option<PathBuf>,
}

impl RuntimeConfig {
    fn load(mods_dir: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(mods_dir.join("_config").join("fablex.toml")) else {
            return Self::default();
        };
        let mut cfg = Self {
            exists: true,
            ..Self::default()
        };
        match toml::from_str::<toml::Value>(&raw) {
            Err(e) => cfg.parse_error = Some(e.to_string().lines().next().unwrap_or("").to_owned()),
            Ok(v) => {
                cfg.allowed_exes = v
                    .get("boot")
                    .and_then(|b| b.get("allowed_exes"))
                    .and_then(toml::Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(str::to_owned))
                            .collect()
                    });
                cfg.kill_switch = v
                    .get("safety")
                    .and_then(|s| s.get("kill_switch"))
                    .and_then(toml::Value::as_bool)
                    .unwrap_or(false);
                cfg.selftest = v
                    .get("selftest")
                    .and_then(|s| s.get("enabled"))
                    .and_then(toml::Value::as_bool)
                    .unwrap_or(false);
                cfg.save_dir = v
                    .get("lifecycle")
                    .and_then(|l| l.get("save_dir"))
                    .and_then(toml::Value::as_str)
                    .map(|d| PathBuf::from(expand_env_vars(d)));
            }
        }
        cfg
    }
}

fn check_config(
    mods_dir: &Path,
    cfg: &RuntimeConfig,
    exe: Option<&PathBuf>,
    created_config: bool,
) -> DoctorCheck {
    let config_path = mods_dir.join("_config").join("fablex.toml");
    let mut c = DoctorCheck::new(
        "config",
        Status::Ok,
        if created_config {
            "Created _config/fablex.toml with default settings"
        } else {
            "Settings file (_config/fablex.toml) is fine"
        },
    )
    .detail(format!("Settings file: {}", config_path.display()));
    if !cfg.exists {
        c.status = Status::Info;
        c.title = "No _config/fablex.toml; FableExt uses its default settings".to_owned();
    }
    if let Some(err) = &cfg.parse_error {
        c.status = Status::Warn;
        c.title = "_config/fablex.toml has a typo, so FableExt ignores all of it".to_owned();
        c = c
            .detail(err.clone())
            .fix("Fix the line above, or delete the file to go back to the defaults.");
    }
    let disable_file = mods_dir.join("_config").join("DISABLE_FABLEX");
    if cfg.kill_switch || disable_file.exists() {
        c.status = Status::Fail;
        c.title = "FableExt is switched off by its kill switch".to_owned();
        if disable_file.exists() {
            c = c.fix("Delete FableExtMods\\_config\\DISABLE_FABLEX.");
        }
        if cfg.kill_switch {
            c = c.fix(
                "Set kill_switch = false under [safety] in FableExtMods\\_config\\fablex.toml.",
            );
        }
        c = c.code("FX-E501");
    }
    if std::env::var("FABLEX_DISABLE").is_ok_and(|v| v.trim() == "1") {
        c.status = Status::Fail;
        c.title = "FableExt is switched off by the FABLEX_DISABLE environment variable".to_owned();
        c = c
            .fix("Remove the FABLEX_DISABLE environment variable (Windows: Settings > System > About > Advanced system settings > Environment Variables).")
            .code("FX-E501");
    }
    if let (Some(allowed), Some(exe)) = (&cfg.allowed_exes, exe) {
        let name = exe_label(Some(exe));
        if !allowed.iter().any(|a| a.eq_ignore_ascii_case(&name)) {
            c.status = c.status.max(Status::Fail);
            c.title =
                format!("{name} is not in boot.allowed_exes, so FableExt stays off in the game");
            c = c
                .detail(format!("allowed_exes = {allowed:?}"))
                .fix(format!("Add \"{name}\" to allowed_exes under [boot] in _config/fablex.toml, or delete that line."))
                .code("FX-W001");
        }
    }
    if cfg.selftest {
        c.status = c.status.max(Status::Warn);
        c = c
            .detail(
                "[selftest] enabled = true is a test setting and should be off for normal play.",
            )
            .fix("Set enabled = false under [selftest] in _config/fablex.toml.")
            .code("FX-I040");
    }
    c
}

// ---------------------------------------------------------------------------------------
// Game version vs ID table.

/// What we learned about the game executable.
#[derive(Debug, Clone, Default)]
struct ExeIdentity {
    version: Option<String>,
    sha256: Option<String>,
}

/// The runtime's cache of the EXE hash (`forzatech-bridge::build_id`), read so the doctor
/// does not have to hash a large EXE again.
#[derive(Debug, Deserialize)]
struct CachedIdentity {
    exe_path: PathBuf,
    stamp: CachedStamp,
    sha256: String,
    #[serde(default)]
    exe_version: String,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
struct CachedStamp {
    len: u64,
    modified_unix_nanos: u128,
}

fn stamp_of(path: &Path) -> Option<CachedStamp> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some(CachedStamp {
        len: meta.len(),
        modified_unix_nanos: modified.as_nanos(),
    })
}

fn probe_exe(exe: &Path, mods_dir: &Path, no_hash: bool) -> ExeIdentity {
    let cache_path = mods_dir
        .join("_runtime")
        .join("cache")
        .join("build_identity.json");
    let cached = fs::read_to_string(&cache_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<CachedIdentity>(&raw).ok())
        .filter(|c| {
            // The runtime stores the path as the game saw it; compare the file name and stamp.
            c.exe_path
                .file_name()
                .zip(exe.file_name())
                .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
                && stamp_of(exe).as_ref() == Some(&c.stamp)
                && fablex_addrlib::table::is_valid_sha256(&c.sha256)
        });
    if let Some(c) = cached {
        return ExeIdentity {
            version: (!c.exe_version.is_empty()).then_some(c.exe_version),
            sha256: Some(c.sha256),
        };
    }
    let bytes = if no_hash { None } else { fs::read(exe).ok() };
    match bytes {
        Some(bytes) => ExeIdentity {
            version: read_pe_file_version(&bytes),
            sha256: Some(
                Sha256::digest(&bytes)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect(),
            ),
        },
        None => ExeIdentity::default(),
    }
}

/// Reads the PE `VS_FIXEDFILEINFO` file version (same method as the runtime's build probe).
#[must_use]
pub fn read_pe_file_version(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 2 || &bytes[..2] != b"MZ" {
        return None;
    }
    let key: Vec<u8> = "VS_VERSION_INFO\0"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let read_u32 = |at: usize| -> Option<u32> {
        let s = bytes.get(at..at.checked_add(4)?)?;
        Some(u32::from_le_bytes(s.try_into().ok()?))
    };
    let mut from = 0;
    while let Some(rel) = bytes[from..]
        .windows(key.len())
        .position(|w| w == key.as_slice())
    {
        let key_at = from + rel;
        let sig_at = (key_at + key.len() + 3) & !3;
        if read_u32(sig_at) == Some(0xFEEF_04BD) {
            let ms = read_u32(sig_at + 8)?;
            let ls = read_u32(sig_at + 12)?;
            return Some(format!(
                "{}.{}.{}.{}",
                ms >> 16,
                ms & 0xFFFF,
                ls >> 16,
                ls & 0xFFFF
            ));
        }
        from = key_at + 2;
    }
    None
}

/// The ID table: which copy is used (the one bundled in the runtime zip or a separately
/// installed newer one, see [`fablex_addrlib::installed`]) and whether it knows this game
/// build.
fn check_id_table(mods_dir: &Path, identity: Option<&ExeIdentity>, no_hash: bool) -> DoctorCheck {
    use fablex_addrlib::{TableSource, BUNDLED_ID_TABLE_FILE, ID_TABLE_FILE};

    let selection = fablex_addrlib::select_installed_table(&mods_dir.join("_bin"));
    let Some((table, source, _)) = selection.table() else {
        if selection.candidates.is_empty() {
            return DoctorCheck::new(
                "id_table",
                Status::Warn,
                format!("FableExt's game-code table (_bin/{BUNDLED_ID_TABLE_FILE}) is missing"),
            )
            .detail("Mods that hook game code will be switched off; data, asset and most script mods still work.")
            .fix("Update FableExt, or install its runtime zip again: the table comes with it.")
            .code("FX-E304");
        }
        let mut c = DoctorCheck::new(
            "id_table",
            Status::Fail,
            "FableExt's game-code table is damaged",
        );
        for (cand, err) in selection.damaged() {
            c = c.detail(format!("_bin/{}: {err}", cand.source.file_name()));
        }
        return c
            .fix("Install the FableExt runtime zip again (and the separate ID table, if you use one), replacing the files.")
            .code("FX-E304");
    };

    let using = format!(
        "Using _bin/{} (table revision {}, {}).",
        source.file_name(),
        table.table_version,
        source.label()
    );
    let mut extra_details = vec![using];
    // Parts of a table from a newer FableExt that this build left out.
    if let Some(chosen) = selection.chosen() {
        for line in chosen.notes.log_lines() {
            extra_details.push(format!("_bin/{}: {line}", source.file_name()));
        }
    }
    let mut extra_fixes = Vec::new();
    for (cand, older) in selection.superseded() {
        if cand.source == TableSource::Standalone {
            extra_details.push(format!(
                "An older separately installed table (_bin/{ID_TABLE_FILE}, revision {}) is ignored because FableExt's own table is newer. You can remove it.",
                older.table_version
            ));
        }
    }
    let mut damaged = false;
    for (cand, err) in selection.damaged() {
        damaged = true;
        extra_details.push(format!(
            "_bin/{} is damaged and was skipped: {err}",
            cand.source.file_name()
        ));
        extra_fixes.push(format!(
            "Download the ID table again and replace _bin/{}.",
            cand.source.file_name()
        ));
    }
    let finish = |mut c: DoctorCheck| {
        for d in &extra_details {
            c = c.detail(d.clone());
        }
        for f in &extra_fixes {
            c = c.fix(f.clone());
        }
        if damaged && c.status == Status::Ok {
            c.status = Status::Warn;
        }
        c
    };

    let Some(sha) = identity.and_then(|i| i.sha256.as_deref()) else {
        let mut c = DoctorCheck::new(
            "id_table",
            Status::Info,
            format!(
                "Game-code table revision {} loaded; could not compare it with your game",
                table.table_version
            ),
        );
        if no_hash {
            c = c.detail("Skipped because of --no-hash.");
        }
        return finish(c);
    };
    if let Some(build) = table.builds.get(sha) {
        let label = if build.exe_version.is_empty() {
            build
                .steam_build_id
                .map_or_else(|| "this build".to_owned(), |b| format!("Steam build {b}"))
        } else {
            build.exe_version.clone()
        };
        return finish(DoctorCheck::new(
            "id_table",
            Status::Ok,
            format!(
                "Your game version ({label}) is supported by this FableExt (table revision {})",
                table.table_version
            ),
        ));
    }
    let mut c = DoctorCheck::new(
        "id_table",
        Status::Warn,
        "Your game version is newer (or older) than FableExt's game-code table knows about",
    )
    .detail("FableExt will search for the game code it needs. Most mods keep working; any that need code it cannot find are switched off, and the log says which.")
    .fix("Install the newest ID table for your game version (a small separate download on Nexus and GitHub; it overrides the one bundled with FableExt), or update FableExt. See https://fablex.dev/getting-started/game-updates/")
    .code("FX-E302")
    .code("FX-E304");
    if let Some((_, latest)) = table.latest_build() {
        if !latest.exe_version.is_empty() {
            c = c.detail(format!(
                "Newest game version in the table: {}",
                latest.exe_version
            ));
        }
    }
    finish(c)
}

// ---------------------------------------------------------------------------------------
// Things next to the game.

fn check_anti_cheat(game_dir: &Path) -> Option<DoctorCheck> {
    let hits: Vec<String> = ["EasyAntiCheat", "BattlEye"]
        .iter()
        .filter(|n| game_dir.join(n).is_dir())
        .map(|n| (*n).to_owned())
        .chain(
            ["start_protected_game.exe", "EasyAntiCheat_EOS_Setup.exe"]
                .iter()
                .filter_map(|n| find_file_ci(game_dir, n).map(|_| (*n).to_owned())),
        )
        .collect();
    if hits.is_empty() {
        return None;
    }
    Some(
        DoctorCheck::new("anti_cheat", Status::Info, "Anti-cheat files are installed with the game")
            .detail(format!("Found: {}", hits.join(", ")))
            .detail("That is fine while anti-cheat is not running. If it runs, FableExt switches itself off.")
            .fix("Play offline / single-player.")
            .code("FX-W503")
            .code("FX-E503"),
    )
}

fn check_other_wrappers(game_dir: &Path) -> Option<DoctorCheck> {
    let mut hits: Vec<String> = OTHER_WRAPPERS
        .iter()
        .filter_map(|n| find_file_ci(game_dir, n).map(|p| exe_label(Some(&p))))
        .collect();
    hits.extend(
        list_dir(game_dir)
            .into_iter()
            .filter(|p| p.is_file() && file_name_lower(p).ends_with(".asi"))
            .map(|p| exe_label(Some(&p))),
    );
    if hits.is_empty() {
        return None;
    }
    Some(
        DoctorCheck::new(
            "other_wrappers",
            Status::Info,
            "Other mods that hook the game are installed",
        )
        .detail(format!("Found: {}", hits.join(", ")))
        .detail("These usually work with FableExt (for example ReShade as dxgi.dll).")
        .fix("If the game crashes on start or FableExt's log stops early, move these out of the game folder and try again."),
    )
}

// ---------------------------------------------------------------------------------------
// Mods.

fn looks_like_mod_content(dir: &Path) -> bool {
    ["scripts", "assets", "patches", "plugins"]
        .iter()
        .any(|d| dir.join(d).is_dir())
}

fn find_manifest_below(dir: &Path, depth: u8) -> Option<PathBuf> {
    for sub in list_dir(dir).into_iter().filter(|p| p.is_dir()) {
        if sub.join("manifest.json").is_file() {
            return Some(sub);
        }
        if depth > 1 {
            if let Some(found) = find_manifest_below(&sub, depth - 1) {
                return Some(found);
            }
        }
    }
    None
}

fn read_mod_id(dir: &Path) -> Option<String> {
    let raw = fs::read_to_string(dir.join("manifest.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    v.get("mod_id")?.as_str().map(str::to_owned)
}

fn rel(base: &Path, path: &Path) -> String {
    path.strip_prefix(base)
        .unwrap_or(path)
        .display()
        .to_string()
        .replace('\\', "/")
}

fn check_mod_layout(game_dir: &Path, mods_dir: &Path) -> DoctorCheck {
    let mut problems: Vec<(String, String)> = Vec::new(); // (what, fix)
    let mut mod_count = 0usize;

    for entry in list_dir(mods_dir) {
        let name = entry
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if entry.is_file() {
            let lower = name.to_ascii_lowercase();
            if lower == "manifest.json" || lower.ends_with(".lua") || lower.ends_with(".patch.json")
            {
                problems.push((
                    format!("A mod's files ({name}) were unpacked straight into FableExtMods."),
                    "Each mod needs its own folder: FableExtMods/<mod_id>/manifest.json. Reinstall the mod with your mod manager.".to_owned(),
                ));
            }
            continue;
        }
        if is_reserved_mods_entry(&name) {
            continue;
        }
        if name.eq_ignore_ascii_case("FableExtMods") {
            problems.push((
                "There is a FableExtMods folder inside FableExtMods.".to_owned(),
                format!(
                    "Run `fablex install \"{}\"` (or move everything from the inner FableExtMods folder up one level and delete the empty inner folder).",
                    entry.display()
                ),
            ));
            continue;
        }
        if entry.join("manifest.json").is_file() {
            mod_count += 1;
            continue;
        }
        if let Some(inner) = find_manifest_below(&entry, 2) {
            let inner_name = read_mod_id(&inner).unwrap_or_else(|| exe_label(Some(&inner)));
            problems.push((
                format!(
                    "\"{name}\" is one folder too deep: its manifest.json is in {}.",
                    rel(mods_dir, &inner)
                ),
                format!(
                    "Run `fablex install \"{}\"` (or move {} to FableExtMods/{inner_name}/ and delete the empty \"{name}\" folder).",
                    entry.display(),
                    rel(mods_dir, &inner)
                ),
            ));
        } else if looks_like_mod_content(&entry) {
            problems.push((
                format!("\"{name}\" looks like a mod but has no manifest.json."),
                "Reinstall the mod; its download may be incomplete or meant for a different tool."
                    .to_owned(),
            ));
        }
    }

    for entry in list_dir(game_dir).into_iter().filter(|p| p.is_dir()) {
        if is_named(&entry, "FableExtMods") {
            continue;
        }
        if let Some(id) = read_mod_id(&entry) {
            problems.push((
                format!("The mod \"{id}\" is in the game folder instead of FableExtMods."),
                format!(
                    "Run `fablex install \"{}\"` (or move {} into FableExtMods/).",
                    entry.display(),
                    rel(game_dir, &entry)
                ),
            ));
        }
    }

    if problems.is_empty() {
        let title = match mod_count {
            0 => "No mods installed in FableExtMods yet".to_owned(),
            1 => "1 mod is installed in the right place".to_owned(),
            n => format!("{n} mods are installed in the right place"),
        };
        return DoctorCheck::new(
            "mod_layout",
            if mod_count == 0 {
                Status::Info
            } else {
                Status::Ok
            },
            title,
        );
    }
    let mut c = DoctorCheck::new(
        "mod_layout",
        Status::Fail,
        format!("{} mod(s) are installed in the wrong place", problems.len()),
    )
    .code("FX-E101");
    for (what, fix) in problems {
        c = c.detail(what).fix(fix);
    }
    c
}

/// One `files[]` entry of Vortex's `vortex.deployment*.json` manifest.
#[derive(Debug, Deserialize)]
struct VortexFile {
    #[serde(rename = "relPath")]
    rel_path: String,
}

#[derive(Debug, Deserialize)]
struct VortexManifest {
    #[serde(default)]
    files: Vec<VortexFile>,
    #[serde(default, rename = "deploymentMethod")]
    deployment_method: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LoadOrderEntry {
    mod_id: String,
    #[serde(default = "yes")]
    enabled: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize)]
struct LoadOrderFile {
    #[serde(default)]
    generated_by: String,
    #[serde(default)]
    mods: Vec<LoadOrderEntry>,
}

fn check_mod_manager(game_dir: &Path, mods_dir: &Path, manager: ModManager) -> DoctorCheck {
    let mut c = DoctorCheck::new(
        "mod_manager",
        Status::Ok,
        "Mod manager deployment looks right",
    );
    let mut what = Vec::new();

    // Vortex writes a deployment manifest into each folder it deploys to.
    let mut vortex_seen = false;
    for dir in [mods_dir, game_dir] {
        for p in list_dir(dir) {
            let n = file_name_lower(&p);
            if !(n.starts_with("vortex.deployment") && n.ends_with(".json")) {
                continue;
            }
            vortex_seen = true;
            let Some(manifest) = fs::read_to_string(&p)
                .ok()
                .and_then(|raw| serde_json::from_str::<VortexManifest>(&raw).ok())
            else {
                continue;
            };
            let missing: Vec<&str> = manifest
                .files
                .iter()
                .filter(|f| !dir.join(&f.rel_path).exists())
                .map(|f| f.rel_path.as_str())
                .collect();
            what.push(format!(
                "Vortex deployed {} file(s) to {}{}.",
                manifest.files.len(),
                if dir == mods_dir {
                    "FableExtMods"
                } else {
                    "the game folder"
                },
                manifest
                    .deployment_method
                    .as_deref()
                    .map(|m| format!(" ({m})"))
                    .unwrap_or_default()
            ));
            if !missing.is_empty() {
                c.status = Status::Warn;
                c.title = format!("{} file(s) Vortex deployed are gone", missing.len());
                c = c
                    .detail(format!(
                        "Missing, for example: {}",
                        missing.iter().take(3).copied().collect::<Vec<_>>().join(", ")
                    ))
                    .fix("Open Vortex and click Deploy Mods. If files keep vanishing, check your antivirus.");
            }
        }
    }

    // MO2's files only exist inside its virtual folder, i.e. while the game runs from MO2.
    let load_order = fs::read_to_string(mods_dir.join("fablex_load_order.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<LoadOrderFile>(&raw).ok());
    if let Some(lo) = load_order {
        let from_mo2 = lo.generated_by == "mo2" || manager == ModManager::Mo2;
        if from_mo2 {
            what.push("The load order was written by Mod Organizer 2.".to_owned());
        }
        let missing: Vec<&str> = lo
            .mods
            .iter()
            .filter(|m| m.enabled && !mods_dir.join(&m.mod_id).join("manifest.json").is_file())
            .map(|m| m.mod_id.as_str())
            .collect();
        if !missing.is_empty() && manager != ModManager::Mo2 {
            c.status = c.status.max(Status::Warn);
            if from_mo2 {
                c.title = "Mods from Mod Organizer 2 are only there when the game starts from MO2"
                    .to_owned();
                c = c
                    .detail(format!(
                        "{} enabled mod(s) are not on disk outside MO2, e.g. {}.",
                        missing.len(),
                        missing.iter().take(3).copied().collect::<Vec<_>>().join(", ")
                    ))
                    .fix("Start the game with MO2's Run button, not from Steam or a desktop shortcut.");
            } else {
                c.title = format!(
                    "{} enabled mod(s) in the load order are not installed",
                    missing.len()
                );
                c = c
                    .detail(format!(
                        "Missing: {}",
                        missing.iter().take(5).copied().collect::<Vec<_>>().join(", ")
                    ))
                    .fix("Deploy again from your mod manager, or delete FableExtMods/fablex_load_order.json to let FableExt order mods itself.");
            }
        }
    }
    if manager == ModManager::Mo2 {
        what.push("Running for Mod Organizer 2: mod files live in MO2's virtual folder, so mod checks happen in MO2's own Problems list.".to_owned());
    }
    if what.is_empty() && !vortex_seen {
        c.status = Status::Info;
        c.title =
            "No mod manager deployment found (using built-in installer, hand-copied mods, or none yet)".to_owned();
        c = c.fix("Use FableExt Mods.exe (in FableExtMods/) or `fablex install` to install, switch, and remove mods safely — or Mod Organizer 2 with FableExt's plugin.");
    }
    for w in what {
        c = c.detail(w);
    }
    c
}

fn check_mods(mods_dir: &Path, game_version: Option<&str>, manager: ModManager) -> DoctorCheck {
    if manager == ModManager::Mo2 {
        return DoctorCheck::new(
            "mods",
            Status::Info,
            "Mod checks are shown in MO2's Problems list (the mod files only exist inside MO2)",
        );
    }
    if !mods_dir.is_dir() {
        return DoctorCheck::new(
            "mods",
            Status::Info,
            "No FableExtMods folder, so no mods to check",
        );
    }
    let report = match super::check::run_check_pipeline(mods_dir, None, game_version, false) {
        Ok(r) => r,
        Err(e) => {
            return DoctorCheck::new("mods", Status::Warn, "Could not check the installed mods")
                .detail(e);
        }
    };
    let s = &report.summary;
    if s.errors == 0 && s.warnings == 0 {
        return DoctorCheck::new(
            "mods",
            Status::Ok,
            format!(
                "Mods check out: no conflicts or missing requirements ({} loaded)",
                report.load_order.len()
            ),
        );
    }
    let mut c = DoctorCheck::new(
        "mods",
        if s.errors > 0 {
            Status::Fail
        } else {
            Status::Warn
        },
        format!(
            "{} mod problem(s), {} warning(s); FableExt will switch off the broken mods",
            s.errors, s.warnings
        ),
    );
    let mut fixes = BTreeSet::new();
    let shown = report
        .diagnostics
        .iter()
        .filter(|d| d.severity != fablex_scene::Severity::Info);
    for (i, d) in shown.enumerate() {
        if i >= 12 {
            c = c.detail("... run `fablex check FableExtMods` for the full list.");
            break;
        }
        let code = d.code.as_str();
        let mods = if d.mods.is_empty() {
            String::new()
        } else {
            format!(" [{}]", d.mods.join(", "))
        };
        let plain = codes::lookup(code).map_or("", |h| h.title);
        c = c.detail(format!("{code}{mods}: {plain}. {}", d.what));
        if fixes.insert(code) {
            if let Some(h) = codes::lookup(code) {
                if let Some(first) = h.player_steps.first() {
                    c = c.fix(format!("{code}: {first}"));
                }
            }
        }
        c = c.code(code);
    }
    c
}

/// Lists every installed mod with its effective state (`on`, `off by the player`,
/// `off in the manager`, `omitted by fablex_load_order.json`, or `not loaded` with FX code)
/// (`#286`).
fn check_mod_states(mods_dir: &Path, manager: ModManager) -> Option<DoctorCheck> {
    if manager == ModManager::Mo2 || !mods_dir.is_dir() {
        return None;
    }
    let report = fablex_install::list_mods(mods_dir).ok()?;
    if report.mods.is_empty() && report.state_warning.is_none() {
        return None;
    }

    let mut on_count = 0usize;
    let mut off_player = 0usize;
    let mut off_manager = 0usize;
    let mut omitted = 0usize;
    let mut not_loaded = 0usize;

    let mut details = Vec::new();
    let mut codes_seen = Vec::new();

    if let Some(warn) = &report.state_warning {
        details.push(format!("Warning: {warn}"));
    }

    for m in &report.mods {
        let ver = if m.version.is_empty() {
            String::new()
        } else {
            format!(" v{}", m.version)
        };
        let trust = m.trust_level.display_label();
        match &m.state {
            fablex_install::ModLoadState::On => {
                on_count += 1;
                details.push(format!("{}{ver} [{trust}]: on", m.mod_id));
            }
            fablex_install::ModLoadState::OffByPlayer => {
                off_player += 1;
                details.push(format!(
                    "{}{ver} [{trust}]: off by the player (FX-I011)",
                    m.mod_id
                ));
                codes_seen.push("FX-I011".to_owned());
            }
            fablex_install::ModLoadState::OffInManager => {
                off_manager += 1;
                details.push(format!(
                    "{}{ver} [{trust}]: off in the manager (fablex_load_order.json)",
                    m.mod_id
                ));
            }
            fablex_install::ModLoadState::OmittedFromLoadOrder => {
                omitted += 1;
                details.push(format!(
                    "{}{ver} [{trust}]: not loaded — installed on disk, but omitted by fablex_load_order.json",
                    m.mod_id
                ));
            }
            fablex_install::ModLoadState::NotLoaded { code, summary, .. } => {
                not_loaded += 1;
                details.push(format!(
                    "{}{ver} [{trust}]: not loaded ({code}: {summary})",
                    m.mod_id
                ));
                codes_seen.push(code.clone());
            }
        }
    }

    let status = if not_loaded > 0 {
        Status::Fail
    } else if omitted > 0 || report.state_warning.is_some() {
        Status::Warn
    } else {
        Status::Info
    };

    let title = format!(
        "Installed mods ({} total: {on_count} on, {off_player} off by player, {off_manager} off in manager, {omitted} omitted, {not_loaded} not loaded)",
        report.mods.len()
    );

    let mut c = DoctorCheck::new("mod_states", status, title);
    for d in details {
        c = c.detail(d);
    }
    if omitted > 0 {
        c = c.fix("An existing FableExtMods/fablex_load_order.json omits one or more installed mods (so they will not load). Sync/deploy from your mod manager, or delete fablex_load_order.json if you are not using a manager.");
    }
    if off_player > 0 {
        c = c.fix("To turn a switched-off mod back on, run `fablex mods on <mod_id>` or toggle it in FableExt Mods.exe.");
    }
    if report.state_warning.is_some() {
        c = c.fix("Fix or remove the damaged FableExtMods/_config/fablex_mods.json file.");
    }
    for code in codes_seen {
        c = c.code(&code);
    }
    Some(c)
}

// ---------------------------------------------------------------------------------------
// Native mods and co-saves.

/// Expands `%NAME%` from the environment; unknown names are left as they are.
fn expand_env_vars(raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) if end > 0 => {
                let name = &after[..end];
                match std::env::var(name) {
                    Ok(v) => out.push_str(&v),
                    Err(_) => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            _ => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// DLLs anywhere in a mod folder (bounded depth), as paths relative to the mod.
fn native_dlls(mod_dir: &Path) -> Vec<String> {
    fn walk(base: &Path, dir: &Path, depth: u8, out: &mut Vec<String>) {
        if depth > 4 || out.len() >= 16 {
            return;
        }
        for p in list_dir(dir) {
            let Ok(meta) = fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.is_dir() {
                walk(base, &p, depth + 1, out);
            } else if meta.is_file() && file_name_lower(&p).ends_with(".dll") {
                out.push(rel(base, &p));
            }
        }
    }
    let mut out = Vec::new();
    walk(mod_dir, mod_dir, 0, &mut out);
    out.sort();
    out
}

/// Lists the mods that ship native DLLs: they run with full trust, unlike Lua mods.
/// Inspects every installed mod's trust level (`native`, `game memory access`, or `sandboxed`, `#281`).
fn check_native_mods(mods_dir: &Path, manager: ModManager) -> DoctorCheck {
    if manager == ModManager::Mo2 {
        return DoctorCheck::new(
            "native_mods",
            Status::Info,
            "Native (DLL) and game-memory-access mods are not listed here under MO2 (the mod files only exist inside MO2)",
        );
    }
    let mut native = Vec::new();
    let mut game_memory_access = Vec::new();
    let mut sandboxed = Vec::new();
    for dir in list_dir(mods_dir) {
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !dir.is_dir() || is_reserved_mods_entry(&name) {
            continue;
        }
        let manifest_val = fs::read_to_string(dir.join("manifest.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
        let mod_id = manifest_val
            .as_ref()
            .and_then(|v| v.get("mod_id").and_then(serde_json::Value::as_str))
            .map(str::to_owned)
            .unwrap_or(name);
        let dlls = native_dlls(&dir);
        let manifest_has_plugins = manifest_val
            .as_ref()
            .and_then(|v| v.get("tiers"))
            .and_then(|t| t.get("plugins"))
            .and_then(serde_json::Value::as_array)
            .is_some_and(|a| !a.is_empty());
        let requires_ids: Vec<String> = manifest_val
            .as_ref()
            .and_then(|v| v.get("requires_ids"))
            .and_then(serde_json::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();

        if !dlls.is_empty() || manifest_has_plugins {
            native.push((mod_id, dlls));
        } else if !requires_ids.is_empty() {
            game_memory_access.push((mod_id, requires_ids));
        } else if dir.join("manifest.json").is_file() {
            sandboxed.push(mod_id);
        }
    }
    if native.is_empty() && game_memory_access.is_empty() {
        return DoctorCheck::new(
            "native_mods",
            Status::Ok,
            "No native (DLL) or game-memory-access mods installed: every mod is sandboxed",
        );
    }

    let mut summary_parts = Vec::new();
    if !native.is_empty() {
        let names = native
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        summary_parts.push(format!(
            "{} native mod(s) with the same access as the game: {names}",
            native.len()
        ));
    }
    if !game_memory_access.is_empty() {
        let names = game_memory_access
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        summary_parts.push(format!(
            "{} Lua mod(s) with game memory access (requires_ids): {names}",
            game_memory_access.len()
        ));
    }
    let mut c = DoctorCheck::new("native_mods", Status::Info, summary_parts.join("; "))
        .detail("Trust levels: native (same OS access as the game), game memory access (Lua with requires_ids; files/programs/network stay closed, but can hook functions and write game memory), sandboxed (data-only or Lua without requires_ids).");
    for (id, dlls) in &native {
        let suffix = if dlls.is_empty() {
            "declared in manifest tiers.plugins".to_owned()
        } else {
            dlls.join(", ")
        };
        c = c.detail(format!("native: {id} ({suffix})"));
    }
    for (id, ids) in &game_memory_access {
        c = c.detail(format!(
            "game memory access: {id} (requires_ids: {})",
            ids.join(", ")
        ));
    }
    if !sandboxed.is_empty() {
        c = c.detail(format!("sandboxed: {}", sandboxed.join(", ")));
    }
    c.fix("Only install native mods and game-memory-access mods from authors you trust, and check the Nexus page's virus scan. Remove any you don't recognize.")
}

/// Inspects every native plugin DLL's PE64 import table for missing dependencies (`#280`).
fn check_native_dll_deps(
    game_dir: &Path,
    mods_dir: &Path,
    manager: ModManager,
) -> Option<DoctorCheck> {
    if manager == ModManager::Mo2 || !mods_dir.is_dir() {
        return None;
    }
    let mut missing_items: Vec<(String, String, fablex_scene::dll_deps::MissingDll)> = Vec::new();
    let mut needs_vc_redist = false;
    for dir in list_dir(mods_dir) {
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !dir.is_dir() || is_reserved_mods_entry(&name) {
            continue;
        }
        let mod_id = read_mod_id(&dir).unwrap_or(name);
        for rel_dll in native_dlls(&dir) {
            let full_dll = dir.join(&rel_dll);
            let rep = fablex_scene::dll_deps::check_plugin_dependencies(&full_dll, &[game_dir]);
            for miss in rep.missing {
                if fablex_scene::dll_deps::is_dynamic_vc_runtime(&miss.name) {
                    needs_vc_redist = true;
                }
                missing_items.push((mod_id.clone(), rel_dll.clone(), miss));
            }
        }
    }
    if missing_items.is_empty() {
        return None;
    }
    let mut c = DoctorCheck::new(
        "native_dll_deps",
        Status::Fail,
        format!(
            "{} missing DLL dependency(ies) needed by native plugin mods",
            missing_items.len()
        ),
    )
    .code("FX-E406");
    for (mod_id, rel_dll, miss) in missing_items.iter().take(16) {
        let hint = miss.hint.map(|h| format!(" — {h}")).unwrap_or_default();
        c = c.detail(format!("{mod_id} ({rel_dll}): missing {}{hint}", miss.name));
    }
    if needs_vc_redist {
        c = c.fix("Install the Microsoft Visual C++ 2015-2022 Redistributable (x64) from Microsoft, or ask the mod author to rebuild with static CRT (/MT).");
    }
    c = c.fix("Reinstall the mod and make sure any helper DLLs it ships sit next to its plugin DLL in the mod's plugins/ folder.");
    Some(c)
}

/// A co-save written more than this long before its save means the two came from different
/// sessions (normally the co-save is written right after the game saves).
const COSAVE_SYNC_SLACK_SECS: u64 = 120;

/// Warns when saves do not match their paired `.fablex` co-save (by v3 SHA-256 save hash, or by
/// modification time for older/unbound co-saves), as happens when Steam Cloud brings a save from
/// another PC without its co-save. `None` when the folder is missing.
fn check_cosave_sync(save_dir: &Path) -> Option<DoctorCheck> {
    if !save_dir.is_dir() {
        return None;
    }
    let mtime = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
    let mut cosaves = 0usize;
    let mut stale: Vec<(String, String)> = Vec::new();
    for save in list_dir(save_dir) {
        if !save.is_file() {
            continue;
        }
        let save_name = save
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let lower = save_name.to_ascii_lowercase();
        if lower.ends_with(".fablex")
            || lower.ends_with(".fablex.pending")
            || lower.ends_with(".fablex.unread")
            || lower.ends_with(".tmp")
            || lower.ends_with(".corrupt")
        {
            continue;
        }
        let cosave = fablex_sdk::cosave_path_for_save(&save);
        if !cosave.is_file() {
            continue;
        }
        let cosave_name = cosave
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        cosaves += 1;

        // Prefer v3 header SHA-256 hash verification when bound; fall back to mtime for v1/v2 or
        // unbound co-saves.
        let mismatched = match fablex_sdk::CoSaveStore::read_header_from_file(&cosave) {
            Ok(header) => match header.save_hash {
                Some(expected) => fablex_sdk::hash_file_sha256(&save)
                    .map(|actual| actual != expected)
                    .unwrap_or(false),
                None => mtime(&save)
                    .zip(mtime(&cosave))
                    .is_some_and(|(save_t, cosave_t)| {
                        save_t
                            .duration_since(cosave_t)
                            .is_ok_and(|d| d.as_secs() > COSAVE_SYNC_SLACK_SECS)
                    }),
            },
            Err(_) => mtime(&save)
                .zip(mtime(&cosave))
                .is_some_and(|(save_t, cosave_t)| {
                    save_t
                        .duration_since(cosave_t)
                        .is_ok_and(|d| d.as_secs() > COSAVE_SYNC_SLACK_SECS)
                }),
        };
        if mismatched {
            stale.push((save_name, cosave_name));
        }
    }
    if stale.is_empty() {
        return Some(DoctorCheck::new(
            "cosave_sync",
            Status::Ok,
            format!("Co-saves match their saves ({cosaves} checked)"),
        ));
    }
    stale.sort();
    let mut c = DoctorCheck::new(
        "cosave_sync",
        Status::Warn,
        format!(
            "{} save(s) do not match their FableExt co-save, so mod data in them is from an older point",
            stale.len()
        ),
    )
    .detail("This happens when Steam Cloud brings a save from another PC but not its .fablex co-save, or when the game saved while FableExt was off.");
    for (s, cs) in stale.iter().take(8) {
        c = c.detail(format!("{s} (co-save: {cs})"));
    }
    Some(
        c.fix("Playing on two PCs? Copy the .fablex files along with the saves; Steam Cloud may not sync them.")
            .fix("Otherwise load the save and save again: mods carry on from the older data."),
    )
}

// ---------------------------------------------------------------------------------------
// Logs and crash reports.

/// One line of `_runtime/logs/fablex.jsonl` (only the fields we read).
#[derive(Debug, Deserialize)]
struct LogLine {
    #[serde(default)]
    code: String,
    #[serde(default)]
    level: String,
    #[serde(default)]
    message: String,
    #[serde(default)]
    mods: Vec<String>,
}

/// Reads at most the last `max` bytes of a file, starting at a line boundary.
fn read_tail(path: &Path, max: u64) -> Option<String> {
    let mut f = fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let start = len.saturating_sub(max);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf).into_owned();
    Some(if start > 0 {
        text.split_once('\n')
            .map(|(_, rest)| rest.to_owned())
            .unwrap_or_default()
    } else {
        text
    })
}

fn age_text(path: &Path) -> Option<String> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    let secs = SystemTime::now().duration_since(modified).ok()?.as_secs();
    Some(format_age_secs(secs))
}

fn format_age_secs(secs: u64) -> String {
    match secs {
        0..=119 => "just now".to_owned(),
        120..=7199 => format!("{} minutes ago", secs / 60),
        7200..=172_799 => format!("{} hours ago", secs / 3600),
        _ => format!("{} days ago", secs / 86_400),
    }
}

fn age_from_unix_secs(ts_unix: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    if ts_unix == 0 || ts_unix > now {
        return format!("unix {ts_unix}");
    }
    format_age_secs(now.saturating_sub(ts_unix))
}

/// Parsed one-line proxy breadcrumb (`_runtime/logs/proxy_boot.txt`, `#276`).
#[derive(Debug, Clone, Serialize)]
struct ParsedProxyBreadcrumb {
    ts_unix: u64,
    boot_path: String,
    load_err: u32,
    bootstrap_found: bool,
    bootstrap_rc: String,
    core_path: String,
}

fn parse_proxy_breadcrumb(text: &str) -> Option<ParsedProxyBreadcrumb> {
    let line = text.lines().next()?.trim();
    let (head, core_path) = line.split_once(" core_path=")?;
    let mut ts_unix: Option<u64> = None;
    let mut boot_path: Option<String> = None;
    let mut load_err: Option<u32> = None;
    let mut bootstrap_found: Option<bool> = None;
    let mut bootstrap_rc: Option<String> = None;
    for part in head.split_ascii_whitespace() {
        let (k, v) = part.split_once('=')?;
        match k {
            "ts_unix" => ts_unix = v.parse().ok(),
            "boot_path" => boot_path = Some(v.to_owned()),
            "load_err" => load_err = v.parse().ok(),
            "bootstrap_found" => {
                bootstrap_found = match v {
                    "0" => Some(false),
                    "1" => Some(true),
                    _ => None,
                };
            }
            "bootstrap_rc" => bootstrap_rc = Some(v.to_owned()),
            _ => {}
        }
    }
    Some(ParsedProxyBreadcrumb {
        ts_unix: ts_unix?,
        boot_path: boot_path?,
        load_err: load_err?,
        bootstrap_found: bootstrap_found?,
        bootstrap_rc: bootstrap_rc?,
        core_path: core_path.to_owned(),
    })
}

const fn explain_win32_load_error(code: u32) -> &'static str {
    match code {
        0 => "loaded cleanly",
        2 => "the core DLL file was not found",
        3 => "the folder containing the core DLL was not found",
        5 => "access denied (check folder permissions or antivirus)",
        126 => "a DLL it needs is missing (or fablex_core.dll itself is missing)",
        127 => "a required exported procedure was not found",
        193 => "the file is not a valid 64-bit Windows DLL",
        225 => "removed as malware by antivirus software",
        4551 => "blocked by a Windows code integrity policy such as Smart App Control",
        _ => "Windows refused to load the core DLL",
    }
}

/// Summary of the last completed Stage 1 boot (`_runtime/logs/last_boot.json`, `#276` / `#277`).
#[derive(Debug, Clone, Deserialize, Serialize)]
struct DoctorLastBoot {
    #[serde(default)]
    schema: String,
    #[serde(default)]
    ts_unix: u64,
    #[serde(default)]
    fablex_version: String,
    #[serde(default)]
    fablex_commit: Option<String>,
    #[serde(default)]
    runtime: String,
    #[serde(default)]
    exe: String,
    #[serde(default)]
    game_version: Option<String>,
    #[serde(default)]
    stage1_trigger: String,
    #[serde(default)]
    safe_mode: String,
    #[serde(default)]
    boot_loop_guarded: bool,
    #[serde(default)]
    boot_loop_unfinished_starts: u32,
    #[serde(default)]
    loaded_mods: Vec<String>,
    #[serde(default)]
    disabled_mods: BTreeMap<String, Vec<String>>,
}

/// Returns the blamed mod ID from the newest crash report zip, if any (`#277`).
fn latest_crash_blamed_mod(mods_dir: &Path) -> Option<String> {
    let dir = mods_dir.join("_runtime").join("crash_reports");
    let mut zips: Vec<(SystemTime, PathBuf)> = list_dir(&dir)
        .into_iter()
        .filter(|p| {
            let n = file_name_lower(p);
            p.is_file() && n.starts_with("crash_report_") && n.ends_with(".zip")
        })
        .map(|p| {
            let t = fs::metadata(&p)
                .and_then(|m| m.modified())
                .unwrap_or(UNIX_EPOCH);
            (t, p)
        })
        .collect();
    zips.sort_by_key(|z| std::cmp::Reverse(z.0));
    zips.first()
        .and_then(|(_, zip)| read_attribution(zip).1)
        .filter(|m| !m.is_empty())
}

/// Reads `_runtime/logs/proxy_boot.txt` and `_runtime/logs/last_boot.json` (`#276`, `#277`).
fn check_boot_status(
    mods_dir: &Path,
) -> (
    Option<DoctorCheck>,
    Option<serde_json::Value>,
    Option<serde_json::Value>,
) {
    let logs_dir = mods_dir.join("_runtime").join("logs");
    let proxy_path = logs_dir.join("proxy_boot.txt");
    let last_boot_path = logs_dir.join("last_boot.json");

    let proxy_bc = fs::read_to_string(&proxy_path)
        .ok()
        .and_then(|raw| parse_proxy_breadcrumb(&raw));
    let last_boot = fs::read_to_string(&last_boot_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<DoctorLastBoot>(&raw).ok());

    let proxy_val = proxy_bc.as_ref().and_then(|p| serde_json::to_value(p).ok());
    let last_val = last_boot
        .as_ref()
        .and_then(|l| serde_json::to_value(l).ok());

    let Some(check) = build_boot_status_check(mods_dir, proxy_bc.as_ref(), last_boot.as_ref())
    else {
        return (None, proxy_val, last_val);
    };
    (Some(check), proxy_val, last_val)
}

fn build_boot_status_check(
    mods_dir: &Path,
    proxy_bc: Option<&ParsedProxyBreadcrumb>,
    last_boot: Option<&DoctorLastBoot>,
) -> Option<DoctorCheck> {
    if proxy_bc.is_none() && last_boot.is_none() {
        return None;
    }

    if let Some(bc) = proxy_bc {
        let rc_failed =
            bc.bootstrap_rc == "running" || (bc.bootstrap_rc != "0" && bc.bootstrap_rc != "none");
        let newer_than_last_boot = match last_boot {
            None => true,
            Some(lb) => bc.ts_unix > lb.ts_unix,
        };
        if bc.load_err != 0 || !bc.bootstrap_found || rc_failed || newer_than_last_boot {
            let mut c = DoctorCheck::new(
                "boot_status",
                Status::Fail,
                "The proxy ran but the core did not start",
            )
            .detail(format!(
                "Proxy tried: {} (path: {}, {}).",
                bc.core_path,
                bc.boot_path,
                age_from_unix_secs(bc.ts_unix)
            ));
            if bc.load_err != 0 {
                c = c.detail(format!(
                    "Windows error {}: {}.",
                    bc.load_err,
                    explain_win32_load_error(bc.load_err)
                ));
                match bc.load_err {
                    126 | 2 | 3 => {
                        c = c
                            .fix("Reinstall the FableExt runtime archive so FableExtMods/_bin/fablex_core.dll is present.")
                            .fix("Check whether antivirus removed fablex_core.dll or a dependency is missing.");
                    }
                    5 | 225 => {
                        c = c.fix("Check your antivirus quarantine (Windows Security > Protection history), restore fablex_core.dll, and add an exclusion for the game folder.");
                    }
                    4551 => {
                        c = c.fix("Windows Smart App Control or a code integrity policy blocked the unsigned DLL; see docs/getting-started/verifying-downloads.");
                    }
                    _ => {
                        c = c.fix("Reinstall FableExt and check Windows Event Viewer or antivirus logs for the blocked DLL.");
                    }
                }
            } else if !bc.bootstrap_found {
                c = c
                    .detail("fablex_core.dll loaded, but the fablex_bootstrap export was not found.")
                    .fix("Reinstall the matching FableExt runtime archive so version.dll and fablex_core.dll come from the same release.");
            } else if bc.bootstrap_rc == "running" {
                c = c
                    .detail("fablex_bootstrap started but never returned (the process exited or crashed during Stage 0).")
                    .fix("Check crash reports below and try Start-FableExt-SafeMode.cmd.");
            } else if rc_failed {
                c = c
                    .detail(format!(
                        "fablex_bootstrap returned error code {}.",
                        bc.bootstrap_rc
                    ))
                    .fix(
                        "Check the log check below for the FX code explaining why Stage 0 stopped.",
                    );
            } else {
                c = c
                    .detail("The proxy ran more recently than last_boot.json, so Stage 1 did not finish.")
                    .fix("Start the game to the title screen, or check crash reports below if the game closed during startup.");
            }
            if let Some(lb) = last_boot {
                c = c.detail(format!(
                    "Previous successful start: {} (FableExt {}, runtime {}).",
                    age_from_unix_secs(lb.ts_unix),
                    lb.fablex_version,
                    lb.runtime
                ));
            }
            return Some(c);
        }
    }

    let lb = last_boot?;
    let when = age_from_unix_secs(lb.ts_unix);
    let commit_suffix = lb
        .fablex_commit
        .as_deref()
        .map(|sha| format!(" ({sha})"))
        .unwrap_or_default();

    if lb.boot_loop_guarded {
        let mut c = DoctorCheck::new(
            "boot_status",
            Status::Warn,
            "FableExt started without native mods because the last starts did not finish",
        )
        .code("FX-W080")
        .detail(format!(
            "Last start: {when} (unix {}), FableExt {}{commit_suffix}, runtime {}.",
            lb.ts_unix, lb.fablex_version, lb.runtime
        ))
        .detail(format!(
            "{} consecutive previous start(s) did not finish before the first frame.",
            lb.boot_loop_unfinished_starts
        ));
        if let Some(blamed) = latest_crash_blamed_mod(mods_dir) {
            c = c
                .detail(format!("Latest crash report blamed mod: {blamed}."))
                .fix(format!(
                    "Disable or update '{blamed}', then start the game once to clear the guard automatically."
                ));
        } else {
            c = c.fix("Disable recently added native (DLL) mods, or run `fablex bisect`, then start the game cleanly to clear the guard.");
        }
        return Some(c);
    }

    if !lb.safe_mode.is_empty() && lb.safe_mode != "off" {
        return Some(
            DoctorCheck::new(
                "boot_status",
                Status::Info,
                format!("Last start ({when}) ran in boot safe mode ({})", lb.safe_mode),
            )
            .code("FX-W081")
            .detail(format!(
                "FableExt {}{commit_suffix}, runtime {}, {} mod(s) loaded.",
                lb.fablex_version,
                lb.runtime,
                lb.loaded_mods.len()
            ))
            .fix("To load mods normally again, remove `safe_mode` under `[boot]` in FableExtMods/_config/fablex.toml (Start-FableExt-SafeMode.cmd clears itself automatically)."),
        );
    }

    let mut c = DoctorCheck::new(
        "boot_status",
        Status::Ok,
        format!(
            "Last successful start: {when} (FableExt {}{commit_suffix}, runtime {}, {} mod(s) loaded)",
            lb.fablex_version,
            lb.runtime,
            lb.loaded_mods.len()
        ),
    )
    .detail(format!(
        "Timestamp: unix {}, exe: {}, trigger: {}.",
        lb.ts_unix, lb.exe, lb.stage1_trigger
    ));
    if !lb.disabled_mods.is_empty() {
        let summary: Vec<String> = lb
            .disabled_mods
            .iter()
            .map(|(m, codes)| format!("{m} ({})", codes.join(", ")))
            .collect();
        c = c.detail(format!(
            "Disabled mods on last start: {}.",
            summary.join("; ")
        ));
    }
    Some(c)
}

fn check_logs(mods_dir: &Path, proxy_ok: bool) -> DoctorCheck {
    let log = mods_dir.join("_runtime").join("logs").join("fablex.jsonl");
    let Some(text) = read_tail(&log, 512 * 1024) else {
        let mut c = DoctorCheck::new(
            "logs",
            if proxy_ok { Status::Warn } else { Status::Info },
            "FableExt has not written a log yet",
        )
        .detail(format!("Expected: {}", rel(mods_dir, &log)));
        if proxy_ok {
            c = c
                .detail("If you have started the game since installing FableExt, it did not load.")
                .fix("Start the game once (from Steam, or from MO2 / Vortex if you use one), then run the doctor again.")
                .fix("Steam Deck / Linux: add WINEDLLOVERRIDES=\"version=n,b\" %command% to the game's launch options.")
                .fix("Check that your antivirus did not block version.dll or fablex_core.dll when the game started.");
        }
        return c;
    };
    let lines: Vec<LogLine> = text
        .lines()
        .filter_map(|l| serde_json::from_str::<LogLine>(l).ok())
        .collect();
    let start = lines.iter().rposition(|l| l.code == "FX-I001").unwrap_or(0);
    let session = &lines[start..];
    let has = |code: &str| session.iter().any(|l| l.code == code);
    let when = age_text(&log).unwrap_or_else(|| "at an unknown time".to_owned());

    let mut problems: BTreeMap<String, (String, Vec<String>, usize)> = BTreeMap::new();
    for l in session {
        let level = l.level.to_ascii_lowercase();
        let is_problem = level == "error" || level.starts_with("warn");
        if !is_problem || l.code == "FX-E310" || l.code == "FX-W503" {
            continue;
        }
        let e = problems
            .entry(l.code.clone())
            .or_insert_with(|| (level.clone(), Vec::new(), 0));
        e.2 += 1;
        for m in &l.mods {
            if !e.1.contains(m) {
                e.1.push(m.clone());
            }
        }
        if e.1.is_empty() && e.2 == 1 && !l.message.is_empty() {
            e.1.push(l.message.chars().take(120).collect());
        }
    }

    let stage = if has("FX-I004") {
        "the game world loaded with mods running"
    } else if has("FX-I003") {
        "mods loaded (stage 1), but the world-ready event has not fired yet"
    } else if has("FX-I001") {
        "stage 0 only: FableExt started but mods never fully loaded"
    } else {
        "no start line found"
    };
    let blocked = ["FX-E501", "FX-E502", "FX-E503", "FX-E504", "FX-W001"]
        .iter()
        .find(|c| problems.contains_key(**c));

    let any_error = problems.values().any(|(lvl, _, _)| lvl == "error");
    let status = if blocked.is_some() || any_error {
        Status::Fail
    } else if !problems.is_empty() || !has("FX-I003") {
        Status::Warn
    } else {
        Status::Ok
    };
    let title = match (status, blocked) {
        (_, Some(code)) => format!(
            "Last game start ({when}): FableExt stayed off ({})",
            codes::lookup(code).map_or(*code, |h| h.title)
        ),
        (Status::Ok, _) => format!("Last game start ({when}): FableExt ran normally"),
        _ => format!(
            "Last game start ({when}): {} problem(s) in the log",
            problems.len()
        ),
    };
    let mut c = DoctorCheck::new("logs", status, title).detail(format!("Got as far as: {stage}."));
    for (code, (_, about, count)) in &problems {
        let plain = codes::lookup(code).map_or("unknown code", |h| h.title);
        let times = if *count > 1 {
            format!(" (x{count})")
        } else {
            String::new()
        };
        let about = if about.is_empty() {
            String::new()
        } else {
            format!(" [{}]", about.join(", "))
        };
        c = c.detail(format!("{code}{times}{about}: {plain}"));
        if let Some(step) = codes::lookup(code).and_then(|h| h.player_steps.first()) {
            c = c.fix(format!("{code}: {step}"));
        }
        c = c.code(code);
    }
    if status != Status::Ok && blocked.is_none() && !has("FX-I003") && has("FX-I001") {
        c = c.fix("If the game is still on the title screen this is normal. If it closed or froze, check the crash reports below and try without other overlays.");
    }
    c.detail(format!("Full log: {}", rel(mods_dir, &log)))
}

/// Reads `"component": "fablex-timing"` lines from the last session in `fablex.jsonl` (`#291`).
fn check_startup_timings(mods_dir: &Path) -> Option<DoctorCheck> {
    let log = mods_dir.join("_runtime").join("logs").join("fablex.jsonl");
    let text = read_tail(&log, 512 * 1024)?;
    let parsed: Vec<serde_json::Value> = text
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .collect();
    let start = parsed
        .iter()
        .rposition(|v| v.get("code").and_then(serde_json::Value::as_str) == Some("FX-I001"))
        .unwrap_or(0);
    let session = &parsed[start..];

    let mut steps: Vec<(String, Option<String>, f64)> = Vec::new();
    let mut total_ms: Option<f64> = None;
    for v in session {
        if v.get("component").and_then(serde_json::Value::as_str) != Some("fablex-timing") {
            continue;
        }
        let Some(step) = v.get("step").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let Some(elapsed_ms) = v.get("elapsed_ms").and_then(serde_json::Value::as_f64) else {
            continue;
        };
        let mod_id = v
            .get("mod_id")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        if step == "boot.to_first_frame" {
            total_ms = Some(elapsed_ms);
        }
        steps.push((step.to_owned(), mod_id, elapsed_ms));
    }
    if steps.is_empty() {
        return None;
    }

    let title = match total_ms {
        Some(ms) => format!("Last run startup timing: {ms:.1} ms to first frame"),
        None => format!("Last run startup timing ({} step(s) recorded)", steps.len()),
    };
    let mut c = DoctorCheck::new("startup_timings", Status::Info, title);
    for (step, mod_id, ms) in &steps {
        match mod_id {
            Some(m) => c = c.detail(format!("{step} ({m}): {ms:.2} ms")),
            None => c = c.detail(format!("{step}: {ms:.2} ms")),
        }
    }
    Some(c)
}

fn check_crash_reports(mods_dir: &Path) -> DoctorCheck {
    let dir = mods_dir.join("_runtime").join("crash_reports");
    let mut zips: Vec<(SystemTime, PathBuf)> = list_dir(&dir)
        .into_iter()
        .filter(|p| {
            let n = file_name_lower(p);
            p.is_file() && n.starts_with("crash_report_") && n.ends_with(".zip")
        })
        .map(|p| {
            let t = fs::metadata(&p)
                .and_then(|m| m.modified())
                .unwrap_or(UNIX_EPOCH);
            (t, p)
        })
        .collect();
    if zips.is_empty() {
        return DoctorCheck::new("crash_reports", Status::Ok, "No crash reports");
    }
    zips.sort_by_key(|z| std::cmp::Reverse(z.0));
    let recent = zips
        .iter()
        .filter(|(t, _)| {
            SystemTime::now()
                .duration_since(*t)
                .map_or(true, |d| d.as_secs() < 7 * 86_400)
        })
        .count();
    let mut c = DoctorCheck::new(
        "crash_reports",
        if recent > 0 {
            Status::Warn
        } else {
            Status::Info
        },
        format!(
            "{} crash report(s), {recent} from the last 7 days",
            zips.len()
        ),
    );
    let mut blamed = BTreeSet::new();
    for (_, zip) in zips.iter().take(3) {
        let (code, mod_id) = read_attribution(zip);
        let who = mod_id.clone().unwrap_or_else(|| "no mod named".to_owned());
        c = c.detail(format!(
            "{} ({}): {} [{}]",
            exe_label(Some(zip)),
            age_text(zip).unwrap_or_default(),
            code.clone().unwrap_or_else(|| "crash".to_owned()),
            who
        ));
        if let Some(m) = mod_id.filter(|m| !m.is_empty()) {
            blamed.insert(m);
        }
        if let Some(code) = code {
            c = c.code(&code);
        }
    }
    if !blamed.is_empty() {
        c = c.fix(format!(
            "Disable the mod(s) named: {}, and send the newest crash_report zip to their author.",
            blamed.into_iter().collect::<Vec<_>>().join(", ")
        ));
    } else {
        c = c.fix("Send the newest crash_report zip with your bug report.");
    }
    c.fix(format!(
        "Once dealt with, move old reports into {}/acknowledged/ so they stop showing here.",
        rel(mods_dir, &dir)
    ))
}

fn read_attribution(zip_path: &Path) -> (Option<String>, Option<String>) {
    let Ok(file) = fs::File::open(zip_path) else {
        return (None, None);
    };
    let Ok(mut archive) = zip::ZipArchive::new(file) else {
        return (None, None);
    };
    let Ok(entry) = archive.by_name("attribution.json") else {
        return (None, None);
    };
    let mut raw = String::new();
    if entry.take(1 << 20).read_to_string(&mut raw).is_err() {
        return (None, None);
    }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return (None, None);
    };
    let s = |k: &str| {
        v.get(k)
            .and_then(|x| x.as_str())
            .map(str::to_owned)
            .filter(|x| !x.is_empty())
    };
    // FableExt's own reports name the mod in `mod_id`; Sledgehammer's (on
    // `[core] runtime = "sledgehammer"`) in `owner`.
    let owner = s("mod_id")
        .or_else(|| s("owner"))
        .filter(|m| m != "unknown");
    (s("error_code").or_else(|| s("code")), owner)
}

#[derive(Debug, Deserialize)]
struct DoctorAssetStrikesFile {
    schema: String,
    #[serde(default)]
    files: BTreeMap<String, DoctorAssetStrikeEntry>,
}

#[derive(Debug, Deserialize)]
struct DoctorAssetStrikeEntry {
    mod_id: String,
    vpath: String,
    consecutive_crashes: u32,
    disabled: bool,
}

fn check_asset_strikes(mods_dir: &Path, reset: bool) -> Option<DoctorCheck> {
    let path = mods_dir.join("_runtime").join("asset_strikes.json");
    if reset {
        if path.is_file() {
            return match fs::remove_file(&path) {
                Ok(()) => Some(
                    DoctorCheck::new(
                        "asset_strikes",
                        Status::Ok,
                        "Cleared asset crash strikes; previously disabled files will load again on the next launch",
                    )
                    .detail(format!("Removed {}", rel(mods_dir, &path))),
                ),
                Err(e) => Some(
                    DoctorCheck::new(
                        "asset_strikes",
                        Status::Fail,
                        format!("Could not reset asset strikes: {e}"),
                    )
                    .detail(format!("File: {}", path.display())),
                ),
            };
        }
        return Some(DoctorCheck::new(
            "asset_strikes",
            Status::Ok,
            "No asset strikes were recorded",
        ));
    }

    let raw = fs::read_to_string(&path).ok()?;
    let parsed: DoctorAssetStrikesFile = serde_json::from_str(&raw).ok()?;
    if parsed.schema != "fablex.asset-strikes/1" {
        return None;
    }
    let disabled: Vec<&DoctorAssetStrikeEntry> =
        parsed.files.values().filter(|e| e.disabled).collect();
    if disabled.is_empty() {
        return None;
    }
    let mut c = DoctorCheck::new(
        "asset_strikes",
        Status::Warn,
        format!(
            "{} suspected asset file(s) disabled after repeated crashes",
            disabled.len()
        ),
    )
    .code("FX-W431");
    for entry in disabled {
        c = c.detail(format!(
            "{} (mod '{}'): suspected after {} consecutive crashes",
            entry.vpath, entry.mod_id, entry.consecutive_crashes
        ));
    }
    Some(
        c.fix("Update or remove the mod whose asset is listed above (a changed file clears its strikes automatically).")
            .fix("Or re-enable every disabled file with: fablex doctor --reset-asset-strikes"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sha256sums() {
        let h = "a".repeat(64);
        let text = format!("{h}  version.dll\n{h} *FableExtMods/_bin/fablex_core.dll\nbad line\n");
        let sums = parse_sums(&text);
        assert_eq!(sums.len(), 2);
        assert_eq!(sums[1].1, "FableExtMods/_bin/fablex_core.dll");
    }

    #[test]
    fn reserved_entries_are_not_mods() {
        assert!(is_reserved_mods_entry("_bin"));
        assert!(is_reserved_mods_entry("_selftest"));
        assert!(is_reserved_mods_entry("licenses"));
        assert!(!is_reserved_mods_entry("my_mod"));
    }

    #[test]
    fn status_ordering_puts_fail_last() {
        assert!(
            Status::Fail > Status::Warn && Status::Warn > Status::Info && Status::Info > Status::Ok
        );
    }
}
