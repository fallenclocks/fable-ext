//! Finds the game's own files for data patches (`#388`).
//!
//! A patch says "multiply this price", so it needs the file that holds the price. When no mod
//! ships that file, [`GameFiles`] looks for the game's own:
//!
//! 1. The loose file at the target path, under the folder that holds `FableExtMods` or the
//!    game's install folder.
//! 2. A loose file elsewhere in those folders whose path ends with the target. The game's open
//!    of that file is the one the patched result replaces.
//! 3. A file in one of the game's `.zip` archives, matched by its full path.
//!
//! Two different files that fit are an error, not a guess. Encrypted files are not read, and
//! nothing here decrypts anything.
//!
//! Steps 2 and 3 walk the install folder. The list of patchable files in its archives is kept in
//! `_runtime/cache/` and used again until an archive changes. It holds names only.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use fablex_bridge_api::VPath;
use fablex_scene::check::{is_patchable_at_runtime, GameOriginal, GameOriginals};
use forzatech_bridge::game_folder::{game_folders, without_redirects};
use forzatech_bridge::original_files::{list_archive, read_archived, read_loose};
use serde::{Deserialize, Serialize};
use tracing::warn;

/// The list of patchable files in the game's archives, inside `_runtime/cache/`.
pub const ARCHIVE_INDEX_FILE: &str = "game_archives.json";
const ARCHIVE_INDEX_SCHEMA: &str = "fablex.game-archives/1";

/// The game waits for this search, so it stops here even if it has not seen every folder.
const SEARCH_LIMIT: Duration = Duration::from_secs(10);

/// The game's install folder, as a source of original files.
#[derive(Debug)]
pub struct GameFiles {
    /// Folders to search, the one that holds `FableExtMods` first.
    roots: Vec<PathBuf>,
    mods_dir: PathBuf,
    survey: OnceLock<Survey>,
    /// Where each target was found, so that later passes do not search again.
    found: Mutex<BTreeMap<VPath, Place>>,
}

/// Where the original of a patch target is.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    Loose(PathBuf),
    Archived { archive: PathBuf, member: String },
    Nowhere,
    Unclear(String),
}

/// Every patchable file below the roots.
#[derive(Debug, Default)]
struct Survey {
    /// Loose files, with their folded path below the root.
    loose: Vec<(String, PathBuf)>,
    /// Archived files by the folded paths the game could know them by.
    archived: BTreeMap<String, Vec<Member>>,
    /// The search stopped at [`SEARCH_LIMIT`].
    cut_short: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Member {
    archive: PathBuf,
    name: String,
    crc32: u32,
    size: u64,
}

/// An archive as seen by the walk. A change of any field means its list must be read again.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct ArchiveStamp {
    path: PathBuf,
    /// Folded path below the root.
    relative: String,
    size: u64,
    modified_ns: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct IndexedMember {
    /// Position in [`ArchiveIndex::archives`].
    archive: usize,
    name: String,
    crc32: u32,
    size: u64,
}

#[derive(Debug, Serialize, Deserialize)]
struct ArchiveIndex {
    schema: String,
    archives: Vec<ArchiveStamp>,
    members: Vec<IndexedMember>,
}

impl GameFiles {
    /// The files of the game that runs from `exe` with its mods in `mods_dir`.
    #[must_use]
    pub fn new(exe: Option<&Path>, mods_dir: &Path) -> Self {
        Self {
            roots: game_folders(exe, Some(mods_dir)),
            mods_dir: mods_dir.to_owned(),
            survey: OnceLock::new(),
            found: Mutex::new(BTreeMap::new()),
        }
    }

    fn place(&self, target: &VPath) -> Place {
        if let Some(known) = self.lock_found().get(target) {
            return known.clone();
        }
        let place = self
            .roots
            .iter()
            .map(|root| root.join(target.as_str()))
            .find(|path| path.is_file())
            .map_or_else(
                || {
                    self.survey
                        .get_or_init(|| Survey::take(&self.roots, &self.mods_dir, SEARCH_LIMIT))
                        .find(target)
                },
                Place::Loose,
            );
        self.lock_found().insert(target.clone(), place.clone());
        place
    }

