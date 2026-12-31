//! Zero-`unsafe` SQLite 3 `.slt` schema inspector and clean TFIT-encryption detector.
//!
//! Uses `rusqlite` `0.44` (`bundled`, `serialize`, `limits`, `hooks`) with strict read-only and
//! defensive SQLite flags (`SQLITE_DBCONFIG_DEFENSIVE`, `TRUSTED_SCHEMA = false`,
//! `ENABLE_TRIGGER = false`, `ENABLE_VIEW = false`, `PRAGMA cell_size_check = ON`,
//! `PRAGMA query_only = ON`), a pure-Rust `sqlite3.c`-aligned Page-1 `sqlite_schema` B-tree &
//! leaf/overflow pre-validator, physically-bounded WAL/input `SQLITE_LIMIT_LENGTH`,
//! `SQLITE_LIMIT_SCHEMA`, a latched dual-fuse VM/wall-clock `progress_handler`, WAL-mode `memdb`
//! read normalization, and parameterized `pragma_table_info` / `pragma_index_list` /
//! `pragma_index_info` table-valued functions. Never bundles or claims proprietary TFIT keys.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::config::DbConfig;
use rusqlite::limits::Limit;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};

use crate::error::FormatError;
use crate::reader::hex_encode;
use crate::slt_plan::quote_ident;

/// Standard 16-byte SQLite 3 database file header magic (`"SQLite format 3\0"`).
pub const SQLITE_MAGIC: [u8; 16] = *b"SQLite format 3\0";

/// Minimum valid SQLite 3 header size in bytes.
pub const SQLITE_HEADER_LEN: usize = 100;

/// Maximum in-memory `.slt` buffer size accepted by [`inspect_slt_bytes`] (`256 MiB`).
pub const MAX_IN_MEMORY_SLT_BYTES: usize = 256 * 1024 * 1024;

/// Maximum number of user tables inspected in a single `.slt` SQLite database (OOM guard).
pub const MAX_SLT_TABLES: usize = 65_536;

/// Result of inspecting a `.slt` database asset (either SQLite 3 schema or clean TFIT notice).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SltInspection {
    /// Unencrypted SQLite 3 database with full introspected schema metadata.
    Sqlite3(SqliteSchemaSummary),
    /// TFIT-encrypted or non-SQLite `.slt` container detected cleanly without decryption keys.
    EncryptedTfit {
        /// Total input size in bytes.
        size_bytes: u64,
        /// Hex-encoded leading header bytes (up to 16 bytes).
        header_hex: String,
        /// Clean-IP explanation noting no proprietary keys are bundled.
        note: String,
    },
}

/// Complete SQLite 3 schema and file header summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteSchemaSummary {
    /// Total database size in bytes.
    pub size_bytes: u64,
    /// SQLite page size in bytes (`512..=65536`).
    pub page_size: u32,
    /// Number of database pages reported by `PRAGMA page_count`.
    pub page_count: u32,
    /// `PRAGMA user_version` integer.
    pub user_version: i32,
    /// `PRAGMA application_id` integer.
    pub application_id: i32,
    /// Database text encoding (e.g. `"UTF-8"`).
    pub encoding: String,
    /// Ordered list of user tables (excluding `sqlite_*` internal tables).
    pub tables: Vec<SqliteTableInfo>,
}

/// Schema summary for a single SQLite table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteTableInfo {
    /// Unescaped SQLite table name.
    pub name: String,
    /// Exact row count (`None` if counting failed, e.g. missing virtual-table module).
    pub row_count: Option<u64>,
    /// Ordered primary key column names (sorted by SQLite `pk` index).
    pub primary_keys: Vec<String>,
    /// Ordered column definitions from `pragma_table_info`.
    pub columns: Vec<SqliteColumnInfo>,
    /// Ordered index definitions from `pragma_index_list` / `pragma_index_info`.
    pub indexes: Vec<SqliteIndexInfo>,
}

/// Column definition reported by `pragma_table_info`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteColumnInfo {
    /// Zero-based column ordinal (`cid`).
    pub cid: i64,
    /// Column name.
    pub name: String,
    /// Declared column affinity / type string.
    pub col_type: String,
    /// `true` when the column has a `NOT NULL` constraint.
    pub not_null: bool,
    /// Optional default SQL expression string.
    pub default_value: Option<String>,
    /// 1-based position within the table's primary key (`0` if not part of PK).
    pub primary_key_index: i64,
}

/// Index definition reported by `pragma_index_list` and `pragma_index_info`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteIndexInfo {
    /// Index name.
    pub name: String,
    /// `true` if this is a `UNIQUE` index.
    pub unique: bool,
    /// Index creation origin (`"c"` = CREATE INDEX, `"u"` = UNIQUE, `"pk"` = PRIMARY KEY).
    pub origin: String,
    /// `true` if this is a partial index (`WHERE ...`).
    pub partial: bool,
    /// Ordered indexed column names (or `"<expr>"` for expression index entries).
    pub columns: Vec<String>,
}

/// Inspects an in-memory `.slt` byte slice using zero-`unsafe` read-only SQLite deserialization.
///
/// If the slice does not begin with `"SQLite format 3\0"`, returns
/// [`SltInspection::EncryptedTfit`] cleanly without panicking or claiming decryption keys.
pub fn inspect_slt_bytes(bytes: &[u8]) -> Result<SltInspection, FormatError> {
    if bytes.is_empty() {
        return Err(FormatError::Truncated {
            context: "slt.header",
            offset: 0,
            needed: 16,
            available: 0,
        });
    }

    if !bytes.starts_with(&SQLITE_MAGIC) {
        let preview_len = bytes.len().min(16);
        return Ok(SltInspection::EncryptedTfit {
            size_bytes: bytes.len() as u64,
            header_hex: hex_encode(&bytes[..preview_len]),
            note: "Non-SQLite header detected (likely TFIT-encrypted ForzaTech .slt). FableExt bundles no proprietary decryption keys.".to_string(),
        });
    }

    let conn = open_in_memory(bytes)?;
    let summary = inspect_connection(&conn, bytes.len() as u64)?;
    Ok(SltInspection::Sqlite3(summary))
}

/// Opens a plain database read-only, with every limit of this module applied.
fn open_in_memory(bytes: &[u8]) -> Result<Connection, FormatError> {
    validate_sqlite_header(bytes)?;
    if bytes.len() > MAX_IN_MEMORY_SLT_BYTES {
        return Err(FormatError::BoundsOverflow {
            context: "slt.in_memory_size",
            detail: format!(
                "in-memory SQLite buffer {} exceeds safety limit {MAX_IN_MEMORY_SLT_BYTES}; use inspect_slt_file()",
                bytes.len()
            ),
        });
    }

    let mut header_arr = [0u8; SQLITE_HEADER_LEN];
    header_arr.copy_from_slice(&bytes[..SQLITE_HEADER_LEN]);
    validate_sqlite_schema_btree_acyclic(
        bytes.len() as u64,
        None,
        SqlitePageReader::Bytes {
            bytes,
            pad_buf: Vec::new(),
        },
    )?;

    let mut conn = Connection::open_in_memory().map_err(sqlite_err)?;
    harden_connection(&mut conn, bytes.len() as u64)?;
    // SQLite's `memdb` VFS lacks `xShmMap` (`sqlite3.c:54795`), so `lockBtree` (`sqlite3.c:76098`)
    // fails with `SQLITE_CANTOPEN` whenever `read_version == 2` (`bytes[19] == 2`), regardless of
    // `write_version` (`bytes[18]`: values > 2 merely set `BTS_READ_ONLY`, still readable on disk).
    // Values `bytes[19] >= 3` are left untouched so SQLite returns `SQLITE_NOTADB` identically on
    // disk and in-memory. Normalizing only the stack-copied 100-byte header avoids extra heap copies.
    if bytes[19] == 2 {
        if header_arr[18] == 2 {
            header_arr[18] = 1;
        }
        header_arr[19] = 1;
        let chained = Read::chain(&header_arr[..], &bytes[SQLITE_HEADER_LEN..]);
        conn.deserialize_read_exact(rusqlite::MAIN_DB, chained, bytes.len(), true)
            .map_err(sqlite_err)?;
    } else {
        conn.deserialize_read_exact(rusqlite::MAIN_DB, bytes, bytes.len(), true)
            .map_err(sqlite_err)?;
    }
    conn.execute_batch("PRAGMA query_only = ON;")
        .map_err(sqlite_err)?;
    Ok(conn)
}

