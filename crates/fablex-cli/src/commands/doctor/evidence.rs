//! What the doctor knows about the install, kept apart from the pass/fail counts: which
//! executable it picked and why, whether that file is a program at all, which shop the game
//! came from, and whether the ID table lists this exact build.
//!
//! Everything here only reads.

use super::*;

/// How sure the doctor is about the game executable.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExeEvidence {
    /// No executable was found, or the named one is not there.
    #[default]
    Missing,
    /// The file is not a Windows program.
    NotAProgram,
    /// A Windows program, but nothing says it is the game.
    Unconfirmed,
    /// Named by the player (`--exe`, `boot.allowed_exes`) or by its file name.
    Likely,
    /// The ID table lists this exact file.
    Verified,
}

/// Which shop the install came from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Platform {
    /// Nothing in the folder or its path says.
    #[default]
    Unknown,
    /// In a Steam library, or Steam's files sit next to the game.
    Steam,
    /// Microsoft Store / Game Pass.
    Store,
}

/// Whether the ID table lists this exact build.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildSupport {
    /// Not compared (no usable executable or table, or `--no-hash`).
    #[default]
    NotChecked,
    /// The table does not list it.
    Unlisted,
    /// The table lists it.
    Listed,
}

/// Evidence about the install (`install` in `fablex doctor --json`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallEvidence {
    /// How sure the executable is the game.
    pub exe: ExeEvidence,
    /// Where the game came from.
    pub platform: Platform,
    /// Whether this build is in the ID table.
    pub build: BuildSupport,
    /// Other programs in the folder that could be the game, when none stands out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other_candidates: Vec<String>,
}

/// The executable the doctor works with.
#[derive(Debug, Clone, Default)]
pub(super) struct GameExe {
    pub(super) path: Option<PathBuf>,
    pub(super) evidence: ExeEvidence,
    /// File names of the other programs, when the pick is a guess between several.
    pub(super) others: Vec<String>,
}

/// `true` when the file starts like a Windows program (DOS header leading to a PE header).
fn is_windows_program(path: &Path) -> bool {
    let read = || -> std::io::Result<bool> {
        let mut file = fs::File::open(path)?;
        let mut dos = [0u8; 64];
        file.read_exact(&mut dos)?;
        if !dos.starts_with(b"MZ") {
            return Ok(false);
        }
        let pe_at = u32::from_le_bytes([dos[60], dos[61], dos[62], dos[63]]);
        file.seek(SeekFrom::Start(u64::from(pe_at)))?;
        let mut sig = [0u8; 4];
        file.read_exact(&mut sig)?;
        Ok(&sig == b"PE\0\0")
    };
    read().unwrap_or(false)
}

