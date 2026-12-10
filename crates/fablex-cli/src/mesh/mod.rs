//! Mesh tooling behind `fablex mesh`: inspection (`info`), folder statistics (`survey`) and
//! lint rules (`check`, also run by `fablex check`).
//!
//! Layering: `forzatech-formats` walks the `'Grub'` bundle; [`mod@decode`] turns blobs into the
//! engine-neutral [`model::MeshModel`] (per bundle version, none registered yet); [`mod@info`] and
//! [`mod@lint`] read that model; [`mod@survey`] only counts.

pub mod decode;
pub mod info;
pub mod lint;
pub mod model;
pub mod survey;

use std::fs;
use std::path::Path;

use fablex_scene::Diagnostic;
use forzatech_formats::GrubBundle;

use decode::{decode, DecodeOutcome};
use lint::{lint, LintContext, ShippedPath};

/// Formats a 4CC tag as ASCII when printable, else `0x` + 8 hex digits.
#[must_use]
pub fn tag_label(tag: [u8; 4]) -> String {
    if tag.iter().all(|b| (0x20..=0x7E).contains(b)) {
        tag.iter().map(|&b| char::from(b)).collect()
    } else {
        format!("0x{:02x}{:02x}{:02x}{:02x}", tag[0], tag[1], tag[2], tag[3])
    }
}

/// `true` for a path with the `.modelbin` extension (any case).
#[must_use]
pub fn is_modelbin(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("modelbin"))
}

/// Result of linting one file.
#[derive(Debug, Clone)]
pub struct FileLint {
    /// Lint findings (empty when the file was not decoded).
    pub diagnostics: Vec<Diagnostic>,
    /// Why the file was not decoded, when it was not.
    pub not_decoded: Option<String>,
}

/// Parses, decodes and lints one model bundle already read into memory. Returns `None` when the
/// bytes are not a valid bundle (`fablex check` reports that as `FX-E203`).
#[must_use]
pub fn lint_bytes(bytes: &[u8], ctx: &LintContext<'_>) -> Option<FileLint> {
    let bundle = GrubBundle::parse(bytes).ok()?;
    Some(match decode(&bundle) {
        DecodeOutcome::Decoded(model) => FileLint {
            diagnostics: lint(&model, ctx),
            not_decoded: None,
        },
        DecodeOutcome::NotDecoded { reason } => FileLint {
            diagnostics: Vec::new(),
            not_decoded: Some(reason),
        },
    })
}

/// Lints every `.modelbin` under `<mod_dir>/assets/`. Returns the asset paths it saw (for the
/// cross-mod letter-case check) and how many files had no decoder.
pub fn lint_mod_meshes(
    mod_id: &str,
    mod_dir: &Path,
    diagnostics: &mut Vec<Diagnostic>,
) -> (Vec<ShippedPath>, usize) {
    let assets = mod_dir.join("assets");
    let mut shipped = Vec::new();
    let mut not_decoded = 0usize;
    if !assets.is_dir() {
        return (shipped, not_decoded);
    }
    for file in crate::commands::check::collect_files_sorted(&assets) {
        let Ok(rel) = file.strip_prefix(&assets) else {
            continue;
        };
        let vpath = rel.to_string_lossy().replace('\\', "/");
        let loc = file.display().to_string();
        shipped.push(ShippedPath {
            mod_id: mod_id.to_owned(),
            vpath,
            file: loc.clone(),
        });
        if !is_modelbin(&file) {
            continue;
        }
        let Ok(bytes) = fs::read(&file) else { continue };
        let ctx = LintContext::new(mod_id, &loc);
        if let Some(result) = lint_bytes(&bytes, &ctx) {
            diagnostics.extend(result.diagnostics);
            if result.not_decoded.is_some() {
                not_decoded += 1;
            }
        }
    }
    (shipped, not_decoded)
}