/// Calls `visit(table, column, text)` for every text value in the columns that `wanted(table,
/// column)` picks. Reads a plain `.slt` database from memory and changes nothing.
///
/// # Errors
/// [`FormatError::EncryptedNoKeys`] for an encrypted database. Also fails on a broken one, and on
/// one that takes longer to read than the inspection limits of this module allow.
pub fn visit_slt_text(
    bytes: &[u8],
    wanted: &dyn Fn(&str, &str) -> bool,
    visit: &mut dyn FnMut(&str, &str, &str),
) -> Result<(), FormatError> {
    let schema = open_slt_schema(bytes)?;
    // A new connection for each table, because the time limit counts from the opening.
    for table in &schema.tables {
        let columns: Vec<&str> = table
            .columns
            .iter()
            .map(|c| c.name.as_str())
            .filter(|c| wanted(&table.name, c))
            .collect();
        if columns.is_empty() {
            continue;
        }
        let conn = open_in_memory(bytes)?;
        for column in columns {
            let quoted = quote_ident(column);
            let sql = format!(
                "SELECT {quoted} FROM {} WHERE typeof({quoted}) = 'text'",
                quote_ident(&table.name)
            );
            let mut statement = conn.prepare(&sql).map_err(sqlite_err)?;
            let mut rows = statement.query([]).map_err(sqlite_err)?;
            while let Some(row) = rows.next().map_err(sqlite_err)? {
                // Text that is not valid UTF-8 is left out.
                if let Ok(value) = row.get_ref(0).map_err(sqlite_err)?.as_str() {
                    visit(&table.name, column, value);
                }
            }
        }
    }
    Ok(())
}

/// Inspects an on-disk `.slt` file without copying large SQLite databases into RAM.
pub fn inspect_slt_file(path: &Path) -> Result<SltInspection, FormatError> {
    // Match SQLite's `unixFullPathname` (`sqlite3.c:47665-47690`), which resolves symlinks before
    // deriving `<canonical>-wal` so WAL pre-validation inspects the exact same sidecar as SQLite.
    let resolved_path = if cfg!(unix) {
        std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    } else {
        path.to_path_buf()
    };
    let target_path = resolved_path.as_path();

    let mut file = File::open(target_path)?;
    let size_bytes = file.metadata()?.len();
    if size_bytes == 0 {
        return Err(FormatError::Truncated {
            context: "slt.file.header",
            offset: 0,
            needed: 16,
            available: 0,
        });
    }

    let mut header_buf = [0u8; SQLITE_HEADER_LEN];
    let to_read = size_bytes.min(SQLITE_HEADER_LEN as u64) as usize;
    file.read_exact(&mut header_buf[..to_read])?;
    let header_slice = &header_buf[..to_read];

    if !header_slice.starts_with(&SQLITE_MAGIC) {
        let preview_len = to_read.min(16);
        return Ok(SltInspection::EncryptedTfit {
            size_bytes,
            header_hex: hex_encode(&header_slice[..preview_len]),
            note: "Non-SQLite header detected (likely TFIT-encrypted ForzaTech .slt). FableExt bundles no proprietary decryption keys.".to_string(),
        });
    }

    validate_sqlite_header(header_slice)?;

    let mut validated_main_btree = false;
    let budget_bytes = match inspect_wal_overlay(target_path)? {
        WalOverlayState::None => {
            validate_sqlite_schema_btree_acyclic(
                size_bytes,
                None,
                SqlitePageReader::File {
                    file: &mut file,
                    buf: Vec::new(),
                },
            )?;
            validated_main_btree = true;
            size_bytes
        }
        WalOverlayState::Committed {
            mut wal_file,
            pages,
            db_pages,
            wal_page_size,
        } => {
            let wal_budget_bytes =
                committed_wal_budget(size_bytes, pages.len(), db_pages, wal_page_size);

            validate_sqlite_schema_btree_acyclic(
                size_bytes,
                Some(u64::from(db_pages)),
                SqlitePageReader::FileWithWal {
                    main_file: &mut file,
                    wal_file: &mut wal_file,
                    wal_pages: pages,
                    wal_page_size,
                    buf: Vec::new(),
                },
            )?;
            wal_budget_bytes
        }
    };
    drop(file);

    let summary = match open_and_inspect_file_with_flags(
        target_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        size_bytes,
        budget_bytes,
    ) {
        Ok(summary) => summary,
        Err((err, true)) => {
            // `?immutable=1` ignores any `-wal` sidecar and reads only the main database file,
            // so validate the main file's Page-1 `sqlite_schema` B-tree and size budgets strictly
            // from `size_bytes` before falling back.
            if !validated_main_btree {
                let mut main_file = File::open(target_path)?;
                validate_sqlite_schema_btree_acyclic(
                    size_bytes,
                    None,
                    SqlitePageReader::File {
                        file: &mut main_file,
                        buf: Vec::new(),
                    },
                )?;
            }
            if let Some(uri) = sqlite_immutable_file_uri(target_path) {
                match open_and_inspect_file_with_flags(
                    &uri,
                    OpenFlags::SQLITE_OPEN_READ_ONLY
                        | OpenFlags::SQLITE_OPEN_URI
                        | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                    size_bytes,
                    size_bytes,
                ) {
                    Ok(summary) => summary,
                    Err((fallback_err @ FormatError::BoundsOverflow { .. }, _)) => {
                        return Err(fallback_err);
                    }
                    Err(_) => return Err(err),
                }
            } else {
                return Err(err);
            }
        }
        Err((err, false)) => return Err(err),
    };
    Ok(SltInspection::Sqlite3(summary))
}

fn open_and_inspect_file_with_flags<P: AsRef<Path>>(
    target: P,
    flags: OpenFlags,
    size_bytes: u64,
    budget_bytes: u64,
) -> Result<SqliteSchemaSummary, (FormatError, bool)> {
    let mut conn = Connection::open_with_flags(target, flags).map_err(|err| {
        let retry = is_readonly_wal_error(&err);
        (sqlite_err(err), retry)
    })?;
    harden_connection(&mut conn, budget_bytes).map_err(|err| (err, false))?;
    conn.execute_batch("PRAGMA query_only = ON;")
        .map_err(|err| {
            let retry = is_readonly_wal_error(&err);
            (sqlite_err(err), retry)
        })?;
    inspect_connection_inner(&conn, size_bytes, budget_bytes)
}

