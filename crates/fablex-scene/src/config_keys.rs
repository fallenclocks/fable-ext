//! The settings `FableExtMods/_config/fablex.toml` can hold, to find misspelled ones.
//!
//! FableExt ignores a setting it does not know, so a typo looks like a setting that does nothing.
//! A new setting must be added to [`KNOWN_SETTINGS`]; a test compares the list with the reference
//! page `reference/runtime-config`.

use toml::de::{DeTable, DeValue};

/// Every section with its settings. `[pipelines.winners]` takes any name.
pub const KNOWN_SETTINGS: &[(&str, &[&str])] = &[
    ("fablex", &["recon"]),
    ("core", &["runtime"]),
    (
        "boot",
        &[
            "allowed_exes",
            "stage1_fallback_seconds",
            "safe_mode",
            "tick_source",
        ],
    ),
    (
        "ui",
        &[
            "overlay_enabled",
            "console_enabled",
            "console_hotkey",
            "explorer_enabled",
            "explorer_hotkey",
            "fallback_fonts",
            "fallback_font_path",
            "ui_scale",
            "font_size",
            "persist_layout",
            "gamepad_menu_chord",
            "locale",
        ],
    ),
    (
        "settings_menu",
        &[
            "enabled",
            "hotkey",
            "pause_menu",
            "pause_menu_ids",
            "close_with_pause_menu",
        ],
    ),
    (
        "safety",
        &[
            "kill_switch",
            "allow_store_build",
            "block_game_hooks",
            "skip_crashed_plugins",
        ],
    ),
    (
        "lua",
        &["frame_budget_ms", "slow_mod_ms", "throttle_slow_mods"],
    ),
    (
        "dev",
        &[
            "hot_reload",
            "live_link",
            "world_ready_after_frames",
            "game_build_override",
            "mark_key",
        ],
    ),
    ("lifecycle", &["save_dir"]),
    (
        "cosave",
        &[
            "orphan_keep_saves",
            "parked_bytes_max",
            "on_unpaired",
            "actor_limit_kib",
            "mod_actor_limit_mib",
            "mod_total_limit_mib",
            "backup_count",
        ],
    ),
    ("pipelines", &["winners"]),
    (
        "supervisor",
        &[
            "window_frames",
            "strikes_to_suspend",
            "suspend_frames",
            "max_suspensions",
            "forgive_frames",
        ],
    ),
    ("vfs", &["strict_format_check"]),
    ("database", &["live_patches", "list_tables"]),
    ("selftest", &["enabled", "plan"]),
];

/// A setting in `fablex.toml` that FableExt does not know and therefore ignores.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownSetting {
    /// Line in the file, from 1.
    pub line: usize,
    /// The name as written, with its section: `[ui] overlay_enable`, or `[uu]` for a section.
    pub name: String,
    /// The setting that was probably meant, in the same form.
    pub suggestion: Option<String>,
}

impl std::fmt::Display for UnknownSetting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: unknown setting {}", self.line, self.name)?;
        match &self.suggestion {
            Some(s) => write!(f, ", did you mean {s}?"),
            None => Ok(()),
        }
    }
}

/// Every unknown setting in the text of `fablex.toml`, in file order.
#[must_use]
pub fn unknown_settings(text: &str) -> Vec<UnknownSetting> {
    let (root, _) = DeTable::parse_recoverable(text);
    let line = |at: usize| text.get(..at).map_or(1, |s| s.matches('\n').count() + 1);
    let mut out = Vec::new();
    for (section, value) in root.get_ref() {
        let name = section.get_ref().as_ref();
        let Some((_, known)) = KNOWN_SETTINGS.iter().find(|(s, _)| *s == name) else {
            // A setting above the first section header, or a misspelled section.
            let is_section = matches!(value.get_ref(), DeValue::Table(_));
            let suggestion = if is_section {
                closest(name, KNOWN_SETTINGS.iter().map(|(s, _)| *s)).map(|s| format!("[{s}]"))
            } else {
                KNOWN_SETTINGS.iter().find_map(|(s, keys)| {
                    closest(name, keys.iter().copied()).map(|k| format!("[{s}] {k}"))
                })
            };
            out.push(UnknownSetting {
                line: line(section.span().start),
                name: if is_section {
                    format!("[{name}]")
                } else {
                    name.to_owned()
                },
                suggestion,
            });
            continue;
        };
        let DeValue::Table(table) = value.get_ref() else {
            continue;
        };
        for key in table.keys() {
            let written = key.get_ref().as_ref();
            if known.contains(&written) {
                continue;
            }
            let suggestion = closest(written, known.iter().copied())
                .map(|k| format!("[{name}] {k}"))
                .or_else(|| {
                    // The right setting in the wrong section.
                    KNOWN_SETTINGS
                        .iter()
                        .find(|(_, keys)| keys.contains(&written))
                        .map(|(s, _)| format!("[{s}] {written}"))
                });
            out.push(UnknownSetting {
                line: line(key.span().start),
                name: format!("[{name}] {written}"),
                suggestion,
            });
        }
    }
    out.sort_by_key(|u| u.line);
    out
}

/// The known name closest to `written`: at most two letters differ, and never most of a short one.
fn closest<'a>(written: &str, known: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let plain = |s: &str| s.to_ascii_lowercase().replace(['-', ' '], "_");
    let written = plain(written);
    known
        .map(|k| (distance(&written, k), k))
        .filter(|(d, k)| *d <= 2 && *d * 3 <= k.len())
        .min_by_key(|(d, _)| *d)
        .map(|(_, k)| k)
}

/// Letters to add, remove or change to turn `a` into `b`.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let changed = diagonal + usize::from(x != *y);
            diagonal = row[j + 1];
            row[j + 1] = changed.min(diagonal + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        unknown_settings(text)
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn typos_are_named_with_line_and_suggestion() {
        let text = "[ui]\noverlay_enable = false\nfont_size = 18\n\n[bot]\nsafe_mode = \"off\"\n\
                    [lua]\nhot_reload = true\nzzz = 1\n";
        assert_eq!(
            lines(text),
            [
                "line 2: unknown setting [ui] overlay_enable, did you mean [ui] overlay_enabled?",
                "line 5: unknown setting [bot], did you mean [boot]?",
                "line 8: unknown setting [lua] hot_reload, did you mean [dev] hot_reload?",
                "line 9: unknown setting [lua] zzz",
            ]
        );
        assert_eq!(
            lines("overlay_enabled = false\n"),
            ["line 1: unknown setting overlay_enabled, did you mean [ui] overlay_enabled?"]
        );
    }

    #[test]
    fn the_shipped_file_and_the_reference_page_hold_known_settings_only() {
        assert!(lines(crate::DEFAULT_FABLEX_TOML).is_empty());
        assert!(lines("[pipelines.winners]\n\"economy.price\" = \"any_mod\"\n").is_empty());
        let page = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../docs/src/content/docs/reference/runtime-config.md"
        );
        let page = std::fs::read_to_string(page).unwrap().replace("\r\n", "\n");
        let block = page.split("```toml\n").nth(1).unwrap();
        // Settings that are commented out in the example count too.
        let text: String = block
            .split("```")
            .next()
            .unwrap()
            .lines()
            .map(|l| {
                let setting = l.strip_prefix("# ").filter(|rest| {
                    rest.split_once(" = ").is_some_and(|(key, _)| {
                        !matches!(key, "true" | "false")
                            && key.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
                    })
                });
                format!("{}\n", setting.unwrap_or(l))
            })
            .collect();
        assert!(text.contains("\nmark_key = "));
        assert_eq!(lines(&text), Vec::<String>::new());
    }
}
