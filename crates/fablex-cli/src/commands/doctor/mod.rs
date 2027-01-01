//! `fablex doctor`: explains, in plain words, why a player's FableExt install is not working.
//!
//! [`run_doctor`] initializes missing settings and optionally resets asset strikes.
//! Pass `--read-only` or call [`inspect_install`] to leave the installation untouched.
//! Neither path starts the game or sends data. Each check produces a [`DoctorCheck`],
//! and `--json` prints the whole [`DoctorReport`] for automated checks.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use fablex_scene::config_keys::{unknown_settings, UnknownSetting};
use fablex_scene::safety_config::{read_config_text, SafetySwitches};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub mod bundle;
mod evidence;
pub mod safe_mode;

use crate::cli::{DoctorArgs, ModManager};
use crate::codes;

use evidence::{build_support, detect_platform, find_game_exe, GameExe};
pub use evidence::{BuildSupport, ExeEvidence, InstallEvidence, Platform};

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
    "optiscaler.dll",
    "specialk64.dll",
    "sl.interposer.dll",
    "nvngx_dlssg.dll",
];

/// Folders in `FableExtMods/` that belong to FableExt itself, not to a mod.
fn is_reserved_mods_entry(name: &str) -> bool {
    name.starts_with('_') || name.starts_with('.') || fablex_scene::solver::is_license_folder(name)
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
    /// What was found out about the game itself, whatever the checks say.
    #[serde(default)]
    pub install: InstallEvidence,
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
    if args.request_safe_mode {
        let mods_dir = safe_mode::resolve_safe_mode_mods_dir(args)?;
        safe_mode::request_safe_mode_once(&mods_dir)?;
        return Ok(true);
    }

    let opts = DoctorOptions {
        game_dir: args.game_dir.clone(),
        mods_dir: args.mods_dir.clone(),
        exe: args.exe.clone(),
        mod_manager: args.mod_manager,
        no_hash: args.no_hash,
        reset_asset_strikes: args.reset_asset_strikes,
    };
    let report = if args.read_only {
        inspect_install(&opts)
    } else {
        run_doctor(&opts)
    };

    if let Some(ref bundle_arg) = args.bundle {
        let game_dir_path = report.game_dir.as_deref().map(PathBuf::from);
        let mods_dir_path = args
            .mods_dir
            .clone()
            .or_else(|| game_dir_path.as_ref().map(|g| g.join("FableExtMods")));
        let out_path = if bundle_arg.as_os_str().is_empty() {
            bundle::default_bundle_path(mods_dir_path.as_deref())
        } else {
            bundle_arg.clone()
        };
        let created = bundle::create_bug_bundle(
            &report,
            mods_dir_path.as_deref(),
            game_dir_path.as_deref(),
            &out_path,
        )?;
        if args.json {
            let envelope = serde_json::json!({
                "bundle_path": created.zip_path.display().to_string(),
                "included_files": created.included_files,
                "excludes_crash_dmp": true,
                "report": report,
            });
            let json = serde_json::to_string_pretty(&envelope)
                .map_err(|e| format!("failed to serialize doctor bundle report: {e}"))?;
            println!("{json}");
        } else {
            print!("{}", format_report_text(&report));
            println!();
            println!(
                "Privacy-safe bug bundle written to: {}",
                created.zip_path.display()
            );
            println!(
                "Included {} file(s) ({}); crash.dmp excluded and user profile paths redacted.",
                created.included_files.len(),
                created.included_files.join(", ")
            );
        }
        return Ok(report.ok);
    }

    if args.json {
        let json = serde_json::to_string_pretty(&report)
            .map_err(|e| format!("failed to serialize doctor report: {e}"))?;
        println!("{json}");
    } else {
        print!("{}", format_report_text(&report));
    }
    Ok(report.ok)
}

/// Run the CLI checks, initializing missing settings and honoring an explicit strike reset.
#[must_use]
pub fn run_doctor(opts: &DoctorOptions) -> DoctorReport {
    run_checks(opts, true)
}

