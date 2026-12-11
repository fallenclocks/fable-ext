//! The `[core] runtime` switch: which plumbing (hooks, SEH, crash handling, I/O, boot)
//! FableExt runs on.
//!
//! `fablex` is FableExt's own plumbing, the default and the only path wired today.
//! `sledgehammer` selects the shared Sledgehammer runtime, pinned at
//! [`SLEDGEHAMMER_REV`] in the workspace `Cargo.toml`. Until the Sledgehammer path is
//! wired, asking for it logs `FX-W004` and FableExt runs on its own plumbing. FableExt's
//! own path stays compiled in as the fallback through launch week, and mods see the
//! same fablex ABI and ID table on both paths.

use std::fmt;

/// The Sledgehammer git revision this build pins. Kept equal to the `rev` of the
/// `sledgehammer-*` entries in the workspace `Cargo.toml` (a test checks).
pub const SLEDGEHAMMER_REV: &str = "bdca86efd7d8cc0a77ec3f420daec195d078a976";

/// A runtime choice for `[core] runtime`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CoreRuntime {
    /// FableExt's own plumbing (the default).
    #[default]
    Fablex,
    /// The shared Sledgehammer runtime.
    Sledgehammer,
}

impl CoreRuntime {
    /// The value as written in `fablex.toml`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fablex => "fablex",
            Self::Sledgehammer => "sledgehammer",
        }
    }

    /// Parses a `[core] runtime` value (case-insensitive, surrounding spaces ignored).
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        if value.eq_ignore_ascii_case("fablex") {
            Some(Self::Fablex)
        } else if value.eq_ignore_ascii_case("sledgehammer") {
            Some(Self::Sledgehammer)
        } else {
            None
        }
    }

    /// Whether this build can run on this runtime. Only `fablex` until the
    /// Sledgehammer path is wired.
    #[must_use]
    pub const fn is_available(self) -> bool {
        matches!(self, Self::Fablex)
    }
}

impl fmt::Display for CoreRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why the runtime that runs is not the one `[core] runtime` asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeFallback {
    /// The value is neither `fablex` nor `sledgehammer`.
    UnknownValue(String),
    /// The value is not a string.
    NotAString,
    /// The runtime is known but this build can't run on it yet.
    Unavailable(CoreRuntime),
}

/// The outcome of the `[core] runtime` switch, decided once at Stage 0.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RuntimeSelection {
    /// The runtime FableExt runs on this session.
    pub active: CoreRuntime,
    /// Set when the setting asked for something else; logged as `FX-W004`.
    pub fallback: Option<RuntimeFallback>,
}

impl RuntimeSelection {
    /// Decides the runtime from a parsed `fablex.toml` (`None` when the file is missing or
    /// unreadable). A missing `[core]` table or `runtime` key selects `fablex`.
    #[must_use]
    pub fn from_config(config: Option<&toml::Value>) -> Self {
        let Some(raw) = config
            .and_then(|c| c.get("core"))
            .and_then(|t| t.get("runtime"))
        else {
            return Self::default();
        };
        let requested = match raw.as_str() {
            None => return Self::fallback(RuntimeFallback::NotAString),
            Some(text) => match CoreRuntime::parse(text) {
                Some(runtime) => runtime,
                None => return Self::fallback(RuntimeFallback::UnknownValue(text.to_owned())),
            },
        };
        if requested.is_available() {
            Self {
                active: requested,
                fallback: None,
            }
        } else {
            Self::fallback(RuntimeFallback::Unavailable(requested))
        }
    }

    fn fallback(reason: RuntimeFallback) -> Self {
        Self {
            active: CoreRuntime::Fablex,
            fallback: Some(reason),
        }
    }

    /// The `FX-W004` log message, when the setting was not followed.
    #[must_use]
    pub fn fallback_message(&self) -> Option<String> {
        let reason = self.fallback.as_ref()?;
        Some(match reason {
            RuntimeFallback::UnknownValue(value) => format!(
                "core.runtime = \"{value}\" is not a known runtime (use \"fablex\" or \"sledgehammer\"); running on {}",
                self.active
            ),
            RuntimeFallback::NotAString => format!(
                "core.runtime must be a string, \"fablex\" or \"sledgehammer\"; running on {}",
                self.active
            ),
            RuntimeFallback::Unavailable(requested) => format!(
                "core.runtime = \"{requested}\" is not available in this build yet; running on {}",
                self.active
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn select(text: &str) -> RuntimeSelection {
        let value = toml::from_str::<toml::Value>(text).expect("test TOML parses");
        RuntimeSelection::from_config(Some(&value))
    }

    #[test]
    fn default_is_fablex() {
        assert_eq!(
            RuntimeSelection::from_config(None),
            RuntimeSelection::default()
        );
        let sel = select("[ui]\noverlay_enabled = true\n");
        assert_eq!(sel.active, CoreRuntime::Fablex);
        assert_eq!(sel.fallback, None);
        assert_eq!(sel.fallback_message(), None);
    }

    #[test]
    fn explicit_fablex_has_no_warning() {
        let sel = select("[core]\nruntime = \" FableX \"\n");
        assert_eq!(sel.active, CoreRuntime::Fablex);
        assert_eq!(sel.fallback, None);
    }

    #[test]
    fn sledgehammer_falls_back_until_wired() {
        let sel = select("[core]\nruntime = \"sledgehammer\"\n");
        assert_eq!(sel.active, CoreRuntime::Fablex);
        assert_eq!(
            sel.fallback,
            Some(RuntimeFallback::Unavailable(CoreRuntime::Sledgehammer))
        );
        let msg = sel.fallback_message().expect("message");
        assert!(msg.contains("not available"), "{msg}");
    }

    #[test]
    fn bad_values_fall_back() {
        let sel = select("[core]\nruntime = \"turbo\"\n");
        assert_eq!(sel.active, CoreRuntime::Fablex);
        assert_eq!(
            sel.fallback,
            Some(RuntimeFallback::UnknownValue("turbo".into()))
        );
        let sel = select("[core]\nruntime = 1\n");
        assert_eq!(sel.fallback, Some(RuntimeFallback::NotAString));
    }

    #[test]
    fn pinned_rev_matches_workspace_manifest() {
        let manifest = include_str!("../../../Cargo.toml");
        let pins: Vec<&str> = manifest
            .lines()
            .filter(|l| l.trim_start().starts_with("sledgehammer-"))
            .collect();
        assert!(
            !pins.is_empty(),
            "no sledgehammer-* dependencies in Cargo.toml"
        );
        for line in pins {
            assert!(
                line.contains("https://github.com/fallenclocks/sledgehammer")
                    && line.contains(&format!("rev = \"{SLEDGEHAMMER_REV}\"")),
                "sledgehammer dependency not pinned to SLEDGEHAMMER_REV: {line}"
            );
        }
    }

    /// Both SEH shims and both hook crates link into one binary without clashing
    /// symbols. FableExt's shim exports `fablex_seh_*`, Sledgehammer's `sh_seh_*`, and
    /// both hook crates share one `minhook` build.
    #[test]
    fn sledgehammer_crates_link_alongside_fablex() {
        let backend = sledgehammer_hook::platform_backend();
        // Disabling a hook that was never created is a no-op or a NotCreated error,
        // never a crash.
        let _ = sledgehammer_hook::HookBackend::disable(&backend, 0x1000);
        let rc = sledgehammer_seh::guarded(c"fablex-test", c"link-check", -1, || 7);
        assert_eq!(rc, 7);
    }
}
