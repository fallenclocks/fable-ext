//! Built-in default text and first-run creation for `FableExtMods/_config/fablex.toml` (`#288`).
//!
//! Release archives ship `FableExtMods/_config/fablex.example.toml` instead of `fablex.toml` so
//! updating FableExt never overwrites a player's settings. On first boot (or first `fablex doctor`
//! run) when `fablex.toml` is missing, FableExt writes it once from [`DEFAULT_FABLEX_TOML`].

use std::fs;
use std::io;
use std::path::Path;

/// Default contents written to `FableExtMods/_config/fablex.toml` on first start and shipped as
/// `FableExtMods/_config/fablex.example.toml` in the runtime archive (`release.yml` has a copy).
///
/// Every setting is a comment. An active line would pin today's default in each player's file,
/// where no update can change it.
pub const DEFAULT_FABLEX_TOML: &str = "\
# FableExt Runtime Configuration
# User overrides placed in FableExtMods/_config/ route cleanly into MO2 Overwrite/_config/.
# Updating FableExt never overwrites fablex.toml; fablex.example.toml shows fresh defaults.
# A line that starts with # is not active: FableExt uses its built-in default, which an update
# may change. Remove the # to choose for yourself.

[ui]
# The DX12 overlay (F10 menu, console, warnings) is off by default until it has been verified
# on real hardware. Set to true to try it, or to false to keep it off whatever the default is.
# overlay_enabled = true

[fablex]
# Set to true for Launch-Day Recon Mode (logs modules, PE imports, file/DirectStorage paths, DXGI swapchain).
# recon = true
";

/// Creates `<mods_dir>/_config/fablex.toml` from [`DEFAULT_FABLEX_TOML`] when the file is missing.
///
/// Returns `Ok(true)` if the file was created, or `Ok(false)` if it already existed (leaving any
/// player edits untouched). Uses an atomic write-and-rename so an interrupted write never leaves a
/// half-written config file.
pub fn ensure_default_fablex_toml(mods_dir: &Path) -> io::Result<bool> {
    let config_dir = mods_dir.join("_config");
    let target = config_dir.join("fablex.toml");
    if target.exists() {
        return Ok(false);
    }
    fs::create_dir_all(&config_dir)?;
    let tmp = config_dir.join(format!(
        "fablex.toml.tmp.{}.{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::write(&tmp, DEFAULT_FABLEX_TOML.as_bytes())?;
    // Re-check before moving in case another process/thread created it first.
    if target.exists() {
        let _ = fs::remove_file(&tmp);
        return Ok(false);
    }
    if let Err(err) = fs::rename(&tmp, &target) {
        let _ = fs::remove_file(&tmp);
        if target.exists() {
            return Ok(false);
        }
        return Err(err);
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// `#393`: a new install must follow the built-in defaults, also after they change.
    #[test]
    fn the_default_file_sets_nothing() {
        let parsed: toml::Table = toml::from_str(DEFAULT_FABLEX_TOML).expect("valid TOML");
        for (section, values) in &parsed {
            let values = values.as_table().expect("a section");
            assert!(values.is_empty(), "[{section}] pins {values:?}");
        }
    }

    #[test]
    fn the_release_example_is_the_same_file() {
        let workflow =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/release.yml");
        let workflow = fs::read_to_string(workflow).expect("release.yml");
        let example: Vec<&str> = workflow
            .lines()
            .skip_while(|l| !l.contains("$fablexExampleToml = @\""))
            .skip(1)
            .take_while(|l| l.trim() != "\"@")
            .map(str::trim)
            .collect();
        let default: Vec<&str> = DEFAULT_FABLEX_TOML.lines().collect();
        assert_eq!(example, default);
    }

    #[test]
    fn creates_default_fablex_toml_once_and_preserves_player_edits() {
        let tmp = TempDir::new().expect("tempdir");
        let mods = tmp.path().join("FableExtMods");
        fs::create_dir_all(&mods).expect("mkdir");

        assert!(ensure_default_fablex_toml(&mods).expect("first create"));
        let path = mods.join("_config").join("fablex.toml");
        assert!(path.is_file());
        let initial = fs::read_to_string(&path).expect("read");
        assert_eq!(initial, DEFAULT_FABLEX_TOML);

        let edited = "[ui]\noverlay_enabled = true\n";
        fs::write(&path, edited).expect("edit");

        assert!(!ensure_default_fablex_toml(&mods).expect("second call"));
        assert_eq!(fs::read_to_string(&path).expect("read again"), edited);
    }
}
