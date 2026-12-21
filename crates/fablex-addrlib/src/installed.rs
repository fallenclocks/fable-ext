//! Which installed ID table FableExt uses.
//!
//! A player can have two copies of the table in `FableExtMods/_bin/`:
//!
//! - [`BUNDLED_ID_TABLE_FILE`] (`fablex-ids.bundled.json`) ships inside the FableExt
//!   runtime zip, so a fresh install works with one download.
//! - [`ID_TABLE_FILE`] (`fablex-ids.json`) is the standalone table: the separate Nexus
//!   file and GitHub `ids-v<n>` release published after a game patch, installed on top
//!   without rebuilding FableExt.
//!
//! The two have different file names, so Mod Organizer 2 and Vortex never see them as a
//! file conflict and install order does not matter. [`select_installed_table`] picks one
//! the same way every time: the readable table with the highest `table_version` wins,
//! and on a tie the standalone table wins. Tables only grow (every regeneration keeps
//! earlier builds and bumps the version), so the newest one knows every build the older
//! one does. An unreadable copy is skipped and reported, so a damaged download never
//! hides a good table.

use std::path::{Path, PathBuf};

use crate::signature::{configured_trusted_keys, verify_table_signature, SignatureStatus};
use crate::table::{IdTable, TableReadReport};

/// File name of the standalone table in `FableExtMods/_bin/` (the separate download).
pub const ID_TABLE_FILE: &str = "fablex-ids.json";
/// File name of the table that ships inside the runtime zip, in `FableExtMods/_bin/`.
pub const BUNDLED_ID_TABLE_FILE: &str = "fablex-ids.bundled.json";

/// Where an installed table came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableSource {
    /// `_bin/fablex-ids.json`, the separately downloaded table.
    Standalone,
    /// `_bin/fablex-ids.bundled.json`, shipped with FableExt.
    Bundled,
}

impl TableSource {
    /// File name of this source in `FableExtMods/_bin/`.
    #[must_use]
    pub fn file_name(self) -> &'static str {
        match self {
            Self::Standalone => ID_TABLE_FILE,
            Self::Bundled => BUNDLED_ID_TABLE_FILE,
        }
    }

    /// Short player-facing label.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Standalone => "separately installed",
            Self::Bundled => "bundled with FableExt",
        }
    }
}

/// One table file found in `_bin/`.
#[derive(Debug, Clone)]
pub struct TableCandidate {
    /// Which copy this is.
    pub source: TableSource,
    /// Its path.
    pub path: PathBuf,
    /// The parsed table, or why it could not be used.
    pub table: Result<IdTable, String>,
    /// What the reader left out of a table from a newer FableExt (empty when unreadable).
    pub notes: TableReadReport,
    /// Verification outcome of the optional detached `<table_path>.sig` Ed25519 signature.
    pub signature: SignatureStatus,
}

/// The result of [`select_installed_table`].
#[derive(Debug, Clone, Default)]
pub struct TableSelection {
    /// Every table file that exists, standalone first.
    pub candidates: Vec<TableCandidate>,
    /// Index into `candidates` of the table in use, if any is readable.
    pub chosen: Option<usize>,
}

impl TableSelection {
    /// The table in use.
    #[must_use]
    pub fn chosen(&self) -> Option<&TableCandidate> {
        self.chosen.map(|i| &self.candidates[i])
    }

    /// The table in use, with its source and path.
    #[must_use]
    pub fn table(&self) -> Option<(&IdTable, TableSource, &Path)> {
        let c = self.chosen()?;
        c.table
            .as_ref()
            .ok()
            .map(|t| (t, c.source, c.path.as_path()))
    }

    /// Readable tables that lost to the chosen one.
    pub fn superseded(&self) -> impl Iterator<Item = (&TableCandidate, &IdTable)> {
        self.candidates
            .iter()
            .enumerate()
            .filter(move |(i, _)| Some(*i) != self.chosen)
            .filter_map(|(_, c)| c.table.as_ref().ok().map(|t| (c, t)))
    }

