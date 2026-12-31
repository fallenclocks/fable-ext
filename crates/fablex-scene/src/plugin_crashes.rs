//! `_runtime/plugin_crashes.json`: native plugins left out because their own code crashed the game.
//!
//! The runtime writes the file at each start. The CLI reads it to say why a mod is off, and
//! removes an entry when the player switches the mod on again.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::{fs, io};

use serde::{Deserialize, Serialize};

/// Schema tag of the file.
pub const PLUGIN_CRASHES_SCHEMA: &str = "fablex.plugin-crashes/1";

/// Code of a mod that is left out for this reason.
pub const PLUGIN_CRASHES_CODE: &str = "FX-W432";

/// One mod whose plugin crashed the game.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginCrash {
    /// Digest of the plugin files, FableExt and the game. When any of them changes, the mod
    /// gets another try.
    pub digest: String,
    /// File name of the crash report in `_runtime/crash_reports/`.
    pub report: String,
    /// The plugin callback that crashed, such as `on_tick`.
    pub site: String,
}

impl PluginCrash {
    /// Why the mod is off, in a sentence for the player.
    #[must_use]
    pub fn reason(&self) -> String {
        format!(
            "its plugin crashed the game last time (in {}, see {}). Update the mod, or switch it on again to retry",
            self.site, self.report
        )
    }
}

/// The whole file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginCrashes {
    /// [`PLUGIN_CRASHES_SCHEMA`].
    pub schema: String,
    /// Digest of each mod whose plugins were loaded at the last start.
    #[serde(default)]
    pub loaded: BTreeMap<String, String>,
    /// Crash reports that were already looked at.
    #[serde(default)]
    pub seen_reports: BTreeSet<String>,
    /// Mods that stay off.
    #[serde(default)]
    pub set_aside: BTreeMap<String, PluginCrash>,
}

impl Default for PluginCrashes {
    fn default() -> Self {
        Self {
            schema: PLUGIN_CRASHES_SCHEMA.to_owned(),
            loaded: BTreeMap::new(),
            seen_reports: BTreeSet::new(),
            set_aside: BTreeMap::new(),
        }
    }
}

impl PluginCrashes {
    /// Where the file is.
    #[must_use]
    pub fn path(mods_dir: &Path) -> PathBuf {
        mods_dir.join("_runtime").join("plugin_crashes.json")
    }

    /// Reads the file. Missing or damaged means that nothing is known.
    #[must_use]
    pub fn load(mods_dir: &Path) -> Self {
        fs::read(Self::path(mods_dir))
            .ok()
            .and_then(|raw| serde_json::from_slice::<Self>(&raw).ok())
            .filter(|f| f.schema == PLUGIN_CRASHES_SCHEMA)
            .unwrap_or_default()
    }

    /// Writes the file through a temporary one.
    pub fn save(&self, mods_dir: &Path) -> io::Result<()> {
        let path = Self::path(mods_dir);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        fs::rename(&tmp, &path)
    }

    /// Lets `mod_id` load again at the next start. `false` when it was not left out.
    pub fn forgive(mods_dir: &Path, mod_id: &str) -> io::Result<bool> {
        let mut file = Self::load(mods_dir);
        if file.set_aside.remove(mod_id).is_none() {
            return Ok(false);
        }
        file.save(mods_dir)?;
        Ok(true)
    }
}
