//! Leaves out a native plugin at the next start after its own code crashed the game.
//!
//! A crash inside a plugin closes the game on purpose (it protects the save), and the crash
//! report names the mod. Without this, the same plugin would crash the next session too: the
//! boot-loop guard only counts starts that never finish a frame. One such crash is enough. The
//! mod gets another try when its plugin files, FableExt or the game change, or when the player
//! switches it on again.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use fablex_scene::plugin_crashes::{PluginCrash, PluginCrashes};

use crate::content_cache::{blake3_file_hex, blake3_hex};

/// A mod that is about to load native plugins.
#[derive(Debug, Clone)]
pub struct Candidate {
    /// `mod_id`.
    pub mod_id: String,
    /// Its plugin DLLs.
    pub plugins: Vec<PathBuf>,
}

fn digest(candidate: &Candidate, build: &str) -> String {
    let mut text = build.to_owned();
    for dll in &candidate.plugins {
        text.push('\n');
        text.push_str(&blake3_file_hex(dll).unwrap_or_else(|_| "unreadable".to_owned()));
    }
    blake3_hex(text.as_bytes())
}

/// The mod and callback that a crash report blames, `None` when it cannot be read yet.
fn blamed(report: &Path) -> Option<(String, String)> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(report).ok()?).ok()?;
    let mut text = String::new();
    archive
        .by_name("attribution.json")
        .ok()?
        .take(64 * 1024)
        .read_to_string(&mut text)
        .ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    // FableExt's crashwatch and Sledgehammer's name the same two things differently.
    let field = |names: [&str; 2]| {
        names
            .iter()
            .find_map(|n| value.get(n)?.as_str())
            .unwrap_or_default()
            .to_owned()
    };
    Some((field(["mod_id", "owner"]), field(["callback_site", "site"])))
}

