//! Counts the calls to Windows file functions that FableExt does not redirect.
//!
//! FableExt sends `CreateFileW` and DirectStorage opens to a mod's file. A game that opens a
//! file in another way gets its own file. A game that asks for a file's size in another way
//! gets the size of its own file, and may then cut a larger one from a mod short. Recon mode
//! counts such calls, so that the report shows whether a game needs a redirect for them.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::vfs::{PathOwner, VfsOverrideTable};

/// How many different paths each function keeps for the report.
const FIRST_PATHS: usize = 32;

/// A file function that recon mode counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnwatchedFunction {
    CreateFile2,
    GetFileAttributesExW,
    GetFileAttributesW,
    FindFirstFileExW,
}

impl UnwatchedFunction {
    pub const ALL: [Self; 4] = [
        Self::CreateFile2,
        Self::GetFileAttributesExW,
        Self::GetFileAttributesW,
        Self::FindFirstFileExW,
    ];

    /// The name that Windows gives the function.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::CreateFile2 => "CreateFile2",
            Self::GetFileAttributesExW => "GetFileAttributesExW",
            Self::GetFileAttributesW => "GetFileAttributesW",
            Self::FindFirstFileExW => "FindFirstFileExW",
        }
    }
}

/// The calls to one file function that FableExt does not redirect.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnwatchedFileCalls {
    /// The name that Windows gives the function.
    pub function: String,
    /// All calls, except those for files in `FableExtMods`.
    pub calls: u64,
    /// Calls for a path in the game folder, where mods can replace files.
    pub in_game_folder: u64,
    /// Calls for a file that a loaded mod replaces. The game saw its own file instead.
    pub replaced_by_mod: u64,
    /// The first different paths in the game folder.
    pub first_paths: Vec<UnwatchedPath>,
}

/// A path in the game folder that an unwatched function was called with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnwatchedPath {
    /// The path as the game gave it.
    pub path: String,
    /// Whether a loaded mod replaced this file in one of the calls.
    pub replaced_by_mod: bool,
}

/// The counters behind [`UnwatchedFileCalls`], one set for each [`UnwatchedFunction`].
#[derive(Debug, Default)]
pub(crate) struct UnwatchedFiles([Counters; UnwatchedFunction::ALL.len()]);

#[derive(Debug, Default)]
struct Counters {
    hooked: AtomicBool,
    calls: AtomicU64,
    in_game_folder: AtomicU64,
    replaced_by_mod: AtomicU64,
    first_paths: Mutex<Vec<(Box<[u16]>, bool)>>,
}

impl UnwatchedFiles {
    /// From now on, the report lists `function`, also when nothing calls it.
    pub fn set_hooked(&self, function: UnwatchedFunction) {
        self.0[function as usize]
            .hooked
            .store(true, Ordering::Release);
    }

    /// Counts one call. Returns `true` when `path` is new in the list of first paths.
    pub fn count(&self, function: UnwatchedFunction, path: &[u16], vfs: &VfsOverrideTable) -> bool {
        let replaced = match vfs.owner_of(path) {
            PathOwner::FableExt => return false,
            PathOwner::Other => None,
            PathOwner::Game { replaced_by_mod } => Some(replaced_by_mod),
        };
        let counters = &self.0[function as usize];
        counters.calls.fetch_add(1, Ordering::Relaxed);
        let Some(replaced) = replaced else {
            return false;
        };
        counters.in_game_folder.fetch_add(1, Ordering::Relaxed);
        if replaced {
            counters.replaced_by_mod.fetch_add(1, Ordering::Relaxed);
        }
        let mut first_paths = counters
            .first_paths
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((_, known)) = first_paths.iter_mut().find(|(p, _)| **p == *path) {
            *known |= replaced;
            return false;
        }
        if first_paths.len() == FIRST_PATHS {
            return false;
        }
        first_paths.push((path.into(), replaced));
        true
    }