    /// Tables that exist but could not be read.
    pub fn damaged(&self) -> impl Iterator<Item = (&TableCandidate, &str)> {
        self.candidates
            .iter()
            .filter_map(|c| c.table.as_ref().err().map(|e| (c, e.as_str())))
    }

    /// One log line per table file, saying which one is used and why the others are not.
    #[must_use]
    pub fn log_lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some((t, source, path)) = self.table() {
            out.push(format!(
                "address library table: {} (revision {}, {})",
                path.display(),
                t.table_version,
                source.label()
            ));
            if let Some(c) = self.chosen() {
                match &c.signature {
                    SignatureStatus::Verified { key_fingerprint } => {
                        out.push(format!(
                            "address library table {}: Ed25519 signature verified (key {key_fingerprint})",
                            path.display()
                        ));
                    }
                    SignatureStatus::Invalid(reason) => {
                        out.push(format!(
                            "address library table {}: WARNING invalid Ed25519 signature ({reason})",
                            path.display()
                        ));
                    }
                    SignatureStatus::Unsigned | SignatureStatus::UnverifiedNoTrustedKeys => {}
                }
                for line in c.notes.log_lines() {
                    out.push(format!("address library table {}: {line}", path.display()));
                }
            }
        }
        for (c, t) in self.superseded() {
            out.push(format!(
                "address library table {} (revision {}) not used: a newer or equal table is installed",
                c.path.display(),
                t.table_version
            ));
        }
        for (c, e) in self.damaged() {
            out.push(format!(
                "address library table {} unusable: {e}",
                c.path.display()
            ));
        }
        out
    }
}

/// Finds the ID tables in `bin_dir` (`FableExtMods/_bin`) and picks the one to use.
#[must_use]
pub fn select_installed_table(bin_dir: &Path) -> TableSelection {
    let trusted_keys = configured_trusted_keys();
    let candidates: Vec<TableCandidate> = [TableSource::Standalone, TableSource::Bundled]
        .into_iter()
        .filter_map(|source| {
            let path = bin_dir.join(source.file_name());
            path.is_file().then(|| {
                // Tolerant on purpose: a table published after this build shipped must
                // still be usable for the parts this build understands.
                let (table, notes) = match IdTable::load_tolerant(&path) {
                    Ok((table, notes)) => (Ok(table), notes),
                    Err(e) => (Err(e.to_string()), TableReadReport::default()),
                };
                let signature = verify_table_signature(&path, &trusted_keys);
                TableCandidate {
                    source,
                    table,
                    notes,
                    signature,
                    path,
                }
            })
        })
        .collect();
    let chosen = pick(&candidates);
    TableSelection { candidates, chosen }
}

