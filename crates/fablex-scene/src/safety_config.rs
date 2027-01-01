//! `[safety]` in `_config/fablex.toml`, read the same way by both runtimes and `fablex doctor`.
//!
//! Each switch is read on its own. A bad value or a typo elsewhere in the file must not lose
//! the player's request to switch FableExt off (`#329`).

use std::path::Path;

use toml::de::{DeTable, DeValue};

/// Text of `_config/fablex.toml` under `mods_dir`, empty when there is none. Bytes that are not
/// UTF-8 are replaced, so one odd character cannot hide the rest of the file.
#[must_use]
pub fn read_config_text(mods_dir: &Path) -> String {
    std::fs::read(mods_dir.join("_config").join("fablex.toml"))
        .map(|raw| String::from_utf8_lossy(&raw).into_owned())
        .unwrap_or_default()
}

/// The `[safety]` switches as the player set them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SafetySwitches {
    /// `kill_switch = true`: FableExt stays off.
    pub kill_switch: bool,
    /// `allow_store_build = true`. Only honoured when the whole file parses, because it
    /// loosens a check.
    pub allow_store_build: bool,
    /// `kill_switch` is set to something other than `true` or `false`, so it does nothing.
    pub kill_switch_invalid: bool,
    /// `block_game_hooks = true`: nothing may patch the game's own code (`#122`).
    pub block_game_hooks: bool,
    /// `skip_crashed_plugins = false`: load a native plugin again even if it crashed the game.
    pub keep_crashed_plugins: bool,
}

impl SafetySwitches {
    /// Reads the switches from the text of `fablex.toml`.
    #[must_use]
    pub fn from_toml_str(text: &str) -> Self {
        let (root, errors) = DeTable::parse_recoverable(text);
        let Some(DeValue::Table(safety)) = root.get_ref().get("safety").map(|v| v.get_ref()) else {
            return Self::default();
        };
        let switch = |name: &str| safety.get(name).map(|v| v.get_ref());
        let is_true = |v: Option<&DeValue<'_>>| matches!(v, Some(DeValue::Boolean(true)));
        let kill_switch = switch("kill_switch");
        Self {
            kill_switch: is_true(kill_switch),
            allow_store_build: errors.is_empty() && is_true(switch("allow_store_build")),
            block_game_hooks: is_true(switch("block_game_hooks")),
            keep_crashed_plugins: matches!(
                switch("skip_crashed_plugins"),
                Some(DeValue::Boolean(false))
            ),
            kill_switch_invalid: kill_switch.is_some_and(|v| !matches!(v, DeValue::Boolean(_))),
        }
    }
}

/// Parts of a program name that only crash and error reporters have, compared without case,
/// spaces or punctuation.
const CRASH_REPORTER_NAME_PARTS: [&str; 7] = [
    "crashreport",
    "crashhandler",
    "crashpad",
    "crashsender",
    "crashuploader",
    "errorreport",
    "bugreport",
];

