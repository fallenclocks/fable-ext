//! Where FableExt keeps co-saves: `FableExtMods/_saves`, never next to the game's saves.
//!
//! A game may keep its saves in a folder that a cloud service copies or checks as a whole, and
//! may give a save a new name every time it writes one. So co-saves have their own folder:
//!
//! ```text
//! _saves/
//!   3f9a0c1d2b4e5f60/        one per folder that holds game saves
//!     folder.txt             that folder's path
//!     hero.sav.fablex        the co-save of its file hero.sav
//! ```
//!
//! The name only says which co-save a save had last. Which one belongs to a save is decided by
//! the SHA-256 of the save, kept in the co-save's header (see [`crate::pairing`]). That still
//! holds after a save is renamed, copied or moved.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};

use crate::cosave::{CoSaveStore, COSAVE_EXTENSION};
use crate::fs_util::atomic_write_file;
use crate::pairing::hash_file_sha256;

/// The names under which copies of a co-save that could not be used are kept, in the order they are
/// used: `<slot>.<kind>`, then `<slot>.2.<kind>`, `<slot>.3.<kind>` and so on. `kind` is for example
/// `fablex.corrupt`.
pub fn numbered_backup_names(cosave: &Path, kind: &str) -> impl Iterator<Item = PathBuf> {
    let slot = cosave.with_extension("");
    let kind = kind.to_owned();
    (1_u32..).map(move |n| {
        let mut name = slot.file_name().unwrap_or_default().to_os_string();
        if n > 1 {
            name.push(format!(".{n}"));
        }
        name.push(".");
        name.push(&kind);
        slot.with_file_name(name)
    })
}

/// Name of the co-save folder in `FableExtMods`.
pub const COSAVE_FOLDER_NAME: &str = "_saves";
/// File in each subfolder that holds the path of the folder with the game's saves.
const FOLDER_FILE: &str = "folder.txt";

/// The folder that holds every co-save of one installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoSaveFolder {
    root: PathBuf,
}

impl CoSaveFolder {
    /// The co-save folder of the installation at `mods_dir` (`FableExtMods`).
    #[must_use]
    pub fn new(mods_dir: &Path) -> Self {
        Self {
            root: mods_dir.join(COSAVE_FOLDER_NAME),
        }
    }

    /// `FableExtMods/_saves`. It exists once a co-save was written.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The co-save of the game save `save`.
    #[must_use]
    pub fn cosave_path(&self, save: &Path) -> PathBuf {
        self.file(save, "")
    }

    /// The co-save of `save` while the game is still writing that save.
    #[must_use]
    pub fn pending_path(&self, save: &Path) -> PathBuf {
        self.file(save, ".pending")
    }

    fn file(&self, save: &Path, suffix: &str) -> PathBuf {
        let mut name = OsString::from(save.file_name().unwrap_or_default());
        name.push(".");
        name.push(COSAVE_EXTENSION);
        name.push(suffix);
        self.root.join(folder_name(&parent_of(save))).join(name)
    }

    /// Creates the subfolder for `save` and notes which folder it stands for. Call it before
    /// writing a co-save.
    pub fn prepare(&self, save: &Path) -> io::Result<()> {
        let parent = parent_of(save);
        let dir = self.root.join(folder_name(&parent));
        fs::create_dir_all(&dir)?;
        let note = dir.join(FOLDER_FILE);
        if note.is_file() {
            return Ok(());
        }
        atomic_write_file(&note, parent.to_string_lossy().as_bytes())
    }

    /// The game save that the co-save or pending co-save at `cosave` was written for. The save
    /// may no longer exist.
    #[must_use]
    pub fn save_of(cosave: &Path) -> Option<PathBuf> {
        let name = cosave.file_name()?.to_str()?;
        let name = name.strip_suffix(".pending").unwrap_or(name);
        let save = name.strip_suffix(COSAVE_EXTENSION)?.strip_suffix('.')?;
        let folder = fs::read_to_string(cosave.parent()?.join(FOLDER_FILE)).ok()?;
        (!save.is_empty()).then(|| Path::new(&folder).join(save))
    }

