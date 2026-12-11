//! Pluggable `.modelbin` writers ("layouts").
//!
//! `fablex mesh build` turns a [`MeshModel`] into bytes through one of these. The game's real
//! layout is not known yet: it is added here, beside its decoder in [`mod@crate::mesh::decode`],
//! once the mapping run has confirmed it. Until then the only layout is
//! [`synthetic::SyntheticV1`], a lossless test format that exercises the whole pipeline
//! (glTF in, build, decode, glTF out) but that the game cannot load.

pub mod synthetic;

use super::model::MeshModel;

/// One `.modelbin` writer.
pub trait ModelbinLayout: Sync + std::fmt::Debug {
    /// Id passed to `fablex mesh build --layout`.
    fn id(&self) -> &'static str;
    /// One line for `fablex mesh build --list-layouts`.
    fn summary(&self) -> &'static str;
    /// `false` for layouts the game cannot load (test layouts).
    fn loads_in_game(&self) -> bool;
    /// Serializes `model`. The vertex layout of each part is taken from its bound material's
    /// [`expected_layout`](super::model::MaterialBinding::expected_layout) when the layout
    /// stores quantized data.
    ///
    /// # Errors
    /// Returns a one-line reason when the model cannot be written in this layout.
    fn write(&self, model: &MeshModel) -> Result<Vec<u8>, String>;
}

/// Every registered layout. Game layouts come first once they exist.
pub static LAYOUTS: &[&dyn ModelbinLayout] = &[&synthetic::SyntheticV1];

/// Finds a layout by id (case-insensitive).
#[must_use]
pub fn find(id: &str) -> Option<&'static dyn ModelbinLayout> {
    LAYOUTS
        .iter()
        .copied()
        .find(|l| l.id().eq_ignore_ascii_case(id))
}

/// The layout used when `--layout` is not given: the first one the game can load, if any.
#[must_use]
pub fn default_game_layout() -> Option<&'static dyn ModelbinLayout> {
    LAYOUTS.iter().copied().find(|l| l.loads_in_game())
}
