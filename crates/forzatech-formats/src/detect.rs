//! Content-first ForzaTech format detection and unified asset inspection entrypoints.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::archive::{
    find_eocd_offset, parse_minizip, parse_zip_archive, MiniZipSummary, ZipArchiveSummary,
    MINIZIP_MAGIC, ZIP64_EOCD_RECORD_SIG, ZIP_EOCD_SIG, ZIP_LOCAL_HEADER_SIG,
};
use crate::bxml::{BxmlDocument, BxmlSummary, BXML_MAGIC};
use crate::error::FormatError;
use crate::material::{
    parse_materialbin, parse_shaderbin, MaterialSummary, ShaderSummary, DXBC_MAGIC, DXIL_MAGIC,
    MATI_MAGIC, MATI_MAGIC_LE, MATL_MAGIC, SHDR_MAGIC,
};
use crate::modelbin::{
    parse_modelbin, peek_grub_tags, ModelBinSummary, GRUB_MAGIC_BE, GRUB_MAGIC_LE,
};
use crate::reader::hex_encode;
use crate::slt::{inspect_slt_bytes, inspect_slt_file, SltInspection, SQLITE_MAGIC};
use crate::str_table::{
    parse_str_table_summary, StrTableSummary, FSTR_MAGIC, LSB2_MAGIC, LSBL_MAGIC,
};
use crate::swatchbin::{
    parse_swatchbin, SwatchBinSummary, TXCB_MAGIC, TXCB_MAGIC_LE, TXCH_MAGIC, TXCH_MAGIC_LE,
};

/// Asset format classified by [`detect_format`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetFormat {
    /// ForzaTech `.modelbin` `'Grub'` 3D model bundle.
    ModelBin,
    /// ForzaTech `.swatchbin` or `.pb` texture asset (`TXCB`/`TXCH`).
    SwatchBin,
    /// ForzaTech `.materialbin` material definition container.
    MaterialBin,
    /// ForzaTech `.shaderbin` (`DXBC`/`SHDR`/`DXIL`/`Grub`) shader container.
    ShaderBin,
    /// Structured typed `.bxml` binary XML document.
    Bxml,
    /// Localization `.str` string table (`FSTR`/`LSBL`/`LSB2`).
    StrTable,
    /// Standard or ForzaTech LZX `.zip` archive.
    ZipArchive,
    /// ForzaTech `.minizip` (`PGZP`) streaming archive.
    MiniZip,
    /// Unencrypted SQLite 3 `.slt` database.
    SltSqlite,
    /// TFIT-encrypted or non-SQLite `.slt` database.
    SltEncryptedTfit,
    /// Unrecognized binary format.
    Unknown,
}

/// Unified serializable inspection result returned by [`inspect_bytes`] and [`inspect_file`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "format", rename_all = "snake_case")]
pub enum AssetInspection {
    /// Parsed `.modelbin` summary.
    ModelBin(ModelBinSummary),
    /// Parsed `.swatchbin` / `.pb` texture summary.
    SwatchBin(SwatchBinSummary),
    /// Parsed `.materialbin` summary.
    MaterialBin(MaterialSummary),
    /// Parsed `.shaderbin` summary.
    ShaderBin(ShaderSummary),
    /// Parsed `.bxml` summary.
    Bxml(BxmlSummary),
    /// Parsed `.str` string table summary.
    StrTable(StrTableSummary),
    /// Parsed `.zip` archive summary.
    ZipArchive(ZipArchiveSummary),
    /// Parsed `.minizip` streaming archive summary.
    MiniZip(MiniZipSummary),
    /// Parsed `.slt` SQLite 3 schema or clean TFIT notice.
    Slt(SltInspection),
    /// Unrecognized asset fallback with byte size and leading magic hex.
    Unknown {
        /// Total input size in bytes.
        size_bytes: usize,
        /// Leading bytes (up to 16) formatted as lowercase hexadecimal.
        magic_hex: String,
    },
}

/// Detects the ForzaTech asset format from content magic bytes with optional filename extension disambiguation.
pub fn detect_format(bytes: &[u8], file_name_hint: Option<&str>) -> AssetFormat {
    if bytes.is_empty() {
        return AssetFormat::Unknown;
    }

    let ext = file_name_hint.and_then(extract_ext);

    if bytes.starts_with(&SQLITE_MAGIC) {
        return AssetFormat::SltSqlite;
    }

    if bytes.len() >= 4 {
        let magic = [bytes[0], bytes[1], bytes[2], bytes[3]];
        match magic {
            BXML_MAGIC => return AssetFormat::Bxml,
            MINIZIP_MAGIC => return AssetFormat::MiniZip,
            FSTR_MAGIC | LSBL_MAGIC | LSB2_MAGIC => return AssetFormat::StrTable,
            DXBC_MAGIC | SHDR_MAGIC | DXIL_MAGIC => return AssetFormat::ShaderBin,
            TXCB_MAGIC | TXCB_MAGIC_LE | TXCH_MAGIC | TXCH_MAGIC_LE => {
                return AssetFormat::SwatchBin;
            }
            MATL_MAGIC | MATI_MAGIC | MATI_MAGIC_LE => return AssetFormat::MaterialBin,
            ZIP_LOCAL_HEADER_SIG
            | ZIP_EOCD_SIG
            | ZIP64_EOCD_RECORD_SIG
            | [b'P', b'K', 0x07, 0x08] => {
                return AssetFormat::ZipArchive;
            }
            GRUB_MAGIC_LE | GRUB_MAGIC_BE => {
                return disambiguate_grub(bytes, ext);
            }
            _ => {}
        }
    }

    // Extension-assisted fallbacks for headerless, encrypted, or prefixed containers.
    if let Some(ext) = ext {
        if ext.eq_ignore_ascii_case("slt") {
            return AssetFormat::SltEncryptedTfit;
        }
        if ext.eq_ignore_ascii_case("pb") && bytes.len() >= 16 {
            return AssetFormat::SwatchBin;
        }
        if ext.eq_ignore_ascii_case("zip") && find_eocd_offset(bytes).is_some() {
            return AssetFormat::ZipArchive;
        }
        if ext.eq_ignore_ascii_case("minizip") {
            return AssetFormat::MiniZip;
        }
    }
    AssetFormat::Unknown
}