    fn lock_found(&self) -> std::sync::MutexGuard<'_, BTreeMap<VPath, Place>> {
        self.found
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl GameOriginals for GameFiles {
    fn read(&self, target: &VPath) -> GameOriginal {
        // A mod's file may already be mounted for this path. The original is wanted here.
        without_redirects(|| match self.place(target) {
            Place::Loose(path) => match read_loose(&path) {
                Ok(bytes) => GameOriginal::Found(bytes),
                Err(e) => GameOriginal::Unusable(format!("the game's file cannot be read: {e}")),
            },
            Place::Archived { archive, member } => match read_archived(&archive, &member) {
                Ok(bytes) => GameOriginal::Found(bytes),
                Err(e) => GameOriginal::Unusable(format!(
                    "it cannot be read from the game's {}: {e}",
                    file_name(&archive)
                )),
            },
            Place::Nowhere => GameOriginal::Missing,
            Place::Unclear(reason) => GameOriginal::Unusable(reason),
        })
    }
}

impl Survey {
    fn take(roots: &[PathBuf], mods_dir: &Path, limit: Duration) -> Self {
        let started = Instant::now();
        let mut survey = Self::default();
        let mut archives = Vec::new();
        for (i, root) in roots.iter().enumerate() {
            // A folder inside an earlier one was already searched.
            if roots[..i].iter().any(|seen| root.starts_with(seen)) {
                continue;
            }
            let mut folders = vec![root.clone()];
            while let Some(folder) = folders.pop() {
                if started.elapsed() > limit {
                    survey.cut_short = true;
                    break;
                }
                let Ok(entries) = fs::read_dir(&folder) else {
                    continue;
                };
                for entry in entries.flatten() {
                    // Links and junctions are not followed: they can loop or leave the game.
                    let Ok(kind) = entry.file_type() else {
                        continue;
                    };
                    let path = entry.path();
                    if kind.is_dir() {
                        // An earlier root can be inside this one.
                        if path != mods_dir && !roots[..i].contains(&path) {
                            folders.push(path);
                        }
                    } else if kind.is_file() {
                        survey.add_file(root, path, &entry, &mut archives);
                    }
                }
            }
        }
        archives.sort();
        let cache = mods_dir
            .join("_runtime")
            .join("cache")
            .join(ARCHIVE_INDEX_FILE);
        let index = load_index(&cache, &archives).unwrap_or_else(|| {
            let (index, complete) = build_index(archives, started, limit);
            survey.cut_short |= !complete;
            if !survey.cut_short {
                save_index(&cache, &index);
            }
            index
        });
        for member in index.members {
            let Some(archive) = index.archives.get(member.archive) else {
                continue;
            };
            for key in member_paths(&archive.relative, &member.name) {
                survey.archived.entry(key).or_default().push(Member {
                    archive: archive.path.clone(),
                    name: member.name.clone(),
                    crc32: member.crc32,
                    size: member.size,
                });
            }
        }
        survey
    }

    fn add_file(
        &mut self,
        root: &Path,
        path: PathBuf,
        entry: &fs::DirEntry,
        archives: &mut Vec<ArchiveStamp>,
    ) {
        let Some(relative) = path.strip_prefix(root).ok().and_then(Path::to_str) else {
            return;
        };
        let relative = fold(relative);
        if is_patchable_at_runtime(&relative) {
            self.loose.push((relative, path));
        } else if relative.ends_with(".zip") {
            let Ok(meta) = entry.metadata() else { return };
            archives.push(ArchiveStamp {
                path,
                relative,
                size: meta.len(),
                modified_ns: meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)),
            });
        }
    }

    fn find(&self, target: &VPath) -> Place {
        let key = fold(target.as_str());
        let loose: Vec<&PathBuf> = self
            .loose
            .iter()
            .filter(|(path, _)| {
                path.strip_suffix(key.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.ends_with('/'))
            })
            .map(|(_, path)| path)
            .collect();
        match loose.as_slice() {
            [] => {}
            [only] => return Place::Loose((*only).clone()),
            [first, rest @ ..] => {
                let bytes = read_loose(first).ok();
                if bytes.is_some() && rest.iter().all(|p| read_loose(p).ok() == bytes) {
                    return Place::Loose((*first).clone());
                }
                return Place::Unclear(format!(
                    "the game has {} different files whose path ends like this. Use a longer path",
                    loose.len()
                ));
            }
        }
        match self.archived.get(&key).map(Vec::as_slice) {
            Some([first, rest @ ..]) => {
                if rest
                    .iter()
                    .all(|m| (m.crc32, m.size) == (first.crc32, first.size))
                {
                    Place::Archived {
                        archive: first.archive.clone(),
                        member: first.name.clone(),
                    }
                } else {
                    Place::Unclear(format!(
                        "the game's archives hold different versions of it, for example in {} and {}",
                        file_name(&first.archive),
                        file_name(&rest[rest.len() - 1].archive)
                    ))
                }
            }
            _ if self.cut_short => Place::Unclear(format!(
                "the search of the game's folder took longer than {} seconds",
                SEARCH_LIMIT.as_secs()
            )),
            _ => Place::Nowhere,
        }
    }
}

