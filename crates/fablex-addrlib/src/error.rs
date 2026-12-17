//! Errors for PE parsing, signature resolution and ID table handling.

/// Why a single [`crate::Signature`] failed to produce an address (from Sledgehammer).
///
/// Its messages carry no FX code; the resolver adds `FX-E302` (not found) and `FX-E303`
/// (ambiguous) to the attempts it reports.
pub use sledgehammer_scan::SigError;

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

impl From<sledgehammer_scan::Error> for AddrlibError {
    fn from(err: sledgehammer_scan::Error) -> Self {
        match err {
            sledgehammer_scan::Error::InvalidPe(why) => Self::InvalidPe(why),
            sledgehammer_scan::Error::InvalidTable(why) => Self::InvalidTable(why),
            sledgehammer_scan::Error::Json(e) => Self::Json(e),
            sledgehammer_scan::Error::Io(e) => Self::Io(e),
        }
    }
}

/// Adds the FX code to a resolver attempt from Sledgehammer: `FX-E302` when a signature
/// matched nothing, `FX-E303` when it matched more than once. Cached failures are
/// left as they are.
#[must_use]
pub fn with_fx_code(attempt: String) -> String {
    if attempt.starts_with("cached failure") {
        return attempt;
    }
    let code = if attempt.contains(" is ambiguous (") {
        "FX-E303"
    } else if attempt.ends_with(" not found") || attempt.contains("not a function start") {
        "FX-E302"
    } else {
        return attempt;
    };
    match attempt.split_once(": ") {
        // "signature #0: pattern '..' not found" -> "signature #0: FX-E302: pattern ..".
        Some((head, rest)) if head.starts_with("signature #") => {
            format!("{head}: {code}: {rest}")
        }
        _ => format!("{code}: {attempt}"),
    }
}
