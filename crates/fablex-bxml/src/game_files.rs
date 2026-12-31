//! Finds the game's own files for data patches (`#388`).
//!
//! A patch says "multiply this price", so it needs the file that holds the price. When no mod
//! ships that file, [`GameFiles`] looks for the game's own:
//!
//! 1. The loose file at the target path, under one of the game's folders.
//! 2. A loose file elsewhere in those folders whose path ends with the target. The game's open
//!    of that file is the one the patched result replaces.
//! 3. A file in one of the game's `.zip` archives, matched by its full path.
//!
//! Two different files that fit are an error, not a guess. Encrypted files are not read, and
//! nothing here decrypts anything.
//!
//! Steps 2 and 3 walk the install folder. The runtime keeps the list of patchable files in its
//! archives in `_runtime/cache/` and uses it again until an archive changes. It holds names only.
//!
//! The runtime and `fablex check --game` both use this, so they agree on which file a patch
//! changes. Nothing here writes to the game's own files.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Error, Read};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use fablex_bridge_api::VPath;
use fablex_formats::archive::{extract_zip_entry_from_file, list_zip_members};
use fablex_formats::{FormatError, DEFAULT_MAX_ZIP_ENTRY_BYTES};
use fablex_scene::check::{is_patchable_at_runtime, GameOriginal, GameOriginals};
use serde::{Deserialize, Serialize};
use tracing::warn;

/// The list of patchable files in the game's archives, inside `_runtime/cache/`.
pub const ARCHIVE_INDEX_FILE: &str = "game_archives.json";
const ARCHIVE_INDEX_SCHEMA: &str = "fablex.game-archives/1";

/// The game's install folder, as a source of original files.
#[derive(Debug)]
pub struct GameFiles {
    /// Folders to search, best first.
    roots: Vec<PathBuf>,
    options: GameFilesOptions,
    /// See [`Self::with_extensions`].
    extra: Vec<&'static str>,
    /// See [`Self::with_all_names`].
    all_names: bool,
    survey: OnceLock<Survey>,
    /// Where each target was found, so that later passes do not search again.
    found: Mutex<BTreeMap<VPath, Place>>,
}

/// How [`GameFiles`] searches.
#[derive(Debug, Clone)]
pub struct GameFilesOptions {
    /// Folders below the roots that hold mods, not the game's own files.
    pub skip: Vec<PathBuf>,
    /// Where to keep the list of files in the game's archives. `None` keeps none.
    pub archive_index: Option<PathBuf>,
    /// The search stops after this long, even if it has not seen every folder.
    pub search_limit: Duration,
}

/// One of the game's files, from [`GameFiles::list`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameFile {
    /// Lowercase path below the game's folder. An archive counts as a folder without `.zip`.
    pub path: String,
    place: Place,
}

/// What [`GameFiles::look_up_name`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameMatch {
    /// The game has a file at this path.
    Found,
    /// None of the names that can be read fits.
    Missing {
        /// Up to three of the game's files with the same name elsewhere.
        same_name: Vec<String>,
        /// An archive of a kind that holds no file names, if the game has one.
        nameless: Option<String>,
    },
    /// The check cannot tell. The text says why.
    Unknown(String),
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
    /// The search stopped at this [`GameFilesOptions::search_limit`].
    cut_short: Option<Duration>,
    /// Filled with [`GameFiles::with_all_names`].
    names: Option<Names>,
}

/// The names of all of the game's files, to look up those that mods replace.
#[derive(Debug, Default)]
struct Names {
    /// The game's files by their folded name, each with the paths that the game could know it
    /// by. The last one is the fullest.
    by_file: BTreeMap<String, Vec<Vec<String>>>,
    extensions: BTreeSet<String>,
    /// A `.minizip`, which holds no file names.
    nameless: Option<String>,
    /// A `.zip` that cannot be read.
    unreadable: Option<String>,
}

impl Names {
    fn add(&mut self, paths: Vec<String>) {
        let Some(path) = paths.last() else { return };
        let file = path.rsplit('/').next().unwrap_or(path);
        if let Some((_, extension)) = file.rsplit_once('.') {
            if !self.extensions.contains(extension) {
                self.extensions.insert(extension.to_owned());
            }
        }
        let file = file.to_owned();
        self.by_file.entry(file).or_default().push(paths);
    }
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
    /// The game's own files below `roots`. Earlier folders win.
    #[must_use]
    pub fn new(roots: Vec<PathBuf>, options: GameFilesOptions) -> Self {
        Self {
            roots,
            options,
            extra: Vec::new(),
            all_names: false,
            survey: OnceLock::new(),
            found: Mutex::new(BTreeMap::new()),
        }
    }

