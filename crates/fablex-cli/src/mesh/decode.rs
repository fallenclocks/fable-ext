//! Per-version `.modelbin` decoders.
//!
//! A decoder turns the blobs of one `'Grub'` bundle into a [`MeshModel`]. Decoders are keyed
//! by the `Modl` blob version, because one engine version bumps several blob versions at once.
//! No game version is registered yet: those need format facts from a real install (the local, read-only
//! test bed), and until then every field is reported as `not_decoded`, never guessed.

use forzatech_formats::GrubBundle;

use super::model::MeshModel;
use super::tag_label;

/// Result of trying to decode a bundle.
#[derive(Debug, Clone, PartialEq)]
pub enum DecodeOutcome {
    /// A decoder for this version read the model.
    Decoded(MeshModel),
    /// No decoder for this version (yet), or the bundle is not a model.
    NotDecoded {
        /// Why, in one line.
        reason: String,
    },
}

/// A decoder for one `Modl` blob version.
#[derive(Debug)]
pub struct Decoder {
    /// `Modl` blob major version.
    pub modl_major: u8,
    /// `Modl` blob minor version.
    pub modl_minor: u8,
    /// Decode function.
    pub decode: fn(&GrubBundle<'_>) -> Result<MeshModel, String>,
}

/// Registered decoders. The game's versions are added once per-version layouts are confirmed;
/// until then the only entry is the synthetic test layout (`Modl` v254.1), which no game uses.
pub const DECODERS: &[Decoder] = &[Decoder {
    modl_major: super::layout::synthetic::MODL_MAJOR,
    modl_minor: super::layout::synthetic::MODL_MINOR,
    decode: super::layout::synthetic::decode,
}];

/// Decodes `bundle` with the decoder for its `Modl` version, if one is registered.
#[must_use]
pub fn decode(bundle: &GrubBundle<'_>) -> DecodeOutcome {
    decode_with(bundle, DECODERS)
}

/// Same as [`decode`] with an explicit decoder list (used by tests).
#[must_use]
pub fn decode_with(bundle: &GrubBundle<'_>, decoders: &[Decoder]) -> DecodeOutcome {
    let Some(modl) = bundle.blobs.iter().find(|b| &b.tag == b"Modl") else {
        return DecodeOutcome::NotDecoded {
            reason: "the bundle has no Modl blob, so it is not a model".to_owned(),
        };
    };
    match decoders
        .iter()
        .find(|d| d.modl_major == modl.version_major && d.modl_minor == modl.version_minor)
    {
        Some(d) => match (d.decode)(bundle) {
            Ok(model) => DecodeOutcome::Decoded(model),
            Err(e) => DecodeOutcome::NotDecoded {
                reason: format!(
                    "the {} v{}.{} decoder failed: {e}",
                    tag_label(modl.tag),
                    modl.version_major,
                    modl.version_minor
                ),
            },
        },
        None => DecodeOutcome::NotDecoded {
            reason: format!(
                "no decoder for {} v{}.{} yet",
                tag_label(modl.tag),
                modl.version_major,
                modl.version_minor
            ),
        },
    }
}
