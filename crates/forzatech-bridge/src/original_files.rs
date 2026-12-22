//! Reads the game's own files, loose or in one of its plain `.zip` archives.
//!
//! Nothing here writes to the game's folder or decrypts a file. Call these inside
//! [`crate::game_folder::without_redirects`], or a mod's file may be read instead.

use std::fs;
use std::io::{Error, Read};
use std::path::Path;

use forzatech_formats::archive::{extract_zip_entry_from_file, list_zip_members, ZipMember};
use forzatech_formats::{FormatError, DEFAULT_MAX_ZIP_ENTRY_BYTES};

/// Reads a loose file.
///
/// # Errors
/// When the file cannot be read, or is larger than one archive member may be.
pub fn read_loose(path: &Path) -> std::io::Result<Vec<u8>> {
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

/// Lists the files in an archive.
///
/// # Errors
/// When `archive` cannot be read as a `.zip` file.
pub fn list_archive(archive: &Path) -> Result<Vec<ZipMember>, FormatError> {
    list_zip_members(archive)
}

/// Reads one file from an archive.
///
/// # Errors
/// When the member is missing, encrypted, damaged or too large.
pub fn read_archived(archive: &Path, member: &str) -> Result<Vec<u8>, FormatError> {
    extract_zip_entry_from_file(archive, member, DEFAULT_MAX_ZIP_ENTRY_BYTES)
}