/// The paths the game could use for `member` of the archive at `archive` (both folded): the
/// member's own path, that path from the archive's folder, and from the archive as a folder.
fn member_paths(archive: &str, member: &str) -> Vec<String> {
    let member = fold(member);
    let member = member.trim_start_matches("./").trim_start_matches('/');
    let mut paths = vec![member.to_owned()];
    if let Some((folder, _)) = archive.rsplit_once('/') {
        paths.push(format!("{folder}/{member}"));
    }
    if let Some(as_folder) = archive.strip_suffix(".zip") {
        paths.push(format!("{as_folder}/{member}"));
    }
    paths
}

/// Reads the archives' file lists. The second value is `false` when time ran out.
fn build_index(
    archives: Vec<ArchiveStamp>,
    started: Instant,
    limit: Duration,
) -> (ArchiveIndex, bool) {
    let mut members = Vec::new();
    let mut complete = true;
    for (i, archive) in archives.iter().enumerate() {
        if started.elapsed() > limit {
            complete = false;
            break;
        }
        match list_archive(&archive.path) {
            Ok(list) => members.extend(
                list.into_iter()
                    .filter(|m| is_patchable_at_runtime(&m.name))
                    .map(|m| IndexedMember {
                        archive: i,
                        name: m.name,
                        crc32: m.crc32,
                        size: m.uncompressed_size,
                    }),
            ),
            Err(e) => warn!("cannot list {}: {e}", archive.path.display()),
        }
    }
    let index = ArchiveIndex {
        schema: ARCHIVE_INDEX_SCHEMA.to_owned(),
        archives,
        members,
    };
    (index, complete)
}

fn load_index(path: &Path, archives: &[ArchiveStamp]) -> Option<ArchiveIndex> {
    let index: ArchiveIndex = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    (index.schema == ARCHIVE_INDEX_SCHEMA && index.archives == archives).then_some(index)
}

fn save_index(path: &Path, index: &ArchiveIndex) {
    let written = serde_json::to_vec(index)
        .map_err(std::io::Error::other)
        .and_then(|bytes| {
            if let Some(folder) = path.parent() {
                fs::create_dir_all(folder)?;
            }
            fs::write(path, bytes)
        });
    if let Err(e) = written {
        warn!("cannot save {}: {e}", path.display());
    }
}

