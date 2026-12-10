//! Errors for PE parsing, signature resolution and ID table handling.

/// Why a single [`crate::Signature`] failed to produce an address.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SigError {
    /// Nothing matched (`FX-E302`).
    #[error("FX-E302: {what} not found")]
    NotFound {
        /// Human-readable description of what was searched for.
        what: String,
    },
    /// More than one location matched, so none is trusted (`FX-E303`).
    #[error("FX-E303: {what} is ambiguous ({} matches, first RVAs {rvas:X?})", rvas.len())]
    Ambiguous {
        /// Human-readable description of what was searched for.
        what: String,
        /// Up to eight matching RVAs.
        rvas: Vec<u32>,
    },
    /// The computed address falls outside the image or the expected section kind.
    #[error("{what} resolved to RVA {rva:#X}, which is outside {expected}")]
    OutOfBounds {
        /// Human-readable description of what was resolved.
        what: String,
        /// The offending RVA.
        rva: u64,
        /// What the RVA was expected to land in.
        expected: &'static str,
    },
}

/// Errors from loading, validating or saving address library data.
#[derive(Debug, thiserror::Error)]
pub enum AddrlibError {
    /// The bytes are not a valid PE32+ (x64) image.
    #[error("invalid PE image: {0}")]
    InvalidPe(String),
    /// The ID table failed schema or semantic validation.
    #[error("invalid ID table: {0}")]
    InvalidTable(String),
    /// JSON (de)serialization failed.
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    /// Filesystem error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
