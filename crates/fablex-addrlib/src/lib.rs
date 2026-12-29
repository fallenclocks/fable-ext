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
//!
//! Finding things in the image is Sledgehammer's: PE parsing, signatures, RTTI and the
//! resolver come from `sledgehammer-scan`, and the patch-day tooling (feature
//! `patch-tools`, enabled only by `fablex-cli`) from `sledgehammer-discover`. This crate
//! owns the ID table format, its validation, the installed-table override, field and
//! hook access for mods, the explorer catalog and the mock world, and FableExt's FX
//! codes.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod clock;
pub mod error;
pub mod explore;
pub mod gameplay;
pub mod host;
pub mod installed;
pub mod mockworld;
#[cfg(feature = "patch-tools")]
pub mod patch;
#[cfg(feature = "patch-tools")]
mod pinned;
pub mod records;
#[cfg(feature = "patch-tools")]
pub mod regen;
pub mod resolver;
pub mod signature;
pub mod table;
pub mod testing;
pub mod values;

/// Finding candidate functions and proposing signatures (from Sledgehammer).
#[cfg(feature = "patch-tools")]
pub use sledgehammer_discover::discover;
/// Patch repair by comparing builds (from Sledgehammer).
#[cfg(feature = "patch-tools")]
pub use sledgehammer_discover::repair;
/// Finding functions by the name the game registers them under (from Sledgehammer).
#[cfg(feature = "patch-tools")]
pub use sledgehammer_discover::{catalog, registered};
/// Minimal, bounds-checked PE32+ (x64) image view (from Sledgehammer).
pub use sledgehammer_scan::pe;
/// MSVC x64 RTTI class enumeration (from Sledgehammer).
pub use sledgehammer_scan::rtti;
/// Relative virtual addresses (from Sledgehammer).
pub use sledgehammer_scan::rva;
/// Signature kinds and their resolution (from Sledgehammer).
pub use sledgehammer_scan::sig;

/// Canonical workspace crate name for `fablex-addrlib`.
pub const CRATE_NAME: &str = "fablex-addrlib";

pub use error::{AddrlibError, SigError};
pub use explore::{mock_explorer, Catalog, CatalogExplorer};
pub use gameplay::{
    CallArg, CallRecipe, FieldRecipe, GameplayBindings, GameplayIdBinding, GameplayRecipe,
    GlobalPart, GlobalRecipe, RawId, TableGameplay, GAMEPLAY_CALLER,
};
pub use host::{
    check_call_args, read_field, write_field, Addressing, FieldRef, HookArgValue, HookError,
    NestedCall, RawCallFrame, ScriptHookInstall, ScriptedHookFn, MAX_NESTED_CALLS,
};
pub use installed::{
    select_installed_table, TableCandidate, TableSelection, TableSource, BUNDLED_ID_TABLE_FILE,
    ID_TABLE_FILE,
};
pub use mockworld::{MockAddressing, MockWorld};
#[cfg(feature = "patch-tools")]
pub use patch::{patch, Accept, ApplyPolicy, PatchOptions, PatchReport, PatchStatus};
pub use pe::{CodeState, PeImage, PeLayout, PeSection, RuntimeFunction};
pub use records::{RecordBindings, TableRecords};
#[cfg(feature = "patch-tools")]
pub use regen::{regenerate, DiffEntry, DiffReport, DiffStatus, NewBuild};
pub use resolver::{
    resolve, resolve_with_policy, CacheFile, Resolution, ResolveFailure, ResolveOptions,
    ResolvePolicy, ResolveStats, Resolved, ResolvedSource, VerifiedCacheFile,
};
pub use rtti::{enumerate_classes, RttiClass, RttiVtable};
pub use rva::Rva;
pub use sig::{RipOperand, Signature, MAX_FIELD_OFFSET};
pub use signature::{
    configured_trusted_keys, key_fingerprint, parse_ed25519_pubkey_hex, parse_signature_file,
    signature_path_for, verify_ed25519, verify_table_signature, verify_table_signature_with_path,
    SignatureStatus, BUILTIN_TRUSTED_PUBLIC_KEYS, SIGNATURE_FILE_SUFFIX, TRUSTED_PUBLIC_KEYS_ENV,
};
pub use table::{
    BuildEntry, FieldSpec, FunctionPrototype, IdEntry, IdKind, IdTable, IdTier, ParamType, PathArg,
    PathEncoding, ReturnType, SaveFolder, SuccessReturn, TableReadReport, ID_TABLE_FORMAT,
    ID_TABLE_READER_LEVEL, MAX_PATH_ARG_INDEX, MAX_SCRIPT_HOOK_ARGS,
};
pub use values::{
    ContextSource, ValueBindings, ValueDecision, ValueFeed, ValueLaw, ValuePlace, ValueRecipe,
    VALUE_FEED_OWNER,
};
