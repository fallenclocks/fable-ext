//! FableExt address library.
//!
//! Mods never ship raw addresses. They name a stable ID such as
//! `player.apply_damage`, and this crate turns that name into an address on whatever
//! game build is running:
//!
//! 1. **Known build** (the EXE's SHA-256 is listed in the [`IdTable`]): the stored
//!    RVA is used directly after a bounds check.
//! 2. **Cached build** (seen before on this machine): RVAs come from the
//!    `_runtime/addrlib/<sha256>.json` cache written by a previous scan.
//! 3. **Unknown build** (a game patch the table has not caught up with): every ID is
//!    rescanned with its [`Signature`]s, in order, and the first signature that
//!    resolves to exactly one location wins. Results are cached for the next boot.
//!
//! Every signature must match exactly once. A pattern that matches twice is an
//! error, never a guess (`FX-E303`).
//!
//! The ID table is a separate, versioned data file. FableExt ships the current one
//! inside its runtime zip, and a newer standalone table overrides it ([`installed`]). It holds only ID names, RVAs and
//! short signatures: never game code.
//!
//! This crate forbids `unsafe` and has no OS dependencies. The Windows bridge hands
//! it a byte view of the mapped game image; tools hand it the EXE file from disk.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod discover;
pub mod error;
pub mod explore;
pub mod host;
pub mod installed;
pub mod mockworld;
pub mod patch;
pub mod pe;
pub mod regen;
pub mod repair;
pub mod resolver;
pub mod rtti;
pub mod rva;
pub mod sig;
pub mod table;
pub mod testing;

/// Canonical workspace crate name for `fablex-addrlib`.
pub const CRATE_NAME: &str = "fablex-addrlib";

pub use error::{AddrlibError, SigError};
pub use explore::{mock_explorer, Catalog, CatalogExplorer};
pub use host::{read_field, write_field, Addressing, FieldRef, HookError, ScriptedHookFn};
pub use installed::{
    select_installed_table, TableCandidate, TableSelection, TableSource, BUNDLED_ID_TABLE_FILE,
    ID_TABLE_FILE,
};
pub use mockworld::{MockAddressing, MockWorld};
pub use patch::{patch, Accept, ApplyPolicy, PatchOptions, PatchReport, PatchStatus};
pub use pe::{PeImage, PeLayout, PeSection, RuntimeFunction};
pub use regen::{regenerate, DiffEntry, DiffReport, DiffStatus, NewBuild};
pub use resolver::{
    resolve, CacheFile, Resolution, ResolveFailure, ResolveOptions, Resolved, ResolvedSource,
};
pub use rtti::{enumerate_classes, RttiClass, RttiVtable};
pub use rva::Rva;
pub use sig::{RipOperand, Signature, MAX_FIELD_OFFSET};
pub use table::{
    BuildEntry, FieldSpec, IdEntry, IdKind, IdTable, PathArg, PathEncoding, ID_TABLE_FORMAT,
    MAX_PATH_ARG_INDEX,
};