fn fold(path: &str) -> String {
    path.replace('\\', "/").to_ascii_lowercase()
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use fablex_formats::archive::{build_synthetic_zip, SyntheticZipEntry};

    use super::*;

    /// A plain archive, with one method-22 (encrypted) file if `encrypted` names one.
    fn zip(path: &Path, files: &[(&str, &[u8])], encrypted: Option<&str>) {
        let entries: Vec<SyntheticZipEntry<'_>> = files
            .iter()
            .map(|&(name, payload)| SyntheticZipEntry {
                name,
                method: if encrypted == Some(name) { 22 } else { 0 },
                general_purpose_flags: 0,
                payload,
                uncompressed_size: payload.len() as u64,
                crc32: crc32(payload),
            })
            .collect();
        put(path, &build_synthetic_zip(&entries, "", false).unwrap());
    }

    fn crc32(bytes: &[u8]) -> u32 {
        !bytes.iter().fold(!0u32, |crc, &b| {
            (0..8).fold(crc ^ u32::from(b), |c, _| {
                (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg())
            })
        })
    }

    fn put(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    struct Game {
        _tmp: tempfile::TempDir,
        dir: PathBuf,
        mods: PathBuf,
    }

    impl Game {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path().join("Game");
            let mods = dir.join("FableExtMods");
            fs::create_dir_all(&mods).unwrap();
            Self {
                _tmp: tmp,
                dir,
                mods,
            }
        }

        /// As a new start would read it.
        fn read(&self, target: &str) -> GameOriginal {
            GameFiles::new(Some(&self.dir.join("Fable.exe")), &self.mods)
                .read(&VPath::new(target).unwrap())
        }
    }

    fn found(bytes: &[u8]) -> GameOriginal {
        GameOriginal::Found(bytes.to_vec())
    }

    fn reason(original: GameOriginal) -> String {
        match original {
            GameOriginal::Unusable(reason) => reason,
            other => panic!("expected an unusable file, got {other:?}"),
        }
    }

    #[test]
    fn a_loose_file_wins_over_an_archived_one() {
        let game = Game::new();
        assert_eq!(game.read("Media/Data/Prices.bxml"), GameOriginal::Missing);
        zip(
            &game.dir.join("Media/Packages/Data.zip"),
            &[("Media/Data/Prices.bxml", b"archived")],
            None,
        );
        assert_eq!(game.read("Media/Data/Prices.bxml"), found(b"archived"));
        put(&game.dir.join("Media/Data/Prices.bxml"), b"loose");
        assert_eq!(game.read("Media/Data/Prices.bxml"), found(b"loose"));
    }

    #[test]
    fn a_loose_file_is_found_by_the_end_of_its_path() {
        let game = Game::new();
        put(&game.dir.join("Content/Media/Data/Prices.bxml"), b"one");
        // Neither a mod's file nor a longer name counts.
        put(&game.mods.join("a/assets/Data/Prices.bxml"), b"a mod's");
        put(&game.dir.join("Content/Media/Data/OldPrices.bxml"), b"no");
        assert_eq!(game.read("data/prices.bxml"), found(b"one"));

        put(&game.dir.join("Dlc/Data/Prices.bxml"), b"one");
        assert_eq!(game.read("data/prices.bxml"), found(b"one"), "same bytes");
        put(&game.dir.join("Dlc/Data/Prices.bxml"), b"two");
        assert!(reason(game.read("data/prices.bxml")).contains("2 different files"));
        assert_eq!(game.read("Media/Data/Prices.bxml"), found(b"one"));
    }

    #[test]
    fn an_archived_file_is_known_by_its_full_path_only() {
        let game = Game::new();
        zip(
            &game.dir.join("Media/Data/Shops.zip"),
            &[("Bowerstone/Prices.bxml", b"x")],
            None,
        );
        for path in [
            "Bowerstone/Prices.bxml",
            "Media/Data/Bowerstone/Prices.bxml",
            "media/data/shops/bowerstone/prices.bxml",
        ] {
            assert_eq!(game.read(path), found(b"x"), "{path}");
        }
        assert_eq!(game.read("Prices.bxml"), GameOriginal::Missing);
    }

    #[test]
    fn different_archived_versions_are_not_guessed_between() {
        let game = Game::new();
        for name in ["A.zip", "B.zip"] {
            zip(&game.dir.join(name), &[("Data/P.bxml", b"same")], None);
        }
        assert_eq!(game.read("Data/P.bxml"), found(b"same"));
        let changed = game.dir.join("B.zip");
        zip(&changed, &[("Data/P.bxml", b"new!")], None);
        // The new file has the same size, and both writes can fall into one tick of the clock.
        let later = std::time::SystemTime::now() + Duration::from_secs(5);
        let file = fs::File::options().write(true).open(&changed).unwrap();
        file.set_modified(later).unwrap();
        drop(file);
        let why = reason(game.read("Data/P.bxml"));
        assert!(why.contains("A.zip") && why.contains("B.zip"), "{why}");
    }

    #[test]
    fn an_encrypted_file_is_reported_and_not_read() {
        let game = Game::new();
        zip(
            &game.dir.join("Data.zip"),
            &[("Data/P.bxml", b"secret")],
            Some("Data/P.bxml"),
        );
        let why = reason(game.read("Data/P.bxml"));
        assert!(
            why.contains("Data.zip") && why.contains("encrypted"),
            "{why}"
        );
    }

    #[test]
    fn the_archive_list_is_kept_until_an_archive_changes() {
        let game = Game::new();
        let archive = game.dir.join("Data.zip");
        let index = game.mods.join("_runtime/cache").join(ARCHIVE_INDEX_FILE);
        zip(
            &archive,
            &[("Data/P.bxml", b"1"), ("Data/T.dds", b"2")],
            None,
        );
        assert_eq!(game.read("Data/P.bxml"), found(b"1"));
        let kept = fs::read_to_string(&index).unwrap();
        assert!(kept.contains("P.bxml") && !kept.contains("T.dds"));

        // The kept list is used: a name that is only in the list is looked for in the archive.
        fs::write(&index, kept.replace("P.bxml", "Q.bxml")).unwrap();
        assert!(reason(game.read("Data/Q.bxml")).contains("Data.zip"));

        zip(&archive, &[("Data/P.bxml", b"longer now")], None);
        assert_eq!(game.read("Data/P.bxml"), found(b"longer now"));
        assert_eq!(game.read("Data/Q.bxml"), GameOriginal::Missing);

        // Neither a broken archive nor a broken list stops the search.
        put(&game.dir.join("Broken.zip"), b"not a zip");
        fs::write(&index, b"{").unwrap();
        assert_eq!(game.read("Data/P.bxml"), found(b"longer now"));
    }

    #[test]
    fn a_search_that_ran_out_of_time_says_so() {
        let game = Game::new();
        zip(&game.dir.join("Data.zip"), &[("Data/P.bxml", b"1")], None);
        let survey = Survey::take(std::slice::from_ref(&game.dir), &game.mods, Duration::ZERO);
        assert!(matches!(
            survey.find(&VPath::new("Data/P.bxml").unwrap()),
            Place::Unclear(why) if why.contains("took longer")
        ));
        assert!(!game.mods.join("_runtime").exists(), "no partial list kept");
    }
}
