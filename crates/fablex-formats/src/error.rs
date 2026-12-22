//! Structured error types returned by all ForzaTech binary format parsers and encoders.

/// Structured error returned when parsing, validating, or encoding ForzaTech assets.
#[derive(Debug, thiserror::Error)]
pub enum FormatError {
    /// Input ended before the required number of bytes could be read.
    #[error(
        "unexpected end of input in {context}: needed {needed} bytes at offset {offset}, only {available} available"
    )]
    Truncated {
        /// Logical parser site where truncation occurred.
        context: &'static str,
        /// Byte offset at which the read began.
        offset: usize,
        /// Number of bytes required.
        needed: usize,
        /// Number of bytes actually available.
        available: usize,
    },

    /// Leading magic bytes did not match the expected format signature.
    #[error("invalid magic for {format}: expected {expected}, found {found:02x?}")]
    InvalidMagic {
        /// Format name being parsed.
        format: &'static str,
        /// Human-readable description of the expected signature.
        expected: &'static str,
        /// Leading bytes actually observed.
        found: Vec<u8>,
    },

    /// Container or codec version is unsupported.
    #[error("unsupported {format} version: {version}")]
    UnsupportedVersion {
        /// Format name being parsed.
        format: &'static str,
        /// Observed version string.
        version: String,
    },

    /// Count, offset, size, or dimension exceeded safe bounds or overflowed arithmetic.
    #[error("bounds or arithmetic overflow in {context}: {detail}")]
    BoundsOverflow {
        /// Logical parser site where the bounds check failed.
        context: &'static str,
        /// Diagnostic detail explaining the overflow or safety-cap breach.
        detail: String,
    },

    /// String bytes were not valid UTF-8 or UTF-16LE.
    #[error("invalid UTF-8/UTF-16 string in {context} at offset {offset}: {detail}")]
    InvalidUtf8 {
        /// Logical parser site where decoding failed.
        context: &'static str,
        /// Byte offset of the invalid string.
        offset: usize,
        /// Underlying decode detail.
        detail: String,
    },

    /// Nested tree depth exceeded the parser's iterative stack limit.
    #[error("nesting depth limit exceeded in {context}: depth {depth} exceeds max {max_depth}")]
    DepthLimitExceeded {
        /// Logical parser site where nesting overflowed.
        context: &'static str,
        /// Observed depth.
        depth: usize,
        /// Maximum permitted depth.
        max_depth: usize,
    },

    /// Encountered an unrecognized or invalid typed value discriminator byte.
    #[error("invalid value tag 0x{tag:02x} in {context} at offset {offset}")]
    InvalidValueTag {
        /// Logical parser site where the tag was read.
        context: &'static str,
        /// Invalid discriminator byte.
        tag: u8,
        /// Byte offset of the discriminator.
        offset: usize,
    },

    /// Container structure is internally inconsistent or malformed.
    #[error("corrupt archive/container in {context}: {detail}")]
    CorruptArchive {
        /// Logical parser site where corruption was detected.
        context: &'static str,
        /// Diagnostic detail describing the structural violation.
        detail: String,
    },

    /// SQLite 3 inspection failed (underlying database error encapsulated as text).
    #[error("SQLite inspection error: {0}")]
    SqliteError(String),

    /// Asset is encrypted and FableExt intentionally bundles no proprietary decryption keys.
    #[error(
        "encrypted {format} asset cannot be decrypted (no proprietary keys bundled): {detail}"
    )]
    EncryptedNoKeys {
        /// Format name (for example `"slt"`).
        format: &'static str,
        /// Explanation of what was detected.
        detail: String,
    },

    /// Requested entry path was not found inside an archive container.
    #[error("entry '{entry}' not found in {container} archive")]
    EntryNotFound {
        /// Archive container kind (for example `"zip"`).
        container: &'static str,
        /// Normalized lookup path that could not be located.
        entry: String,
    },

    /// Underlying filesystem I/O failure.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