fn is_readonly_wal_error(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(ffi, _)
            if ffi.code == rusqlite::ErrorCode::ReadOnly
                || ffi.code == rusqlite::ErrorCode::CannotOpen
    )
}

fn sqlite_immutable_file_uri(path: &Path) -> Option<String> {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let raw = resolved.to_str()?;
    let cleaned = if cfg!(windows) {
        let normalized = raw.replace('\\', "/");
        if let Some(rest) = normalized.strip_prefix("//?/UNC/") {
            format!("//{rest}")
        } else if let Some(rest) = normalized.strip_prefix("//?/") {
            rest.to_owned()
        } else {
            normalized
        }
    } else {
        raw.to_owned()
    };

    let encoded = percent_encode_uri_path(&cleaned);
    let bytes = cleaned.as_bytes();
    if cleaned.starts_with('/') {
        Some(format!("file://{encoded}?immutable=1"))
    } else if cfg!(windows)
        && bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
    {
        Some(format!("file:///{encoded}?immutable=1"))
    } else {
        Some(format!("file:{encoded}?immutable=1"))
    }
}

fn percent_encode_uri_path(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        let keep =
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/' | b':');
        if keep {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}

/// Opens a `.slt` byte slice requiring an unencrypted SQLite 3 schema, returning
/// [`FormatError::EncryptedNoKeys`] when the input is TFIT-encrypted.
pub fn open_slt_schema(bytes: &[u8]) -> Result<SqliteSchemaSummary, FormatError> {
    match inspect_slt_bytes(bytes)? {
        SltInspection::Sqlite3(schema) => Ok(schema),
        SltInspection::EncryptedTfit {
            size_bytes,
            header_hex,
            note,
        } => Err(FormatError::EncryptedNoKeys {
            format: "slt",
            detail: format!("{note} (size={size_bytes} bytes, header=0x{header_hex})"),
        }),
    }
}

fn validate_sqlite_header(bytes: &[u8]) -> Result<(), FormatError> {
    if bytes.len() < SQLITE_HEADER_LEN {
        return Err(FormatError::Truncated {
            context: "slt.sqlite_header",
            offset: 0,
            needed: SQLITE_HEADER_LEN,
            available: bytes.len(),
        });
    }
    let raw_page_size = u16::from_be_bytes([bytes[16], bytes[17]]);
    let valid_page_size =
        raw_page_size == 1 || (raw_page_size >= 512 && raw_page_size.is_power_of_two());
    if !valid_page_size {
        return Err(FormatError::SqliteError(format!(
            "invalid SQLite 3 page size header value: {raw_page_size}"
        )));
    }
    Ok(())
}

fn parse_sqlite_page_size(b16: u8, b17: u8) -> Option<usize> {
    let ps = (usize::from(b16) << 8) | (usize::from(b17) << 16);
    if (512..=65_536).contains(&ps) && ps.is_power_of_two() {
        Some(ps)
    } else {
        None
    }
}

/// Maximum number of valid, checksum-verified WAL frames scanned during pre-validation.
const MAX_WAL_VALID_FRAMES: u32 = 131_072;

/// Maximum cumulative valid, checksum-verified WAL bytes scanned during pre-validation (`256 MiB`).
const MAX_WAL_VALID_BYTES: u64 = 256 * 1024 * 1024;

/// Number of SQLite VM instructions executed between `progress_handler` ticks.
const PROGRESS_STEP_OPS: i32 = 250;

/// Bitmask for periodic wall-clock checks inside `progress_handler` (every 8 ticks = 2,000 VM ops).
const PROGRESS_CLOCK_CHECK_MASK: u64 = 0x7;

/// Unconditional defense-in-depth wall-clock cap for a single `.slt` SQLite inspection.
const MAX_SLT_INSPECT_DURATION: Duration = Duration::from_secs(2);

/// Maximum schema objects (tables + indexes + views + triggers) permitted in SQLite's C schema loader.
const MAX_SLT_SCHEMA_OBJECTS: i32 = (MAX_SLT_TABLES as i32) * 4;

enum WalOverlayState {
    None,
    Committed {
        wal_file: File,
        pages: HashMap<u32, u64>,
        db_pages: u32,
        wal_page_size: usize,
    },
}

fn wal_checksum_bytes(big_endian: bool, data: &[u8], init: (u32, u32)) -> (u32, u32) {
    let (mut s1, mut s2) = init;
    for chunk in data.as_chunks::<8>().0 {
        let w0 = if big_endian {
            u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])
        } else {
            u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])
        };
        let w1 = if big_endian {
            u32::from_be_bytes([chunk[4], chunk[5], chunk[6], chunk[7]])
        } else {
            u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]])
        };
        s1 = s1.wrapping_add(w0).wrapping_add(s2);
        s2 = s2.wrapping_add(w1).wrapping_add(s1);
    }
    (s1, s2)
}