/// Picks the game executable: the one the player named, then one named after the game, then
/// the largest program in the folder. Files that are not programs are only picked when there
/// is nothing else, so the report can say what is wrong with them.
pub(super) fn find_game_exe(
    game_dir: &Path,
    explicit: Option<&str>,
    config: &RuntimeConfig,
) -> GameExe {
    let named = explicit.map(|n| game_dir.join(n)).or_else(|| {
        let allowed = config.allowed_exes.as_ref()?;
        allowed.iter().find_map(|n| find_file_ci(game_dir, n))
    });
    if let Some(path) = named {
        let evidence = if !path.is_file() {
            ExeEvidence::Missing
        } else if is_windows_program(&path) {
            ExeEvidence::Likely
        } else {
            ExeEvidence::NotAProgram
        };
        return GameExe {
            path: Some(path),
            evidence,
            others: Vec::new(),
        };
    }

    let size = |p: &PathBuf| fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    let has_game_name = |p: &PathBuf| file_name_lower(p).contains("fable");
    let candidates = exe_candidates(game_dir);
    let (mut programs, broken): (Vec<PathBuf>, Vec<PathBuf>) =
        candidates.into_iter().partition(|p| is_windows_program(p));
    if programs.is_empty() {
        let path = broken
            .iter()
            .find(|p| has_game_name(p))
            .or_else(|| broken.iter().max_by_key(|p| size(p)))
            .cloned();
        return GameExe {
            evidence: path
                .as_ref()
                .map_or(ExeEvidence::Missing, |_| ExeEvidence::NotAProgram),
            path,
            others: Vec::new(),
        };
    }
    if let Some(i) = programs
        .iter()
        .position(|p| file_name_lower(p) == "fable.exe")
    {
        return GameExe {
            path: Some(programs.swap_remove(i)),
            evidence: ExeEvidence::Likely,
            others: Vec::new(),
        };
    }
    let by_name: Vec<PathBuf> = programs
        .iter()
        .filter(|p| has_game_name(p))
        .cloned()
        .collect();
    let evidence = if by_name.len() == 1 {
        ExeEvidence::Likely
    } else {
        ExeEvidence::Unconfirmed
    };
    let pool = if by_name.is_empty() {
        programs
    } else {
        by_name
    };
    let path = pool.iter().max_by_key(|p| size(p)).cloned();
    let others = pool
        .iter()
        .filter(|p| Some(*p) != path.as_ref())
        .map(|p| exe_label(Some(p)))
        .collect();
    GameExe {
        path,
        evidence,
        others,
    }
}

/// Compares the executable with the installed ID table.
pub(super) fn build_support(mods_dir: &Path, identity: Option<&ExeIdentity>) -> BuildSupport {
    let Some(sha) = identity.and_then(|i| i.sha256.as_deref()) else {
        return BuildSupport::NotChecked;
    };
    let selection = fablex_addrlib::select_installed_table(&mods_dir.join("_bin"));
    match selection.table() {
        None => BuildSupport::NotChecked,
        Some((table, ..)) if table.builds.contains_key(sha) => BuildSupport::Listed,
        Some(_) => BuildSupport::Unlisted,
    }
}

/// Files that mark a Microsoft Store / Game Pass package (the runtime's gate looks for the same).
const STORE_FILES: [&str; 3] = [
    "MicrosoftGame.Config",
    "AppxManifest.xml",
    "gamelaunchhelper.exe",
];

/// Finds out where the install came from, with the sentence that says how.
pub(super) fn detect_platform(game_dir: &Path, exe: Option<&PathBuf>) -> (Platform, String) {
    let exe_dir = exe.and_then(|e| e.parent()).unwrap_or(game_dir);
    if let Some(found) = STORE_FILES.iter().find_map(|n| find_file_ci(exe_dir, n)) {
        let name = exe_label(Some(&found));
        return (
            Platform::Store,
            format!("{name} sits next to the game's .exe."),
        );
    }
    // The path as given and as the disk has it: a relative path or a link hides the library.
    let real = fs::canonicalize(game_dir).unwrap_or_default();
    let in_folder = |part: &str| {
        [game_dir, real.as_path()].iter().any(|p| {
            let text = p.to_string_lossy().to_ascii_lowercase().replace('\\', "/");
            format!("{text}/").contains(part)
        })
    };
    if in_folder("/windowsapps/") || in_folder("/xboxgames/") {
        return (
            Platform::Store,
            "The game is installed under WindowsApps or XboxGames.".to_owned(),
        );
    }
    if in_folder("/steamapps/common/") {
        return (
            Platform::Steam,
            "The game is in a Steam library folder.".to_owned(),
        );
    }
    if let Some(found) = ["steam_api64.dll", "steam_appid.txt"]
        .iter()
        .find_map(|n| find_file_ci(exe_dir, n))
    {
        let name = exe_label(Some(&found));
        return (
            Platform::Steam,
            format!("{name} sits next to the game's .exe."),
        );
    }
    (
        Platform::Unknown,
        "The folder is not in a Steam library, and no Steam or Microsoft Store files are in it."
            .to_owned(),
    )
}
