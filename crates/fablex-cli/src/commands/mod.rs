//! Implementations for all `fablex` CLI subcommands.
//!
//! Player builds (`--no-default-features`) compile only `check`, `doctor`, and `explain`.

#[cfg(feature = "full-dev")]
pub mod addrlib;
#[cfg(feature = "full-dev")]
pub mod api;
#[cfg(feature = "full-dev")]
pub mod bisect;
pub mod check;
#[cfg(feature = "full-dev")]
pub mod codegen;
#[cfg(feature = "full-dev")]
pub mod dev;
pub mod doctor;
pub mod explain;
#[cfg(feature = "full-dev")]
pub mod explore;
#[cfg(feature = "full-dev")]
pub mod inspect;
#[cfg(feature = "full-dev")]
pub mod lock;
#[cfg(feature = "full-dev")]
pub mod mesh;
#[cfg(feature = "full-dev")]
pub mod new;
#[cfg(feature = "full-dev")]
pub mod observations;
#[cfg(feature = "full-dev")]
pub mod pack;
#[cfg(feature = "full-dev")]
pub mod patch_gen;
#[cfg(feature = "full-dev")]
pub mod recon;
#[cfg(feature = "full-dev")]
pub mod run;
#[cfg(feature = "full-dev")]
pub mod save;
#[cfg(feature = "full-dev")]
pub mod survey;
#[cfg(feature = "full-dev")]
pub mod sync_preview;
#[cfg(feature = "full-dev")]
pub mod texture;