fn inspect_wal_overlay(path: &Path) -> Result<WalOverlayState, FormatError> {
    // Match `pagerOpenWalIfPresent` (`sqlite3.c:62352-62380`): SQLite probes `<path>-wal`
    // unconditionally whenever the main database is non-empty, even for `[1, 1]` DBs!
    let mut wal_os = path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let wal_path = Path::new(&wal_os);
    let Ok(meta) = std::fs::metadata(wal_path) else {
        return Ok(WalOverlayState::None);
    };
    if !meta.is_file() || meta.len() < 32 + 24 + 512 {
        return Ok(WalOverlayState::None);
    }
    let wal_len = meta.len();

    let Ok(mut wal_file) = File::open(wal_path) else {
        return Ok(WalOverlayState::None);
    };
    let mut wal_hdr = [0u8; 32];
    if wal_file.read_exact(&mut wal_hdr).is_err() {
        return Ok(WalOverlayState::None);
    }
    let big_endian = match [wal_hdr[0], wal_hdr[1], wal_hdr[2], wal_hdr[3]] {
        [0x37, 0x7F, 0x06, 0x82] => false,
        [0x37, 0x7F, 0x06, 0x83] => true,
        _ => return Ok(WalOverlayState::None),
    };
    // Match `walIndexRecover` (`sqlite3.c:68350-68357`): accept any power-of-2 WAL page size
    // in `512..=65536` independent of the main DB header's page size.
    let wal_page_size_u32 = u32::from_be_bytes([wal_hdr[8], wal_hdr[9], wal_hdr[10], wal_hdr[11]]);
    if !(512..=65_536).contains(&wal_page_size_u32) || !wal_page_size_u32.is_power_of_two() {
        return Ok(WalOverlayState::None);
    }
    let wal_page_size = wal_page_size_u32 as usize;

    let hdr_ck = (
        u32::from_be_bytes([wal_hdr[24], wal_hdr[25], wal_hdr[26], wal_hdr[27]]),
        u32::from_be_bytes([wal_hdr[28], wal_hdr[29], wal_hdr[30], wal_hdr[31]]),
    );
    let mut ck = wal_checksum_bytes(big_endian, &wal_hdr[..24], (0, 0));
    if ck != hdr_ck {
        return Ok(WalOverlayState::None);
    }
    let format_ver = u32::from_be_bytes([wal_hdr[4], wal_hdr[5], wal_hdr[6], wal_hdr[7]]);
    if format_ver != 3_007_000 {
        return Ok(WalOverlayState::None);
    }

    let frame_size = 24u64 + (wal_page_size as u64);
    let last_frame = ((wal_len - 32) / frame_size) as u32;
    if last_frame == 0 {
        return Ok(WalOverlayState::None);
    }

    let wal_salt = &wal_hdr[16..24];
    let mut page_buf = vec![0u8; wal_page_size];
    let mut frame_hdr = [0u8; 24];
    let mut pending: Vec<(u32, u64)> = Vec::new();
    let mut committed: HashMap<u32, u64> = HashMap::new();
    let mut committed_db_pages = 0u32;
    let mut valid_frames = 0u32;
    let mut valid_wal_bytes = 0u64;

    for frame_idx in 0..last_frame {
        let offset = 32u64 + u64::from(frame_idx) * frame_size;
        if wal_file.read_exact(&mut frame_hdr).is_err() {
            break;
        }
        // Check salt AND `page_no == 0` (`walDecodeFrame:67919-67928`) BEFORE reading `page_buf`
        // so sparse zero-padded multi-GiB `-wal` files stop at the first invalid frame in < 0.1 ms.
        if &frame_hdr[8..16] != wal_salt {
            break;
        }
        let page_no = u32::from_be_bytes([frame_hdr[0], frame_hdr[1], frame_hdr[2], frame_hdr[3]]);
        if page_no == 0 {
            break;
        }
        if wal_file.read_exact(&mut page_buf).is_err() {
            break;
        }
        ck = wal_checksum_bytes(big_endian, &frame_hdr[..8], ck);
        ck = wal_checksum_bytes(big_endian, &page_buf, ck);
        let frame_ck = (
            u32::from_be_bytes([frame_hdr[16], frame_hdr[17], frame_hdr[18], frame_hdr[19]]),
            u32::from_be_bytes([frame_hdr[20], frame_hdr[21], frame_hdr[22], frame_hdr[23]]),
        );
        if ck != frame_ck {
            break;
        }

        valid_frames = valid_frames.saturating_add(1);
        valid_wal_bytes = valid_wal_bytes.saturating_add(frame_size);
        if valid_frames > MAX_WAL_VALID_FRAMES || valid_wal_bytes > MAX_WAL_VALID_BYTES {
            return Err(FormatError::BoundsOverflow {
                context: "slt.wal_size",
                detail: format!(
                    "WAL sidecar exceeded pre-validation safety cap ({valid_frames} valid frames, {valid_wal_bytes} bytes)"
                ),
            });
        }

        let db_size_after =
            u32::from_be_bytes([frame_hdr[4], frame_hdr[5], frame_hdr[6], frame_hdr[7]]);
        pending.push((page_no, offset + 24));
        if db_size_after > 0 {
            for (pg, data_off) in pending.drain(..) {
                committed.insert(pg, data_off);
            }
            committed_db_pages = db_size_after;
        }
    }

    if committed.is_empty() || committed_db_pages == 0 {
        Ok(WalOverlayState::None)
    } else {
        Ok(WalOverlayState::Committed {
            wal_file,
            pages: committed,
            db_pages: committed_db_pages,
            wal_page_size,
        })
    }
}

