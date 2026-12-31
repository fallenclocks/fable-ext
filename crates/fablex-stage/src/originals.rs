//! The game's own files, for data patches (`#388`). [`fablex_bxml::game_files`] finds them.

#![forbid(unsafe_code)]

use std::path::Path;
use std::time::Duration;

use fablex_bridge_api::VPath;
use fablex_bxml::game_files::{self, GameFilesOptions, ARCHIVE_INDEX_FILE};
use fablex_scene::check::{GameOriginal, GameOriginals};
use forzatech_bridge::game_folder::{game_folders, without_redirects};

/// The game waits for this search, so it stops here even if it has not seen every folder.
const SEARCH_LIMIT: Duration = Duration::from_secs(10);

/// The files of the running game.
#[derive(Debug)]
pub struct GameFiles(game_files::GameFiles);

impl GameFiles {
    /// The files of the game that runs from `exe` with its mods in `mods_dir`.
    #[must_use]
    pub fn new(exe: Option<&Path>, mods_dir: &Path) -> Self {
        Self(game_files::GameFiles::new(
            game_folders(exe, Some(mods_dir)),
            GameFilesOptions {
                skip: vec![mods_dir.to_owned()],
                archive_index: Some(
                    mods_dir
                        .join("_runtime")
                        .join("cache")
                        .join(ARCHIVE_INDEX_FILE),
                ),
                search_limit: SEARCH_LIMIT,
            },
        ))
    }
}

impl GameOriginals for GameFiles {
    fn read(&self, target: &VPath) -> GameOriginal {
        // A mod's file may already be mounted for this path. The original is wanted here.
        without_redirects(|| self.0.read(target))
    }
}
