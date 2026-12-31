//! The `[core] runtime` switch: which plumbing (hooks, SEH, crash handling, I/O, boot)
//! FableExt runs on.
//!
//! `sledgehammer`, the default, is the shared Sledgehammer runtime, pinned at
//! [`SLEDGEHAMMER_REV`] in the workspace `Cargo.toml`. The parts in
//! [`SLEDGEHAMMER_WIRED`] run on it (the `FX-I001` boot line lists them). `fablex` is
//! FableExt's own plumbing: it stays compiled in as the fallback through launch week, and
//! mods see the same fablex ABI and ID table on both paths.
//!
//! The choice is made once at Stage 0 and published with [`set_active`], so code that
//! is not handed the runtime (the hook registry, the native plugin loader) reads it with
//! [`active`].

use std::fmt;
use std::sync::atomic::{AtomicU8, Ordering};

/// The Sledgehammer git revision this build pins. Kept equal to the `rev` of the
/// `sledgehammer-*` entries in the workspace `Cargo.toml` (a test checks).
pub const SLEDGEHAMMER_REV: &str = "0e1eeaae5958fefcfd166f411a7f696561e18234";

/// A runtime choice for `[core] runtime`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CoreRuntime {
    /// FableExt's own plumbing (the fallback).
    Fablex,
    /// The shared Sledgehammer runtime (the default).
    #[default]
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

    /// Whether this build can run on this runtime. `sledgehammer` is available as soon
    /// as one part is wired; the rest run on FableExt's own code.
    #[must_use]
    pub const fn is_available(self) -> bool {
        match self {
            Self::Fablex => true,
            Self::Sledgehammer => !SLEDGEHAMMER_WIRED.is_empty(),
        }
    }

    /// Whether `part` runs on Sledgehammer this session.
    #[must_use]
    pub fn runs_on_sledgehammer(self, part: SledgehammerPart) -> bool {
        self == Self::Sledgehammer && SLEDGEHAMMER_WIRED.contains(&part)
    }

    const fn to_raw(self) -> u8 {
        match self {
            Self::Fablex => 0,
            Self::Sledgehammer => 1,
        }
    }

    const fn from_raw(raw: u8) -> Self {
        match raw {
            0 => Self::Fablex,
            _ => Self::Sledgehammer,
        }
    }
}

/// The runtime this process runs on, as published by [`set_active`].
static ACTIVE: AtomicU8 = AtomicU8::new(CoreRuntime::Sledgehammer.to_raw());

/// Publishes the runtime chosen at Stage 0 for the rest of the process. Call it before
/// the first hook is installed and before crashwatch starts.
pub fn set_active(runtime: CoreRuntime) {
    ACTIVE.store(runtime.to_raw(), Ordering::Release);
}

/// The runtime this process runs on: the default until [`set_active`] says otherwise.
#[must_use]
pub fn active() -> CoreRuntime {
    CoreRuntime::from_raw(ACTIVE.load(Ordering::Acquire))
}

/// Whether `part` runs on Sledgehammer in this process ([`active`] runtime).
#[must_use]
pub fn active_runs_on_sledgehammer(part: SledgehammerPart) -> bool {
    active().runs_on_sledgehammer(part)
}

/// One piece of plumbing the `[core] runtime` switch moves onto Sledgehammer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SledgehammerPart {
    /// Swapchain (`Present`, resize, color space, `ExitProcess`) and file-open
    /// (`CreateFileW`, DirectStorage) hooks, through `sledgehammer-io`.
    Io,
    /// Function hooks by address (the hook registry), through `sledgehammer-hook`.
    Hooks,
    /// The SEH guard around native plugin calls, through `sledgehammer-seh`.
    Seh,
    /// Crash dumps and reports, through `sledgehammer-seh`'s crashwatch.
    Crashwatch,
    /// Boot: the staged boot (Stage 0 / Stage 1, the Stage 1 fallback timer) and the
    /// single-player safety gate, through `sledgehammer-rt` and `sledgehammer-gate`
    /// (`crate::sledgehammer_boot`).
    Boot,
}

impl SledgehammerPart {
    /// Every part, in a stable order.
    pub const ALL: &'static [Self] = &[
        Self::Io,
        Self::Hooks,
        Self::Seh,
        Self::Crashwatch,
        Self::Boot,
    ];

    /// The part's name in logs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Io => "io",
            Self::Hooks => "hooks",
            Self::Seh => "seh",
            Self::Crashwatch => "crashwatch",
            Self::Boot => "boot",
        }
    }
}