    /// The co-save that was written together with `save`, by the save's contents. If there is
    /// none, the co-save that this file name had last.
    #[must_use]
    pub fn find(&self, save: &Path) -> Option<PathBuf> {
        let own = self.cosave_path(save);
        let hash = hash_file_sha256(save).ok()?;
        let same = |cosave: &PathBuf| {
            let header = CoSaveStore::read_header_from_file(cosave);
            header.is_ok_and(|header| header.save_hash == Some(hash))
        };
        let others = self.cosaves();
        let found = std::iter::once(own.clone()).chain(others).find(same);
        found.or_else(|| own.is_file().then_some(own))
    }

    /// Every co-save in the folder, sorted by path.
    #[must_use]
    pub fn cosaves(&self) -> Vec<PathBuf> {
        self.files_ending(".fablex")
    }

    /// Every pending co-save in the folder, sorted by path.
    #[must_use]
    pub fn pending(&self) -> Vec<PathBuf> {
        self.files_ending(".fablex.pending")
    }

    fn files_ending(&self, suffix: &str) -> Vec<PathBuf> {
        let children = |dir: &Path| {
            let entries = fs::read_dir(dir).into_iter().flatten().flatten();
            entries.map(|entry| entry.path()).collect::<Vec<_>>()
        };
        let mut files: Vec<PathBuf> = children(&self.root)
            .iter()
            .flat_map(|dir| children(dir))
            .filter(|path| {
                let name = path.file_name().and_then(|name| name.to_str());
                name.is_some_and(|name| name.ends_with(suffix)) && path.is_file()
            })
            .collect();
        files.sort();
        files
    }

    /// Keeps the co-save at `cosave` under a second name when a co-save of another playthrough
    /// (`lineage`) is about to replace it. Two playthroughs share a path when a slot is used
    /// again, or when a mod manager swaps the saves of its profiles. The kept file is found by
    /// its save hash when its save comes back. Each playthrough keeps its newest one.
    pub fn keep_other_playthrough(&self, cosave: &Path, lineage: u128) -> io::Result<()> {
        let Ok(old) = CoSaveStore::read_header_from_file(cosave) else {
            return Ok(());
        };
        if old.lineage == lineage || old.save_hash.is_none() {
            return Ok(());
        }
        let tag = format!("{:08x}.{COSAVE_EXTENSION}", old.lineage as u32);
        atomic_write_file(&cosave.with_extension(tag), &fs::read(cosave)?)
    }

    /// Removes old co-saves whose game save is gone, with their backups. The newest `keep` of
    /// each playthrough stay, because a player may bring an old save back. Returns how many
    /// were removed. A game that gives each save a new name leaves one such co-save per save.
    pub fn prune(&self, keep: usize) -> usize {
        let mut gone: BTreeMap<u128, Vec<(u64, PathBuf)>> = BTreeMap::new();
        for cosave in self.cosaves() {
            let Some(save) = Self::save_of(&cosave) else {
                continue;
            };
            // A folder that is missing altogether may be on a drive that is not connected.
            if save.exists() || !save.parent().is_some_and(Path::is_dir) {
                continue;
            }
            if let Ok(header) = CoSaveStore::read_header_from_file(&cosave) {
                let of_playthrough = gone.entry(header.lineage).or_default();
                of_playthrough.push((header.written_unix_ms, cosave));
            }
        }
        let mut removed = 0;
        for mut cosaves in gone.into_values() {
            cosaves.sort();
            for (_, cosave) in cosaves.iter().rev().skip(keep) {
                if fs::remove_file(cosave).is_ok() {
                    removed += 1;
                    remove_backups(cosave);
                }
            }
        }
        removed
    }