fn read_up_to(file: &mut File, mut dst: &mut [u8]) -> Result<usize, std::io::Error> {
    let mut total = 0usize;
    while !dst.is_empty() {
        match file.read(dst) {
            Ok(0) => break,
            Ok(n) => {
                total += n;
                dst = &mut dst[n..];
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(total)
}

enum SqlitePageReader<'a> {
    Bytes {
        bytes: &'a [u8],
        pad_buf: Vec<u8>,
    },
    File {
        file: &'a mut File,
        buf: Vec<u8>,
    },
    FileWithWal {
        main_file: &'a mut File,
        wal_file: &'a mut File,
        wal_pages: HashMap<u32, u64>,
        wal_page_size: usize,
        buf: Vec<u8>,
    },
}

impl SqlitePageReader<'_> {
    fn read_page1_header(&mut self) -> Result<Option<[u8; SQLITE_HEADER_LEN]>, FormatError> {
        let mut hdr = [0u8; SQLITE_HEADER_LEN];
        match self {
            Self::Bytes { bytes, .. } => {
                if bytes.is_empty() {
                    return Ok(None);
                }
                let n = bytes.len().min(SQLITE_HEADER_LEN);
                hdr[..n].copy_from_slice(&bytes[..n]);
                Ok(Some(hdr))
            }
            Self::File { file, .. } => {
                file.seek(SeekFrom::Start(0))?;
                let n = read_up_to(file, &mut hdr)?;
                if n == 0 {
                    Ok(None)
                } else {
                    Ok(Some(hdr))
                }
            }
            Self::FileWithWal {
                main_file,
                wal_file,
                wal_pages,
                wal_page_size,
                ..
            } => {
                if let Some(&wal_off) = wal_pages.get(&1) {
                    wal_file.seek(SeekFrom::Start(wal_off))?;
                    let to_read = SQLITE_HEADER_LEN.min(*wal_page_size);
                    let n = read_up_to(wal_file, &mut hdr[..to_read])?;
                    if n == 0 {
                        Ok(None)
                    } else {
                        Ok(Some(hdr))
                    }
                } else {
                    main_file.seek(SeekFrom::Start(0))?;
                    let n = read_up_to(main_file, &mut hdr)?;
                    if n == 0 {
                        Ok(None)
                    } else {
                        Ok(Some(hdr))
                    }
                }
            }
        }
    }

    fn read_page(&mut self, page_no: u32, page_size: usize) -> Result<Option<&[u8]>, FormatError> {
        let Some(page_index) = page_no.checked_sub(1) else {
            return Ok(None);
        };
        let Some(offset_u64) = u64::from(page_index).checked_mul(page_size as u64) else {
            return Ok(None);
        };
        match self {
            Self::Bytes { bytes, pad_buf } => {
                let Ok(start) = usize::try_from(offset_u64) else {
                    return Ok(None);
                };
                if start >= bytes.len() {
                    return Ok(None);
                }
                let avail = bytes.len() - start;
                if avail >= page_size {
                    Ok(Some(&bytes[start..start + page_size]))
                } else {
                    // Zero-pad partial trailing page reads matching `memdbRead` (`sqlite3.c:54880`).
                    pad_buf.resize(page_size, 0);
                    pad_buf[..avail].copy_from_slice(&bytes[start..]);
                    pad_buf[avail..].fill(0);
                    Ok(Some(pad_buf.as_slice()))
                }
            }
            Self::File { file, buf } => {
                if buf.len() != page_size {
                    buf.resize(page_size, 0);
                }
                file.seek(SeekFrom::Start(offset_u64))?;
                let n = read_up_to(file, buf)?;
                if n == 0 {
                    return Ok(None);
                }
                if n < page_size {
                    // Zero-pad partial trailing page reads matching `unixRead`/`readDbPage`.
                    buf[n..].fill(0);
                }
                Ok(Some(buf.as_slice()))
            }
            Self::FileWithWal {
                main_file,
                wal_file,
                wal_pages,
                wal_page_size,
                buf,
            } => {
                if buf.len() != page_size {
                    buf.resize(page_size, 0);
                }
                if let Some(&wal_off) = wal_pages.get(&page_no) {
                    // Match `sqlite3WalReadFrame` (`sqlite3.c:70620-70630`): read up to
                    // `min(page_size, wal_page_size)` bytes and zero-fill any remaining tail.
                    let to_read = page_size.min(*wal_page_size);
                    wal_file.seek(SeekFrom::Start(wal_off))?;
                    let n = read_up_to(wal_file, &mut buf[..to_read])?;
                    if n == 0 {
                        return Ok(None);
                    }
                    if n < page_size {
                        buf[n..].fill(0);
                    }
                    Ok(Some(buf.as_slice()))
                } else {
                    main_file.seek(SeekFrom::Start(offset_u64))?;
                    let n = read_up_to(main_file, buf)?;
                    if n == 0 {
                        return Ok(None);
                    }
                    if n < page_size {
                        buf[n..].fill(0);
                    }
                    Ok(Some(buf.as_slice()))
                }
            }
        }
    }
}

/// Validates in pure zero-`unsafe` Rust that Page 1's `sqlite_schema` B-tree is a strict acyclic
/// tree with non-overlapping `0x0D` leaf cells and disjoint acyclic overflow chains, matching
/// vendored SQLite `3.54.1` (`lockBtree`, `btreeInitPage`, `findCell`, `cellSizePtrTableLeaf`).
fn validate_sqlite_schema_btree_acyclic(
    total_len: u64,
    total_pages_override: Option<u64>,
    mut reader: SqlitePageReader<'_>,
) -> Result<(), FormatError> {
    let Some(p1_hdr) = reader.read_page1_header()? else {
        return Ok(());
    };
    // Mirror `lockBtree` (`sqlite3.c:76071-76175`): derive effective `page_size` and
    // `reserved_space` from resolved Page 1 (WAL if present). If resolved Page 1 fails any of
    // these checks, SQLite immediately returns `SQLITE_NOTADB` before running `sqlite3InitOne`.
    if p1_hdr[..16] != SQLITE_MAGIC || p1_hdr[19] > 2 || p1_hdr[21..24] != [64, 32, 32] {
        return Ok(());
    }
    let Some(effective_page_size) = parse_sqlite_page_size(p1_hdr[16], p1_hdr[17]) else {
        return Ok(());
    };
    let reserved_space = usize::from(p1_hdr[20]);
    let usable_size = effective_page_size.saturating_sub(reserved_space);
    if usable_size < 480 {
        return Ok(());
    }

    // Mirror `pagerPagecount` (`sqlite3.c:62318`) ceiling division and `lockBtree` (`L76055-76169`).
    let n_page_file =
        total_pages_override.unwrap_or_else(|| total_len.div_ceil(effective_page_size as u64));
    if n_page_file == 0 {
        return Ok(());
    }
    let in_hdr_npage = u32::from_be_bytes([p1_hdr[28], p1_hdr[29], p1_hdr[30], p1_hdr[31]]);
    let total_pages = if in_hdr_npage != 0
        && p1_hdr[24..28] == p1_hdr[92..96]
        && u64::from(in_hdr_npage) <= n_page_file
    {
        u64::from(in_hdr_npage)
    } else {
        n_page_file
    };
    let max_pages = total_pages.min(65_536) as usize;

    // Fast path for single-page `0x0D` `sqlite_schema`: validates non-overlapping cells in O(nCell)
    // with zero HashSet/Vec allocations unless a cell overflows to additional pages.
    let mut overflows: Vec<(u32, u32)> = Vec::new();
    let page1_is_interior = {
        let Some(page1) = reader.read_page(1, effective_page_size)? else {
            return Ok(());
        };
        match page1.get(SQLITE_HEADER_LEN).copied() {
            Some(0x0D) => {
                validate_leaf_page_and_collect_overflows(
                    page1,
                    1,
                    effective_page_size,
                    usable_size,
                    &mut overflows,
                )?;
                false
            }
            Some(0x05) => true,
            _ => return Ok(()),
        }
    };

    if !page1_is_interior {
        if !overflows.is_empty() {
            let mut visited = HashSet::new();
            visited.insert(1u32);
            walk_overflow_chains(
                &mut reader,
                &overflows,
                effective_page_size,
                usable_size,
                total_pages,
                max_pages,
                &mut visited,
            )?;
        }
        return Ok(());
    }

    let mut visited = HashSet::new();
    visited.insert(1u32);
    let mut stack = vec![1u32];
    let mut checked = 0usize;

    while let Some(page_no) = stack.pop() {
        checked += 1;
        if checked > max_pages {
            return Err(FormatError::BoundsOverflow {
                context: "slt.query_budget",
                detail: format!("sqlite_schema B-tree scan exceeded page budget {max_pages}"),
            });
        }

        let mut check_overflows = false;
        {
            let Some(page) = reader.read_page(page_no, effective_page_size)? else {
                continue;
            };
            let hdr_off = if page_no == 1 { SQLITE_HEADER_LEN } else { 0 };
            if hdr_off + 8 > usable_size || page.len() < effective_page_size {
                continue;
            }
            match page[hdr_off] {
                0x0D => {
                    overflows.clear();
                    validate_leaf_page_and_collect_overflows(
                        page,
                        page_no,
                        effective_page_size,
                        usable_size,
                        &mut overflows,
                    )?;
                    check_overflows = !overflows.is_empty();
                }
                0x05 => {
                    if hdr_off + 12 > usable_size {
                        continue;
                    }
                    let cell_count =
                        usize::from(u16::from_be_bytes([page[hdr_off + 3], page[hdr_off + 4]]));
                    let max_cells = (effective_page_size - 8) / 6;
                    if cell_count > max_cells {
                        continue;
                    }
                    if page_no != 1 && cell_count == 0 {
                        continue;
                    }
                    let right_child = u32::from_be_bytes([
                        page[hdr_off + 8],
                        page[hdr_off + 9],
                        page[hdr_off + 10],
                        page[hdr_off + 11],
                    ]);
                    let ptr_array_start = hdr_off + 12;
                    let Some(ptr_array_end) =
                        ptr_array_start.checked_add(cell_count.saturating_mul(2))
                    else {
                        continue;
                    };
                    if ptr_array_end > effective_page_size {
                        continue;
                    }

                    // Push `right_child` FIRST, then left children in reverse order, so LIFO
                    // `stack.pop()` traverses left-to-right matching SQLite's `sqlite3InitOne`.
                    push_unique_btree_child(
                        right_child,
                        total_pages,
                        max_pages,
                        &mut visited,
                        &mut stack,
                    )?;
                    let page_mask = effective_page_size - 1;
                    for i in (0..cell_count).rev() {
                        let ptr_off = ptr_array_start + i * 2;
                        let ptr =
                            usize::from(u16::from_be_bytes([page[ptr_off], page[ptr_off + 1]]))
                                & page_mask;
                        if ptr.checked_add(4).is_none_or(|end| end > page.len()) {
                            continue;
                        }
                        let left_child = u32::from_be_bytes([
                            page[ptr],
                            page[ptr + 1],
                            page[ptr + 2],
                            page[ptr + 3],
                        ]);
                        push_unique_btree_child(
                            left_child,
                            total_pages,
                            max_pages,
                            &mut visited,
                            &mut stack,
                        )?;
                    }
                }
                _ => {}
            }
        }
        if check_overflows {
            walk_overflow_chains(
                &mut reader,
                &overflows,
                effective_page_size,
                usable_size,
                total_pages,
                max_pages,
                &mut visited,
            )?;
        }
    }

    Ok(())
}

fn validate_leaf_page_and_collect_overflows(
    page: &[u8],
    page_no: u32,
    effective_page_size: usize,
    usable_size: usize,
    out_overflows: &mut Vec<(u32, u32)>,
) -> Result<(), FormatError> {
    let hdr_off = if page_no == 1 { SQLITE_HEADER_LEN } else { 0 };
    if hdr_off + 8 > usable_size || page.len() < effective_page_size {
        return Ok(());
    }
    let cell_count = usize::from(u16::from_be_bytes([page[hdr_off + 3], page[hdr_off + 4]]));
    let max_cells = (effective_page_size - 8) / 6;
    if cell_count > max_cells || cell_count == 0 {
        return Ok(());
    }
    let ptr_array_start = hdr_off + 8;
    let Some(i_cell_first) = ptr_array_start.checked_add(cell_count.saturating_mul(2)) else {
        return Ok(());
    };
    if i_cell_first > effective_page_size {
        return Ok(());
    }

    let max_cell_space = usable_size.saturating_sub(i_cell_first);
    let max_leaf = usable_size - 35;
    let min_leaf = ((usable_size - 12) * 32 / 255) - 23;
    let page_mask = effective_page_size - 1;
    let mut total_cell_bytes = 0usize;

    for i in 0..cell_count {
        let ptr_off = ptr_array_start + i * 2;
        let ptr = usize::from(u16::from_be_bytes([page[ptr_off], page[ptr_off + 1]])) & page_mask;
        let Some(&first) = page.get(ptr) else {
            continue;
        };

        // Decode payload length varint matching `cellSizePtrTableLeaf` (`sqlite3.c:74281-74289`).
        let mut cur = ptr;
        let mut n_payload = u32::from(first);
        if n_payload >= 0x80 {
            n_payload &= 0x7F;
            let end_idx = ptr.saturating_add(8);
            loop {
                cur += 1;
                let Some(&b) = page.get(cur) else {
                    break;
                };
                n_payload = (n_payload << 7) | u32::from(b & 0x7F);
                if b < 0x80 || cur >= end_idx {
                    break;
                }
            }
        }
        cur += 1;
        if cur >= page.len() {
            continue;
        }

        // Skip 64-bit rowid varint (up to 9 bytes, `sqlite3.c:74293-74300`).
        let mut key_bytes = 0usize;
        let mut truncated = false;
        while key_bytes < 9 {
            let Some(&b) = page.get(cur) else {
                truncated = true;
                break;
            };
            cur += 1;
            key_bytes += 1;
            if b < 0x80 {
                break;
            }
        }
        if truncated {
            continue;
        }

        let hdr_len = cur - ptr;
        let payload_usize = n_payload as usize;
        let cell_span = if payload_usize <= max_leaf {
            hdr_len.saturating_add(payload_usize).max(4)
        } else {
            let surplus = min_leaf + ((payload_usize - min_leaf) % (usable_size - 4));
            let n_local = if surplus <= max_leaf {
                surplus
            } else {
                min_leaf
            };
            if let Some(ovfl_end) = cur.checked_add(n_local).and_then(|off| off.checked_add(4)) {
                if ovfl_end <= page.len() {
                    let ovfl_off = ovfl_end - 4;
                    let ovfl_pg = u32::from_be_bytes([
                        page[ovfl_off],
                        page[ovfl_off + 1],
                        page[ovfl_off + 2],
                        page[ovfl_off + 3],
                    ]);
                    if ovfl_pg != 0 {
                        out_overflows.push((ovfl_pg, n_payload));
                    }
                }
            }
            hdr_len.saturating_add(n_local).saturating_add(4)
        };

        total_cell_bytes = total_cell_bytes.saturating_add(cell_span);
        if total_cell_bytes > max_cell_space {
            return Err(FormatError::BoundsOverflow {
                context: "slt.query_budget",
                detail: format!(
                    "sqlite_schema leaf page {page_no} contains overlapping or oversized cells"
                ),
            });
        }
    }

    Ok(())
}

fn walk_overflow_chains(
    reader: &mut SqlitePageReader<'_>,
    overflows: &[(u32, u32)],
    effective_page_size: usize,
    usable_size: usize,
    total_pages: u64,
    max_pages: usize,
    visited: &mut HashSet<u32>,
) -> Result<(), FormatError> {
    let ovfl_payload_per_page = usable_size.saturating_sub(4).max(1);
    for &(first_ovfl_pg, n_payload) in overflows {
        let mut ovfl_pg = first_ovfl_pg;
        let mut steps_left = (n_payload as usize / ovfl_payload_per_page).saturating_add(2);
        while ovfl_pg != 0 && steps_left > 0 {
            if !visited.insert(ovfl_pg) {
                return Err(FormatError::BoundsOverflow {
                    context: "slt.query_budget",
                    detail: format!(
                        "sqlite_schema overflow page cycle/reuse detected at page {ovfl_pg}"
                    ),
                });
            }
            if visited.len() > max_pages {
                return Err(FormatError::BoundsOverflow {
                    context: "slt.query_budget",
                    detail: format!("sqlite_schema B-tree exceeded page budget {max_pages}"),
                });
            }
            if u64::from(ovfl_pg) > total_pages {
                break;
            }
            let Some(ovfl_page) = reader.read_page(ovfl_pg, effective_page_size)? else {
                break;
            };
            if ovfl_page.len() < 4 {
                break;
            }
            ovfl_pg = u32::from_be_bytes([ovfl_page[0], ovfl_page[1], ovfl_page[2], ovfl_page[3]]);
            steps_left -= 1;
        }
    }
    Ok(())
}

fn push_unique_btree_child(
    child_pg: u32,
    total_pages: u64,
    max_pages: usize,
    visited: &mut HashSet<u32>,
    stack: &mut Vec<u32>,
) -> Result<(), FormatError> {
    if child_pg == 0 {
        return Ok(());
    }
    if !visited.insert(child_pg) {
        return Err(FormatError::BoundsOverflow {
            context: "slt.query_budget",
            detail: format!("sqlite_schema B-tree DAG/cycle detected at page {child_pg}"),
        });
    }
    if visited.len() > max_pages {
        return Err(FormatError::BoundsOverflow {
            context: "slt.query_budget",
            detail: format!("sqlite_schema B-tree exceeded page budget {max_pages}"),
        });
    }
    if u64::from(child_pg) <= total_pages {
        stack.push(child_pg);
    }
    Ok(())
}

#[derive(Debug)]
struct ProgressBudget {
    max_ticks: u64,
    ticks: u64,
    started: Instant,
    max_duration: Duration,
    tripped: bool,
}

impl ProgressBudget {
    fn new(max_ticks: u64, max_duration: Duration) -> Self {
        Self {
            max_ticks,
            ticks: 0,
            started: Instant::now(),
            max_duration,
            tripped: false,
        }
    }

    fn on_tick(&mut self) -> bool {
        if self.tripped {
            return true;
        }
        self.ticks = self.ticks.saturating_add(1);
        if self.ticks > self.max_ticks
            || ((self.ticks & PROGRESS_CLOCK_CHECK_MASK) == 0
                && self.started.elapsed() >= self.max_duration)
        {
            self.tripped = true;
            true
        } else {
            false
        }
    }
}

fn committed_wal_budget(
    size_bytes: u64,
    distinct_pages: usize,
    db_pages: u32,
    wal_page_size: usize,
) -> u64 {
    let valid_wal_bytes = (distinct_pages as u64).saturating_mul(wal_page_size as u64);
    let effective_wal_db_bytes = u64::from(db_pages)
        .saturating_mul(wal_page_size as u64)
        .min(size_bytes.saturating_add(valid_wal_bytes));
    size_bytes.max(effective_wal_db_bytes)
}

fn harden_connection(conn: &mut Connection, budget_bytes: u64) -> Result<(), FormatError> {
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)
        .map_err(sqlite_err)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)
        .map_err(sqlite_err)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)
        .map_err(sqlite_err)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_VIEW, false)
        .map_err(sqlite_err)?;

    conn.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0)
        .map_err(sqlite_err)?;
    let max_val_len = budget_bytes.clamp(4_096, 65_536) as i32;
    conn.set_limit(Limit::SQLITE_LIMIT_LENGTH, max_val_len)
        .map_err(sqlite_err)?;
    conn.set_limit(Limit::SQLITE_LIMIT_EXPR_DEPTH, 64)
        .map_err(sqlite_err)?;
    conn.set_limit(Limit::SQLITE_LIMIT_SQL_LENGTH, 65_536)
        .map_err(sqlite_err)?;
    conn.set_limit(Limit::SQLITE_LIMIT_SCHEMA, MAX_SLT_SCHEMA_OBJECTS)
        .map_err(sqlite_err)?;

    // Flag pragma (no schema load): forces `btreeInitPage` -> `btreeCellSizeCheck` on every
    // loaded B-tree page (both `sqlite_schema` and user tables).
    conn.execute_batch("PRAGMA cell_size_check = ON;")
        .map_err(sqlite_err)?;

    let max_ticks =
        budget_bytes.saturating_mul(8).clamp(200_000, 10_000_000) / (PROGRESS_STEP_OPS as u64);
    let mut budget = ProgressBudget::new(max_ticks, MAX_SLT_INSPECT_DURATION);
    conn.progress_handler(PROGRESS_STEP_OPS, Some(move || budget.on_tick()))
        .map_err(sqlite_err)?;
    Ok(())
}