    /// One entry for each hooked function.
    pub fn report(&self) -> Vec<UnwatchedFileCalls> {
        let entry = |(function, counters): (UnwatchedFunction, &Counters)| {
            let first_paths = counters
                .first_paths
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            UnwatchedFileCalls {
                function: function.name().to_owned(),
                calls: counters.calls.load(Ordering::Relaxed),
                in_game_folder: counters.in_game_folder.load(Ordering::Relaxed),
                replaced_by_mod: counters.replaced_by_mod.load(Ordering::Relaxed),
                first_paths: first_paths
                    .iter()
                    .map(|(path, replaced)| UnwatchedPath {
                        path: String::from_utf16_lossy(path),
                        replaced_by_mod: *replaced,
                    })
                    .collect(),
            }
        };
        UnwatchedFunction::ALL
            .into_iter()
            .zip(&self.0)
            .filter(|(_, counters)| counters.hooked.load(Ordering::Acquire))
            .map(entry)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use fablex_bridge_api::{OverrideSource, VPath};

    use super::*;
    use crate::game_folder::GameFolders;
    use crate::vfs::path_to_wide;

    /// A game folder with a mod that replaces `Media/title.txt`.
    fn game(root: &Path) -> VfsOverrideTable {
        let mods = root.join("FableExtMods");
        let file = mods.join("a/assets/Media/title.txt");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "mod").unwrap();
        let vfs = VfsOverrideTable::new(None).within(GameFolders::for_game(None, Some(&mods)));
        let vpath = VPath::new("Media/title.txt").unwrap();
        vfs.mount(&vpath, &OverrideSource::FilePath(file)).unwrap();
        vfs
    }

    #[test]
    fn counts_paths_of_the_game_and_says_which_a_mod_replaces() {
        let tmp = tempfile::tempdir().unwrap();
        let vfs = game(tmp.path());
        let files = UnwatchedFiles::default();
        assert!(files.report().is_empty(), "nothing is hooked yet");
        files.set_hooked(UnwatchedFunction::CreateFile2);
        files.set_hooked(UnwatchedFunction::GetFileAttributesExW);

        let count = |path: &str| {
            let path = path_to_wide(&tmp.path().join(path));
            files.count(UnwatchedFunction::GetFileAttributesExW, &path, &vfs)
        };
        assert!(count("Media/title.txt"));
        assert!(!count("Media/title.txt"), "listed once");
        assert!(count("Media/other.txt"));
        assert!(!count("FableExtMods/a/assets/Media/title.txt"));
        assert!(!count("../Media/title.txt"));

        let path = |path: &str, replaced_by_mod| UnwatchedPath {
            path: tmp.path().join(path).display().to_string(),
            replaced_by_mod,
        };
        let expected = [
            UnwatchedFileCalls {
                function: "CreateFile2".into(),
                ..Default::default()
            },
            UnwatchedFileCalls {
                function: "GetFileAttributesExW".into(),
                calls: 4,
                in_game_folder: 3,
                replaced_by_mod: 2,
                first_paths: vec![
                    path("Media/title.txt", true),
                    path("Media/other.txt", false),
                ],
            },
        ];
        assert_eq!(files.report(), expected);
        let hits = vfs.hit_count(&VPath::new("Media/title.txt").unwrap());
        assert_eq!(hits, 0, "a counted call is not a redirect");
    }

    #[test]
    fn the_list_of_paths_is_short_but_every_call_counts() {
        let vfs = VfsOverrideTable::new(None);
        let files = UnwatchedFiles::default();
        files.set_hooked(UnwatchedFunction::FindFirstFileExW);
        for i in 0..FIRST_PATHS * 2 {
            let path: Vec<u16> = format!(r"C:\Fable\{i}").encode_utf16().collect();
            files.count(UnwatchedFunction::FindFirstFileExW, &path, &vfs);
        }
        let report = files.report();
        assert_eq!(report[0].in_game_folder, FIRST_PATHS as u64 * 2);
        assert_eq!(report[0].first_paths.len(), FIRST_PATHS);
    }
}