/// Run the same checks without writing files. Ignores [`DoctorOptions::reset_asset_strikes`].
#[must_use]
pub fn inspect_install(opts: &DoctorOptions) -> DoctorReport {
    run_checks(opts, false)
}

fn run_checks(opts: &DoctorOptions, allow_writes: bool) -> DoctorReport {
    let mut checks = Vec::new();
    let manager = opts.mod_manager.unwrap_or(ModManager::Auto);

    let Some(game_dir) = resolve_game_dir(opts.game_dir.as_deref()) else {
        checks.push(
            DoctorCheck::new("game_dir", Status::Fail, "Could not find the game folder")
                .detail("Looked for a FableExtMods folder next to this program, in the current folder and one level up.")
                .fix("Run it again and say where the game is: fablex doctor --game-dir \"<the folder that has the game's .exe>\"")
                .fix("Or double-click Run-FableExt-Doctor.cmd inside FableExtMods."),
        );
        return finish(
            None,
            None,
            None,
            None,
            InstallEvidence::default(),
            None,
            None,
            checks,
        );
    };
    let mods_dir = opts
        .mods_dir
        .clone()
        .unwrap_or_else(|| game_dir.join("FableExtMods"));

    // Create `_config/fablex.toml` once from built-in defaults if missing so the docs'
    // "edit fablex.toml" steps work even before the first game launch (#288).
    let write_problem = (allow_writes && mods_dir.is_dir())
        .then(|| check_can_write(&mods_dir))
        .flatten();
    let created_config = if allow_writes && mods_dir.is_dir() {
        fablex_scene::ensure_default_fablex_toml(&mods_dir).unwrap_or(false)
    } else {
        false
    };
    let config = RuntimeConfig::load(&mods_dir);
    let mut found = find_game_exe(&game_dir, opts.exe.as_deref(), &config);
    let exe = found.path.clone();
    let identity = exe
        .as_ref()
        .filter(|_| {
            matches!(
                found.evidence,
                ExeEvidence::Likely | ExeEvidence::Unconfirmed
            )
        })
        .map(|e| probe_exe(e, &mods_dir, opts.no_hash));
    let build = build_support(&mods_dir, identity.as_ref());
    if build == BuildSupport::Listed {
        found.evidence = ExeEvidence::Verified;
        found.others.clear();
    }
    let (platform, platform_evidence) = detect_platform(&game_dir, exe.as_ref());

    checks.push(check_game_folder(&game_dir, &mods_dir, &found));
    if let Some(c) = write_problem {
        checks.push(c);
    }
    checks.push(check_store_build(platform, &platform_evidence));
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
    checks.push(check_id_table(
        &mods_dir,
        identity.as_ref(),
        opts.no_hash,
        found.evidence,
    ));
    if let Some(c) = check_anti_cheat(&game_dir) {
        checks.push(c);
    }
    if let Some(c) = check_other_wrappers(&game_dir) {
        checks.push(c);
    }
    checks.push(check_mod_layout(&game_dir, &mods_dir));
    checks.push(check_mod_manager(&game_dir, &mods_dir, manager));
    if let Some(c) = check_load_order(&mods_dir, manager) {
        checks.push(c);
    }
    checks.push(check_mods(
        &mods_dir,
        identity.as_ref().and_then(|i| i.version.as_deref()),
        manager,
    ));
    checks.push(check_native_mods(&mods_dir, manager));
    if let Some(c) = check_native_dll_deps(&game_dir, &mods_dir, manager) {
        checks.push(c);
    }
    if let Some(c) = check_cosave_sync(&mods_dir) {
        checks.push(c);
    }
    let (boot_check, proxy_boot_val, last_boot_val) = check_boot_status(&mods_dir);
    if let Some(c) = boot_check {
        checks.push(c);
    }
    checks.push(check_logs(&mods_dir, proxy_ok));
    if let Some(c) = check_startup_times(&mods_dir) {
        checks.push(c);
    }
    checks.push(check_crash_reports(&mods_dir));
    if let Some(c) = check_asset_strikes(&mods_dir, allow_writes && opts.reset_asset_strikes) {
        checks.push(c);
    }
    if let Some(c) = check_plugin_crashes(&mods_dir) {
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
        InstallEvidence {
            exe: found.evidence,
            platform,
            build,
            other_candidates: found.others,
        },
        proxy_boot_val,
        last_boot_val,
        checks,
    )
}