fn inspect_connection(
    conn: &Connection,
    size_bytes: u64,
) -> Result<SqliteSchemaSummary, FormatError> {
    inspect_connection_inner(conn, size_bytes, size_bytes).map_err(|(err, _)| err)
}

fn inspect_connection_inner(
    conn: &Connection,
    size_bytes: u64,
    budget_bytes: u64,
) -> Result<SqliteSchemaSummary, (FormatError, bool)> {
    let map_sql = |err: rusqlite::Error| {
        let retry = is_readonly_wal_error(&err);
        (sqlite_err(err), retry)
    };

    let max_schema_bytes = usize::try_from(budget_bytes)
        .unwrap_or(usize::MAX)
        .saturating_mul(8)
        .clamp(64 * 1024, 64 * 1024 * 1024);
    let mut schema_bytes = 0usize;
    let mut charge_schema = |len: usize| -> Result<(), (FormatError, bool)> {
        schema_bytes = schema_bytes.checked_add(len).ok_or_else(|| {
            (
                FormatError::BoundsOverflow {
                    context: "slt.schema_budget",
                    detail: "cumulative SQLite schema string bytes overflowed usize".to_string(),
                },
                false,
            )
        })?;
        if schema_bytes > max_schema_bytes {
            return Err((
                FormatError::BoundsOverflow {
                    context: "slt.schema_budget",
                    detail: format!(
                        "cumulative SQLite schema string bytes {schema_bytes} exceeds safety budget {max_schema_bytes}"
                    ),
                },
                false,
            ));
        }
        Ok(())
    };

    // Query `page_count` BEFORE `page_size` so SQLite initializes page 1 on deserialized
    // `memdb` connections before reading `page_size`.
    let page_count: u32 = conn
        .query_row("PRAGMA page_count;", [], |row| row.get(0))
        .map_err(map_sql)?;
    let page_size: u32 = conn
        .query_row("PRAGMA page_size;", [], |row| row.get(0))
        .map_err(map_sql)?;
    let user_version: i32 = conn
        .query_row("PRAGMA user_version;", [], |row| row.get(0))
        .map_err(map_sql)?;
    let application_id: i32 = conn
        .query_row("PRAGMA application_id;", [], |row| row.get(0))
        .map_err(map_sql)?;
    let encoding: String = conn
        .query_row("PRAGMA encoding;", [], |row| row.get(0))
        .map_err(map_sql)?;
    charge_schema(encoding.len())?;

    // Omit SQL `ORDER BY` (and filter `sql IS NOT NULL`) so SQLite streams rows directly into
    // `charge_schema` without allocating an external disk merge-sorter (`vdbesort`).
    let table_sql = format!(
        "SELECT name FROM sqlite_schema WHERE type = 'table' AND sql IS NOT NULL AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' LIMIT {};",
        MAX_SLT_TABLES + 1
    );
    let mut table_stmt = conn.prepare(&table_sql).map_err(map_sql)?;
    let mut table_names = Vec::new();
    {
        let rows = table_stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(map_sql)?;
        for row in rows {
            let name = row.map_err(map_sql)?;
            if table_names.len() >= MAX_SLT_TABLES {
                return Err((
                    FormatError::BoundsOverflow {
                        context: "slt.tables",
                        detail: format!("table count exceeded safety cap {MAX_SLT_TABLES}"),
                    },
                    false,
                ));
            }
            charge_schema(name.len().saturating_add(8))?;
            table_names.push(name);
        }
    }
    table_names.sort();

    let mut col_stmt = conn
        .prepare("SELECT cid, name, type, \"notnull\", dflt_value, pk FROM pragma_table_info(?1);")
        .map_err(map_sql)?;
    let mut idx_list_stmt = conn
        .prepare("SELECT seq, name, \"unique\", origin, partial FROM pragma_index_list(?1);")
        .map_err(map_sql)?;
    let mut idx_info_stmt = conn
        .prepare("SELECT seqno, cid, name FROM pragma_index_info(?1);")
        .map_err(map_sql)?;

    let mut tables = Vec::with_capacity(table_names.len());
    for table_name in table_names {
        let mut columns = Vec::new();
        let mut missing_vtab = false;
        match col_stmt.query_map([&table_name], |row| {
            let not_null_int: i64 = row.get(3)?;
            Ok(SqliteColumnInfo {
                cid: row.get(0)?,
                name: row.get(1)?,
                col_type: row.get(2)?,
                not_null: not_null_int != 0,
                default_value: row.get(4)?,
                primary_key_index: row.get(5)?,
            })
        }) {
            Ok(rows) => {
                for row in rows {
                    match row {
                        Ok(col) => {
                            let pk_extra = if col.primary_key_index > 0 {
                                col.name.len()
                            } else {
                                0
                            };
                            let cost = col
                                .name
                                .len()
                                .saturating_add(col.col_type.len())
                                .saturating_add(col.default_value.as_ref().map_or(0, String::len))
                                .saturating_add(pk_extra)
                                .saturating_add(8);
                            charge_schema(cost)?;
                            columns.push(col);
                        }
                        Err(err) if is_missing_vtab_module(&err) => {
                            missing_vtab = true;
                            break;
                        }
                        Err(err) => return Err(map_sql(err)),
                    }
                }
            }
            Err(err) if is_missing_vtab_module(&err) => {
                missing_vtab = true;
            }
            Err(err) => return Err(map_sql(err)),
        }

        if missing_vtab {
            tables.push(SqliteTableInfo {
                name: table_name,
                row_count: None,
                primary_keys: Vec::new(),
                columns: Vec::new(),
                indexes: Vec::new(),
            });
            continue;
        }

        columns.sort_by_key(|c| c.cid);

        let mut pk_pairs: Vec<(i64, String)> = columns
            .iter()
            .filter(|c| c.primary_key_index > 0)
            .map(|c| (c.primary_key_index, c.name.clone()))
            .collect();
        pk_pairs.sort_by_key(|(idx, _)| *idx);
        let primary_keys = pk_pairs.into_iter().map(|(_, name)| name).collect();

        let mut raw_indexes = Vec::new();
        match idx_list_stmt.query_map([&table_name], |row| {
            let seq: i64 = row.get(0)?;
            let unique_int: i64 = row.get(2)?;
            let partial_int: i64 = row.get(4)?;
            Ok((
                seq,
                row.get::<_, String>(1)?,
                unique_int != 0,
                row.get::<_, String>(3)?,
                partial_int != 0,
            ))
        }) {
            Ok(rows) => {
                for row in rows {
                    match row {
                        Ok((seq, idx_name, unique, origin, partial)) => {
                            charge_schema(
                                idx_name
                                    .len()
                                    .saturating_add(origin.len())
                                    .saturating_add(8),
                            )?;
                            raw_indexes.push((seq, idx_name, unique, origin, partial));
                        }
                        Err(err) if is_missing_vtab_module(&err) => {
                            raw_indexes.clear();
                            break;
                        }
                        Err(err) => return Err(map_sql(err)),
                    }
                }
            }
            Err(err) if is_missing_vtab_module(&err) => {}
            Err(err) => return Err(map_sql(err)),
        }
        raw_indexes.sort_by_key(|(seq, _, _, _, _)| *seq);

        let mut indexes = Vec::with_capacity(raw_indexes.len());
        for (_seq, idx_name, unique, origin, partial) in raw_indexes {
            let mut idx_cols_with_seq = Vec::new();
            {
                let rows = idx_info_stmt
                    .query_map([&idx_name], |row| {
                        let seqno: i64 = row.get(0)?;
                        let col_name: Option<String> = row.get(2)?;
                        Ok((seqno, col_name.unwrap_or_else(|| "<expr>".to_string())))
                    })
                    .map_err(map_sql)?;
                for row in rows {
                    let (seqno, col_name) = row.map_err(map_sql)?;
                    charge_schema(col_name.len().saturating_add(8))?;
                    idx_cols_with_seq.push((seqno, col_name));
                }
            }
            idx_cols_with_seq.sort_by_key(|(seqno, _)| *seqno);
            let idx_cols = idx_cols_with_seq
                .into_iter()
                .map(|(_, col_name)| col_name)
                .collect();

            indexes.push(SqliteIndexInfo {
                name: idx_name,
                unique,
                origin,
                partial,
                columns: idx_cols,
            });
        }

        let row_count = count_table_rows(conn, &table_name).map_err(|err| (err, false))?;

        tables.push(SqliteTableInfo {
            name: table_name,
            row_count,
            primary_keys,
            columns,
            indexes,
        });
    }

    Ok(SqliteSchemaSummary {
        size_bytes,
        page_size,
        page_count,
        user_version,
        application_id,
        encoding,
        tables,
    })
}

