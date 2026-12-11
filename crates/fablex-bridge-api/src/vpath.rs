//! Normalized virtual asset path (`VPath`) with 100% parity against locked
//! `schemas/*.schema.json` `$defs/vpath` and ASCII case-insensitive identity.

use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::path::{Component, Path};
use std::str::{FromStr, Split};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::{BridgeError, BridgeResult};

/// Validated, normalized relative forward-slash virtual asset path.
///
/// - **Schema parity:** [`VPath::new`], [`FromStr`], [`TryFrom`], and [`Deserialize`]
///   strictly enforce the locked `schemas/*.schema.json` `$defs/vpath` contract
///   (including rejecting `\`, `:`, control characters, leading/trailing `/`, `//`,
///   `.`, `..`, empty strings, and strings exceeding [`VPath::MAX_LEN`] Unicode scalar values).
/// - **Explicit normalization:** [`VPath::normalize`] converts `\` to `/` before applying
///   strict validation, and [`VPath::from_relative_path`] converts an OS [`Path`] cleanly.
/// - **Case-insensitive lookup:** [`PartialEq`], [`Eq`], [`Hash`], [`PartialOrd`], and
///   [`Ord`] compare ASCII case-insensitively via [`VPath::canonical_key`], while
///   [`fmt::Display`], [`VPath::as_str`], and [`Serialize`] preserve original author casing.
#[derive(Clone)]
pub struct VPath {
    original: String,
    canonical: String,
}

impl VPath {
    /// Maximum allowed length in Unicode scalar values (matching `maxLength: 1024`).
    pub const MAX_LEN: usize = 1024;

    /// Strictly validates `raw` against the locked `schemas/*.schema.json` `$defs/vpath`
    /// contract and constructs a [`VPath`].
    ///
    /// Does NOT accept backslashes (`\`); use [`VPath::normalize`] for Windows/ForzaTech
    /// paths containing `\`.
    pub fn new(raw: impl Into<String>) -> BridgeResult<Self> {
        let original = raw.into();
        validate_vpath_strict(&original)?;
        let canonical = original.to_ascii_lowercase();
        Ok(Self {
            original,
            canonical,
        })
    }

    /// Converts all backslashes (`\`) in `raw` to forward slashes (`/`) and validates
    /// the resulting path strictly via [`VPath::new`].
    pub fn normalize(raw: &str) -> BridgeResult<Self> {
        let normalized = raw.replace('\\', "/");
        Self::new(normalized)
    }

    /// Converts a strictly relative filesystem [`Path`] into a validated [`VPath`].
    ///
    /// Rejects drive/UNC prefixes, root directories, leading/embedded/trailing `.` and `..`
    /// components, empty `//` segments, trailing separators, non-UTF-8 components, empty
    /// paths, and any character forbidden by `$defs/vpath`.
    ///
    /// On Windows (`cfg(windows)`), native `\` separators are normalized to `/` before
    /// strict `$defs/vpath` validation; on Unix platforms backslashes are rejected.
    pub fn from_relative_path(path: &Path) -> BridgeResult<Self> {
        let mut has_normal = false;
        for comp in path.components() {
            match comp {
                Component::Normal(os_seg) => {
                    if os_seg.to_str().is_none() {
                        return Err(BridgeError::InvalidVPath {
                            input: path.display().to_string(),
                            reason: "path contains non-UTF-8 component".to_owned(),
                        });
                    }
                    has_normal = true;
                }
                Component::Prefix(_) => {
                    return Err(BridgeError::InvalidVPath {
                        input: path.display().to_string(),
                        reason: "path must not contain a drive or UNC prefix".to_owned(),
                    });
                }
                Component::RootDir => {
                    return Err(BridgeError::InvalidVPath {
                        input: path.display().to_string(),
                        reason: "path must be relative (leading root separator forbidden)"
                            .to_owned(),
                    });
                }
                Component::CurDir => {
                    return Err(BridgeError::InvalidVPath {
                        input: path.display().to_string(),
                        reason: "path must not contain '.' segments".to_owned(),
                    });
                }
                Component::ParentDir => {
                    return Err(BridgeError::InvalidVPath {
                        input: path.display().to_string(),
                        reason: "path must not contain '..' traversal segments".to_owned(),
                    });
                }
            }
        }

        if !has_normal {
            return Err(BridgeError::InvalidVPath {
                input: path.display().to_string(),
                reason: "path must not be empty".to_owned(),
            });
        }

        let Some(raw) = path.to_str() else {
            return Err(BridgeError::InvalidVPath {
                input: path.display().to_string(),
                reason: "path contains non-UTF-8 bytes".to_owned(),
            });
        };

        #[cfg(windows)]
        {
            Self::normalize(raw)
        }
        #[cfg(not(windows))]
        {
            Self::new(raw)
        }
    }