fn pick(candidates: &[TableCandidate]) -> Option<usize> {
    let mut best: Option<(usize, u32)> = None;
    for (i, c) in candidates.iter().enumerate() {
        let Ok(t) = &c.table else { continue };
        // Candidates are in preference order (standalone first), so `>` keeps the
        // standalone table on a tie.
        if best.is_none_or(|(_, v)| t.table_version > v) {
            best = Some((i, t.table_version));
        }
    }
    best.map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, version: u32) {
        let mut t = IdTable::new("fable");
        t.table_version = version;
        std::fs::write(dir.join(name), t.to_json().unwrap()).unwrap();
    }

    #[test]
    fn nothing_installed() {
        let d = tempfile::tempdir().unwrap();
        let s = select_installed_table(d.path());
        assert!(s.candidates.is_empty());
        assert!(s.table().is_none());
        assert!(s.log_lines().is_empty());
    }

    #[test]
    fn bundled_only_is_used() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), BUNDLED_ID_TABLE_FILE, 3);
        let s = select_installed_table(d.path());
        let (t, src, _) = s.table().unwrap();
        assert_eq!((t.table_version, src), (3, TableSource::Bundled));
    }

    #[test]
    fn newer_standalone_overrides_bundled() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), BUNDLED_ID_TABLE_FILE, 3);
        write(d.path(), ID_TABLE_FILE, 4);
        let s = select_installed_table(d.path());
        assert_eq!(s.table().unwrap().1, TableSource::Standalone);
        assert_eq!(s.superseded().count(), 1);
    }

    #[test]
    fn older_standalone_loses_to_newer_bundle() {
        // A player updated FableExt but left an old separate table in place.
        let d = tempfile::tempdir().unwrap();
        write(d.path(), BUNDLED_ID_TABLE_FILE, 5);
        write(d.path(), ID_TABLE_FILE, 4);
        let s = select_installed_table(d.path());
        assert_eq!(s.table().unwrap().1, TableSource::Bundled);
        let lines = s.log_lines().join("\n");
        assert!(lines.contains("revision 4) not used"), "{lines}");
    }

    #[test]
    fn tie_goes_to_standalone() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), BUNDLED_ID_TABLE_FILE, 4);
        write(d.path(), ID_TABLE_FILE, 4);
        assert_eq!(
            select_installed_table(d.path()).table().unwrap().1,
            TableSource::Standalone
        );
    }

    #[test]
    fn damaged_copy_is_skipped_not_fatal() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), BUNDLED_ID_TABLE_FILE, 2);
        std::fs::write(d.path().join(ID_TABLE_FILE), "{ not json").unwrap();
        let s = select_installed_table(d.path());
        assert_eq!(s.table().unwrap().1, TableSource::Bundled);
        assert_eq!(s.damaged().count(), 1);
        assert!(s.log_lines().iter().any(|l| l.contains("unusable")));
    }

    /// A table as a later FableExt could publish it after a game patch.
    fn future_table(version: u32, min_reader: Option<u32>) -> String {
        let level = min_reader.map_or_else(String::new, |n| format!("\"min_reader\": {n},"));
        format!(
            r#"{{
  "format": 1, {level}
  "game": "fable",
  "table_version": {version},
  "generator": {{ "tool": "fablex 9.9" }},
  "ids": {{
    "player.apply_damage": {{
      "kind": "function",
      "domain": "cap.player",
      "signatures": [
        {{ "kind": "pattern", "pattern": "48 89 5C 24 ?? 57 48 83 EC 20 8B FA" }},
        {{ "kind": "from_the_future", "anything": [1, 2, 3] }}
      ]
    }}
  }}
}}"#
        )
    }

    #[test]
    fn newer_standalone_with_parts_from_the_future_still_wins() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), BUNDLED_ID_TABLE_FILE, 3);
        std::fs::write(d.path().join(ID_TABLE_FILE), future_table(4, None)).unwrap();
        let s = select_installed_table(d.path());
        let (t, src, _) = s.table().unwrap();
        assert_eq!((t.table_version, src), (4, TableSource::Standalone));
        assert_eq!(t.ids["player.apply_damage"].signatures.len(), 1);
        assert_eq!(s.damaged().count(), 0);
        let lines = s.log_lines().join("\n");
        assert!(
            lines.contains("signatures this build cannot read"),
            "{lines}"
        );
        assert!(
            lines.contains("ignored keys from a newer table format"),
            "{lines}"
        );
    }

    #[test]
    fn standalone_that_needs_a_newer_reader_falls_back_to_the_bundle() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), BUNDLED_ID_TABLE_FILE, 3);
        std::fs::write(
            d.path().join(ID_TABLE_FILE),
            future_table(4, Some(crate::table::ID_TABLE_READER_LEVEL + 1)),
        )
        .unwrap();
        let s = select_installed_table(d.path());
        assert_eq!(s.table().unwrap().1, TableSource::Bundled);
        let (_, why) = s.damaged().next().unwrap();
        assert!(why.contains("needs a newer FableExt"), "{why}");
    }
}