fn is_missing_vtab_module(err: &rusqlite::Error) -> bool {
    err.to_string()
        .to_ascii_lowercase()
        .contains("no such module")
}

fn count_table_rows(conn: &Connection, table_name: &str) -> Result<Option<u64>, FormatError> {
    if table_name.contains('\0') {
        return Err(FormatError::SqliteError(
            "table name contains NUL byte".to_string(),
        ));
    }
    let escaped = table_name.replace('"', "\"\"");
    // Two-column SELECT disables SQLite's OP_Count / sqlite3BtreeCount shortcut,
    // ensuring the connection's progress_handler bounds B-tree DAG scans.
    let sql = format!("SELECT COUNT(*), 1 FROM \"main\".\"{escaped}\";");
    match conn.query_row(&sql, [], |row| row.get::<_, i64>(0)) {
        Ok(cnt) if cnt >= 0 => Ok(Some(cnt as u64)),
        Ok(_) => Ok(None),
        Err(rusqlite::Error::SqliteFailure(err, msg)) => {
            if err.code == rusqlite::ErrorCode::OperationInterrupted {
                return Err(FormatError::BoundsOverflow {
                    context: "slt.query_budget",
                    detail: format!(
                        "row count query for table '{table_name}' exceeded safety VM operation budget"
                    ),
                });
            }
            // Gracefully handle virtual tables whose module isn't registered while
            // still surfacing genuine database corruption errors.
            if err.code == rusqlite::ErrorCode::DatabaseCorrupt
                || err.code == rusqlite::ErrorCode::NotADatabase
            {
                return Err(FormatError::SqliteError(format!(
                    "{err}: {}",
                    msg.unwrap_or_default()
                )));
            }
            Ok(None)
        }
        Err(_) => Ok(None),
    }
}

