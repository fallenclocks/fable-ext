//! Implementations for all `fablex` CLI subcommands.
//!
//! Player builds (`--no-default-features`) compile `check`, `conflicts`, `doctor`, `explain`,
//! `bisect`, `lock`, `save`, `install`, `uninstall`, `update`, and `mods`.

#[cfg(feature = "full-dev")]
pub mod addrlib;
#[cfg(feature = "full-dev")]
pub mod api;
#[cfg(feature = "full-dev")]
pub mod bench;
pub mod bisect;
pub mod check;
#[cfg(feature = "full-dev")]
pub mod codegen;
pub mod conflicts;
#[cfg(feature = "full-dev")]
pub mod dev;
pub mod doctor;
pub mod explain;
#[cfg(feature = "full-dev")]
pub mod explore;
#[cfg(feature = "full-dev")]
pub mod fomod;
#[cfg(feature = "full-dev")]
pub mod inspect;
pub mod lock;
pub mod manage;
#[cfg(feature = "full-dev")]
pub mod mcp;
#[cfg(feature = "full-dev")]
pub mod mesh;
#[cfg(feature = "full-dev")]
pub mod names;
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
pub mod save;
#[cfg(feature = "full-dev")]
pub mod survey;
#[cfg(feature = "full-dev")]
pub mod sync_preview;
#[cfg(feature = "full-dev")]
pub mod sync_sdk;
#[cfg(feature = "full-dev")]
pub mod test;
#[cfg(feature = "full-dev")]
pub mod texture;
