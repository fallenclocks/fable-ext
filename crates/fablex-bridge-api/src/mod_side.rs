//! Which part of a mod made a registration.

use std::fmt;

/// The part of a mod that registered something with the runtime.
///
/// One mod can ship Lua scripts and a native plugin under the same mod ID, and each part starts,
/// reloads and fails on its own. Every registration records its side, so cleaning up after one
/// part leaves the other part's registrations alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ModSide {
    /// The mod's Lua scripts.
    Lua,
    /// The mod's native plugins.
    Native,
}

impl fmt::Display for ModSide {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Lua => "lua",
            Self::Native => "native",
        })
    }
}