#[allow(clippy::too_many_arguments)]
fn finish(
    game_dir: Option<String>,
    mods_dir: Option<String>,
    game_exe: Option<String>,
    game_version: Option<String>,
    install: InstallEvidence,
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
        install,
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
        let mut notes = Vec::new();
        if let Some(v) = &report.game_version {
            notes.push(format!("version {v}"));
        }
        match report.install.exe {
            ExeEvidence::Unconfirmed => notes.push("not confirmed to be the game".to_owned()),
            ExeEvidence::NotAProgram => notes.push("not a working program".to_owned()),
            ExeEvidence::Missing => notes.push("not found".to_owned()),
            ExeEvidence::Likely | ExeEvidence::Verified => {}
        }
        if notes.is_empty() {
            out.push_str(&format!("Game:        {name}\n"));
        } else {
            out.push_str(&format!("Game:        {name} ({})\n", notes.join(", ")));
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
        let bin = exe.parent();
        if let Some(bin) = bin.filter(|b| is_named(b, "_bin")) {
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
            p.is_file()
                && n.ends_with(".exe")
                && !HELPER_EXES.contains(&n.as_str())
                && !fablex_scene::safety_config::is_crash_reporter_exe(&n)
        })
        .collect()
}

fn exe_label(exe: Option<&PathBuf>) -> String {
    exe.and_then(|e| e.file_name()).map_or_else(
        || "the game's .exe".to_owned(),
        |n| n.to_string_lossy().into_owned(),
    )
}

