//! Which file opens may be sent to a mod's file.
//!
//! Redirects match on the end of a path, so `...\\AppData\\Local\\Other\\Data\\x.xml` looks like
//! the game's own `Data\\x.xml`. [`GameFolders`] keeps redirects inside the game's folder, and
//! [`may_change_file`] keeps the game from writing to, emptying or deleting a mod's file.

use std::path::{Path, PathBuf};

use crate::build_id::steam_install_dir;
use crate::vfs::{fold_unit, is_separator, path_to_wide, strip_long_path_prefix, trim_wide};

/// Whether a `CreateFileW` call with this access can read the file's data. A check that a file
/// exists, or a look at its size, asks for less.
#[must_use]
pub const fn reads_file(desired_access: u32) -> bool {
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_ALL: u32 = 0x1000_0000;
    const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
    const FILE_READ_DATA: u32 = 0x0001;
    desired_access & (GENERIC_READ | GENERIC_ALL | MAXIMUM_ALLOWED | FILE_READ_DATA) != 0
}

/// Whether a `CreateFileW` call with these arguments could change the file it opens: any
/// write, delete or owner right, or a disposition that creates or empties the file.
/// `OPEN_ALWAYS` alone is a read, because the mod's file already exists.
#[must_use]
pub const fn may_change_file(desired_access: u32, creation_disposition: u32) -> bool {
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const GENERIC_ALL: u32 = 0x1000_0000;
    const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
    const WRITE_OWNER: u32 = 0x0008_0000;
    const WRITE_DAC: u32 = 0x0004_0000;
    const DELETE: u32 = 0x0001_0000;
    const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
    const FILE_WRITE_EA: u32 = 0x0010;
    const FILE_APPEND_DATA: u32 = 0x0004;
    const FILE_WRITE_DATA: u32 = 0x0002;
    const CHANGES: u32 = GENERIC_WRITE
        | GENERIC_ALL
        | MAXIMUM_ALLOWED
        | WRITE_OWNER
        | WRITE_DAC
        | DELETE
        | FILE_WRITE_ATTRIBUTES
        | FILE_WRITE_EA
        | FILE_APPEND_DATA
        | FILE_WRITE_DATA;
    const CREATE_NEW: u32 = 1;
    const CREATE_ALWAYS: u32 = 2;
    const TRUNCATE_EXISTING: u32 = 5;
    desired_access & CHANGES != 0
        || matches!(
            creation_disposition,
            CREATE_NEW | CREATE_ALWAYS | TRUNCATE_EXISTING
        )
}