    /// Removes the oldest snapshots of interrupted saves, so that a game that keeps crashing cannot
    /// fill the folder. Each slot keeps its newest `keep`.
    pub fn prune_interrupted(&self, keep: usize) {
        const SUFFIX: &str = ".fablex.pending.unread";
        let mut of_slot: BTreeMap<PathBuf, Vec<(SystemTime, PathBuf)>> = BTreeMap::new();
        for file in self.files_ending(SUFFIX) {
            let name = file.file_name().and_then(|name| name.to_str());
            let Some(name) = name.and_then(|name| name.strip_suffix(SUFFIX)) else {
                continue;
            };
            let slot = match name.rsplit_once('.') {
                Some((slot, number)) if number.parse::<u32>().is_ok() => slot,
                _ => name,
            };
            if let Ok(modified) = fs::metadata(&file).and_then(|meta| meta.modified()) {
                let files = of_slot.entry(file.with_file_name(slot)).or_default();
                files.push((modified, file));
            }
        }
        for mut files in of_slot.into_values() {
            files.sort();
            for (_, file) in files.iter().rev().skip(keep) {
                let _ = fs::remove_file(file);
            }
        }
    }

    /// Removes the half-written files that a crash in the middle of a write left behind.
    pub fn remove_abandoned_writes(&self) {
        for file in self.files_ending(".tmp") {
            let modified = fs::metadata(&file).and_then(|meta| meta.modified());
            let age = modified.ok().and_then(|at| at.elapsed().ok());
            if age.is_some_and(|age| age > ABANDONED_AFTER) {
                let _ = fs::remove_file(file);
            }
        }
    }
}

/// How old a half-written file must be before nothing can still be writing it.
const ABANDONED_AFTER: Duration = Duration::from_secs(60 * 60);

/// Removes the numbered backups (`<cosave>.bak.1`, ...) of a co-save.
fn remove_backups(cosave: &Path) {
    for index in 1.. {
        let mut backup = OsString::from(cosave);
        let _ = write!(backup, ".bak.{index}");
        if fs::remove_file(backup).is_err() {
            break;
        }
    }
}

/// The folder that holds `save`, with links resolved when it exists.
fn parent_of(save: &Path) -> PathBuf {
    let parent = match save.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let folder = fs::canonicalize(parent)
        .or_else(|_| std::path::absolute(parent))
        .unwrap_or_else(|_| parent.to_owned());
    without_long_path_prefix(folder)
}