    /// Also finds files with one of these extensions, such as `slt`, for [`Self::list`]. The kept
    /// archive list is not used then, because it lacks them.
    #[must_use]
    pub fn with_extensions(mut self, extra: Vec<&'static str>) -> Self {
        self.extra = extra;
        self
    }

    /// Also collects the names of files that patches cannot change, for [`Self::look_up_name`].
    /// The kept archive list is not used then, because it lacks them.
    #[must_use]
    pub fn with_all_names(mut self) -> Self {
        self.all_names = true;
        self
    }

    /// Whether an earlier [`GameOriginals::read`] found a file for `target`.
    #[must_use]
    pub fn has_found(&self, target: &VPath) -> bool {
        matches!(
            self.lock_found().get(target),
            Some(Place::Loose(_) | Place::Archived { .. })
        )
    }

    /// Every patchable file of the game and those of [`Self::with_extensions`], sorted by path. The second
    /// value is `false` when the search took too long to see every folder.
    #[must_use]
    pub fn list(&self) -> (Vec<GameFile>, bool) {
        let survey = self.survey();
        let mut files: Vec<GameFile> = survey
            .loose
            .iter()
            .map(|(path, file)| GameFile {
                path: path.clone(),
                place: Place::Loose(file.clone()),
            })
            .collect();
        // An archived file has several paths. The longest one names the archive too.
        let mut archived: BTreeMap<(&Path, &str), &str> = BTreeMap::new();
        for (path, members) in &survey.archived {
            for member in members {
                let longest = archived.entry((&member.archive, &member.name)).or_default();
                if path.len() > longest.len() {
                    *longest = path;
                }
            }
        }
        files.extend(
            archived
                .into_iter()
                .map(|((archive, member), path)| GameFile {
                    path: path.to_owned(),
                    place: Place::Archived {
                        archive: archive.to_owned(),
                        member: member.to_owned(),
                    },
                }),
        );
        files.sort_by(|a, b| a.path.cmp(&b.path));
        (files, survey.cut_short.is_none())
    }

    /// Reads a file from [`GameFiles::list`].
    #[must_use]
    pub fn read_listed(&self, file: &GameFile) -> GameOriginal {
        read_place(file.place.clone())
    }

    /// Whether the game has a file that a mod's `target` replaces. As in the running game, the
    /// end of the game's path decides, and letter case does not matter. Archived files count
    /// even when they are encrypted. Needs
    /// [`Self::with_all_names`].
    #[must_use]
    pub fn look_up_name(&self, target: &VPath) -> NameMatch {
        if self
            .roots
            .iter()
            .any(|root| root.join(target.as_str()).is_file())
        {
            return NameMatch::Found;
        }
        self.survey().look_up_name(target)
    }

    fn survey(&self) -> &Survey {
        self.survey
            .get_or_init(|| Survey::take(&self.roots, &self.options, self.all_names, &self.extra))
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
            .map_or_else(|| self.survey().find(target), Place::Loose);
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
        read_place(self.place(target))
    }
}

/// Whether `path` is patchable or has one of the `extra` extensions.
fn wants(path: &str, extra: &[&str]) -> bool {
    is_patchable_at_runtime(path)
        || path
            .rsplit_once('.')
            .is_some_and(|(_, ext)| extra.iter().any(|e| ext.eq_ignore_ascii_case(e)))
}

fn read_place(place: Place) -> GameOriginal {
    match place {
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
    }
}