/// The folders of the game that runs from `exe`: the one that holds `mods_dir`, and its Steam
/// install folder, or the folder of the EXE outside Steam.
#[must_use]
pub fn game_folders(exe: Option<&Path>, mods_dir: Option<&Path>) -> Vec<PathBuf> {
    let beside_mods = mods_dir
        .and_then(|dir| std::path::absolute(dir).ok())
        .and_then(|dir| dir.parent().map(Path::to_path_buf));
    let install = exe.and_then(|exe| {
        steam_install_dir(exe)
            .map(|(_, install)| install)
            .or_else(|| exe.parent())
            .map(Path::to_path_buf)
    });
    let mut folders: Vec<PathBuf> = Vec::new();
    for folder in [beside_mods, install].into_iter().flatten() {
        if !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    folders
}

/// Runs `f` with file redirects off for this thread, so that it sees the game's own files.
/// FableExt's own detours and its Sledgehammer policy both leave opens alone during the call.
pub fn without_redirects<R>(f: impl FnOnce() -> R) -> R {
    let _guard = crate::vfs::InHookGuard::try_enter();
    f()
}

/// The folders whose files mods may replace. Empty means no limit (tests and tools).
#[derive(Debug, Default)]
pub struct GameFolders {
    roots: Vec<Root>,
    /// `FableExtMods`, in the same spellings.
    mods: Vec<Root>,
}

/// A folder in folded UTF-16, without a long-path prefix or a trailing separator.
type Root = Box<[u16]>;

impl GameFolders {
    /// The [`game_folders`], each as given and with links resolved, because the game may use
    /// either spelling.
    #[must_use]
    pub fn for_game(exe: Option<&Path>, mods_dir: Option<&Path>) -> Self {
        let mods_dir_full = mods_dir.and_then(|dir| std::path::absolute(dir).ok());
        Self {
            roots: spellings(game_folders(exe, mods_dir)),
            mods: spellings(mods_dir_full),
        }
    }

    /// Whether `raw`, as passed to a file-open function, names a file in one of the folders.
    /// Allocates only for relative paths and paths with `.`, `..` or doubled separators.
    #[must_use]
    pub fn contains(&self, raw: &[u16]) -> bool {
        self.contains_from(raw, || std::env::current_dir().ok())
    }

    fn contains_from(&self, raw: &[u16], current_dir: impl FnOnce() -> Option<PathBuf>) -> bool {
        self.roots.is_empty() || is_in_one_of(&self.roots, raw, current_dir)
    }

    /// Whether `raw` names a file in `FableExtMods`.
    #[must_use]
    pub fn is_in_mods_folder(&self, raw: &[u16]) -> bool {
        !self.mods.is_empty() && is_in_one_of(&self.mods, raw, || std::env::current_dir().ok())
    }
}

/// Each folder as given and with links resolved.
fn spellings(folders: impl IntoIterator<Item = PathBuf>) -> Vec<Root> {
    let mut roots: Vec<Root> = Vec::new();
    for folder in folders {
        let real = std::fs::canonicalize(&folder).ok();
        for spelling in [Some(folder), real].into_iter().flatten() {
            if let Some(root) = normalize(&path_to_wide(&spelling), None) {
                if !roots.iter().any(|r| **r == *root) {
                    roots.push(root.into());
                }
            }
        }
    }
    roots
}

fn is_in_one_of(
    roots: &[Root],
    raw: &[u16],
    current_dir: impl FnOnce() -> Option<PathBuf>,
) -> bool {
    let is_under = |path: &[u16]| {
        roots.iter().any(|root| {
            path.len() > root.len()
                && is_separator(path[root.len()])
                && root.iter().zip(path).all(|(&r, &c)| r == fold_unit(c))
        })
    };
    let path = strip_long_path_prefix(trim_wide(raw));
    if has_drive_root(path) && !needs_normalizing(path) {
        return is_under(path);
    }
    let base = if has_drive_root(path) || is_unc(path, raw) {
        None
    } else {
        current_dir().map(|dir| path_to_wide(&dir))
    };
    normalize(trim_wide(raw), base.as_deref()).is_some_and(|full| is_under(&full))
}

/// `X:\\...`
fn has_drive_root(path: &[u16]) -> bool {
    path.len() > 2 && path[1] == u16::from(b':') && is_separator(path[2])
}

/// `\\\\server\\...`, or `\\\\?\\UNC\\server\\...` before its prefix was taken off (`raw`).
fn is_unc(path: &[u16], raw: &[u16]) -> bool {
    (path.len() > 2 && is_separator(path[0]) && is_separator(path[1]))
        || (path.len() < trim_wide(raw).len() && starts_with_unc(path))
}

fn starts_with_unc(path: &[u16]) -> bool {
    const UNC: [u16; 4] = [b'u' as u16, b'n' as u16, b'c' as u16, 0x5C];
    path.len() > 4 && UNC.iter().zip(path).all(|(&u, &c)| u == fold_unit(c))
}

/// Whether `path` has an empty, `.` or `..` segment.
fn needs_normalizing(path: &[u16]) -> bool {
    const DOT: u16 = b'.' as u16;
    path.split(|&c| is_separator(c))
        .any(|s| s.is_empty() || s == [DOT] || s == [DOT, DOT])
}

/// The full, folded form of `path`, resolved against `base` when it is relative. `None` when it
/// cannot be told (`X:name`, a relative path without a base, or a device path).
fn normalize(path: &[u16], base: Option<&[u16]>) -> Option<Vec<u16>> {
    const DOT: u16 = b'.' as u16;
    let stripped = strip_long_path_prefix(path);
    if stripped.is_empty() {
        return None;
    }
    let mut full: Vec<u16> = Vec::with_capacity(path.len() + base.map_or(0, <[u16]>::len) + 1);
    let rest = if has_drive_root(stripped) {
        full.extend(stripped[..2].iter().map(|&c| fold_unit(c)));
        &stripped[2..]
    } else if is_unc(stripped, path) {
        full.push(0x5C);
        if starts_with_unc(stripped) && stripped.len() < path.len() {
            &stripped[4..]
        } else {
            &stripped[2..]
        }
    } else if stripped.get(1) == Some(&u16::from(b':')) {
        return None;
    } else if cfg!(not(windows)) && stripped.first() == Some(&0x2F) {
        // A POSIX absolute path, in tests.
        stripped
    } else {
        let base = normalize(base?, None)?;
        if stripped.first().is_some_and(|&c| is_separator(c)) {
            // `\name`: the root of the current drive.
            full.extend(base.get(..2).filter(|b| b[1] == u16::from(b':'))?);
        } else {
            full.extend(base);
        }
        stripped
    };
    let floor = if full.last() == Some(&0x5C) {
        0
    } else {
        full.len().min(2)
    };
    for segment in rest.split(|&c| is_separator(c)) {
        if segment.is_empty() || segment == [DOT] {
            continue;
        }
        if segment == [DOT, DOT] {
            let cut = full.iter().rposition(|&c| c == 0x5C).unwrap_or(floor);
            full.truncate(cut.max(floor));
            continue;
        }
        full.push(0x5C);
        full.extend(segment.iter().map(|&c| fold_unit(c)));
    }
    Some(full)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    fn folders(roots: &[&str]) -> GameFolders {
        let mut folders = GameFolders::default();
        for root in roots {
            let root = normalize(&wide(root), None).unwrap();
            folders.roots.push(root.into());
        }
        folders
    }

    #[test]
    fn only_paths_inside_the_game_folder_count() {
        let game = folders(&[r"D:\Steam\steamapps\common\Fable"]);
        let inside = |path: &str, cwd: Option<&str>| {
            game.contains_from(&wide(path), || cwd.map(PathBuf::from))
        };
        let cwd = Some(r"D:\Steam\steamapps\common\Fable\bin");
        for path in [
            r"D:\Steam\steamapps\common\Fable\Data\x.xml",
            r"d:/steam/STEAMAPPS/common/fable/data/x.xml",
            r"\\?\D:\Steam\steamapps\common\Fable\Data\x.xml",
            r"\??\D:\Steam\steamapps\common\Fable\Data\x.xml",
            r"D:\Steam\steamapps\common\Fable\bin\..\Data\x.xml",
            r"D:\Steam\\steamapps\common\.\Fable\Data\x.xml",
            r"Data\x.xml",
            r"..\Data\x.xml",
            r"\Steam\steamapps\common\Fable\Data\x.xml",
        ] {
            assert!(inside(path, cwd), "{path}");
        }
        for path in [
            r"C:\Users\a\AppData\Local\Other\Data\x.xml",
            r"D:\Steam\steamapps\common\Fable 2\Data\x.xml",
            r"D:\Steam\steamapps\common\Fable\..\Other\Data\x.xml",
            r"..\..\Other\Data\x.xml",
            r"\Other\Data\x.xml",
            r"D:Data\x.xml",
            r"\\server\Fable\Data\x.xml",
            r"D:\Steam\steamapps\common\Fable",
            "",
        ] {
            assert!(!inside(path, cwd), "{path}");
        }
        assert!(!inside(r"Data\x.xml", Some(r"C:\Windows\System32")));
        assert!(!inside(r"Data\x.xml", None));
        assert!(GameFolders::default().contains(&wide(r"C:\anywhere\Data\x.xml")));
    }

    #[test]
    fn a_game_on_a_network_share_works_in_both_spellings() {
        let game = folders(&[r"\\nas\games\Fable"]);
        for path in [
            r"\\NAS\games\Fable\Data\x.xml",
            r"\\?\UNC\nas\games\Fable\Data\x.xml",
        ] {
            assert!(game.contains_from(&wide(path), || None), "{path}");
        }
        assert!(!game.contains_from(&wide(r"\\nas\other\Data\x.xml"), || None));
        assert!(!game.contains_from(&wide(r"unc\nas\games\Fable\Data\x.xml"), || None));
    }

    #[test]
    fn the_install_folder_comes_from_steam_and_from_the_mods_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let install = tmp.path().join("steamapps/common/Fable");
        let exe = install.join("bin/x64/Fable.exe");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        let mods = tmp.path().join("elsewhere/FableExtMods");
        let game = GameFolders::for_game(Some(&exe), Some(&mods));
        let inside = |p: &Path| game.contains(&path_to_wide(p));
        assert!(inside(&install.join("Data/x.xml")));
        assert!(inside(&tmp.path().join("elsewhere/Data/x.xml")));
        assert!(!inside(
            &tmp.path().join("steamapps/common/Other/Data/x.xml")
        ));

        // Outside Steam: the folder of the EXE.
        let exe = tmp.path().join("game/Fable.exe");
        let game = GameFolders::for_game(Some(&exe), None);
        assert!(game.contains(&path_to_wide(&tmp.path().join("game/Data/x.xml"))));
        assert!(!game.contains(&path_to_wide(&tmp.path().join("other/Data/x.xml"))));
    }

    #[test]
    fn writes_deletes_and_truncation_count_as_changes() {
        const READ: u32 = 0x8000_0000;
        const OPEN_EXISTING: u32 = 3;
        const OPEN_ALWAYS: u32 = 4;
        assert!(!may_change_file(READ, OPEN_EXISTING));
        assert!(!may_change_file(READ, OPEN_ALWAYS));
        // FILE_READ_DATA | FILE_READ_EA | FILE_EXECUTE | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE
        assert!(!may_change_file(0x0012_00A9, OPEN_EXISTING));
        for access in [
            0x4000_0000,
            0x1000_0000,
            0x0001_0000,
            0x0002,
            0x0004,
            0x0100,
        ] {
            assert!(may_change_file(READ | access, OPEN_EXISTING), "{access:#x}");
        }
        for disposition in [1, 2, 5] {
            assert!(may_change_file(READ, disposition), "{disposition}");
        }
    }

    #[test]
    fn without_redirects_lasts_for_the_whole_call() {
        let off = crate::tl_in_hook_active;
        without_redirects(|| {
            assert!(off());
            without_redirects(|| assert!(off()));
            assert!(off());
        });
        assert!(!off());
    }

    #[test]
    fn only_opens_that_can_read_the_data_count_as_reads() {
        // GENERIC_READ, what C++ streams ask for, and FILE_READ_DATA alone.
        for access in [0x8000_0000, 0x8010_0080, 0x0001] {
            assert!(reads_file(access), "{access:#x}");
        }
        // Existence and size checks: nothing, FILE_READ_ATTRIBUTES, and writing only.
        for access in [0, 0x0080, 0x4000_0000] {
            assert!(!reads_file(access), "{access:#x}");
        }
    }
}