/// Windows resolves a path to its `\\?\` form. Drop that, so a path reads the same either way.
fn without_long_path_prefix(path: PathBuf) -> PathBuf {
    let Some(text) = path.to_str().filter(|_| cfg!(windows)) else {
        return path;
    };
    match (text.strip_prefix(r"\\?\UNC\"), text.strip_prefix(r"\\?\")) {
        (Some(share), _) => PathBuf::from(format!(r"\\{share}")),
        (_, Some(plain)) => PathBuf::from(plain),
        _ => path,
    }
}

/// Short, stable name for a folder of game saves.
fn folder_name(folder: &Path) -> String {
    let text = folder.to_string_lossy();
    // The same Windows folder can be written with other letter case.
    let key = if cfg!(windows) {
        text.to_lowercase()
    } else {
        text.into_owned()
    };
    let mut name = String::with_capacity(16);
    for byte in &Sha256::digest(key.as_bytes())[..8] {
        let _ = write!(name, "{byte:02x}");
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cosave(lineage: u128, written: u64, hash: u8) -> CoSaveStore {
        let mut store = CoSaveStore::new();
        store.set_lineage(lineage);
        store.set_written_unix_ms(written);
        store.set_save_hash(Some([hash; 32]));
        store
    }

    #[test]
    fn a_cosave_is_named_after_its_save_and_leads_back_to_it() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = CoSaveFolder::new(&tmp.path().join("FableExtMods"));
        let (one, two) = (tmp.path().join("one"), tmp.path().join("two"));
        fs::create_dir_all(&one).unwrap();
        fs::create_dir_all(&two).unwrap();

        // Same name in two folders, and two extensions in one folder.
        let saves = [one.join("a.sav"), two.join("a.sav"), one.join("a.dat")];
        for save in &saves {
            folder.prepare(save).unwrap();
            fs::write(folder.pending_path(save), b"").unwrap();
            fs::write(folder.cosave_path(save), b"").unwrap();
        }
        assert_eq!((folder.cosaves().len(), folder.pending().len()), (3, 3));
        for save in &saves {
            let expected = parent_of(save).join(save.file_name().unwrap());
            for file in [folder.cosave_path(save), folder.pending_path(save)] {
                assert_eq!(CoSaveFolder::save_of(&file).unwrap(), expected);
            }
        }
        // The same folder, written another way.
        let detour = one.join("..").join("one").join("a.sav");
        assert_eq!(folder.cosave_path(&detour), folder.cosave_path(&saves[0]));
        assert!(fs::read_dir(&one).unwrap().next().is_none());
    }

    #[test]
    fn another_playthrough_keeps_its_cosave() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = CoSaveFolder::new(tmp.path());
        let path = folder.cosave_path(&tmp.path().join("a.sav"));
        folder.prepare(&tmp.path().join("a.sav")).unwrap();
        cosave(1, 10, 1).save_to_file(&path).unwrap();

        folder.keep_other_playthrough(&path, 1).unwrap();
        assert_eq!(folder.cosaves(), std::slice::from_ref(&path));

        folder.keep_other_playthrough(&path, 2).unwrap();
        let kept: Vec<_> = folder.cosaves();
        assert_eq!(kept.len(), 2);
        let other = kept.iter().find(|p| **p != path).unwrap();
        let header = CoSaveStore::read_header_from_file(other).unwrap();
        assert_eq!((header.lineage, header.save_hash), (1, Some([1; 32])));
    }

    #[test]
    fn each_slot_keeps_its_newest_interrupted_saves() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = CoSaveFolder::new(tmp.path());
        let save = tmp.path().join("hero.sav");
        folder.prepare(&save).unwrap();
        let dir = folder.cosave_path(&save).parent().unwrap().to_owned();
        let names = ["hero.sav", "hero.sav.2", "hero.sav.3", "other.sav"];
        for (age, name) in names.iter().enumerate() {
            let path = dir.join(format!("{name}.fablex.pending.unread"));
            let file = fs::File::create(path).unwrap();
            let hour = Duration::from_secs(3600);
            file.set_modified(SystemTime::now() - hour * age as u32)
                .unwrap();
        }
        folder.prune_interrupted(2);
        let left = names.map(|name| dir.join(format!("{name}.fablex.pending.unread")).exists());
        assert_eq!(left, [true, true, false, true]);
    }

    #[test]
    fn only_old_half_written_files_are_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = CoSaveFolder::new(tmp.path());
        let save = tmp.path().join("hero.sav");
        folder.prepare(&save).unwrap();
        let dir = folder.cosave_path(&save).parent().unwrap().to_owned();
        let old = dir.join(".hero.sav.fablex.12.0.tmp");
        let new = dir.join(".hero.sav.fablex.13.0.tmp");
        fs::write(&new, b"half").unwrap();
        let file = fs::File::create(&old).unwrap();
        file.set_modified(SystemTime::now() - 2 * ABANDONED_AFTER)
            .unwrap();
        folder.remove_abandoned_writes();
        assert!(!old.exists());
        assert!(new.exists());
    }

    #[test]
    fn pruning_keeps_the_newest_cosaves_of_each_playthrough() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = CoSaveFolder::new(&tmp.path().join("FableExtMods"));
        let saves = tmp.path().join("saves");
        fs::create_dir_all(&saves).unwrap();
        let write = |name: &str, lineage, written| {
            let save = saves.join(name);
            folder.prepare(&save).unwrap();
            let path = folder.cosave_path(&save);
            cosave(lineage, written, 0).save_to_file(&path).unwrap();
            path
        };
        let oldest = write("a1", 1, 1);
        let backup = oldest.with_extension("fablex.bak.1");
        fs::write(&backup, b"").unwrap();
        let old = write("a2", 1, 2);
        let newest = write("a3", 1, 3);
        let other = write("b1", 2, 1);
        let present = write("a0", 1, 0);
        fs::write(saves.join("a0"), b"save").unwrap();

        assert_eq!(folder.prune(2), 1);
        assert!(!oldest.exists() && !backup.exists());
        for kept in [&old, &newest, &other, &present] {
            assert!(kept.exists(), "{}", kept.display());
        }

        // The whole save folder is out of reach: keep everything.
        fs::remove_dir_all(&saves).unwrap();
        assert_eq!(folder.prune(0), 0);
    }
}