/// The parts wired onto Sledgehammer in this build. Selecting `sledgehammer` moves these;
/// the parts not listed keep running on FableExt's own code.
pub const SLEDGEHAMMER_WIRED: &[SledgehammerPart] = &[
    SledgehammerPart::Io,
    SledgehammerPart::Hooks,
    SledgehammerPart::Seh,
    SledgehammerPart::Crashwatch,
    SledgehammerPart::Boot,
];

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
    /// unreadable). A missing `[core]` table or `runtime` key selects the default.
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

    /// Names of the parts running on Sledgehammer this session (empty on `fablex`).
    #[must_use]
    pub fn sledgehammer_parts(&self) -> Vec<&'static str> {
        SledgehammerPart::ALL
            .iter()
            .filter(|p| self.active.runs_on_sledgehammer(**p))
            .map(|p| p.as_str())
            .collect()
    }

    /// Names of the parts running on FableExt's own code this session.
    #[must_use]
    pub fn fablex_parts(&self) -> Vec<&'static str> {
        SledgehammerPart::ALL
            .iter()
            .filter(|p| !self.active.runs_on_sledgehammer(**p))
            .map(|p| p.as_str())
            .collect()
    }

    fn fallback(reason: RuntimeFallback) -> Self {
        Self {
            active: match reason {
                // A default this build can't run would not be a fallback.
                RuntimeFallback::Unavailable(_) => CoreRuntime::Fablex,
                _ => CoreRuntime::default(),
            },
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
    fn default_is_sledgehammer() {
        assert_eq!(
            RuntimeSelection::from_config(None),
            RuntimeSelection::default()
        );
        let sel = select("[ui]\noverlay_enabled = true\n");
        assert_eq!(sel.active, CoreRuntime::Sledgehammer);
        assert_eq!(sel.fallback, None);
        assert_eq!(sel.fallback_message(), None);
        assert!(sel.fablex_parts().is_empty());
    }

    #[test]
    fn explicit_fablex_has_no_warning() {
        let sel = select("[core]\nruntime = \" FableX \"\n");
        assert_eq!(sel.active, CoreRuntime::Fablex);
        assert_eq!(sel.fallback, None);
    }

    #[test]
    fn sledgehammer_runs_the_wired_parts() {
        let sel = select("[core]\nruntime = \"Sledgehammer\"\n");
        assert_eq!(sel.active, CoreRuntime::Sledgehammer);
        assert_eq!(sel.fallback, None);
        assert_eq!(sel.fallback_message(), None);
        for part in SledgehammerPart::ALL {
            assert!(sel.active.runs_on_sledgehammer(*part), "{part:?}");
        }
        assert_eq!(
            sel.sledgehammer_parts(),
            vec!["io", "hooks", "seh", "crashwatch", "boot"]
        );
        let all = sel.sledgehammer_parts().len() + sel.fablex_parts().len();
        assert_eq!(all, SledgehammerPart::ALL.len());
    }

    #[test]
    fn fablex_runs_every_part_itself() {
        let sel = select("[core]\nruntime = \"fablex\"\n");
        for part in SledgehammerPart::ALL {
            assert!(!sel.active.runs_on_sledgehammer(*part));
        }
        assert!(sel.sledgehammer_parts().is_empty());
        assert_eq!(sel.fablex_parts().len(), SledgehammerPart::ALL.len());
    }

    #[test]
    fn active_value_round_trips() {
        // Before `set_active`, `ACTIVE` must read as the default.
        assert_eq!(
            CoreRuntime::from_raw(ACTIVE.load(Ordering::Acquire)),
            CoreRuntime::default()
        );
        for runtime in [CoreRuntime::Fablex, CoreRuntime::Sledgehammer] {
            assert_eq!(CoreRuntime::from_raw(runtime.to_raw()), runtime);
        }
        assert_eq!(CoreRuntime::from_raw(7), CoreRuntime::default());
    }

    #[test]
    fn bad_values_fall_back() {
        let sel = select("[core]\nruntime = \"turbo\"\n");
        assert_eq!(sel.active, CoreRuntime::default());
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

    #[test]
    fn locked_sledgehammer_sources_match_the_runtime_revision() {
        let lock = include_str!("../../../Cargo.lock");
        let source = "git+https://github.com/fallenclocks/sledgehammer";
        let expected = format!("source = \"{source}?rev={SLEDGEHAMMER_REV}#{SLEDGEHAMMER_REV}\"");
        let mut count = 0;
        for block in lock.split("[[package]]") {
            if !block
                .lines()
                .any(|line| line.starts_with("name = \"sledgehammer-"))
            {
                continue;
            }
            assert!(
                block.lines().any(|line| line == expected),
                "locked Sledgehammer dependency has a different source or revision"
            );
            count += 1;
        }
        assert!(count > 0, "no locked Sledgehammer sources");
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