/// `true` when `exe_file_name` is the name of a crash reporter, such as
/// `REDEngineErrorReporter.exe`.
///
/// Games ship one next to their own program and start it with the game, so it loads FableExt's
/// proxy DLL too. Most have a name of their own that no fixed list can hold.
#[must_use]
pub fn is_crash_reporter_exe(exe_file_name: &str) -> bool {
    let name: String = exe_file_name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    CRASH_REPORTER_NAME_PARTS
        .iter()
        .any(|part| name.contains(part))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn off(text: &str) -> bool {
        SafetySwitches::from_toml_str(text).kill_switch
    }

    #[test]
    fn a_bad_neighbour_does_not_lose_the_request() {
        for text in [
            "[safety]\nkill_switch = true\n",
            "[safety]\nkill_switch = true\nallow_store_build = \"yes\"\n",
            "[safety]\nallow_store_build = 1\nkill_switch = true # off\n",
            "safety = { kill_switch = true, allow_store_build = [] }\n",
            "\u{feff}[safety]\nkill_switch = true\n",
            "safety.kill_switch = true\nsafety.allow_store_build = \"no\"\n",
        ] {
            assert!(off(text), "{text}");
            assert!(!SafetySwitches::from_toml_str(text).allow_store_build);
        }
    }

    #[test]
    fn a_typo_in_the_file_does_not_lose_the_request() {
        for text in [
            "[safety]\nkill_switch = true\nallow_store_build = \n",
            "[safety]\nallow_store_build = yes\nkill_switch = true\n",
            "[ui]\noverlay_enabled = tru\n[safety]\nkill_switch = true\n",
            "[ui\noverlay_enabled = true\n[safety]\nkill_switch = true\n",
            "[safety]\nkill_switch = true\n[boot]\nallowed_exes = [\"Fable.exe\"\n",
            "[boot]\nname = \"Fable\n[safety]\nkill_switch = true\n",
            "[safety]\r\nkill_switch = true\r\nkill_switch = true\r\n",
        ] {
            assert!(off(text), "{text}");
        }
    }

    #[test]
    fn game_hooks_are_blocked_only_on_request() {
        let on = |text: &str| SafetySwitches::from_toml_str(text).block_game_hooks;
        assert!(on("[safety]\nblock_game_hooks = true\n"));
        assert!(on(
            "[safety]\nblock_game_hooks = true\nkill_switch = \"no\"\n"
        ));
        assert!(!on("[safety]\nblock_game_hooks = \"true\"\n"));
        assert!(!on("[safety]\nkill_switch = true\n"));
        assert!(!on(""));
    }

    #[test]
    fn odd_bytes_in_a_comment_do_not_lose_the_request() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_config_text(dir.path()), "");
        std::fs::create_dir_all(dir.path().join("_config")).unwrap();
        std::fs::write(
            dir.path().join("_config/fablex.toml"),
            b"# caf\xe9\n[safety]\nkill_switch = true\n",
        )
        .unwrap();
        assert!(off(&read_config_text(dir.path())));
    }

    #[test]
    fn nothing_is_switched_off_without_an_explicit_true() {
        for text in [
            "",
            "not = [valid",
            "kill_switch = true\n",
            "[other]\nkill_switch = true\n",
            "[safety]\n# kill_switch = true\n",
            "[safety]\nkill_switch = false\nallow_store_build = \"x\"\n",
            "[ui]\nnote = \"\"\"\n[safety]\nkill_switch = true\n\"\"\"\n",
        ] {
            assert!(!off(text), "{text}");
        }
        let s = SafetySwitches::from_toml_str("[safety]\nkill_switch = \"true\"\n");
        assert!(!s.kill_switch && s.kill_switch_invalid);
    }

    #[test]
    fn a_broken_file_never_allows_a_store_build() {
        let ok = "[safety]\nallow_store_build = true\n";
        assert!(SafetySwitches::from_toml_str(ok).allow_store_build);
        let broken = format!("{ok}[ui\n");
        assert!(!SafetySwitches::from_toml_str(&broken).allow_store_build);
    }

    #[test]
    fn crash_reporters_are_told_from_games_by_name() {
        for exe in [
            "REDEngineErrorReporter.exe",
            "redengineerrorreporter.EXE",
            "CrashReportClient.exe",
            "Fable_Crash_Reporter.exe",
            "crash-handler.exe",
            "crashpad_handler.exe",
            "UnityCrashHandler64.exe",
            "BugReporter.exe",
        ] {
            assert!(is_crash_reporter_exe(exe), "{exe}");
        }
        for exe in [
            "Fable.exe",
            "Fable-Win64-Shipping.exe",
            "FableGame_Steam.exe",
            "Albion.exe",
            "Launcher.exe",
            "gamelaunchhelper.exe",
            "Cyberpunk2077.exe",
            "RDR2.exe",
            "forzahorizon6.exe",
            "CrashBandicoot.exe",
            "dummy-dx12-host.exe",
            "",
        ] {
            assert!(!is_crash_reporter_exe(exe), "{exe}");
        }
    }
}
