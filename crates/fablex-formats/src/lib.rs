//! Pure-Rust, zero-`unsafe` ForzaTech binary asset parsers, inspectors, and `.bxml` codec.
//!
//! This crate sits at Tier 0 of the FableExt workspace DAG with **zero internal workspace
//! dependencies** and **zero OS / Win32 / DirectX dependencies**, enabling identical
//! cross-platform validation on Linux and Windows.
//!
//! ## Supported Asset Families
//! - `.modelbin` ([`modelbin`]): Version-tolerant ForzaTech `'Grub'` bundle walker & builder.
//! - `.swatchbin` / `.pb` ([`swatchbin`]): PC/Durango `TXCB` + `TXCH` and direct `TXCB` texture metadata parser.
//! - `.materialbin` / `.shaderbin` ([`material`]): `'Grub'`, `MATL`/`MATI`, `DXBC`, and `SHDR`/`DXIL` container inspectors.
//! - `.bxml` ([`bxml`]): ForzaTech binary XML reader & deterministic writer (layout per ForzaTools).
//! - `.str` ([`str_table`]): Canonical `FSTR` (UTF-8 / UTF-16LE) and ForzaTech `LSBL`/`LSB2` localization reader.
//! - `.zip` / `.minizip` ([`archive`]): Pure-Rust ZIP EOCD/ZIP64/Central Directory parser and `PGZP` `.minizip` inspector. Extracts Store, Deflate and Forza LZX (method 21, via [`lzx`]); recognizes but never decrypts TransformIT-encrypted entries (method 22).
//! - Offline discovery ([`observe`]): typed, read-only observations from `.bxml`, `.str`, `.slt` and `.zip` members, with reason codes for unsupported input.
//! - `.slt` / SQLite 3 ([`slt`]): Zero-`unsafe` read-only SQLite 3 schema inspector with clean TFIT-encryption detection (no proprietary decryption keys bundled).

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod archive;
pub mod bxml;
pub mod dds;
pub mod detect;
pub mod error;
pub mod lzx;
pub mod material;
pub mod modelbin;
pub mod observe;
mod reader;
pub mod slt;
pub mod slt_plan;
pub mod str_table;
pub mod swatchbin;

pub use archive::{
    extract_zip_entry, extract_zip_entry_from_file, inspect_minizip_file, normalize_zip_entry_path,
    parse_minizip, parse_zip_archive, MiniZipEntryInfo, MiniZipSummary, ZipArchiveSummary,
    ZipCompressionMethod, ZipEntryInfo, DEFAULT_MAX_ZIP_ENTRY_BYTES,
};
pub use bxml::{
    diff_bxml_documents, BxmlAttribute, BxmlDiffEntry, BxmlDiffKind, BxmlDocument, BxmlNode,
    BxmlSummary, MAX_BXML_DEPTH,
};
pub use dds::{
    compile_dds_to_swatchbin, dxgi_layout_metrics, encode_dds, expected_texture_payload_bytes,
    lint_dds_summary, lint_texture_summary, max_valid_mip_levels, parse_dds, parse_guid_str,
    unpack_swatchbin_to_dds, DdsSummary, DdsTexture, SwatchOutputContainer, TextureLintFinding,
    TextureLintSeverity, DDS_MAGIC,
};
pub use detect::{detect_format, inspect_bytes, inspect_file, AssetFormat, AssetInspection};
pub use error::FormatError;
pub use material::{
    parse_materialbin, parse_shaderbin, MaterialChunkInfo, MaterialContainerKind, MaterialSummary,
    ShaderChunkInfo, ShaderContainerKind, ShaderSummary,
};
pub use modelbin::{
    parse_modelbin, GrubBlob, GrubBundle, GrubBundleBuilder, GrubMetadata, ModelBinChunk,
    ModelBinHeader, ModelBinSummary, ModelBinTag,
};
pub use reader::Endianness;
pub use slt::{
    inspect_slt_bytes, inspect_slt_file, open_slt_schema, visit_slt_text, SltInspection,
    SqliteColumnInfo, SqliteIndexInfo, SqliteSchemaSummary, SqliteTableInfo,
};
pub use slt_plan::{
    compile_slt_plan, execute_slt_statements, SltCellSelector, SltCompileResult, SltContribution,
    SltInputValue, SltOnMissing, SltOp, SltOverrideTie, SltPatchPlan, SltPlanError, SltPlannedCell,
    SltPredicate, SltSqlParam, SltSqlStatement, SLT_PATCH_PLAN_SCHEMA,
};
pub use str_table::{
    encode_named_table, named_table_name, parse_str_table_summary, StrEncoding, StrEntry,
    StrFormatKind, StrTable, StrTableSummary,
};
pub use swatchbin::{
    extract_swatchbin_payload, inspect_swatchbin_file, parse_swatchbin, DxgiFormat, SwatchBinSpec,
    SwatchBinSummary, SwatchContainerKind,
};