fn sqlite_err(err: rusqlite::Error) -> FormatError {
    if let rusqlite::Error::SqliteFailure(ffi, _) = &err {
        if ffi.code == rusqlite::ErrorCode::OperationInterrupted {
            return FormatError::BoundsOverflow {
                context: "slt.query_budget",
                detail: "SQLite inspection exceeded safety VM operation or time budget".to_string(),
            };
        }
    }
    FormatError::SqliteError(err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn committed_wal_budget_bounds_sqlite_length_for_forged_db_pages() {
        let budget = committed_wal_budget(16_384, 1, u32::MAX, 4096);
        assert_eq!(budget, 20_480);

        let mut conn = Connection::open_in_memory().expect("open SQLite");
        harden_connection(&mut conn, budget).expect("apply WAL budget");
        assert_eq!(
            conn.limit(Limit::SQLITE_LIMIT_LENGTH)
                .expect("read length limit"),
            20_480
        );
    }

    #[test]
    fn committed_wal_budget_respects_main_size_and_declared_pages() {
        assert_eq!(committed_wal_budget(16_384, 3, 2, 4096), 16_384);
        assert_eq!(committed_wal_budget(16_384, 3, 5, 4096), 20_480);
        assert_eq!(committed_wal_budget(u64::MAX, 1, 5, 4096), u64::MAX);
        assert_eq!(committed_wal_budget(16_384, usize::MAX, 5, 4096), 20_480);
    }

    #[test]
    fn progress_budget_trips_and_latches_on_ticks_and_wall_clock() {
        let mut tick_budget = ProgressBudget::new(3, Duration::from_secs(60));
        assert!(!tick_budget.on_tick());
        assert!(!tick_budget.on_tick());
        assert!(!tick_budget.on_tick());
        assert!(tick_budget.on_tick());
        assert!(tick_budget.on_tick());

        let mut time_budget = ProgressBudget::new(u64::MAX, Duration::from_millis(5));
        std::thread::sleep(Duration::from_millis(10));
        for _ in 0..7 {
            assert!(!time_budget.on_tick());
        }
        assert!(time_budget.on_tick());
        assert!(time_budget.on_tick());
    }
}