    /// Returns the original validated forward-slash path preserving author casing.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.original
    }

    /// Returns the precomputed ASCII-lowercased canonical lookup key.
    #[must_use]
    pub fn canonical_key(&self) -> &str {
        &self.canonical
    }

    /// Iterates over the `/`-delimited path segments (preserving original casing).
    pub fn segments(&self) -> Split<'_, char> {
        self.original.split('/')
    }

    /// Returns the final segment (file or directory name) of this virtual path.
    #[must_use]
    pub fn file_name(&self) -> &str {
        self.original
            .rsplit_once('/')
            .map_or(self.original.as_str(), |(_, tail)| tail)
    }

    /// Returns the file extension (without leading `.`), if present.
    ///
    /// Dotfiles without a secondary dot (e.g., `.hidden`) return `None`.
    #[must_use]
    pub fn extension(&self) -> Option<&str> {
        let name = self.file_name();
        let (stem, ext) = name.rsplit_once('.')?;
        if stem.is_empty() || ext.is_empty() {
            None
        } else {
            Some(ext)
        }
    }

    /// Returns the parent directory as a [`VPath`], or `None` if this path has a single segment.
    #[must_use]
    pub fn parent(&self) -> Option<Self> {
        let (parent_orig, _) = self.original.rsplit_once('/')?;
        let (parent_canon, _) = self.canonical.rsplit_once('/')?;
        Some(Self {
            original: parent_orig.to_owned(),
            canonical: parent_canon.to_owned(),
        })
    }

    /// Joins a strictly valid relative sub-path onto this [`VPath`].
    pub fn join(&self, rel: &str) -> BridgeResult<Self> {
        // Validate `rel` first so leading/trailing slashes or traversal in `rel` are caught cleanly.
        let child = Self::new(rel)?;
        Self::new(format!("{}/{}", self.original, child.original))
    }
}

fn validate_vpath_strict(s: &str) -> BridgeResult<()> {
    let char_len = s.chars().count();
    if char_len == 0 {
        return Err(BridgeError::InvalidVPath {
            input: s.to_owned(),
            reason: "virtual path must not be empty".to_owned(),
        });
    }
    if char_len > VPath::MAX_LEN {
        return Err(BridgeError::InvalidVPath {
            input: s.to_owned(),
            reason: format!(
                "virtual path length {char_len} exceeds maximum of {} characters",
                VPath::MAX_LEN
            ),
        });
    }

    for ch in s.chars() {
        if ch == '\\' {
            return Err(BridgeError::InvalidVPath {
                input: s.to_owned(),
                reason:
                    "backslashes ('\\') are forbidden in strict VPaths; use '/' or VPath::normalize"
                        .to_owned(),
            });
        }
        if ch == ':' {
            return Err(BridgeError::InvalidVPath {
                input: s.to_owned(),
                reason: "':' is forbidden (blocks drive letters, ADS, and URI schemes)".to_owned(),
            });
        }
        if WINDOWS_FORBIDDEN_CHARS.contains(&ch) {
            return Err(BridgeError::InvalidVPath {
                input: s.to_owned(),
                reason: format!("'{ch}' is not allowed in Windows file names"),
            });
        }
        if (ch as u32) <= 0x1F || ch == '\x7f' {
            return Err(BridgeError::InvalidVPath {
                input: s.to_owned(),
                reason: "control characters and NUL bytes are forbidden".to_owned(),
            });
        }
    }

    for seg in s.split('/') {
        if seg.is_empty() {
            return Err(BridgeError::InvalidVPath {
                input: s.to_owned(),
                reason: "leading '/', trailing '/', and empty '//' segments are forbidden"
                    .to_owned(),
            });
        }
        if seg == "." || seg == ".." {
            return Err(BridgeError::InvalidVPath {
                input: s.to_owned(),
                reason: "'.' and '..' path segments are forbidden".to_owned(),
            });
        }
        if seg.ends_with('.') || seg.ends_with(' ') {
            return Err(BridgeError::InvalidVPath {
                input: s.to_owned(),
                reason: format!(
                    "segment '{seg}' ends with '.' or a space, which Windows drops (another file would be used)"
                ),
            });
        }
        if is_windows_reserved_name(seg) {
            return Err(BridgeError::InvalidVPath {
                input: s.to_owned(),
                reason: format!("'{seg}' is a reserved device name on Windows"),
            });
        }
    }

    Ok(())
}

/// Characters Windows does not allow in file names, beyond `\`, `:` and control characters.
const WINDOWS_FORBIDDEN_CHARS: [char; 6] = ['<', '>', '"', '|', '?', '*'];

/// `true` for Windows device names (`CON`, `NUL`, `COM1`, `LPT¹`, `CONIN$` ...), with or
/// without an extension and trailing spaces before it (`nul.txt`, `CON .bxml`): opening one
/// opens the device instead of a file.
#[must_use]
pub fn is_windows_reserved_name(segment: &str) -> bool {
    let stem = segment
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ');
    let lower = stem.to_ascii_lowercase();
    match lower.as_str() {
        "con" | "prn" | "aux" | "nul" | "conin$" | "conout$" => true,
        _ => {
            let mut chars = lower.chars();
            let prefix: String = chars.by_ref().take(3).collect();
            let digit = chars.next();
            (prefix == "com" || prefix == "lpt")
                && chars.next().is_none()
                && matches!(digit, Some('0'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}'))
        }
    }
}

impl fmt::Debug for VPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("VPath").field(&self.original).finish()
    }
}

impl fmt::Display for VPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.original)
    }
}

impl AsRef<str> for VPath {
    fn as_ref(&self) -> &str {
        &self.original
    }
}

impl PartialEq for VPath {
    fn eq(&self, other: &Self) -> bool {
        self.canonical == other.canonical
    }
}

impl Eq for VPath {}

impl Hash for VPath {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.canonical.hash(state);
    }
}

impl PartialOrd for VPath {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for VPath {
    fn cmp(&self, other: &Self) -> Ordering {
        self.canonical.cmp(&other.canonical)
    }
}

impl FromStr for VPath {
    type Err = BridgeError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

impl TryFrom<&str> for VPath {
    type Error = BridgeError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl TryFrom<String> for VPath {
    type Error = BridgeError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl Serialize for VPath {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.original)
    }
}

impl<'de> Deserialize<'de> for VPath {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::new(raw).map_err(serde::de::Error::custom)
    }
}