fn check_game_folder(game_dir: &Path, mods_dir: &Path, found: &GameExe) -> DoctorCheck {
    if !game_dir.is_dir() {
        return DoctorCheck::new("game_dir", Status::Fail, "The game folder does not exist")
            .detail(format!("Checked: {}", game_dir.display()))
            .fix("Pass the folder that has the game's .exe: fablex doctor --game-dir \"<path>\"");
    }
    let name = exe_label(found.path.as_ref());
    let mut check = match (&found.path, found.evidence) {
        (Some(_), ExeEvidence::Verified) => {
            DoctorCheck::new("game_dir", Status::Ok, format!("Found the game: {name}"))
                .detail("FableExt's game-code table lists this exact file.")
        }
        (Some(_), ExeEvidence::Likely) => DoctorCheck::new(
            "game_dir",
            Status::Ok,
            format!("{name} looks like the game"),
        )
        .detail("Picked by its name. FableExt's game-code table does not confirm this exact file."),
        (Some(_), ExeEvidence::Unconfirmed) => {
            let mut c = DoctorCheck::new(
                "game_dir",
                Status::Warn,
                format!("Could not tell which program here is the game; guessed {name}"),
            )
            .detail(format!("Checked: {}", game_dir.display()));
            if !found.others.is_empty() {
                c = c.detail(format!("Also here: {}", found.others.join(", ")));
            }
            c.fix("If that is the wrong program, name the right one: fablex doctor --exe \"<the game's .exe>\"")
                .fix("If the game is not in this folder, FableExt was put in the wrong place. In Steam, right-click Fable > Manage > Browse local files to find the right one.")
        }
        (Some(_), ExeEvidence::NotAProgram) => DoctorCheck::new(
            "game_dir",
            Status::Fail,
            format!("{name} is not a working Windows program"),
        )
        .detail(format!("Checked: {}", game_dir.display()))
        .detail("The file is empty, damaged, or something else with an .exe name.")
        .fix("If this is the game's folder, let Steam repair it: right-click Fable > Properties > Installed Files > Verify integrity of game files.")
        .fix("Otherwise point the doctor at the game: fablex doctor --game-dir \"<path>\""),
        (Some(_), ExeEvidence::Missing) => DoctorCheck::new(
            "game_dir",
            Status::Fail,
            format!("{name} is not in the game folder"),
        )
        .detail(format!("Checked: {}", game_dir.display())),
        (None, _) => {
            let mut c = DoctorCheck::new(
                "game_dir",
                Status::Fail,
                "There is no game .exe in this folder",
            )
            .detail(format!("Checked: {}", game_dir.display()));
            if let Some(above) = find_exe_above(game_dir) {
                let exe = exe_label(Some(&above));
                let game = above.parent().unwrap_or(game_dir).display().to_string();
                c = c
                    .detail(format!("Found {exe} further up, in {game}."))
                    .fix(format!("FableExt was unzipped into a folder of its own. Move version.dll and the FableExtMods folder into {game}, next to {exe}."));
            } else if let Some(sub) = find_exe_below(game_dir) {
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

/// The game's `.exe` in one of the two folders above `dir`, when FableExt sits too deep.
fn find_exe_above(dir: &Path) -> Option<PathBuf> {
    dir.ancestors().skip(1).take(2).find_map(|up| {
        exe_candidates(up)
            .into_iter()
            .find(|p| file_name_lower(p).contains("fable"))
    })
}

/// `Some` when files cannot be created in `FableExtMods`. FableExt then stops while it starts,
/// and it cannot write a log that says so.
fn check_can_write(mods_dir: &Path) -> Option<DoctorCheck> {
    let runtime = mods_dir.join("_runtime");
    let probe = runtime.join(format!(".doctor-write-test-{}", std::process::id()));
    let err = fs::create_dir_all(&runtime)
        .and_then(|()| fs::write(&probe, b"test"))
        .err();
    let _ = fs::remove_file(&probe);
    let err = err?;
    Some(
        DoctorCheck::new(
            "write_access",
            Status::Fail,
            "FableExt cannot write to its own folder, so it cannot start",
        )
        .detail(format!("Could not create a file in {}: {err}", runtime.display()))
        .fix("In Windows Security > Virus & threat protection > Ransomware protection, open \"Allow an app through Controlled folder access\" and add the game.")
        .fix("Right-click the game folder > Properties, clear \"Read-only\" and apply it to everything inside.")
        .fix("If the game is in a folder Windows protects, move it: in Steam, right-click Fable > Properties > Installed Files > Move install folder."),
    )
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

fn check_store_build(platform: Platform, evidence: &str) -> DoctorCheck {
    match platform {
        Platform::Store => DoctorCheck::new(
            "store_build",
            Status::Fail,
            "This is the Microsoft Store / Game Pass version, which FableExt does not support",
        )
        .detail(evidence)
        .fix("Use the Steam version of the game.")
        .code("FX-E502"),
        Platform::Steam => DoctorCheck::new(
            "store_build",
            Status::Ok,
            "Steam (not Store / Game Pass) install",
        )
        .detail(evidence),
        Platform::Unknown => DoctorCheck::new(
            "store_build",
            Status::Info,
            "Could not tell where this copy of the game came from",
        )
        .detail(evidence)
        .detail("FableExt supports the Steam version only. Nothing to do if this is it."),
    }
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
    match size(&watch) {
        Some(0) => {
            c.status = c.status.max(Status::Warn);
            if c.status == Status::Warn {
                c.title =
                    "fablex-crashwatch.exe is empty (0 bytes); falling back to built-in crash reports"
                        .to_owned();
            }
            c = c
                .detail("FableExtMods/_bin/fablex-crashwatch.exe is 0 bytes (antivirus may have emptied it).")
                .fix("Re-extract the optional Diagnostics & Crash Watcher zip, or delete the empty file to use built-in in-process crash reports.");
        }
        Some(_) => {}
        None => {
            c = c.detail(
                "Optional out-of-process crash watcher (fablex-crashwatch.exe) is not installed; built-in in-process crash reporting is active.",
            );
        }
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
    let mut sums = Vec::new();
    for file_name in ["SHA256SUMS.txt", "SHA256SUMS-diagnostics.txt"] {
        if let Ok(text) = fs::read_to_string(mods_dir.join(file_name)) {
            sums.extend(parse_sums(&text));
        }
    }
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
        .fix("Extract the same runtime (or diagnostics) zip again over the game folder, replacing all files."),
    )
}

// ---------------------------------------------------------------------------------------
// Config.

#[derive(Debug, Default)]
struct RuntimeConfig {
    exists: bool,
    parse_error: Option<String>,
    unknown_settings: Vec<UnknownSetting>,
    allowed_exes: Option<Vec<String>>,
    safety: SafetySwitches,
    selftest: bool,
}

impl RuntimeConfig {
    fn load(mods_dir: &Path) -> Self {
        if !mods_dir.join("_config").join("fablex.toml").is_file() {
            return Self::default();
        }
        // The kill switch is read the way the runtime reads it, so both always agree.
        let raw = read_config_text(mods_dir);
        let mut cfg = Self {
            exists: true,
            safety: SafetySwitches::from_toml_str(&raw),
            ..Self::default()
        };
        match toml::from_str::<toml::Value>(&raw) {
            Err(e) => cfg.parse_error = Some(e.to_string().lines().next().unwrap_or("").to_owned()),
            Ok(v) => {
                cfg.unknown_settings = unknown_settings(&raw);
                cfg.allowed_exes = v
                    .get("boot")
                    .and_then(|b| b.get("allowed_exes"))
                    .and_then(toml::Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(str::to_owned))
                            .collect()
                    });
                cfg.selftest = v
                    .get("selftest")
                    .and_then(|s| s.get("enabled"))
                    .and_then(toml::Value::as_bool)
                    .unwrap_or(false);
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
        c.title = "_config/fablex.toml has a typo, so FableExt ignores its settings".to_owned();
        c = c
            .detail(err.clone())
            .code("FX-W005")
            .fix("Fix the line above, or delete the file to go back to the defaults.");
    }
    if !cfg.unknown_settings.is_empty() {
        let typo = cfg.unknown_settings.iter().any(|u| u.suggestion.is_some());
        if typo {
            c.status = Status::Warn;
            c.title = "_config/fablex.toml has a misspelled setting, which does nothing".to_owned();
            c = c
                .code("FX-W005")
                .fix("Correct the name on the line above. The file's other settings work.");
        }
        for unknown in &cfg.unknown_settings {
            c = c.detail(unknown.to_string());
        }
    }
    if cfg.safety.kill_switch_invalid {
        c.status = Status::Warn;
        c = c
            .detail("kill_switch under [safety] is not true or false, so it does not switch FableExt off.")
            .fix("Write kill_switch = true (off) or kill_switch = false (on), without quotes.");
    }
    let disable_file = ["DISABLE_FABLEX", "DISABLE_FABLEX.txt"]
        .into_iter()
        .find(|name| mods_dir.join("_config").join(name).exists());
    if cfg.safety.kill_switch || disable_file.is_some() {
        c.status = Status::Fail;
        c.title = "FableExt is switched off by its kill switch".to_owned();
        if let Some(name) = disable_file {
            c = c.fix(format!("Delete FableExtMods\\_config\\{name}."));
        }
        if cfg.safety.kill_switch {
            c = c.fix(
                "Set kill_switch = false under [safety] in FableExtMods\\_config\\fablex.toml.",
            );
        }
        c = c.code("FX-E501");
    }
    if mods_dir.join("_config").join("fablex.toml.txt").exists() {
        if c.status < Status::Warn {
            c.status = Status::Warn;
            c.title =
                "_config/fablex.toml.txt does nothing, because its name ends in .txt".to_owned();
        }
        c = c
            .detail("FableExt reads fablex.toml. Windows adds .txt to new text files and hides it.")
            .fix("In File Explorer, turn on View > Show > File name extensions. Then delete fablex.toml and rename fablex.toml.txt to fablex.toml.");
    }
    if std::env::var("FABLEX_DISABLE").is_ok_and(|v| v == "1") {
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

mod checks;
pub use checks::read_pe_file_version;
use checks::*;