impl Survey {
    fn take(
        roots: &[PathBuf],
        options: &GameFilesOptions,
        all_names: bool,
        extra: &[&str],
    ) -> Self {
        let limit = options.search_limit;
        let started = Instant::now();
        let mut survey = Self {
            names: all_names.then(Names::default),
            ..Self::default()
        };
        let mut archives = Vec::new();
        for (i, root) in roots.iter().enumerate() {
            // A folder inside an earlier one was already searched.
            if roots[..i].iter().any(|seen| root.starts_with(seen)) {
                continue;
            }
            let mut folders = vec![root.clone()];
            while let Some(folder) = folders.pop() {
                if started.elapsed() > limit {
                    survey.cut_short = Some(limit);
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
                        if !options.skip.contains(&path) && !roots[..i].contains(&path) {
                            folders.push(path);
                        }
                    } else if kind.is_file() {
                        survey.add_file(root, path, &entry, extra, &mut archives);
                    }
                }
            }
        }
        archives.sort();
        let cache = options
            .archive_index
            .as_deref()
            .filter(|_| !all_names && extra.is_empty());
        let index = cache
            .and_then(|path| load_index(path, &archives))
            .unwrap_or_else(|| {
                let (index, complete) =
                    build_index(archives, survey.names.as_mut(), started, limit, extra);
                if !complete {
                    survey.cut_short = Some(limit);
                }
                if let (Some(path), None) = (cache, survey.cut_short) {
                    save_index(path, &index);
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
        extra: &[&str],
        archives: &mut Vec<ArchiveStamp>,
    ) {
        let Some(relative) = path.strip_prefix(root).ok().and_then(Path::to_str) else {
            return;
        };
        let relative = fold(relative);
        if let Some(names) = &mut self.names {
            names.add(vec![relative.clone()]);
            // This kind of archive holds no file names.
            if relative.ends_with(".minizip") {
                names.nameless = Some(file_name(&path));
            }
        }
        if wants(&relative, extra) {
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

    fn look_up_name(&self, target: &VPath) -> NameMatch {
        let Some(names) = &self.names else {
            return NameMatch::Unknown("the game's file names were not collected".to_owned());
        };
        let key = fold(target.as_str());
        let file = key.rsplit('/').next().unwrap_or(&key);
        let same_name = names.by_file.get(file).map_or(&[][..], Vec::as_slice);
        if same_name.iter().flatten().any(|path| {
            path.strip_suffix(key.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.ends_with('/'))
        }) {
            return NameMatch::Found;
        }
        if let Some(limit) = self.cut_short {
            return NameMatch::Unknown(took_too_long(limit));
        }
        if let Some(archive) = &names.unreadable {
            return NameMatch::Unknown(format!(
                "it is not among the names that can be read, and {archive} cannot be read"
            ));
        }
        let extension = file.rsplit_once('.').map_or("", |(_, e)| e);
        if !names.extensions.contains(extension) {
            return NameMatch::Unknown(format!(
                "the check sees no .{extension} file at all in the game's folder"
            ));
        }
        let elsewhere: BTreeSet<&String> = same_name.iter().filter_map(|p| p.last()).collect();
        NameMatch::Missing {
            same_name: elsewhere.into_iter().take(3).cloned().collect(),
            nameless: names.nameless.clone(),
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
            _ => self
                .cut_short
                .map_or(Place::Nowhere, |limit| Place::Unclear(took_too_long(limit))),
        }
    }
}

fn took_too_long(limit: Duration) -> String {
    format!(
        "the search of the game's folder took longer than {} seconds",
        limit.as_secs()
    )
}

/// Reads a loose file, up to the size one archive member may have.
fn read_loose(path: &Path) -> std::io::Result<Vec<u8>> {
    let limit = DEFAULT_MAX_ZIP_ENTRY_BYTES as u64;
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(Error::other(format!("it is larger than {limit} bytes")));
    }
    Ok(bytes)
}

fn read_archived(archive: &Path, member: &str) -> Result<Vec<u8>, FormatError> {
    extract_zip_entry_from_file(archive, member, DEFAULT_MAX_ZIP_ENTRY_BYTES)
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
    mut names: Option<&mut Names>,
    started: Instant,
    limit: Duration,
    extra: &[&str],
) -> (ArchiveIndex, bool) {
    let mut members = Vec::new();
    let mut complete = true;
    for (i, archive) in archives.iter().enumerate() {
        if started.elapsed() > limit {
            complete = false;
            break;
        }
        match list_zip_members(&archive.path) {
            Ok(list) => {
                if let Some(names) = names.as_deref_mut() {
                    for member in &list {
                        names.add(member_paths(&archive.relative, &member.name));
                    }
                }
                members.extend(list.into_iter().filter(|m| wants(&m.name, extra)).map(|m| {
                    IndexedMember {
                        archive: i,
                        name: m.name,
                        crc32: m.crc32,
                        size: m.uncompressed_size,
                    }
                }));
            }
            Err(e) => {
                warn!("cannot list {}: {e}", archive.path.display());
                if let Some(names) = names.as_deref_mut() {
                    names.unreadable = Some(file_name(&archive.path));
                }
            }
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

        fn index(&self) -> PathBuf {
            self.mods.join("_runtime/cache").join(ARCHIVE_INDEX_FILE)
        }

        fn options(&self) -> GameFilesOptions {
            GameFilesOptions {
                skip: vec![self.mods.clone()],
                archive_index: Some(self.index()),
                search_limit: Duration::from_secs(10),
            }
        }

        /// As a new start would read it.
        fn read(&self, target: &str) -> GameOriginal {
            GameFiles::new(vec![self.dir.clone()], self.options())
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
        let index = game.index();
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
    fn the_list_holds_each_file_once_and_reads_it() {
        let game = Game::new();
        put(&game.dir.join("Media/Data/Prices.bxml"), b"loose");
        put(&game.dir.join("Media/Data/Sword.dds"), b"a texture");
        put(&game.mods.join("a/assets/Data/Prices.bxml"), b"a mod's");
        zip(
            &game.dir.join("Media/Shops.zip"),
            &[("Bowerstone/Prices.bxml", b"x")],
            None,
        );
        put(&game.dir.join("Media/Game.slt"), b"a database");
        let files =
            GameFiles::new(vec![game.dir.clone()], game.options()).with_extensions(vec!["slt"]);
        let (list, complete) = files.list();
        assert!(complete);
        let read: Vec<_> = list
            .iter()
            .map(|f| (f.path.as_str(), files.read_listed(f)))
            .collect();
        assert_eq!(
            read,
            [
                ("media/data/prices.bxml", found(b"loose")),
                ("media/game.slt", found(b"a database")),
                ("media/shops/bowerstone/prices.bxml", found(b"x")),
            ]
        );
        assert!(
            !game.index().exists(),
            "the runtime's list has no databases"
        );
    }

    #[test]
    fn a_search_that_ran_out_of_time_says_so() {
        let game = Game::new();
        zip(&game.dir.join("Data.zip"), &[("Data/P.bxml", b"1")], None);
        let survey = Survey::take(
            std::slice::from_ref(&game.dir),
            &GameFilesOptions {
                search_limit: Duration::ZERO,
                ..game.options()
            },
            false,
            &[],
        );
        assert!(matches!(
            survey.find(&VPath::new("Data/P.bxml").unwrap()),
            Place::Unclear(why) if why.contains("took longer")
        ));
        assert!(!game.mods.join("_runtime").exists(), "no partial list kept");
    }

    /// Looks `target` up as `fablex check --game` does.
    fn look_up(game: &Game, target: &str) -> NameMatch {
        GameFiles::new(vec![game.dir.clone()], game.options())
            .with_all_names()
            .look_up_name(&VPath::new(target).unwrap())
    }

    fn missing(same_name: &[&str], nameless: Option<&str>) -> NameMatch {
        NameMatch::Missing {
            same_name: same_name.iter().map(|&s| s.to_owned()).collect(),
            nameless: nameless.map(str::to_owned),
        }
    }

    #[test]
    fn a_name_is_matched_the_way_the_running_game_matches_it() {
        let game = Game::new();
        put(&game.dir.join("Content/Media/Hero/Coat.swatchbin"), b"1");
        zip(
            &game.dir.join("Media/Cars.zip"),
            &[("Shop/Sign.swatchbin", b"2")],
            Some("Shop/Sign.swatchbin"),
        );
        for path in [
            "Content/Media/Hero/Coat.swatchbin",
            "media/hero/coat.swatchbin",
            "Media/Shop/Sign.swatchbin",
            "Shop/Sign.swatchbin",
        ] {
            assert_eq!(look_up(&game, path), NameMatch::Found, "{path}");
        }
        assert_eq!(
            look_up(&game, "Media/Villain/Coat.swatchbin"),
            missing(&["content/media/hero/coat.swatchbin"], None)
        );
        assert_eq!(
            look_up(&game, "Media/Hero/Goat.swatchbin"),
            missing(&[], None)
        );
        // `Oat` is only the end of a name.
        assert_eq!(look_up(&game, "oat.swatchbin"), missing(&[], None));
    }

    #[test]
    fn an_incomplete_list_of_names_calls_nothing_missing() {
        let game = Game::new();
        put(&game.dir.join("Media/Coat.swatchbin"), b"1");
        let unknown = |target| match look_up(&game, target) {
            NameMatch::Unknown(why) => why,
            other => panic!("{other:?}"),
        };
        assert!(unknown("Media/Hero.modelbin").contains(".modelbin"));

        put(&game.dir.join("Broken.zip"), b"no names");
        assert!(unknown("Media/Hat.swatchbin").contains("Broken.zip"));
        assert_eq!(look_up(&game, "Media/Coat.swatchbin"), NameMatch::Found);
    }

    #[test]
    fn a_missing_name_comes_with_one_full_path_and_any_archive_without_names() {
        let game = Game::new();
        zip(
            &game.dir.join("Media/UI.zip"),
            &[("Icons/Arrow.swatchbin", b"1")],
            None,
        );
        put(&game.dir.join("Tracks/Geo.minizip"), b"no names");
        assert_eq!(
            look_up(&game, "Media/Wrong/Arrow.swatchbin"),
            missing(&["media/ui/icons/arrow.swatchbin"], Some("Geo.minizip"))
        );
    }
}