/// Inspects an in-memory ForzaTech asset buffer into a serializable [`AssetInspection`].
pub fn inspect_bytes(
    bytes: &[u8],
    file_name_hint: Option<&str>,
) -> Result<AssetInspection, FormatError> {
    let ext = file_name_hint.and_then(extract_ext);
    let format = detect_format(bytes, file_name_hint);
    match format {
        AssetFormat::ModelBin => Ok(AssetInspection::ModelBin(parse_modelbin(bytes)?)),
        AssetFormat::SwatchBin => {
            let is_pb = ext.is_some_and(|e| e.eq_ignore_ascii_case("pb"));
            Ok(AssetInspection::SwatchBin(parse_swatchbin(bytes, is_pb)?))
        }
        AssetFormat::MaterialBin => Ok(AssetInspection::MaterialBin(parse_materialbin(bytes)?)),
        AssetFormat::ShaderBin => Ok(AssetInspection::ShaderBin(parse_shaderbin(bytes)?)),
        AssetFormat::Bxml => {
            let doc = BxmlDocument::from_bytes(bytes)?;
            Ok(AssetInspection::Bxml(doc.summary(bytes.len())))
        }
        AssetFormat::StrTable => Ok(AssetInspection::StrTable(parse_str_table_summary(bytes)?)),
        AssetFormat::ZipArchive => Ok(AssetInspection::ZipArchive(parse_zip_archive(bytes)?)),
        AssetFormat::MiniZip => Ok(AssetInspection::MiniZip(parse_minizip(bytes)?)),
        AssetFormat::SltSqlite | AssetFormat::SltEncryptedTfit => {
            Ok(AssetInspection::Slt(inspect_slt_bytes(bytes)?))
        }
        AssetFormat::Unknown => {
            let preview_len = bytes.len().min(16);
            Ok(AssetInspection::Unknown {
                size_bytes: bytes.len(),
                magic_hex: hex_encode(&bytes[..preview_len]),
            })
        }
    }
}

/// Inspects an on-disk ForzaTech asset file, opening `.slt` / SQLite 3 files directly in read-only mode.
pub fn inspect_file(path: &Path) -> Result<AssetInspection, FormatError> {
    let hint = path.file_name().and_then(|n| n.to_str());

    let mut file = File::open(path)?;
    let (magic_buf, n) = read_up_to_16(&mut file)?;
    let prefix = &magic_buf[..n];

    if prefix == SQLITE_MAGIC
        || matches!(
            detect_format(prefix, hint),
            AssetFormat::SltSqlite | AssetFormat::SltEncryptedTfit
        )
    {
        return Ok(AssetInspection::Slt(inspect_slt_file(path)?));
    }

    let bytes = std::fs::read(path)?;
    inspect_bytes(&bytes, hint)
}

fn read_up_to_16(file: &mut File) -> std::io::Result<([u8; 16], usize)> {
    let mut buf = [0u8; 16];
    let mut total = 0usize;
    while total < buf.len() {
        match file.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok((buf, total))
}

fn disambiguate_grub(bytes: &[u8], ext: Option<&str>) -> AssetFormat {
    let (tag_buf, tag_count) = peek_grub_tags(bytes).unwrap_or(([[0u8; 4]; 64], 0));
    let tags = &tag_buf[..tag_count];
    let has_txcb = tags.iter().any(|t| t == b"TXCB");
    if has_txcb
        || ext.is_some_and(|e| {
            e.eq_ignore_ascii_case("swatchbin") || e.eq_ignore_ascii_case("pb")
        })
    {
        return AssetFormat::SwatchBin;
    }

    let has_model_core = tags
        .iter()
        .any(|t| matches!(t, b"Modl" | b"Mesh" | b"Skel"));
    let has_shader = tags
        .iter()
        .any(|t| matches!(t, b"SHDR" | b"DXBC" | b"DXIL"));
    if ext.is_some_and(|e| e.eq_ignore_ascii_case("shaderbin"))
        || (has_shader && !has_model_core)
    {
        return AssetFormat::ShaderBin;
    }

    let has_material = tags
        .iter()
        .any(|t| matches!(t, b"MATI" | b"MatI" | b"MTPR" | b"MATL"));
    if ext.is_some_and(|e| e.eq_ignore_ascii_case("materialbin"))
        || (has_material && !has_model_core)
    {
        return AssetFormat::MaterialBin;
    }

    AssetFormat::ModelBin
}

fn extract_ext(hint: &str) -> Option<&str> {
    let file_name = hint.rsplit(['/', '\\']).next()?;
    let (_stem, ext) = file_name.rsplit_once('.')?;
    if ext.is_empty() {
        return None;
    }
    Some(ext)
}
