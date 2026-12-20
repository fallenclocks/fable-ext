//! Pure-safe atomic file persistence and bounded file readers shared by config and co-save APIs.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Error returned when reading a file with a strict byte ceiling.
#[derive(Debug)]
pub(crate) enum ReadBoundedError {
    /// Underlying filesystem I/O failure.
    Io(io::Error),
    /// File length exceeded the caller-imposed maximum byte budget.
    FileTooLarge { actual: u64, max: usize },
}

/// Atomically writes `bytes` to `target_path` using a sibling temporary file,
/// explicit `sync_all()`, handle close prior to rename (Windows NTFS-safe), and
/// cleanup on any error.
pub(crate) fn atomic_write_file(target_path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write_file_checked(target_path, bytes, || Ok(()))
}

/// Recheck caller-owned inputs after the slow write and sync, just before rename.
/// This narrows the race window but does not provide a filesystem compare-and-swap.
pub(crate) fn atomic_write_file_checked(
    target_path: &Path,
    bytes: &[u8],
    before_rename: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let Some(file_name) = target_path.file_name() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "target path has no file name",
        ));
    };

    let parent = target_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    let file_stem = file_name.to_str().unwrap_or("fablex");
    let pid = std::process::id();

    let (mut file, tmp_path) = create_unique_sibling_temp(parent, file_stem, pid)?;

    let write_res = (|| -> io::Result<()> {
        file.write_all(bytes)?;
        file.flush()?;
        file.sync_all()?;
        Ok(())
    })();

    // Always drop the file handle before renaming or removing (mandatory on Windows).
    drop(file);

    if let Err(err) = write_res.and_then(|()| before_rename()) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, target_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    Ok(())
}

fn create_unique_sibling_temp(
    parent: &Path,
    file_stem: &str,
    pid: u32,
) -> io::Result<(fs::File, PathBuf)> {
    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

    for _ in 0..16 {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(".{file_stem}.{pid}.{seq}.tmp");
        let tmp_path = parent.join(tmp_name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
        {
            Ok(file) => return Ok((file, tmp_path)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }

    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "unable to allocate unique temporary sibling file after 16 attempts",
    ))
}

/// Reads a file into memory while enforcing a hard byte cap (`max_bytes`)
/// against both metadata size and concurrent file growth (TOCTOU-safe).
pub(crate) fn read_file_bounded(
    path: &Path,
    max_bytes: usize,
) -> Result<Vec<u8>, ReadBoundedError> {
    let file = fs::File::open(path).map_err(ReadBoundedError::Io)?;
    let meta = file.metadata().map_err(ReadBoundedError::Io)?;
    let reported_len = meta.len();
    if reported_len > max_bytes as u64 {
        return Err(ReadBoundedError::FileTooLarge {
            actual: reported_len,
            max: max_bytes,
        });
    }

    let initial_cap = usize::try_from(reported_len).unwrap_or(0).min(max_bytes);
    let mut buf = Vec::with_capacity(initial_cap);
    let read_limit = (max_bytes as u64).saturating_add(1);
    file.take(read_limit)
        .read_to_end(&mut buf)
        .map_err(ReadBoundedError::Io)?;

    if buf.len() > max_bytes {
        return Err(ReadBoundedError::FileTooLarge {
            actual: buf.len() as u64,
            max: max_bytes,
        });
    }

    Ok(buf)
}