/// Reads the crash reports since the last start and returns the mods to leave out now.
///
/// `build` names the FableExt and game versions. With `skip` off, nothing is left out, and the
/// reports of this time are not held against anyone later.
pub fn review(
    mods_dir: &Path,
    candidates: &[Candidate],
    build: &str,
    skip: bool,
) -> std::io::Result<BTreeMap<String, PluginCrash>> {
    let current: BTreeMap<String, String> = candidates
        .iter()
        .map(|c| (c.mod_id.clone(), digest(c, build)))
        .collect();
    let before = PluginCrashes::load(mods_dir);
    let mut file = before.clone();
    // A mod that is not here now (removed, or switched off) keeps its entry.
    file.set_aside
        .retain(|id, crash| current.get(id).is_none_or(|now| *now == crash.digest));

    let mut reports: Vec<(String, PathBuf)> =
        std::fs::read_dir(mods_dir.join("_runtime").join("crash_reports"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| Some((e.file_name().into_string().ok()?, e.path())))
            .filter(|(name, _)| name.starts_with("crash_report_") && name.ends_with(".zip"))
            .collect();
    reports.sort();
    file.seen_reports
        .retain(|seen| reports.iter().any(|(name, _)| name == seen));
    for (name, path) in reports {
        if file.seen_reports.contains(&name) {
            continue;
        }
        let Some((mod_id, site)) = blamed(&path) else {
            continue;
        };
        file.seen_reports.insert(name.clone());
        let Some(now) = current.get(&mod_id) else {
            continue;
        };
        // Only when the very files that crashed are still the ones installed.
        if skip && file.loaded.get(&mod_id) == Some(now) {
            file.set_aside.insert(
                mod_id,
                PluginCrash {
                    digest: now.clone(),
                    report: name,
                    site,
                },
            );
        }
    }

    let out: BTreeMap<String, PluginCrash> = if skip {
        file.set_aside
            .iter()
            .filter(|(id, _)| current.contains_key(*id))
            .map(|(id, crash)| (id.clone(), crash.clone()))
            .collect()
    } else {
        BTreeMap::new()
    };
    file.loaded = current;
    file.loaded.retain(|id, _| !out.contains_key(id));
    // Before the plugins load, because one can crash while it loads.
    if file != before {
        file.save(mods_dir)?;
    }
    Ok(out)
}

/// Whether `fablex bisect` is looking for a bad mod. Each of its rounds must run the mods it
/// picked, or a round without the crash would clear the mod that causes it.
#[must_use]
pub fn bisect_running(mods_dir: &Path) -> bool {
    mods_dir
        .join("_runtime")
        .join("bisect_state.json")
        .is_file()
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    fn report(mods: &Path, name: &str, json: &str) {
        let dir = mods.join("_runtime/crash_reports");
        std::fs::create_dir_all(&dir).unwrap();
        let mut zip = zip::ZipWriter::new(std::fs::File::create(dir.join(name)).unwrap());
        zip.start_file("attribution.json", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(json.as_bytes()).unwrap();
        zip.finish().unwrap();
    }

    fn mods() -> (tempfile::TempDir, Vec<Candidate>) {
        let dir = tempfile::tempdir().unwrap();
        let list = ["bad", "good"]
            .map(|id| {
                let dll = dir.path().join(format!("{id}.dll"));
                std::fs::write(&dll, id).unwrap();
                Candidate {
                    mod_id: id.to_owned(),
                    plugins: vec![dll],
                }
            })
            .to_vec();
        (dir, list)
    }

    fn off(dir: &Path, list: &[Candidate], build: &str) -> Vec<String> {
        review(dir, list, build, true)
            .unwrap()
            .into_keys()
            .collect()
    }

    const FABLEX: &str = r#"{"error_code":"FX-E405","mod_id":"bad","callback_site":"on_tick"}"#;
    const SLEDGEHAMMER: &str = r#"{"code":"FX-E405","owner":"bad","site":"on_tick"}"#;

    #[test]
    fn a_crash_leaves_the_mod_out_until_its_files_change() {
        for json in [FABLEX, SLEDGEHAMMER] {
            let (tmp, list) = mods();
            let dir = tmp.path();
            assert!(off(dir, &list, "1").is_empty());
            report(dir, "crash_report_1.zip", json);
            let out = review(dir, &list, "1", true).unwrap();
            assert_eq!(out.keys().collect::<Vec<_>>(), ["bad"]);
            assert_eq!(out["bad"].site, "on_tick");
            assert_eq!(off(dir, &list, "1"), ["bad"], "it stays off");
            std::fs::write(&list[0].plugins[0], "fixed").unwrap();
            assert!(off(dir, &list, "1").is_empty());
            assert!(
                off(dir, &list, "1").is_empty(),
                "the old report counts once"
            );
        }
    }

    #[test]
    fn a_new_build_or_the_player_gives_it_another_try() {
        let (tmp, list) = mods();
        let dir = tmp.path();
        off(dir, &list, "1");
        report(dir, "crash_report_1.zip", FABLEX);
        assert_eq!(off(dir, &list, "1"), ["bad"]);
        assert!(off(dir, &list, "2").is_empty());
        report(dir, "crash_report_2.zip", FABLEX);
        assert_eq!(off(dir, &list, "2"), ["bad"]);
        assert!(PluginCrashes::forgive(dir, "bad").unwrap());
        assert!(!PluginCrashes::forgive(dir, "bad").unwrap());
        assert!(off(dir, &list, "2").is_empty());
        report(dir, "crash_report_3.zip", FABLEX);
        assert_eq!(off(dir, &list, "2"), ["bad"], "it crashed again");
    }

    #[test]
    fn nobody_is_blamed_without_proof() {
        // A report from before this file existed.
        let (tmp, list) = mods();
        report(tmp.path(), "crash_report_1.zip", FABLEX);
        assert!(off(tmp.path(), &list, "1").is_empty());
        assert!(off(tmp.path(), &list, "1").is_empty());
        // The plugin was rebuilt after the crash.
        report(tmp.path(), "crash_report_2.zip", FABLEX);
        std::fs::write(&list[0].plugins[0], "rebuilt").unwrap();
        assert!(off(tmp.path(), &list, "1").is_empty());
        // The game itself crashed, or the report is damaged.
        report(tmp.path(), "crash_report_3.zip", r#"{"mod_id":"unknown"}"#);
        std::fs::write(
            tmp.path().join("_runtime/crash_reports/crash_report_4.zip"),
            "x",
        )
        .unwrap();
        assert!(off(tmp.path(), &list, "1").is_empty());
        let seen = PluginCrashes::load(tmp.path()).seen_reports;
        assert!(
            !seen.contains("crash_report_4.zip"),
            "it may still be written"
        );
    }

    #[test]
    fn switched_off_nothing_is_left_out() {
        let (tmp, list) = mods();
        off(tmp.path(), &list, "1");
        report(tmp.path(), "crash_report_1.zip", FABLEX);
        assert!(review(tmp.path(), &list, "1", false).unwrap().is_empty());
        assert!(off(tmp.path(), &list, "1").is_empty());
    }
}
