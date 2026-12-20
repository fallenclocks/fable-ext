//! Mesh tooling behind `fablex mesh`: inspection (`info`), folder statistics (`survey`), lint
//! rules (`check`, also run by `fablex check`) and the compiler (`build` glTF to `.modelbin`,
//! `export` back to glTF).
//!
//! Layering: `forzatech-formats` walks the `'Grub'` bundle; [`mod@decode`] turns blobs into the
//! engine-neutral [`model::MeshModel`] (per bundle version, none registered yet); [`mod@info`] and
//! [`mod@lint`] read that model; [`mod@survey`] only counts. The compiler reads glTF with
//! [`mod@gltf_in`], writes bytes through a pluggable [`mod@layout`], decodes them again and
//! compares by value ([`mod@compare`]), and writes glTF with [`mod@gltf_out`].

#[cfg(feature = "full-dev")]
pub mod compare;
pub mod decode;
pub mod extra_bones;
#[cfg(feature = "full-dev")]
pub mod gltf_in;
#[cfg(feature = "full-dev")]
pub mod gltf_out;
#[cfg(feature = "full-dev")]
pub mod info;
pub mod layout;
pub mod lint;
pub mod math;
pub mod model;
#[cfg(feature = "full-dev")]
pub mod pipeline;
#[cfg(feature = "full-dev")]
pub mod sample;
#[cfg(feature = "full-dev")]
pub mod sidecar;
#[cfg(feature = "full-dev")]
pub mod survey;

use std::fs;
use std::path::Path;

use fablex_scene::{Diagnostic, ErrorCode, Severity};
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
    let mut pre = Vec::new();
    if layout::synthetic::is_synthetic(&bundle) && !ctx.mod_id.is_empty() {
        pre.push(
            Diagnostic::new(
                ErrorCode::FxE236,
                Severity::Error,
                "A shipped mesh is in the synthetic test layout, which the game cannot load".to_owned(),
                vec![ctx.mod_id.to_owned()],
                "It was built with `--layout synthetic-v1`, which exists only to test the tools.".to_owned(),
                "Rebuild the mesh with a game layout (fablex mesh build without --layout synthetic-v1)."
                    .to_owned(),
            )
            .with_location(ctx.location.to_owned()),
        );
    }
    Some(match decode(&bundle) {
        DecodeOutcome::Decoded(model) => FileLint {
            diagnostics: pre.into_iter().chain(lint(&model, ctx)).collect(),
            not_decoded: None,
        },
        DecodeOutcome::NotDecoded { reason } => FileLint {
            diagnostics: pre,
            not_decoded: Some(reason),
        },
    })
}

/// Validates the mod's `character/extra_bones.json`: it parses, and every id is `<mod_id>:<bone>`
/// with a valid bone name (`FX-E234`).
pub fn check_extra_bones_file(mod_id: &str, mod_dir: &Path, diagnostics: &mut Vec<Diagnostic>) {
    let loc = extra_bones::file_path(mod_dir).display().to_string();
    let bad = |what: String, how: &str| {
        Diagnostic::new(
            ErrorCode::FxE234,
            Severity::Error,
            what,
            vec![mod_id.to_owned()],
            "The core cannot add these bones to the skeleton, so meshes using them would not move."
                .to_owned(),
            how.to_owned(),
        )
        .with_location(loc.clone())
    };
    match extra_bones::load(mod_dir) {
        Err(e) => diagnostics.push(bad(
            e,
            "Rebuild the mesh with `fablex mesh build --mod` to rewrite the file.",
        )),
        Ok(file) => {
            let prefix = format!("{mod_id}:");
            for b in &file.bones {
                let ok =
                    b.id.strip_prefix(&prefix)
                        .is_some_and(extra_bones::valid_bone_name);
                if !ok {
                    diagnostics.push(bad(
                        format!("extra bone id '{}' is not '{prefix}<bone>'", b.id),
                        "A mod may only declare bones under its own id; rebuild with `fablex mesh build --mod`.",
                    ));
                }
            }
        }
    }
}

/// Lints every `.modelbin` under `<mod_dir>/assets/` and `<mod_dir>/new_assets/`. Returns the
/// asset paths it saw (for the cross-mod letter-case check) and how many files had no decoder.
pub fn lint_mod_meshes(
    mod_id: &str,
    mod_dir: &Path,
    diagnostics: &mut Vec<Diagnostic>,
) -> (Vec<ShippedPath>, usize) {
    let mut shipped = Vec::new();
    let mut not_decoded = 0usize;
    check_extra_bones_file(mod_id, mod_dir, diagnostics);

    for (folder, additive_prefix) in [("assets", false), (fablex_scene::NEW_ASSETS_DIR, true)] {
        let root = mod_dir.join(folder);
        if !root.is_dir() {
            continue;
        }
        for file in crate::commands::check::collect_files_sorted(&root) {
            let Ok(rel) = file.strip_prefix(&root) else {
                continue;
            };
            let rel_posix = rel.to_string_lossy().replace('\\', "/");
            let vpath = if additive_prefix {
                format!("{}/{mod_id}/{rel_posix}", fablex_scene::ADDITIVE_ROOT)
            } else {
                rel_posix
            };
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
    }
    (shipped, not_decoded)
}
